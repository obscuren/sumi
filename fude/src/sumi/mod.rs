//! Fude on Sumi (plan 7e Task 2; consoles spec §13): what the shell needs from Sumi that brush's
//! `sumi` platform branch, which uses `std` only, cannot give it.
//!
//! - **The session** ([`Session::start`]): the handles `logind` started the shell with (spec
//!   §11.2, invariant P2): `tty` (the session connection), `tty:job` and `fd:0`–`fd:2` (the job
//!   the shell is in front as), `job`, `ns`. The number of that job comes as `SUMI_TTY_JOB`
//!   (ruling L12), taken out of the environment before brush reads it, so no child sees it.
//!   Without it the shell opens a job of its own on the session connection (`OPEN_JOB`), puts
//!   it in front and edits on it. The user's uid comes from `/svc/accounts` (`ME`) as `UID`
//!   and `EUID`, which brush's `sumi` branch reads (ruling L6).
//! - **The editor's terminal** ([`terminal::SessionTerminal`]): brush's `vt` editor over the
//!   job connection and the job's stdin.
//! - **The reactor** ([`reactor`]): one thread that waits on one port and wakes tokio tasks
//!   (tokio's own I/O driver and timers are Unix's and Windows').
//! - **The launcher** ([`SumiLauncher`]): for now a minimal one (Task 2): each program started
//!   with `std::process` in the session's job, its standard streams the shell's (or brush's
//!   pipes), and waited for through the reactor. A program that reads the terminal reads a
//!   console job of its own, in front while it runs (ruling T2-I3), so Ctrl+D ends its input
//!   and never the shell's. Task 3's launcher replaces it (a job per pipeline, Ctrl+C, Ctrl+Z,
//!   redirections to files through one pump per file).
//! - `getrandom`'s backend over `random_get` (ruling L2), for brush's `$RANDOM`.

pub mod reactor;
pub mod terminal;

use std::collections::BTreeMap;
use std::io;
use std::os::sumi::handle::{FromRawHandle, IntoRawHandle, OwnedHandle};
use std::os::sumi::process::{ChildExt, CommandExt};
use std::os::sumi::startup;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock, PoisonError};

use brush_core::ExecutionResult;
use brush_core::extensions::ProcessLauncher;
use brush_core::openfiles::{OpenFile, OpenFiles};
use brush_core::processes::{ChildProcess, LaunchRequest, ProcessGroup};
use sumi_abi::RANDOM_GET_MAX;
use sumi_proto::accounts::{Me, UserReply};
use sumi_proto::header::Header;
use sumi_proto::term::{JobOpened, OpenJob, SetForeground};
use sumi_proto::{OK, Status};
use sumi_rt::supervise::StatusName;
use sumi_rt::{Handle, SIG_EXITED, call, deadline_after, handle_close, handle_duplicate, ns};

use terminal::SessionTerminal;

/// The interpreter thread's stack (ruling L8): a `std` thread has 64 KiB by default, too little
/// for brush's recursive-descent parser and its call chains. A thread's stack is memory taken
/// when the thread starts (these 256 frames are in every session's start). Measured in the
/// fude boot (plan 7e Task 2): a function call level takes about 27 KiB, so a function
/// recursing 30 deep runs in 1 MiB and 40 deep overflows it (70 and 80 in 2 MiB).
pub const INTERPRETER_STACK: usize = 1 << 20;

/// The deepest function calls nest on Sumi: inside the 1 MiB of [`INTERPRETER_STACK`] and of
/// each task thread's ([`crate::tasks::THREAD_STACK`]; 30 levels run in 1 MiB, 40 overflow it),
/// with room for the parser and a builtin at the deepest, so deeper recursion is an error
/// (`maximum function call depth exceeded`), not a stack overflow that kills the shell.
pub const FUNCTION_DEPTH_MAX: usize = 30;

