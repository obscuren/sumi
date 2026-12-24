//! Starting and supervising children (spec §12.2, §12.4), shared by `init`, `supervisor` and
//! (Task 12) `devd`. The policy is `sumi-supervise`'s [`Supervisor`]; this module makes
//! its system calls and its log lines.
//!
//! - [`start_child`] does spec §12.2's steps for one configuration node, all before the child
//!   runs: those its supervisor pays for itself (the ELF, the view) first, then the rest in
//!   order.
//! - [`stop`] kills a child's job and waits for it to end; [`after_exit`] cleans up after an
//!   instance (its job must hold nothing within 1 s, else the `still holds` line).
//! - Every child gets the start handle `lifecycle`, one end of a channel of its own; its
//!   supervisor keeps the other in [`Running::lifecycle`] (shutdown spec §6.2;
//!   [`crate::lifecycle`] is the child's side). [`Children::stop_all`] is the polite stop:
//!   `STOP` on it, then up to the child's `stop_wait` for the exit, then the kill.
//! - [`Children`] is the loop helper: one supervisor's children on the caller's port, one
//!   timer set to [`Supervisor::next_deadline`], and the [`Action`]s applied in order. Its
//!   [`Hooks`] let a supervisor do more around each instance (`devd` builds a driver's
//!   device objects before it starts and closes what it kept after it ends).
//!
//! Every request to the namespace service or to `/boot` waits at most [`REQUEST_NS`]: a
//! supervisor must not hang on a service gone wrong. A step that fails is a [`StartError`],
//! which the loop treats as a crash of that child (so it follows the restart policy).
//!
//! **Service storage** (phase 10 stage 3, Task 11; decision C1): a node with `storage = own`
//! (`init`'s direct children only) gets its own Kura volume from `kurafsd`'s storage node.
//! [`start_child`] opens [`STORAGE_NODE`] in the supervisor's view once and keeps it
//! ([`Ctx::storage`]), sends `OpenStorage { name }` on it with the server end of a new channel,
//! adds the client end to the child's view at [`STORAGE_VIEW_PREFIX`]`NAME` (Derive's `add`),
//! and opens that path through the new view as the start handle `storage`. Steps 1 and 2
//! together wait for `kurafsd` at most [`STORAGE_WAIT_NS`], step 4 as long again, through
//! [`Ctx::wait`]. A `kurafsd` still starting (KuraFS 6J-5b) holds `OpenStorage` until its pool
//! is open; an `UNAVAILABLE` (more held than it keeps, or its mount dead while it restarts) is
//! asked again within the same bound (`sumi_supervise::storage_again`).
//!
//! **Listen grants** (phase 11 milestone 2, Task 9; decision 5, invariant NET4): a node with
//! `net_listen` (`init`'s direct children only) gets one listen grant per item as start
//! handles named `net_listen`, `net_listen:1`, ... in config order
//! (`sumi_supervise::net_listen::net_listen_name`). A grant names the child's app, the id of
//! its new job (its held job's for a `keep_reserve` node), which `handle_info` tells from the
//! job handle (invariant H9). So once the job is made and before the spawn, [`start_child`]
//! reads the app, opens [`NET_ADMIN_NODE`] in the supervisor's view once and keeps it
//! ([`Ctx::net_admin`]) and sends one `Grant` per item in config order. All of it waits at
//! most `GRANT_WAIT_NS` through [`Ctx::wait`]; a refused grant, a gone `netd` (after one
//! reopen of a kept connection) or the bound running out fails the start before anything
//! runs (what was received is closed), so the restart policy applies.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::Cell;
use core::fmt;

use sumi_abi::{
    APP_JOB_RIGHTS, CLOCK_AUTHORITY_RIGHTS, CODE_AUTHORITY_RIGHTS, FRAMEBUFFER_RIGHTS,
    HANDLE_KIND_JOB, HARDWARE_AUTHORITY_RIGHTS, JOB_NEW_APP, JOB_RIGHTS, JobLimits,
    LOG_SOURCE_RIGHTS, MSG_MAX_HANDLES, PROCESS_LIST_RIGHTS,
};
use sumi_config::{
    BOOT, DEFAULT_CHILD_SHARE, Grant, Kind, NET_ADMIN_NODE, Node, Proto, SELF_RESERVE_FRAMES,
    SELF_RESERVE_KERNEL_BYTES, STORAGE_NODE, STORAGE_VIEW_PREFIX, Storage,
};
use sumi_ns::admission::node_publication;
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::lifecycle::Stop as LifecycleStop;
use sumi_proto::storage::{self, OpenStorage};
use sumi_proto::{NOT_DIR, OK, Status, from_error, kind};
use sumi_supervise::net_listen::{self, GRANT_WAIT_NS, GrantNext, net_listen_name};
use sumi_supervise::{
    Action, ChildSpec, ChildState, Ended, Policy, Supervisor, missing_keeps, settle_keeps,
    spawn_identity, storage_again,
};

use crate::{
    Error, Handle, KILL_BY_MANAGE, Packet, ProcessStatus, SIG_EXITED, SIG_PEER_CLOSED,
    SIG_READABLE, SIG_SIGNALED, STATUS_EXITED, STATUS_KILLED, channel_create, channel_write,
    clock_get, deadline_after, debug_format, file, handle_close, handle_duplicate, handle_info,
    job_create, job_info, job_kill, job_usage, ns, process_status, quota_create, rights, spawn,
    timer_cancel, timer_create, timer_set, wait_async, wait_one,
};

const MS: u64 = 1_000_000;
const S: u64 = 1_000 * MS;
/// How long one request to the namespace service or `/boot` may take (carried item 7).
pub const REQUEST_NS: u64 = 5_000 * MS;
/// How long a start waits for `kurafsd` (phase 10 stage 3, decision C1): opening
/// [`STORAGE_NODE`] and the answer to `OpenStorage` together, their retries included (6J-5b),
/// and then opening the storage through the new view.
pub const STORAGE_WAIT_NS: u64 = 10_000_000_000;
/// How long a start waits for the paths its view keeps to be bound (phase 10 stage 4, R85):
/// with `/dev` no longer kept whole, `dispd` keeps `/dev/kbd0`, which `devd` binds once it has
/// loaded `i8042`. Past it the start fails (`cannot start NAME: PATH not bound after 5 s`) and
/// the restart policy applies.
pub const KEEP_WAIT_NS: u64 = 5_000_000_000;
/// How often the keep wait looks again.
const KEEP_POLL_NS: u64 = 50 * MS;
const NS_PER_S: u64 = 1_000_000_000;
/// How long [`stop`] waits for a killed child to end.
const STOP_NS: u64 = 1_000 * MS;
/// How long [`after_exit`] waits for an ended instance's job to hold nothing, and how often
/// it looks (ruling F37).
const DRAIN_NS: u64 = 1_000 * MS;
const DRAIN_POLL_NS: u64 = 20 * MS;
/// The quota a child's view deposit is taken from: `nsd` refuses a view larger than 16 pages.
const VIEW_QUOTA_PAGES: u64 = 16;
const PAGE: u64 = 4096;
/// The rights of a child's `debug_log`: it may pass duplicates on to its own children.
const LOG_RIGHTS: u32 = rights::WRITE | rights::DUPLICATE | rights::TRANSFER;
/// The rights of a child's identity authority (`SPAWN_AS`, passed on as `init` holds it).
const IDENTITY_RIGHTS: u32 = rights::SPAWN_AS | rights::DUPLICATE | rights::TRANSFER;
/// What a supervisor keeps of a child's process handle (spec §12.2 step 8).
const PROCESS_KEPT: u32 = rights::WAIT | rights::MANAGE;
/// The limits of a child's own leaf job ([`Node::runs_in_leaf`], hardening spec §4.5): no caps
/// beyond its job's, and a reserve, so the children it starts cannot fill its job's cap from
/// under it.
const LEAF_LIMITS: JobLimits = JobLimits {
    reserve_frames: SELF_RESERVE_FRAMES,
    reserve_kernel_bytes: SELF_RESERVE_KERNEL_BYTES,
    ..JobLimits::UNLIMITED
};

