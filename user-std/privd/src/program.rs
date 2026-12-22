//! The program: the serving loop and the workers (see `main.rs`).

use std::collections::BTreeMap;
use std::os::sumi::handle::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle};
use std::os::sumi::process::{ChildExt, CommandExt};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use privd::{
    AccountChanges, AccountGrant, Decision, How, Names, Outcome, Pending, Privilege, RootAccount,
    RootViews, Snapshots, Wanted, Who, add_user_request, device_grant, home_of, net_grant,
    outcome_line, root_environment, startup_parts,
};
use sumi_abi::{JOB_RIGHTS, LOG_INFO, LOG_WARN, OPENED_PROCESS_RIGHTS, rights};
use sumi_accounts::Zeroizing;
use sumi_config::session_view::{self, VIEW_QUOTA_PAGES};
use sumi_policy::Rule;
use sumi_proto::accounts::{
    GetGroup, GroupKey, GroupReply, GroupsOf, GroupsReply, LookupName, LookupUid, RemoveUser,
    UserReply,
};
use sumi_proto::accounts::{Verify, VerifyReply};
use sumi_proto::dir::DIRECTORY;
use sumi_proto::header::{Header, set_txid};
use sumi_proto::homes::{MakeHome, RemoveHome};
use sumi_proto::net::Sockets;
use sumi_proto::privilege::{REQUEST, RUN_AS_ROOT, Request, RunAsRoot, RunAsRootReply};
use sumi_proto::screen::{ANSWER_PASSWORD, Prompt, PromptReply};
use sumi_proto::sessions::{
    EndSessionsOfUid, SessionOf, SessionReply, SessionsCount, SessionsOfUid,
};
use sumi_proto::{
    BAD_MESSAGE, BUSY, CANCELLED, EXISTS, NO_SPACE, NOT_FOUND, OK, Status, UNAVAILABLE,
    UNSUPPORTED, from_error, kind,
};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, MsgInfo, PACKET_USER, Packet, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER,
    bootstrap, call, channel_create, channel_read, channel_write, clock_get, deadline_after,
    handle_close, handle_duplicate, job_list, log_write, ns, port_create, port_queue, port_wait,
    process_info, quota_create, quota_used, wait_async,
};

const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000 * MS;
/// How long a call to a service (`nsd`, `logind`, `accountd`, `devd`) may take.
const CALL_NS: u64 = 5 * SECOND;
/// How long `accountd` may take to check a password: its rate limit may delay a check by up
/// to 30 s, and the check itself comes after (task 5 review M6).
const VERIFY_NS: u64 = 60 * SECOND;
/// How long `kurafsd` may take to make or remove a home. The 60 s was sized when `ramfsd` held
/// the homes (`-r` of a full quarter: some 43 000 nodes); removing a Kura volume is one call,
/// with the freeing walk left to later commits, but nobody has measured it: measure it again.
const HOMES_NS: u64 = 60 * SECOND;
/// How long the admin box may wait for the user before it counts as cancelled.
const PROMPT_NS: u64 = 120 * SECOND;
/// How long the services the policy's names need may take to appear at start.
const START_NS: u64 = 10 * SECOND;
/// The most requests decided at once.
pub const WORKERS_MAX: usize = 8;
/// A worker's stack.
const WORKER_STACK: usize = 256 << 10;
/// The port key of a worker's "done" packet (below the server's keys).
const KEY_DONE: u64 = 1;
/// Its lifecycle channel (shutdown spec §6.5).
const KEY_LIFECYCLE: u64 = 2;
/// The first port key of a process list's channel (phase 7.6 Task 4c: `privd` watches each
/// one it made for its reader's end, [`Snapshots`]); each gets its own, counting up, below the
/// server's keys (`serve::KEY_BASE`, 2^62).
const KEY_LIST_FIRST: u64 = 1 << 32;
/// A worker's own port keys while its box is up: the answer, and its request withdrawn.
const KEY_ANSWER: u64 = 1;
const KEY_WITHDRAWN: u64 = 2;
/// The most bytes of a reply `privd` reads.
const REPLY_MAX: usize = 4096;

const POLICY_PATH: &str = "/boot/etc/policy.conf";
/// The system image in `privd`'s own view: what a program it starts as root gets as `sys`.
const SYS_PATH: &str = "/sys";
const ACCOUNTS_PATH: &str = "/svc/accounts";
const VERIFY_PATH: &str = "/admin/accounts/verify";
const ADMIN_ACCOUNTS_PATH: &str = "/admin/accounts/admin";
const DEVICES_PATH: &str = "/admin/devices";
/// `netd`'s admin node (phase 11 spec §5.4): listen and configure grants, and every app's
/// sockets for `net.sockets` (phase 11 milestone 4).
const NETD_PATH: &str = "/admin/net";
const SESSIONS_PATH: &str = "/admin/sessions";
/// `kurafsd`'s homes node (phase 7.6 spec §5.2), in `privd`'s view alone (F1).
const HOMES_PATH: &str = "/admin/homes";
const PROMPT_PATH: &str = "/admin/display/prompt";

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// `h`, owned (for `CommandExt::handle`).
fn owned(h: Handle) -> OwnedHandle {
    // SAFETY: `h` is a handle of this process that nothing here uses or closes after this:
    // the command takes it.
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}

/// The serving loop's side of a waiting request (ruling T5-I1): [`Waker::cancel`] tells its
/// worker the requester left.
struct Waker {
    flag: Arc<AtomicBool>,
    /// Closing it wakes the worker from its box.
    wake: Handle,
}

impl Waker {
    fn cancel(self) {
        self.flag.store(true, Ordering::SeqCst);
        close(&[self.wake]);
    }

    /// Done: nothing to tell.
    fn drop_quietly(self) {
        close(&[self.wake]);
    }
}

/// A worker's side: whether its requester left, and the end that sees `PEER_CLOSED` then.
struct Watch {
    flag: Arc<AtomicBool>,
    end: Handle,
}

impl Watch {
    fn withdrawn(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        close(&[self.end]);
    }
}

/// A waker and its watch.
fn watch_pair() -> Option<(Waker, Watch)> {
    let (wake, end) = channel_create().ok()?;
    let flag = Arc::new(AtomicBool::new(false));
    Some((
        Waker {
            flag: Arc::clone(&flag),
            wake,
        },
        Watch { flag, end },
    ))
}

/// What the box came to.
enum Boxed {
    /// Enter: what was typed.
    Password(Zeroizing<Vec<u8>>),
    /// Esc, or no answer in time.
    Cancelled,
    /// The requester left: the box was taken down; whatever it would answer counts for nothing.
    Withdrawn,
}

/// What a worker needs, shared.
struct Shared {
    log: Handle,
    /// A connection to the root of `privd`'s view.
    view: Handle,
    authority: Handle,
    privilege: Mutex<Privilege>,
    /// The serving loop's port: a process list's reader end is watched on it.
    port: Handle,
    /// The views of the live root programs per requesting app (phase 7.6 Task 1, ruling 76-C8
    /// I9; final fix wave, ruling 76-final-A): each held as a `READ` duplicate of the quota its
    /// deposit is paid from ([`Shared::root_view`]), closed once the view has ended.
    root_views: Mutex<RootViews<Handle>>,
    /// The unread process and socket lists per requesting app (phase 7.6 Task 4c fix round
    /// 1, ruling 76-T4c-snap; `net.sockets` since phase 11 milestone 4).
    snapshots: Mutex<Snapshots>,
    /// The lists watched, by port key: the requesting app, and `privd`'s end of the list's
    /// channel (closed when the requester's end closes, `PEER_CLOSED`).
    lists: Mutex<BTreeMap<u64, (u64, Handle)>>,
    /// The next key of a list's channel.
    next_key: AtomicU64,
    /// The one account change under way (phase 7.6, ruling 76-D9): taken by a worker once the
    /// policy allows the change, handed to its grant or freed by the serving loop.
    changes: Mutex<AccountChanges>,
    /// The process list (`init`'s grant `process_list`, phase 7.6 spec §5.4): the root job,
    /// list and describe only. `processes.list` answers with a snapshot taken through it;
    /// the handle itself never leaves `privd`. `None` if `init` gave none: the action fails.
    process_list: Option<Handle>,
}

impl Shared {
    /// Changes the account lock (the serving loop's side of it).
    fn account_changes(&self, change: impl FnOnce(&mut AccountChanges)) {
        if let Ok(mut c) = self.changes.lock() {
            change(&mut c);
        }
    }

    fn say(&self, level: u8, args: std::fmt::Arguments<'_>) {
        let _ = log_write(self.log, level, &args.to_string());
    }

    /// Opens `path`, sends `request` (its handles go with it) and waits until `deadline` for
    /// the reply: its status, bytes and handles. The connection is closed after.
    fn call(
        &self,
        path: &str,
        request: &mut [u8],
        handles: &[Handle],
        reply: &mut [u8],
        deadline: u64,
    ) -> Result<(Status, usize, Vec<Handle>), String> {
        let conn = match ns::open(self.view, path, 0, deadline_after(CALL_NS)) {
            Ok((conn, _)) => conn,
            Err(s) => {
                close(handles);
                return Err(format!("{path}: {}", StatusName(s)));
            }
        };
        let mut got = [Handle(0); sumi_abi::MSG_MAX_HANDLES];
        let called = call(conn, request, handles, reply, &mut got, deadline);
        close(&[conn]);
        let info = called.map_err(|e| format!("{path}: {e:?}"))?;
        let len = (info.bytes as usize).min(reply.len());
        let got = got[..(info.handles as usize).min(got.len())].to_vec();
        match Header::decode(&reply[..len]) {
            Ok(h) => Ok((h.status, len, got)),
            Err(s) => {
                close(&got);
                Err(format!("{path}: {}", StatusName(s)))
            }
        }
    }

