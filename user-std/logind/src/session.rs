//! A login session (consoles spec §16.4, §17; plan 7d Task 4): one app.
//!
//! - **Its jobs** (rulings K18, T4-I3; final review I1): the session's job is made with
//!   `JOB_NEW_APP` (a new app, whose id is the job's) inside a free console *slot*, one of five
//!   jobs `logind` makes at its start in its own job, each with a session's caps and a
//!   session's start reserved ([`logind::budget::slot_limits`]): what one session spends
//!   never spends another console's start. The session's job has the priority ceiling 16 and
//!   a fifth of what `logind`'s caps in force leave past `logind`'s own share
//!   ([`logind::budget::session_limits`]: one session a console, five consoles); the shell
//!   runs in a leaf job inside it with a reserve of 512 frames and 256 KiB of kernel heap, and
//!   the rest of the session's cap is for the pipelines the shell makes in the session's job,
//!   through its `job` handle: a duplicate with `JOB_RIGHTS`, never `APP` (invariant A5), so
//!   nothing in a session can start an app of its own.
//! - **Its view** (decided; ruling K15; phase 7.7): derived from `logind`'s, keeping `/boot`,
//!   `/sys` and `/bin` (the system image), `/svc/accounts`, `/svc/privilege`, `/svc/devices`,
//!   `/svc/log`, `/tmp` and `/home` ([`logind::view`]). A view keeps only what is bound when it
//!   is made, so the ones that may not be (`/svc/privilege` before `privd`, `/svc/devices` and
//!   `/svc/log`) are looked up in `/svc` first and left out if missing (each logged once); a
//!   derive that still finds one gone is tried once more. No path is kept for the time: the
//!   kernel gives it to every program (phase 12 part A).
//! - **The shell** (the account's): started through `std` as the user (uid, gid and groups from
//!   `VERIFY`, through the identity authority: ruling K17), with the handles `tty` (the session
//!   connection, moved: `logind` keeps no copy, ruling K19), `fd:0`–`fd:2` and `tty:job` (the
//!   dialogue's job), `job` and `ns` (the session's view), and the start-up environment
//!   `HOME`, `USER`, `LOGNAME`, `SHELL`, `PATH=/bin:/usr/local/bin:/usr/bin`, `TERM=xterm-256color`,
//!   `COLORTERM=truecolor`, `EDITOR=kibi` (phase 7.6), `TZ` (the `timezone` of
//!   `/etc/console.conf`, read once at start, `UTC0` if it is no rule: phase 7.6 Task 3),
//!   `SUMI_TERMINAL_ID` (a new random number for each session) and
//!   `SUMI_TTY_JOB` (the dialogue's job's number, plan 7e ruling
//!   L12; `Account::shell_environment`), in its home. **No `debug_log`** (invariant A4): nothing in a
//!   session writes to the system log.
//! - **The probe**: no system call names a job's app id, so `logind` starts a copy of itself
//!   as the user in the session's job (with one channel end, `probe`, and nothing else: no
//!   view, no log); it writes one message and exits, and the message's stamp names the
//!   session's app, which `SESSION_OF` answers for from then on. The shell starts only then
//!   (ruling T4-I2): nothing of the user's runs in a session `SESSION_OF` cannot name. A probe
//!   that fails, says nothing or runs as someone else ends the session (`LOG_ERROR`).
//! - **Its account, again**: once the shell has started, the uid is looked up again
//!   (`LOOKUP_UID`; phase 7.6, ruling 76-C8 m7): a session whose account was removed while it
//!   logged in ends as a hang-up.
//! - **Its end**: when the shell ends, however it ends, the session's job is killed (every
//!   pipeline with it), so the session connection closes: the console hangs up, and asks for a
//!   new session (Review Focus 2). `logind` logs `session N ended` and clears the screen's user.