/// What a supervisor starts its children with.
pub struct Ctx<'a> {
    /// Its debug log: it logs through it, and each child gets a duplicate.
    pub log: Handle,
    /// The job its children's jobs are made below (`SPAWN`; and `APP` if `new_apps`).
    pub job: Handle,
    /// Whether each child's job starts a new app of its own (`JOB_NEW_APP`, hardening §4.6),
    /// which needs `APP` on `job`: `true` for `init` and `supervisor`, whose `job` holds it.
    /// `false` for `devd`: a supervisor without `APP` must not mint apps (its `job` has
    /// none, and `job_create` would refuse), so its children run inside its own app. Such a
    /// child gets **no `ns` connection** ([`start_child`] derives it no view): `nsd` counts
    /// allowances per app, and a connection of its own would let it use up its supervisor's,
    /// after which the supervisor could no longer derive views to start anything. Never a
    /// fallback: a supervisor that says `true` without `APP` fails every start, visibly.
    pub new_apps: bool,
    /// A connection to its own view's root: children's views are derived from it, and
    /// programs are read from its `/boot`.
    pub view: Handle,
    /// Its bind-scope connection, if it has one: `publish` and children's `bind` go through it.
    pub scope: Option<Handle>,
    /// The port children's exits are watched on.
    pub port: Handle,
    /// The authorities it may pass to its direct children (`init` only).
    pub hardware_authority: Option<Handle>,
    #[cfg(target_arch = "aarch64")]
    pub boot_time: Option<Handle>,
    pub identity_authority: Option<Handle>,
    /// The log source it may pass to its direct children (`init` only): the grant
    /// `log_source`, from which a child makes readers of the system log.
    pub log_source: Option<Handle>,
    /// The framebuffer it may pass to its direct children (`init` only): the grant
    /// `framebuffer`, through which a child (the display manager) claims the screen.
    pub framebuffer: Option<Handle>,
    /// The code authority it may pass to its direct children (`init` only, phase 7.8): the
    /// grant `code_authority`, with which a child freezes memory objects into code
    /// (`vmo_freeze`). Each such child gets a duplicate named `code_authority`, with
    /// `CODE_AUTHORITY_RIGHTS`, at every start.
    pub code_authority: Option<Handle>,
    /// The process list it may pass to its direct children (`init` only, phase 7.6): the
    /// grant `process_list`, which `sumi-config` accepts for `privd` alone. A handle on the
    /// root job without `MANAGE` or `SPAWN`; the child gets a duplicate named
    /// `process_list`, with `PROCESS_LIST_RIGHTS` (list and describe, transfer), at every
    /// start.
    pub process_list: Option<Handle>,
    /// The clock authority it may pass to its direct children (`init` only, phase 12 part A):
    /// the grant `clock_authority`, which `sumi-config` accepts for `clockd` alone, with which
    /// a child sets the wall clock (`wall_clock_set`). The child gets a duplicate named
    /// `clock_authority`, with `CLOCK_AUTHORITY_RIGHTS`, at every start.
    pub clock_authority: Option<Handle>,
    /// Where programs come from instead of `/boot` (`init`, which serves `/boot` itself and so
    /// cannot ask itself while it waits): a memory object holding the file at a `/boot` path,
    /// handed over as code (`spawn` runs nothing else) and as the source wants it loaded.
    pub elf: Option<&'a ProgramSource<'a>>,
    /// Where the grant `private` comes from (`init` only, plan 7d Task 2): the private files of
    /// a node, by its name.
    pub private: Option<&'a PrivateSource<'a>>,
    /// Its connection to the storage node, [`STORAGE_NODE`] (`init` only, phase 10 stage 3,
    /// Task 11): opened in its own view at the first start of a `storage = own` node (the node
    /// is published by then: `sumi-config` wants an earlier node to publish it) and kept;
    /// opened again once if its server is gone (`kurafsd` restarted). Starts as `None`.
    pub storage: Cell<Option<Handle>>,
    /// Its connection to `netd`'s administration node, [`NET_ADMIN_NODE`] (`init` only, phase
    /// 11 milestone 2, Task 9): opened in its own view at the first start of a `net_listen`
    /// node (`sumi-config` wants an earlier node to publish it) and kept; opened again once if
    /// its server is gone (`netd` restarted). Starts as `None`.
    pub net_admin: Cell<Option<Handle>>,
    /// How it waits for a child it started: for a reply (the storage steps wait for
    /// `kurafsd`) and for an exit ([`Children::stop_all`]); `None` waits with `wait_one`.
    /// `init` serves `/boot` meanwhile, which that child may be reading as it starts or as it
    /// stops: a plain wait would hold both up until the deadline.
    pub wait: Option<&'a Waiter<'a>>,
}

/// How a supervisor waits for a child ([`Ctx::wait`]): `wait(h, signals, deadline_ns)` waits
/// until one of `signals` is asserted on `h` (a channel end readable or its peer closed, a
/// process exited), or until the clock reaches `deadline_ns` (`TimedOut`), doing its own work
/// meanwhile. It may return early: the caller looks at `h` again and waits again.
pub type Waiter<'a> = dyn Fn(Handle, u32, u64) -> Result<(), Error> + 'a;

/// Where a supervisor's programs come from instead of `/boot` ([`Ctx::elf`]): a memory object
/// holding the file at a `/boot` path.
pub type ProgramSource<'a> = dyn Fn(&str) -> Result<Handle, Error> + 'a;

/// Where the grant `private` comes from ([`Ctx::private`]): for a node's name, its private
/// files as `(file name, read-only memory object)`, which the child gets as `private:<file>`.
pub type PrivateSource<'a> =
    dyn Fn(&str) -> Result<Vec<(alloc::string::String, Handle)>, Error> + 'a;

impl Ctx<'_> {
    /// Logs a line through the supervisor's debug log.
    pub fn log(&self, args: fmt::Arguments) {
        let _ = debug_format(self.log, args);
    }
}

/// A running instance of a child.
#[derive(Debug)]
pub struct Running {
    /// Its pid.
    pub pid: u64,
    /// Its job (fresh for each instance). A child that runs in a leaf job of its own
    /// ([`Node::runs_in_leaf`]) runs below this one, which killing this one ends too.
    pub job: Handle,
    /// Its process, with `WAIT | MANAGE` only.
    pub process: Handle,
    /// The port key its exit is watched under.
    pub key: u64,
    /// The supervisor's end of its lifecycle channel (the child's is its start handle
    /// `lifecycle`): [`Children::stop_all`] writes `STOP` on it. Closed by [`after_exit`].
    pub lifecycle: Handle,
}

/// Why a child could not be started: the step of spec §12.2 that failed, and its status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartError {
    pub step: &'static str,
    pub status: Status,
    /// The kept path that was still not bound when the keep wait ran out ([`KEEP_WAIT_NS`]):
    /// shown instead of the step and status (`/dev/mouse0 not bound after 5 s`).
    pub unbound: Option<String>,
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.unbound {
            Some(path) => write!(f, "{path} not bound after {} s", KEEP_WAIT_NS / NS_PER_S),
            None => write!(f, "{}: {}", self.step, StatusName(self.status)),
        }
    }
}

/// A status by name, for log lines.
pub struct StatusName(pub Status);

impl fmt::Display for StatusName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self.0 {
            sumi_proto::NOT_FOUND => "NOT_FOUND",
            sumi_proto::NOT_DIR => "NOT_DIR",
            sumi_proto::UNSUPPORTED => "UNSUPPORTED",
            sumi_proto::UNAVAILABLE => "UNAVAILABLE",
            sumi_proto::BAD_PATH => "BAD_PATH",
            sumi_proto::IO => "IO",
            sumi_proto::BAD_MESSAGE => "BAD_MESSAGE",
            sumi_proto::BUSY => "BUSY",
            sumi_proto::CANCELLED => "CANCELLED",
            sumi_proto::HAS_HISTORY => "HAS_HISTORY",
            sumi_proto::DAMAGED => "DAMAGED",
            sumi_proto::INCOMPATIBLE => "INCOMPATIBLE",
            sumi_proto::CHANGED => "CHANGED",
            code => {
                return match Error::from_code(i64::from(code)) {
                    Some(e) => write!(f, "{e:?}"),
                    None => write!(f, "status {code}"),
                };
            }
        };
        f.write_str(name)
    }
}

/// How an instance ended, for log lines: `exited with 1`, `killed by 14`, `killed`.
pub struct How(pub ProcessStatus);

impl fmt::Display for How {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            s if s.state == STATUS_EXITED => write!(f, "exited with {}", s.code),
            s if s.state == STATUS_KILLED && s.vector == KILL_BY_MANAGE => f.write_str("killed"),
            s if s.state == STATUS_KILLED => write!(f, "killed by {}", s.vector),
            _ => f.write_str("status unknown"),
        }
    }
}

/// Whether an instance that ended so was a crash (killed, or a nonzero exit code).
pub fn ended(status: &ProcessStatus) -> Ended {
    if status.state == STATUS_EXITED && status.code == 0 {
        Ended::Clean
    } else {
        Ended::Crash
    }
}

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// The handles a child is spawned with, under their names; closed if the start fails.
struct Bootstrap {
    handles: Vec<Handle>,
    names: Vec<u8>,
    /// The child's start-up message (consoles spec §11.2), encoded.
    startup: Vec<u8>,
}

impl Bootstrap {
    fn push(&mut self, name: &str, h: Handle) {
        self.handles.push(h);
        self.names.extend_from_slice(name.as_bytes());
        self.names.push(0);
    }
}

/// A step of [`start_child`] failed with the kernel error `e`.
fn kernel(step: &'static str) -> impl Fn(Error) -> StartError {
    move |e| StartError {
        step,
        status: from_error(e),
        unbound: None,
    }
}

/// A step of [`start_child`] failed with `status`.
fn protocol(step: &'static str) -> impl Fn(Status) -> StartError {
    move |status| StartError {
        step,
        status,
        unbound: None,
    }
}

/// The ELF of `path` as a memory object. Below `/boot`: through `ctx.elf`, or with `GetVmo`
/// from `ctx.view`'s `/boot`, paid for from a quota of the supervisor's sized to the file.
/// `/boot`'s copy is frozen (phase 7.8 Task 4); it goes to `spawn` without `MAP`
/// ([`file::run_copied`]), so the loader copies it into the child's job as before. Anywhere
/// else (a second-stage program below `/sys`, phase 10 stage 4, R93): the file itself, by
/// `GetSlice` through `ctx.view` (a frozen version of the sealed volume's file, shared and
/// never writable), which `spawn` maps as `std` does with it (`program_object`). A server that
/// shares no files (`UNSUPPORTED`) or an empty file (no object) fails the start.
///
/// The open and the `GetSlice` wait for their answers as `ctx` says ([`Ctx::wait`]; ruling
/// B6): `/sys` is bound in `nsd` before `kurafsd` runs, and a `kurafsd` that is starting again
/// reads `/boot` (its skeleton files and policy) before it answers anything. `init`,
/// restarting a second-stage child meanwhile, must go on serving `/boot`, or both would wait
/// until [`REQUEST_NS`].
fn program(ctx: &Ctx, path: &str) -> Result<Handle, StartError> {
    let in_boot = path
        .strip_prefix(BOOT)
        .is_some_and(|rest| rest.starts_with('/'));
    if !in_boot {
        let conn =
            open_in_view(ctx, path, deadline_after(REQUEST_NS)).map_err(protocol("program"))?;
        let slice = file::get_slice_with(conn, deadline_after(REQUEST_NS), &|h, d| {
            wait_for(ctx, h, REPLY_SIGNALS, d)
        });
        close(&[conn]);
        return match slice.map_err(protocol("program"))? {
            (Some(slice), _) => Ok(slice),
            (None, _) => Err(protocol("program")(from_error(Error::Invalid))),
        };
    }
    if let Some(elf) = ctx.elf {
        return elf(path).map_err(kernel("program"));
    }
    let (conn, _) =
        ns::open(ctx.view, path, 0, deadline_after(REQUEST_NS)).map_err(protocol("program"))?;
    let result = (|| {
        let size = file::stat(conn, deadline_after(REQUEST_NS)).map_err(protocol("program"))?;
        let quota = quota_create(size.div_ceil(PAGE).max(1)).map_err(kernel("program"))?;
        let (vmo, _) =
            file::get_vmo(conn, quota, deadline_after(REQUEST_NS)).map_err(protocol("program"))?;
        file::run_copied(vmo).map_err(kernel("program"))
    })();
    close(&[conn]);
    result
}