    /// Looks up the policy's names not found yet, if a round is due ([`Privilege::names_due`]:
    /// at most one every `NAMES_RETRY_NS`, final review I2), waiting up to `open_ns` for
    /// `/svc/accounts`; logs each stretch of names not found once (`… match nobody`) and
    /// their being found.
    fn refresh_names(&self, open_ns: u64) {
        let due = match self.privilege.lock() {
            Ok(mut p) => p.names_due(clock_get()),
            Err(_) => None,
        };
        let Some((users, groups)) = due else {
            return;
        };
        let (mut uids, mut gids) = (BTreeMap::new(), BTreeMap::new());
        if let Ok((conn, _)) = ns::open_wait(self.view, ACCOUNTS_PATH, 0, deadline_after(open_ns)) {
            let ask = |req: Result<Vec<u8>, String>| -> Option<Vec<u8>> {
                let mut req = req.ok()?;
                let mut reply = vec![0u8; REPLY_MAX];
                let mut handles = [Handle(0); sumi_abi::MSG_MAX_HANDLES];
                let info = call(
                    conn,
                    &mut req,
                    &[],
                    &mut reply,
                    &mut handles,
                    deadline_after(CALL_NS),
                )
                .ok()?;
                close(&handles[..(info.handles as usize).min(handles.len())]);
                reply.truncate(info.bytes as usize);
                (Header::decode(&reply).ok()?.status == OK).then_some(reply)
            };
            for name in users {
                let found = ask(encode(|b| LookupName { name: &name }.encode(b)))
                    .and_then(|r| UserReply::decode(&r).ok().map(|u| u.user.uid));
                if let Some(uid) = found {
                    uids.insert(name, uid);
                }
            }
            for name in groups {
                let key = GroupKey::Name(&name);
                let found = ask(encode(|b| GetGroup { key }.encode(b)))
                    .and_then(|r| GroupReply::decode(&r).ok().map(|g| g.gid));
                if let Some(gid) = found {
                    gids.insert(name, gid);
                }
            }
            close(&[conn]);
        }
        let news = match self.privilege.lock() {
            Ok(mut p) => p.names_found(&uids, &gids),
            Err(_) => None,
        };
        match news {
            Some(Names::Missing(missing)) => {
                for m in missing {
                    self.say(
                        LOG_WARN,
                        format_args!(
                            "{POLICY_PATH}: no {m}: its lines match nobody until it is found"
                        ),
                    );
                }
            }
            Some(Names::AllFound) => {
                self.say(LOG_INFO, format_args!("{POLICY_PATH}: every name found"));
            }
            None => {}
        }
    }

    /// The session of `app`, as `logind` says (`None`: in no session).
    fn session_of(&self, app: u64) -> Result<Option<SessionReply>, String> {
        let mut req = encode(|b| SessionOf { app }.encode(b))?;
        let mut reply = vec![0u8; REPLY_MAX];
        let (status, len, handles) = self.call(
            SESSIONS_PATH,
            &mut req,
            &[],
            &mut reply,
            deadline_after(CALL_NS),
        )?;
        close(&handles);
        match status {
            OK => SessionReply::decode(&reply[..len])
                .map(Some)
                .map_err(|s| format!("sessions: {}", StatusName(s))),
            NOT_FOUND => Ok(None),
            s => Err(format!("sessions: {}", StatusName(s))),
        }
    }

    /// The name of the account `uid` (`None`: no account).
    fn name_of(&self, uid: u32) -> Result<Option<String>, String> {
        let mut req = encode(|b| LookupUid { uid }.encode(b))?;
        let mut reply = vec![0u8; REPLY_MAX];
        let (status, len, handles) = self.call(
            ACCOUNTS_PATH,
            &mut req,
            &[],
            &mut reply,
            deadline_after(CALL_NS),
        )?;
        close(&handles);
        match status {
            OK => UserReply::decode(&reply[..len])
                .map(|u| Some(u.user.name.to_string()))
                .map_err(|s| format!("accounts: {}", StatusName(s))),
            NOT_FOUND => Ok(None),
            s => Err(format!("accounts: {}", StatusName(s))),
        }
    }

    /// The groups of `uid` as `accountd` has them now (`GROUPS_OF`, the primary first), or
    /// `None` if it does not answer them: what the policy's group test reads besides the stamp
    /// (phase 7.6 Task 1, ruling 76-C8 I10; `None` passes no group test).
    fn groups_of(&self, uid: u32) -> Option<Vec<u32>> {
        let mut req = encode(|b| GroupsOf { uid }.encode(b)).ok()?;
        let mut reply = vec![0u8; REPLY_MAX];
        let (status, len, handles) = self
            .call(
                ACCOUNTS_PATH,
                &mut req,
                &[],
                &mut reply,
                deadline_after(CALL_NS),
            )
            .ok()?;
        close(&handles);
        (status == OK)
            .then(|| GroupsReply::decode(&reply[..len]).ok())
            .flatten()
            .map(|g| g.gids)
    }

    /// Root's home and shell (`LOOKUP_UID 0`), for a root program's environment; `HOME=/`
    /// and the image's shell if `accountd` has no such account or does not answer.
    fn root_account(&self) -> RootAccount {
        // The system's zone, for the `TZ` of a root program whose asker's is no rule.
        let zone = sumi_config::console::load(sumi_config::console::read_conf(|path| {
            std::fs::read(path).map_err(|e| e.to_string())
        }))
        .0
        .timezone;
        let looked_up = encode(|b| LookupUid { uid: 0 }.encode(b)).and_then(|mut req| {
            let mut reply = vec![0u8; REPLY_MAX];
            let (status, len, handles) = self.call(
                ACCOUNTS_PATH,
                &mut req,
                &[],
                &mut reply,
                deadline_after(CALL_NS),
            )?;
            close(&handles);
            if status != OK {
                return Err(format!("accounts: {}", StatusName(status)));
            }
            UserReply::decode(&reply[..len])
                .map(|u| RootAccount::new(u.user.home, u.user.shell).with_zone(&zone))
                .map_err(|s| format!("accounts: {}", StatusName(s)))
        });
        looked_up.unwrap_or_else(|why| {
            self.say(LOG_WARN, format_args!("root's account: {why}; HOME=/"));
            RootAccount::default().with_zone(&zone)
        })
    }

    /// The names in the directory `dir` of `privd`'s view (none if it cannot be read).
    fn names_in(&self, dir: &str) -> Vec<String> {
        let Ok((conn, _)) = ns::open(self.view, dir, 0, deadline_after(CALL_NS)) else {
            return Vec::new();
        };
        let names = ns::read_dir(conn, deadline_after(CALL_NS))
            .map(|entries| entries.into_iter().map(|(name, _)| name).collect())
            .unwrap_or_default();
        close(&[conn]);
        names
    }

    /// A view for a root program (phase 7.6 Task 1; spec §5.1 item 2, ruling 76-D1): derived
    /// from `privd`'s own with the session keep list ([`session_view::KEEP`], those bound
    /// now), paid by a quota of `privd`'s own job ([`VIEW_QUOTA_PAGES`]); with a `READ`
    /// duplicate of that quota, the view's token in [`RootViews`] (final fix wave, ruling
    /// 76-final-A). `privd` keeps no connection to the view: the program holds it, and
    /// whatever it hands it to (its background children), and it lives until the last of
    /// those closes; `nsd` then frees its deposit, so `quota_used` of the token is 0 from then
    /// on ([`views_ended`]), and only then.
    fn root_view(&self) -> Result<(Handle, Handle), String> {
        let mut tries = 2;
        loop {
            tries -= 1;
            let (mut keep, _) = session_view::keeps(|dir| self.names_in(dir));
            keep.extend_from_slice(session_view::ROOT_EXTRA);
            let quota = quota_create(VIEW_QUOTA_PAGES).map_err(|e| format!("quota: {e:?}"))?;
            let token = handle_duplicate(quota, rights::READ).map_err(|e| {
                close(&[quota]);
                format!("quota: {e:?}")
            })?;
            match ns::derive(self.view, &keep, &[], quota, deadline_after(CALL_NS)) {
                Ok(view) => return Ok((view, token)),
                // One was unbound since it was looked up.
                Err(s) if s == NOT_FOUND && tries > 0 => close(&[token]),
                Err(s) => {
                    close(&[token]);
                    return Err(format!("its view: {}", StatusName(s)));
                }
            }
        }
    }

    /// Admits a root program of `app` ([`RootViews::admit`]), once every view that has ended
    /// is forgotten: `BUSY` past [`privd::ROOT_PROGRAMS_PER_APP`] live views.
    fn admit_root(&self, app: u64) -> Result<(), Status> {
        let mut views = self.root_views.lock().map_err(|_| UNAVAILABLE)?;
        views_ended(&mut views);
        views.admit(app)
    }

    /// Whether `app` holds as many live views of root programs as it may (refused before any
    /// box then), once every view that has ended is forgotten.
    fn roots_full(&self, app: u64) -> bool {
        self.root_views.lock().map_or(true, |mut views| {
            views_ended(&mut views);
            views.full(app)
        })
    }

    /// The place [`Shared::admit_root`] took for `app` is given back: no view was made.
    fn root_unmade(&self, app: u64) {
        if let Ok(mut views) = self.root_views.lock() {
            views.unmade(app);
        }
    }

    /// Shows the admin box and waits for it, or for `watch` to say the requester left (then
    /// the box comes down at once: closing the prompt connection takes it away, `dispd`'s
    /// `prompts_gone`).
    fn prompt(
        &self,
        ask: &privd::Ask,
        user: &str,
        watch: &Watch,
    ) -> Result<Boxed, (Status, String)> {
        let prompt = Prompt {
            ticket: ask.ticket,
            program: &ask.program,
            user,
            action: &ask.action,
        };
        let mut req = encode(|b| prompt.encode(b)).map_err(|w| (UNAVAILABLE, w))?;
        set_txid(&mut req, 1).map_err(|s| (s, "the box: txid".into()))?;
        let conn = ns::open(self.view, PROMPT_PATH, 0, deadline_after(CALL_NS))
            .map(|(c, _)| c)
            .map_err(|s| (UNAVAILABLE, format!("{PROMPT_PATH}: {}", StatusName(s))))?;
        let port = match port_create() {
            Ok(p) => p,
            Err(e) => {
                close(&[conn]);
                return Err((UNAVAILABLE, format!("port: {e:?}")));
            }
        };
        let boxed = wait_box(conn, port, &req, watch);
        close(&[conn, port]);
        boxed
    }

    /// Whether `password` is `user`'s, whose uid must be `uid`.
    fn verify(&self, user: &str, uid: u32, password: &[u8]) -> Result<bool, String> {
        Ok(self.verify_name(user, password)? == Some(uid))
    }

    /// The uid of the account `user` if `password` is its password (`accountd`'s `VERIFY`,
    /// which verifies a dummy hash for a name with no account); `None` if refused.
    fn verify_name(&self, user: &str, password: &[u8]) -> Result<Option<u32>, String> {
        let verify = Verify {
            name: user,
            password,
        };
        let mut req = Zeroizing::new(encode(|b| verify.encode(b))?);
        let mut reply = vec![0u8; REPLY_MAX];
        let (status, len, handles) = self.call(
            VERIFY_PATH,
            &mut req,
            &[],
            &mut reply,
            deadline_after(VERIFY_NS),
        )?;
        close(&handles);
        if status == from_error(Error::AccessDenied) {
            return Ok(None);
        }
        if status != OK {
            return Err(format!("verify: {}", StatusName(status)));
        }
        let v =
            VerifyReply::decode(&reply[..len]).map_err(|s| format!("verify: {}", StatusName(s)))?;
        Ok(Some(v.user.uid))
    }

