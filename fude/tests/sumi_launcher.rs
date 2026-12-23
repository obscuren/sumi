//! Fude's Sumi launcher (plan 7e Task 3) on the host, over a fake spawner that records what it
//! is asked and runs each "process" as a thread: pipelines (a job each, invariant P3),
//! Ctrl+C, Ctrl+Z, `fg`, `bg`, `kill`, the hang-up, and redirections through one pump per file
//! (ruling L10).
//!
//! The job-control hook is process-wide (as signals are), so the tests take turns
//! ([`SERIAL`]), each installing its own launcher's hook.

#![allow(clippy::unwrap_used, clippy::panic, clippy::missing_panics_doc)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use brush_builtins::ShellBuilderExt as _;
use brush_core::extensions::{DefaultErrorFormatter, ShellExtensionsImpl};
use brush_core::openfiles::{OpenFile, OpenFiles};
use fude::launcher::{FudeLauncher, LaunchLog};
use fude::narrow::{NO_NETWORK, Narrowing, ONLY_VAR, quote};
use fude::sumi::launcher::{
    ChildCtl, Console, Exit, FDS_PASSED_MAX, FIXED_HANDLES, Fd, Key, Launch, Launcher, Spawned,
    Spawner, StreamEnd, given_fd_names, terminal_mask,
};
use fude::tasks::{StdThreads, ThreadSpawner};

/// The shell's own console job.
const OWN: u32 = 1;
/// How long a test waits for something to happen.
const PATIENCE: Duration = Duration::from_secs(10);
/// A fake stream's ring, as a Sumi stream's.
const RING: usize = 64 * 1024;

static SERIAL: Mutex<()> = Mutex::new(());

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the fake spawner was asked, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Call {
    CreateJob(u32),
    OpenJob(u32),
    ConnectJob(u32),
    StreamPair,
    Spawn {
        job: u32,
        program: String,
        fds: [&'static str; 3],
        tty: Option<u32>,
    },
    KillJob(u32),
    Suspend(u32),
    CloseToken(u32),
    SetForeground(u32),
    GetModes(u32),
    SetModes(u32, &'static str),
    /// A console job's echo turned on or off, its other modes kept (`read -s`).
    SetEcho(u32, bool),
    Interrupt(i32),
    /// The names in this directory of the shell's own view.
    NamesIn(String),
    /// A view keeping these paths (plan 7e Task 4).
    DeriveView(Vec<String>),
    /// The program started with that view as its `ns`.
    Narrowed {
        program: String,
        view: Vec<String>,
    },
    /// A variable of Fude's own reached a program.
    Leaked(String),
}

// ---------------------------------------------------------------------------------------------
// Streams: a bounded ring with counted ends, as a Sumi stream object.

#[derive(Default)]
struct Ring {
    data: VecDeque<u8>,
    readers: usize,
    writers: usize,
}

#[derive(Default)]
struct RingShared {
    ring: Mutex<Ring>,
    changed: Condvar,
}

struct FakeStream {
    shared: Arc<RingShared>,
    writes: bool,
}

impl FakeStream {
    /// A new stream: its write end and its read end.
    fn pair() -> (Self, Self) {
        let shared = Arc::new(RingShared::default());
        {
            let mut ring = lock(&shared.ring);
            ring.readers = 1;
            ring.writers = 1;
        }
        (
            Self {
                shared: Arc::clone(&shared),
                writes: true,
            },
            Self {
                shared,
                writes: false,
            },
        )
    }
}

impl Drop for FakeStream {
    fn drop(&mut self) {
        let mut ring = lock(&self.shared.ring);
        if self.writes {
            ring.writers -= 1;
        } else {
            ring.readers -= 1;
        }
        self.shared.changed.notify_all();
    }
}

impl StreamEnd for FakeStream {
    fn duplicate(&self) -> io::Result<Self> {
        let mut ring = lock(&self.shared.ring);
        if self.writes {
            ring.writers += 1;
        } else {
            ring.readers += 1;
        }
        Ok(Self {
            shared: Arc::clone(&self.shared),
            writes: self.writes,
        })
    }

    fn try_read(&self, buf: &mut [u8]) -> io::Result<Option<usize>> {
        let mut ring = lock(&self.shared.ring);
        if ring.data.is_empty() {
            return Ok((ring.writers == 0).then_some(0));
        }
        let n = buf.len().min(ring.data.len());
        for (slot, byte) in buf.iter_mut().zip(ring.data.drain(..n)) {
            *slot = byte;
        }
        self.shared.changed.notify_all();
        Ok(Some(n))
    }

    fn wait_readable(&self) -> io::Result<()> {
        let mut ring = lock(&self.shared.ring);
        while ring.data.is_empty() && ring.writers > 0 {
            ring = self
                .shared
                .changed
                .wait(ring)
                .unwrap_or_else(PoisonError::into_inner);
        }
        Ok(())
    }

    fn write_all(&self, mut bytes: &[u8]) -> io::Result<()> {
        let mut ring = lock(&self.shared.ring);
        while !bytes.is_empty() {
            if ring.readers == 0 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            let room = RING - ring.data.len();
            if room == 0 {
                ring = self
                    .shared
                    .changed
                    .wait(ring)
                    .unwrap_or_else(PoisonError::into_inner);
                continue;
            }
            let n = room.min(bytes.len());
            ring.data.extend(&bytes[..n]);
            bytes = &bytes[n..];
            self.shared.changed.notify_all();
        }
        Ok(())
    }
}

/// A process's end of one of its standard streams.
enum End {
    Null,
    File(OpenFile),
    Stream(FakeStream),
}

impl Read for End {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Null => Ok(0),
            Self::File(f) => f.read(buf),
            Self::Stream(s) => loop {
                if let Some(n) = s.try_read(buf)? {
                    return Ok(n);
                }
                s.wait_readable()?;
            },
        }
    }
}

impl Write for End {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Null => Ok(buf.len()),
            Self::File(f) => f.write(buf),
            Self::Stream(s) => s.write_all(buf).map(|()| buf.len()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::File(f) => f.flush(),
            _ => Ok(()),
        }
    }
}

