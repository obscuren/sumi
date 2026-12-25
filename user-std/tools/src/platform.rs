//! The tools' platform parts (ruling L17), in one place: a node's mode, owner, group and time,
//! the mode of new folders, setting a node's mode (phase 7.8: the server's `SetMode`, which
//! only the node's owner may ask), setting a file's time (`touch_time`), the names of owners and groups; and for the
//! system tools (plan 7e Task 6) who the process runs as, the time since boot, the system log,
//! the job connection's modes and running a command; and `ps`'s processes (phase 7.6 Task 4c).
//!
//! On Sumi they come from `std::os::sumi::fs` (what the node's server keeps: `/boot` keeps no
//! owners or times, and gives zeros), the names and the user from `/svc/accounts` (`LOOKUP_UID`,
//! `GROUP`, `ME`, `GROUPS_OF`), the log from `/svc/log` (served by the F12 screen), the time
//! since boot from `clock_get`, and the modes from the `tty` handle. On the Mac, where the host
//! tests run, from `std::os::unix::fs`; the names are the numbers, and there is no account
//! service, system log, boot time or job connection to ask.

use std::collections::HashMap;
use std::fs::{DirBuilder, File, Metadata, OpenOptions};
use std::io;
use std::path::Path;

#[cfg(target_os = "sumi")]
use std::os::sumi::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
#[cfg(not(target_os = "sumi"))]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};

/// The mode bits of `m` (`0o7777`: the `rwx` bits and the sticky bit).
#[must_use]
pub fn mode(m: &Metadata) -> u32 {
    MetadataExt::mode(m) & 0o7777
}

/// The owner's uid.
#[must_use]
pub fn uid(m: &Metadata) -> u32 {
    m.uid()
}

/// The group's gid.
#[must_use]
pub fn gid(m: &Metadata) -> u32 {
    m.gid()
}

/// The time of the last change of the contents, in nanoseconds since 1970 (0: none kept).
#[cfg(target_os = "sumi")]
#[must_use]
pub fn mtime_ns(m: &Metadata) -> u64 {
    m.mtime_ns()
}

/// The time of the last change of the contents, in nanoseconds since 1970 (0: none kept).
#[cfg(not(target_os = "sumi"))]
#[must_use]
pub fn mtime_ns(m: &Metadata) -> u64 {
    let secs = u64::try_from(m.mtime()).unwrap_or(0);
    let nanos = u64::try_from(m.mtime_nsec()).unwrap_or(0);
    secs.saturating_mul(1_000_000_000).saturating_add(nanos)
}

/// Sets the mode of the node at `path` to `mode` (its `0o7777` bits).
///
/// # Errors
///
/// What the node's server answers: `PermissionDenied` for a node of someone else's.
pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o7777))
}