    /// One restart of `driver`, counted for `who`'s app (ruling K4): `devd`'s grant.
    fn power(&self, restart: bool) -> Result<(), (Status, String)> {
        use sumi_proto::power::*;
        let action = if restart {
            ACTION_REBOOT
        } else {
            ACTION_POWER_OFF
        };
        let mut bytes = [0; 64];
        let n = Schedule {
            action,
            delay_s: 0,
            message: "",
        }
        .encode(&mut bytes)
        .map_err(|s| (s, "encode power request".into()))?;
        let (s, _, handles) = self
            .call(
                sumi_config::POWER_NODE,
                &mut bytes[..n],
                &[],
                &mut [0; 64],
                deadline_after(CALL_NS),
            )
            .map_err(|why| (UNAVAILABLE, why))?;
        close(&handles);
        if s == OK {
            Ok(())
        } else {
            Err((s, format!("shutdown: {}", StatusName(s))))
        }
    }
    fn grant_restart(&self, who: &Who, driver: &str) -> Result<Handle, (Status, String)> {
        let mut req =
            encode(|b| device_grant(who, driver).encode(b)).map_err(|w| (UNAVAILABLE, w))?;
        let mut reply = vec![0u8; REPLY_MAX];
        let (status, _, handles) = self
            .call(
                DEVICES_PATH,
                &mut req,
                &[],
                &mut reply,
                deadline_after(CALL_NS),
            )
            .map_err(|w| (UNAVAILABLE, w))?;
        match (status, handles.as_slice()) {
            (OK, &[granted]) => Ok(granted),
            _ => {
                close(&handles);
                let s = if status == OK { BAD_MESSAGE } else { status };
                Err((s, format!("devd: {}", StatusName(s))))
            }
        }
    }

    /// `netd`'s grant for `wanted` (`net.listen`, `net.configure`), counted for `who`'s app:
    /// the client end of a grant channel whose other end `netd` keeps, handed to the requester
    /// as `devd`'s restart grant is.
    fn grant_net(&self, who: &Who, wanted: &Wanted) -> Result<Handle, (Status, String)> {
        let grant = net_grant(who, wanted).ok_or((BAD_MESSAGE, "not a net action".into()))?;
        let mut req = encode(|b| grant.encode(b)).map_err(|w| (UNAVAILABLE, w))?;
        let mut reply = vec![0u8; REPLY_MAX];
        let (status, _, handles) = self
            .call(
                NETD_PATH,
                &mut req,
                &[],
                &mut reply,
                deadline_after(CALL_NS),
            )
            .map_err(|w| (UNAVAILABLE, w))?;
        match (status, handles.as_slice()) {
            (OK, &[granted]) => Ok(granted),
            _ => {
                close(&handles);
                let s = if status == OK { BAD_MESSAGE } else { status };
                Err((s, format!("netd: {}", StatusName(s))))
            }
        }
    }

    /// The uid and gid of the user `name` (`LOOKUP_NAME`; `None`: no such user).
    fn user_named(&self, name: &str) -> Result<Option<(u32, u32)>, String> {
        let mut req = encode(|b| LookupName { name }.encode(b))?;
        let mut reply = vec![0u8; REPLY_MAX];
        let (status, len, handles) = self.call(
            ACCOUNTS_PATH,
            &mut req,
            &[],
            &mut reply,
            deadline_after(CALL_NS),
        )?;
        close(&handles);
        match status {
            OK => UserReply::decode(&reply[..len])
                .map(|u| Some((u.user.uid, u.user.gid)))
                .map_err(|s| format!("accounts: {}", StatusName(s))),
            NOT_FOUND => Ok(None),
            s => Err(format!("accounts: {}", StatusName(s))),
        }
    }

    /// How many sessions the user `uid` has, as `logind` says (`SESSIONS_OF_UID`).
    fn sessions_of_uid(&self, uid: u32) -> Result<u32, String> {
        let mut req = encode(|b| SessionsOfUid { uid }.encode(b))?;
        let mut reply = vec![0u8; REPLY_MAX];
        let (status, len, handles) = self.call(
            SESSIONS_PATH,
            &mut req,
            &[],
            &mut reply,
            deadline_after(CALL_NS),
        )?;
        close(&handles);
        match status {
            OK => SessionsCount::decode(&reply[..len])
                .map(|c| c.count)
                .map_err(|s| format!("sessions: {}", StatusName(s))),
            s => Err(format!("sessions: {}", StatusName(s))),
        }
    }

    /// The user `uid` is removed: `logind` looks each of its sessions up again and ends those
    /// whose account is gone (`END_SESSIONS_OF_UID`). If it cannot be asked, that is said:
    /// the removal stands, and a session that raced it may stay until it ends.
    fn end_sessions_of_uid(&self, uid: u32) {
        let mut reply = vec![0u8; REPLY_MAX];
        let asked = encode(|b| EndSessionsOfUid { uid }.encode(b)).and_then(|mut req| {
            self.call(
                SESSIONS_PATH,
                &mut req,
                &[],
                &mut reply,
                deadline_after(CALL_NS),
            )
        });
        match asked {
            Ok((OK, _, handles)) => close(&handles),
            Ok((s, _, handles)) => {
                close(&handles);
                self.say(
                    LOG_WARN,
                    format_args!(
                        "the sessions of uid {uid} not looked up again: {}",
                        StatusName(s)
                    ),
                );
            }
            Err(why) => self.say(
                LOG_WARN,
                format_args!("the sessions of uid {uid} not looked up again: {why}"),
            ),
        }
    }

    /// Sends `request` (`MAKE_HOME` or `REMOVE_HOME`) to `kurafsd`'s homes node: its status
    /// (`UNAVAILABLE`, said, if it cannot be asked).
    fn homes(&self, mut request: Vec<u8>) -> Status {
        let mut reply = vec![0u8; REPLY_MAX];
        match self.call(
            HOMES_PATH,
            &mut request,
            &[],
            &mut reply,
            deadline_after(HOMES_NS),
        ) {
            Ok((status, _, handles)) => {
                close(&handles);
                status
            }
            Err(why) => {
                self.say(LOG_WARN, format_args!("{why}"));
                UNAVAILABLE
            }
        }
    }

    /// Sends `request` to `accountd`'s admin node, on a connection of its own (each admin
    /// connection makes one change): its status and its reply's bytes (`UNAVAILABLE`, said,
    /// if it cannot be asked).
    fn admin(&self, request: &mut [u8]) -> (Status, Vec<u8>) {
        let mut reply = vec![0u8; REPLY_MAX];
        match self.call(
            ADMIN_ACCOUNTS_PATH,
            request,
            &[],
            &mut reply,
            deadline_after(VERIFY_NS),
        ) {
            Ok((status, len, handles)) => {
                close(&handles);
                reply.truncate(len);
                (status, reply)
            }
            Err(why) => {
                self.say(LOG_WARN, format_args!("{why}"));
                (UNAVAILABLE, Vec::new())
            }
        }
    }

    /// Acts on `request`, the one request the account grant for `kind` let through (phase 7.6
    /// spec §5.2): its status, and for an added user the `UserReply` to answer with. One runs
    /// at a time ([`AccountChanges`]), so no other change comes between its steps.
    fn account_change(&self, kind: &Wanted, request: &mut [u8]) -> (Status, Option<Vec<u8>>) {
        let (status, reply) = match kind {
            Wanted::SetPassword(user) => (self.set_password(user, request), None),
            Wanted::AddUser(name) => self.add_user(name, request),
            Wanted::RemoveUser { name, files } => (self.remove_user(name, *files), None),
            // `SET_GROUPS` with exactly the box's list (the grant checked it): `accountd`
            // refuses a system account, an unknown group and a 17th (I4).
            Wanted::SetGroups { .. } => (self.admin(request).0, None),
            _ => (BAD_MESSAGE, None),
        };
        if !matches!(kind, Wanted::SetPassword(_)) {
            self.say(
                LOG_INFO,
                format_args!("{}: {}", kind.words(), StatusName(status)),
            );
        }
        (status, reply)
    }

    /// `accounts.add NAME` (spec §5.2 steps 2 to 5, ruling 76-C8 K1): `privd`'s own `ADD_USER`
    /// from the name and the tool's full name; no home of that name may exist; then the home
    /// for the uid and gid `accountd` picked. If the home cannot be made, the user is removed
    /// again (a second admin connection: the first is spent) and the home's status answered.
    fn add_user(&self, name: &str, request: &[u8]) -> (Status, Option<Vec<u8>>) {
        let Some(mut add) = add_user_request(name, request) else {
            return (BAD_MESSAGE, None);
        };
        let home = home_of(name);
        match ns::open(self.view, &home, 0, deadline_after(CALL_NS)) {
            Ok((conn, _)) => {
                close(&[conn]);
                return (EXISTS, None);
            }
            Err(s) if s == NOT_FOUND => {}
            // Someone's home, whom root may not enter (F1 has no root exception).
            Err(s) if s == from_error(Error::AccessDenied) => return (EXISTS, None),
            Err(s) => {
                self.say(LOG_WARN, format_args!("{home}: {}", StatusName(s)));
                return (UNAVAILABLE, None);
            }
        }
        let (status, reply) = self.admin(&mut add);
        if status != OK {
            return (status, None);
        }
        let ids = UserReply::decode(&reply).map(|u| (u.user.uid, u.user.gid));
        let made = match ids {
            Ok((uid, gid)) => {
                let again = false;
                match encode(|b| {
                    MakeHome {
                        name,
                        uid,
                        gid,
                        again,
                    }
                    .encode(b)
                }) {
                    Ok(req) => self.homes(req),
                    Err(_) => BAD_MESSAGE,
                }
            }
            Err(s) => s,
        };
        if made == OK {
            return (OK, Some(reply));
        }
        // Rolled back: the user goes again.
        let undone = encode(|b| RemoveUser { name }.encode(b))
            .map_or(BAD_MESSAGE, |mut req| self.admin(&mut req).0);
        self.say(
            LOG_WARN,
            format_args!(
                "{home}: {}; the user removed again: {}",
                StatusName(made),
                StatusName(undone)
            ),
        );
        (made, None)
    }

    /// One serialized account operation. A persistent accountd coordinates
    /// the durable detach. Only legacy RAM-only boots use the homes endpoint.
    fn remove_user(&self, name: &str, files: bool) -> Status {
        let uid = match self.user_named(name) {
            Ok(Some((uid, _))) => uid,
            Ok(None) => return NOT_FOUND,
            Err(why) => {
                self.say(LOG_WARN, format_args!("{why}"));
                return UNAVAILABLE;
            }
        };
        if sumi_accounts::system_account(uid) {
            return from_error(Error::Invalid);
        }
        match self.sessions_of_uid(uid) {
            Ok(0) => {}
            Ok(_) => return BUSY,
            Err(why) => {
                self.say(LOG_WARN, format_args!("{why}"));
                return UNAVAILABLE;
            }
        }
        let request = || {
            encode(|b| {
                RemoveHome {
                    name,
                    uid,
                    recursive: files,
                }
                .encode(b)
            })
        };
        let mut removed = request().map_or(BAD_MESSAGE, |mut req| self.admin(&mut req).0);
        if removed == UNSUPPORTED {
            match request().map_or(BAD_MESSAGE, |req| self.homes(req)) {
                OK | NOT_FOUND => {}
                s => return s,
            }
            removed = encode(|b| RemoveUser { name }.encode(b))
                .map_or(BAD_MESSAGE, |mut req| self.admin(&mut req).0);
        }
        // Recheck racing logins even if the outcome was lost.
        if matches!(removed, OK | UNAVAILABLE | sumi_proto::IO) {
            self.end_sessions_of_uid(uid);
        }
        removed
    }