/// The environment variable that names the job the shell is in front as (ruling L12).
pub const TTY_JOB_VAR: &str = "SUMI_TTY_JOB";

/// How long a request to a service at start may take.
const ANSWER_NS: u64 = 10_000_000_000;

/// The exit status of a process that was killed (128 + `SIGKILL`'s 9, as a Unix shell says).
const KILLED_STATUS: u8 = 137;

/// What the shell started with, set up for brush.
pub struct Session {
    /// The terminal to edit on: none when the shell was started without one (`fude -c`, or as
    /// a program of another shell).
    pub terminal: Option<SessionTerminal>,
    /// The number of the job the shell edits as (its `SET_FOREGROUND` number), if known.
    pub own_job: Option<u32>,
    /// Without `SUMI_TTY_JOB`, the connection of the job the shell was started in: held, so
    /// that job lives on in the background and its streams, the shell's `fd:1` and `fd:2`,
    /// still show (`consoled` ends a job whose connection closes).
    _started_in: Option<OwnedHandle>,
}

/// `h` as a handle this process owns.
fn owned(h: Handle) -> OwnedHandle {
    // SAFETY: `h` is a handle of this process that the caller hands over: nothing else closes
    // or uses it after this.
    unsafe { OwnedHandle::from_raw_handle(h.0) }
}

/// A handle `startup::take` gave, as a `sumi_rt` handle the caller now owns.
fn raw(h: OwnedHandle) -> Handle {
    Handle(h.into_raw_handle())
}

fn status_of(reply: &[u8]) -> Status {
    Header::decode(reply).map_or_else(|s| s, |h| h.status)
}

/// One request on `conn` with `handles` coming back: the reply's bytes and handles.
fn ask(conn: Handle, request: &mut [u8], handles: &mut [Handle]) -> io::Result<(Vec<u8>, usize)> {
    let mut reply = vec![0u8; 512];
    let info = call(
        conn,
        request,
        &[],
        &mut reply,
        handles,
        deadline_after(ANSWER_NS),
    )
    .map_err(|e| io::Error::other(format!("{e:?}")))?;
    reply.truncate(info.bytes as usize);
    Ok((reply, info.handles as usize))
}

/// The encoding of a message to `buf`'s start.
fn encoded(encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>) -> io::Result<Vec<u8>> {
    let mut buf = vec![0u8; 256];
    let n = encode(&mut buf).map_err(|s| io::Error::other(format!("encode: {}", StatusName(s))))?;
    buf.truncate(n);
    Ok(buf)
}

impl Session {
    /// Sets the shell up from its start-up handles and environment. Call it first, before any
    /// other thread runs (it changes the environment). Starts the reactor.
    ///
    /// # Errors
    ///
    /// If the reactor cannot start.
    pub fn start() -> io::Result<Session> {
        let own_job = take_tty_job();
        if let Some(uid) = my_uid() {
            // SAFETY: no other thread runs yet (the reactor and the interpreter start below):
            // nothing reads the environment meanwhile.
            unsafe {
                std::env::set_var("UID", uid.to_string());
                std::env::set_var("EUID", uid.to_string());
            }
        }
        let reactor = reactor::start()?;
        let session = startup::take("tty").map(raw);
        let mut started_in = None;
        let (terminal, own_job) = match (startup::take("tty:job").map(raw), own_job) {
            (Some(job_conn), Some(number)) => match startup::take("fd:0").map(raw) {
                Some(input) => (
                    Some(SessionTerminal::new(owned(job_conn), owned(input))),
                    Some(number),
                ),
                None => {
                    let _ = handle_close(job_conn);
                    (None, Some(number))
                }
            },
            (job_conn, _) => {
                started_in = job_conn.map(owned);
                match session.map(open_own_job) {
                    Some(Ok((terminal, number))) => (Some(terminal), Some(number)),
                    Some(Err(e)) => {
                        eprintln!("fude: no job of its own on the terminal: {e}");
                        (None, None)
                    }
                    None => (None, None),
                }
            }
        };
        // From here on only the reactor reads the session connection.
        if let Some(conn) = session {
            reactor.watch_session(owned(conn))?;
            // Programs that read the terminal get jobs of their own; the shell's own comes
            // back in front after each (ruling T2-I3).
            if let (Some(_), Some(number)) = (&terminal, own_job) {
                let _ = OWN_JOB.set(number);
            }
        }
        Ok(Session {
            terminal,
            own_job,
            _started_in: started_in,
        })
    }
}