/// Starts an instance of `node` (spec §12.2). First what the supervisor pays for itself: its
/// program's ELF (step 7) and its view (step 2). Then the rest, which `ctx.job` pays for: a
/// fresh job below `ctx.job`, its `limits` resolved against `ctx.job`'s caps in force (a
/// missing frames or kernel-bytes cap is [`DEFAULT_CHILD_SHARE`] percent of it), and for a
/// supervisor or a `grants = job` node a reserved leaf job below that one, which its process
/// runs in (hardening spec §4.5). So with `ctx.job` full, a start fails only where the child's
/// job pays, and the supervisor's leaf reserve is what its own steps run on. The view is
/// derived from `ctx.view` keeping [`Node::view_keeps`] and passed as `ns` (only for a child
/// that is an app of its own, [`Ctx::new_apps`]: one in its supervisor's app gets no `ns`).
/// Then its `publish` paths bound through `ctx.scope` before it runs; a bind-scope connection
/// for its `bind`; its grants (every supervisor gets `job`, naming its job, not its leaf); a
/// supervisor's `name`; then it is spawned as `node.name` from its program (into its leaf if it
/// has one), acting as the supervisor does, or for a node with `identity` as that identity with
/// [`Ctx::identity_authority`] ([`spawn_identity`]: without the authority the node is not
/// started, before its job, view or program is made; KuraFS 6J-6b), with a start-up message of
/// arguments `[basename of program] + node.args`, no environment and working directory `/`
/// (consoles spec §11.2), its process handle reduced to
/// `WAIT | MANAGE` and its exit watched on `ctx.port` under `key`.
///
/// `held` is the node's held job when it has `keep_reserve` ([`hold_reserve`]): the instance's
/// job is made below it, with the node's caps and no reserve (the held job owns it), and with
/// flags 0 (the held job is the app, if `ctx.new_apps`).
///
/// `extra` are more bootstrap handles from the caller (Task 12's `device`), given away
/// whatever happens: they go to the child or are closed.
///
/// Publishing (ruling F38, hardening spec §5): a pair with a node (`("kbd", "/dev/kbd0")`)
/// sends `Open(node, NODE)` with a fresh channel's server end on the client end of the child's
/// `outgoing` channel (pipelined: the child answers once it runs) and binds the new
/// connection; every node pair goes first, in order. Then the pair with an empty node
/// (`("", "/svc/x")`, at most one) binds that client end itself. A child with only node pairs
/// has the client end closed once its opens are written.
pub fn start_child(
    ctx: &Ctx,
    node: &Node,
    key: u64,
    extra: &[(&str, Handle)],
    held: Option<Handle>,
) -> Result<Running, StartError> {
    // Who it acts as, decided first: a node that cannot be spawned as its identity costs
    // nothing, and never runs as its supervisor instead.
    let Ok(identity) = spawn_identity(node.identity, ctx.identity_authority.map(|h| h.0)) else {
        close(&extra.iter().map(|&(_, h)| h).collect::<Vec<_>>());
        return Err(kernel("identity")(Error::AccessDenied));
    };
    let mut boot = Bootstrap {
        handles: Vec::new(),
        names: Vec::new(),
        startup: Vec::new(),
    };
    let mut made = Made {
        elf: None,
        job: None,
        leaf: None,
        lifecycle: None,
    };
    let result = start_steps(ctx, node, held, &mut boot, &mut made);
    let failed = |boot: &Bootstrap, made: Made, e: StartError| {
        close(&boot.handles);
        close(&extra.iter().map(|&(_, h)| h).collect::<Vec<_>>());
        made.discard();
        Err(e)
    };
    let (job, elf, lifecycle) = match (result, made.job, made.elf, made.lifecycle) {
        (Ok(()), Some(job), Some(elf), Some(lifecycle)) => (job, elf, lifecycle),
        (Err(e), ..) => return failed(&boot, made, e),
        (Ok(()), ..) => return failed(&boot, made, kernel("job")(Error::Invalid)),
    };
    for &(name, h) in extra {
        boot.push(name, h);
    }
    // Into its leaf if it has one: the leaf's handle is needed no more (the process holds the
    // leaf, and `job` names its parent).
    let spawned = spawn(
        made.leaf.unwrap_or(job),
        elf,
        None,
        &boot.handles,
        &boot.names,
        &node.name,
        identity.as_ref(),
        &boot.startup,
    );
    close(&[elf]);
    if let Some(leaf) = made.leaf {
        close(&[leaf]);
    }
    let (pid, process) = match spawned {
        Ok(spawned) => spawned,
        // On an error every handle stays with us.
        Err(e) => {
            close(&boot.handles);
            let _ = job_kill(job);
            close(&[job, lifecycle]);
            return Err(kernel("spawn")(e));
        }
    };
    // From here on the child runs: a failure kills it.
    let kept = handle_duplicate(process, PROCESS_KEPT);
    close(&[process]);
    let watched = kept.and_then(|p| wait_async(p, SIG_EXITED, ctx.port, key).map(|()| p));
    match watched {
        Ok(process) => Ok(Running {
            pid,
            job,
            process,
            key,
            lifecycle,
        }),
        Err(e) => {
            if let Ok(p) = kept {
                close(&[p]);
            }
            let _ = job_kill(job);
            close(&[job, lifecycle]);
            Err(kernel("watch")(e))
        }
    }
}

/// Makes the held job of a `keep_reserve` node (spec §21 item 8): below `ctx.job`, with the
/// node's limits (caps and reserves, resolved as [`start_child`]'s job would be) and
/// `JOB_NEW_APP` if `ctx.new_apps`. Every instance's job is made below it ([`start_child`]'s
/// `held`), so the reserve stays with the supervisor across restarts, which a per-instance
/// reserve would not (J9: it goes back to the parent at the instance's exit). Logged once.
fn hold_reserve(ctx: &Ctx, node: &Node) -> Result<Handle, StartError> {
    let in_force = job_info(ctx.job).map_err(kernel("held job"))?;
    let (limits, _) = node
        .limits
        .held_and_instance(&in_force, Some(DEFAULT_CHILD_SHARE));
    let flags = if ctx.new_apps { JOB_NEW_APP } else { 0 };
    let held = job_create(ctx.job, &limits, flags).map_err(kernel("held job"))?;
    ctx.log(format_args!("{}: reserve held across restarts", node.name));
    Ok(held)
}

/// What [`start_steps`] made for an instance besides its bootstrap handles: its program's
/// ELF, its job, its leaf job if it has one, and the supervisor's end of its lifecycle channel.
struct Made {
    elf: Option<Handle>,
    job: Option<Handle>,
    leaf: Option<Handle>,
    lifecycle: Option<Handle>,
}

impl Made {
    /// A start failed: closes the ELF, and kills and closes the jobs (killing the job ends the
    /// leaf too).
    fn discard(self) {
        if let Some(elf) = self.elf {
            close(&[elf]);
        }
        if let Some(job) = self.job {
            let _ = job_kill(job);
            close(&[job]);
        }
        if let Some(leaf) = self.leaf {
            close(&[leaf]);
        }
        if let Some(lifecycle) = self.lifecycle {
            close(&[lifecycle]);
        }
    }
}

