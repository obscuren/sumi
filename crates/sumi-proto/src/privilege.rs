//! The privilege protocol (consoles spec §16.5; plan 7d Task 5), spoken with `privd` on
//! `/svc/privilege`. `privd` takes the requester's user, groups and app from the kernel's stamp
//! on the message, never from its bytes (invariant N10; Review Focus 4: the screen it asks on
//! comes from `logind`'s answer for that app).
//!
//! - [`Request`] `{ action, target }` asks for a one-use grant: answered by a bare `OK` header
//!   carrying one handle (the grant: for `devices.restart`, `devd`'s channel that may restart
//!   that driver once; for `accounts.change <user>`, a connection `privd` serves that passes on
//!   one `SET_PASSWORD` of that user to `accountd` and refuses anything else; since phase 7.6,
//!   for [`ACCOUNTS_ADD`], [`ACCOUNTS_REMOVE`] and [`ACCOUNTS_GROUPS`], such a connection good
//!   for one `ADD_USER`, `REMOVE_USER` or `SET_GROUPS` of the user and fields the box named,
//!   which `privd` carries out itself, the home included), or by a bare
//!   refusal: `AccessDenied` (the policy, or a wrong password), [`crate::CANCELLED`] (the
//!   user pressed Esc, or the box went unanswered), `NOT_FOUND`, `UNSUPPORTED` (an action
//!   `privd` does not know), `BUSY` (a request of the same session is still waiting, or
//!   `privd` has too many, or, for an account action, another account change is under way),
//!   `NO_SPACE` (an account action too long to show in the box: its line would not fit
//!   `dispd`'s three rows).
//! - [`RunAsRoot`] `{ path, startup }` (`sudo`, the action `run-as-root`) carries
//!   [`RunAsRoot::HANDLES`] handles, in order: the caller's job (no `APP`), its namespace, its
//!   `tty`, and its `fd:0`, `fd:1`, `fd:2`; `startup` is the program's start-up message
//!   ([`crate::startup`]: its arguments, its environment and its working directory). On a
//!   grant `privd` starts `path` as root inside that job with those handles and answers
//!   [`RunAsRootReply`] with the process handle and the child's `ctl`; else a refusal, as for
//!   `Request`, that gives the six handles back (a console job's connection cannot be
//!   duplicated, and the job would end with it).
//! - [`PROCESSES_LIST`] (phase 7.6 spec §5.4, `ps -a`; no target): the grant is the reading
//!   end of a fresh channel on which `privd` has written a snapshot of every process, as
//!   [`ProcessesPart`]s (the last one says so), and nothing after them. `privd` holds its own
//!   end until the reader closes the grant (it counts each app's unread snapshots), so the
//!   reader stops at the last part and never waits for the channel to close. Never the root
//!   job's handle: one look, which is what the box asked about.
//! - [`NET_LISTEN`] and [`NET_CONFIGURE`] (phase 11 spec §5.4): the grant is `netd`'s, a
//!   connection it serves for the requester's app, good for that port or interface until
//!   closed.
//! - [`NET_SOCKETS`] (phase 11 milestone 4, `net sockets -a`; no target): the grant is
//!   the reading end of a fresh channel on which `privd` has written one
//!   [`SocketList`](crate::net::SocketList) message, every app's sockets as `netd` answered
//!   `Sockets` on `/admin/net`, and nothing after it; `privd` holds its own end until the
//!   reader closes the grant, as for [`PROCESSES_LIST`], so the reader reads the one message
//!   and does not wait for the channel to close. Never a connection to `netd`: one look.

use sumi_abi::ProcessInfo;

use crate::header::{Body, HEADER_LEN, Header, Reader, Writer, codec};
use crate::{BAD_MESSAGE, PATH_MAX, Status};

/// [`Request`] (answered by a bare status header, with one handle on `OK`).
pub const REQUEST: u32 = 0xC00;
/// [`RunAsRoot`] and its reply [`RunAsRootReply`].
pub const RUN_AS_ROOT: u32 = 0xC01;
/// [`ProcessesPart`]: a part of a [`PROCESSES_LIST`] grant's snapshot.
pub const PROCESSES: u32 = 0xC02;

