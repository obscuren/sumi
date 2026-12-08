//! A login session (consoles spec §16.4, §17; plan 7d Task 4): one app.
//!
//! - **Its jobs** (ruling K18): the session's job is made in `logind`'s with `JOB_NEW_APP` (a
//!   new app, whose id is the job's), with the priority ceiling 16 and half of `logind`'s caps
//!   in force (the default share of a child without caps, `DEFAULT_CHILD_SHARE`); the shell
//!   runs in a leaf job inside it with a reserve of 512 frames and 256 KiB of kernel heap, and
//!   the rest of the session's cap is for the pipelines the shell makes in the session's job,
//!   through its `job` handle: a duplicate with `JOB_RIGHTS`, never `APP` (invariant A5), so
//!   nothing in a session can start an app of its own.
//! - **Its view** (decided; ruling K15): derived from `logind`'s, keeping `/boot`,
//!   `/svc/accounts`, `/svc/privilege`, `/svc/devices`, `/svc/log`, `/tmp`, `/home` and
//!   `/dev/rtc0`. A view keeps only what is bound when it is made, so the ones that may not be
//!   (`/svc/privilege` before `privd`, `/dev/rtc0` before its driver, `/svc/devices` and
//!   `/svc/log`) are looked up in `/svc` and `/dev` first and left out if missing (each logged
//!   once); a derive that still finds one gone is tried once more.
//! - **The shell** (the account's): started through `std` as the user (uid, gid and groups from
//!   `VERIFY`, through the identity authority: ruling K17), with the handles `tty` (the session
//!   connection, moved: `logind` keeps no copy, ruling K19), `fd:0`–`fd:2` and `tty:job` (the
//!   dialogue's job), `job` and `ns` (the session's view), and the start-up environment
//!   `HOME`, `USER`, `LOGNAME`, `SHELL`, `PATH=/boot/bin`, `TERM=xterm-256color`,
//!   `COLORTERM=truecolor`, in its home. **No `debug_log`** (invariant A4): nothing in a
//!   session writes to the system log.
//! - **The probe**: no system call names a job's app id, so `logind` starts a copy of itself
//!   as the user in the session's job (with one channel end, `probe`, and nothing else: no
//!   view, no log); it writes one message and exits, and the message's stamp names the
//!   session's app, which `SESSION_OF` answers for from then on.
//! - **Its end**: when the shell ends, however it ends, the session's job is killed (every
//!   pipeline with it), so the session connection closes: the console hangs up, and asks for a
//!   new session (Review Focus 2). `logind` logs `session N ended` and clears the screen's user.

use std::os::sumi::handle::{FromRawHandle, OwnedHandle};
use std::os::sumi::process::{ChildExt, CommandExt};
use std::process::{Child, Command, Stdio};

use logind::dialogue::Account;
use sumi_abi::{JOB_NEW_APP, JOB_RIGHTS, JobLimits, LOG_ERROR, LOG_INFO, SpawnIdentity};
use sumi_config::{DEFAULT_CHILD_SHARE, Limits};
use sumi_proto::NOT_FOUND;
use sumi_proto::screen::SetUser;
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Handle, MsgInfo, SIG_EXITED, SIG_PEER_CLOSED, SIG_READABLE, channel_create, channel_read,
    deadline_after, handle_duplicate, job_create, job_info, job_kill, ns, quota_create, spawn,
    wait_async,
};

use crate::console::{Console, K_PROBE, K_SHELL, Term};
use crate::program::{Logind, NS_NS, close, encode};