    /// Passes `request`, a `SET_PASSWORD` an [`AccountGrant`] let through, on to `accountd`'s
    /// admin node: its status.
    fn set_password(&self, user: &str, request: &mut [u8]) -> Status {
        let mut reply = vec![0u8; REPLY_MAX];
        let called = self.call(
            ADMIN_ACCOUNTS_PATH,
            request,
            &[],
            &mut reply,
            deadline_after(VERIFY_NS),
        );
        let status = match called {
            Ok((status, _, handles)) => {
                close(&handles);
                status
            }
            Err(why) => {
                self.say(LOG_WARN, format_args!("the password of {user}: {why}"));
                UNAVAILABLE
            }
        };
        self.say(
            LOG_INFO,
            format_args!("the password of {user}: {}", StatusName(status)),
        );
        status
    }

    /// Starts `run`'s program as root in the caller's job for `who` (the stamp), whose account
    /// is `user`: the reply's handles (the process and the child's `ctl`) and its pid. The
    /// caller's handles go to the child, but for its `ns`, which is closed unread; if nothing
    /// was started, `run` comes back with the error (its handles are the caller's again).
    ///
    /// **The system's view and a fresh environment** (phase 7.6 Task 1; spec §5.1; the owner's
    /// ruling R4, invariant A8). The program's `ns` is a view `privd` derives from its own
    /// with the session keep list ([`Shared::root_view`]), so every file it and its children
    /// reach and every program they start is the system's as a session sees it, never a view
    /// the asker made. Its environment is built here ([`root_environment`]): `PATH=/bin:/usr/local/bin:/usr/bin`,
    /// root's `HOME`, the asker's `TERM`, `LANG`, `LC_*` and a `TZ` naming no file, and
    /// nothing else of the asker's. The asker still chooses the arguments and the working
    /// directory (kept as a path, unchecked: if root cannot enter it, the program's relative
    /// paths fail there as on Linux), and the box shows the command line.
    ///
    /// **The three locks** (phase 7.7 Task 8, invariant A8), for the program itself: no `LD_*`
    /// variable (a subset of the fresh environment), its start is marked (`secure`; the
    /// caller's own flags are never passed on), and it gets a connection to `/sys` opened here,
    /// in `privd`'s own view, as the handle `sys`, through which a marked C program takes the
    /// system image. All three or no start: without `/sys` the run is refused with the
    /// handles back, never started marked and without `sys`, nor unmarked.
    ///
    /// **At most [`privd::ROOT_PROGRAMS_PER_APP`] live views per requesting app** (ruling 76-C8
    /// I9; final fix wave, ruling 76-final-A): admitted before anything is made (`BUSY` past
    /// that, the handles back), its place held by the view's token from the derive on
    /// ([`Shared::root_view`]) until the view has ended, not the program ([`views_ended`]).
    fn run_as_root(
        &self,
        run: Run,
        who: &Who,
        user: &str,
    ) -> Result<(u64, [Handle; 2]), (Status, String, Option<Run>)> {
        let [job, ns, tty, fd0, fd1, fd2] = run.handles;
        // Both were read before the box (task 5 review M3, M4); read again here, as the
        // request was.
        let (Some(parts), Some(path)) =
            (startup_parts(&run.startup), privd::program_path(&run.path))
        else {
            return Err((BAD_MESSAGE, "its start-up message".into(), Some(run)));
        };
        let privd::StartupParts {
            args,
            env,
            cwd,
            terminal,
        } = parts;
        // Its place among the app's live views, taken first: a failure before the view is
        // made gives it back; after, the view's token holds it until the view has ended
        // (closing the view on a failure ends it).
        if let Err(status) = self.admit_root(who.app) {
            let why = format!(
                "{} root programs of this session are running",
                privd::ROOT_PROGRAMS_PER_APP
            );
            return Err((status, why, Some(run)));
        }
        let unmade = |status: Status, why: String, run: Run, made: &[Handle]| {
            close(made);
            Err((status, why, Some(run)))
        };
        // The system image as `privd` sees it, for the child's `sys`. Opened first: if it
        // cannot be, nothing was started.
        let sys = match ns::open(self.view, SYS_PATH, DIRECTORY, deadline_after(CALL_NS)) {
            Ok((sys, kind::DIR)) => sys,
            Ok((other, _)) => {
                self.root_unmade(who.app);
                return unmade(
                    UNAVAILABLE,
                    format!("{SYS_PATH}: not a folder"),
                    run,
                    &[other],
                );
            }
            Err(status) => {
                self.root_unmade(who.app);
                let why = format!("{SYS_PATH}: {}", StatusName(status));
                return unmade(UNAVAILABLE, why, run, &[]);
            }
        };
        // The program's view: the system's, never the asker's (R4). Its token holds the place
        // from now on.
        let view = match self.root_view() {
            Ok((view, token)) => {
                if let Ok(mut views) = self.root_views.lock() {
                    views.made(who.app, token);
                } else {
                    close(&[token]);
                }
                view
            }
            Err(why) => {
                self.root_unmade(who.app);
                return unmade(UNAVAILABLE, why, run, &[sys]);
            }
        };
        // A shell gets a `job` to start its programs in: the requester's, which has no `APP`
        // (invariant A5). Made before the spawn: if it cannot be, nothing was started.
        let own_job = if privd::gives_job(&path) {
            match handle_duplicate(job, JOB_RIGHTS) {
                Ok(dup) => Some(dup),
                Err(e) => return unmade(UNAVAILABLE, format!("its job: {e:?}"), run, &[sys, view]),
            }
        } else {
            None
        };
        let env = root_environment(&env, &self.root_account(), (who.uid, who.gid, user));
        // The asker's view goes unread (spec §5.1 item 1: the wire keeps its six handles).
        close(&[ns]);
        // A failed spawn consumes the handles given (`std` 7b follow-up).
        let mut command = Command::new(&path);
        if let Some(own_job) = own_job {
            command.handle("job", owned(own_job));
        }
        let spawned = command
            .args(args)
            .env_clear()
            .envs(env)
            .current_dir(if cwd.is_empty() { "/".to_string() } else { cwd })
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .handle("ns", owned(view))
            .handle("tty", owned(tty))
            .handle("fd:0", owned(fd0))
            .handle("fd:1", owned(fd1))
            .handle("fd:2", owned(fd2))
            // `privd`'s own `/sys`: a marked program loads its libraries through it.
            .handle("sys", owned(sys))
            // The requester chose the arguments and the directory, and has less authority
            // than the child gets.
            .secure()
            // The requester's marks (`sudo`'s own): its terminal's streams stay terminals.
            .terminal(terminal)
            .identity(self.authority.0, 0, 0, &[0])
            // No `session` (ruling 76-C8 m2): under `sudo fude` a `ps` lists the requester's
            // job (the `sudo` pipeline's), not the session. Named, so it never depends on
            // `privd` holding none.
            .session(None)
            .job(owned(job))
            .spawn();
        let child = match spawned {
            Ok(child) => child,
            // The view went with the handles the failed spawn consumed: its place frees when
            // `nsd` has seen it go.
            Err(e) => return Err((UNAVAILABLE, format!("{}: {e}", run.path), None)),
        };
        let pid = u64::from(child.id());
        // The child runs on. Its `ctl` end is handed on as it is (a channel end cannot be
        // duplicated); its process handle is narrowed first (no `INSPECT` for the caller:
        // the spawn's handle has it), and the spawn's own is closed.
        let (process, ctl) = child.into_handles();
        let raw = Handle(process.as_raw_handle());
        let process = handle_duplicate(raw, OPENED_PROCESS_RIGHTS);
        let ctl = Handle(ctl.into_raw_handle());
        match process {
            Ok(p) => Ok((pid, [p, ctl])),
            Err(e) => {
                close(&[ctl]);
                Err((UNAVAILABLE, format!("its process handle: {e:?}"), None))
            }
        }
    }
}

impl Shared {
    /// `processes.list`'s grant (phase 7.6 spec §5.4): a snapshot of every process, taken now
    /// through the process list (`job_list` of the root job, at most
    /// [`privd::PROCESS_LIST_MAX`], then `process_info` of each; one that ended in between,
    /// `Invalid` by ruling 76-T4a-err, is left out), written as [`privd::process_list_parts`]
    /// on a fresh channel whose other end is returned. The parts fit the channel's queue (the
    /// test `process_list_parts_fit`), so nothing waits for the reader, who stops at the part
    /// marked last.
    ///
    /// **At most [`privd::SNAPSHOTS_PER_APP`] unread per requesting app** (phase 7.6 Task 4c
    /// fix round 1, ruling 76-T4c-snap): the channel and its parts are charged to `privd`'s
    /// job until the requester's end closes, so `privd` keeps its own end and watches it for
    /// `PEER_CLOSED` on the serving loop's port ([`list_closed`] frees the place then: the
    /// reader closed it, or every process that held it ended). Admitted before anything is
    /// made (`BUSY` past that; `decide` refuses before the box when the app is full).
    fn list_processes(&self, app: u64) -> Result<Handle, (Status, String)> {
        self.hand_snapshot(app, Self::process_snapshot)
    }

    /// `net.sockets`' grant (phase 11 milestone 4, plan decision 5): every app's sockets, as
    /// `netd` answers `Sockets` on `/admin/net` now, written as one `SocketList`
    /// ([`privd::socket_list_snapshot`]) on a fresh channel whose other end is returned.
    /// `privd` holds no grant of `netd`'s for it: its own connection to the node asks once
    /// and is closed. Counted with the process lists, the same way ([`Shared::hand_snapshot`]:
    /// at most [`privd::SNAPSHOTS_PER_APP`] unread of both per requesting app).
    fn list_sockets(&self, app: u64) -> Result<Handle, (Status, String)> {
        self.hand_snapshot(app, Self::socket_snapshot)
    }

    /// A snapshot `take` makes for `app`, admitted first among `app`'s unread ones (`BUSY`
    /// past [`privd::SNAPSHOTS_PER_APP`]): `privd` keeps its own end of the channel and
    /// watches it ([`Shared::watch_list`]) until the requester's end closes; the place is
    /// freed at once if nothing was made. The requester is answered `take`'s status, as
    /// [`Shared::grant_net`] answers `netd`'s.
    fn hand_snapshot(
        &self,
        app: u64,
        take: impl FnOnce(&Self) -> Result<(Handle, Handle), (Status, String)>,
    ) -> Result<Handle, (Status, String)> {
        let admitted = match self.snapshots.lock() {
            Ok(mut s) => s.admit(app),
            Err(_) => Err(UNAVAILABLE),
        };
        admitted.map_err(|status| (status, privd::snapshots_busy()))?;
        let made = take(self).and_then(|(ours, theirs)| {
            self.watch_list(app, ours)
                .map(|()| theirs)
                .inspect_err(|_| close(&[theirs]))
                .map_err(|why| (UNAVAILABLE, why))
        });
        if made.is_err() {
            self.list_closed_for(app);
        }
        made
    }

