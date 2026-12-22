//! `rescued`, the recovery console's login piece (KuraFS 6J-6; owner ruling Q2): started by
//! `init` from the rescue stage (`/boot/etc/rescue.conf`), never on a normal start. Beside what
//! every service gets (`debug_log`, `outgoing`, its view `ns`, `lifecycle`) it holds a job
//! handle (`grants = job`, no `APP`) and its bootstrap handle `rescue` (`init`'s hand-off,
//! [`rescued::handoff`]); no identity authority, no verify or marks connection, no storage
//! connection. `init` spawns it as the recovery console's own unprivileged identity (KuraFS
//! 6J-6b, owner ruling of 2026-12-19: its own unprivileged account; the number is plan 6J-6b
//! ruling 1, not yet seen by the owner: `identity = rescue`, `sumi_proto::rescue::RESCUE_UID`
//! and `RESCUE_GID`, no other group). At startup it reads its own kernel stamp
//! on a message it sends itself and serves nothing unless the entire identity matches
//! ([`rescued::session::is_rescue_identity`]), so no console ever runs as anyone else.
//!
//! - **`/admin/login`** (published as its bare path, as `logind`'s on a normal start): the
//!   console hands its session connection over (`ATTACH_CONSOLE`), answered at once. A new
//!   handover from a console ends whatever that console had before. `RETICKET` is answered `OK`:
//!   `rescued` sets no mark or user on the screen (the marks connection is `logind`'s alone).
//! - **A console**: on the session connection it opens a job (`OPEN_JOB`), puts it in front and
//!   runs [`rescued::gate`] on the job's streams: the banner, then a line, then the menu or the
//!   recovery shell. Ctrl+D on an empty line ends the job's input: `rescued` hangs up, and the
//!   console asks again.
//! - **A session**: a job of its own in `rescued`'s, the program in a leaf job inside it, with the
//!   handles `tty`, `fd:0`–`fd:2` and `tty:job` (the console's, moved: `rescued` keeps no copy),
//!   `job` (a duplicate with `JOB_RIGHTS`) and `ns` (a view derived from `rescued`'s,
//!   [`rescued::view`]), acting as `rescued` (the rescue identity: it holds no authority to
//!   start anything as another), with no log handle. The menu on console 1 can also
//!   receive `blank-install` when there is no pool. It is a single service connection.
//!   A shell never inherits it. When the program ends, however it ends, the
//!   session's job is killed and the console hangs up.
//! - **The hand-off**: what comes on `rescue` is folded into what is known
//!   ([`rescued::handoff::Told`]); every banner on screen is shown again.
//!
//! Logs: `rescue for <cause>, access <access>` (once told), `not told why (<why>)`,
//! `session N on console C: <program>` and `session N ended (<code>)` (the exit code, or
//! `no code` for a program that was killed or could not be waited for).
//!
//! Exit codes: 1 a bootstrap handle is missing; 2 no port, view or server; 3 the port failed;
//! 4 it does not run as the rescue identity, or cannot tell (logged with the uid and gid).

#![cfg_attr(target_os = "sumi", feature(sumi_ext))]

#[cfg(target_os = "sumi")]
mod program {
    use std::collections::{BTreeMap, BTreeSet};
    use std::os::sumi::handle::{FromRawHandle, OwnedHandle};
    use std::os::sumi::process::{ChildExt, CommandExt};
    use std::process::{Child, Command, ExitCode, Stdio};