/// The job number `logind` gave in [`TTY_JOB_VAR`], taken out of the environment (a child
/// must not inherit it). `None` if it is missing or not a number.
fn take_tty_job() -> Option<u32> {
    let value = std::env::var(TTY_JOB_VAR).ok();
    // SAFETY: called from `Session::start`, before any other thread runs.
    unsafe { std::env::remove_var(TTY_JOB_VAR) };
    value?.parse().ok().filter(|&n| n != 0)
}

/// This user's uid, from `/svc/accounts` (`ME`, answered from the kernel's stamp on the
/// request): `None` if the service cannot say.
fn my_uid() -> Option<u32> {
    let view = ns::root()?;
    let opened = ns::open(view, "/svc/accounts", 0, deadline_after(ANSWER_NS));
    let _ = handle_close(view);
    let (conn, _) = opened.ok()?;
    let uid = encoded(|b| Me.encode(b))
        .and_then(|mut request| ask(conn, &mut request, &mut []))
        .ok()
        .and_then(|(reply, _)| UserReply::decode(&reply).ok().map(|r| r.user.uid));
    let _ = handle_close(conn);
    uid
}

/// Opens a job of the shell's own on the session connection `session` (`OPEN_JOB`) and puts it
/// in front (ruling L12's fallback): its terminal and number. The job's stdout and stderr are
/// closed (the shell writes to its own `fd:1` and `fd:2`, shown while in the background).
fn open_own_job(session: Handle) -> io::Result<(SessionTerminal, u32)> {
    let mut request = encoded(|b| OpenJob.encode(b))?;
    let mut handles = [Handle(0); JobOpened::HANDLES];
    let (reply, count) = ask(session, &mut request, &mut handles)?;
    let opened = JobOpened::decode(&reply);
    let Ok(opened) = opened.map_err(|_| ()).and_then(|j| {
        if count == JobOpened::HANDLES {
            Ok(j)
        } else {
            Err(())
        }
    }) else {
        for &h in &handles[..count.min(handles.len())] {
            let _ = handle_close(h);
        }
        return Err(io::Error::other(format!(
            "OpenJob answered {}",
            StatusName(status_of(&reply))
        )));
    };
    let [stdin, stdout, stderr, job_conn] = handles;
    let _ = handle_close(stdout);
    let _ = handle_close(stderr);
    let terminal = SessionTerminal::new(owned(job_conn), owned(stdin));
    let mut request = encoded(|b| SetForeground { job: opened.job }.encode(b))?;
    let (reply, _) = ask(session, &mut request, &mut [])?;
    match status_of(&reply) {
        OK => Ok((terminal, opened.job)),
        s => Err(io::Error::other(format!(
            "SetForeground answered {}",
            StatusName(s)
        ))),
    }
}

/// The number of the console job the shell edits as, set when it has a terminal and the
/// reactor reads its session connection: then a program that reads the terminal gets a job of
/// its own ([`ProgramJob`]).
static OWN_JOB: OnceLock<u32> = OnceLock::new();

/// A console job of its own for a program that reads the terminal (ruling T2-I3), opened on
/// the session connection (`OPEN_JOB`, through the reactor) and put in front: the program reads
/// its stdin, so Ctrl+D (which closes the stdin of the job in front) ends the program's input
/// and never the shell's. Dropped when the program has ended (or did not start): the shell's
/// own job comes back in front.
struct ProgramJob {
    reactor: &'static reactor::Reactor,
    own: u32,
}