    /// `processes.list`'s snapshot, on a fresh channel: both its ends, `privd`'s first.
    /// Whatever goes wrong is `UNAVAILABLE`.
    fn process_snapshot(&self) -> Result<(Handle, Handle), (Status, String)> {
        self.process_parts()
            .and_then(|parts| written(&parts))
            .map_err(|why| (UNAVAILABLE, why))
    }

    /// The messages of a snapshot of every process, taken now.
    fn process_parts(&self) -> Result<Vec<Vec<u8>>, String> {
        let job = self.process_list.ok_or("no process list")?;
        let mut pids = vec![0u64; privd::PROCESS_LIST_MAX];
        let count = job_list(job, &mut pids).map_err(|e| format!("job_list: {e:?}"))?;
        pids.truncate(usize::try_from(count).map_or(pids.len(), |n| n.min(pids.len())));
        let mut infos = Vec::with_capacity(pids.len());
        for pid in pids {
            match process_info(job, pid) {
                Ok(info) => infos.push(info),
                // Ended since the list was taken.
                Err(Error::Invalid) => {}
                Err(e) => return Err(format!("process_info: {e:?}")),
            }
        }
        privd::process_list_parts(&infos).map_err(|s| format!("its parts: {}", StatusName(s)))
    }

    /// `net.sockets`' snapshot, on a fresh channel: both its ends, `privd`'s first. `netd`'s
    /// answer is one message of at most `MSG_MAX_BYTES`; a refusal, whose status the requester
    /// gets, or anything but a `SocketList` makes nothing.
    fn socket_snapshot(&self) -> Result<(Handle, Handle), (Status, String)> {
        let mut req = encode(|b| Sockets.encode(b)).map_err(|w| (UNAVAILABLE, w))?;
        let mut reply = vec![0u8; sumi_abi::MSG_MAX_BYTES];
        let (status, len, handles) = self
            .call(
                NETD_PATH,
                &mut req,
                &[],
                &mut reply,
                deadline_after(CALL_NS),
            )
            .map_err(|w| (UNAVAILABLE, w))?;
        close(&handles);
        let list = privd::socket_list_snapshot(status, &reply[..len])
            .map_err(|s| (s, format!("netd: {}", StatusName(s))))?;
        written(&[list]).map_err(|why| (UNAVAILABLE, why))
    }

    /// Watches `privd`'s end `ours` of a list made for `app` for `PEER_CLOSED` on the serving
    /// loop's port ([`list_closed`]). If it cannot be watched, `ours` is closed and an error
    /// returned (the caller frees the place and closes the other end).
    fn watch_list(&self, app: u64, ours: Handle) -> Result<(), String> {
        let key = self.next_key.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut l) = self.lists.lock() {
            l.insert(key, (app, ours));
        }
        wait_async(ours, SIG_PEER_CLOSED, self.port, key).map_err(|e| {
            if let Ok(mut l) = self.lists.lock() {
                l.remove(&key);
            }
            close(&[ours]);
            format!("its end cannot be watched: {e:?}")
        })
    }

    /// One of `app`'s lists was closed by its reader (or never made).
    fn list_closed_for(&self, app: u64) {
        if let Ok(mut s) = self.snapshots.lock() {
            s.ended(app);
        }
    }
}

/// A fresh channel holding a list's `messages`, in order: both its ends, `privd`'s first. They
/// fit the channel's queue (`process_list_parts_fit`; a socket list is one), so nothing waits
/// for the reader.
fn written(messages: &[Vec<u8>]) -> Result<(Handle, Handle), String> {
    let (ours, theirs) = channel_create().map_err(|e| format!("channel: {e:?}"))?;
    for message in messages {
        if let Err(e) = channel_write(ours, message, &[]) {
            close(&[ours, theirs]);
            return Err(format!("writing the list: {e:?}"));
        }
    }
    Ok((ours, theirs))
}

/// The serving loop's part of a list's reader closing it (`key`, from [`Shared::watch_list`]):
/// `privd`'s end closed (the channel and what it still queued are freed), its app's place
/// freed. A key not watched (already done) is nothing.
fn list_closed(shared: &Shared, key: u64) {
    let entry = shared.lists.lock().ok().and_then(|mut l| l.remove(&key));
    if let Some((app, ours)) = entry {
        close(&[ours]);
        shared.list_closed_for(app);
    }
}

/// How long after a failed attempt to hand `dispd` the power route, or after the route
/// closed (`dispd` restarted), `privd` tries again (phase 9.11 K1c).
const ROUTE_RETRY_NS: u64 = 2 * SECOND;

/// The power route (phase 9.11 K1c, owner decision 11; invariants O2, A6): `privd` hands
/// `dispd` one end of a channel on a prompt connection ([`Shared::attach_route`]) and serves
/// the Shut down… and Restart asked by `dispd`'s own box on the greeter and the lock screen on
/// the other ([`Shared::serve_route`]), one at a time, on this thread. Handed over again after
/// `dispd` restarts; never in a profile with no greeter (`dispd` answers `UNSUPPORTED`).
fn power_route(shared: Arc<Shared>) {
    // A failure to hand the route over is logged once until it is handed over again.
    let mut told = false;
    loop {
        match shared.attach_route() {
            Ok(Some((ours, owner))) => {
                told = false;
                shared.say(LOG_INFO, format_args!("power route to dispd attached"));
                shared.serve_route(ours, &owner);
                close(&[ours]);
            }
            Ok(None) => return,
            Err(why) => {
                if !told {
                    shared.say(LOG_INFO, format_args!("power route: {why}; retrying"));
                    told = true;
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_nanos(ROUTE_RETRY_NS));
    }
}

impl Shared {
    /// Hands `dispd` the power route's other end with `ROUTE` on a fresh prompt connection:
    /// `privd`'s end and the stamp of `dispd`'s answer (the only stamp heard on it), `None` if
    /// `dispd` has no greeter (`UNSUPPORTED`).
    fn attach_route(&self) -> Result<Option<(Handle, sumi_abi::Stamp)>, String> {
        use sumi_proto::screen::power::Route;
        let (ours, theirs) = channel_create().map_err(|e| format!("route: {e:?}"))?;
        let mut req = [0u8; sumi_proto::HEADER_LEN];
        let conn = Route
            .encode(&mut req)
            .map_err(|s| format!("route: {}", StatusName(s)))
            .and_then(|_| {
                ns::open(self.view, PROMPT_PATH, 0, deadline_after(CALL_NS))
                    .map(|(c, _)| c)
                    .map_err(|s| format!("{PROMPT_PATH}: {}", StatusName(s)))
            });
        let conn = match conn {
            Ok(c) => c,
            Err(why) => {
                close(&[ours, theirs]);
                return Err(why);
            }
        };
        // Written by hand, not with `call`: once written the end is `dispd`'s, and only a
        // failed write leaves it ours to close (a handle number closed twice could be another
        // thread's by then).
        if let Err(e) = set_txid(&mut req, 1)
            .map_err(|_| Error::Invalid)
            .and_then(|()| channel_write(conn, &req, &[theirs]))
        {
            close(&[conn, ours, theirs]);
            return Err(format!("route: {e:?}"));
        }
        let deadline = deadline_after(CALL_NS);
        let mut reply = [0u8; 64];
        let mut got = [Handle(0); sumi_abi::MSG_MAX_HANDLES];
        let (len, stamp) = loop {
            if let Err(e) = sumi_rt::wait_one(conn, SIG_READABLE | SIG_PEER_CLOSED, deadline) {
                close(&[conn, ours]);
                return Err(format!("route: {e:?}"));
            }
            let mut info = MsgInfo::default();
            match channel_read(conn, &mut reply, &mut got, &mut info) {
                Ok(()) => {
                    close(&got[..(info.handles as usize).min(got.len())]);
                    let len = (info.bytes as usize).min(reply.len());
                    if Header::decode(&reply[..len]).is_ok_and(|h| h.txid == 1) {
                        break (len, info.stamp);
                    }
                }
                Err(Error::ShouldWait) => {}
                Err(e) => {
                    close(&[conn, ours]);
                    return Err(format!("route: {e:?}"));
                }
            }
        };
        close(&[conn]);
        match Header::decode(&reply[..len]).map(|h| h.status) {
            Ok(OK) => Ok(Some((ours, stamp))),
            Ok(UNSUPPORTED) => {
                close(&[ours]);
                Ok(None)
            }
            Ok(s) | Err(s) => {
                close(&[ours]);
                Err(format!("route: {}", StatusName(s)))
            }
        }
    }

    /// Answers each `ASK` `owner` sends on the route `ours` until `dispd` closes its end.
    /// Anything not from `owner`, with handles or not an `ASK` is dropped unanswered.
    fn serve_route(&self, ours: Handle, owner: &sumi_abi::Stamp) {
        use sumi_proto::screen::power::ASK;
        // The password is cleared from it after each message.
        let mut buf = Zeroizing::new(vec![0u8; sumi_abi::MSG_MAX_BYTES]);
        let mut handles = [Handle(0); sumi_abi::MSG_MAX_HANDLES];
        loop {
            if sumi_rt::wait_one(ours, SIG_READABLE | SIG_PEER_CLOSED, WAIT_FOREVER).is_err() {
                return;
            }
            let mut info = MsgInfo::default();
            match channel_read(ours, &mut buf, &mut handles, &mut info) {
                Ok(()) => {}
                Err(Error::ShouldWait) => continue,
                Err(_) => return,
            }
            close(&handles[..(info.handles as usize).min(handles.len())]);
            let len = (info.bytes as usize).min(buf.len());
            let asked = privd::route_ask(owner, &info.stamp, info.handles, &buf[..len])
                .map(|(h, ask)| (h.txid, self.power_ask(&ask)));
            buf[..len].fill(0);
            let Ok((txid, status)) = asked else { continue };
            let mut answer = [0u8; sumi_proto::HEADER_LEN];
            let header = Header {
                txid,
                ordinal: ASK,
                status,
                flags: 0,
            };
            if header.encode(&mut answer).is_err() || channel_write(ours, &answer, &[]).is_err() {
                return;
            }
        }
    }

    /// Decides and carries out one Shut down… or Restart asked before login (decision 11):
    /// the typed administrator's password and the policy with `accountd`'s groups now
    /// ([`privd::power_before_login`]), then the fixed action to `init`. Every refusal waits
    /// [`privd::REFUSAL_DELAY_NS`] and is `ACCESS_DENIED`.
    fn power_ask(&self, ask: &sumi_proto::screen::power::Ask<'_>) -> Status {
        let wanted = match privd::power_wanted(ask.action) {
            Ok(w) => w,
            Err(s) => return s,
        };
        self.refresh_names(CALL_NS);
        let checked = privd::power_before_login(
            ask.name,
            |name| self.verify_name(name, ask.password),
            |uid| self.groups_of(uid),
            |uid, groups| {
                self.privilege
                    .lock()
                    .is_ok_and(|p| p.admits(&wanted, uid, groups))
            },
        );
        match checked {
            Ok(_) => {
                self.say(
                    LOG_INFO,
                    format_args!("{}", privd::before_login_line(&wanted, Ok(ask.name))),
                );
                let Wanted::Power { restart } = wanted else {
                    return UNAVAILABLE;
                };
                // Any failure past the check is `init`'s, never the one error: an
                // administrator who typed correctly is told it is unavailable.
                match self.power(restart) {
                    Ok(()) => OK,
                    Err((_, why)) => {
                        self.say(LOG_WARN, format_args!("{why}"));
                        UNAVAILABLE
                    }
                }
            }
            Err(refusal) => {
                self.say(
                    LOG_INFO,
                    format_args!("{}", privd::before_login_line(&wanted, Err(&refusal))),
                );
                std::thread::sleep(std::time::Duration::from_nanos(privd::REFUSAL_DELAY_NS));
                sumi_proto::screen::power::DENIED
            }
        }
    }
}

/// Forgets, and closes the tokens of, every root program's view that has ended (final fix
/// wave, ruling 76-final-A): `nsd` has freed its deposit, so its quota holds no page
/// (`quota_used` 0; a live view's deposit is at least a page). A token `quota_used` cannot
/// read is `privd`'s own handle gone wrong: forgotten too, as a place nothing can free again
/// would lock its app out of `sudo` for good.
fn views_ended(views: &mut RootViews<Handle>) {
    let gone = views.forget_ended(|&token| quota_used(token).map_or(true, |pages| pages == 0));
    close(&gone);
}

/// Writes the box's request `req` on the prompt connection `conn` and waits on `port` for
/// its answer, for `watch` (the requester left) or for [`PROMPT_NS`] (no answer: cancelled).
fn wait_box(
    conn: Handle,
    port: Handle,
    req: &[u8],
    watch: &Watch,
) -> Result<Boxed, (Status, String)> {
    let failed = |what: &str, e: Error| (UNAVAILABLE, format!("the box: {what}: {e:?}"));
    if watch.withdrawn() {
        return Ok(Boxed::Withdrawn);
    }
    channel_write(conn, req, &[]).map_err(|e| failed("write", e))?;
    wait_async(watch.end, SIG_PEER_CLOSED, port, KEY_WITHDRAWN).map_err(|e| failed("watch", e))?;
    let deadline = deadline_after(PROMPT_NS);
    let mut reply = Zeroizing::new(vec![0u8; REPLY_MAX]);
    let mut handles = [Handle(0); sumi_abi::MSG_MAX_HANDLES];
    loop {
        wait_async(conn, SIG_READABLE | SIG_PEER_CLOSED, port, KEY_ANSWER)
            .map_err(|e| failed("wait", e))?;
        let packet = match port_wait(port, deadline) {
            Ok(p) => p,
            Err(Error::TimedOut) => return Ok(Boxed::Cancelled),
            Err(e) => return Err(failed("wait", e)),
        };
        if packet.key == KEY_WITHDRAWN || watch.withdrawn() {
            return Ok(Boxed::Withdrawn);
        }
        let mut info = MsgInfo::default();
        match channel_read(conn, &mut reply, &mut handles, &mut info) {
            Ok(()) => {
                close(&handles[..(info.handles as usize).min(handles.len())]);
                let msg = &reply[..(info.bytes as usize).min(reply.len())];
                let Ok(header) = Header::decode(msg) else {
                    continue;
                };
                if header.txid != 1 {
                    continue;
                }
                if header.status != OK {
                    let s = header.status;
                    return Err((s, format!("the box: {}", StatusName(s))));
                }
                let answer = PromptReply::decode(msg)
                    .map_err(|s| (UNAVAILABLE, format!("the box: {}", StatusName(s))))?;
                // The requester may have left while the answer was on its way: it counts for
                // nothing then.
                if watch.withdrawn() {
                    return Ok(Boxed::Withdrawn);
                }
                return Ok(if answer.answer == ANSWER_PASSWORD {
                    Boxed::Password(Zeroizing::new(answer.password.to_vec()))
                } else {
                    Boxed::Cancelled
                });
            }
            Err(Error::ShouldWait) => {}
            Err(e) => return Err(failed("read", e)),
        }
    }
}

/// Encodes with `f` (a message of at most 4 KiB).
fn encode(f: impl FnOnce(&mut [u8]) -> Result<usize, Status>) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; 4096];
    let n = f(&mut buf).map_err(|s| format!("encode: {}", StatusName(s)))?;
    buf.truncate(n);
    Ok(buf)
}