    use rescued::gate::{Act, Gate, Program, Rescued, Stage};
    use rescued::handoff::Told;
    use rescued::{session, view};
    use sumi_abi::{JOB_RIGHTS, JobLimits, LOG_ERROR, LOG_INFO, LOG_WARN, MSG_MAX_HANDLES};
    use sumi_config::session_view::VIEW_QUOTA_PAGES;
    use sumi_proto::header::{Header, set_txid};
    use sumi_proto::term::{
        ATTACH_CONSOLE, AttachConsole, EVENT, EVENT_INTERRUPT, Event, JobOpened, OpenJob, RETICKET,
        SetForeground,
    };
    use sumi_proto::{BAD_MESSAGE, NOT_FOUND, OK, Status, UNSUPPORTED, dir, kind};
    use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
    use sumi_rt::supervise::StatusName;
    use sumi_rt::{
        Error, Handle, MsgInfo, Packet, SIG_EXITED, SIG_PEER_CLOSED, SIG_READABLE, WAIT_FOREVER,
        bootstrap, channel_create, channel_read, channel_write, deadline_after, handle_close,
        handle_duplicate, job_create, job_kill, log_write, ns, port_create, port_wait,
        quota_create, stream_read, stream_write, wait_async,
    };

    const SECOND: u64 = 1_000_000_000;
    /// How long a call to `nsd` may take.
    const NS_NS: u64 = 2 * SECOND;
    /// The hand-off channel's port key.
    const KEY_TOLD: u64 = 1;
    /// Its lifecycle channel (shutdown spec §6.5).
    const KEY_LIFECYCLE: u64 = 9;
    /// A console's keys: its id times this, plus the kind.
    const KEYS_PER_CONSOLE: u64 = 16;
    const K_CONN: u64 = 0;
    const K_STDIN: u64 = 1;
    const K_PROGRAM: u64 = 2;
    /// The longest line kept at the banner.
    const LINE_MAX: usize = 256;

    fn close(handles: &[Handle]) {
        for &h in handles {
            let _ = handle_close(h);
        }
    }

    /// Probe the same directories that the menu opens. A dead mount can
    /// still be listed by nsd. Share one timeout across the roots and close
    /// every probe immediately so the child inherits no open connection.
    fn pool_opener(view: Handle) -> impl FnMut(&str) -> bool {
        let mut deadline = None;
        move |path| {
            let end = *deadline.get_or_insert_with(|| deadline_after(NS_NS));
            let Ok((conn, kind)) = ns::open(view, path, dir::DIRECTORY, end) else {
                return false;
            };
            close(&[conn]);
            kind == kind::DIR
        }
    }

    /// The stamp the kernel puts on this process's messages (its uid and gid among them):
    /// read from a message it sends itself through a fresh channel, as `own_pid` does.
    fn own_stamp() -> Result<sumi_abi::Stamp, Error> {
        let (a, b) = channel_create()?;
        let mut info = MsgInfo::default();
        let sent = channel_write(a, b"i", &[])
            .and_then(|()| channel_read(b, &mut [0; 1], &mut [], &mut info));
        close(&[a, b]);
        sent.map(|()| info.stamp)
    }

    fn owned(h: Handle) -> OwnedHandle {
        // SAFETY: `h` is a handle of this process that nothing here uses or closes after this:
        // the command takes it.
        unsafe { OwnedHandle::from_raw_handle(h.0) }
    }

    fn encode(encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>) -> Result<Vec<u8>, Status> {
        let mut buf = vec![0u8; 4096];
        let n = encode(&mut buf)?;
        buf.truncate(n);
        Ok(buf)
    }

    fn status_of(reply: &[u8]) -> Status {
        Header::decode(reply).map_or_else(|s| s, |h| h.status)
    }

    enum Read {
        Message(Vec<u8>, Vec<Handle>),
        Empty,
        Closed,
    }

    fn read(conn: Handle, buf: &mut [u8]) -> Read {
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        let mut info = MsgInfo::default();
        match channel_read(conn, buf, &mut handles, &mut info) {
            Ok(()) => {
                let n = (info.bytes as usize).min(buf.len());
                let h = (info.handles as usize).min(MSG_MAX_HANDLES);
                Read::Message(buf[..n].to_vec(), handles[..h].to_vec())
            }
            Err(Error::ShouldWait) => Read::Empty,
            Err(_) => Read::Closed,
        }
    }