impl From<Fd<Fake>> for End {
    fn from(fd: Fd<Fake>) -> Self {
        match fd {
            Fd::Null | Fd::Shell(_) => Self::Null,
            Fd::Pipe(f) => Self::File(f),
            Fd::Console(s) | Fd::Stream(s) => Self::Stream(s),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Processes.

/// A fake process: how it ended, and whether it was interrupted.
struct Proc {
    pid: i32,
    job: u32,
    opted_in: bool,
    exit: Mutex<Option<tokio::sync::oneshot::Sender<Exit>>>,
    state: Mutex<ProcState>,
    changed: Condvar,
}

#[derive(Default)]
struct ProcState {
    ended: bool,
    interrupts: u32,
}

impl Proc {
    fn finish(&self, exit: Exit) {
        if let Some(tx) = lock(&self.exit).take() {
            let _ = tx.send(exit);
        }
        lock(&self.state).ended = true;
        self.changed.notify_all();
    }

    /// Waits until it is ended, or (`interruptible`) interrupted: whether it was interrupted.
    fn wait(&self, interruptible: bool) -> bool {
        let mut state = lock(&self.state);
        loop {
            if state.ended {
                return false;
            }
            if interruptible && state.interrupts > 0 {
                return true;
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

struct FakeCtl {
    proc: Arc<Proc>,
    world: Arc<World>,
}

impl ChildCtl for FakeCtl {
    fn handles_interrupts(&mut self) -> bool {
        self.proc.opted_in
    }

    fn interrupt(&mut self) -> io::Result<()> {
        self.world.call(Call::Interrupt(self.proc.pid));
        lock(&self.proc.state).interrupts += 1;
        self.proc.changed.notify_all();
        Ok(())
    }

    fn kill(&self) {
        self.proc.finish(Exit::Killed);
    }
}

/// What a fake program does, by its name: `emit WORDS` (a line to `fd:1`), `emit3 WORDS` (a
/// line to its fd 3, phase 7.6 Task 5b), `upper` (`fd:0` to `fd:1` in upper case), `line` (one line of `fd:0`, a byte at a time, to `fd:1`),
/// `mixed` (`o1` to `fd:1`, `e1` to `fd:2`, `o2` to `fd:1`), `wait` (until killed), `optin`
/// (handles interrupts: exits with 0 at one), `stubborn` (handles them and goes on), `during`
/// (Ctrl+C comes while it starts; then as `wait`), `exit3` (exits with 3 at once; phase 7.6
/// Task 5c).
fn behave(program: &str, args: &[String], fds: [End; 3], more: Vec<(u32, End)>, proc: &Proc) {
    let [mut input, mut output, mut errors] = fds;
    let ok = Exit::Code(0);
    match program {
        "emit" => {
            let _ = writeln!(output, "{}", args.join(" "));
            proc.finish(ok);
        }
        "emit3" => {
            let code = match more.into_iter().find(|(n, _)| *n == 3) {
                Some((_, mut three)) => {
                    let _ = writeln!(three, "{}", args.join(" "));
                    0
                }
                None => 9,
            };
            proc.finish(Exit::Code(code));
        }
        "exit3" => proc.finish(Exit::Code(3)),
        "cat3" => {
            let code = match more.into_iter().find(|(n, _)| *n == 3) {
                Some((_, mut three)) => {
                    let mut all = Vec::new();
                    let _ = three.read_to_end(&mut all);
                    let _ = output.write_all(&all);
                    0
                }
                None => 9,
            };
            proc.finish(Exit::Code(code));
        }
        "upper" => {
            let mut all = Vec::new();
            let _ = input.read_to_end(&mut all);
            let _ = output.write_all(&all.to_ascii_uppercase());
            proc.finish(ok);
        }
        "line" => {
            let mut line = Vec::new();
            let mut byte = [0u8; 1];
            while input.read(&mut byte).unwrap_or(0) == 1 {
                line.push(byte[0]);
                if byte[0] == b'\n' {
                    break;
                }
            }
            let _ = output.write_all(&line);
            proc.finish(ok);
        }
        "mixed" => {
            let _ = output.write_all(b"o1\n");
            let _ = errors.write_all(b"e1\n");
            let _ = output.write_all(b"o2\n");
            proc.finish(ok);
        }
        "optin" => {
            if proc.wait(true) {
                proc.finish(ok);
            }
        }
        "stubborn" | "wait" | "during" => {
            proc.wait(false);
        }
        other => panic!("no fake program {other}"),
    }
}

// ---------------------------------------------------------------------------------------------
// The fake system.

/// What a program was given from fd 3 up: each number and its kind.
type MoreKinds = Vec<(u32, &'static str)>;
/// A program's environment.
type Env = Vec<(String, String)>;

/// What a test runs as each program is spawned, before it starts.
type SpawnHook = Box<dyn Fn(&str) + Send + Sync>;

#[derive(Default)]
struct World {
    calls: Mutex<Vec<Call>>,
    changed: Condvar,
    procs: Mutex<BTreeMap<i32, Arc<Proc>>>,
    last_pid: Mutex<i32>,
    last_job: Mutex<u32>,
    last_console: Mutex<u32>,
    /// What is typed into each console job (the write end of its stdin).
    typing: Mutex<BTreeMap<u32, FakeStream>>,
    /// Each console job's modes.
    modes: Mutex<BTreeMap<u32, &'static str>>,
    /// Each console job whose echo is off.
    unechoed: Mutex<BTreeSet<u32>>,
    /// Called with each program's name while it starts.
    on_spawn: Mutex<Option<SpawnHook>>,
    /// The stream pair (counted from 1) that fails, as when the kernel is out of objects.
    failing_pair: Mutex<Option<usize>>,
    /// Each program started, with the terminal marks it was given (phase 7.5b Task 6).
    marks: Mutex<Vec<(String, u8)>>,
    /// Each program started, and whether it was given the shell's `session` (phase 7.6 Task
    /// 4c).
    sessions: Mutex<Vec<(String, bool)>>,
    /// `OPEN_JOB` fails (the console is out of jobs): no run console (Task 6 fix round 1).
    failing_open: Mutex<bool>,
    /// Each console job's stdin as the console holds it (a read end of its own, phase 7.6
    /// Task 5a): what `TAKE_INPUT` hands a duplicate of when no new stream waits. Ctrl+D
    /// ([`World::end_of_input`]) puts a new stream there.
    inputs: Mutex<BTreeMap<u32, FakeStream>>,
    /// The new streams Ctrl+D made and no `TAKE_INPUT` took yet, oldest first (ruling
    /// 76-T5a-eof).
    pending: Mutex<BTreeMap<u32, VecDeque<FakeStream>>>,
    /// The console jobs `TAKE_INPUT` was asked on, in order.
    takes: Mutex<Vec<u32>>,
    /// Each program started, with what it was given from fd 3 up (phase 7.6 Task 5b): each
    /// number and its kind.
    more: Mutex<Vec<(String, MoreKinds)>>,
    /// Each program started, with its environment.
    envs: Mutex<Vec<(String, Env)>>,
    /// Each `&` list's Fude (phase 7.6 Task 5d): its arguments and what came on its `list`.
    lists: Mutex<Vec<(Vec<String>, String)>>,
    /// The paths the shell's own view lacks of [`CONSOLE`]'s.
    lacks: Mutex<Vec<&'static str>>,
    /// The directory of the shell's own view that cannot be read.
    failing_names: Mutex<Option<&'static str>>,
}

/// What a console session's view has, of what a narrowing may keep unasked.
const CONSOLE: [&str; 8] = [
    "/bin",
    "/boot",
    "/etc/certs",
    "/svc/accounts",
    "/svc/dns",
    "/svc/net",
    "/svc/privilege",
    "/sys",
];

impl World {
    fn call(&self, call: Call) {
        lock(&self.calls).push(call);
        self.changed.notify_all();
    }

    fn calls(&self) -> Vec<Call> {
        lock(&self.calls).clone()
    }

    /// Waits until the calls so far satisfy `done`.
    fn wait_for(&self, what: &str, done: impl Fn(&[Call]) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        let mut calls = lock(&self.calls);
        while !done(&calls) {
            let left = deadline
                .checked_duration_since(Instant::now())
                .unwrap_or_else(|| panic!("waited for {what}: {calls:?}"));
            calls = self
                .changed
                .wait_timeout(calls, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn spawns(&self) -> Vec<Call> {
        self.calls()
            .into_iter()
            .filter(|c| matches!(c, Call::Spawn { .. }))
            .collect()
    }

    fn count(&self, call: &Call) -> usize {
        self.calls().iter().filter(|c| *c == call).count()
    }

    /// Ctrl+D on console job `number` (phase 7.6 spec §5.5.1): its stdin's write end closes
    /// (what was typed stays for its readers) and the console makes a new stream, into which
    /// `typed` goes; it joins the queue `TAKE_INPUT` hands out oldest first.
    fn end_of_input(&self, number: u32, typed: &[u8]) {
        let (typing, input) = FakeStream::pair();
        typing.write_all(typed).unwrap();
        lock(&self.typing).insert(number, typing);
        lock(&self.inputs).insert(number, input.duplicate().unwrap());
        lock(&self.pending)
            .entry(number)
            .or_default()
            .push_back(input);
    }
}

#[derive(Clone, Default)]
struct Fake(Arc<World>);

struct FakeToken {
    job: u32,
    world: Arc<World>,
}

impl Drop for FakeToken {
    fn drop(&mut self) {
        self.world.call(Call::CloseToken(self.job));
    }
}

impl Spawner for Fake {
    type Job = u32;
    type Stream = FakeStream;
    type Conn = u32;
    type Token = FakeToken;
    type Modes = &'static str;
    type Ctl = FakeCtl;
    type View = Vec<String>;

    fn names_in(&self, dir: &str) -> io::Result<Vec<String>> {
        self.0.call(Call::NamesIn(dir.to_owned()));
        if *lock(&self.0.failing_names) == Some(dir) {
            return Err(io::Error::other("nsd answered nothing"));
        }
        let lacks = lock(&self.0.lacks);
        let mut names: Vec<String> = CONSOLE
            .iter()
            .filter(|p| !lacks.contains(p))
            .filter_map(|p| Path::new(p).strip_prefix(dir).ok()?.iter().next())
            .map(|name| name.to_str().unwrap().to_owned())
            .collect();
        names.dedup();
        Ok(names)
    }

    fn derive_view(&self, keep: &[String]) -> io::Result<Vec<String>> {
        self.0.call(Call::DeriveView(keep.to_vec()));
        if keep.iter().any(|k| k == "/fail") {
            return Err(io::Error::other("nsd refused"));
        }
        Ok(keep.to_vec())
    }

    fn create_job(&self) -> io::Result<u32> {
        let mut last = lock(&self.0.last_job);
        *last += 1;
        self.0.call(Call::CreateJob(*last));
        Ok(*last)
    }

    fn open_job(&self) -> io::Result<Console<Self>> {
        if *lock(&self.0.failing_open) {
            return Err(io::Error::other("the console is out of jobs"));
        }
        let number = {
            let mut last = lock(&self.0.last_console);
            *last = (*last).max(OWN) + 1;
            *last
        };
        let (typing, stdin) = FakeStream::pair();
        lock(&self.0.typing).insert(number, typing);
        lock(&self.0.inputs).insert(number, stdin.duplicate()?);
        self.0.call(Call::OpenJob(number));
        Ok(Console::new(number, stdin, number))
    }

    fn take_input(&self, conn: &u32) -> io::Result<FakeStream> {
        lock(&self.0.takes).push(*conn);
        if let Some(oldest) = lock(&self.0.pending)
            .get_mut(conn)
            .and_then(VecDeque::pop_front)
        {
            return Ok(oldest);
        }
        lock(&self.0.inputs)
            .get(conn)
            .ok_or_else(|| io::Error::other("no such console job"))?
            .duplicate()
    }

    fn connect_job(&self, number: u32) -> io::Result<u32> {
        self.0.call(Call::ConnectJob(number));
        Ok(number)
    }

    fn stream_pair(&self) -> io::Result<(FakeStream, FakeStream)> {
        self.0.call(Call::StreamPair);
        if *lock(&self.0.failing_pair) == Some(self.0.count(&Call::StreamPair)) {
            return Err(io::Error::other("no stream"));
        }
        Ok(FakeStream::pair())
    }

    fn spawn(&self, job: &u32, launch: Launch<Self>) -> io::Result<Spawned<FakeCtl>> {
        let Launch {
            program,
            args,
            env,
            fds,
            more_fds,
            tty,
            ns,
            terminal,
            session,
            list,
            ..
        } = launch;
        let name = program
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        if name == "missing" {
            return Err(io::ErrorKind::NotFound.into());
        }
        let pid = {
            let mut last = lock(&self.0.last_pid);
            *last += 1;
            100 + *last
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        let proc = Arc::new(Proc {
            pid,
            job: *job,
            opted_in: matches!(name.as_str(), "optin" | "stubborn"),
            exit: Mutex::new(Some(tx)),
            state: Mutex::default(),
            changed: Condvar::new(),
        });
        self.0.call(Call::Spawn {
            job: *job,
            program: program.display().to_string(),
            fds: [fds[0].kind(), fds[1].kind(), fds[2].kind()],
            tty,
        });
        lock(&self.0.marks).push((program.display().to_string(), terminal));
        lock(&self.0.sessions).push((program.display().to_string(), session));
        lock(&self.0.more).push((
            program.display().to_string(),
            more_fds.iter().map(|(n, fd)| (*n, fd.kind())).collect(),
        ));
        lock(&self.0.envs).push((program.display().to_string(), env.clone()));
        if let Some(view) = ns {
            self.0.call(Call::Narrowed {
                program: program.display().to_string(),
                view,
            });
        }
        for (name, _) in env.iter().filter(|(name, _)| name.starts_with("__FUDE")) {
            self.0.call(Call::Leaked(name.clone()));
        }
        // A key that comes while the process starts, before it is in its job.
        if let Some(hook) = lock(&self.0.on_spawn).as_ref() {
            hook(&name);
        }
        lock(&self.0.procs).insert(pid, Arc::clone(&proc));
        let ends = fds.map(End::from);
        let more: Vec<(u32, End)> = more_fds
            .into_iter()
            .map(|(n, fd)| (n, End::from(fd)))
            .collect();
        let running = Arc::clone(&proc);
        if let Some(list) = list {
            // An `&` list's Fude: what comes on its `list`, read to its end.
            let world = Arc::clone(&self.0);
            std::thread::spawn(move || {
                let mut text = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    match list.try_read(&mut buf) {
                        Ok(Some(0)) | Err(_) => break,
                        Ok(Some(n)) => text.extend_from_slice(&buf[..n]),
                        Ok(None) => {
                            let _ = list.wait_readable();
                        }
                    }
                }
                let text = String::from_utf8_lossy(&text).into_owned();
                let waits = text.contains("./wait");
                lock(&world.lists).push((args, text));
                world.changed.notify_all();
                // It runs no list: one with `./wait` in it runs until it is killed, any
                // other ends at once.
                if waits {
                    running.wait(false);
                } else {
                    running.finish(Exit::Code(0));
                }
            });
        } else {
            std::thread::spawn(move || behave(&name, &args, ends, more, &running));
        }
        Ok(Spawned {
            pid,
            ctl: FakeCtl {
                proc,
                world: Arc::clone(&self.0),
            },
            exit: Box::pin(async move { rx.await.unwrap_or(Exit::Killed) }),
        })
    }

    fn kill_job(&self, job: &u32) {
        self.0.call(Call::KillJob(*job));
        let procs: Vec<Arc<Proc>> = lock(&self.0.procs)
            .values()
            .filter(|p| p.job == *job)
            .cloned()
            .collect();
        for proc in procs {
            proc.finish(Exit::Killed);
        }
    }

    fn suspend(&self, job: &u32) -> io::Result<FakeToken> {
        self.0.call(Call::Suspend(*job));
        Ok(FakeToken {
            job: *job,
            world: Arc::clone(&self.0),
        })
    }

    fn set_foreground(&self, number: u32) -> io::Result<()> {
        self.0.call(Call::SetForeground(number));
        Ok(())
    }

    fn get_modes(&self, conn: &u32) -> io::Result<&'static str> {
        self.0.call(Call::GetModes(*conn));
        Ok(lock(&self.0.modes).get(conn).copied().unwrap_or("cooked"))
    }

    fn set_modes(&self, conn: &u32, modes: &'static str) -> io::Result<()> {
        self.0.call(Call::SetModes(*conn, modes));
        lock(&self.0.modes).insert(*conn, modes);
        Ok(())
    }

    fn echo(&self, conn: &u32) -> io::Result<bool> {
        Ok(!lock(&self.0.unechoed).contains(conn))
    }

    fn set_echo(&self, conn: &u32, on: bool) -> io::Result<()> {
        self.0.call(Call::SetEcho(*conn, on));
        let mut unechoed = lock(&self.0.unechoed);
        if on {
            unechoed.remove(conn);
        } else {
            unechoed.insert(*conn);
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// The shell.

type Host = ShellExtensionsImpl<DefaultErrorFormatter, Launcher<Fake>, ThreadSpawner<StdThreads>>;

/// A shell over the fake, with job control on (as Fude's interactive shell), its stdout and
/// stderr files in a directory of its own, and (with a terminal) the run's input as its stdin.
struct Harness {
    _serial: MutexGuard<'static, ()>,
    runtime: tokio::runtime::Runtime,
    shell: brush_core::Shell<Host>,
    launcher: Launcher<Fake>,
    world: Arc<World>,
    dir: tempfile::TempDir,
}

impl Harness {
    fn new(job_control: bool) -> Self {
        Self::with_streams(job_control, false)
    }

    /// As [`Harness::new`], but the shell's `fd:1` and `fd:2` are its own standard streams
    /// (`Fd::Shell(1)`, `Fd::Shell(2)`), which the launcher marks as terminals as a login
    /// shell's are (review of Task 6, m-10), in place of files.
    fn marked(job_control: bool) -> Self {
        Self::with_streams(job_control, true)
    }

    fn with_streams(job_control: bool, marked: bool) -> Self {
        let serial = lock(&SERIAL);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let fake = Fake::default();
        let world = Arc::clone(&fake.0);
        // The shell's own streams are all the console's, as a login shell's (logind marks them).
        let launcher = Launcher::with_terminal(fake, Some(OWN), 0b111);
        brush_core::jobcontrol::set_job_control(launcher.control());
        let dir = tempfile::tempdir().unwrap();
        let mut shell = runtime.block_on(async {
            brush_core::Shell::builder_with_extensions::<Host>()
                .default_builtins(brush_builtins::BuiltinSet::BashMode)
                .process_launcher(launcher.clone())
                .build()
                .await
                .unwrap()
        });
        shell.options_mut().enable_job_control = job_control;
        let files = shell.open_files_mut();
        files.set_fd(
            OpenFiles::STDIN_FD,
            OpenFile::Stream(Box::new(launcher.console_input())),
        );
        if marked {
            files.set_fd(OpenFiles::STDOUT_FD, OpenFile::Stdout(std::io::stdout()));
            files.set_fd(OpenFiles::STDERR_FD, OpenFile::Stderr(std::io::stderr()));
        } else {
            for (fd, name) in [
                (OpenFiles::STDOUT_FD, "stdout"),
                (OpenFiles::STDERR_FD, "stderr"),
            ] {
                let file = std::fs::File::create(dir.path().join(name)).unwrap();
                files.set_fd(fd, OpenFile::File(Arc::new(file)));
            }
        }
        Self {
            _serial: serial,
            runtime,
            shell,
            launcher,
            world,
            dir,
        }
    }

    fn path(&self, name: &str) -> String {
        self.dir.path().join(name).display().to_string()
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(Path::new(&self.path(name))).unwrap_or_default()
    }

    /// Runs `script`, with `keys` run meanwhile on a thread of their own: the shell's status.
    fn run(
        &mut self,
        script: &str,
        keys: impl FnOnce(&World, &Launcher<Fake>) + Send + 'static,
    ) -> u8 {
        let world = Arc::clone(&self.world);
        let launcher = self.launcher.clone();
        let keys = std::thread::spawn(move || keys(&world, &launcher));
        let shell = &mut self.shell;
        self.runtime.block_on(async {
            let params = shell.default_exec_params();
            let _ = shell
                .run_string(script, &brush_core::SourceInfo::default(), &params)
                .await;
        });
        keys.join().unwrap();
        self.shell.last_exit_status()
    }
}

/// No keys.
fn none(_: &World, _: &Launcher<Fake>) {}

/// Waits until the launcher has `n` processes running (their spawns returned).
fn running(launcher: &Launcher<Fake>, n: usize) {
    let deadline = Instant::now() + PATIENCE;
    while launcher.running() < n {
        assert!(Instant::now() < deadline, "waited for {n} processes");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn is_kill(call: &Call) -> bool {
    matches!(call, Call::KillJob(_))
}

// ---------------------------------------------------------------------------------------------
// Pipelines.

/// Invariant P3: a pipeline of three is one job, made before its first process; its stages are
/// joined by brush's two pipes; each process gets a connection of its own to the run's console
/// job as `tty`, which is opened once and put in front; the first reads the run's input.
#[test]
fn pipeline_three_stages_two_streams() {
    let mut h = Harness::new(true);
    let status = h.run("./emit hi | ./upper | ./upper", none);
    assert_eq!(status, 0);
    assert_eq!(h.read("stdout"), "HI\n");
    let calls = h.world.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|c| matches!(c, Call::CreateJob(_)))
            .count(),
        1
    );
    assert_eq!(
        calls[0],
        Call::CreateJob(1),
        "the job comes first: {calls:?}"
    );
    assert_eq!(
        h.world.spawns(),
        [
            Call::Spawn {
                job: 1,
                program: "./emit".into(),
                fds: ["console", "pipe", "stream"],
                tty: Some(2),
            },
            Call::Spawn {
                job: 1,
                program: "./upper".into(),
                fds: ["pipe", "pipe", "stream"],
                tty: Some(2),
            },
            Call::Spawn {
                job: 1,
                program: "./upper".into(),
                fds: ["pipe", "stream", "stream"],
                tty: Some(2),
            },
        ]
    );
    assert_eq!(h.world.count(&Call::OpenJob(2)), 1);
    assert_eq!(h.world.count(&Call::ConnectJob(2)), 3);
    assert_eq!(h.world.count(&Call::SetForeground(2)), 1);
    // The prompt: the shell's own job in front again.
    h.launcher.end_run();
    assert_eq!(h.world.calls().last(), Some(&Call::SetForeground(OWN)));
}

/// Ruling L11: without job control (a script, `fude -c`) each process gets a job of its own.
#[test]
fn without_job_control_each_process_has_a_job() {
    let mut h = Harness::new(false);
    assert_eq!(h.run("./emit a | ./upper", none), 0);
    assert_eq!(h.read("stdout"), "A\n");
    let jobs: Vec<u32> = h
        .world
        .spawns()
        .iter()
        .filter_map(|c| match c {
            Call::Spawn { job, .. } => Some(*job),
            _ => None,
        })
        .collect();
    assert_eq!(jobs, [1, 2]);
}

/// Ruling L11: a spawn that fails is not tried again; its job is killed, and brush reports 127
/// for a program not found.
#[test]
fn failed_spawn_kills_its_job() {
    let mut h = Harness::new(true);
    assert_eq!(h.run("./missing", none), 127);
    assert_eq!(h.world.count(&Call::KillJob(1)), 1);
    assert!(h.world.spawns().is_empty());
}

/// Invariant D9: a pipeline started with `&` gets no console job and is never put in front,
/// nor the run's input (brush gives it `/dev/null`, on the host a file, so pumped); Ctrl+C does
/// not reach it (it is the shell's own then). The hang-up ends it.
#[test]
fn background_not_foreground() {
    let mut h = Harness::new(true);
    h.run("./wait &", |_, launcher| {
        running(launcher, 1);
        launcher.key(Key::Interrupt);
    });
    let calls = h.world.calls();
    assert_eq!(
        h.world.spawns(),
        [Call::Spawn {
            job: 1,
            program: "./wait".into(),
            fds: ["stream", "stream", "stream"],
            tty: None,
        }]
    );
    assert!(
        !calls.iter().any(|c| matches!(
            c,
            Call::OpenJob(_) | Call::SetForeground(_) | Call::KillJob(_)
        )),
        "{calls:?}"
    );
    h.launcher.hang_up();
    assert_eq!(h.run("wait %1", none), 137);
    assert_eq!(h.world.count(&Call::KillJob(1)), 1);
}

/// Review of Task 6, O-1: a background launch whose stdin is the shell's console input (saved
/// in another descriptor and given back by a redirection; `&` alone gives a null stdin) gets
/// no console. Before, it opened a console job at the prompt and put it in front, and the
/// background program read the keys.
#[test]
fn background_with_the_console_input_takes_no_console() {
    let mut h = Harness::new(true);
    h.run("exec 3<&0; ./wait <&3 &", |_, launcher| {
        running(launcher, 1);
    });
    let calls = h.world.calls();
    assert!(
        !calls
            .iter()
            .any(|c| matches!(c, Call::OpenJob(_) | Call::SetForeground(_))),
        "{calls:?}"
    );
    assert_eq!(
        h.world.spawns(),
        [Call::Spawn {
            job: 1,
            program: "./wait".into(),
            fds: ["null", "stream", "stream"],
            tty: None,
        }]
    );
    h.launcher.hang_up();
    assert_eq!(h.run("wait %1", none), 137);
}

// ---------------------------------------------------------------------------------------------
// Ctrl+C and Ctrl+\.

/// Spec §12.4: Ctrl+C sends `INTERRUPT` to the processes that said `HANDLES_INTERRUPTS`, and
/// to no other; the job lives on. (Ctrl+\ then kills it: 131.)
#[test]
fn interrupt_goes_to_opted_in_only() {
    let mut h = Harness::new(true);
    let status = h.run("./optin | ./wait", |world, launcher| {
        running(launcher, 2);
        launcher.key(Key::Interrupt);
        world.wait_for("the interrupt", |calls| {
            calls.iter().any(|c| matches!(c, Call::Interrupt(_)))
        });
        assert!(!world.calls().iter().any(is_kill));
        launcher.key(Key::Quit);
    });
    assert_eq!(status, 131);
    let calls = h.world.calls();
    let interrupts: Vec<&Call> = calls
        .iter()
        .filter(|c| matches!(c, Call::Interrupt(_)))
        .collect();
    assert_eq!(interrupts, [&Call::Interrupt(101)]);
    assert_eq!(h.world.count(&Call::KillJob(1)), 1);
}

/// Spec §12.4: a pipeline none of whose processes handles interrupts is killed on Ctrl+C, as
/// a whole (its job), and reports 130.
#[test]
fn interrupt_kills_when_none_opted_in() {
    let mut h = Harness::new(true);
    let status = h.run("./wait | ./wait", |_, launcher| {
        running(launcher, 2);
        launcher.key(Key::Interrupt);
    });
    assert_eq!(status, 130);
    let calls = h.world.calls();
    assert_eq!(calls.iter().filter(|c| is_kill(c)).count(), 1, "{calls:?}");
    assert!(!calls.iter().any(|c| matches!(c, Call::Interrupt(_))));
}

/// Spec §12.4: a second Ctrl+C kills a pipeline that handled the first.
#[test]
fn second_interrupt_kills() {
    let mut h = Harness::new(true);
    let status = h.run("./stubborn", |world, launcher| {
        running(launcher, 1);
        launcher.key(Key::Interrupt);
        world.wait_for("the interrupt", |calls| {
            calls.iter().any(|c| matches!(c, Call::Interrupt(_)))
        });
        assert!(!world.calls().iter().any(is_kill));
        launcher.key(Key::Interrupt);
    });
    assert_eq!(status, 130);
    assert_eq!(h.world.count(&Call::KillJob(1)), 1);
}

/// Review Focus 2: Ctrl+C while a pipeline's processes start kills its job (made before the
/// first process): the process that was starting goes with it, and no later stage starts.
#[test]
fn interrupt_during_spawn_kills_job() {
    let mut h = Harness::new(true);
    let launcher = h.launcher.clone();
    *lock(&h.world.on_spawn) = Some(Box::new(move |name| {
        if name == "during" {
            launcher.key(Key::Interrupt);
        }
    }));
    let status = h.run(
        &format!(
            "./emit a | ./during | ./emit c; echo $? > {}",
            h.path("status")
        ),
        none,
    );
    assert_eq!(status, 0);
    assert_eq!(h.read("status"), "130\n");
    let programs: Vec<String> = h
        .world
        .spawns()
        .into_iter()
        .filter_map(|c| match c {
            Call::Spawn { program, .. } => Some(program),
            _ => None,
        })
        .collect();
    assert_eq!(programs, ["./emit", "./during"]);
    assert!(h.world.count(&Call::KillJob(1)) >= 1);
}

/// Spec §12.4: `$?` is 130 after Ctrl+C killed the command.
#[test]
fn status_130_after_kill() {
    let mut h = Harness::new(true);
    let script = format!("./wait; echo $? > {}", h.path("status"));
    h.run(&script, |_, launcher| {
        running(launcher, 1);
        launcher.key(Key::Interrupt);
    });
    assert_eq!(h.read("status"), "130\n");
}

// ---------------------------------------------------------------------------------------------
// Ctrl+Z, fg, bg.

/// Review Focus 3, ruling L12: Ctrl+Z saves the pipeline's modes (`GET_MODES`), takes a suspend
/// token and puts the shell's own job in front, and every process of the pipeline is reported
/// stopped; `fg` puts its console job in front, sets the saved modes, then closes the token,
/// in that order; the pipeline then runs to its end (Ctrl+C: 130), never stopped again.
#[test]
fn suspend_saves_and_restores_modes() {
    let mut h = Harness::new(true);
    h.run("./wait | ./wait", |world, launcher| {
        running(launcher, 2);
        // The program set its own modes.
        lock(&world.modes).insert(2, "raw");
        launcher.key(Key::Suspend);
    });
    assert!(
        h.read("stderr").contains("[1]+  Stopped"),
        "{}",
        h.read("stderr")
    );
    let stopped: Vec<Call> = h
        .world
        .calls()
        .into_iter()
        .skip_while(|c| !matches!(c, Call::GetModes(_)))
        .collect();
    assert_eq!(
        stopped,
        [
            Call::GetModes(2),
            Call::Suspend(1),
            Call::SetForeground(OWN)
        ]
    );

    let before = h.world.calls().len();
    let status = h.run("fg", |world, launcher| {
        world.wait_for("the token closed", |calls| {
            calls.contains(&Call::CloseToken(1))
        });
        launcher.key(Key::Interrupt);
    });
    assert_eq!(status, 130);
    let resumed: Vec<Call> = h.world.calls()[before..]
        .iter()
        .filter(|c| !matches!(c, Call::KillJob(_)))
        .cloned()
        .collect();
    assert_eq!(
        resumed,
        [
            Call::SetForeground(2),
            Call::SetModes(2, "raw"),
            Call::CloseToken(1)
        ]
    );
}

/// A pipeline whose first stage is a function (Fude's `ls`) is one job when stopped, its
/// program included (brush patch 23): `fg` resumes every stage and Ctrl+C ends them all.
#[test]
fn suspend_reaches_a_function_stage() {
    let mut h = Harness::new(true);
    h.run("f() { command ./wait; }; f | ./wait", |_, launcher| {
        running(launcher, 2);
        launcher.key(Key::Suspend);
    });
    let said = h.read("stderr");
    assert_eq!(said.matches("Stopped").count(), 1, "{said}");
    assert!(said.contains("[1]+  Stopped\tf |./wait"), "{said}");
    let tokens: Vec<Call> = h
        .world
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::Suspend(id) => Some(Call::CloseToken(id)),
            _ => None,
        })
        .collect();
    assert!(!tokens.is_empty());

    let status = h.run("fg", move |world, launcher| {
        world.wait_for("every token closed", |calls| {
            tokens.iter().all(|t| calls.contains(t))
        });
        launcher.key(Key::Interrupt);
    });
    assert_eq!(status, 130);
    assert_eq!(h.launcher.running(), 0);
}

/// Spec §12.7: `bg` closes the token and leaves the pipeline behind: Ctrl+C no longer reaches
/// it; `jobs` shows it running.
#[test]
fn bg_closes_token() {
    let mut h = Harness::new(true);
    h.run("./wait", |_, launcher| {
        running(launcher, 1);
        launcher.key(Key::Suspend);
    });
    let before = h.world.calls().len();
    let status = h.run(&format!("bg; jobs > {}", h.path("jobs")), none);
    assert_eq!(status, 0);
    assert_eq!(h.world.calls()[before..], [Call::CloseToken(1)]);
    assert!(
        h.read("jobs").starts_with("[1]+  Running"),
        "{}",
        h.read("jobs")
    );
    h.launcher.key(Key::Interrupt);
    assert!(!h.world.calls().iter().any(is_kill));
    assert_eq!(h.run("kill %1; wait %1", none), 143);
}

/// Spec §12.6: the hang-up kills every pipeline's job.
#[test]
fn hangup_kills_all_jobs() {
    let mut h = Harness::new(true);
    h.run("./wait & ./wait &", |_, launcher| running(launcher, 2));
    h.launcher.hang_up();
    let calls = h.world.calls();
    assert_eq!(h.world.count(&Call::KillJob(1)), 1, "{calls:?}");
    assert_eq!(h.world.count(&Call::KillJob(2)), 1, "{calls:?}");
    assert_eq!(h.run("wait %1; s=$?; wait %2; echo $s $?", none), 0);
    assert_eq!(h.read("stdout"), "137 137\n");
}

// ---------------------------------------------------------------------------------------------
// The terminal's input.

/// Ruling T2-I3: a builtin's `read` reads the run's console job, and Ctrl+D (its input's end)
/// ends that alone: the next run has input again.
#[test]
fn builtin_read_reads_the_runs_console() {
    let mut h = Harness::new(true);
    h.launcher.begin_run();
    assert_eq!(h.world.calls(), [Call::OpenJob(2), Call::SetForeground(2)]);
    {
        let typing = lock(&h.world.typing).remove(&2).unwrap();
        typing.write_all(b"typed\n").unwrap();
    }
    h.run("read x; echo \"$x $?\"; read y; echo $?", none);
    h.launcher.end_run();
    h.launcher.begin_run();
    lock(&h.world.typing)
        .get(&3)
        .unwrap()
        .write_all(b"again\n")
        .unwrap();
    h.run("read z; echo $z", none);
    assert_eq!(h.read("stdout"), "typed 0\n1\nagain\n");
}

/// Phase 7.6 spec §5.5.1 (ruling 76-D28): Ctrl+D ends one program's input, not the command
/// line's. The run's first reader reads the run's own stream; each later launch that gives a
/// program the terminal's input asks the console for the job's next input (`TAKE_INPUT`,
/// ruling 76-T5a-eof), so in `cat; cat` the second gets the stream the console made at the
/// first's Ctrl+D, and reads what was typed after it.
#[test]
fn each_terminal_launch_takes_input() {
    let mut h = Harness::new(true);
    h.launcher.begin_run();
    let status = h.run("./upper; ./upper", |world, launcher| {
        running(launcher, 1);
        lock(&world.typing)
            .get(&2)
            .unwrap()
            .write_all(b"one\n")
            .unwrap();
        world.end_of_input(2, b"two\n");
        // The second's Ctrl+D: its stream ends too.
        world.wait_for("the second program", |calls| {
            calls
                .iter()
                .filter(|c| matches!(c, Call::Spawn { .. }))
                .count()
                == 2
        });
        lock(&world.typing).remove(&2);
    });
    assert_eq!(status, 0);
    assert_eq!(h.read("stdout"), "ONE\nTWO\n");
    assert_eq!(*lock(&h.world.takes), [2], "the second launch alone");
    // A stage whose stdin is a pipe takes nothing: only the first of these.
    h.run("./emit x | ./upper", none);
    assert_eq!(*lock(&h.world.takes), [2, 2]);
}

/// Ruling 76-T5a-eof: Ctrl+Ds typed ahead of the programs that read them queue, each ending
/// its own stream: `one⏎ ^D two⏎ ^D` typed before `cat; cat` starts gives the first `one`
/// and its end, the second `two` and its end.
#[test]
fn typed_ahead_ends_of_input_reach_their_programs() {
    let mut h = Harness::new(true);
    h.launcher.begin_run();
    lock(&h.world.typing)
        .get(&2)
        .unwrap()
        .write_all(b"one\n")
        .unwrap();
    h.world.end_of_input(2, b"two\n");
    h.world.end_of_input(2, b"");
    lock(&h.world.typing).remove(&2);
    let status = h.run("./upper; ./upper", none);
    assert_eq!(status, 0);
    assert_eq!(h.read("stdout"), "ONE\nTWO\n");
    assert_eq!(*lock(&h.world.takes), [2]);
}

/// Ruling 76-T5a-eof: the run's first program reads the run's own stream, so `abc` and a
/// Ctrl+D typed before it starts are its input and its end; the stream that Ctrl+D made waits
/// for the next.
#[test]
fn the_first_launch_reads_the_runs_own_input() {
    let mut h = Harness::new(true);
    h.launcher.begin_run();
    lock(&h.world.typing)
        .get(&2)
        .unwrap()
        .write_all(b"abc")
        .unwrap();
    h.world.end_of_input(2, b"zzz\n");
    lock(&h.world.typing).remove(&2);
    assert_eq!(h.run("./upper", none), 0);
    assert_eq!(h.read("stdout"), "ABC");
    assert!(lock(&h.world.takes).is_empty());
}

/// A builtin `read` after one that read to the end takes the job's input again, so Ctrl+D
/// ends that `read`'s input only (phase 7.6 spec §5.5.1); with no Ctrl+D in between it reads
/// on where it was.
#[test]
fn builtin_read_after_end_of_input_takes_input() {
    let mut h = Harness::new(true);
    h.launcher.begin_run();
    lock(&h.world.typing)
        .get(&2)
        .unwrap()
        .write_all(b"a\n")
        .unwrap();
    h.world.end_of_input(2, b"b\n");
    h.run("read x; echo \"$x $?\"; read y; echo \"$y $?\"", none);
    assert!(lock(&h.world.takes).is_empty(), "nothing ended yet");
    // The first stream: `a`, then its end (status 1); the next `read` takes the new one.
    h.run("read z; echo \"$z $?\"", none);
    assert_eq!(h.read("stdout"), "a 0\n 1\nb 0\n");
    assert_eq!(*lock(&h.world.takes), [2]);
}

/// A builtin `read` after a launched program takes the job's input as a launch does (review
/// of Task 5a, M3): in `./upper; read x` with `one⏎ ^D two⏎` typed, `read` gets `two`, not the
/// end the program read.
#[test]
fn builtin_read_after_a_program_takes_input() {
    let mut h = Harness::new(true);
    h.launcher.begin_run();
    lock(&h.world.typing)
        .get(&2)
        .unwrap()
        .write_all(b"one\n")
        .unwrap();
    h.world.end_of_input(2, b"two\n");
    h.run("./upper; read x; echo \"$x $?\"", none);
    assert_eq!(h.read("stdout"), "ONE\ntwo 0\n");
    assert_eq!(*lock(&h.world.takes), [2]);
}

/// Final review I1 (ruling F-I1, brush patch 11): the shell's stdin is the terminal's input,
/// and the terminal's echo (`read -s`) goes through the job-control hook to the run's console
/// job, the one a builtin reads, its other modes kept; without a terminal there is no echo to
/// turn off, so `read -s` refuses.
#[test]
fn read_s_turns_the_runs_console_echo_off() {
    use brush_core::openfiles::Stream as _;
    let h = Harness::new(true);
    assert!(h.launcher.console_input().is_terminal());
    let control = h.launcher.control();
    h.launcher.begin_run();
    assert!(control.terminal_echo().unwrap());
    control.set_terminal_echo(false).unwrap();
    assert!(!control.terminal_echo().unwrap());
    control.set_terminal_echo(true).unwrap();
    assert_eq!(
        h.world.calls(),
        [
            Call::OpenJob(2),
            Call::SetForeground(2),
            Call::SetEcho(2, false),
            Call::SetEcho(2, true)
        ]
    );
    // Asked between command lines, it opens the run's console job as a builtin's read does.
    h.launcher.end_run();
    control.set_terminal_echo(false).unwrap();
    assert!(h.world.calls().ends_with(&[
        Call::OpenJob(3),
        Call::SetForeground(3),
        Call::SetEcho(3, false)
    ]));

    // A shell with no terminal of its own (a program of another shell).
    let none = Launcher::new(Fake::default(), None);
    assert!(none.control().terminal_echo().is_err());
    assert!(none.control().set_terminal_echo(false).is_err());
}

// ---------------------------------------------------------------------------------------------
// Files (ruling L10).

/// One pump per file the shell holds: the two processes of `{ a; b; } > f` write one stream,
/// and their lines are in the file, in order, when each one's end is reported.
#[test]
fn redirect_out_pumps_one_stream_per_file() {
    let mut h = Harness::new(true);
    let f = h.path("f");
    let status = h.run(&format!("{{ ./emit a; ./emit b; }} > {f}"), none);
    assert_eq!(status, 0);
    assert_eq!(h.read("f"), "a\nb\n");
    for spawn in h.world.spawns() {
        let Call::Spawn { fds, .. } = spawn else {
            unreachable!()
        };
        assert_eq!(fds[1], "stream");
    }
    // The file's stream and the shell's stderr's: one each.
    assert_eq!(h.world.count(&Call::StreamPair), 2);
}

/// `{ a; b; } < f`: the processes share one offset in the file, as Unix's open-file
/// description gives them.
#[test]
fn two_children_share_one_input_offset() {
    let mut h = Harness::new(true);
    std::fs::write(h.path("in"), "1\n2\n3\n").unwrap();
    let status = h.run(
        &format!("{{ ./line; ./line; }} < {} > {}", h.path("in"), h.path("f")),
        none,
    );
    assert_eq!(status, 0);
    assert_eq!(h.read("f"), "1\n2\n");
}

/// `2>&1` to a file: one stream for both, so the lines keep the order they were written in.
#[test]
fn stderr_to_stdout_file_keeps_order() {
    let mut h = Harness::new(true);
    let status = h.run(&format!("./mixed > {} 2>&1", h.path("f")), none);
    assert_eq!(status, 0);
    assert_eq!(h.read("f"), "o1\ne1\no2\n");
    assert_eq!(h.world.count(&Call::StreamPair), 1);
}

/// Review I2 (ruling T3-I2): a builtin `read` after a program that was given the same file
/// reads on where the program stopped, not where the pump did: `while read l; do prog; done
/// < f` runs once a line.
#[test]
fn builtin_read_after_a_program_keeps_its_offset() {
    let mut h = Harness::new(true);
    std::fs::write(h.path("in"), "a\nb\nc\n").unwrap();
    let status = h.run(
        &format!(
            "while read l; do ./emit \"$l\"; done < {} > {}",
            h.path("in"),
            h.path("f")
        ),
        none,
    );
    assert_eq!(status, 0);
    assert_eq!(h.read("f"), "a\nb\nc\n");
}

/// Final review item 10 (Task 3 M2, invariant P3): a pipeline's job has half the session's
/// frames and kernel bytes, no reserve, and nothing else capped beyond the session.
#[test]
fn a_pipelines_caps_are_half_the_sessions_without_reserve() {
    let session = sumi_abi::JobLimits {
        frames: 8193,
        kernel_bytes: 4 << 20,
        processes: 40,
        threads: 120,
        max_priority: 9,
        reserve_kernel_bytes: 1 << 20,
        reserve_frames: 512,
    };
    assert_eq!(
        fude::sumi::launcher::pipeline_limits(&session),
        sumi_abi::JobLimits {
            frames: 4096,
            kernel_bytes: 2 << 20,
            ..sumi_abi::JobLimits::UNLIMITED
        }
    );
}

/// Final review item 8 (Task 3 re-review N1): a launch that fails on a later fd (its stdout
/// file's stream) lets go of the file it was to read, so the pump stops and the file goes back
/// to where its readers stopped: the builtin `read` after it reads the first line.
#[test]
fn a_launch_failing_on_a_later_fd_lets_its_read_file_go() {
    let mut h = Harness::new(true);
    std::fs::write(h.path("in"), "1\n2\n3\n").unwrap();
    // The first pair is `in`'s pump, the second `g`'s.
    *lock(&h.world.failing_pair) = Some(2);
    let status = h.run(
        &format!(
            "{{ ./line > {}; read x; echo \"r$x\"; }} < {} > {}",
            h.path("g"),
            h.path("in"),
            h.path("f")
        ),
        none,
    );
    assert_eq!(status, 0);
    assert!(h.world.spawns().is_empty());
    assert_eq!(h.read("f"), "r1\n");
}

/// What a program read itself stays read (ruling T3-I2): `{ ./line; read x; }` gives the
/// program the first line and `read` the second.
#[test]
fn what_a_program_read_stays_read() {
    let mut h = Harness::new(true);
    std::fs::write(h.path("in"), "1\n2\n3\n").unwrap();
    let status = h.run(
        &format!(
            "{{ ./line; read x; echo \"r$x\"; }} < {} > {}",
            h.path("in"),
            h.path("f")
        ),
        none,
    );
    assert_eq!(status, 0);
    assert_eq!(h.read("f"), "1\nr2\n");
}

// ---------------------------------------------------------------------------------------------
// `&` jobs (review I1, ruling T3-I1): brush launches an `&` pipeline of plain commands itself
// (brush patch 10), so its job has the launcher's process IDs.

/// `kill %1` reaches an `&` job's pipeline through the hook: its job is killed, and `wait %1`
/// reports 128 + `SIGTERM`'s 15.
#[test]
fn kill_reaches_an_and_job() {
    let mut h = Harness::new(true);
    assert_eq!(h.run("./wait | ./wait & kill %1; wait %1", none), 143);
    assert_eq!(h.world.count(&Call::KillJob(1)), 1);
}

/// `kill -s NAME %1` too: `STOP` suspends the `&` pipeline (every process of it reported
/// stopped), `CONT` resumes it (its token closes and the stops go), `KILL` ends it. Had the
/// stops stayed, `wait %1` would see the job stopped (148).
#[test]
fn kill_s_stops_continues_and_kills_an_and_job() {
    let mut h = Harness::new(true);
    let status = h.run(
        "./wait | ./wait & kill -s STOP %1; kill -s CONT %1; kill -s KILL %1; wait %1",
        none,
    );
    assert_eq!(status, 137);
    assert_eq!(h.world.count(&Call::Suspend(1)), 1);
    assert_eq!(h.world.count(&Call::CloseToken(1)), 1);
    assert_eq!(h.world.count(&Call::KillJob(1)), 1);

    // Killed while stopped: the kill drops the stops as well.
    drop(h);
    let mut h = Harness::new(true);
    let status = h.run("./wait | ./wait & kill -s STOP %1; kill %1; wait %1", none);
    assert_eq!(status, 143);
    assert_eq!(h.world.count(&Call::Suspend(1)), 1);
}

/// `$!` is the ID of the last process of the last `&` pipeline, as bash's.
#[test]
fn dollar_bang_is_the_and_pipelines_last_process() {
    let mut h = Harness::new(true);
    let f = h.path("f");
    h.run(
        &format!("./wait | ./wait & echo $! > {f}; kill %1; wait"),
        none,
    );
    // The fake's first process is 101.
    assert_eq!(h.read("f"), "102\n");
}

/// `wait $!` waits for the `&` job (here until the hang-up ends it).
#[test]
fn wait_for_dollar_bang() {
    let mut h = Harness::new(true);
    let status = h.run("./wait & wait $!", |_, launcher| {
        running(launcher, 1);
        launcher.hang_up();
    });
    assert_eq!(status, 137);
}

/// `fg %1` on a running `&` job puts it in front: Ctrl+C reaches it (it doesn't opt in, so it
/// is killed: 130) and `fg` waits for it. It gets no console job: its stdin stays what brush
/// gave it (`/dev/null`).
#[test]
fn fg_puts_a_running_and_job_in_front() {
    let mut h = Harness::new(true);
    h.run("./wait &", none);
    assert_eq!(h.launcher.in_front(), 0);
    let status = h.run("fg %1", |_, launcher| {
        let deadline = Instant::now() + PATIENCE;
        while launcher.in_front() == 0 {
            assert!(Instant::now() < deadline, "waited for `fg`");
            std::thread::sleep(Duration::from_millis(1));
        }
        launcher.key(Key::Interrupt);
    });
    assert_eq!(status, 130);
    assert_eq!(h.world.count(&Call::KillJob(1)), 1);
    assert!(
        !h.world
            .calls()
            .iter()
            .any(|c| matches!(c, Call::OpenJob(_))),
        "{:?}",
        h.world.calls()
    );
}

// ---------------------------------------------------------------------------------------------
// Narrowing (plan 7e Task 4).

/// `only` (the variable its builtin sets) gives the program a view of its own, keeping the
/// folders and what a program always gets, made before its pipeline's job; the variable never
/// reaches the program, and a command without it gets no view of its own.
#[test]
fn only_gives_the_program_a_narrowed_view() {
    let mut h = Harness::new(true);
    let n = Narrowing {
        folders: vec!["/tmp/a".into()],
        net: false,
    };
    let script = format!("{ONLY_VAR}={} ./emit hi; ./emit plain", quote(&n.encode()));
    assert_eq!(h.run(&script, none), 0);
    assert_eq!(h.read("stdout"), "hi\nplain\n");
    let keep: Vec<String> = ["/bin", "/boot", "/svc/accounts", "/sys", "/tmp/a"]
        .map(String::from)
        .to_vec();
    let calls = h.world.calls();
    let derived: Vec<usize> = (0..calls.len())
        .filter(|&i| matches!(calls[i], Call::DeriveView(_)))
        .collect();
    assert_eq!(derived.len(), 1, "{calls:?}");
    assert_eq!(calls[derived[0]], Call::DeriveView(keep.clone()));
    let first_job = calls
        .iter()
        .position(|c| matches!(c, Call::CreateJob(_)))
        .unwrap();
    assert!(derived[0] < first_job, "{calls:?}");
    let narrowed: Vec<&Call> = calls
        .iter()
        .filter(|c| matches!(c, Call::Narrowed { .. }))
        .collect();
    assert_eq!(
        narrowed,
        [&Call::Narrowed {
            program: "./emit".into(),
            view: keep
        }]
    );
    assert!(
        !calls.iter().any(|c| matches!(c, Call::Leaked(_))),
        "{calls:?}"
    );
}

/// The view asked for keeps, of the paths a program always gets and of the network's, those
/// the shell's own view has: a desktop terminal's has no `/boot`, and `net` gives the socket
/// and name services and the certificates, never the privilege service. A missing network does
/// not stop the start.
#[test]
fn a_narrowed_view_keeps_what_the_shells_own_view_has() {
    let desktop = &["/boot"][..];
    let offline = &["/svc/dns", "/svc/net", "/etc/certs"][..];
    for (lacks, folders, net, want) in [
        (
            &[][..],
            &["/tmp"][..],
            false,
            "/bin /boot /svc/accounts /sys /tmp",
        ),
        (
            &[],
            &["/tmp"],
            true,
            "/bin /boot /etc/certs /svc/accounts /svc/dns /svc/net /sys /tmp",
        ),
        (desktop, &["/tmp"], false, "/bin /svc/accounts /sys /tmp"),
        (
            desktop,
            &[],
            true,
            "/bin /etc/certs /svc/accounts /svc/dns /svc/net /sys",
        ),
        (offline, &[], true, "/bin /boot /svc/accounts /sys"),
    ] {
        let mut h = Harness::new(true);
        *lock(&h.world.lacks) = lacks.to_vec();
        let n = Narrowing {
            folders: folders.iter().map(Into::into).collect(),
            net,
        };
        let script = format!("{ONLY_VAR}={} ./emit hi", quote(&n.encode()));
        assert_eq!(h.run(&script, none), 0, "{want}");
        assert_eq!(h.read("stdout"), "hi\n", "{want}");
        let keep: Vec<String> = want.split(' ').map(String::from).collect();
        let calls = h.world.calls();
        let asked: Vec<&Call> = calls
            .iter()
            .filter(|c| matches!(c, Call::NamesIn(_) | Call::DeriveView(_)))
            .collect();
        let mut want = vec![Call::NamesIn("/".into()), Call::NamesIn("/svc".into())];
        if net && !lacks.contains(&"/etc/certs") {
            want.push(Call::NamesIn("/etc".into()));
        }
        want.push(Call::DeriveView(keep));
        assert_eq!(asked, want.iter().collect::<Vec<_>>());
    }
}

/// A shell that cannot find out what its own view has starts nothing narrowed: no view asked
/// for, no job, no process, the reason on stderr. A command that is not narrowed never asks.
#[test]
fn an_unreadable_view_starts_nothing_narrowed() {
    for dir in ["/", "/svc", "/etc"] {
        let mut h = Harness::new(true);
        *lock(&h.world.failing_names) = Some(dir);
        let n = Narrowing {
            folders: vec!["/tmp".into()],
            net: true,
        };
        let status = h.run(
            &format!("{ONLY_VAR}={} ./emit hi", quote(&n.encode())),
            none,
        );
        assert_ne!(status, 0);
        assert_eq!(h.read("stdout"), "");
        let err = h.read("stderr");
        assert!(
            err.contains("only: cannot tell what this shell's view has: nsd answered nothing"),
            "{err}"
        );
        assert!(h.world.spawns().is_empty());
        let calls = h.world.calls();
        assert!(
            !calls
                .iter()
                .any(|c| matches!(c, Call::DeriveView(_) | Call::CreateJob(_))),
            "{calls:?}"
        );
        assert_eq!(h.run("./emit plain", none), 0);
    }
}

/// Fude's own launcher around this one, as the shell on Sumi has it: a `net` the session
/// cannot give is said on the command's stderr and the command runs, with the view the
/// session can give.
#[test]
fn a_missing_network_is_said_and_the_command_runs() {
    type Shell = ShellExtensionsImpl<DefaultErrorFormatter, FudeLauncher<Launcher<Fake>>>;
    let h = Harness::new(true);
    *lock(&h.world.lacks) = vec!["/boot", "/svc/net", "/svc/dns", "/etc/certs"];
    let launcher = FudeLauncher::new(h.launcher.clone(), LaunchLog::default(), false);
    let status = h.runtime.block_on(async {
        let mut shell = fude::build_fude_shell::<Shell>(
            &fude::ShellOptions::default(),
            launcher.handing_off(true),
        )
        .await
        .unwrap();
        for (fd, name) in [
            (OpenFiles::STDOUT_FD, "stdout"),
            (OpenFiles::STDERR_FD, "stderr"),
        ] {
            let file = std::fs::File::create(h.path(name)).unwrap();
            shell
                .open_files_mut()
                .set_fd(fd, OpenFile::File(Arc::new(file)));
        }
        let params = shell.default_exec_params();
        let _ = shell
            .run_string(
                "only net -- ./emit hi; reach only net -- ./emit",
                &brush_core::SourceInfo::default(),
                &params,
            )
            .await;
        shell.last_exit_status()
    });
    assert_eq!(status, 0);
    assert_eq!(h.read("stderr"), format!("only: {NO_NETWORK}\n"));
    let keep = ["/bin", "/svc/accounts", "/sys"].map(String::from).to_vec();
    assert_eq!(
        h.read("stdout"),
        format!(
            "hi\n./emit: ◇ {} +terminal  (only net)\nreach: {NO_NETWORK}\n",
            keep.join(" ")
        )
    );
    assert_eq!(h.world.count(&Call::DeriveView(keep)), 1);
}

/// Every program a launch starts unnarrowed gets the session (phase 7.6 Task 4c, spec §5.4):
/// each stage of a pipeline and a plain command alike, so `ps` lists the session's processes.
#[test]
fn launches_get_the_session() {
    let mut h = Harness::new(true);
    assert_eq!(h.run("./emit hi | ./upper; ./emit plain", none), 0);
    assert_eq!(h.read("stdout"), "HI\nplain\n");
    assert_eq!(
        lock(&h.world.sessions).clone(),
        [
            ("./emit".to_string(), true),
            ("./upper".to_string(), true),
            ("./emit".to_string(), true),
        ]
    );
}

/// A launch narrowed by `only` (or an `always` rule, the same variable) gets no session
/// (ruling 76-C8 m3): a narrowed program lists its own job's subtree, never the session's
/// command lines. The next unnarrowed command gets it again.
#[test]
fn narrowed_launches_get_no_session() {
    let mut h = Harness::new(true);
    let n = Narrowing {
        folders: vec!["/tmp/a".into()],
        net: false,
    };
    let script = format!("{ONLY_VAR}={} ./emit hi; ./emit plain", quote(&n.encode()));
    assert_eq!(h.run(&script, none), 0);
    assert_eq!(
        lock(&h.world.sessions).clone(),
        [("./emit".to_string(), false), ("./emit".to_string(), true)]
    );
}

/// A folder whose name holds a newline is one keep, exactly as named: it never splits into a
/// `..` or an empty line that would widen the view (plan 7e Task 4 review I1).
#[test]
fn a_newline_in_a_folder_name_keeps_exactly_that_folder() {
    let mut h = Harness::new(true);
    let n = Narrowing {
        folders: vec![
            "/tmp/dl/x\n..".into(),
            "/tmp/dl/y\n".into(),
            "/tmp/dl/z\nhome".into(),
        ],
        net: false,
    };
    let script = format!("{ONLY_VAR}={} ./emit hi", quote(&n.encode()));
    assert_eq!(h.run(&script, none), 0);
    let keep: Vec<String> = [
        "/bin",
        "/boot",
        "/svc/accounts",
        "/sys",
        "/tmp/dl/x\n..",
        "/tmp/dl/y\n",
        "/tmp/dl/z\nhome",
    ]
    .map(String::from)
    .to_vec();
    let calls = h.world.calls();
    assert!(calls.contains(&Call::DeriveView(keep)), "{calls:?}");
}

/// A view `nsd` will not make starts nothing: no job, no process, and the command fails
/// with the reason on its stderr.
#[test]
fn a_view_that_cannot_be_made_starts_nothing() {
    let mut h = Harness::new(true);
    let n = Narrowing {
        folders: vec!["/fail".into()],
        net: false,
    };
    let status = h.run(
        &format!("{ONLY_VAR}={} ./emit hi", quote(&n.encode())),
        none,
    );
    assert_ne!(status, 0);
    assert_eq!(h.read("stdout"), "");
    assert!(
        h.read("stderr").contains("nsd refused"),
        "{}",
        h.read("stderr")
    );
    assert!(h.world.spawns().is_empty());
    assert!(
        !h.world
            .calls()
            .iter()
            .any(|c| matches!(c, Call::CreateJob(_)))
    );
}

// ---------------------------------------------------------------------------------------------
// Terminal marks (phase 7.5b Task 6, spec §5.1, invariant P7).

impl World {
    fn marks(&self) -> Vec<(String, u8)> {
        lock(&self.marks).clone()
    }
}

/// A stream is a terminal for a process when it is the run's console input, or one of the
/// shell's own streams that is a terminal for the shell; a pipe, a file and nothing never are.
#[test]
fn console_stages_marked() {
    let mut h = Harness::new(true);
    assert_eq!(h.run("./emit a | ./upper | ./upper", none), 0);
    // The first stage reads the run's input (the console); the others a pipe. Every stage's
    // stdout is a pipe or the shell's stdout file, and stderr the shell's stderr file.
    assert_eq!(
        h.world.marks(),
        [
            ("./emit".to_string(), 0b001),
            ("./upper".to_string(), 0b000),
            ("./upper".to_string(), 0b000),
        ]
    );
    // The mask itself: the console input, and the shell's own streams as the shell has them.
    let (w, r) = FakeStream::pair();
    let fds: [Fd<Fake>; 3] = [Fd::Console(r), Fd::Shell(1), Fd::Shell(2)];
    assert_eq!(terminal_mask(&fds, 0b111), 0b111);
    assert_eq!(terminal_mask(&fds, 0b010), 0b011);
    assert_eq!(terminal_mask(&fds, 0b000), 0b001);
    // `>&2`: the shell's `fd:2` as `fd:1` carries `fd:2`'s mark.
    let swapped: [Fd<Fake>; 3] = [Fd::Shell(0), Fd::Shell(2), Fd::Shell(2)];
    assert_eq!(terminal_mask(&swapped, 0b101), 0b111);
    assert_eq!(terminal_mask(&swapped, 0b011), 0b001);
    drop(w);
}

/// Invariant P7: a redirected stream is never marked: a file (`<`, `>`), a pipe, nothing (a
/// background pipeline's stdin).
#[test]
fn redirected_stage_not_marked() {
    let mut h = Harness::new(true);
    let input = h.path("input");
    std::fs::write(&input, "x\n").unwrap();
    assert_eq!(h.run(&format!("./upper < {input}"), none), 0);
    assert_eq!(h.run("./emit a | ./upper", none), 0);
    h.run("./wait &", |_, launcher| running(launcher, 1));
    h.launcher.hang_up();
    assert_eq!(
        h.world.marks(),
        [
            ("./upper".to_string(), 0b000),
            ("./emit".to_string(), 0b001),
            ("./upper".to_string(), 0b000),
            ("./wait".to_string(), 0b000),
        ]
    );
    let (w, r) = FakeStream::pair();
    let fds: [Fd<Fake>; 3] = [Fd::Stream(r), Fd::Null, Fd::Stream(w)];
    assert_eq!(terminal_mask(&fds, 0b111), 0);
}

/// Phase 7.5b review of Task 5, item 6: a pipeline let go has its job killed, so a program
/// one of its processes started and left running (holding a connection to the run's console
/// job) goes with it; a pipeline a kill already ended is not killed again.
#[test]
fn finished_pipeline_job_killed() {
    let mut h = Harness::new(true);
    assert_eq!(h.run("./emit a", none), 0);
    assert_eq!(h.world.count(&Call::KillJob(1)), 0);
    h.launcher.end_run();
    assert_eq!(h.world.count(&Call::KillJob(1)), 1);
    h.launcher.end_run();
    assert_eq!(h.world.count(&Call::KillJob(1)), 1);
}

/// The `tty` each spawn was given, by program.
fn ttys(world: &World) -> Vec<(String, Option<u32>)> {
    world
        .spawns()
        .into_iter()
        .filter_map(|c| match c {
            Call::Spawn { program, tty, .. } => Some((program, tty)),
            _ => None,
        })
        .collect()
}

/// Review of Task 6, I-1 (invariants P7, D13): a stage with no console of its own, while the
/// shell has one of its own, is told no stream is a terminal and gets no `tty`, even when it
/// writes to the shell's own (marked) streams: else `std` would hand it a connection to the
/// shell's own console job, in front at every prompt, and `prog &` could set the prompt's
/// modes, take its input or hold the front. A foreground stage beside it, with its run's
/// console, is marked through `launch` as before (the shell's `fd:1` and `fd:2` included).
#[test]
fn background_stage_gets_no_terminal() {
    let mut h = Harness::marked(true);
    assert_eq!(h.run("./emit a", none), 0);
    h.run("./wait &", |_, launcher| running(launcher, 1));
    h.launcher.hang_up();
    assert_eq!(
        h.world.marks(),
        [("./emit".to_string(), 0b111), ("./wait".to_string(), 0b000),]
    );
    let ttys = ttys(&h.world);
    assert!(ttys[0].1.is_some(), "{ttys:?}");
    assert_eq!(ttys[1], ("./wait".to_string(), None));
}

/// I-1's other case: a foreground stage whose run console could not be opened (`OPEN_JOB`
/// refused) has no console of its own either: no marks, no `tty`, its stdin nothing.
#[test]
fn stage_without_its_console_gets_no_terminal() {
    let mut h = Harness::marked(true);
    *lock(&h.world.failing_open) = true;
    assert_eq!(h.run("./emit a", none), 0);
    assert_eq!(h.world.marks(), [("./emit".to_string(), 0b000)]);
    assert_eq!(ttys(&h.world), [("./emit".to_string(), None)]);
}

// ---------------------------------------------------------------------------------------------
// Descriptors from 3 up (phase 7.6 Task 5b, spec §5.5.4).

/// `exec 3>f; prog`: the program is given fd 3 as `fd:3`, a stream a pump copies into the file
/// (ruling L10: never the file itself), and what it writes there is in the file when its end is
/// reported. Before, descriptors past 2 were not handed on at all.
#[test]
fn fd_three_reaches_the_program() {
    let mut h = Harness::new(true);
    let f = h.path("f");
    let status = h.run(&format!("exec 3>{f}; ./emit3 hi"), none);
    assert_eq!(status, 0, "{}", h.read("stderr"));
    assert_eq!(h.read("f"), "hi\n");
    assert_eq!(
        lock(&h.world.more).clone(),
        [("./emit3".to_string(), vec![(3, "stream")])]
    );
}

/// Two programs given the shell's fd 3 one after the other write through one pump (one
/// stream for the file), so they share its offset as Unix's open-file description does: the
/// second line follows the first. The shell's stdout and stderr files have a pump each.
#[test]
fn two_programs_share_fd_threes_offset() {
    let mut h = Harness::new(true);
    let f = h.path("f");
    let status = h.run(
        &format!("exec 3>{f}; ./emit3 a; ./emit3 b; exec 3>&-"),
        none,
    );
    assert_eq!(status, 0, "{}", h.read("stderr"));
    assert_eq!(h.read("f"), "a\nb\n");
    assert_eq!(h.world.count(&Call::StreamPair), 3);
}

/// More than [`FDS_PASSED_MAX`] descriptors from 3 up refuse the start, with the line of the
/// global constraints and status 126, before anything is made for it; at 32 it starts, with
/// each of them.
#[test]
fn thirty_three_fds_refuse_the_start() {
    let mut h = Harness::new(true);
    let dir = h.dir.path().display().to_string();
    let script = format!(
        "for i in {{3..35}}; do eval \"exec $i>{dir}/f$i\"; done; ./emit hi; echo \"st $?\""
    );
    h.run(&script, none);
    assert!(
        h.read("stderr")
            .contains("fude: ./emit: too many open files to pass (at most 32 besides 0 to 2)\n"),
        "{}",
        h.read("stderr")
    );
    assert_eq!(h.read("stdout"), "st 126\n");
    assert!(h.world.spawns().is_empty());
    assert!(
        lock(&h.world.calls)
            .iter()
            .all(|c| !matches!(c, Call::CreateJob(_)))
    );
    // One fewer: it starts, and gets all 32.
    assert_eq!(h.run("exec 35>&-; ./emit hi", none), 0);
    let more = lock(&h.world.more).clone();
    assert_eq!(more.len(), 1);
    assert_eq!(more[0].1.len(), FDS_PASSED_MAX);
    assert_eq!(more[0].1.first(), Some(&(3, "stream")));
    assert_eq!(more[0].1.last(), Some(&(34, "stream")));
}

/// Pre-flight A24: the handles every spawn may carry besides the fds from 3 up
/// ([`FIXED_HANDLES`]), with [`FDS_PASSED_MAX`] of those, fit one spawn's handles, and their
/// names its names. The guest's `spawn` is only in Sumi's build, so its source is read here:
/// a name it gives a program and the list lacks fails.
#[test]
fn fixed_handles_and_fds_fit_a_spawn() {
    assert_eq!(
        FIXED_HANDLES,
        [
            "job", "ns", "tty", "session", "direct", "list", "apps", "ctl", "fd:0", "fd:1", "fd:2"
        ]
    );
    assert!(FIXED_HANDLES.contains(&sumi_proto::app::tool::HANDLE));
    let given: Vec<&str> = include_str!("../src/sumi/mod.rs")
        .split(".handle(\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .collect();
    assert!(
        given.contains(&"direct") && given.contains(&"list"),
        "{given:?}"
    );
    for name in given {
        assert!(FIXED_HANDLES.contains(&name), "{name}");
    }
    assert_eq!(FDS_PASSED_MAX, 32);
    let handles = FIXED_HANDLES.len() + FDS_PASSED_MAX;
    assert_eq!(handles, 43);
    assert!(handles <= sumi_abi::SPAWN_MAX_HANDLES);
    // The longest names: `fd:N` for N up to brush's last descriptor, 1023.
    let names: usize = FIXED_HANDLES.iter().map(|n| n.len() + 1).sum::<usize>()
        + FDS_PASSED_MAX * ("fd:1023".len() + 1);
    assert!(names <= sumi_abi::SPAWN_NAMES_MAX, "{names}");
}

/// Phase 7.6 spec §5.5.7: `UID` and `EUID` are shell variables, not exported, as in bash. A
/// program the shell starts sees neither in its environment, and `Session::start` sets no
/// environment variable for them any more: it reads the uid from the kernel's stamp and hands
/// it to brush (patch 18, `set_own_ids`), with no service asked and so no wait.
#[test]
fn uid_is_not_exported() {
    let mut h = Harness::new(true);
    assert_eq!(h.run("echo \"u $UID\"; ./emit hi", none), 0);
    assert!(h.read("stdout").starts_with("u "), "{}", h.read("stdout"));
    let envs = lock(&h.world.envs).clone();
    assert_eq!(envs.len(), 1);
    assert!(
        envs[0].1.iter().all(|(k, _)| k != "UID" && k != "EUID"),
        "{:?}",
        envs[0].1
    );
    let source = include_str!("../src/sumi/mod.rs");
    let start = source
        .find("pub fn start(lines: bool)")
        .expect("Session::start");
    let body = &source[start..start + source[start..].find("\n    }\n").unwrap()];
    assert!(!body.contains("set_var(\"UID\""), "UID still exported");
    assert!(!body.contains("set_var(\"EUID\""), "EUID still exported");
    assert!(
        body.contains("set_own_ids("),
        "the ids are not handed to brush"
    );
    assert!(
        !source.contains("fn my_uid"),
        "the uid is still asked of a service"
    );
}

/// Ruling 76-T5b-rfd: a file the shell reads at fd 3 is not handed to a program run beside
/// it, so the program's pump cannot read ahead on the offset the shell's own `read -u 3`
/// uses. Each `&` job of the loop gets no fd 3, and the loop reads every line.
#[test]
fn background_jobs_leave_a_read_fd_three_to_the_shell() {
    let mut h = Harness::new(true);
    let list = h.path("list");
    std::fs::write(&list, "a\nb\nc\n").unwrap();
    let out = h.path("out");
    let status = h.run(
        &format!(
            "exec 3<{list}; while read -u 3 x; do ./emit \"$x\" >> {out} & done; wait; exec 3<&-"
        ),
        none,
    );
    assert_eq!(status, 0, "{}", h.read("stderr"));
    let mut lines: Vec<String> = h.read("out").lines().map(str::to_string).collect();
    lines.sort();
    assert_eq!(lines, ["a", "b", "c"]);
    let more = lock(&h.world.more).clone();
    assert_eq!(more.len(), 3, "{more:?}");
    assert!(more.iter().all(|(_, given)| given.is_empty()), "{more:?}");
}

/// Ruling 76-T5b-rfd: a stage of a pipeline is not given the read file at fd 3 either, so a
/// loop reading it in another stage gets every line.
#[test]
fn a_pipeline_stage_leaves_a_read_fd_three_to_the_shell() {
    let mut h = Harness::new(true);
    let list = h.path("list");
    std::fs::write(&list, "a\nb\nc\n").unwrap();
    let status = h.run(
        &format!("exec 3<{list}; while read -u 3 x; do echo \"$x\"; done | ./upper; exec 3<&-"),
        none,
    );
    assert_eq!(status, 0, "{}", h.read("stderr"));
    assert_eq!(h.read("stdout"), "A\nB\nC\n");
    assert_eq!(
        lock(&h.world.more).clone(),
        [("./upper".to_string(), vec![])]
    );
}

/// Ruling 76-T5b-rfd: a program run in the foreground on its own still reads the shell's
/// read file at fd 3 (`exec 3<f; prog`).
#[test]
fn a_foreground_program_reads_fd_three() {
    let mut h = Harness::new(true);
    let list = h.path("list");
    std::fs::write(&list, "a\nb\n").unwrap();
    let status = h.run(&format!("exec 3<{list}; ./cat3; exec 3<&-"), none);
    assert_eq!(status, 0, "{}", h.read("stderr"));
    assert_eq!(h.read("stdout"), "a\nb\n");
}

/// Ruling 76-T5b-rfd: a background job whose own command redirects fd 3 (`job 3<&3 &`,
/// `job 3<f &`) is given it as asked.
#[test]
fn its_own_redirect_hands_a_read_fd_to_a_background_job() {
    let mut h = Harness::new(true);
    let list = h.path("list");
    std::fs::write(&list, "a\nb\n").unwrap();
    let other = h.path("other");
    std::fs::write(&other, "z\n").unwrap();
    let out = h.path("out");
    let out2 = h.path("out2");
    let status = h.run(
        &format!(
            "exec 3<{list}; ./cat3 3<&3 > {out} & wait; ./cat3 3<{other} > {out2} & wait; exec 3<&-"
        ),
        none,
    );
    assert_eq!(status, 0, "{}", h.read("stderr"));
    assert_eq!(h.read("out"), "a\nb\n");
    assert_eq!(h.read("out2"), "z\n");
}

/// Phase 7.6 Task 5c (brush patch 17): `wait PID` for the first stage of an `&` pipeline gives
/// that process's own status, 3, not its job's (the last stage's 0); and after the job was
/// reported done the status is still there.
#[test]
fn wait_for_a_first_stage_gives_its_own_status() {
    let mut h = Harness::new(true);
    let script = format!(
        "./exit3 | ./upper & jobs -p > {}; read first < {}; wait $first; echo $? > {}; wait; wait $first; echo $? >> {}",
        h.path("pid"),
        h.path("pid"),
        h.path("status"),
        h.path("status")
    );
    h.run(&script, none);
    assert_eq!(h.read("status"), "3\n3\n");
}

// ---------------------------------------------------------------------------------------------
// `&` lists in a Fude of their own (phase 7.6 Task 5d, invariant P3).

/// The `&` lists' Fudes started so far, once `n` of them have read their `list` to its end:
/// each one's arguments, prelude (its units) and list.
fn lists(world: &World, n: usize) -> Vec<(Vec<String>, Vec<String>, String)> {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let lists = lock(&world.lists).clone();
        if lists.len() >= n {
            return lists
                .into_iter()
                .map(|(args, text)| {
                    let (len, rest) = text.split_once('\n').unwrap();
                    let (prelude, list) = rest.split_at(len.parse().unwrap());
                    let units = prelude.split_terminator('\0').map(str::to_string).collect();
                    (args, units, list.to_string())
                })
                .collect();
        }
        assert!(Instant::now() < deadline, "waited for {n} lists: {lists:?}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Phase 7.6 Task 5d (spec §5.5.3, invariant P3): an `&` list that is not a pipeline of plain
/// commands runs in a Fude of its own, `/bin/fude --list`, started at once in a job of its
/// own, with no terminal and `/dev/null` as its stdin; its prelude (the shell's state) and the
/// list come on its `list`, and it is told the shell's pid (`FUDE_SHELL_PID`, its `$$`). `$!`
/// is that Fude's pid from the first moment, and `kill %1` and `wait %1` reach it.
#[test]
fn and_list_gets_a_pid_at_once() {
    let mut h = Harness::new(true);
    let f = h.path("f");
    let status = h.run(
        &format!(
            "x=1; {{ ./emit a > /dev/null; echo b; }} & echo $! > {f}; jobs -p >> {f}; wait $!; echo $? >> {f}"
        ),
        none,
    );
    assert_eq!(status, 0, "{}", h.read("stderr"));
    // The fake's first process is 101.
    assert_eq!(h.read("f"), "101\n101\n0\n");
    assert_eq!(
        h.world.spawns(),
        [Call::Spawn {
            job: 1,
            program: "/bin/fude".into(),
            // Its stdin `/dev/null`: on the host a file, so pumped (as `./wait &`'s).
            fds: ["stream", "stream", "stream"],
            tty: None,
        }]
    );
    let [(args, prelude, list)] = lists(&h.world, 1).try_into().unwrap();
    assert_eq!(args, ["--list"]);
    assert_eq!(list, "{ \n    ./emit a > /dev/null;\n    echo b\n}");
    assert!(
        prelude.iter().any(|u| u == "declare -- x=\"1\""),
        "{prelude:?}"
    );
    let envs = lock(&h.world.envs).clone();
    assert!(
        envs[0]
            .1
            .iter()
            .any(|(k, v)| k == "FUDE_SHELL_PID" && *v == std::process::id().to_string()),
        "{envs:?}"
    );
    assert_eq!(lock(&h.world.marks).clone(), [("/bin/fude".into(), 0)]);

    // `kill %1` and `wait %1` reach it: 128 + `TERM`'s number.
    drop(h);
    let mut h = Harness::new(true);
    let status = h.run("{ ./wait; } & kill %1; wait %1", none);
    assert_eq!(status, 143, "{}", h.read("stderr"));
}

/// Phase 7.6 Task 5d: a function run with `&` (`f &`) is such a list too; its Fude gets the
/// function in its prelude.
#[test]
fn function_and_list_too() {
    let mut h = Harness::new(true);
    let f = h.path("f");
    let status = h.run(
        &format!("f() {{ ./emit hi; }}; f & echo $! > {f}; wait $!; echo $? >> {f}"),
        none,
    );
    assert_eq!(status, 0, "{}", h.read("stderr"));
    assert_eq!(h.read("f"), "101\n0\n");
    let [(args, prelude, list)] = lists(&h.world, 1).try_into().unwrap();
    assert_eq!(args, ["--list"]);
    assert_eq!(list, "f");
    assert!(
        prelude.iter().any(|u| u.starts_with("f () \n{")),
        "{prelude:?}"
    );
}

/// Phase 7.6 Task 5d: while a coprocess is open the shell cannot carry its state (the
/// coprocess's pipes are its own): the list runs as a task, as before, with a line, and no
/// Fude starts.
#[test]
fn with_a_coprocess_the_list_stays_a_task() {
    let mut h = Harness::new(true);
    let f = h.path("f");
    let status = h.run(
        &format!(
            "coproc {{ read -r x; }}; {{ ./emit a; }} & echo \"<$!>\" > {f}; echo b >&\"${{COPROC[1]}}\""
        ),
        none,
    );
    assert_eq!(status, 0, "{}", h.read("stderr"));
    assert_eq!(h.read("f"), "<>\n");
    assert_eq!(
        h.read("stderr"),
        "fude: the list runs inside this shell: a coprocess is open\n"
    );
    assert!(lock(&h.world.lists).is_empty());
}

/// Review of Task 5d, I3 (ruling 76-T5d-fb): a function brush cannot write as text keeps every
/// `&` list in the shell, and the line saying so names the function and the cause, once per
/// shell, not at every `&`.
#[test]
fn a_functions_line_comes_once() {
    let mut h = Harness::new(true);
    let f = h.path("f");
    let status = h.run(
        &format!(
            "f() {{\n  cat <<EOF\nx\nEOF\n}}\n{{ echo a > {f}; }} & wait; {{ echo b >> {f}; }} & wait"
        ),
        none,
    );
    assert_eq!(status, 0, "{}", h.read("stderr"));
    assert_eq!(h.read("f"), "a\nb\n");
    assert_eq!(
        h.read("stderr"),
        "fude: the list runs inside this shell: f: a here-document cannot be passed on yet\n"
    );
    assert!(lock(&h.world.lists).is_empty());
}

/// Review of Task 5d, Minor 5: a list whose Fude cannot start (here its stream) runs in the
/// shell, as before 5d, after a line; the rest of the command line goes on.
#[test]
fn a_list_whose_fude_cannot_start_runs_in_the_shell() {
    let mut h = Harness::new(true);
    *lock(&h.world.failing_pair) = Some(1);
    let f = h.path("f");
    let status = h.run(
        &format!("{{ echo in > {f}; }} & wait; echo after >> {f}"),
        none,
    );
    assert_eq!(status, 0, "{}", h.read("stderr"));
    assert_eq!(h.read("f"), "in\nafter\n");
    assert_eq!(
        h.read("stderr"),
        "fude: the list runs inside this shell: its Fude did not start: no stream\n"
    );
    assert!(h.world.spawns().is_empty());
}

/// Review of Task 5d, I1 (ruling 76-T5d-fds): a stream the shell was started with as a
/// descriptor from 3 up (an `&` list's Fude given the shell's `exec 3>f`) is one of its open
/// files: a builtin writes to it, and a program it starts is given it, as fd 3 or as its
/// stdout.
#[test]
fn a_given_stream_is_the_shells_and_its_programs() {
    let mut h = Harness::new(true);
    let (writer, reader) = FakeStream::pair();
    h.shell
        .open_files_mut()
        .set_fd(3, fude::sumi::launcher::Given::open_file(writer));
    let status = h.run("echo three >&3; ./emit3 hi; ./emit x >&3; exec 3>&-", none);
    assert_eq!(status, 0, "{}", h.read("stderr"));
    let mut all = Vec::new();
    let mut buf = [0u8; 256];
    let deadline = Instant::now() + PATIENCE;
    loop {
        match reader.try_read(&mut buf).unwrap() {
            Some(0) => break,
            Some(n) => all.extend_from_slice(&buf[..n]),
            None => {
                assert!(Instant::now() < deadline, "{all:?}");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
    assert_eq!(String::from_utf8(all).unwrap(), "three\nhi\nx\n");
    assert_eq!(
        lock(&h.world.more).clone(),
        [
            ("./emit3".to_string(), vec![(3, "stream")]),
            ("./emit".to_string(), vec![(3, "stream")])
        ]
    );
    assert_eq!(
        h.world.spawns()[1],
        Call::Spawn {
            job: 2,
            program: "./emit".into(),
            fds: ["console", "stream", "stream"],
            tty: Some(2),
        }
    );
}

/// Final fix wave, T5d re-review: the descriptors a Fude takes at its start (`given_fds`) are
/// named by canonical numbers from 3 up (`fd:3`, `fd:3:file`; not `fd:03` or `fd:+3`), one a
/// number (the first name of a number wins; the others are let go, so no handle is lost in
/// brush's table under a number another one holds), and at most `FDS_PASSED_MAX` of them, the
/// lowest. `fd:0` to `fd:2` and every other name are `std`'s and left alone.
#[test]
fn given_fd_names_are_canonical_unique_and_capped() {
    let names = [
        "job",
        "fd:0",
        "fd:1",
        "fd:2",
        "fd:2:file",
        "fd:3",
        "fd:03",
        "fd:+4",
        "fd:4:file",
        "fd:4",
        "fd:x",
        "fd:",
        "fd:5:files",
        "fd:-6",
        "fd:00",
    ];
    let (keep, drop) = given_fd_names(names);
    assert_eq!(keep, [("fd:3", 3, false), ("fd:4:file", 4, true)]);
    assert_eq!(drop, ["fd:03", "fd:+4", "fd:4"]);
    let many: Vec<String> = (3..3 + FDS_PASSED_MAX as i32 + 5)
        .rev()
        .map(|n| format!("fd:{n}"))
        .collect();
    let (keep, drop) = given_fd_names(many.iter().map(String::as_str));
    assert_eq!(keep.len(), FDS_PASSED_MAX);
    assert_eq!(keep.first().map(|k| k.1), Some(3));
    assert_eq!(keep.last().map(|k| k.1), Some(2 + FDS_PASSED_MAX as i32));
    assert_eq!(drop.len(), 5);
}