/// The longest action name (as the policy file's).
pub const ACTION_MAX: usize = 64;
/// The longest target.
pub const TARGET_MAX: usize = 256;
/// The most start-up bytes a [`RunAsRoot`] carries.
pub const STARTUP_MAX: usize = 60 << 10;

/// The action restarting a driver (target: its name in `devd`'s config, such as `i8042`).
pub const DEVICES_RESTART: &str = "devices.restart";
/// The action changing an account (target: the user's name).
pub const ACCOUNTS_CHANGE: &str = "accounts.change";
/// The action adding a user (phase 7.6 spec §5.2; target: the new user's name).
pub const ACCOUNTS_ADD: &str = "accounts.add";
/// The action removing a user (target: `NAME`, or `NAME -r` to remove the home's files too).
pub const ACCOUNTS_REMOVE: &str = "accounts.remove";
/// The action setting a user's supplementary groups (target: `NAME LIST`, `LIST` the group
/// names separated by commas, or `-` for none; ruling 76-C8 I3: the box names the list).
pub const ACCOUNTS_GROUPS: &str = "accounts.groups";
/// The action [`RunAsRoot`] asks for.
pub const RUN_AS_ROOT_ACTION: &str = "run-as-root";
/// A fixed graphical power action. Uses the run-as-root policy and a fresh
/// protected password box. Status only, no authority or executable supplied.
pub const SYSTEM_POWER:&str="system.power";
/// The action listing every process on the system (phase 7.6 spec §5.4, `ps -a`; target:
/// empty). The grant carries the list ([`ProcessesPart`]).
pub const PROCESSES_LIST: &str = "processes.list";
/// The action listening on a port (phase 11 spec §5.4; target: `tcp:PORT` or `udp:PORT`,
/// PORT 1 to 65535). The grant is `netd`'s listen grant: the client end of a grant channel
/// whose other end `netd` keeps. It is not spoken on: the holder shows it in a socket's
/// `Bind` (the owner's ruling of 20 December 2026, NET4), and `netd`, recognising it, lets
/// that socket bind that protocol and port on any address of the machine and hands the grant
/// back in the reply.
pub const NET_LISTEN: &str = "net.listen";
/// The action changing an interface's settings (phase 11 spec §5.4; target: the interface's
/// name, such as `net0`). The grant is `netd`'s configure grant for that interface.
pub const NET_CONFIGURE: &str = "net.configure";
/// The action listing every app's network sockets (phase 11 milestone 4, plan decision 5;
/// target: empty). The grant carries the list: one [`SocketList`](crate::net::SocketList).
pub const NET_SOCKETS: &str = "net.sockets";

/// Whether `a` is an action's name: 1 to [`ACTION_MAX`] bytes of `a-z`, `0-9`, `.` and `-`.
pub fn valid_action(a: &str) -> bool {
    (1..=ACTION_MAX).contains(&a.len())
        && a.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
}

/// [`BAD_MESSAGE`] for text with a control character (what is logged and drawn).
fn plain(text: &str) -> Result<(), Status> {
    if text.chars().any(char::is_control) {
        Err(BAD_MESSAGE)
    } else {
        Ok(())
    }
}

/// Asks for a one-use grant of `action` on `target`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request<'a> {
    /// [`valid_action`].
    pub action: &'a str,
    /// At most [`TARGET_MAX`] bytes, no control characters.
    pub target: &'a str,
}

impl<'a> Body<'a> for Request<'a> {
    const ORDINAL: u32 = REQUEST;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !valid_action(self.action) {
            return Err(BAD_MESSAGE);
        }
        plain(self.target)?;
        w.str8(self.action, ACTION_MAX)?;
        w.str16(self.target, TARGET_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let action = r.str8(ACTION_MAX)?;
        let target = r.str16(TARGET_MAX)?;
        if !valid_action(action) {
            return Err(BAD_MESSAGE);
        }
        plain(target)?;
        Ok(Request { action, target })
    }
}