/// Makes the file `path`, which only its owner can read, and opens it for writing.
///
/// # Errors
///
/// `AlreadyExists` if something is there, or why it cannot be made.
pub fn create_private(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

/// Makes `builder` make folders of `mode`.
pub fn set_dir_mode(builder: &mut DirBuilder, mode: u32) {
    builder.mode(mode);
}

/// Sets the time of the last change of the existing file `path`: to `when` (a given time:
/// its owner's to set), or to now (`None`: its owner's, or any writer's). The file is opened
/// for writing (no truncation), or, if that is refused, for reading: Linux's rule, which the
/// file's server (`Fs::set_mtime`, invariant F1) decides on that connection.
///
/// # Errors
///
/// What the file's server answers; `Unsupported` from one that keeps no times.
pub fn touch_time(path: &Path, when: Option<std::time::SystemTime>) -> io::Result<()> {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .or_else(|_| std::fs::File::open(path))?;
    match when {
        Some(t) => file.set_times(std::fs::FileTimes::new().set_modified(t)),
        None => set_modified_now(&file),
    }
}

/// Sets `file`'s time to now, as its server tells it.
#[cfg(target_os = "sumi")]
fn set_modified_now(file: &std::fs::File) -> io::Result<()> {
    use std::os::sumi::fs::FileExt;
    file.set_modified_now()
}

/// Sets `file`'s time to now.
#[cfg(not(target_os = "sumi"))]
fn set_modified_now(file: &std::fs::File) -> io::Result<()> {
    file.set_modified(std::time::SystemTime::now())
}

/// The names of owners and groups, each looked up once.
#[derive(Default)]
pub struct Names {
    users: HashMap<u32, String>,
    groups: HashMap<u32, String>,
    accounts: Accounts,
}

impl Names {
    /// No names looked up yet.
    #[must_use]
    pub fn new() -> Names {
        Names::default()
    }

    /// The name of the user `uid`, or its number if it has none.
    pub fn user(&mut self, uid: u32) -> &str {
        let accounts = &mut self.accounts;
        self.users
            .entry(uid)
            .or_insert_with(|| accounts.user(uid).unwrap_or_else(|| uid.to_string()))
    }

    /// The name of the group `gid`, or its number if it has none.
    pub fn group(&mut self, gid: u32) -> &str {
        let accounts = &mut self.accounts;
        self.groups
            .entry(gid)
            .or_insert_with(|| accounts.group(gid).unwrap_or_else(|| gid.to_string()))
    }

    /// The name of the group `gid`, if it has one.
    pub fn group_name(&mut self, gid: u32) -> Option<String> {
        let name = self.group(gid);
        (name != gid.to_string()).then(|| name.to_owned())
    }

    /// The user this process runs as (`ME`: the uid the kernel stamps on the question); `None`
    /// if `/svc/accounts` did not answer.
    pub fn me(&mut self) -> Option<Me> {
        let me = self.accounts.me()?;
        self.users.insert(me.uid, me.name.clone());
        Some(me)
    }

    /// The groups of the user `uid`, the primary first (`GROUPS_OF`); `None` if
    /// `/svc/accounts` did not answer.
    pub fn groups_of(&mut self, uid: u32) -> Option<Vec<u32>> {
        self.accounts.groups_of(uid)
    }

    /// The user named `name` (`LOOKUP_NAME`): the account tools look it up before they ask
    /// `privd` anything.
    pub fn user_named(&mut self, name: &str) -> Lookup<Me> {
        self.accounts.user_named(name)
    }

    /// Whether a group named `name` exists (`GROUP` by name).
    pub fn group_named(&mut self, name: &str) -> Lookup<()> {
        self.accounts.group_named(name)
    }
}

/// What `/svc/accounts` answered to a look-up by name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lookup<T> {
    /// There is one.
    Found(T),
    /// There is none (`NOT_FOUND`).
    Absent,
    /// The service did not answer (or the Mac, which has none).
    NoAnswer,
}

/// A user, as `/svc/accounts` answers `ME`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Me {
    pub name: String,
    pub uid: u32,
    /// The primary group.
    pub gid: u32,
}

#[cfg(not(target_os = "sumi"))]
pub use host::{Log, columns, every_process, own_processes, reset_modes, run, since_boot};
#[cfg(target_os = "sumi")]
use sumi::Accounts;
#[cfg(target_os = "sumi")]
pub use sumi::{
    Log, columns, every_process, own_processes, reset_modes, run, since_boot, wait_forwarding,
};

/// Why `ps -a` lists nothing: the line to say after `ps: `, and the exit status (2 refused:
/// the policy, a wrong password, the box cancelled; 3 anything else).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotListed {
    pub why: String,
    pub code: u8,
}

/// On the Mac the names are the numbers (ruling L17).
#[cfg(not(target_os = "sumi"))]
#[derive(Default)]
struct Accounts;

#[cfg(not(target_os = "sumi"))]
impl Accounts {
    fn user(&mut self, _uid: u32) -> Option<String> {
        None
    }

    fn group(&mut self, _gid: u32) -> Option<String> {
        None
    }

    fn me(&mut self) -> Option<Me> {
        None
    }

    fn groups_of(&mut self, _uid: u32) -> Option<Vec<u32>> {
        None
    }

    fn user_named(&mut self, _name: &str) -> Lookup<Me> {
        Lookup::NoAnswer
    }

    fn group_named(&mut self, _name: &str) -> Lookup<()> {
        Lookup::NoAnswer
    }
}

/// The Mac's counterparts of Sumi's services: none to ask.
#[cfg(not(target_os = "sumi"))]
mod host {
    use std::io;
    use std::process::Command;
    use std::time::Duration;

    use sumi_abi::ProcessInfo;