impl ProgramJob {
    /// Opens the job and puts it in front: the guard, the job's stdin (the program's `fd:0`)
    /// and its job connection (the program's `tty`, which keeps the job open while the program
    /// runs). Its stdout and stderr are closed: the program writes where brush says.
    fn open(
        reactor: &'static reactor::Reactor,
        own: u32,
    ) -> io::Result<(Self, OwnedHandle, OwnedHandle)> {
        let mut request = encoded(|b| OpenJob.encode(b))?;
        let (reply, handles) = reactor.session_call(&mut request, ANSWER_NS)?;
        let opened = JobOpened::decode(&reply).map_err(|_| {
            io::Error::other(format!(
                "a job for the program: OpenJob answered {}",
                StatusName(status_of(&reply))
            ))
        })?;
        let [stdin, _stdout, _stderr, conn]: [OwnedHandle; JobOpened::HANDLES] = handles
            .try_into()
            .map_err(|_| io::Error::other("a job for the program: OpenJob gave too few handles"))?;
        let job = Self { reactor, own };
        job.front(opened.job)?;
        Ok((job, stdin, conn))
    }

    /// Puts job `number` in front (`SET_FOREGROUND` on the session connection).
    fn front(&self, number: u32) -> io::Result<()> {
        let mut request = encoded(|b| SetForeground { job: number }.encode(b))?;
        let (reply, _) = self.reactor.session_call(&mut request, ANSWER_NS)?;
        match status_of(&reply) {
            OK => Ok(()),
            s => Err(io::Error::other(format!(
                "SetForeground answered {}",
                StatusName(s)
            ))),
        }
    }
}

impl Drop for ProgramJob {
    fn drop(&mut self) {
        if let Err(e) = self.front(self.own) {
            eprintln!("fude: the shell's job is not in front again: {e}");
        }
    }
}

/// The processes the launcher started and has not seen end: their process handles (duplicates,
/// with `MANAGE`), by pid.
static CHILDREN: Mutex<BTreeMap<i32, Handle>> = Mutex::new(BTreeMap::new());

fn children() -> std::sync::MutexGuard<'static, BTreeMap<i32, Handle>> {
    CHILDREN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Ends the process `pid` the launcher started, if it still runs.
pub fn kill(pid: i32) {
    if let Some(&h) = children().get(&pid) {
        let _ = sumi_rt::process_kill(h);
    }
}

/// Sumi's launcher (plan 7e Task 2, minimal): starts each program with `std::process` in the
/// session's job (the shell's `job`), with the standard streams brush asks for, and waits for
/// it through the reactor. A program's IDs are its Sumi pid, its group the leader's.
#[derive(Clone, Default)]
pub struct SumiLauncher;

impl SumiLauncher {
    /// The launcher.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

/// What a child gets as its standard stream `fd` from `files`: the shell's own streams by
/// their names, a duplicate of one of brush's pipe ends, else nothing. A file is refused (its
/// one offset must be shared: Task 3's pumps, ruling L10).
fn stdio(files: &OpenFiles, fd: brush_core::ShellFd) -> io::Result<Stdio> {
    Ok(match files.try_fd(fd) {
        None => Stdio::null(),
        Some(OpenFile::Stdin(_)) if fd == OpenFiles::STDIN_FD => Stdio::inherit(),
        Some(OpenFile::Stdout(_)) if fd != OpenFiles::STDIN_FD => Stdio::from(std::io::stdout()),
        Some(OpenFile::Stderr(_)) if fd != OpenFiles::STDIN_FD => Stdio::from(std::io::stderr()),
        Some(OpenFile::PipeReader(r)) if fd == OpenFiles::STDIN_FD => Stdio::from(r.try_clone()?),
        Some(OpenFile::PipeWriter(w)) if fd != OpenFiles::STDIN_FD => Stdio::from(w.try_clone()?),
        Some(OpenFile::File(_)) => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "a program's stream to or from a file comes with Fude's launcher (plan 7e Task 3)",
            ));
        }
        Some(_) => Stdio::null(),
    })
}