    /// Writes all of `bytes` on `out` (a full stream drops the rest).
    fn write_out(out: Handle, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            match stream_write(out, bytes) {
                Ok(n) if n > 0 => bytes = &bytes[n.min(bytes.len())..],
                _ => return,
            }
        }
    }

    /// A request on the session connection not answered yet.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Call {
        OpenJob,
        Foreground,
    }

    /// The console's job (from `OPEN_JOB`).
    struct Term {
        stdin: Handle,
        stdout: Handle,
        stderr: Handle,
        tty: Handle,
        job: u32,
    }

    /// A running program: its process, its session's job and number.
    struct Running {
        child: Child,
        job: Handle,
        number: u32,
    }

    /// A console handed over.
    struct Console {
        n: u8,
        conn: Option<Handle>,
        txid: u32,
        calls: BTreeMap<u32, Call>,
        term: Option<Term>,
        gate: Option<Gate>,
        line: Vec<u8>,
        stdin_watched: bool,
        running: Option<Running>,
    }

    impl Console {
        fn close_all(&mut self) {
            if let Some(conn) = self.conn.take() {
                close(&[conn]);
            }
            if let Some(t) = self.term.take() {
                close(&[t.stdin, t.stdout, t.stderr, t.tty]);
            }
            if let Some(r) = self.running.take() {
                let _ = job_kill(r.job);
                close(&[r.job]);
            }
        }

        fn call(&mut self, call: Call, bytes: Result<Vec<u8>, Status>) -> Result<(), String> {
            let conn = self.conn.ok_or("no session connection")?;
            let mut bytes = bytes.map_err(|s| format!("{call:?}: {}", StatusName(s)))?;
            self.txid += 1;
            set_txid(&mut bytes, self.txid).map_err(|s| format!("txid: {}", StatusName(s)))?;
            channel_write(conn, &bytes, &[]).map_err(|e| format!("{call:?}: {e:?}"))?;
            self.calls.insert(self.txid, call);
            Ok(())
        }
    }

    struct Service {
        log: Handle,
        port: Handle,
        view: Handle,
        job: Handle,
        zone: String,
        rescued: Rescued,
        told: Option<Handle>,
        control: Option<Handle>,
        consoles: BTreeMap<u64, Console>,
        next_id: u64,
        sessions: u32,
        logins: BTreeSet<u64>,
        buf: Vec<u8>,
    }

    impl Service {
        fn say(&self, level: u8, args: std::fmt::Arguments<'_>) {
            let _ = log_write(self.log, level, &args.to_string());
        }

        /// The names in the directory `dir` of `rescued`'s view (none if it cannot be read).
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

        /// The hand-off channel said something, or closed.
        fn told_packet(&mut self) {
            let Some(h) = self.told else {
                return;
            };
            let before = self.rescued.told();
            let mut told = before;
            // Whether the first word was a message that does not decode (not a silent close).
            let mut malformed = false;
            let gone = loop {
                match read(h, &mut self.buf) {
                    Read::Message(bytes, handles) => {
                        close(&handles);
                        let next = told.after(&bytes);
                        malformed |= told == Told::Waiting && next == Told::Lost;
                        told = next;
                    }
                    Read::Empty => {
                        if wait_async(h, SIG_READABLE | SIG_PEER_CLOSED, self.port, KEY_TOLD)
                            .is_err()
                        {
                            break true;
                        }
                        break false;
                    }
                    Read::Closed => break true,
                }
            };
            if gone {
                close(&[h]);
                self.told = None;
                told = told.closed();
            }
            if told != before {
                let why = if malformed {
                    "init's hand-off message did not decode"
                } else {
                    "init closed the hand-off without a word"
                };
                self.tell(told, why);
            }
        }

        /// What is known changed to `told`: logged, and every banner shown again.
        fn tell(&mut self, told: Told, why: &str) {
            self.rescued.tell(told, pool_opener(self.view));
            match told {
                Told::Known(c, a) => self.say(
                    LOG_INFO,
                    format_args!("rescue for {}, access {}", c.name(), a.name()),
                ),
                Told::Lost => self.say(LOG_WARN, format_args!("not told why ({why})")),
                Told::Waiting => {}
            }
            let ids: Vec<u64> = self.consoles.keys().copied().collect();
            for id in ids {
                let acts = self.consoles[&id]
                    .gate
                    .as_ref()
                    .map(|g| self.rescued.retold(g))
                    .unwrap_or_default();
                self.apply(id, acts);
            }
        }

        fn attach(&mut self, a: AttachConsole, conn: Handle) {
            let old: Vec<u64> = self
                .consoles
                .iter()
                .filter(|(_, c)| c.n == a.console)
                .map(|(&id, _)| id)
                .collect();
            for id in old {
                self.end(id);
            }
            self.next_id += 1;
            let id = self.next_id;
            let mut c = Console {
                n: a.console,
                conn: Some(conn),
                txid: 0,
                calls: BTreeMap::new(),
                term: None,
                gate: None,
                line: Vec::new(),
                stdin_watched: false,
                running: None,
            };
            let key = id * KEYS_PER_CONSOLE + K_CONN;
            let opened = wait_async(conn, SIG_READABLE | SIG_PEER_CLOSED, self.port, key)
                .map_err(|e| format!("watch: {e:?}"))
                .and_then(|()| c.call(Call::OpenJob, encode(|b| OpenJob.encode(b))));
            match opened {
                Ok(()) => {
                    self.consoles.insert(id, c);
                }
                Err(why) => {
                    c.close_all();
                    self.say(LOG_WARN, format_args!("console {}: {why}", a.console));
                }
            }
        }

        fn console_packet(&mut self, id: u64, kind: u64) {
            if !self.consoles.contains_key(&id) {
                return;
            }
            match kind {
                K_CONN => self.session_message(id),
                K_STDIN => {
                    if let Some(c) = self.consoles.get_mut(&id) {
                        c.stdin_watched = false;
                    }
                    self.read_lines(id);
                }
                K_PROGRAM => self.program_ended(id),
                _ => {}
            }
        }

        /// What came on console `id`'s session connection.
        fn session_message(&mut self, id: u64) {
            loop {
                let Some(c) = self.consoles.get_mut(&id) else {
                    return;
                };
                let Some(conn) = c.conn else {
                    return;
                };
                let (bytes, handles) = match read(conn, &mut self.buf) {
                    Read::Message(bytes, handles) => (bytes, handles),
                    Read::Empty => {
                        let key = id * KEYS_PER_CONSOLE + K_CONN;
                        if wait_async(conn, SIG_READABLE | SIG_PEER_CLOSED, self.port, key).is_err()
                        {
                            return self.end(id);
                        }
                        return;
                    }
                    Read::Closed => return self.end(id),
                };
                let Ok(header) = Header::decode(&bytes) else {
                    close(&handles);
                    continue;
                };
                if header.txid == 0 {
                    // Ctrl+C at the banner: nothing to stop; a fresh line.
                    close(&handles);
                    let interrupt = header.ordinal == EVENT
                        && Event::decode(&bytes).is_ok_and(|e| e.kind == EVENT_INTERRUPT);
                    if interrupt && let Some(c) = self.consoles.get_mut(&id) {
                        c.line.clear();
                    }
                    continue;
                }
                let n = c.n;
                match c.calls.remove(&header.txid) {
                    Some(Call::OpenJob) => match JobOpened::decode(&bytes) {
                        Ok(j) if handles.len() == JobOpened::HANDLES => {
                            c.term = Some(Term {
                                stdin: handles[0],
                                stdout: handles[1],
                                stderr: handles[2],
                                tty: handles[3],
                                job: j.job,
                            });
                            let sent = c.call(
                                Call::Foreground,
                                encode(|b| SetForeground { job: j.job }.encode(b)),
                            );
                            if let Err(why) = sent {
                                self.say(LOG_WARN, format_args!("console {n}: {why}"));
                                return self.end(id);
                            }
                        }
                        _ => {
                            close(&handles);
                            let status = StatusName(status_of(&bytes));
                            self.say(
                                LOG_WARN,
                                format_args!("console {n}: OpenJob answered {status}"),
                            );
                            return self.end(id);
                        }
                    },
                    Some(Call::Foreground) => {
                        close(&handles);
                        let status = status_of(&bytes);
                        if status != OK {
                            self.say(
                                LOG_WARN,
                                format_args!(
                                    "console {n}: SetForeground answered {}",
                                    StatusName(status)
                                ),
                            );
                            return self.end(id);
                        }
                        let (gate, acts) = self.rescued.attach(n);
                        if let Some(c) = self.consoles.get_mut(&id) {
                            c.gate = Some(gate);
                        }
                        self.apply(id, acts);
                    }
                    None => close(&handles),
                }
            }
        }

        /// Reads console `id`'s lines while its banner wants one.
        fn read_lines(&mut self, id: u64) {
            loop {
                let port = self.port;
                let Some(c) = self.consoles.get_mut(&id) else {
                    return;
                };
                if !c.gate.as_ref().is_some_and(Gate::wants_line) {
                    return;
                }
                let Some(stdin) = c.term.as_ref().map(|t| t.stdin) else {
                    return;
                };
                let mut byte = [0u8; 1];
                match stream_read(stdin, &mut byte) {
                    Ok(1) => {
                        if byte[0] != b'\n' {
                            if c.line.len() < LINE_MAX {
                                c.line.push(byte[0]);
                            }
                            continue;
                        }
                        c.line.clear();
                        let mut gate = c.gate.take().expect("looked at above");
                        let acts = self.rescued.line(&mut gate);
                        if let Some(c) = self.consoles.get_mut(&id) {
                            c.gate = Some(gate);
                        }
                        self.apply(id, acts);
                    }
                    Ok(_) | Err(Error::ShouldWait) => {
                        if !c.stdin_watched {
                            let key = id * KEYS_PER_CONSOLE + K_STDIN;
                            if wait_async(stdin, SIG_READABLE | SIG_PEER_CLOSED, port, key).is_err()
                            {
                                return self.end(id);
                            }
                            c.stdin_watched = true;
                        }
                        return;
                    }
                    // The job's input ended (Ctrl+D on an empty line).
                    Err(_) => {
                        let mut gate = c.gate.take().expect("looked at above");
                        let acts = self.rescued.input_ended(&mut gate);
                        if let Some(c) = self.consoles.get_mut(&id) {
                            c.gate = Some(gate);
                        }
                        return self.apply(id, acts);
                    }
                }
            }
        }

        /// Carries out console `id`'s acts.
        fn apply(&mut self, id: u64, acts: Vec<Act>) {
            for act in acts {
                match act {
                    Act::Write(text) => {
                        if let Some(t) = self.consoles.get(&id).and_then(|c| c.term.as_ref()) {
                            write_out(t.stdout, text.as_bytes());
                        }
                    }
                    Act::Start(program) => {
                        if let Err(why) = self.start(id, program) {
                            self.say(LOG_ERROR, format_args!("cannot start {program:?}: {why}"));
                            return self.end(id);
                        }
                    }
                    Act::Control(request) => {
                        if let Some(h) = self.control.take() {
                            let mut bytes = [0; sumi_proto::HEADER_LEN + 2];
                            let sent = request
                                .encode(&mut bytes)
                                .is_ok_and(|n| channel_write(h, &bytes[..n], &[]).is_ok());
                            close(&[h]);
                            if !sent {
                                self.say(LOG_WARN, format_args!("recovery control unavailable"));
                            }
                        }
                    }
                    Act::HangUp => return self.end(id),
                }
            }
            self.read_lines(id);
        }

        /// A view for `program` ([`view::keeps`]) and the paths it keeps.
        fn view_for(&self, program: Program) -> Result<(Handle, Vec<String>), String> {
            let kept = view::keeps(
                self.rescued.view_access(program),
                |dir| self.names_in(dir),
                pool_opener(self.view),
            );
            let keep: Vec<&str> = kept.iter().map(String::as_str).collect();
            let quota = quota_create(VIEW_QUOTA_PAGES).map_err(|e| format!("quota: {e:?}"))?;
            ns::derive(self.view, &keep, &[], quota, deadline_after(NS_NS))
                .map(|v| (v, kept))
                .map_err(|s| format!("view: {}", StatusName(s)))
        }

        /// Starts `program` on console `id`: its session connection and job go to it.
        fn start(&mut self, id: u64, program: Program) -> Result<(), String> {
            // The console's handles are looked at before a view is made, so that a console
            // without them costs no view, and taken only together.
            let ready = self
                .consoles
                .get(&id)
                .is_some_and(|c| c.conn.is_some() && c.term.is_some());
            if !ready {
                return Err("no session connection".into());
            }
            let (made, port) = (self.view_for(program), self.port);
            let c = self.consoles.get_mut(&id).ok_or("no console")?;
            let (Some(conn), Some(term)) = (c.conn.take(), c.term.take()) else {
                // Not reached: both were there above, and nothing ran in between.
                if let Ok((view, _)) = made {
                    close(&[view]);
                }
                return Err("no session connection".into());
            };
            let handles = [conn, term.stdin, term.stdout, term.stderr, term.tty];
            let (view, kept) = match made {
                Ok(v) => v,
                Err(why) => {
                    close(&handles);
                    return Err(why);
                }
            };
            let jobs = job_create(self.job, &JobLimits::UNLIMITED, 0)
                .map_err(|e| format!("job: {e:?}"))
                .and_then(|session| {
                    let leaf = job_create(session, &JobLimits::UNLIMITED, 0);
                    let dup = handle_duplicate(session, JOB_RIGHTS);
                    match (leaf, dup) {
                        (Ok(leaf), Ok(dup)) => Ok((session, leaf, dup)),
                        (leaf, dup) => {
                            let _ = job_kill(session);
                            close(&[session]);
                            close(&leaf.into_iter().chain(dup).collect::<Vec<_>>());
                            Err("the program's jobs".to_string())
                        }
                    }
                });
            let (session, leaf, dup) = match jobs {
                Ok(j) => j,
                Err(why) => {
                    close(&handles);
                    close(&[view]);
                    return Err(why);
                }
            };
            let (path, args) = session::command(program);
            let home = session::directory(&kept);
            // Advertise the route to the local menu only. No child
            // receives the handle used to ask init.
            let mut env = session::environment(term.job, &self.zone, program, &kept);
            if matches!(program, Program::Menu(..)) && c.n == 1 && self.control.is_some() {
                env.push(("SUMI_RESCUE_CONTROL", "1".into()));
            }
            let mut command = Command::new(path);
            // A blank disk has no tree to inherit. Open just the
            // installer service directly in our view. Never pass a
            // directory, a raw device, or a connection to a shell.
            if session::offer_install(program, c.n, self.control.is_some()) {
                use sumi_proto::kura::rescue::blank;
                let route = format!("{}/sys/{}", sumi_config::RESCUE_POOL, blank::NODE);
                if let Ok((h, kind)) = ns::open_mode(self.view, &route, 0, 0, deadline_after(NS_NS))
                {
                    if kind == kind::SERVICE {
                        command.handle(blank::HANDLE, owned(h));
                    } else {
                        close(&[h]);
                    }
                }
            }
            let spawned = command
                .args(args)
                .env_clear()
                .envs(env)
                .current_dir(home)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .handle("tty", owned(conn))
                .handle("fd:0", owned(term.stdin))
                .handle("fd:1", owned(term.stdout))
                .handle("fd:2", owned(term.stderr))
                .handle("tty:job", owned(term.tty))
                .terminal(0b111)
                .handle("job", owned(dup))
                .handle("ns", owned(view))
                .job(owned(leaf))
                .spawn();
            let child = match spawned {
                Ok(child) => child,
                Err(e) => {
                    let _ = job_kill(session);
                    close(&[session]);
                    return Err(format!("{path}: {e}"));
                }
            };
            let key = id * KEYS_PER_CONSOLE + K_PROGRAM;
            let watched = wait_async(Handle(child.process()), SIG_EXITED, port, key);
            self.sessions += 1;
            let number = self.sessions;
            let n = c.n;
            c.running = Some(Running {
                child,
                job: session,
                number,
            });
            if let Err(e) = watched {
                return Err(format!("cannot watch {path}: {e:?}"));
            }
            self.say(
                LOG_INFO,
                format_args!("session {number} on console {n}: {path}"),
            );
            Ok(())
        }

        /// Console `id`'s program ended.
        fn program_ended(&mut self, id: u64) {
            let Some(c) = self.consoles.get_mut(&id) else {
                return;
            };
            let Some(r) = c.running.as_mut() else {
                return;
            };
            let code = match r.child.try_wait() {
                Ok(Some(status)) => status.code(),
                // Not ended yet (a stale packet): watched again.
                Ok(None) => {
                    let key = id * KEYS_PER_CONSOLE + K_PROGRAM;
                    let _ = wait_async(Handle(r.child.process()), SIG_EXITED, self.port, key);
                    return;
                }
                Err(_) => None,
            };
            let number = r.number;
            let Some(mut gate) = c.gate.take() else {
                return self.end(id);
            };
            let acts = self.rescued.ended(&mut gate, code);
            if let Some(c) = self.consoles.get_mut(&id) {
                c.gate = Some(gate);
            }
            let code = code.map_or_else(|| "no code".to_string(), |c| c.to_string());
            self.say(LOG_INFO, format_args!("session {number} ended ({code})"));
            self.apply(id, acts);
        }

        /// Ends console `id`: its session's job killed and every handle of it closed (a
        /// hang-up: the console asks again).
        fn end(&mut self, id: u64) {
            let Some(mut c) = self.consoles.remove(&id) else {
                return;
            };
            if let Some(mut gate) = c.gate.take()
                && gate.stage() != Stage::Done
            {
                self.rescued.gone(&mut gate);
            }
            c.close_all();
        }

        fn login_request(&mut self, header: &Header, msg: &[u8], handles: &[Handle]) -> Reply {
            match header.ordinal {
                ATTACH_CONSOLE => match AttachConsole::decode(msg) {
                    Ok(a) if handles.len() == AttachConsole::HANDLES => {
                        self.attach(a, handles[0]);
                        Reply::status(header, OK)
                    }
                    Ok(_) => {
                        close(handles);
                        Reply::status(header, BAD_MESSAGE)
                    }
                    Err(s) => {
                        close(handles);
                        Reply::status(header, s)
                    }
                },
                // No marks to set again: the screen's mark is `logind`'s.
                RETICKET => {
                    close(handles);
                    Reply::status(header, OK)
                }
                _ => {
                    close(handles);
                    Reply::status(header, UNSUPPORTED)
                }
            }
        }
    }

    impl Handler for Service {
        fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
            match (open.from, open.path, open.flags & dir::NODE != 0) {
                (None, "", false) => {
                    self.logins.insert(open.conn);
                    Ok(kind::SERVICE)
                }
                _ => Err(NOT_FOUND),
            }
        }

        fn request(
            &mut self,
            conn: u64,
            msg: &[u8],
            _info: &MsgInfo,
            handles: &[Handle],
        ) -> Option<Reply> {
            let Ok(header) = Header::decode(msg) else {
                close(handles);
                return None;
            };
            if !self.logins.contains(&conn) {
                close(handles);
                return Some(Reply::status(&header, NOT_FOUND));
            }
            Some(self.login_request(&header, msg, handles))
        }

        fn closed(&mut self, conn: u64) {
            self.logins.remove(&conn);
        }
    }

    fn other_packet(service: &mut Service, packet: &Packet) {
        match packet.key {
            KEY_TOLD => service.told_packet(),
            key => service.console_packet(key / KEYS_PER_CONSOLE, key % KEYS_PER_CONSOLE),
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
        let (Some(outgoing), Some(job)) = (boot.take("outgoing"), boot.take("job")) else {
            say(format_args!("a bootstrap handle is missing"));
            return ExitCode::from(1);
        };
        // 6J-6b: the console serves only as the rescue identity, never as root or another.
        match own_stamp() {
            Ok(me) if session::is_rescue_identity(&me) => {}
            Ok(me) => {
                let _ = log_write(
                    log,
                    LOG_ERROR,
                    &format!(
                        "runs as uid {} gid {} with {} supplementary groups, not the rescue identity: no console",
                        me.uid, me.gid, me.ngroups
                    ),
                );
                return ExitCode::from(4);
            }
            Err(e) => {
                let _ = log_write(
                    log,
                    LOG_ERROR,
                    &format!("cannot tell who it runs as ({e:?}): no console"),
                );
                return ExitCode::from(4);
            }
        }
        let told = boot.take(sumi_config::RESCUE_HANDOFF);
        let Ok(port) = port_create() else {
            say(format_args!("no port"));
            return ExitCode::from(2);
        };
        let Some(view) = ns::root() else {
            say(format_args!("no view"));
            return ExitCode::from(2);
        };
        let Ok(mut server) = Server::new(port, outgoing) else {
            say(format_args!("cannot serve {}", sumi_config::LOGIN_NODE));
            return ExitCode::from(2);
        };
        server.set_log(log);
        let zone = sumi_config::console::load(sumi_config::console::read_conf(|path| {
            std::fs::read(path).map_err(|e| e.to_string())
        }))
        .0
        .timezone
        .to_string();
        let menu = ns::open(view, session::MENU, 0, deadline_after(NS_NS))
            .map(|(conn, _)| close(&[conn]))
            .is_ok();
        let mut service = Service {
            log,
            port,
            view,
            job,
            zone,
            rescued: Rescued::new(menu),
            told,
            control: boot.take(sumi_config::RESCUE_CONTROL),
            consoles: BTreeMap::new(),
            next_id: 0,
            sessions: 0,
            logins: BTreeSet::new(),
            buf: vec![0u8; sumi_abi::MSG_MAX_BYTES],
        };
        match told {
            Some(h) => {
                if let Err(e) = wait_async(h, SIG_READABLE | SIG_PEER_CLOSED, port, KEY_TOLD) {
                    close(&[h]);
                    service.told = None;
                    service.tell(Told::Lost, &format!("watch: {e:?}"));
                }
            }
            None => service.tell(Told::Lost, "no hand-off handle"),
        }
        if !menu {
            say(format_args!(
                "no {}: Enter starts the recovery shell",
                session::MENU
            ));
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
                Err(Error::TimedOut) => continue,
                Err(e) => {
                    say(format_args!("port: {e:?}"));
                    return ExitCode::from(3);
                }
            };
            if let (KEY_LIFECYCLE, Some(own)) = (packet.key, own) {
                if sumi_rt::lifecycle::on_packet(own, port, KEY_LIFECYCLE).is_some() {
                    // A `STOP`: every session's job is killed.
                    let ids: Vec<u64> = service.consoles.keys().copied().collect();
                    for id in ids {
                        service.end(id);
                    }
                    return ExitCode::SUCCESS;
                }
            } else if server.owns(packet.key) {
                server.dispatch(&packet, &mut service);
            } else {
                other_packet(&mut service, &packet);
            }
        }
    }
}

#[cfg(target_os = "sumi")]
fn main() -> std::process::ExitCode {
    program::main()
}

/// `rescued` runs only on Sumi; on the host its library is what is tested.
#[cfg(not(target_os = "sumi"))]
fn main() {
    eprintln!("rescued runs on Sumi");
}