/// Spec §12.2 steps 1–7 (but the spawn): fills `boot` and `made`. The steps the supervisor
/// pays for itself (its debug-log duplicate, the ELF, the view) come first, then those
/// `ctx.job` pays for (the jobs, and the rest in order); see [`start_child`].
fn start_steps(
    ctx: &Ctx,
    node: &Node,
    held: Option<Handle>,
    boot: &mut Bootstrap,
    made: &mut Made,
) -> Result<(), StartError> {
    let log = handle_duplicate(ctx.log, LOG_RIGHTS).map_err(kernel("debug_log"))?;
    boot.push("debug_log", log);
    // 7. The ELF (a supervisor runs `supervisor`), first: the supervisor pays for it.
    let path = match (&node.program, node.kind) {
        (Some(p), _) => p.as_str(),
        (None, Kind::Supervisor) => SUPERVISOR_PROGRAM,
        (None, _) => {
            return Err(StartError {
                step: "program",
                status: sumi_proto::NOT_FOUND,
                unbound: None,
            });
        }
    };
    made.elf = Some(program(ctx, path)?);
    // Its start-up message: the program's own name, then the node's `args`; no environment;
    // working directory `/`.
    boot.startup = startup(path, &node.args)?;
    // 2. The view, which the supervisor pays for too (its quota): none for a child in its
    // supervisor's app (see `Ctx::new_apps`), which must hold no connection to `nsd` that could
    // use up that app's allowances there. With `storage = own`, its own volume first (decision
    // C1, steps 1 and 2), added to the view (step 3) and opened through it (step 4). Before
    // either, the keep wait: every path its `ns` names bound (R85).
    if ctx.new_apps {
        // The `ns_optional` paths still unbound past the wait are left out of the view.
        let dropped = wait_for_keeps(ctx, node)?;
        let storage = match node.storage {
            Some(storage) => {
                let cap = match storage {
                    Storage::Own => None,
                    Storage::OwnLimited(n) => Some(n),
                };
                let path = alloc::format!("{STORAGE_VIEW_PREFIX}{}", node.name);
                Some((
                    path,
                    open_storage(
                        ctx,
                        StorageTarget::Service(&node.name, cap),
                        deadline_after(STORAGE_WAIT_NS),
                    )?,
                ))
            }
            None => None,
        };
        let quota = match quota_create(VIEW_QUOTA_PAGES) {
            Ok(quota) => quota,
            Err(e) => {
                if let Some((_, end)) = &storage {
                    close(&[*end]);
                }
                return Err(kernel("derive")(e));
            }
        };
        let add: Vec<(&str, Handle)> = storage.iter().map(|(p, h)| (p.as_str(), *h)).collect();
        let keeps: Vec<&str> = node
            .view_keeps()
            .into_iter()
            .filter(|k| !dropped.iter().any(|d| d == k))
            .collect();
        let view = ns::derive(ctx.view, &keeps, &add, quota, deadline_after(REQUEST_NS))
            .map_err(protocol("derive"))?;
        boot.push("ns", view);
        if let Some((path, _)) = &storage {
            let conn = open_waiting(ctx, view, path)?;
            boot.push("storage", conn);
        }
    } else if node.storage.is_some() {
        // A child in its supervisor's app has no view to add the storage to (and
        // `sumi-config` gives `storage` to `init`'s children alone).
        return Err(StartError {
            step: "storage",
            status: from_error(Error::AccessDenied),
            unbound: None,
        });
    }
    // 1. A fresh job: a new app if this supervisor starts apps (see `Ctx::new_apps`). Shares
    // and the default cap resolve against this supervisor's caps in force (hardening §4.4,
    // §4.5), never against "no limit beyond the parent's".
    let in_force = job_info(ctx.job).map_err(kernel("job"))?;
    let (limits, parent, flags) = match held {
        // Below the held job, which owns the reserve and is the app (see [`hold_reserve`]).
        Some(held) => {
            let (_, instance) = node
                .limits
                .held_and_instance(&in_force, Some(DEFAULT_CHILD_SHARE));
            (instance, held, 0)
        }
        None => (
            node.limits
                .to_job_limits(&in_force, Some(DEFAULT_CHILD_SHARE)),
            ctx.job,
            if ctx.new_apps { JOB_NEW_APP } else { 0 },
        ),
    };
    let j = job_create(parent, &limits, flags).map_err(kernel("job"))?;
    made.job = Some(j);
    // 1a. A supervisor's or a `grants = job` node's own leaf job, in its job's app: its
    // process runs there, on a reserve the children it starts cannot take.
    if node.runs_in_leaf() {
        made.leaf = Some(job_create(j, &LEAF_LIMITS, 0).map_err(kernel("leaf"))?);
    }
    // 3. Publish, before it runs.
    if !node.publish.is_empty() {
        let scope = ctx.scope.ok_or(StartError {
            step: "publish",
            status: from_error(Error::AccessDenied),
            unbound: None,
        })?;
        let (client, server) = channel_create().map_err(kernel("publish"))?;
        boot.push("outgoing", server);
        // Node pairs first, while `client` is still ours to write their opens on; then the
        // bare path (sumi-config allows at most one), which binds `client` itself.
        let nodes = node.publish.iter().filter(|(name, _)| !name.is_empty());
        let bare = node.publish.iter().find(|(name, _)| name.is_empty());
        let mut result = Ok(());
        for (name, path) in nodes {
            result = publish_node(client, scope, name, path);
            if result.is_err() {
                break;
            }
        }
        match (result, bare) {
            (Ok(()), Some((_, path))) => ns::bind(scope, path, client, deadline_after(REQUEST_NS))
                .map_err(protocol("publish"))?,
            (result, _) => {
                close(&[client]);
                result.map_err(protocol("publish"))?;
            }
        }
    }
    // 4. Its bind scope.
    if let Some(bind) = &node.bind {
        let scope = ctx.scope.ok_or(StartError {
            step: "bind",
            status: from_error(Error::AccessDenied),
            unbound: None,
        })?;
        let conn =
            ns::bind_scope(scope, bind, deadline_after(REQUEST_NS)).map_err(protocol("bind"))?;
        boot.push("ns_bind", conn);
    }
    // 5. Grants. A supervisor's `job` holds `APP` (it starts its children as apps); any
    // other child's only if the config says `app` (hardening §4.6), so it cannot mint apps.
    // It names the job, not the leaf: the child makes its children's jobs beside its leaf.
    if node.runs_in_leaf() {
        let rights = if node.kind == Kind::Supervisor || node.grants.contains(&Grant::App) {
            APP_JOB_RIGHTS
        } else {
            JOB_RIGHTS
        };
        let own = handle_duplicate(j, rights).map_err(kernel("grants"))?;
        boot.push("job", own);
    }
    for (grant, held, rights, name) in [
        (
            Grant::HardwareAuthority,
            ctx.hardware_authority,
            HARDWARE_AUTHORITY_RIGHTS,
            "hardware_authority",
        ),
        (
            Grant::IdentityAuthority,
            ctx.identity_authority,
            IDENTITY_RIGHTS,
            "identity_authority",
        ),
        (
            Grant::LogSource,
            ctx.log_source,
            LOG_SOURCE_RIGHTS,
            "log_source",
        ),
        (
            Grant::Framebuffer,
            ctx.framebuffer,
            FRAMEBUFFER_RIGHTS,
            "framebuffer",
        ),
        (
            Grant::CodeAuthority,
            ctx.code_authority,
            CODE_AUTHORITY_RIGHTS,
            "code_authority",
        ),
        (
            Grant::ProcessList,
            ctx.process_list,
            PROCESS_LIST_RIGHTS,
            "process_list",
        ),
        (
            Grant::ClockAuthority,
            ctx.clock_authority,
            CLOCK_AUTHORITY_RIGHTS,
            "clock_authority",
        ),
    ] {
        if node.grants.contains(&grant) {
            let held = held.ok_or(StartError {
                step: "grants",
                status: from_error(Error::AccessDenied),
                unbound: None,
            })?;
            let h = handle_duplicate(held, rights).map_err(kernel("grants"))?;
            boot.push(name, h);
        }
    }
    #[cfg(target_arch = "aarch64")]
    if node.grants.contains(&Grant::HardwareAuthority)
        && let Some(time) = ctx.boot_time
    {
        let copy = handle_duplicate(time, rights::READ | rights::TRANSFER | rights::DUPLICATE)
            .map_err(kernel("grants"))?;
        boot.push("boot_time", copy);
    }
    // 5a. Its private files (`init` only).
    if node.grants.contains(&Grant::Private) {
        let source = ctx.private.ok_or(StartError {
            step: "grants",
            status: from_error(Error::AccessDenied),
            unbound: None,
        })?;
        for (file, vmo) in source(&node.name).map_err(kernel("grants"))? {
            let mut name = alloc::string::String::from("private:");
            name.push_str(&file);
            boot.push(&name, vmo);
        }
    }
    // 6. A supervisor's name.
    if node.kind == Kind::Supervisor {
        let (ours, theirs) = channel_create().map_err(kernel("name"))?;
        let written = channel_write(ours, node.name.as_bytes(), &[]);
        close(&[ours]);
        if let Err(e) = written {
            close(&[theirs]);
            return Err(kernel("name")(e));
        }
        boot.push("name", theirs);
    }
    // 6a. Its lifecycle channel (shutdown spec §6.2): its end as `lifecycle`, ours kept.
    let (ours, theirs) = channel_create().map_err(kernel("lifecycle"))?;
    made.lifecycle = Some(ours);
    boot.push(crate::lifecycle::NAME, theirs);
    // 6b. Its listen grants (phase 11 milestone 2, Task 9; module docs): asked for its app
    // now, before it runs, and passed as `net_listen`, `net_listen:1`, ... in config order.
    // Only for a child that is an app of its own: the grants name its app (and `sumi-config`
    // gives `net_listen` to `init`'s children alone).
    if !node.net_listen.is_empty() {
        if !ctx.new_apps {
            return Err(StartError {
                step: "net_listen",
                status: from_error(Error::AccessDenied),
                unbound: None,
            });
        }
        // The app is the held job when there is one (the instance's job is made with flags 0
        // below it), else the instance's job, made with `JOB_NEW_APP`.
        let app_job = held.or(made.job).ok_or(StartError {
            step: "net_listen",
            status: from_error(Error::Invalid),
            unbound: None,
        })?;
        let info = handle_info(app_job).map_err(kernel("net_listen"))?;
        if info.kind != HANDLE_KIND_JOB {
            return Err(kernel("net_listen")(Error::WrongType));
        }
        // A job handle without `READ` reads id 0 (ruling R9, invariant H9): the app is not
        // known, and grants for app 0 must never be asked. Refused as the kernel withheld it.
        if info.id == 0 {
            return Err(kernel("net_listen")(Error::AccessDenied));
        }
        let mut grants = Vec::new();
        if let Err(e) = ask_grants(ctx, node, info.id, &mut grants) {
            close(&grants);
            return Err(e);
        }
        for (i, grant) in grants.into_iter().enumerate() {
            boot.push(&net_listen_name(i), grant);
        }
    }
    Ok(())
}