impl ProcessLauncher for SumiLauncher {
    fn spawn(&self, request: LaunchRequest) -> Result<ChildProcess, io::Error> {
        let reactor =
            reactor::get().ok_or_else(|| io::Error::other("the reactor is not running"))?;
        let mut command = Command::new(&request.program);
        command
            .args(&request.args)
            .env_clear()
            .envs(request.env.iter().map(|(k, v)| (k, v)))
            .current_dir(&request.working_dir)
            .stdin(stdio(&request.open_files, OpenFiles::STDIN_FD)?)
            .stdout(stdio(&request.open_files, OpenFiles::STDOUT_FD)?)
            .stderr(stdio(&request.open_files, OpenFiles::STDERR_FD)?);
        // The shell's own stdin is the terminal: the program reads a job of its own instead.
        let reads_terminal = matches!(
            request.open_files.try_fd(OpenFiles::STDIN_FD),
            Some(OpenFile::Stdin(_))
        );
        let program_job = match OWN_JOB.get() {
            Some(&own) if reads_terminal => {
                let (job, stdin, conn) = ProgramJob::open(reactor, own)?;
                command
                    .stdin(Stdio::null())
                    .handle("fd:0", stdin)
                    .handle("tty", conn);
                Some(job)
            }
            _ => None,
        };
        let mut child = command.spawn()?;
        let pid = i32::try_from(child.id()).map_err(|_| io::Error::other("a pid past i32"))?;
        let process = Handle(child.process());
        // Kept for `kill`; dropped when the child is seen to end. Without it the child runs on,
        // unkillable from here (`kill` is the peek's, which Sumi does not have yet).
        if let Ok(dup) = handle_duplicate(process, sumi_abi::rights::MANAGE) {
            children().insert(pid, dup);
        }
        let ended = reactor.watch(process, SIG_EXITED);
        let future = async move {
            if let Ok(ended) = ended {
                ended.await;
            }
            let status = child.wait();
            if let Some(h) = children().remove(&pid) {
                let _ = handle_close(h);
            }
            // The shell's own job in front again.
            drop(program_job);
            let status = status?;
            Ok(match status.code() {
                Some(code) => ExecutionResult::new((code & 0xff) as u8),
                None => ExecutionResult::new(KILLED_STATUS),
            })
        };
        let group = match request.process_group {
            ProcessGroup::Join(leader) => Some(leader),
            ProcessGroup::New { .. } | ProcessGroup::NewSession => Some(pid),
            _ => None,
        };
        Ok(ChildProcess::from_future(future).with_id(pid, group))
    }
}

/// `getrandom`'s custom backend (ruling L2): the kernel's source (`random_get`, at most
/// [`RANDOM_GET_MAX`] bytes a call), never the CPU's alone.
///
/// # Safety
///
/// `getrandom` calls it with `dest` valid for writes of `len` bytes.
#[unsafe(no_mangle)]
unsafe extern "Rust" fn __getrandom_v03_custom(
    dest: *mut u8,
    len: usize,
) -> Result<(), getrandom::Error> {
    let mut done = 0;
    while done < len {
        let n = (len - done).min(RANDOM_GET_MAX);
        // `dest + done` stays inside the caller's buffer; the kernel writes `n` bytes there
        // through its checked user copy (no Rust reference to uninitialised bytes is made).
        let at = dest.wrapping_add(done) as u64;
        if sumi_rt::random_get_raw(at, n as u64) < 0 {
            return Err(getrandom::Error::UNEXPECTED);
        }
        done += n;
    }
    Ok(())
}