use std::os::sumi::handle::{FromRawHandle, OwnedHandle};
use std::os::sumi::process::{ChildExt, CommandExt};
use std::process::{Child, Command, Stdio};

use logind::budget::{
    CONSOLES, SHELL_RESERVE_FRAMES, SHELL_RESERVE_KERNEL_BYTES, session_limits, slot_limits,
};
use logind::dialogue::Account;
use logind::view;
use sumi_abi::{JOB_NEW_APP, JOB_RIGHTS, JobLimits, LOG_ERROR, LOG_INFO, SpawnIdentity};
use sumi_proto::NOT_FOUND;
use sumi_proto::screen::SetUser;
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Handle, MsgInfo, SIG_EXITED, SIG_PEER_CLOSED, SIG_READABLE, channel_create, channel_read,
    deadline_after, handle_duplicate, job_create, job_info, job_kill, ns, quota_create, random_get,
    spawn, wait_async,
};

use crate::console::{Console, K_PROBE, K_SHELL, Term};
use crate::program::{Logind, NS_NS, close, encode};

/// The probe: this program, a service of the second stage (phase 10 stage 4, Task 9: R94).
const SELF_PATH: &str = "/sys/services/logind";

/// A session: starting (its probe runs; nothing of the user's yet), then running (its shell).
pub struct Session {
    pub number: u32,
    pub name: String,
    pub uid: u32,
    /// The session's job (`APP_JOB_RIGHTS`), killed at the end (and on a `STOP`).
    pub job: Handle,
    /// The console slot it was made in (an index of `Logind::slots`), freed at the end.
    slot: Option<usize>,
    /// The shell's leaf job and the account, until the shell starts.
    starting: Option<(Handle, Account)>,
    /// The shell, once started (dropping it closes its process handle).
    shell: Option<Child>,
    link: Option<OwnedHandle>,
    /// The session's app, once the probe has said: the shell starts only then (ruling T4-I2).
    pub app: Option<u64>,
    /// The probe's channel end, until it has said.
    probe: Option<Handle>,
}

impl Session {
    pub(crate) fn desktop_link(
        &self,
        account: &Account,
    ) -> Option<(sumi_exchange::Peer, OwnedHandle)> {
        use std::os::sumi::handle::AsRawHandle;
        let endpoint = Handle(self.link.as_ref()?.as_raw_handle());
        let pid = u64::from(self.shell.as_ref()?.id());
        let stamp = sumi_rt::process_info(self.job, pid).ok()?;
        if self.uid != account.uid
            || self.name != account.name
            || stamp.state != sumi_abi::PROCESS_RUNNING
            || stamp.uid != self.uid
            || stamp.app != self.app?
        {
            return None;
        }
        let peer = sumi_exchange::Peer {
            session: self.number.into(),
            uid: self.uid,
            app: stamp.app,
            pid,
        };
        let (a, b) = channel_create().ok()?;
        if sumi_rt::channel_write(endpoint, b"DL01", &[b]).is_err() {
            close(&[a, b]);
            return None;
        }
        Some((peer, owned(a)))
    }
}

/// `h`, owned (for `CommandExt::handle`).
fn owned(h: Handle) -> OwnedHandle {
    // SAFETY: `h` is a handle of this process that nothing here uses or closes after this:
    // the command takes it.
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}

/// The program at `path` of `view` as a memory object to spawn: the frozen version `kurafsd`
/// shares for a file of `/sys` (`GetSlice`, phase 10 stage 4), read, map and execute and never
/// write, charged to none of `logind`'s quotas and none of the session's; the loader maps it
/// into the session's job as any program of `/sys` is mapped. Nothing is copied.
fn elf_of(view: Handle, path: &str) -> Result<Handle, String> {
    let (conn, _) = ns::open(view, path, 0, deadline_after(NS_NS))
        .map_err(|s| format!("{path}: {}", StatusName(s)))?;
    let got = sumi_rt::file::get_slice(conn, deadline_after(NS_NS))
        .map_err(|s| format!("{path}: {}", StatusName(s)))
        .and_then(|(slice, _)| slice.ok_or_else(|| format!("{path}: empty")));
    close(&[conn]);
    got
}