/// One listen grant per `node.net_listen` item, in order, into `grants`, for the app `app`.
/// Every wait ends at one deadline, `GRANT_WAIT_NS` from the call, through [`Ctx::wait`]. The
/// kept connection ([`Ctx::net_admin`]) is opened first if there is none, and opened again
/// once if its server is gone ([`net_listen::after_grant`]); any other failure is the start's,
/// logged: an open that failed as such, a refused or missing grant with the item it was for.
/// After a send or wait that failed the kept connection is closed
/// ([`net_listen::keep_connection`]), so a late reply never waits on it.
fn ask_grants(
    ctx: &Ctx,
    node: &Node,
    app: u64,
    grants: &mut Vec<Handle>,
) -> Result<(), StartError> {
    let deadline = deadline_after(GRANT_WAIT_NS);
    let requests = net_listen::grant_requests(node, app).map_err(protocol("net_listen"))?;
    let mut reopened = false;
    for (mut request, &(proto, port)) in requests.into_iter().zip(&node.net_listen) {
        let proto = match proto {
            Proto::Tcp => "tcp",
            Proto::Udp => "udp",
        };
        let refused = |status: Status| {
            ctx.log(format_args!(
                "{}: no listen grant for {proto}:{port}: {}",
                node.name,
                StatusName(status)
            ));
            protocol("net_listen")(status)
        };
        loop {
            let conn = match ctx.net_admin.get() {
                Some(conn) => conn,
                None => {
                    let conn = open_in_view(ctx, NET_ADMIN_NODE, deadline).map_err(|status| {
                        ctx.log(format_args!(
                            "{}: cannot open {NET_ADMIN_NODE} for its listen grants: {}",
                            node.name,
                            StatusName(status)
                        ));
                        protocol("net_listen")(status)
                    })?;
                    ctx.net_admin.set(Some(conn));
                    reopened = true;
                    conn
                }
            };
            let (answer, grant) = grant_request(ctx, conn, &mut request, deadline);
            match net_listen::after_grant(answer, reopened) {
                GrantNext::Done => {
                    grants.extend(grant);
                    break;
                }
                GrantNext::Reopen => {
                    ctx.net_admin.set(None);
                    close(&[conn]);
                }
                GrantNext::Fail(status) => {
                    if !net_listen::keep_connection(answer) {
                        ctx.net_admin.set(None);
                        close(&[conn]);
                    }
                    return Err(refused(status));
                }
            }
        }
    }
    Ok(())
}

/// Sends one encoded `Grant` (`request`, its `txid` set here) on the `/admin/net` connection
/// `conn` and waits for the reply until `deadline_ns` as `ctx` says. The answer for
/// [`net_listen::after_grant`]: the reply's status and handle count, or a failed send's or
/// wait's status; and the grant channel when the reply is `OK` with exactly it (any other
/// handles that came are closed).
fn grant_request(
    ctx: &Ctx,
    conn: Handle,
    request: &mut [u8],
    deadline_ns: u64,
) -> (Result<(Status, usize), Status>, Option<Handle>) {
    let txid = match crate::call::send(conn, request, &[]) {
        Ok(txid) => txid,
        Err(e) => return (Err(from_error(e)), None),
    };
    let mut reply = [0u8; HEADER_LEN];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let info = match crate::call::wait_reply_with(
        conn,
        txid,
        &mut reply,
        &mut handles,
        deadline_ns,
        |h, d| wait_for(ctx, h, REPLY_SIGNALS, d),
    ) {
        Ok(info) => info,
        Err(e) => return (Err(from_error(e)), None),
    };
    let came = &handles[..(info.handles as usize).min(MSG_MAX_HANDLES)];
    let status = Header::decode(&reply[..(info.bytes as usize).min(HEADER_LEN)])
        .map_or_else(|status| status, |header| header.status);
    let answer = Ok((status, came.len()));
    match (net_listen::grant_reply(status, came.len()), came) {
        (Ok(()), &[grant]) => (answer, Some(grant)),
        _ => {
            close(came);
            (answer, None)
        }
    }
}

/// The keep wait (phase 10 stage 4, R85): until every path of `node.ns` is bound in
/// `ctx.view`, for at most [`KEEP_WAIT_NS`], looking every [`KEEP_POLL_NS`]. A path is bound
/// when its parent's listing names it ([`missing_keeps`]); the path itself is never opened
/// (`kbd0` admits one reader, ruling D3, and an open of `blk0` makes a client). Its parents
/// are listed through `nsd`, which answers for its own directories without `devd`. Between
/// looks it waits as `ctx` says ([`Ctx::wait`]: `init` serves `/boot` meanwhile, which `devd`
/// loads its drivers from) on a timer of its own, a fresh one each time so that no observation
/// is left on it; else it sleeps on it. A node with no `ns` waits for nothing and lists
/// nothing. Past the time, a `NOT_FOUND` start error naming the first path still unbound
/// that `ns_optional` does not name; those it names are returned, for the view to leave out
/// (KuraFS 6J-6, [`settle_keeps`]), and logged.
fn wait_for_keeps(ctx: &Ctx, node: &Node) -> Result<Vec<String>, StartError> {
    if node.ns.is_empty() {
        return Ok(Vec::new());
    }
    let keeps: Vec<&str> = node.ns.iter().map(String::as_str).collect();
    let deadline = deadline_after(KEEP_WAIT_NS);
    loop {
        // Each directory listed once a look (the settling below reads the same listings).
        let listings: core::cell::RefCell<Vec<(String, Option<Vec<String>>)>> =
            core::cell::RefCell::new(Vec::new());
        let listed = |dir: &str, name: &str| {
            let mut listings = listings.borrow_mut();
            let at = match listings.iter().position(|(d, _)| d == dir) {
                Some(at) => at,
                None => {
                    listings.push((String::from(dir), listing(ctx, dir)));
                    listings.len() - 1
                }
            };
            listings[at]
                .1
                .as_ref()
                .map(|names| names.iter().any(|n| n == name))
        };
        let Some(path) = missing_keeps(&keeps, listed) else {
            return Ok(Vec::new());
        };
        if clock_get() >= deadline {
            let unbound = |path: String| StartError {
                step: "ns",
                status: sumi_proto::NOT_FOUND,
                unbound: Some(path),
            };
            // No `ns_optional`, as most nodes: the first unbound path.
            if node.ns_optional.is_empty() {
                return Err(unbound(path));
            }
            let optional: Vec<&str> = node.ns_optional.iter().map(String::as_str).collect();
            let dropped = settle_keeps(&keeps, &optional, listed).map_err(unbound)?;
            for d in &dropped {
                ctx.log(format_args!(
                    "{}: {d} not bound after {} s, started without it",
                    node.name,
                    KEEP_WAIT_NS / NS_PER_S
                ));
            }
            return Ok(dropped);
        }
        pause(ctx, deadline_after(KEEP_POLL_NS).min(deadline)).map_err(kernel("ns"))?;
    }
}

/// Waits until `until` on a timer of its own, as `ctx` says ([`Ctx::wait`]: `init` serves
/// `/boot` meanwhile), a fresh one each time so that no observation is left on it; else it
/// sleeps on it. A wait that ends early (`init`'s may) is not waited again: the callers look
/// again, which is harmless early. The timer's error if none could be made or set.
fn pause(ctx: &Ctx, until: u64) -> Result<(), Error> {
    let timer = timer_create()?;
    let set = timer_set(timer, until);
    if set.is_ok() {
        match ctx.wait {
            Some(wait) => {
                let _ = wait(timer, SIG_SIGNALED, until);
            }
            None => {
                let _ = wait_one(timer, SIG_SIGNALED, until.saturating_add(STOP_NS));
            }
        }
    }
    close(&[timer]);
    set
}

/// The names the directory `dir` of `ctx.view` lists, for [`missing_keeps`]; `None` when it
/// cannot be opened or read (not there yet).
fn listing(ctx: &Ctx, dir: &str) -> Option<Vec<String>> {
    let entries = if dir == "/" {
        ns::read_dir(ctx.view, deadline_after(REQUEST_NS))
    } else {
        let (conn, _) = ns::open(ctx.view, dir, 0, deadline_after(REQUEST_NS)).ok()?;
        let entries = ns::read_dir(conn, deadline_after(REQUEST_NS));
        close(&[conn]);
        entries
    };
    Some(entries.ok()?.into_iter().map(|(name, _)| name).collect())
}

/// Waits as `ctx` says ([`Ctx::wait`]) until one of `signals` is asserted on `h`, or until
/// `deadline_ns`.
fn wait_for(ctx: &Ctx, h: Handle, signals: u32, deadline_ns: u64) -> Result<(), Error> {
    match ctx.wait {
        Some(wait) => wait(h, signals, deadline_ns),
        None => wait_one(h, signals, deadline_ns).map(drop),
    }
}

/// Opens `path` (read-only) in `ctx.view`, waiting for the answer until `deadline_ns` as `ctx`
/// says ([`Ctx::wait`]): `init` serves `/boot` meanwhile, which the server of `path` may be
/// reading as it starts (phase 10 stage 4, R93: the second stage's configuration, from
/// `kurafsd`; a second-stage program, [`program`]). One try: the caller retries what it
/// retries.
pub fn open_in_view(ctx: &Ctx, path: &str, deadline_ns: u64) -> Result<Handle, Status> {
    ns::open_with(ctx.view, path, 0, 0, deadline_ns, |h, d| {
        wait_for(ctx, h, REPLY_SIGNALS, d)
    })
    .map(|(c, _)| c)
}