/// `RUN_AS_ROOT`'s program, start-up message and handles (job, ns, tty, fd:0–2).
struct Run {
    path: String,
    startup: Vec<u8>,
    handles: [Handle; RunAsRoot::HANDLES],
}

/// A request a worker decides.
struct Job {
    conn: u64,
    header: Header,
    who: Who,
    wanted: Wanted,
    run: Option<Run>,
}

/// A connection for the serving loop to serve as an [`AccountGrant`] for `kind`, counted for
/// `app`.
struct Adopt {
    end: Handle,
    app: u64,
    kind: Wanted,
}

/// A worker's answer for the loop to write.
struct Done {
    conn: u64,
    header: Header,
    reply: Reply,
    /// The app whose place in [`Pending`] this frees.
    app: Option<u64>,
    /// An account grant to serve before the reply goes (its client end is in the reply).
    adopt: Option<Adopt>,
    /// How the request an account grant let through ended.
    grant_answer: Option<Status>,
}

/// Decides `job` (see `main.rs`): the reply, and an account grant to serve. `watch` says
/// whether the requester left; then nothing is done (ruling T5-I1).
/// The worker holds this private endpoint only across the trusted
/// prompt. On cancellation or worker failure drop closes the plan.
struct KuraGrant(Option<Handle>);
impl Drop for KuraGrant {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            close(&[h]);
        }
    }
}
fn kura_prepare(
    shared: &Shared,
    who: &Who,
    pid: u64,
    request: &sumi_proto::kura::Request,
) -> Result<(KuraGrant, String), Status> {
    let mut msg = [0; sumi_proto::kura::MAX];
    let len = sumi_proto::kura::Prepare {
        uid: who.uid,
        app: who.app,
        pid,
        request: request.clone(),
    }
    .encode(&mut msg)?;
    let (h, _) = ns::open(shared.view, "/admin/kurafs", 0, deadline_after(CALL_NS))?;
    let grant = KuraGrant(Some(h));
    let mut b = [0; sumi_proto::kura::MAX];
    let info = call(
        h,
        &mut msg[..len],
        &[],
        &mut b,
        &mut [],
        // The purge inventory verifies every kept root before approval.
        deadline_after(if request.op == sumi_proto::kura::Op::Purge {
            HOMES_NS
        } else {
            CALL_NS
        }),
    )
    .map_err(|_| UNAVAILABLE)?;
    let bytes = b.get(..info.bytes as usize).ok_or(BAD_MESSAGE)?;
    let reply = Header::decode(bytes)?;
    if reply.txid != Header::decode(&msg)?.txid
        || info.handles != 0
        || reply.flags != 0
        || reply.ordinal != sumi_proto::kura::PREPARE
    {
        return Err(BAD_MESSAGE);
    }
    if reply.status != OK {
        return Err(reply.status);
    }
    Ok((grant, sumi_proto::kura::Preview::decode(bytes)?.0))
}