    use super::NotListed;

    /// `ps`'s processes: none on the Mac, which has no session handle.
    ///
    /// # Errors
    ///
    /// Always.
    pub fn own_processes() -> io::Result<Vec<ProcessInfo>> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "only on Sumi"))
    }

    /// `ps -a`'s processes: none on the Mac, which has no `privd`.
    ///
    /// # Errors
    ///
    /// Always.
    pub fn every_process() -> Result<Vec<ProcessInfo>, NotListed> {
        Err(NotListed {
            why: "only on Sumi".into(),
            code: 3,
        })
    }

    /// The time since boot: not read on the Mac.
    #[must_use]
    pub fn since_boot() -> Option<Duration> {
        None
    }

    /// The terminal's columns: nothing here needs the Mac's.
    pub fn columns() -> Option<usize> {
        None
    }

    /// The job connection's modes: the Mac's terminal has no job connection.
    ///
    /// # Errors
    ///
    /// None on the Mac.
    pub fn reset_modes() -> io::Result<()> {
        Ok(())
    }

    /// Runs `command`: the exit code to end with (128 and the signal's number for a program
    /// a signal ended).
    ///
    /// # Errors
    ///
    /// If it could not be started.
    pub fn run(command: &mut Command) -> io::Result<i32> {
        use std::os::unix::process::ExitStatusExt;
        let status = command.status()?;
        Ok(status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)))
    }

    /// The system log: there is none on the Mac.
    pub struct Log;

    impl Log {
        /// # Errors
        ///
        /// Always: the Mac has no `/svc/log`.
        pub fn open() -> io::Result<Log> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "no system log here",
            ))
        }

        /// # Errors
        ///
        /// Never reached.
        pub fn read(&self, _from_seq: u64) -> io::Result<(u64, Vec<u8>)> {
            Ok((0, Vec::new()))
        }

        /// # Errors
        ///
        /// Never reached.
        pub fn panic_report(&self) -> io::Result<String> {
            Ok(String::new())
        }
    }
}

/// Sumi's services: `/svc/accounts` asked for names and the user, `/svc/log`, the job
/// connection, the clock, and the programs a tool runs (`env`, `sudo`).
#[cfg(target_os = "sumi")]
mod sumi {
    use std::io;
    use std::os::sumi::handle::{AsRawHandle, IntoRawHandle};
    use std::os::sumi::process::{ChildExt, CommandExt};
    use std::os::sumi::{interrupt, startup};
    use std::process::Command;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use sumi_abi::{
        MSG_MAX_BYTES, MSG_MAX_HANDLES, ProcessInfo, SIG_EXITED, STATUS_EXITED, WAIT_FOREVER,
    };
    use sumi_proto::accounts::{
        GetGroup, GroupKey, GroupReply, GroupsOf, GroupsReply, LookupName, LookupUid, Me as AskMe,
        UserReply,
    };
    use sumi_proto::ctl::Message;
    use sumi_proto::header::{HEADER_LEN, Header};
    use sumi_proto::log::{PanicReport, PanicReportReply, RECORDS_MAX, Read, ReadReply};
    use sumi_proto::privilege::{PROCESSES_LIST, ProcessesPart};
    use sumi_proto::term::{Modes, SetModes};
    use sumi_proto::{CANCELLED, NOT_FOUND, OK, Status, from_error};
    use sumi_rt::supervise::StatusName;
    use sumi_rt::{
        Error, Handle, MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, call, channel_read, channel_write,
        deadline_after, handle_close, job_list, ns, privilege, process_info, process_kill,
        process_status, wait_one,
    };

    use super::{Lookup, Me, NotListed};

    /// The most processes `ps` lists of its session (as `privd`'s `PROCESS_LIST_MAX` for
    /// `ps -a`).
    const LIST_MAX: usize = 4096;
    /// How long `ps -a`'s grant may take: the user answers the admin box meanwhile.
    const GRANT_NS: u64 = 300 * SECOND;

    /// `e` in words ([`crate::reason`]): `permission denied` for a handle without `READ`.
    fn kernel_error(e: Error) -> io::Error {
        if matches!(e, Error::AccessDenied) {
            io::Error::from(io::ErrorKind::PermissionDenied)
        } else {
            io::Error::other(format!("{e:?}"))
        }
    }