/// One request on a fresh connection to `path` in `ctx.view` (KuraFS 6J-5: `init`'s
/// `STARTUP_KEY` to `dispd` and `STARTUP_STATE` to `kurafsd`): opens it read-only, sends
/// `request` (no handles), waits for the reply to it until `deadline_ns` as `ctx` says
/// ([`Ctx::wait`]), closes the connection and returns the reply's length
/// in `reply`. Unexpected handles are closed and invalidate the reply.
/// The open's status if it fails (`NOT_FOUND` while not bound); a failed
/// send or wait as its status (`PEER_CLOSED`, `TIMED_OUT`). One try.
pub fn ask_in_view(
    ctx: &Ctx,
    path: &str,
    request: &mut [u8],
    reply: &mut [u8],
    deadline_ns: u64,
) -> Result<usize, Status> {
    let conn = open_in_view(ctx, path, deadline_ns)?;
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let answer = crate::call::send(conn, request, &[]).and_then(|txid| {
        crate::call::wait_reply_with(conn, txid, reply, &mut handles, deadline_ns, |h, d| {
            wait_for(ctx, h, REPLY_SIGNALS, d)
        })
    });
    close(&[conn]);
    let info = answer.map_err(from_error)?;
    close(&handles[..(info.handles as usize).min(MSG_MAX_HANDLES)]);
    if info.handles != 0 || info.bytes as usize > reply.len() {
        return Err(sumi_proto::BAD_MESSAGE);
    }
    Ok(info.bytes as usize)
}

/// The whole file on `conn` ([`file::read_all`], at most `max` bytes), each wait for an answer
/// as `ctx` says ([`Ctx::wait`]), until `deadline_ns`: as [`open_in_view`], for a file a
/// child serves while `init` must go on serving `/boot`.
pub fn read_all_in_view(
    ctx: &Ctx,
    conn: Handle,
    max: usize,
    deadline_ns: u64,
) -> Result<Vec<u8>, Status> {
    file::read_all_with(conn, max, deadline_ns, &|h, d| wait_for(ctx, h, REPLY_SIGNALS, d))
}
/// The signals a wait for a reply on a channel end waits for.
const REPLY_SIGNALS: u32 = SIG_READABLE | SIG_PEER_CLOSED;

/// Opens `path` through `dir`, waiting for `kurafsd` at most [`STORAGE_WAIT_NS`] as `ctx`
/// says: a child's storage through its view (step 4), which must be a directory. One try: the
/// volume it names was opened in step 2, once `kurafsd` served.
fn open_waiting(ctx: &Ctx, dir: Handle, path: &str) -> Result<Handle, StartError> {
    let deadline = deadline_after(STORAGE_WAIT_NS);
    let (conn, got) = ns::open_with(dir, path, 0, 0, deadline, |h, d| {
        wait_for(ctx, h, REPLY_SIGNALS, d)
    })
    .map_err(protocol("storage"))?;
    if got != kind::DIR {
        close(&[conn]);
        return Err(protocol("storage")(NOT_DIR));
    }
    Ok(conn)
}

/// Only init has access to the storage publisher. Give the resulting
/// node to nsd in Derive, never to the login or the broker directly.
/// It waits at most [`STORAGE_WAIT_NS`], and not past `deadline_ns`.
pub fn desktop_storage(ctx: &Ctx, uid: u32, deadline_ns: u64) -> Result<Handle, StartError> {
    let deadline = deadline_after(STORAGE_WAIT_NS).min(deadline_ns);
    open_storage(ctx, StorageTarget::Desktop(uid), deadline)
}

#[derive(Clone, Copy)]
enum StorageTarget<'a> {
    Service(&'a str, Option<u64>),
    Desktop(u32),
}

/// Decision C1, steps 1 and 2, for the node `name`: `OpenStorage { name }` on the kept storage
/// connection ([`Ctx::storage`], opened in `ctx.view` first if there is none) with the server
/// end of a new channel; the client end once `kurafsd` answers `OK`, a node connection on the
/// volume `service/NAME`. A kept connection whose server is gone is closed and opened again,
/// once.
///
/// Every wait here, and the retries, end at `deadline`, at most [`STORAGE_WAIT_NS`] from the call.
/// `UNAVAILABLE`, from the open or the request, is tried again every
/// `sumi_supervise::STORAGE_AGAIN_NS` until then (`sumi_supervise::storage_again`, KuraFS
/// 6J-5b): a starting `kurafsd` holds the request until its pool is open (invariant K-R3) and
/// answers it only past `starting::HELD_MAX` held requests, and its mount answers it while it
/// restarts.
fn open_storage(ctx: &Ctx, target: StorageTarget<'_>, deadline: u64) -> Result<Handle, StartError> {
    let gone = from_error(Error::PeerClosed);
    let mut fresh = false;
    loop {
        let result = match ctx.storage.get() {
            Some(conn) => Ok(conn),
            None => open_storage_node(ctx, deadline),
        };
        let result = result.and_then(|conn| {
            if ctx.storage.get().is_none() {
                ctx.storage.set(Some(conn));
                fresh = true;
            }
            storage_request(ctx, conn, target, deadline).inspect_err(|&status| {
                if status == gone {
                    ctx.storage.set(None);
                    close(&[conn]);
                }
            })
        });
        match result {
            Ok(volume) => return Ok(volume),
            Err(status) if status == gone && !fresh => fresh = true,
            Err(status) => match storage_again(status, clock_get(), deadline) {
                Some(at) => pause(ctx, at).map_err(kernel("storage"))?,
                None => return Err(protocol("storage")(status)),
            },
        }
    }
}

/// Opens [`STORAGE_NODE`] in `ctx.view` (step 1), waiting for the answer until `deadline_ns`
/// as `ctx` says; the status if it fails.
fn open_storage_node(ctx: &Ctx, deadline_ns: u64) -> Result<Handle, Status> {
    ns::open_with(ctx.view, STORAGE_NODE, 0, 0, deadline_ns, |h, d| {
        wait_for(ctx, h, REPLY_SIGNALS, d)
    })
    .map(|(conn, _)| conn)
}

/// Step 2 on the storage connection `conn`: sends `OpenStorage { name }` with the server end of
/// a new channel and waits for its bare status until `deadline_ns`; the client end on `OK`
/// (else it is closed).
fn storage_request(
    ctx: &Ctx,
    conn: Handle,
    target: StorageTarget<'_>,
    deadline_ns: u64,
) -> Result<Handle, Status> {
    let mut msg = [0u8; HEADER_LEN + 1 + storage::NAME_MAX + 8];
    let n = match target {
        StorageTarget::Service(name, Some(limit)) => {
            storage::OpenLimited { name, limit }.encode(&mut msg)?
        }
        StorageTarget::Service(name, None) => OpenStorage { name }.encode(&mut msg)?,
        StorageTarget::Desktop(uid) => storage::OpenDesktop { uid }.encode(&mut msg)?,
    };
    let (client, server) = channel_create().map_err(from_error)?;
    let txid = match crate::call::send(conn, &mut msg[..n], &[server]) {
        Ok(txid) => txid,
        Err(e) => {
            close(&[client, server]);
            return Err(from_error(e));
        }
    };
    let mut reply = [0u8; HEADER_LEN];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let answer =
        crate::call::wait_reply_with(conn, txid, &mut reply, &mut handles, deadline_ns, |h, d| {
            wait_for(ctx, h, REPLY_SIGNALS, d)
        })
        .map_err(from_error)
        .and_then(|info| {
            close(&handles[..(info.handles as usize).min(MSG_MAX_HANDLES)]);
            let header = Header::decode(&reply[..(info.bytes as usize).min(HEADER_LEN)])?;
            if header.status == OK {
                Ok(())
            } else {
                Err(header.status)
            }
        });
    match answer {
        Ok(()) => Ok(client),
        Err(status) => {
            close(&[client]);
            Err(status)
        }
    }
}

/// The start-up message of a child running `program` with `args` (a node's): arguments
/// `[basename of program] + args`, an empty environment, working directory `/`, no terminal.
/// `sumi-config` keeps `args` far below the message's limits, so it fails only if the heap is
/// out of room (which ends the supervisor) or `args` came from elsewhere.
fn startup(program: &str, args: &[alloc::string::String]) -> Result<Vec<u8>, StartError> {
    let name = program.rsplit('/').next().unwrap_or(program);
    let message = sumi_proto::startup::Startup {
        args: core::iter::once(name.as_bytes())
            .chain(args.iter().map(|a| a.as_bytes()))
            .collect(),
        env: Vec::new(),
        cwd: b"/",
        // A supervised service's streams are never a console's.
        terminal: 0,
        // A supervisor starts a service with what its node was granted, on nobody's behalf:
        // nothing to mark (invariant A8).
        flags: 0,
    };
    let mut bytes = alloc::vec![0u8; message.encoded_len()];
    let n = message.encode(&mut bytes).map_err(protocol("args"))?;
    bytes.truncate(n);
    Ok(bytes)
}

/// The supervisor program, which every `[supervisor]` node runs.
pub const SUPERVISOR_PROGRAM: &str = "/boot/bin/supervisor";

/// Publishes the node `name` of a driver at `path` (ruling F38): sends `Open(name, NODE)` with
/// a fresh channel's server end on `outgoing` (the child's mount connection, pipelined) and
/// binds the new connection's client end at `path` through `scope`.
///
/// The service trusts `on_behalf_of` on that node connection (N4; plan 7d Task 1) because
/// only `nsd` holds its client end: the supervisor keeps neither end (the messages and their
/// handles are `sumi_ns::admission::node_publication`'s, host-tested). If the open cannot be
/// sent both ends are closed here; `ns::bind` gives the client end away whatever happens (it
/// closes it itself if the bind message cannot be encoded or written).
fn publish_node(outgoing: Handle, scope: Handle, name: &str, path: &str) -> Result<(), Status> {
    let (client, server) = channel_create().map_err(from_error)?;
    let sent = node_publication(name, client, server).and_then(|p| {
        channel_write(outgoing, &p.open, &p.open_handles)
            .map(|()| p.bind_handles)
            .map_err(from_error)
    });
    match sent {
        Ok([node]) => ns::bind(scope, path, node, deadline_after(REQUEST_NS)),
        Err(status) => {
            close(&[client, server]);
            Err(status)
        }
    }
}