codec!(Request<'a>);

/// Runs `path` as root in the caller's job (see the module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunAsRoot<'a> {
    /// The program: a path in `privd`'s view (which holds `/bin`, `/sys` and `/boot`), or a
    /// bare name, which is `/bin`'s: 1 to [`PATH_MAX`] bytes, no control characters.
    pub path: &'a str,
    /// The start-up message, at most [`STARTUP_MAX`] bytes (decoded by `privd`).
    pub startup: &'a [u8],
}

impl RunAsRoot<'_> {
    /// The handles the request carries: job, ns, tty, fd:0, fd:1, fd:2.
    pub const HANDLES: usize = 6;
}

impl<'a> Body<'a> for RunAsRoot<'a> {
    const ORDINAL: u32 = RUN_AS_ROOT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if self.path.is_empty() {
            return Err(BAD_MESSAGE);
        }
        plain(self.path)?;
        w.str16(self.path, PATH_MAX)?;
        w.blob(self.startup, STARTUP_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let path = r.str16(PATH_MAX)?;
        let startup = r.blob(STARTUP_MAX)?;
        if path.is_empty() {
            return Err(BAD_MESSAGE);
        }
        plain(path)?;
        Ok(RunAsRoot { path, startup })
    }
}

codec!(RunAsRoot<'a>);

/// The reply to a granted [`RunAsRoot`], carrying [`RunAsRootReply::HANDLES`] handles: the
/// process (`WAIT`, `MANAGE`) and the starter's end of its `ctl` channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunAsRootReply {
    pub pid: u64,
}

impl RunAsRootReply {
    pub const HANDLES: usize = 2;
}

impl<'a> Body<'a> for RunAsRootReply {
    const ORDINAL: u32 = RUN_AS_ROOT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u64(self.pid)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(RunAsRootReply { pid: r.u64()? })
    }
}

codec!(RunAsRootReply);

/// The bytes of one entry of a [`ProcessesPart`]: a [`ProcessInfo`]'s image.
pub const PROCESS_ENTRY_LEN: usize = size_of::<ProcessInfo>();

/// The most entries one [`ProcessesPart`] carries: as many as fit in a channel message after
/// the header, `last` and the entries' length.
pub const PROCESSES_PER_PART: usize =
    (sumi_abi::MSG_MAX_BYTES - HEADER_LEN - 1 - 4) / PROCESS_ENTRY_LEN;

/// A part of a [`PROCESSES_LIST`] grant's snapshot: `entries` are [`ProcessInfo`] images
/// ([`ProcessInfo::to_bytes`]) back to back, at most [`PROCESSES_PER_PART`]; the snapshot is
/// the parts in order, up to the one whose `last` is set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessesPart<'a> {
    pub last: bool,
    pub entries: &'a [u8],
}

impl ProcessesPart<'_> {
    /// The entries, as values.
    pub fn infos(&self) -> impl Iterator<Item = ProcessInfo> + '_ {
        self.entries
            .as_chunks::<PROCESS_ENTRY_LEN>()
            .0
            .iter()
            .map(ProcessInfo::from_bytes)
    }
}

/// [`BAD_MESSAGE`] for entries that are not a whole number of images, or too many.
fn whole_entries(entries: &[u8]) -> Result<(), Status> {
    if entries.len() % PROCESS_ENTRY_LEN == 0
        && entries.len() <= PROCESSES_PER_PART * PROCESS_ENTRY_LEN
    {
        Ok(())
    } else {
        Err(BAD_MESSAGE)
    }
}

impl<'a> Body<'a> for ProcessesPart<'a> {
    const ORDINAL: u32 = PROCESSES;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        whole_entries(self.entries)?;
        w.bool(self.last)?;
        w.blob(self.entries, PROCESSES_PER_PART * PROCESS_ENTRY_LEN)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let last = r.bool()?;
        let entries = r.blob(PROCESSES_PER_PART * PROCESS_ENTRY_LEN)?;
        whole_entries(entries)?;
        Ok(ProcessesPart { last, entries })
    }
}

codec!(ProcessesPart<'a>);