    /// What `process_info` tells of each live process of the job `job` and the jobs below it
    /// (`job_list`, then `process_info` of each pid; at most [`LIST_MAX`]). A process that
    /// ended in between (`Invalid`, ruling 76-T4a-err) is left out.
    fn snapshot(job: Handle) -> io::Result<Vec<ProcessInfo>> {
        let mut pids = vec![0u64; 64];
        loop {
            let count = job_list(job, &mut pids).map_err(kernel_error)?;
            let count = usize::try_from(count).unwrap_or(usize::MAX);
            if count <= pids.len() {
                pids.truncate(count);
                break;
            }
            if pids.len() >= LIST_MAX {
                break;
            }
            // More came than room: again, with room for them (and a few more).
            pids.resize(count.saturating_add(16).min(LIST_MAX), 0);
        }
        let mut infos = Vec::with_capacity(pids.len());
        for pid in pids {
            match process_info(job, pid) {
                Ok(info) => infos.push(info),
                Err(Error::Invalid) => {}
                Err(e) => return Err(kernel_error(e)),
            }
        }
        Ok(infos)
    }

    /// `ps`'s processes (phase 7.6 spec §5.4): those of its session, through the `session`
    /// handle its shell gave it (a `READ` handle on the session's job); without one (started
    /// by a service, narrowed by `only`, or a root program's: under `sudo fude` the `sudo`
    /// pipeline's job), those of its own `job`'s subtree.
    ///
    /// # Errors
    ///
    /// Neither handle ([`crate::ps::NO_SESSION`]), or the kernel's refusal.
    pub fn own_processes() -> io::Result<Vec<ProcessInfo>> {
        let held = startup::take("session")
            .or_else(|| startup::take("job"))
            .ok_or_else(|| io::Error::other(crate::ps::NO_SESSION))?;
        snapshot(Handle(held.as_raw_handle()))
    }

    /// `ps -a`'s processes: every process on the system, as `privd` answers `processes.list`
    /// (the policy and the admin box first): a snapshot it took through the process list,
    /// read as `ProcessesPart`s from the grant until the last.
    ///
    /// # Errors
    ///
    /// The line to say and the exit status ([`NotListed`]).
    pub fn every_process() -> Result<Vec<ProcessInfo>, NotListed> {
        let failed = |why: String| NotListed { why, code: 3 };
        let view = ns::root().ok_or_else(|| failed("no namespace".into()))?;
        let grant = privilege::request(view, PROCESSES_LIST, "", deadline_after(GRANT_NS))
            .map_err(|status| {
                if status == from_error(Error::AccessDenied) {
                    NotListed {
                        why: "not allowed".into(),
                        code: 2,
                    }
                } else if status == CANCELLED {
                    NotListed {
                        why: "cancelled".into(),
                        code: 2,
                    }
                } else {
                    failed(StatusName(status).to_string())
                }
            })?;
        let read = read_parts(grant);
        let _ = handle_close(grant);
        read.map_err(failed)
    }

    /// The snapshot on `grant`: its parts until the last (`privd` wrote them all before it
    /// answered, so none is waited for long).
    fn read_parts(grant: Handle) -> Result<Vec<ProcessInfo>, String> {
        let deadline = deadline_after(WAIT_NS);
        let mut buf = vec![0u8; MSG_MAX_BYTES];
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let mut infos = Vec::new();
        loop {
            let mut info = MsgInfo::default();
            match channel_read(grant, &mut buf, &mut handles, &mut info) {
                Ok(()) => {
                    for &h in &handles[..(info.handles as usize).min(MSG_MAX_HANDLES)] {
                        let _ = handle_close(h);
                    }
                    let len = (info.bytes as usize).min(buf.len());
                    let part = ProcessesPart::decode(&buf[..len])
                        .map_err(|s| format!("privd: {}", StatusName(s)))?;
                    infos.extend(part.infos());
                    if part.last {
                        return Ok(infos);
                    }
                }
                Err(Error::ShouldWait) => {
                    wait_one(grant, SIG_READABLE | SIG_PEER_CLOSED, deadline)
                        .map_err(|e| format!("privd: {e:?}"))?;
                }
                Err(Error::PeerClosed) => return Err("privd: the list ended early".into()),
                Err(e) => return Err(format!("privd: {e:?}")),
            }
        }
    }