/// A session's priority ceiling (ruling K18).
const SESSION_PRIORITY: u64 = 16;
/// The shell's leaf job's reserves (decided: as a supervisor's own leaf).
const SHELL_RESERVE_FRAMES: u64 = 512;
const SHELL_RESERVE_KERNEL_BYTES: u64 = 256 << 10;
/// The paths a session's view keeps.
const KEEP: &[&str] = &[
    "/boot",
    "/svc/accounts",
    "/svc/privilege",
    "/svc/devices",
    "/svc/log",
    "/tmp",
    "/home",
    "/dev/rtc0",
];
/// The ones looked up first (directory, name): they may not be bound yet.
const OPTIONAL: &[(&str, &str, &str)] = &[
    ("/svc", "privilege", "/svc/privilege"),
    ("/svc", "devices", "/svc/devices"),
    ("/svc", "log", "/svc/log"),
    ("/dev", "rtc0", "/dev/rtc0"),
];
/// The deposit a view takes (`nsd` refuses a view larger than 16 pages).
const VIEW_QUOTA_PAGES: u64 = 16;
/// The probe: this program.
const SELF_PATH: &str = "/boot/bin/logind";
const PAGE: u64 = 4096;

/// A session that runs.
pub struct Session {
    pub number: u32,
    pub name: String,
    pub uid: u32,
    /// The session's job (`APP_JOB_RIGHTS`), killed at the end.
    job: Handle,
    /// The shell (dropping it closes its process handle).
    shell: Child,
    /// The session's app, once the probe has said.
    pub app: Option<u64>,
    /// The probe's channel end, until it has said.
    probe: Option<Handle>,
}

/// `h`, owned (for `CommandExt::handle`).
fn owned(h: Handle) -> OwnedHandle {
    // SAFETY: `h` is a handle of this process that nothing here uses or closes after this:
    // the command takes it.
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}

/// The program at `path` of `view` as a memory object to spawn.
fn elf_of(view: Handle, path: &str) -> Result<Handle, String> {
    let (conn, _) = ns::open(view, path, 0, deadline_after(NS_NS))
        .map_err(|s| format!("{path}: {}", StatusName(s)))?;
    let got = sumi_rt::file::stat(conn, deadline_after(NS_NS))
        .map_err(|s| format!("stat {path}: {}", StatusName(s)))
        .and_then(|size| {
            let quota =
                quota_create(size.div_ceil(PAGE).max(1)).map_err(|e| format!("quota: {e:?}"))?;
            sumi_rt::file::get_vmo(conn, quota, deadline_after(NS_NS))
                .map(|(vmo, _)| vmo)
                .map_err(|s| format!("{path}: {}", StatusName(s)))
        });
    close(&[conn]);
    got
}

impl Logind {
    /// The names in the directory `dir` of `logind`'s view (none if it cannot be read).
    fn names_in(&self, dir: &str) -> Vec<String> {
        let Ok((conn, _)) = ns::open(self.view, dir, 0, deadline_after(NS_NS)) else {
            return Vec::new();
        };
        let names = ns::read_dir(conn, deadline_after(NS_NS))
            .map(|entries| entries.into_iter().map(|(name, _)| name).collect())
            .unwrap_or_default();
        close(&[conn]);
        names
    }