impl Logind {
    /// The paths a session's view can keep now: [`view::KEEP`] without the optional ones not
    /// bound (each logged the first time). If that cannot be looked up, a session starts without
    /// any of these.
    fn keeps(&mut self) -> Vec<&'static str> {
        let bound = match ns::names_in(self.view, "/svc", deadline_after(NS_NS)) {
            Ok(bound) => bound,
            Err(s) => {
                self.say(format_args!(
                    "a session's view: cannot look up what is bound: {}",
                    StatusName(s)
                ));
                return view::keeps(&[]).0;
            }
        };
        let (kept, missing) = view::keeps(&bound);
        for &path in &missing {
            if self.missing.insert(path) {
                self.say(format_args!("sessions' views lack {path} (not bound)"));
            }
        }
        kept
    }

    /// A new view for a session.
    fn session_view(&mut self) -> Result<Handle, String> {
        let mut tries = 2;
        loop {
            tries -= 1;
            let keep = self.keeps();
            let quota =
                quota_create(view::VIEW_QUOTA_PAGES).map_err(|e| format!("quota: {e:?}"))?;
            match ns::derive(self.view, &keep, &[], quota, deadline_after(NS_NS)) {
                Ok(view) => return Ok(view),
                // One was unbound since it was looked up.
                Err(s) if s == NOT_FOUND && tries > 0 => {}
                Err(s) => return Err(format!("view: {}", StatusName(s))),
            }
        }
    }

    /// Makes the console slots (final review I1; [`logind::budget`]): one job a console in
    /// `logind`'s, each with a session's start reserved. A slot that cannot be made is logged,
    /// and its console's session is made in `logind`'s job as it stands.
    pub fn make_slots(&mut self) {
        let in_force = match job_info(self.job) {
            Ok(l) => l,
            Err(e) => {
                self.log_at(LOG_ERROR, format_args!("no session slots: job_info: {e:?}"));
                return;
            }
        };
        let limits = slot_limits(&self.console_pool(in_force));
        for _ in 0..CONSOLES {
            match job_create(self.job, &limits, 0) {
                Ok(slot) => self.slots.push((slot, false)),
                Err(e) => {
                    self.log_at(LOG_ERROR, format_args!("a session slot: {e:?}"));
                    return;
                }
            }
        }
        self.say(format_args!("{} session slots reserved", self.slots.len()));
    }

    /// The session's job (in a free slot, whose index it gives, else in `logind`'s job) and
    /// the shell's leaf job in it.
    fn session_jobs(&mut self) -> Result<(Handle, Option<usize>, Handle), String> {
        let in_force = job_info(self.job).map_err(|e| format!("job_info: {e:?}"))?;
        let limits = session_limits(&self.console_pool(in_force));
        let slot = self.slots.iter().position(|&(_, busy)| !busy);
        let parent = slot.map_or(self.job, |i| self.slots[i].0);
        let session =
            job_create(parent, &limits, JOB_NEW_APP).map_err(|e| format!("job: {e:?}"))?;
        let leaf = JobLimits {
            reserve_frames: SHELL_RESERVE_FRAMES,
            reserve_kernel_bytes: SHELL_RESERVE_KERNEL_BYTES,
            ..JobLimits::UNLIMITED
        };
        match job_create(session, &leaf, 0) {
            Ok(leaf) => {
                if let Some(i) = slot {
                    self.slots[i].1 = true;
                }
                Ok((session, slot, leaf))
            }
            Err(e) => {
                let _ = job_kill(session);
                close(&[session]);
                Err(format!("the shell's job: {e:?}"))
            }
        }
    }

    /// Starts the shell of `account` in the session's job `session` (its leaf job `leaf`, which
    /// it takes) with the session connection `conn` and the dialogue's job `term`, which it
    /// takes whatever happens. The caller kills the session's job if it fails.
    fn spawn_shell(
        &mut self,
        account: &Account,
        session: Handle,
        leaf: Handle,
        conn: Handle,
        term: Term,
    ) -> Result<(Child, Option<OwnedHandle>), String> {
        let handles = [conn, term.stdin, term.stdout, term.stderr, term.tty];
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
                return Err(why);
            }
        };
        // A failed spawn consumes the handles given (`std` 7b follow-up): the session
        // connection closes, a hang-up.
        let mut command = Command::new(&account.shell);
        let link = if self.graphical_enabled() && account.shell == "/bin/fude" {
            // Console startup does not depend on the desktop. This endpoint
            // has no launch authority until a separate approval is sent.
            channel_create().ok().map(|(a, b)| {
                command.handle("desktop-link", owned(b));
                owned(a)
            })
        } else {
            None
        };
        let mut random = [0; 8];
        let random = random_get(&mut random).is_ok().then_some(random);
        let spawned = command
            .env_clear()
            .envs(account.shell_environment(term.job, &self.zone, random))
            .current_dir(&account.home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .handle("tty", owned(conn))
            .handle("fd:0", owned(term.stdin))
            .handle("fd:1", owned(term.stdout))
            .handle("fd:2", owned(term.stderr))
            .handle("tty:job", owned(term.tty))
            // The three streams are the session's console job's (phase 7.5b, invariant P7).
            .terminal(0b111)
            .handle("job", owned(job))
            .handle("ns", owned(view))
            .identity(self.authority.0, account.uid, account.gid, &account.groups)
            .job(owned(leaf))
            .spawn();
        spawned
            .map(|child| (child, link))
            .map_err(|e| format!("{}: {e}", account.shell))
    }

    /// Starts the probe in the session's job `session` as `account`: its channel end.
    pub(crate) fn spawn_probe(&self, session: Handle, account: &Account) -> Result<Handle, String> {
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
            None,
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
    /// the connections the shell takes. The session's jobs are made and its probe started;
    /// the shell starts when the probe has named the session's app (ruling T4-I2:
    /// `SESSION_OF` answers for everything the user runs).
    pub fn start_session(&mut self, id: u64) {
        let Some(c) = self.consoles.get_mut(&id) else {
            return;
        };
        let Some(account) = c.start.take() else {
            return;
        };
        let (n, probe_key) = (c.n, c.key(K_PROBE));
        let fail = |l: &mut Logind, why: String| {
            l.log_at(
                LOG_ERROR,
                format_args!("cannot start a session for {} on {n}: {why}", account.name),
            );
            l.end(id);
        };
        let (job, slot, leaf) = match self.session_jobs() {
            Ok(j) => j,
            Err(why) => return fail(self, why),
        };
        let probe = self.spawn_probe(job, &account).and_then(|ours| {
            wait_async(ours, SIG_READABLE | SIG_PEER_CLOSED, self.port, probe_key)
                .map(|()| ours)
                .map_err(|e| {
                    close(&[ours]);
                    format!("watch: {e:?}")
                })
        });
        let probe = match probe {
            Ok(p) => p,
            Err(why) => {
                let _ = job_kill(job);
                close(&[job, leaf]);
                self.free_slot(slot);
                return fail(self, format!("the probe: {why}"));
            }
        };
        self.sessions += 1;
        *self.per_user.entry(account.uid).or_default() += 1;
        let session = Session {
            number: self.sessions,
            name: account.name.clone(),
            uid: account.uid,
            job,
            slot,
            starting: Some((leaf, account)),
            shell: None,
            link: None,
            app: None,
            probe: Some(probe),
        };
        if let Some(c) = self.consoles.get_mut(&id) {
            c.session = Some(session);
        }
    }

    /// Console `id`'s session's probe said (or ended without a word): the session's app is
    /// known, and its shell starts; else the session ends (ruling T4-I2).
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
        let read = channel_read(probe, &mut buf, &mut [], &mut info);
        close(&[probe]);
        let answer = match read {
            Ok(()) if info.stamp.uid == s.uid => Ok(info.stamp.app),
            Ok(()) => Err("the probe ran as someone else".to_string()),
            Err(e) => Err(format!("the probe said nothing: {e:?}")),
        };
        match answer {
            Ok(app) => {
                s.app = Some(app);
                self.say(format_args!("session {number} is app {app}"));
                self.start_shell(id);
            }
            Err(why) => {
                self.log_at(LOG_ERROR, format_args!("session {number}: {why}"));
                self.end(id);
            }
        }
    }

    /// Starts console `id`'s session's shell (its app is known): the session connection and
    /// the dialogue's job go to it.
    fn start_shell(&mut self, id: u64) {
        let Some(c) = self.consoles.get_mut(&id) else {
            return;
        };
        let (n, ticket, shell_key) = (c.n, c.ticket, c.key(K_SHELL));
        let (Some(conn), Some(term)) = (c.conn.take(), c.term.take()) else {
            return self.end(id);
        };
        let Some(s) = c.session.as_mut() else {
            close(&[conn, term.stdin, term.stdout, term.stderr, term.tty]);
            return self.end(id);
        };
        let Some((leaf, account)) = s.starting.take() else {
            close(&[conn, term.stdin, term.stdout, term.stderr, term.tty]);
            return self.end(id);
        };
        let (job, number) = (s.job, s.number);
        if let Some(line) = self.history.line(account.uid, &self.zone) {
            crate::console::write_out(term.stdout, line.as_bytes());
        }
        let (shell, link) = match self.spawn_shell(&account, job, leaf, conn, term) {
            Ok(shell) => shell,
            Err(why) => {
                self.log_at(
                    LOG_ERROR,
                    format_args!("cannot start a session for {} on {n}: {why}", account.name),
                );
                return self.end(id);
            }
        };
        let watched = wait_async(Handle(shell.process()), SIG_EXITED, self.port, shell_key);
        if let Some(s) = self.consoles.get_mut(&id).and_then(|c| c.session.as_mut()) {
            s.shell = Some(shell);
            s.link = link;
        }
        if let Err(e) = watched {
            // A session whose end cannot be seen would never end: none at all.
            self.log_at(
                LOG_ERROR,
                format_args!("session {number}: cannot watch the shell: {e:?}"),
            );
            return self.end(id);
        }
        self.log_at(
            LOG_INFO,
            format_args!("{} logged in on {n} (session {number})", account.name),
        );
        if let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            // Sumi falls back to uptime at the epoch if the RTC is unavailable.
            if now > std::time::Duration::from_nanos(sumi_rt::clock_get()) {
                self.record_login(account.uid, now.as_secs(), n);
            }
        }
        let name = account.name.as_str();
        self.marks(encode(|b| SetUser { ticket, name }.encode(b)));
        // A removal may have passed while this login did (ruling 76-C8 m7): looked up again.
        let _ = self.recheck(id, number, account.uid);
    }

    /// Console `c`'s session `s` ended (its shell ended, its probe failed, or the console
    /// handed over again): everything in it is killed.
    pub fn session_ended(&mut self, c: &Console, s: Session) {
        let _ = job_kill(s.job);
        close(&[s.job]);
        self.free_slot(s.slot);
        if let Some(probe) = s.probe {
            close(&[probe]);
        }
        if let Some((leaf, _)) = s.starting {
            close(&[leaf]);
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

    /// The slot `slot` (if any) is free for the next session.
    fn free_slot(&mut self, slot: Option<usize>) {
        if let Some(entry) = slot.and_then(|i| self.slots.get_mut(i)) {
            entry.1 = false;
        }
    }
}