    const SECOND: u64 = 1_000_000_000;
    /// How long the open and each question may take.
    const WAIT_NS: u64 = 2 * SECOND;
    /// The largest reply: a user's fields, a group with its members, or the log's records.
    const REPLY_MAX: usize = MSG_MAX_BYTES;

    /// `status` as an `io::Error` whose reason ([`crate::reason`]) says it in words.
    fn status_error(status: Status) -> io::Error {
        if status == NOT_FOUND {
            io::Error::from(io::ErrorKind::NotFound)
        } else if status == from_error(Error::AccessDenied) {
            io::Error::from(io::ErrorKind::PermissionDenied)
        } else {
            io::Error::other(StatusName(status).to_string().replace('_', " "))
        }
    }

    /// Sends `request` on `conn` and takes the reply (handles that come with it are closed):
    /// the reply if its status is `OK`, else the status.
    fn ask(conn: Handle, request: &mut [u8]) -> Result<Vec<u8>, Status> {
        let mut reply = vec![0u8; REPLY_MAX];
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let info = call(
            conn,
            request,
            &[],
            &mut reply,
            &mut handles,
            deadline_after(WAIT_NS),
        )
        .map_err(from_error)?;
        for &h in &handles[..(info.handles as usize).min(MSG_MAX_HANDLES)] {
            let _ = handle_close(h);
        }
        reply.truncate((info.bytes as usize).min(REPLY_MAX));
        let status = Header::decode(&reply)?.status;
        if status == OK { Ok(reply) } else { Err(status) }
    }

    /// The time since boot (`clock_get`).
    #[must_use]
    pub fn since_boot() -> Option<Duration> {
        Some(Duration::from_nanos(sumi_rt::clock_get()))
    }

    /// The columns of this program's terminal, if it has one that tells them.
    pub fn columns() -> Option<usize> {
        let size = std::os::sumi::terminal::current()?.size().ok()?;
        Some(usize::from(size.cols))
    }

    /// Puts the job connection (`tty`) back to cooked modes (`SET_MODES`: lines, with echo,
    /// keys as events, newlines mapped). A process without one has nothing to reset.
    ///
    /// # Errors
    ///
    /// The terminal's refusal (`unavailable`: the job is not in front).
    pub fn reset_modes() -> io::Result<()> {
        let Some(tty) = startup::take("tty") else {
            return Ok(());
        };
        let mut request = [0u8; 64];
        let n = SetModes {
            modes: Modes::COOKED,
        }
        .encode(&mut request)
        .map_err(status_error)?;
        ask(Handle(tty.as_raw_handle()), &mut request[..n])
            .map(|_| ())
            .map_err(status_error)
    }

    /// The system log, `/svc/log` (served by the F12 screen from the records it keeps).
    pub struct Log {
        conn: Handle,
    }

    impl Log {
        /// Opens `/svc/log`.
        ///
        /// # Errors
        ///
        /// `not found` if the view has no `/svc/log`, or what the open answered.
        pub fn open() -> io::Result<Log> {
            let view = ns::root().ok_or(io::Error::from(io::ErrorKind::NotFound))?;
            let opened = ns::open(view, "/svc/log", 0, deadline_after(WAIT_NS));
            let _ = handle_close(view);
            let (conn, _) = opened.map_err(status_error)?;
            Ok(Log { conn })
        }

        /// The records numbered `from_seq` or more, oldest first, as many whole ones as one
        /// reply holds, in the kernel's wire form; and the number to ask for next.
        ///
        /// # Errors
        ///
        /// What the log screen answered, or a reply that is no `ReadReply`.
        pub fn read(&self, from_seq: u64) -> io::Result<(u64, Vec<u8>)> {
            let mut request = [0u8; 64];
            let n = Read {
                from_seq,
                max_bytes: RECORDS_MAX as u32,
            }
            .encode(&mut request)
            .map_err(status_error)?;
            let reply = ask(self.conn, &mut request[..n]).map_err(status_error)?;
            let got = ReadReply::decode(&reply).map_err(status_error)?;
            Ok((got.next_seq, got.records.to_vec()))
        }