    /// The paths a session's view can keep now: [`KEEP`] without the optional ones not bound
    /// (each logged the first time).
    fn keeps(&mut self) -> Vec<&'static str> {
        let (svc, dev) = (self.names_in("/svc"), self.names_in("/dev"));
        let mut missing = Vec::new();
        for &(dir, name, path) in OPTIONAL {
            let names = if dir == "/svc" { &svc } else { &dev };
            if !names.iter().any(|n| n == name) {
                missing.push(path);
            }
        }
        for &path in &missing {
            if self.missing.insert(path) {
                self.say(format_args!("sessions' views lack {path} (not bound)"));
            }
        }
        KEEP.iter()
            .copied()
            .filter(|p| !missing.contains(p))
            .collect()
    }

    /// A new view for a session.
    fn session_view(&mut self) -> Result<Handle, String> {
        let mut tries = 2;
        loop {
            tries -= 1;
            let keep = self.keeps();
            let quota = quota_create(VIEW_QUOTA_PAGES).map_err(|e| format!("quota: {e:?}"))?;
            match ns::derive(self.view, &keep, &[], quota, deadline_after(NS_NS)) {
                Ok(view) => return Ok(view),
                // One was unbound since it was looked up.
                Err(s) if s == NOT_FOUND && tries > 0 => {}
                Err(s) => return Err(format!("view: {}", StatusName(s))),
            }
        }
    }

    /// The session's job and the shell's leaf job in it.
    fn session_jobs(&self) -> Result<(Handle, Handle), String> {
        let in_force = job_info(self.job).map_err(|e| format!("job_info: {e:?}"))?;
        let limits = Limits {
            max_priority: Some(SESSION_PRIORITY),
            ..Limits::default()
        }
        .to_job_limits(&in_force, Some(DEFAULT_CHILD_SHARE));
        let session =
            job_create(self.job, &limits, JOB_NEW_APP).map_err(|e| format!("job: {e:?}"))?;
        let leaf = JobLimits {
            reserve_frames: SHELL_RESERVE_FRAMES,
            reserve_kernel_bytes: SHELL_RESERVE_KERNEL_BYTES,
            ..JobLimits::UNLIMITED
        };
        match job_create(session, &leaf, 0) {
            Ok(leaf) => Ok((session, leaf)),
            Err(e) => {
                let _ = job_kill(session);
                close(&[session]);
                Err(format!("the shell's job: {e:?}"))
            }
        }
    }

    /// Starts the shell of `account` in a new session with the session connection `conn` and
    /// the dialogue's job `term`, which it takes whatever happens: the session's job and the
    /// shell.
    fn spawn_shell(
        &mut self,
        account: &Account,
        conn: Handle,
        term: Term,
    ) -> Result<(Handle, Child), String> {
        let handles = [conn, term.stdin, term.stdout, term.stderr, term.tty];
        let (session, leaf) = self.session_jobs().inspect_err(|_| close(&handles))?;
        let made = handle_duplicate(session, JOB_RIGHTS)
            .map_err(|e| format!("job handle: {e:?}"))
            .and_then(|job| match self.session_view() {
                Ok(view) => Ok((job, view)),
                Err(why) => {
                    close(&[job]);
                    Err(why)
                }
            });
        let (job, view) = match made {
            Ok(m) => m,
            Err(why) => {
                close(&handles);
                close(&[leaf]);
                let _ = job_kill(session);
                close(&[session]);
                return Err(why);
            }
        };
        let name = &account.name;
        // A failed spawn consumes the handles given (`std` 7b follow-up): the session
        // connection closes, a hang-up.
        let spawned = Command::new(&account.shell)
            .env_clear()
            .env("HOME", &account.home)
            .env("USER", name)
            .env("LOGNAME", name)
            .env("SHELL", &account.shell)
            .env("PATH", "/boot/bin")
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .current_dir(&account.home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .handle("tty", owned(conn))
            .handle("fd:0", owned(term.stdin))
            .handle("fd:1", owned(term.stdout))
            .handle("fd:2", owned(term.stderr))
            .handle("tty:job", owned(term.tty))
            .handle("job", owned(job))
            .handle("ns", owned(view))
            .identity(self.authority.0, account.uid, account.gid, &account.groups)
            .job(owned(leaf))
            .spawn();
        match spawned {
            Ok(shell) => Ok((session, shell)),
            Err(e) => {
                let _ = job_kill(session);
                close(&[session]);
                Err(format!("{}: {e}", account.shell))
            }
        }
    }

    /// Starts the probe in the session's job `session` as `account`: its channel end.
    fn spawn_probe(&self, session: Handle, account: &Account) -> Result<Handle, String> {
        let elf = elf_of(self.view, SELF_PATH)?;
        let (ours, theirs) = match channel_create() {
            Ok(pair) => pair,
            Err(e) => {
                close(&[elf]);
                return Err(format!("channel: {e:?}"));
            }
        };
        let mut identity = SpawnIdentity {
            authority: self.authority.0,
            uid: account.uid,
            gid: account.gid,
            ngroups: account.groups.len() as u32,
            ..SpawnIdentity::default()
        };
        let groups = account.groups.len().min(identity.groups.len());
        identity.groups[..groups].copy_from_slice(&account.groups[..groups]);
        let spawned = spawn(
            session,
            elf,
            &[theirs],
            b"probe\0",
            "loginprobe",
            Some(&identity),
            &[],
        );
        close(&[elf]);
        match spawned {
            Ok((_, process)) => {
                close(&[process]);
                Ok(ours)
            }
            Err(e) => {
                close(&[ours, theirs]);
                Err(format!("spawn: {e:?}"))
            }
        }
    }

    /// Starts console `id`'s session: its dialogue accepted someone, and nothing is pending on
    /// the connections the shell takes.
    pub fn start_session(&mut self, id: u64) {
        let Some(c) = self.consoles.get_mut(&id) else {
            return;
        };
        let (Some(account), Some(conn), Some(term)) =
            (c.start.take(), c.conn.take(), c.term.take())
        else {
            return self.end(id);
        };
        let (n, ticket) = (c.n, c.ticket);
        let (shell_key, probe_key) = (c.key(K_SHELL), c.key(K_PROBE));
        let (job, shell) = match self.spawn_shell(&account, conn, term) {
            Ok(s) => s,
            Err(why) => {
                self.log_at(
                    LOG_ERROR,
                    format_args!("cannot start a session for {} on {n}: {why}", account.name),
                );
                return self.end(id);
            }
        };
        self.sessions += 1;
        let number = self.sessions;
        let mut session = Session {
            number,
            name: account.name.clone(),
            uid: account.uid,
            job,
            shell,
            app: None,
            probe: None,
        };
        if let Err(e) = wait_async(
            Handle(session.shell.process()),
            SIG_EXITED,
            self.port,
            shell_key,
        ) {
            // A session whose end cannot be seen would never end: none at all.
            self.log_at(
                LOG_ERROR,
                format_args!("session {number}: cannot watch the shell: {e:?}"),
            );
            let _ = job_kill(job);
            close(&[job]);
            return self.end(id);
        }
        *self.per_user.entry(account.uid).or_default() += 1;
        self.log_at(
            LOG_INFO,
            format_args!("{} logged in on {n} (session {number})", account.name),
        );
        let name = account.name.as_str();
        self.marks(encode(|b| SetUser { ticket, name }.encode(b)));
        match self.spawn_probe(job, &account).and_then(|ours| {
            wait_async(ours, SIG_READABLE | SIG_PEER_CLOSED, self.port, probe_key)
                .map(|()| ours)
                .map_err(|e| {
                    close(&[ours]);
                    format!("watch: {e:?}")
                })
        }) {
            Ok(ours) => session.probe = Some(ours),
            Err(why) => self.say(format_args!("session {number}: no probe: {why}")),
        }
        if let Some(c) = self.consoles.get_mut(&id) {
            c.session = Some(session);
        }
    }

    /// Console `id`'s session's probe said (or ended without a word).
    pub fn probe_answered(&mut self, id: u64) {
        let Some(s) = self.consoles.get_mut(&id).and_then(|c| c.session.as_mut()) else {
            return;
        };
        let Some(probe) = s.probe.take() else {
            return;
        };
        let mut buf = [0u8; 8];
        let mut info = MsgInfo::default();
        let number = s.number;
        match channel_read(probe, &mut buf, &mut [], &mut info) {
            Ok(()) if info.stamp.uid == s.uid => {
                s.app = Some(info.stamp.app);
                let app = info.stamp.app;
                self.say(format_args!("session {number} is app {app}"));
            }
            Ok(()) => self.say(format_args!(
                "session {number}: the probe ran as someone else"
            )),
            Err(e) => self.say(format_args!(
                "session {number}: the probe said nothing: {e:?}"
            )),
        }
        close(&[probe]);
    }

    /// Console `c`'s session `s` ended (its shell ended, or the console handed over again):
    /// everything in it is killed.
    pub fn session_ended(&mut self, c: &Console, s: Session) {
        let _ = job_kill(s.job);
        close(&[s.job]);
        if let Some(probe) = s.probe {
            close(&[probe]);
        }
        drop(s.shell);
        if let Some(count) = self.per_user.get_mut(&s.uid) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.per_user.remove(&s.uid);
            }
        }
        self.log_at(LOG_INFO, format_args!("session {} ended", s.number));
        let ticket = c.ticket;
        self.marks(encode(|b| SetUser { ticket, name: "" }.encode(b)));
    }
}