/// Stops a running instance: kills its job (everything it started dies with it) and waits up
/// to 1 s for it to end. Then call [`after_exit`].
pub fn stop(running: &Running) {
    let _ = job_kill(running.job);
    let _ = wait_one(running.process, SIG_EXITED, deadline_after(STOP_NS));
}

/// Cleans up after an instance of `name` has ended (spec §12.4): kills its job (whatever it
/// left running there ends too), polls the job's usage every 20 ms for up to 1 s until no
/// process, thread or frame is left (teardown can trail the exit on another core), logs
/// `<name>'s job still holds …` if something is (kernel bytes shown, not checked), and closes
/// the job, the process handle and the supervisor's end of its lifecycle channel. Returns how
/// the instance ended.
pub fn after_exit(ctx: &Ctx, name: &str, running: Running) -> ProcessStatus {
    let _ = job_kill(running.job);
    let deadline = deadline_after(DRAIN_NS);
    let usage = loop {
        let usage = job_usage(running.job);
        match usage {
            Ok(u) if u.processes == 0 && u.threads == 0 && u.frames == 0 => break usage,
            _ if clock_get() >= deadline => break usage,
            _ => sleep(DRAIN_POLL_NS),
        }
    };
    match usage {
        Ok(u) if u.processes != 0 || u.threads != 0 || u.frames != 0 => ctx.log(format_args!(
            "{name}'s job still holds {} processes, {} threads, {} frames ({} kernel bytes) after exit",
            u.processes, u.threads, u.frames, u.kernel_bytes
        )),
        Ok(_) => {}
        Err(e) => ctx.log(format_args!("{name}'s job usage unreadable: {e:?}")),
    }
    let status = process_status(running.process).unwrap_or_default();
    close(&[running.job, running.process, running.lifecycle]);
    status
}

/// Sleeps for `ns` on a timer of its own (at most a second more if the timer misbehaves).
pub fn sleep(ns: u64) {
    if let Ok(t) = timer_create() {
        if timer_set(t, deadline_after(ns)).is_ok() {
            let _ = wait_one(t, SIG_SIGNALED, deadline_after(ns + STOP_NS));
        }
        close(&[t]);
    }
}

/// Waits as `ctx` says ([`Ctx::wait`]) for `process` to exit, until `deadline_ns`: whether it
/// has. A wait that returns early (`init`'s may) is waited again; one that fails other than by
/// the deadline falls back to `wait_one`.
fn wait_exit(ctx: &Ctx, process: Handle, deadline_ns: u64) -> bool {
    let has_exited = || wait_one(process, SIG_EXITED, 0).is_ok();
    loop {
        if has_exited() {
            return true;
        }
        if clock_get() >= deadline_ns {
            return false;
        }
        match wait_for(ctx, process, SIG_EXITED, deadline_ns) {
            Ok(()) => {}
            Err(Error::TimedOut) => return has_exited(),
            Err(_) => return wait_one(process, SIG_EXITED, deadline_ns).is_ok(),
        }
    }
}

/// What a supervisor does around each instance of a child, besides spec §12.2's steps
/// ([`Children::start_with`], [`Children::packet_with`]). `i` is the child's index, `node`
/// its configuration.
pub trait Hooks {
    /// Before child `i` starts: more bootstrap handles for it (`devd`'s `device`), given
    /// to [`start_child`] as `extra`. An error is a failed start (the policy's crash).
    fn before_start(
        &mut self,
        _ctx: &Ctx,
        _i: usize,
        _node: &Node,
    ) -> Result<Vec<(&'static str, Handle)>, StartError> {
        Ok(Vec::new())
    }

    /// Child `i`'s new instance runs.
    fn started(&mut self, _ctx: &Ctx, _i: usize, _node: &Node) {}

    /// Child `i`'s instance has ended, or its start failed after [`Hooks::before_start`]
    /// succeeded. Called before its job is cleaned up ([`after_exit`] waits for the job to
    /// hold nothing): what the supervisor kept for the instance goes first, since it may hold
    /// charges of the job (`devd` closes the driver's DMA object here, releasing the pins
    /// charged to the driver's job).
    fn ended(&mut self, _ctx: &Ctx, _i: usize, _node: &Node) {}
}

/// No hooks: what `init` and `supervisor` use.
pub struct NoHooks;

impl Hooks for NoHooks {}

/// The held job of `node` if it has `keep_reserve`, made on the first call ([`hold_reserve`]).
fn held_job(
    held: &mut BTreeMap<String, Handle>,
    ctx: &Ctx,
    node: &Node,
) -> Result<Option<Handle>, StartError> {
    if !node.keep_reserve {
        return Ok(None);
    }
    if let Some(&h) = held.get(&node.name) {
        return Ok(Some(h));
    }
    let h = hold_reserve(ctx, node)?;
    held.insert(node.name.clone(), h);
    Ok(Some(h))
}

/// What the caller of [`Children`] does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Continue,
    /// The supervisor gave up on a child and stopped the rest: exit with
    /// [`EXIT_ESCALATE`](sumi_supervise::EXIT_ESCALATE).
    Escalate,
}

/// One supervisor's children (the loop helper; see the module docs). Its port keys are
/// `key_base` (its timer) and `key_base + 1 + i` (child `i`'s exit).
pub struct Children {
    nodes: Vec<Node>,
    supervisor: Supervisor,
    running: Vec<Option<Running>>,
    timer: Handle,
    /// Whether the timer is watched (a packet is one-shot).
    timer_watched: bool,
    key_base: u64,
    /// Whether giving up on a child escalates (its policy then emits no `GiveUp`).
    escalates: bool,
    /// The held jobs of the children with `keep_reserve`, by name, made at their first start
    /// ([`hold_reserve`]). Kept for as long as the `Children` lives: there is no removing a
    /// node today; when there is, its held job is closed (and killed) then.
    held: BTreeMap<String, Handle>,
}

impl Children {
    /// The children `nodes`, in start order, watched on `port` from `key_base`. `escalates`:
    /// giving up on one stops the rest and escalates (`supervisor`), else it only gives up on it
    /// (`init`, `devd`).
    pub fn new(nodes: Vec<Node>, escalates: bool, key_base: u64) -> Result<Children, Error> {
        let timer = timer_create()?;
        let specs = nodes
            .iter()
            .map(|n| (ChildSpec { restart: n.restart }, Policy::from_node(n)))
            .collect();
        Ok(Children {
            running: nodes.iter().map(|_| None).collect(),
            nodes,
            supervisor: Supervisor::new(specs, escalates),
            timer,
            timer_watched: false,
            key_base,
            escalates,
            held: BTreeMap::new(),
        })
    }

    /// Whether the packet key `key` is one of its own.
    pub fn owns(&self, key: u64) -> bool {
        key >= self.key_base && key - self.key_base <= self.nodes.len() as u64
    }

    /// Starts every child, in order.
    pub fn start(&mut self, ctx: &Ctx) -> Outcome {
        self.start_with(ctx, &mut NoHooks)
    }

    /// [`Children::start`] with `hooks`.
    pub fn start_with(&mut self, ctx: &Ctx, hooks: &mut impl Hooks) -> Outcome {
        let actions = self.supervisor.start(clock_get());
        self.apply(ctx, actions, hooks)
    }

    /// Handles one of its packets ([`Children::owns`]): a child's exit, or the timer.
    pub fn packet(&mut self, ctx: &Ctx, packet: &Packet) -> Outcome {
        self.packet_with(ctx, packet, &mut NoHooks)
    }

    /// [`Children::packet`] with `hooks`.
    pub fn packet_with(&mut self, ctx: &Ctx, packet: &Packet, hooks: &mut impl Hooks) -> Outcome {
        let actions = if packet.key == self.key_base {
            self.timer_watched = false;
            self.supervisor.tick(clock_get())
        } else {
            let i = (packet.key - self.key_base - 1) as usize;
            match self.running.get_mut(i).and_then(Option::take) {
                Some(running) => self.exited(ctx, i, running, hooks),
                None => Vec::new(),
            }
        };
        self.apply(ctx, actions, hooks)
    }

    /// How many children it has.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether it has none.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Child `i`'s configuration (`None` for an index out of range).
    pub fn node(&self, i: usize) -> Option<&Node> {
        self.nodes.get(i)
    }

    /// Child `i`'s state (`Stopped` for an index out of range).
    pub fn state(&self, i: usize) -> ChildState {
        self.supervisor.state(i)
    }

    /// Child `i`'s restarts within its window ([`Supervisor::restarts`]).
    pub fn restarts(&self, i: usize) -> u32 {
        self.supervisor.restarts(i)
    }

    /// The index of the child named `name`, if it has one.
    pub fn index(&self, name: &str) -> Option<usize> {
        self.nodes.iter().position(|n| n.name == name)
    }

    /// Whether child `i` has an instance running now: started, and its process has not exited
    /// (looked at without waiting, so its exit packet need not have been handled yet: KuraFS
    /// 6J-5b, `init`'s asks end at once when the child they ask has ended).
    pub fn alive(&self, i: usize) -> bool {
        match self.running.get(i) {
            Some(Some(running)) => wait_one(running.process, SIG_EXITED, 0).is_err(),
            _ => false,
        }
    }

    /// The pid of child `i`'s running instance.
    pub fn pid(&self, i: usize) -> Option<u64> {
        self.running.get(i)?.as_ref().map(|r| r.pid)
    }