fn decide(shared: &Shared, job: Job, watch: &Watch) -> (Reply, Option<Adopt>) {
    let Job {
        header,
        who,
        wanted,
        run,
        ..
    } = job;
    // Whatever happens, `RUN_AS_ROOT`'s handles are the child's or the caller's again.
    let mut run = run;
    // Not granted: the status, and a `RUN_AS_ROOT`'s handles given back (the caller's job
    // connection is often its console job's only one, and the job would end with it, its
    // streams closed before the caller could say why). A requester that left gets nothing:
    // its connection is gone, and the serving loop closes what the reply carries.
    let ended = |run: &mut Option<Run>, user: &str, outcome: Outcome, status: Status| {
        shared.say(
            LOG_INFO,
            format_args!("{}", outcome_line(&wanted, user, &outcome)),
        );
        let mut reply = Reply::status(&header, status);
        if let Some(r) = run.take() {
            reply.handles = r.handles.to_vec();
        }
        (reply, None)
    };
    let uid_text = format!("uid {}", who.uid);
    let user = match shared.name_of(who.uid) {
        Ok(Some(name)) => name,
        Ok(None) => {
            return ended(
                &mut run,
                &uid_text,
                Outcome::Failed("no account".into()),
                from_error(Error::AccessDenied),
            );
        }
        Err(why) => return ended(&mut run, &uid_text, Outcome::Failed(why), UNAVAILABLE),
    };
    // Review Focus 4: the screen comes from `logind`'s answer for the stamp's app.
    let session = match shared.session_of(who.app) {
        Ok(s) => s,
        Err(why) => return ended(&mut run, &user, Outcome::Failed(why), UNAVAILABLE),
    };
    // The policy's names not found yet are looked up again first (final review I2).
    shared.refresh_names(CALL_NS);
    // The requester's groups as `accountd` has them now: the group test needs a group there
    // too (phase 7.6 Task 1, ruling 76-C8 I10; no answer passes none).
    let current = shared.groups_of(who.uid);
    let mut decision = match shared.privilege.lock() {
        Ok(p) => p.decide(
            &who,
            current.as_deref(),
            session.as_ref(),
            &wanted,
            clock_get(),
        ),
        Err(_) => Decision::Refused,
    };
    // One account change at a time (ruling 76-D9, pre-flight A6): one the policy allows takes
    // the lock here, before the box; a second is `BUSY` (not logged). A refused one never
    // holds it (review I4). The serving loop frees it, or hands it to the grant ([`finish`]).
    let lock = shared
        .changes
        .lock()
        .map_err(|_| UNAVAILABLE)
        .and_then(|mut c| c.begin_if_allowed(who.app, &wanted, &decision));
    if let Err(status) = lock {
        return (Reply::status(&header, status), None);
    }
    // An app holding as many unread process or socket lists as it may is refused before any
    // box (phase 7.6 Task 4c fix round 1, ruling 76-T4c-snap; `net.sockets` counted with
    // them since phase 11 milestone 4); the grant admits it for good.
    if wanted.is_snapshot()
        && decision != Decision::Refused
        && shared.snapshots.lock().map_or(true, |s| s.full(who.app))
    {
        return ended(
            &mut run,
            &user,
            Outcome::Busy(privd::snapshots_busy()),
            BUSY,
        );
    }
    let mut approval =
        if let (Wanted::Kura { request, pid }, Decision::Ask(ask)) = (&wanted, &mut decision) {
            match kura_prepare(shared, &who, *pid, request) {
                Ok((p, text)) => {
                    if !privd::box_shows(&ask.program, &text) {
                        return ended(&mut run, &user, Outcome::TooLong, NO_SPACE);
                    }
                    ask.action = text;
                    Some(p)
                }
                Err(s) => {
                    return ended(
                        &mut run,
                        &user,
                        if s == NOT_FOUND {
                            Outcome::NoTarget
                        } else {
                            Outcome::Failed("Kura plan rejected".into())
                        },
                        s,
                    );
                }
            }
        } else {
            None
        };
    let (rule, how): (Rule, How) = match decision {
        Decision::Refused => {
            return ended(
                &mut run,
                &user,
                Outcome::RefusedPolicy,
                from_error(Error::AccessDenied),
            );
        }
        Decision::TooLong => return ended(&mut run, &user, Outcome::TooLong, NO_SPACE),
        Decision::Remembered(rule) => (rule, How::Remembered),
        Decision::Ask(ask) => {
            let password = match shared.prompt(&ask, &user, watch) {
                Ok(Boxed::Password(p)) => p,
                Ok(Boxed::Cancelled) => {
                    return ended(&mut run, &user, Outcome::Cancelled, CANCELLED);
                }
                Ok(Boxed::Withdrawn) => {
                    return ended(&mut run, &user, Outcome::Withdrawn, CANCELLED);
                }
                Err((status, why)) => return ended(&mut run, &user, Outcome::Failed(why), status),
            };
            if !ask.rule.password {
                (ask.rule, How::Confirmed)
            } else {
                match shared.verify(&user, who.uid, &password) {
                    Ok(true) => (ask.rule, How::Password),
                    Ok(false) => {
                        return ended(
                            &mut run,
                            &user,
                            Outcome::RefusedPassword,
                            from_error(Error::AccessDenied),
                        );
                    }
                    Err(why) => return ended(&mut run, &user, Outcome::Failed(why), UNAVAILABLE),
                }
            }
        }
    };
    // The last look before acting: a requester that left gets nothing done.
    if watch.withdrawn() {
        return ended(&mut run, &user, Outcome::Withdrawn, CANCELLED);
    }
    let mut adopt = None;
    let granted = match &wanted {
        Wanted::Kura { .. } => {
            let current = shared.groups_of(who.uid);
            let fresh = shared.session_of(who.app).ok().flatten();
            let valid = fresh.as_ref().map(|s| s.ticket) == session.as_ref().map(|s| s.ticket)
                && shared.privilege.lock().is_ok_and(|p| {
                    matches!(
                        p.decide(
                            &who,
                            current.as_deref(),
                            fresh.as_ref(),
                            &wanted,
                            clock_get()
                        ),
                        Decision::Ask(_)
                    )
                });
            if !valid {
                return ended(&mut run, &user, Outcome::Withdrawn, CANCELLED);
            }
            approval
                .as_mut()
                .and_then(|a| a.0.take())
                .map(|h| (0, vec![h]))
                .ok_or((UNAVAILABLE, "expired Kura plan".into(), None))
        }
        Wanted::Power { restart } => {
            // A lock or session change while the protected prompt was up
            // invalidates this decision.
            if !matches!(shared.session_of(who.app),Ok(Some(current)) if session.as_ref().is_some_and(|s|s.ticket==current.ticket && current.console==sumi_proto::sessions::GRAPHICAL))
            {
                return ended(&mut run, &user, Outcome::Withdrawn, CANCELLED);
            }
            shared
                .power(*restart)
                .map(|()| (0, vec![]))
                .map_err(|(s, why)| (s, why, None))
        }
        Wanted::Restart(driver) => shared
            .grant_restart(&who, driver)
            .map(|h| (0, vec![h]))
            .map_err(|(s, why)| (s, why, None)),
        Wanted::NetListen { .. } | Wanted::NetConfigure { .. } => shared
            .grant_net(&who, &wanted)
            .map(|h| (0, vec![h]))
            .map_err(|(s, why)| (s, why, None)),
        // Ruling T5-I2, phase 7.6 spec §5.2: a connection `privd` serves, good for the one
        // request the box named ([`AccountGrant`]).
        Wanted::SetPassword(_)
        | Wanted::AddUser(_)
        | Wanted::RemoveUser { .. }
        | Wanted::SetGroups { .. } => match channel_create() {
            Ok((client, server)) => {
                adopt = Some(Adopt {
                    end: server,
                    app: who.app,
                    kind: wanted.clone(),
                });
                Ok((0, vec![client]))
            }
            Err(e) => Err((UNAVAILABLE, format!("channel: {e:?}"), None)),
        },
        Wanted::ListProcesses => shared
            .list_processes(who.app)
            .map(|h| (0, vec![h]))
            .map_err(|(status, why)| (status, why, None)),
        Wanted::ListSockets => shared
            .list_sockets(who.app)
            .map(|h| (0, vec![h]))
            .map_err(|(status, why)| (status, why, None)),
        Wanted::RunAsRoot { .. } => match run.take() {
            Some(r) => shared
                .run_as_root(r, &who, &user)
                .map(|(pid, hs)| (pid, hs.to_vec())),
            None => Err((BAD_MESSAGE, "no handles".into(), None)),
        },
    };
    match granted {
        Ok((pid, handles)) => {
            if let Ok(mut p) = shared.privilege.lock() {
                p.granted(&who, session.as_ref(), &wanted, &rule, clock_get());
            }
            shared.say(
                LOG_INFO,
                format_args!("{}", outcome_line(&wanted, &user, &Outcome::Granted(how))),
            );
            let mut reply = match &wanted {
                Wanted::RunAsRoot { .. } => {
                    let mut bytes = vec![0u8; 64];
                    let written = RunAsRootReply { pid }
                        .encode(&mut bytes)
                        .and_then(|n| set_txid(&mut bytes, header.txid).map(|()| n));
                    match written {
                        Ok(n) => {
                            bytes.truncate(n);
                            Reply {
                                bytes,
                                handles: Vec::new(),
                            }
                        }
                        Err(s) => {
                            close(&handles);
                            return (Reply::status(&header, s), None);
                        }
                    }
                }
                _ => Reply::status(&header, OK),
            };
            reply.handles = handles;
            (reply, adopt)
        }
        Err((status, why, back)) => {
            if back.is_some() {
                run = back;
            }
            ended(&mut run, &user, Outcome::Failed(why), status)
        }
    }
}

/// What a connection is.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Access {
    /// `/svc/privilege`.
    Client,
    /// A grant for one account request (ruling T5-I2; phase 7.6), which `privd` made and
    /// serves.
    Grant(AccountGrant),
}

/// The service.
struct Privd {
    shared: Arc<Shared>,
    port: Handle,
    done: Sender<Done>,
    access: BTreeMap<u64, Access>,
    /// Requests being decided, one per requester's app (ruling T5-I1).
    pending: Pending<Waker>,
    /// Workers running (deciding, or passing a password on).
    busy: usize,
}

impl Privd {
    /// Runs `work` on a worker thread, which sends its [`Done`] and wakes the loop; `false`
    /// (and `work` dropped) if there are too many or the thread cannot start.
    fn spawn(&mut self, work: impl FnOnce(&Shared) -> Done + Send + 'static) -> bool {
        if self.busy >= WORKERS_MAX {
            return false;
        }
        let shared = Arc::clone(&self.shared);
        let done = self.done.clone();
        let port = self.port;
        let spawned = std::thread::Builder::new()
            .name("privd-worker".into())
            .stack_size(WORKER_STACK)
            .spawn(move || {
                if done.send(work(&shared)).is_err() {
                    return;
                }
                let packet = Packet {
                    key: KEY_DONE,
                    kind: PACKET_USER,
                    reserved: 0,
                    data: [0; 4],
                };
                for _ in 0..100 {
                    if port_queue(port, &packet).is_ok() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            });
        match spawned {
            Ok(_) => {
                self.busy += 1;
                true
            }
            Err(e) => {
                self.shared.say(LOG_WARN, format_args!("no worker: {e}"));
                false
            }
        }
    }

    /// Starts a worker for `job`; `BUSY` if its app has one waiting already (ruling T5-I1) or
    /// there are too many. A refused `RUN_AS_ROOT` gets its handles back.
    fn start(&mut self, job: Job) -> Option<Reply> {
        let header = job.header;
        // `Run` does not close its handles when dropped: if the worker never starts, they go
        // back to the caller.
        let given = job.run.as_ref().map(|r| r.handles);
        let refused = |status: Status| {
            let mut reply = Reply::status(&header, status);
            if let Some(h) = given {
                reply.handles = h.to_vec();
            }
            Some(reply)
        };
        if self.busy >= WORKERS_MAX {
            return refused(BUSY);
        }
        let Some((waker, watch)) = watch_pair() else {
            return refused(BUSY);
        };
        let (app, conn) = (job.who.app, job.conn);
        if let Err((waker, status)) = self.pending.admit(app, conn, header, waker) {
            waker.drop_quietly();
            return refused(status);
        }
        let started = self.spawn(move |shared| {
            let (reply, adopt) = decide(shared, job, &watch);
            Done {
                conn,
                header,
                reply,
                app: Some(app),
                adopt,
                grant_answer: None,
            }
        });
        if started {
            return None;
        }
        if let Some(w) = self.pending.done(app) {
            w.drop_quietly();
        }
        refused(BUSY)
    }
}

impl Handler for Privd {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        match (open.from, open.path) {
            (None, "") => {
                self.access.insert(open.conn, Access::Client);
                Ok(kind::SERVICE)
            }
            (None, _) => Err(NOT_FOUND),
            (Some(_), _) => Err(UNSUPPORTED),
        }
    }