        /// The panic report the kernel kept from the last boot (empty if none).
        ///
        /// # Errors
        ///
        /// What the log screen answered, or a reply that is no `PanicReportReply`.
        pub fn panic_report(&self) -> io::Result<String> {
            let mut request = [0u8; HEADER_LEN];
            let n = PanicReport.encode(&mut request).map_err(status_error)?;
            let reply = ask(self.conn, &mut request[..n]).map_err(status_error)?;
            let got = PanicReportReply::decode(&reply).map_err(status_error)?;
            Ok(got.text.to_owned())
        }
    }

    impl Drop for Log {
        fn drop(&mut self) {
            let _ = handle_close(self.conn);
        }
    }

    /// Runs `command` in this process's job, with this process's `job` and job connection
    /// (`tty`), so it can start programs and set its terminal's modes as if run directly; Ctrl+C
    /// is passed on ([`wait_forwarding`]). The exit code to end with: the program's, or 130 if
    /// it was killed.
    ///
    /// # Errors
    ///
    /// If it could not be started, or waiting for it failed.
    pub fn run(command: &mut Command) -> io::Result<i32> {
        if let Some(job) = startup::take("job") {
            command.handle("job", job);
        }
        if let Some(tty) = startup::take("tty") {
            command.handle("tty", tty);
        }
        let (process, ctl) = command.spawn()?.into_handles();
        let process = Handle(process.into_raw_handle());
        let ctl = Handle(ctl.into_raw_handle());
        match wait_forwarding(process, ctl).map_err(io::Error::other)? {
            // Clamped: a code past 255 cannot be passed on.
            Some(code) => Ok(code.clamp(0, 255) as i32),
            None => Ok(130),
        }
    }

    /// Reads the child's `ctl` until it closes: whether it said `HandlesInterrupts` goes to
    /// `handles`.
    fn watch_ctl(ctl: Handle, handles: Arc<AtomicBool>) {
        let mut buf = [0u8; HEADER_LEN];
        let mut got = [Handle(0); MSG_MAX_HANDLES];
        loop {
            let mut info = MsgInfo::default();
            match channel_read(ctl, &mut buf, &mut got, &mut info) {
                Ok(()) => {
                    for &h in &got[..(info.handles as usize).min(got.len())] {
                        let _ = handle_close(h);
                    }
                    let len = (info.bytes as usize).min(buf.len());
                    if Message::decode(&buf[..len]) == Ok(Message::HandlesInterrupts) {
                        // Relaxed: a flag read by the interrupt thread; nothing else is
                        // published through it.
                        handles.store(true, Ordering::Relaxed);
                    }
                }
                Err(Error::ShouldWait) => {
                    if wait_one(ctl, SIG_READABLE | SIG_PEER_CLOSED, WAIT_FOREVER).is_err() {
                        return;
                    }
                }
                Err(_) => return,
            }
        }
    }

    /// Waits for the child `process` (whose `ctl` channel's other end is `ctl`) to end,
    /// passing Ctrl+C on: this process says it handles interrupts, and gives each to the child
    /// (`Interrupt` on its `ctl`) if the child said it handles them, else kills it. The child's
    /// exit code, or `None` if it was killed. Shared by `env` and `sudo`.
    ///
    /// # Errors
    ///
    /// If the wait or the status read failed (in words).
    pub fn wait_forwarding(process: Handle, ctl: Handle) -> Result<Option<i64>, String> {
        let handles_interrupts = Arc::new(AtomicBool::new(false));
        let watched = Arc::clone(&handles_interrupts);
        let _ = std::thread::Builder::new()
            .name("ctl".into())
            .spawn(move || watch_ctl(ctl, watched));
        let _ = interrupt::on_interrupt(move || {
            if handles_interrupts.load(Ordering::Relaxed) {
                let mut msg = [0u8; HEADER_LEN];
                if let Ok(n) = Message::Interrupt.encode(&mut msg) {
                    let _ = channel_write(ctl, &msg[..n], &[]);
                }
            } else {
                let _ = process_kill(process);
            }
        });
        wait_one(process, SIG_EXITED, WAIT_FOREVER).map_err(|e| format!("wait: {e:?}"))?;
        match process_status(process) {
            Ok(s) if s.state == STATUS_EXITED => Ok(Some(s.code)),
            Ok(_) => Ok(None),
            Err(e) => Err(format!("{e:?}")),
        }
    }