    /// Sample a live instance without lending the supervisor's job handle.
    pub fn usage(&self, i: usize) -> Option<JobLimits> {
        job_usage(self.running.get(i)?.as_ref()?.job).ok()
    }

    /// Read usage and caps at the job that owns this service's reserve.
    /// A keep_reserve child's instance has no reservation of its own.
    /// Never lend the caller the job or include other services' usage.
    pub fn budget(&self, i: usize) -> Option<(JobLimits, JobLimits)> {
        let instance = self.running.get(i)?.as_ref()?.job;
        let job = self
            .held
            .get(&self.node(i)?.name)
            .copied()
            .unwrap_or(instance);
        Some((job_usage(job).ok()?, job_info(job).ok()?))
    }

    /// Kills child `i`'s running instance's job (`devd`'s `Restart`): its exit comes as
    /// any other, and its policy decides what follows. `false` if none runs.
    pub fn kill(&mut self, i: usize) -> bool {
        match self.running.get(i) {
            Some(Some(running)) => job_kill(running.job).is_ok(),
            _ => false,
        }
    }

    /// The polite stop (shutdown spec §6.4): stops every running child, last started first
    /// ([`Supervisor::stop_all`]), and from then on starts and restarts nothing. For each: writes
    /// `STOP { reason }` (`reason` a `sumi_proto::power` action) on its lifecycle channel,
    /// waits for its exit up to its `stop_wait` ([`Node::stop_wait_s`]) through [`Ctx::wait`]
    /// (so `init` keeps serving `/boot`; others wait with `wait_one`), and kills its job at the
    /// deadline. Then [`Hooks::ended`] and [`after_exit`] as for any end, and one line:
    /// `stopped {name} ({how}) in {ms} ms`, or `{name} did not stop within {s} s; killed`. A
    /// child that has already exited (its exit packet not handled yet) is found at once, never
    /// waited for. A child that is not running (ended, waiting for a restart, given up on) is
    /// not named.
    ///
    /// The exit packets of the children it stopped may still come on `ctx.port` (or, for
    /// `init`, from what its wait held): [`Children::packet`] finds no instance for them and
    /// does nothing.
    ///
    /// Returns the indices of the children it killed at their deadline (KuraFS 6J-5: `init`'s
    /// teardown before rescue switches in place only if the storage service exited in time).
    pub fn stop_all(&mut self, ctx: &Ctx, reason: u8) -> Vec<usize> {
        self.stop_all_with(ctx, reason, &mut NoHooks)
    }

    /// Begin a fresh supervision cycle for the same nodes after a complete
    /// stop. Keep their reserve jobs so they are never charged twice. Give
    /// the new timer and every process disjoint keys. An exit already queued
    /// on the port or held by init must never dispose of a new child.
    ///
    /// The caller reserves keys up to (excluding) `limit` and checks the
    /// stop and device drain. Failure leaves the group stopped.
    pub fn renew_after_stop(&mut self, limit: u64) -> Result<(), Error> {
        if self.running.iter().any(Option::is_some) || self.supervisor.next_deadline().is_some() {
            return Err(Error::Busy);
        }
        let stride = self.nodes.len() as u64 + 1;
        let base = self.key_base.checked_add(stride).ok_or(Error::Invalid)?;
        if base.checked_add(stride).is_none_or(|end| end > limit) {
            return Err(Error::Invalid);
        }
        let timer = timer_create()?;
        close(&[core::mem::replace(&mut self.timer, timer)]);
        self.timer_watched = false;
        self.key_base = base;
        let specs = self
            .nodes
            .iter()
            .map(|n| (ChildSpec { restart: n.restart }, Policy::from_node(n)))
            .collect();
        self.supervisor = Supervisor::new(specs, self.escalates);
        Ok(())
    }

    /// [`Children::stop_all`] with `hooks` (`devd`'s drivers).
    pub fn stop_all_with(&mut self, ctx: &Ctx, reason: u8, hooks: &mut impl Hooks) -> Vec<usize> {
        let mut killed = Vec::new();
        for i in self.supervisor.stop_all() {
            let Some(running) = self.running[i].take() else {
                continue;
            };
            let node = &self.nodes[i];
            let began = clock_get();
            let mut msg = [0u8; HEADER_LEN + 1];
            // A child gone already, or one whose channel is full, is waited for all the same.
            if let Ok(n) = (LifecycleStop { reason }).encode(&mut msg) {
                let _ = channel_write(running.lifecycle, &msg[..n], &[]);
            }
            let deadline = began.saturating_add(u64::from(node.stop_wait_s) * S);
            let exited = wait_exit(ctx, running.process, deadline);
            let took = clock_get().saturating_sub(began) / MS;
            if !exited {
                stop(&running);
                killed.push(i);
            }
            hooks.ended(ctx, i, node);
            let status = after_exit(ctx, &node.name, running);
            if exited {
                ctx.log(format_args!(
                    "stopped {} ({}) in {took} ms",
                    node.name,
                    How(status)
                ));
            } else {
                ctx.log(format_args!(
                    "{} did not stop within {} s; killed",
                    node.name, node.stop_wait_s
                ));
            }
        }
        // Nothing waits for a restart any more: the timer is cancelled.
        self.arm(ctx.port);
        killed
    }

    /// Child `i`'s instance ended: cleans up, logs, and asks the policy.
    fn exited(
        &mut self,
        ctx: &Ctx,
        i: usize,
        running: Running,
        hooks: &mut impl Hooks,
    ) -> Vec<Action> {
        let name = &self.nodes[i].name;
        // Before the job is cleaned up: what the supervisor kept for the instance may hold
        // charges of the job (`devd`'s DMA object holds the driver's pins).
        hooks.ended(ctx, i, &self.nodes[i]);
        let status = after_exit(ctx, name, running);
        let how = ended(&status);
        // The backoff counts from here: after the instance ended and its job was cleaned up.
        let now = clock_get();
        let actions = self.supervisor.exited(i, how, now);
        self.log_end(ctx, i, &How(status).to_string(), how, now);
        actions
    }

    /// Logs what the policy made of child `i`'s end (`how` it ended).
    fn log_end(&self, ctx: &Ctx, i: usize, how: &str, ended: Ended, now: u64) {
        let name = &self.nodes[i].name;
        let verb = if ended == Ended::Crash {
            "crashed"
        } else {
            "ended"
        };
        match self.supervisor.state(i) {
            ChildState::Waiting { until } => ctx.log(format_args!(
                "{name} {verb} ({how}); restart {} of {} in {} ms",
                self.supervisor.restarts(i),
                self.nodes[i].max_restarts,
                until.saturating_sub(now) / MS
            )),
            ChildState::Stopped => ctx.log(format_args!("{name} {verb} ({how}); not restarted")),
            // An escalating supervisor's policy emits no `GiveUp`, only the `Stop`s and
            // `Escalate`: the give-up is logged here.
            ChildState::GaveUp if self.escalates => {
                ctx.log(format_args!("{name} {verb} ({how}); gave up, escalating"))
            }
            // Logged with the `GiveUp` action.
            ChildState::GaveUp | ChildState::Running => {}
        }
    }

    /// Applies `actions` in order, and those their failures cause.
    fn apply(&mut self, ctx: &Ctx, actions: Vec<Action>, hooks: &mut impl Hooks) -> Outcome {
        let mut queue: alloc::collections::VecDeque<Action> = actions.into();
        // Each round either ends, or a start failed and the policy answered: a failed start
        // counts as a restart, so the cap ends the chain.
        while let Some(action) = queue.pop_front() {
            match action {
                Action::Start(i) => {
                    let key = self.key_base + 1 + i as u64;
                    let node = &self.nodes[i];
                    let held = &mut self.held;
                    let started = hooks.before_start(ctx, i, node).and_then(|extra| {
                        let started = match held_job(held, ctx, node) {
                            Ok(h) => start_child(ctx, node, key, &extra, h),
                            // `start_child` closes `extra` on its own failures; a held job
                            // that could not be made never reached it.
                            Err(e) => {
                                close(&extra.iter().map(|&(_, h)| h).collect::<Vec<_>>());
                                Err(e)
                            }
                        };
                        if started.is_err() {
                            hooks.ended(ctx, i, node);
                        }
                        started
                    });
                    match started {
                        Ok(running) => {
                            self.running[i] = Some(running);
                            hooks.started(ctx, i, &self.nodes[i]);
                        }
                        Err(e) => {
                            ctx.log(format_args!("cannot start {}: {e}", self.nodes[i].name));
                            let now = clock_get();
                            let more = self.supervisor.exited(i, Ended::Crash, now);
                            self.log_end(ctx, i, "not started", Ended::Crash, now);
                            queue.extend(more);
                        }
                    }
                }
                Action::Stop(i) => {
                    if let Some(running) = self.running[i].take() {
                        stop(&running);
                        hooks.ended(ctx, i, &self.nodes[i]);
                        let status = after_exit(ctx, &self.nodes[i].name, running);
                        ctx.log(format_args!(
                            "stopped {} ({})",
                            self.nodes[i].name,
                            How(status)
                        ));
                    }
                }
                Action::GiveUp(i) => ctx.log(format_args!("gave up on {}", self.nodes[i].name)),
                Action::Escalate => return Outcome::Escalate,
            }
        }
        self.arm(ctx.port);
        Outcome::Continue
    }

    /// Sets the timer to the earliest pending restart (or cancels it) and watches it on
    /// `port`.
    fn arm(&mut self, port: Handle) {
        match self.supervisor.next_deadline() {
            Some(deadline) => {
                let _ = timer_set(self.timer, deadline);
                if !self.timer_watched {
                    self.timer_watched =
                        wait_async(self.timer, SIG_SIGNALED, port, self.key_base).is_ok();
                }
            }
            None => {
                let _ = timer_cancel(self.timer);
            }
        }
    }
}