    fn request(
        &mut self,
        conn: u64,
        msg: &[u8],
        info: &MsgInfo,
        handles: &[Handle],
    ) -> Option<Reply> {
        let Ok(header) = Header::decode(msg) else {
            close(handles);
            return None;
        };
        let bad = |status: Status| {
            close(handles);
            Some(Reply::status(&header, status))
        };
        if header.txid == 0 {
            close(handles);
            return None;
        }
        match self.access.get_mut(&conn) {
            Some(Access::Client) => {}
            Some(Access::Grant(grant)) => {
                if !handles.is_empty() {
                    return bad(BAD_MESSAGE);
                }
                if let Err(status) = grant.request(msg) {
                    return Some(Reply::status(&header, status));
                }
                let kind = grant.kind().clone();
                // A new password: cleared once passed on.
                let mut request = Zeroizing::new(msg.to_vec());
                let started = self.spawn(move |shared| {
                    let (status, mut bytes) = shared.account_change(&kind, &mut request);
                    // An added user's `UserReply`, under the tool's txid.
                    if let Some(b) = &mut bytes
                        && set_txid(b, header.txid).is_err()
                    {
                        bytes = None;
                    }
                    let reply = match bytes {
                        Some(bytes) => Reply {
                            bytes,
                            handles: Vec::new(),
                        },
                        None => Reply::status(&header, status),
                    };
                    Done {
                        conn,
                        header,
                        reply,
                        app: None,
                        adopt: None,
                        grant_answer: Some(status),
                    }
                });
                if started {
                    return None;
                }
                if let Some(Access::Grant(grant)) = self.access.get_mut(&conn) {
                    grant.answered(BUSY);
                }
                return Some(Reply::status(&header, BUSY));
            }
            None => return bad(NOT_FOUND),
        }
        // The requester: the kernel's stamp, never the message (N10, Review Focus 4).
        let s = &info.stamp;
        let ngroups = (s.ngroups as usize).min(s.groups.len());
        let who = Who {
            image_tag: self
                .shared
                .process_list
                .and_then(|job| sumi_rt::process_image(job, s.pid).ok())
                .unwrap_or(0),
            uid: s.uid,
            gid: s.gid,
            groups: s.groups[..ngroups].to_vec(),
            app: s.app,
        };
        match header.ordinal {
            REQUEST => {
                if !handles.is_empty() {
                    return bad(BAD_MESSAGE);
                }
                let r = match Request::decode(msg) {
                    Ok(r) => r,
                    Err(s) => return bad(s),
                };
                let wanted = match Wanted::from_request(r.action, r.target) {
                    Ok(Wanted::Kura { request, .. }) => Wanted::Kura {
                        request,
                        pid: s.pid,
                    },
                    Ok(w) => w,
                    Err(s) => return bad(s),
                };
                // One account change at a time (ruling 76-D9): the worker takes the lock once
                // the policy allows it, before the box ([`decide`]; review I4).
                self.start(Job {
                    conn,
                    header,
                    who,
                    wanted,
                    run: None,
                })
            }
            RUN_AS_ROOT => {
                let Ok(handles) = <[Handle; RunAsRoot::HANDLES]>::try_from(handles) else {
                    return bad(BAD_MESSAGE);
                };
                let r = match RunAsRoot::decode(msg) {
                    Ok(r) => r,
                    // Refused: the handles go back (ruling T5-I1).
                    Err(s) => {
                        let mut reply = Reply::status(&header, s);
                        reply.handles = handles.to_vec();
                        return Some(reply);
                    }
                };
                let refused = |status: Status| {
                    let mut reply = Reply::status(&header, status);
                    reply.handles = handles.to_vec();
                    Some(reply)
                };
                // A program outside `/bin`, `/sys/bin` and `/boot`, a start-up message that does
                // not read, or a command line with a control character is refused before any
                // box (task 5 review M3, M4; phase 7.6 Task 1), the handles given back.
                let wanted = match (privd::program_path(r.path), startup_parts(r.startup)) {
                    (Some(_), Some(parts)) => Wanted::run_as_root(r.path, &parts.args),
                    _ => Err(BAD_MESSAGE),
                };
                let wanted = match wanted {
                    Ok(w) => w,
                    Err(s) => return refused(s),
                };
                // An app with as many live root programs as it may is refused before any box
                // too (phase 7.6 Task 1, ruling 76-C8 I9); the start admits it for good.
                if self.shared.roots_full(who.app) {
                    return refused(BUSY);
                }
                self.start(Job {
                    conn,
                    header,
                    who,
                    wanted,
                    run: Some(Run {
                        path: r.path.to_string(),
                        startup: r.startup.to_vec(),
                        handles,
                    }),
                })
            }
            _ => bad(UNSUPPORTED),
        }
    }

    /// The requester left (its program ended, or its job was killed): its waiting request is
    /// withdrawn, and its box comes down (ruling T5-I1).
    fn closed(&mut self, conn: u64) {
        // An account grant closed holds no change any more, unless its request is still on
        // its way: then its worker's end frees it ([`finish`]).
        if let Some(Access::Grant(g)) = self.access.remove(&conn)
            && !g.sending()
        {
            self.shared.account_changes(|c| c.grant_ended(conn));
        }
        for waker in self.pending.closed(conn) {
            waker.cancel();
        }
    }
}

/// The loop's part of a finished worker: frees its app's place, serves the account grant it
/// made (which takes over the app's account change, if it asked for one), notes how a grant's
/// request ended (a spent grant, or one closed meanwhile, ends its change), and writes the
/// reply.
fn finish(server: &mut Server, privd: &mut Privd, d: Done) {
    privd.busy = privd.busy.saturating_sub(1);
    if let Some(app) = d.app
        && let Some(waker) = privd.pending.done(app)
    {
        waker.drop_quietly();
    }
    if let Some(status) = d.grant_answer {
        match privd.access.get_mut(&d.conn) {
            Some(Access::Grant(grant)) => {
                grant.answered(status);
                if grant.spent() {
                    privd.shared.account_changes(|c| c.grant_ended(d.conn));
                }
            }
            // Closed while its request was on its way.
            _ => privd.shared.account_changes(|c| c.grant_ended(d.conn)),
        }
    }
    let mut reply = d.reply;
    let mut granted = None;
    if let Some(a) = d.adopt {
        match server.adopt(a.end, a.app) {
            Ok(key) => {
                privd
                    .access
                    .insert(key, Access::Grant(AccountGrant::new(a.kind)));
                granted = Some(key);
            }
            Err(e) => {
                close(&[a.end]);
                close(&reply.handles);
                reply = Reply::status(&d.header, from_error(e));
            }
        }
    }
    // The app's account change, if it asked for one: its grant's now, or ended.
    if let Some(app) = d.app {
        match granted {
            Some(key) => privd.shared.account_changes(|c| c.granted(app, key)),
            None => privd.shared.account_changes(|c| c.not_granted(app)),
        }
    }
    server.send_reply(d.conn, reply, privd);
}

/// A `STOP` (shutdown spec §6.5): every request it holds is answered `UNAVAILABLE` (the
/// decision is [`Pending::stop`]) and its worker cancelled, which takes its admin box down,
/// without waiting for `dispd`. The caller then exits: its handles, grants and the rest close
/// with it.
fn stop(server: &mut Server, privd: &mut Privd) {
    for held in privd.pending.stop() {
        held.token.cancel();
        let reply = Reply::status(&held.header, held.status);
        server.send_reply(held.conn, reply, privd);
    }
}

/// The policy file, its names not looked up yet ([`Shared::refresh_names`]); empty (refusing
/// everything) if it cannot be read or parsed.
fn load_policy(log: Handle) -> Privilege {
    let say = |level, args: std::fmt::Arguments<'_>| {
        let _ = log_write(log, level, &args.to_string());
    };
    let text = match std::fs::read_to_string(POLICY_PATH) {
        Ok(t) => t,
        Err(e) => {
            say(
                LOG_WARN,
                format_args!("{POLICY_PATH}: {e}; refusing everything"),
            );
            return Privilege::default();
        }
    };
    match sumi_policy::parse(&text) {
        Ok(p) => Privilege::new(p),
        Err((line, e)) => {
            say(
                LOG_WARN,
                format_args!("{POLICY_PATH} line {line}: {e:?}; refusing everything"),
            );
            Privilege::default()
        }
    }
}

pub fn main() -> ExitCode {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return ExitCode::from(1);
    };
    let say = |args: std::fmt::Arguments<'_>| {
        let _ = log_write(log, LOG_INFO, &args.to_string());
    };
    let (Some(outgoing), Some(authority)) =
        (boot.take("outgoing"), boot.take("identity_authority"))
    else {
        say(format_args!("a bootstrap handle is missing"));
        return ExitCode::from(1);
    };
    let Ok(port) = port_create() else {
        say(format_args!("no port"));
        return ExitCode::from(2);
    };
    let Some(view) = ns::root() else {
        say(format_args!("no view"));
        return ExitCode::from(2);
    };
    let privilege = load_policy(log);
    let Ok(mut server) = Server::new(port, outgoing) else {
        say(format_args!("cannot serve /svc/privilege"));
        return ExitCode::from(2);
    };
    server.set_log(log);
    let (done, finished): (Sender<Done>, Receiver<Done>) = mpsc::channel();
    let mut privd = Privd {
        shared: Arc::new(Shared {
            log,
            view,
            authority,
            privilege: Mutex::new(privilege),
            port,
            root_views: Mutex::new(RootViews::default()),
            snapshots: Mutex::new(Snapshots::default()),
            lists: Mutex::new(BTreeMap::new()),
            next_key: AtomicU64::new(KEY_LIST_FIRST),
            changes: Mutex::new(AccountChanges::default()),
            process_list: boot.take("process_list"),
        }),
        port,
        done,
        access: BTreeMap::new(),
        pending: Pending::default(),
        busy: 0,
    };
    // The policy's names, waiting up to `START_NS` for `/svc/accounts`; any not found are
    // looked up again later (final review I2).
    privd.shared.refresh_names(START_NS);
    // The power route for `dispd`'s Shut down… before login (phase 9.11 K1c): its own thread,
    // one ask at a time.
    let route = Arc::clone(&privd.shared);
    if let Err(e) = std::thread::Builder::new()
        .name("privd-power-route".into())
        .stack_size(WORKER_STACK)
        .spawn(move || power_route(route))
    {
        say(format_args!("no power route: {e}"));
    }
    let own = sumi_rt::lifecycle::take();
    if let Some(own) = own
        && let Err(e) = sumi_rt::lifecycle::watch(own, port, KEY_LIFECYCLE)
    {
        say(format_args!("cannot watch lifecycle: {e:?}"));
    }
    loop {
        let packet = match port_wait(port, WAIT_FOREVER) {
            Ok(p) => p,
            Err(e) => {
                say(format_args!("port: {e:?}"));
                return ExitCode::from(3);
            }
        };
        if let (KEY_LIFECYCLE, Some(own)) = (packet.key, own) {
            if sumi_rt::lifecycle::on_packet(own, port, KEY_LIFECYCLE).is_some() {
                // Answers already made are written first; the rest are `UNAVAILABLE`.
                while let Ok(d) = finished.try_recv() {
                    finish(&mut server, &mut privd, d);
                }
                stop(&mut server, &mut privd);
                return ExitCode::SUCCESS;
            }
        } else if server.owns(packet.key) {
            server.dispatch(&packet, &mut privd);
        } else if packet.key >= KEY_LIST_FIRST {
            list_closed(&privd.shared, packet.key);
        }
        // Finished workers (their packets may be fewer than their answers).
        while let Ok(d) = finished.try_recv() {
            finish(&mut server, &mut privd, d);
        }
    }
}