    /// A connection to `/svc/accounts`, made on the first question; none if it could not be.
    #[derive(Default)]
    pub struct Accounts {
        conn: Option<Option<Handle>>,
    }

    impl Accounts {
        fn conn(&mut self) -> Option<Handle> {
            *self.conn.get_or_insert_with(|| {
                let view = ns::root()?;
                let opened = ns::open(view, "/svc/accounts", 0, deadline_after(WAIT_NS));
                let _ = handle_close(view);
                opened.ok().map(|(conn, _)| conn)
            })
        }

        /// Sends the request `encode` writes; the reply if its status is `OK`.
        fn ask(
            &mut self,
            encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
        ) -> Option<Vec<u8>> {
            let conn = self.conn()?;
            let mut req = vec![0u8; 256];
            let n = encode(&mut req).ok()?;
            ask(conn, &mut req[..n]).ok()
        }

        /// The name of the user `uid` (`None`: no account, or no answer).
        pub fn user(&mut self, uid: u32) -> Option<String> {
            let reply = self.ask(|b| LookupUid { uid }.encode(b))?;
            Some(UserReply::decode(&reply).ok()?.user.name.to_owned())
        }

        /// The name of the group `gid` (`None`: no group, or no answer).
        pub fn group(&mut self, gid: u32) -> Option<String> {
            let key = GroupKey::Gid(gid);
            let reply = self.ask(|b| GetGroup { key }.encode(b))?;
            Some(GroupReply::decode(&reply).ok()?.name.to_owned())
        }

        /// The user this process runs as (`None`: no answer).
        pub fn me(&mut self) -> Option<Me> {
            let reply = self.ask(|b| AskMe.encode(b))?;
            let user = UserReply::decode(&reply).ok()?.user;
            Some(Me {
                name: user.name.to_owned(),
                uid: user.uid,
                gid: user.gid,
            })
        }

        /// The groups of the user `uid`, the primary first (`None`: no answer).
        pub fn groups_of(&mut self, uid: u32) -> Option<Vec<u32>> {
            let reply = self.ask(|b| GroupsOf { uid }.encode(b))?;
            Some(GroupsReply::decode(&reply).ok()?.gids)
        }

        /// Sends the request `encode` writes: the reply, or whether the answer was `NOT_FOUND`
        /// (`Absent`) or none.
        fn lookup(
            &mut self,
            encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
        ) -> Lookup<Vec<u8>> {
            let Some(conn) = self.conn() else {
                return Lookup::NoAnswer;
            };
            let mut req = vec![0u8; 256];
            let Ok(n) = encode(&mut req) else {
                return Lookup::NoAnswer;
            };
            match ask(conn, &mut req[..n]) {
                Ok(reply) => Lookup::Found(reply),
                Err(s) if s == NOT_FOUND => Lookup::Absent,
                Err(_) => Lookup::NoAnswer,
            }
        }

        /// The user named `name`.
        pub fn user_named(&mut self, name: &str) -> Lookup<Me> {
            match self.lookup(|b| LookupName { name }.encode(b)) {
                Lookup::Found(reply) => match UserReply::decode(&reply) {
                    Ok(r) => Lookup::Found(Me {
                        name: r.user.name.to_owned(),
                        uid: r.user.uid,
                        gid: r.user.gid,
                    }),
                    Err(_) => Lookup::NoAnswer,
                },
                Lookup::Absent => Lookup::Absent,
                Lookup::NoAnswer => Lookup::NoAnswer,
            }
        }

        /// The group named `name`.
        pub fn group_named(&mut self, name: &str) -> Lookup<()> {
            let key = GroupKey::Name(name);
            match self.lookup(|b| GetGroup { key }.encode(b)) {
                Lookup::Found(_) => Lookup::Found(()),
                Lookup::Absent => Lookup::Absent,
                Lookup::NoAnswer => Lookup::NoAnswer,
            }
        }
    }

    impl Drop for Accounts {
        fn drop(&mut self) {
            if let Some(Some(conn)) = self.conn {
                let _ = handle_close(conn);
            }
        }
    }
}
