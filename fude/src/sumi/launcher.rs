//! Fude's Sumi launcher (plan 7e Task 3; consoles spec §12.4–§12.7, §13): pipelines, Ctrl+C,
//! Ctrl+Z, `fg`, `bg`, `jobs` and the hang-up, over a [`Spawner`] (Sumi's in
//! [`crate::sumi`], a fake in the host tests).
//!
//! - **A job per pipeline** (invariant P3, rulings L11, L28): brush calls the launcher once a
//!   process and says the grouping. `ProcessGroup::New` (and `NewSession`) creates the
//!   pipeline's job ([`Spawner::create_job`]: no `APP`, half the session's caps) before its
//!   first process; a `Join(pgid)` goes into the job its leader `pgid` started; `Inherit` (job
//!   control off: scripts, `fude -c`, command substitutions) gets a job of its own. So Ctrl+C
//!   and the caps apply to a pipeline as a whole. The stages' pipes are brush's (streams on
//!   Sumi), handed on as they are. A spawn is never retried: one that fails kills its job.
//! - **The terminal** (invariant D9): while a command line runs, its console job (the *run*,
//!   [`Launcher::begin_run`], opened when the line is read and put in front) is the
//!   terminal's front job; every foreground pipeline of the line is in it, and each of its
//!   processes gets a job connection of its own to it as `tty` ([`Spawner::connect_job`]).
//!   The shell's own stdin is [`ConsoleInput`], the run's stdin, so a builtin's `read` reads
//!   the run's input too, and Ctrl+D ends that alone (ruling T2-I3). Ctrl+D ends one program's
//!   input, not the line's (phase 7.6 spec §5.5.1): the console then makes the job a new
//!   stdin, queued after any not yet taken, and each launch that gives a program the
//!   terminal's input but the run's first asks for the job's next input
//!   ([`Spawner::take_input`], `TAKE_INPUT`, ruling 76-T5a-eof), as does a builtin's `read`
//!   after a launch or after one that read to the end; so in `cat; cat` the second reads what
//!   is typed after the first's Ctrl+D, even when both were typed ahead. It is a terminal, whose
//!   echo `read -s` turns off on the run's console job (brush patch 11, ruling F-I1). A
//!   pipeline started in the background gets no console and is not in front: an `&` pipeline
//!   of plain commands brush launches itself (`LaunchRequest::background`, brush patch 10, so
//!   its job has these IDs and `kill %N`, `fg %N` and `$!` reach it), any other `&` list's
//!   launches come from a task of its own ([`crate::tasks::in_background`]). `fg` puts a
//!   running one in front: Ctrl+C reaches it, and its stdin stays `/dev/null` (ruling T3-I1).
//!   Before the next prompt the run ends ([`Launcher::end_run`]) and the shell's own job comes
//!   in front again. Each process is told which of its streams are terminals
//!   ([`terminal_mask`], phase 7.5b, invariant P7): the run's input, and the shell's own
//!   streams that are terminals for the shell; a pipe or a file never is, nor is any stream
//!   of a stage without its run's console (a background one: [`stage_terminal`]). A pipeline
//!   let go has its job killed, so nothing it left running holds the run open.
//! - **Ctrl+C** (spec §12.4, [`Launcher::key`]): `INTERRUPT` on the `ctl` of each process of
//!   the foreground pipelines that said `HANDLES_INTERRUPTS`; a pipeline none of whose
//!   processes did is killed ([`Spawner::kill_job`], the job and not each process); a second
//!   Ctrl+C kills it, Ctrl+\ kills at once. A pipeline killed so reports 130 (131 for Ctrl+\).
//!   A Ctrl+C with no foreground pipeline is the shell's own (`interrupt_notification`).
//! - **Ctrl+Z** (spec §12.7, ruling L12): `GET_MODES` on the pipeline's console, a suspend
//!   token ([`Spawner::suspend`]; the launcher holds it, invariant J12), the shell's own job in
//!   front again; every process of the pipeline is reported stopped. `fg` puts its console in
//!   front, sets the saved modes, then closes the token; `bg` closes the token alone; `kill`
//!   ends the job (status 128 + the signal's number). This is brush's job-control hook
//!   ([`crate::sumi::control`]), which keeps Sumi patch 5's contract: a continue or a kill
//!   drops the pending stops of the processes it reaches.
//! - **Files** (ruling L10): one pump per file the shell holds open (brush's `Arc<File>`,
//!   shared by `2>&1` and by every process of `{ a; b; } < f`). A stream joins the processes
//!   to it; a thread of the pump's own copies the file into the stream (`<`) or the stream
//!   into the file (`>`, `>>`), through Fude's one `File`, so its one offset is shared as
//!   Unix's open-file description is. A process's exit is reported only after what it wrote
//!   is in the file. When the last process given a read file's pump exits, the pump stops and
//!   the file goes back by what it read and no process took (ruling T3-I2), so a builtin `read`
//!   after it reads on where the programs stopped. A file is never handed on as `fd:N:file`.
//! - **Descriptors from 3 up** (phase 7.6 spec §5.5.4, ruling 76-D31 as amended by 76-C8 I7):
//!   every one the launch request holds is handed on as `fd:N` ([`Launch::more_fds`]), as 0 to
//!   2 are: a file through its pump (the same one as for any other descriptor of that file,
//!   so `exec 3>f` keeps one offset for every program given it), a pipe end as it is, one of
//!   the shell's own streams as a duplicate, the terminal's input as the run's. A file is
//!   pumped the way it was opened ([`writes`]): written to if it was opened for writing
//!   (`3>f`, `3>>f`, and `3<>f`, which a one-way stream cannot give both ways), else read
//!   from. Each costs a pump thread for the program's life. A file opened for reading goes
//!   only to a program run in the foreground on its own, or whose own command redirected it
//!   (`job 3<&3 &`; ruling 76-T5b-rfd): its pump reads ahead, on the offset the shell's own
//!   `read -u 3` uses, so an `&` job or a pipeline's stage beside a loop reading fd 3 gets
//!   none, as `&` gets no stdin. More than [`FDS_PASSED_MAX`] of them refuse the start, with
//!   one line and 126, before anything is made for it.
//! - **The hang-up** ([`Launcher::hang_up`]): every pipeline's job is killed.
//! - **Narrowing** (plan 7e Task 4; Fude spec §3): a launch whose environment carries
//!   [`ONLY_VAR`] (what `only` or a rule gives it, handed on by
//!   [`FudeLauncher`](crate::launcher::FudeLauncher)) gets a view of the shell's own from
//!   `nsd` that keeps only [`Narrowing::keeps`] ([`Spawner::derive_view`]: paths inside a
//!   mount are sub-mounts), as its `ns`; the variable is taken out first, so no program sees
//!   it. What is kept unasked, and for `net`, depends on what the shell's own view has, read
//!   at each narrowed launch ([`Spawner::names_in`]). The view is made before anything else of
//!   the launch: one `nsd` will not make, a shell's view that cannot be read or a variable
//!   that does not decode starts nothing, and the command fails with the reason.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read as _, Seek as _, Write as _};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use brush_core::ExecutionResult;
use brush_core::extensions::ProcessLauncher;
use brush_core::openfiles::{OpenFile, OpenFiles};
use brush_core::processes::{ChildProcess, LaunchRequest, ProcessGroup};
use tokio::sync::watch;

use crate::launcher::HasView;
use crate::narrow::{Narrowing, ONLY_VAR, ShellView};

/// A process ID, as brush knows it: the system's pid.
pub type Pid = i32;

/// The status of a process the launcher killed for no reason it knows (128 + `SIGKILL`'s 9).
pub const KILLED_STATUS: u8 = 137;
/// The status of a pipeline Ctrl+C killed (128 + `SIGINT`'s 2).
pub const INTERRUPTED_STATUS: u8 = 130;
/// The status of a pipeline Ctrl+\ killed (128 + `SIGQUIT`'s 3).
pub const QUIT_STATUS: u8 = 131;

/// How much a pump reads at once (ruling L10).
pub const PUMP_CHUNK: usize = 32 * 1024;

/// The most descriptors from 3 up a program is given (phase 7.6 spec §5.5.4): past that its
/// start is refused ([`too_many_fds`]). With [`FIXED_HANDLES`] they fit one spawn's
/// `SPAWN_MAX_HANDLES` (64): 11 + 32 = 43.
pub const FDS_PASSED_MAX: usize = 32;

/// Which of a start-up's handle names a Fude takes as its descriptors from 3 up (`given_fds`;
/// final fix wave, T5d re-review): `fd:N` (a stream end) and `fd:N:file` (a file connection)
/// with `N` from 3 up written as Rust writes it (`fd:03` and `fd:+3` are not 3), one name a
/// number (the first wins), and at most [`FDS_PASSED_MAX`], the lowest: those kept, as
/// `(name, N, is a file)` in the order of `N`, and the names to take and close, so that no
/// handle is held unused or lost under a number another holds. Every other name, `fd:0` to
/// `fd:2` included, is left alone (`std`'s).
pub fn given_fd_names<'a>(
    names: impl IntoIterator<Item = &'a str>,
) -> (Vec<(&'a str, i32, bool)>, Vec<&'a str>) {
    let mut keep: Vec<(&'a str, i32, bool)> = Vec::new();
    let mut drop = Vec::new();
    for name in names {
        let Some(rest) = name.strip_prefix("fd:") else {
            continue;
        };
        let (number, file) = match rest.strip_suffix(":file") {
            Some(number) => (number, true),
            None => (rest, false),
        };
        let Ok(n) = number.parse::<i32>() else {
            continue;
        };
        if n < 3 {
            continue;
        }
        if n.to_string() != number || keep.iter().any(|k| k.1 == n) {
            drop.push(name);
        } else {
            keep.push((name, n, file));
        }
    }
    keep.sort_by_key(|k| k.1);
    if keep.len() > FDS_PASSED_MAX {
        drop.extend(keep.split_off(FDS_PASSED_MAX).into_iter().map(|k| k.0));
    }
    (keep, drop)
}

/// The handles a program may be started with besides its descriptors from 3 up (pre-flight
/// A24): the pipeline's `job`, its view `ns`, its console connection `tty`, the `session`, its
/// window channel `direct`, an `&` list's `list`, the desktop connection `apps` of `open`,
/// `tell` and `security`, `std`'s own `ctl`, and `fd:0`-`fd:2`. No program gets all of them.
pub const FIXED_HANDLES: [&str; 11] = [
    "job", "ns", "tty", "session", "direct", "list", "apps", "ctl", "fd:0", "fd:1", "fd:2",
];

/// The status of a start refused for its descriptors (bash's "cannot execute").
const REFUSED_STATUS: u8 = 126;

/// The line a start refused for its descriptors prints (phase 7.6 spec §5.5.4), with its
/// newline: `fude: PROG: too many open files to pass (at most 32 besides 0 to 2)`.
#[must_use]
pub fn too_many_fds(program: &str) -> String {
    format!(
        "fude: {program}: too many open files to pass (at most {FDS_PASSED_MAX} besides 0 to 2)\n"
    )
}

/// Whether `file` was opened for writing: an empty write is refused on a file opened for
/// reading alone (Sumi's `std` says so before it asks the file's server; a Unix kernel checks
/// the descriptor's mode first), so its pump copies the stream into it; else the file into
/// the stream.
#[must_use]
pub fn writes(file: &std::fs::File) -> bool {
    (&*file).write(&[]).is_ok()
}
/// A pump thread's stack.
const PUMP_STACK: usize = 64 * 1024;

/// The program an `&` list runs in (phase 7.6 Task 5d, invariant P3): a Fude of its own, as
/// `fude --list`.
pub const LIST_PROGRAM: &str = "/bin/fude";

/// What tells an `&` list's Fude the pid of the shell that started it: its `$$` (bash's
/// subshell keeps its parent's). It takes the variable out of its environment before
/// anything runs, so the programs it starts never see it.
pub const SHELL_PID_VAR: &str = "FUDE_SHELL_PID";

/// The most of an `&` list's text and prelude the launcher writes into its `list` before the
/// Fude starts, well within a stream's ring (64 KiB); more goes in from a thread of its own
/// while the Fude reads.
pub const LIST_INLINE_MAX: usize = 48 * 1024;

/// One end of a stream (a Sumi stream object's, or the tests').
pub trait StreamEnd: Send + Sync + Sized + 'static {
    /// Another handle to the same end.
    ///
    /// # Errors
    ///
    /// If the system has no room for it.
    fn duplicate(&self) -> io::Result<Self>;

    /// Reads what is there now: `Some(n)` bytes (`Some(0)`: the end, no writer left), or
    /// `None` if nothing has come yet.
    ///
    /// # Errors
    ///
    /// If the end cannot be read.
    fn try_read(&self, buf: &mut [u8]) -> io::Result<Option<usize>>;

    /// Waits until there is something to read, or no writer is left.
    ///
    /// # Errors
    ///
    /// If the end cannot be waited on.
    fn wait_readable(&self) -> io::Result<()>;

    /// Writes all of `bytes`, waiting for room; `BrokenPipe` once no reader is left.
    ///
    /// # Errors
    ///
    /// `BrokenPipe`, or the system's error.
    fn write_all(&self, bytes: &[u8]) -> io::Result<()>;
}

/// The launcher's end of a process's `ctl` channel, with the means to kill the process alone.
pub trait ChildCtl: Send + 'static {
    /// Whether the process has said `HANDLES_INTERRUPTS` (reads what has come so far).
    fn handles_interrupts(&mut self) -> bool;

    /// Sends `INTERRUPT`.
    ///
    /// # Errors
    ///
    /// If the message cannot be sent (the process is gone).
    fn interrupt(&mut self) -> io::Result<()>;

    /// Ends the process alone.
    fn kill(&self);
}

/// How a process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    /// It exited with this code.
    Code(i32),
    /// It was killed (or faulted).
    Killed,
}

/// A future that ends when a process does.
pub type ExitFuture = Pin<Box<dyn Future<Output = Exit> + Send>>;

/// A process started: its pid, the launcher's end of its `ctl`, and its end.
pub struct Spawned<C> {
    pub pid: Pid,
    pub ctl: C,
    pub exit: ExitFuture,
}

/// What a process gets as one of its standard streams.
pub enum Fd<S: Spawner> {
    /// Nothing.
    Null,
    /// One of the shell's own standard streams (its `fd:0`, `fd:1` or `fd:2`): `fd:1` may be
    /// given the shell's `fd:2` (`>&2`).
    Shell(u8),
    /// One of brush's pipe ends, handed on.
    Pipe(OpenFile),
    /// The run's console input (a duplicate of its stdin's read end): a terminal.
    Console(S::Stream),
    /// A stream end: a file's pump.
    Stream(S::Stream),
}

impl<S: Spawner> Fd<S> {
    /// What it is, for the tests' records.
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Shell(_) => "shell",
            Self::Pipe(_) => "pipe",
            Self::Console(_) => "console",
            Self::Stream(_) => "stream",
        }
    }
}

/// A process to start.
pub struct Launch<S: Spawner> {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
    /// `fd:0`, `fd:1`, `fd:2`.
    pub fds: [Fd<S>; 3],
    /// The descriptors from 3 up, by number, lowest first: each `fd:N` (phase 7.6 spec
    /// §5.5.4), at most [`FDS_PASSED_MAX`].
    pub more_fds: Vec<(u32, Fd<S>)>,
    /// Its own connection to its pipeline's console job, if it has one.
    pub tty: Option<S::Conn>,
    /// Which of `fds` are terminals (bit `i`: `fd:i`; [`terminal_mask`]), for its start-up
    /// message (phase 7.5b, invariant P7).
    pub terminal: u8,
    /// Its view, if it is narrowed ([`Spawner::derive_view`]); else the spawner's own.
    pub ns: Option<S::View>,
    /// Whether it gets the shell's `session` (phase 7.6 spec §5.4, invariant P2): a `READ`
    /// handle on the session's job, through which `ps` lists the session. Every launch that
    /// is not narrowed; a narrowed one never (ruling 76-C8 m3: it should not read the
    /// session's command lines, and lists its own job's subtree).
    pub session: bool,
    /// An `&` list's Fude (phase 7.6 Task 5d, invariant P3): the read end it gets as `list`,
    /// from which it reads its prelude and its list ([`Launcher::launch_list`]).
    pub list: Option<S::Stream>,
}

/// The marks a stage gets (phase 7.5b, invariants P7 and D13): [`terminal_mask`] when it has a
/// connection to its run's console job (`has_tty`), or when the shell has no console job of
/// its own (`own`: a script's shell, whose starter's terminal is what its programs share);
/// otherwise none. A stage with no console of its own in a shell that has one (an `&`
/// pipeline, an `&` task's launch, a foreground stage whose `OPEN_JOB` failed) is told no
/// stream is a terminal, even the shell's own marked ones: `std` would else give it a
/// `ConnectAgain` connection to the shell's own job, the one in front at every prompt, and
/// `prog &` could set the prompt's modes, take its input or hold the front and Ctrl+C
/// (review of Task 6, I-1).
#[must_use]
pub fn stage_terminal<S: Spawner>(
    fds: &[Fd<S>; 3],
    shell_terminal: u8,
    own: Option<u32>,
    has_tty: bool,
) -> u8 {
    if has_tty || own.is_none() {
        terminal_mask(fds, shell_terminal)
    } else {
        0
    }
}

/// The terminal marks of a process given `fds` by a shell whose own `fd:0`–`fd:2` have the
/// marks `shell_terminal` (phase 7.5b spec §5.1, invariant P7): the run's console input is a
/// terminal, and so is one of the shell's own streams that is one for the shell; a pipe, a
/// file's pump or nothing never is, however many programs down.
#[must_use]
pub fn terminal_mask<S: Spawner>(fds: &[Fd<S>; 3], shell_terminal: u8) -> u8 {
    let mut mask = 0;
    for (i, fd) in fds.iter().enumerate() {
        let marked = match fd {
            Fd::Console(_) => true,
            Fd::Shell(n) => u32::from(*n) < 3 && shell_terminal & (1 << n) != 0,
            Fd::Null | Fd::Pipe(_) | Fd::Stream(_) => false,
        };
        if marked {
            mask |= 1 << i;
        }
    }
    mask
}

/// A console job (`OPEN_JOB`): its number, its stdin's read end and the launcher's connection
/// to it (its stdout and stderr are the spawner's to close: programs write where brush says).
pub struct Console<S: Spawner> {
    pub number: u32,
    /// Its stdin's read end as last taken: `OPEN_JOB`'s, then each [`Spawner::take_input`]'s.
    stdin: Mutex<Arc<S::Stream>>,
    /// `OPEN_JOB`'s stream went to a reader (a program, or a builtin's read): every later
    /// one takes the job's input (ruling 76-T5a-eof: the run's first reader reads its own).
    handed: AtomicBool,
    /// A builtin's next read takes the job's input again, as a launch does: a program was
    /// given it since, or a builtin's read found the end of `stdin`.
    retake: AtomicBool,
    pub conn: S::Conn,
}

impl<S: Spawner> Console<S> {
    /// Console job `number`, with its stdin's read end and the launcher's connection to it.
    #[must_use]
    pub fn new(number: u32, stdin: S::Stream, conn: S::Conn) -> Self {
        Self {
            number,
            stdin: Mutex::new(Arc::new(stdin)),
            handed: AtomicBool::new(false),
            retake: AtomicBool::new(false),
            conn,
        }
    }

    /// Its stdin's read end as last taken.
    fn input(&self) -> Arc<S::Stream> {
        Arc::clone(&self.stdin.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// What the launcher needs from the system (Sumi's in [`crate::sumi`]; a fake in the host
/// tests). The session's job and the pipelines' caps are the spawner's: every
/// [`Spawner::create_job`] makes a job below the session's.
pub trait Spawner: Send + Sync + Sized + 'static {
    /// A kernel job (with `MANAGE`).
    type Job: Send + Sync + 'static;
    /// A stream end.
    type Stream: StreamEnd;
    /// A job connection to a console job.
    type Conn: Send + Sync + 'static;
    /// A suspend token: closing it resumes the job.
    type Token: Send + 'static;
    /// A console job's modes.
    type Modes: Copy + Send + 'static;
    /// The launcher's end of a process's `ctl`.
    type Ctl: ChildCtl;
    /// A connection to a view of the namespace (a narrowed program's `ns`).
    type View: Send + 'static;

    /// The names in the directory `dir` of the spawner's own view (for [`ShellView::read`]).
    ///
    /// # Errors
    ///
    /// If `nsd` does not list it.
    fn names_in(&self, dir: &str) -> io::Result<Vec<String>>;

    /// A new view of the spawner's own that keeps only `keep` (absolute paths, none at or
    /// inside another: [`Narrowing::keeps`]), for a narrowed program (plan 7e Task 4).
    ///
    /// # Errors
    ///
    /// If `nsd` refuses it (a path missing, too many paths, no room).
    fn derive_view(&self, keep: &[String]) -> io::Result<Self::View>;

    /// A new job for a pipeline, below the session's, with the pipelines' caps.
    ///
    /// # Errors
    ///
    /// If the system refuses it.
    fn create_job(&self) -> io::Result<Self::Job>;

    /// A new console job (`OPEN_JOB` on the session connection).
    ///
    /// # Errors
    ///
    /// If the console refuses it.
    fn open_job(&self) -> io::Result<Console<Self>>;

    /// Another connection to the console job `number` (`CONNECT_JOB`).
    ///
    /// # Errors
    ///
    /// If the console refuses it.
    fn connect_job(&self, number: u32) -> io::Result<Self::Conn>;

    /// A read end of a console job's stdin as it is now (`TAKE_INPUT` on `conn`): after
    /// Ctrl+D the new stream the console made (phase 7.6 spec §5.5.1).
    ///
    /// # Errors
    ///
    /// If the console refuses it.
    fn take_input(&self, conn: &Self::Conn) -> io::Result<Self::Stream>;

    /// A new stream: its write end and its read end.
    ///
    /// # Errors
    ///
    /// If the system has no room for it.
    fn stream_pair(&self) -> io::Result<(Self::Stream, Self::Stream)>;

    /// Starts `launch` in `job`.
    ///
    /// # Errors
    ///
    /// `NotFound` if the program is missing (brush reports 127), else why it cannot start
    /// (126).
    fn spawn(&self, job: &Self::Job, launch: Launch<Self>) -> io::Result<Spawned<Self::Ctl>>;

    /// Kills every process of `job`.
    fn kill_job(&self, job: &Self::Job);

    /// Suspends `job`: the token resumes it when dropped.
    ///
    /// # Errors
    ///
    /// If the system refuses.
    fn suspend(&self, job: &Self::Job) -> io::Result<Self::Token>;

    /// Puts the console job `number` in front (`SET_FOREGROUND`).
    ///
    /// # Errors
    ///
    /// If the console refuses.
    fn set_foreground(&self, number: u32) -> io::Result<()>;

    /// A console job's modes (`GET_MODES`).
    ///
    /// # Errors
    ///
    /// If the console refuses.
    fn get_modes(&self, conn: &Self::Conn) -> io::Result<Self::Modes>;

    /// Sets a console job's modes (`SET_MODES`).
    ///
    /// # Errors
    ///
    /// If the console refuses (the job is not in front).
    fn set_modes(&self, conn: &Self::Conn, modes: Self::Modes) -> io::Result<()>;

    /// Whether a console job echoes what is typed (`GET_MODES`).
    ///
    /// # Errors
    ///
    /// If the console refuses.
    fn echo(&self, conn: &Self::Conn) -> io::Result<bool>;

    /// Turns a console job's echo on or off, its other modes kept (`GET_MODES`, then
    /// `SET_MODES` if the echo changes): `read -s` (brush patch 11). Typed with echo off, a
    /// cooked line is marked unseen by the console (invariant D9).
    ///
    /// # Errors
    ///
    /// If the console refuses (the job is not in front).
    fn set_echo(&self, conn: &Self::Conn, on: bool) -> io::Result<()>;
}

/// A key the console reports as an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// Ctrl+C.
    Interrupt,
    /// Ctrl+Z.
    Suspend,
    /// Ctrl+\.
    Quit,
}

/// A pipeline: its job, and what the launcher keeps for it.
pub(crate) struct Group<S: Spawner> {
    pub(crate) job: Arc<S::Job>,
    /// Its console job, if it runs on the terminal.
    pub(crate) console: Option<Arc<Console<S>>>,
    /// Whether Ctrl+C reaches it (it was started, or `fg`, in front).
    pub(crate) foreground: bool,
    /// Its processes still running, by pid.
    pub(crate) children: BTreeMap<Pid, S::Ctl>,
    /// Spawns into it under way.
    pub(crate) starting: usize,
    /// Its leader's pid (brush's pgid), once known.
    pub(crate) leader: Option<Pid>,
    /// Whether a Ctrl+C reached it already.
    pub(crate) interrupted: bool,
    /// The status it was killed with.
    pub(crate) killed: Option<u8>,
    /// Its suspend token, while it is stopped.
    pub(crate) token: Option<S::Token>,
    /// Its console's modes when it was stopped.
    pub(crate) modes: Option<S::Modes>,
}

impl<S: Spawner> Group<S> {
    fn live(&self) -> bool {
        !self.children.is_empty() || self.starting > 0
    }
}

/// One pump (ruling L10): the file, and the launcher's end of its stream (the read end for a
/// file read from, which each reader gets a duplicate of; the write end for a file written to).
pub(crate) struct Pump<S: Spawner> {
    shared: Arc<PumpShared<S::Stream>>,
    end: S::Stream,
    reads: bool,
    /// For a file read from: the processes given it that have not exited yet. When the last
    /// exits, the pump stops and the file goes back to where they stopped reading (ruling
    /// T3-I2).
    users: usize,
}

/// What a pump's thread and the launcher share.
struct PumpShared<E> {
    /// brush's file: while brush holds it too, more processes may be given it.
    file: Arc<std::fs::File>,
    /// A written file's stream's read end, which the thread copies from and a drain at a
    /// process's exit too (a read file's write end is the thread's alone: its closing is the
    /// readers' end of input).
    reader: Option<E>,
    /// Held by whoever copies the stream into the file (the thread, or a drain).
    copying: Mutex<()>,
    /// A read file's pump is to stop (its last reader exited).
    stop: AtomicBool,
    /// A read file's pump has stopped: the bytes it read from the file and holds unwritten.
    ended: Mutex<Option<usize>>,
    /// Signalled when `ended` is set.
    ended_cv: Condvar,
}

impl<E> PumpShared<E> {
    fn new(file: &Arc<std::fs::File>, reader: Option<E>) -> Self {
        Self {
            file: Arc::clone(file),
            reader,
            copying: Mutex::new(()),
            stop: AtomicBool::new(false),
            ended: Mutex::new(None),
            ended_cv: Condvar::new(),
        }
    }
}

/// How long a stopping input pump is waited for between drains of its stream (it may be
/// blocked writing into a full one).
const PUMP_STOP_POLL: Duration = Duration::from_millis(5);

/// The launcher's state.
pub(crate) struct State<S: Spawner> {
    /// The run's console, while a command line runs (or since a program needed it).
    pub(crate) run: Option<Arc<Console<S>>>,
    /// The console job in front, as the launcher last put it.
    pub(crate) front: Option<u32>,
    /// The pipelines, by the launcher's own number.
    pub(crate) groups: BTreeMap<u64, Group<S>>,
    last_group: u64,
    /// A leader's pid (brush's pgid) to its pipeline.
    pub(crate) leaders: BTreeMap<Pid, u64>,
    /// A process to its pipeline.
    pub(crate) member_of: BTreeMap<Pid, u64>,
    /// Processes stopped whose stop brush has not taken yet.
    pub(crate) stopped: BTreeSet<Pid>,
    /// Processes killed alone, with the status to report.
    pub(crate) statuses: BTreeMap<Pid, u8>,
    /// The pipeline `fg` is putting in front: the continue that follows keeps it there.
    pub(crate) fronted: Option<u64>,
    pumps: Vec<Pump<S>>,
}

/// What the launcher and its hook share.
pub(crate) struct Inner<S: Spawner> {
    pub(crate) spawner: S,
    /// The shell's own console job, if it has a terminal.
    pub(crate) own: Option<u32>,
    /// The shell's own terminal marks ([`terminal_mask`]).
    pub(crate) terminal: u8,
    pub(crate) state: Mutex<State<S>>,
    /// Counts the stops (the hook's `stop_notification`).
    pub(crate) stops: watch::Sender<u64>,
    /// Counts the shell's own interrupts (the hook's `interrupt_notification`).
    pub(crate) interrupts: watch::Sender<u64>,
    /// Whether the shell said that the console refused a `TAKE_INPUT` (once).
    pub(crate) take_refused_said: AtomicBool,
    /// Itself, for the hook, which brush holds as an `Arc<dyn JobControl>` of it and which
    /// starts an `&` list's Fude as the launcher does ([`Launcher::launch_list`]).
    pub(crate) this: std::sync::Weak<Inner<S>>,
    /// The functions whose line (why an `&` list stays in the shell) was shown: once each
    /// (review of Task 5d, I3; ruling 76-T5d-fb).
    pub(crate) functions_said: Mutex<BTreeSet<String>>,
}

/// Fude's Sumi launcher (see the module docs). Clones share their state.
pub struct Launcher<S: Spawner> {
    pub(crate) inner: Arc<Inner<S>>,
}

impl<S: Spawner> Clone for Launcher<S> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<S: Spawner + Default> Default for Launcher<S> {
    fn default() -> Self {
        Self::new(S::default(), None)
    }
}

impl<S: Spawner> Inner<S> {
    pub(crate) fn lock(&self) -> MutexGuard<'_, State<S>> {
        // A panic elsewhere aborts the process on Sumi; on the host a test's panic leaves the
        // state as it was, still usable.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The run's console, opened and put in front if there is none (and the shell has a
    /// terminal).
    pub(crate) fn run_console(&self, state: &mut State<S>) -> Option<Arc<Console<S>>> {
        self.own?;
        if state.run.is_none() {
            match self.spawner.open_job() {
                Ok(console) => {
                    let number = console.number;
                    state.run = Some(Arc::new(console));
                    self.front(state, number);
                }
                Err(e) => eprintln!("fude: no console job for the command: {e}"),
            }
        }
        state.run.clone()
    }

    /// The input of `console`'s next reader (phase 7.6 spec §5.5.1, ruling 76-T5a-eof): for
    /// its first, `OPEN_JOB`'s stream; for each after it, the job's input taken from the
    /// console (`TAKE_INPUT`: the oldest stream a Ctrl+D made that none took, else the one
    /// input goes into), kept as the one its builtins read. If the console refuses, the one
    /// taken last, and the shell says so once.
    pub(crate) fn next_input(&self, console: &Console<S>) -> Arc<S::Stream> {
        if console.handed.swap(true, Ordering::SeqCst) {
            match self.spawner.take_input(&console.conn) {
                Ok(taken) => {
                    *console.stdin.lock().unwrap_or_else(PoisonError::into_inner) = Arc::new(taken);
                }
                Err(e) => {
                    if !self.take_refused_said.swap(true, Ordering::SeqCst) {
                        eprintln!(
                            "fude: the console gave no new input for the command ({e}); it reads the input before"
                        );
                    }
                }
            }
        }
        console.input()
    }

    /// The input for a program launched with `console`'s stdin: [`Inner::next_input`], a
    /// duplicate; a builtin's next read takes the job's input again, as the next launch does.
    pub(crate) fn launch_input(&self, console: &Console<S>) -> io::Result<S::Stream> {
        let input = self.next_input(console);
        console.retake.store(true, Ordering::SeqCst);
        input.duplicate()
    }

    /// Puts console job `number` in front, unless the launcher put it there last.
    pub(crate) fn front(&self, state: &mut State<S>, number: u32) {
        if state.front == Some(number) {
            return;
        }
        match self.spawner.set_foreground(number) {
            Ok(()) => state.front = Some(number),
            Err(e) => eprintln!("fude: job {number} not put in front: {e}"),
        }
    }

    /// Kills pipeline `group`'s job, to report `status`, and drops its stops and its token.
    pub(crate) fn kill_group(&self, state: &mut State<S>, group: u64, status: u8) {
        let Some(g) = state.groups.get_mut(&group) else {
            return;
        };
        g.killed = Some(status);
        self.spawner.kill_job(&g.job);
        g.token = None;
        let pids: Vec<Pid> = g.children.keys().copied().collect();
        for pid in pids {
            state.stopped.remove(&pid);
        }
    }

    /// Suspends pipeline `group` (Ctrl+Z, `kill -STOP`): saves its console's modes, takes the
    /// token and reports every process of it stopped. Whether it was suspended.
    pub(crate) fn suspend_group(&self, state: &mut State<S>, group: u64) -> bool {
        let Some(g) = state.groups.get_mut(&group) else {
            return false;
        };
        if g.token.is_some() || g.killed.is_some() {
            return false;
        }
        let modes = g
            .console
            .as_ref()
            .and_then(|c| self.spawner.get_modes(&c.conn).ok());
        match self.spawner.suspend(&g.job) {
            Ok(token) => {
                g.token = Some(token);
                g.modes = modes;
                g.foreground = false;
                let pids: Vec<Pid> = g.children.keys().copied().collect();
                state.stopped.extend(pids);
                true
            }
            Err(e) => {
                eprintln!("fude: the job was not suspended: {e}");
                false
            }
        }
    }

    /// Resumes pipeline `group` (`fg`, `bg`): its token closes and its processes' pending
    /// stops go. It stays in front only if `fg` put it there.
    pub(crate) fn continue_group(&self, state: &mut State<S>, group: u64) {
        let fronted = state.fronted.take() == Some(group);
        let Some(g) = state.groups.get_mut(&group) else {
            return;
        };
        g.foreground = fronted;
        g.interrupted = false;
        let pids: Vec<Pid> = g.children.keys().copied().collect();
        // Dropped after the stops: a resumed process can stop again at once.
        let token = g.token.take();
        for pid in pids {
            state.stopped.remove(&pid);
        }
        drop(token);
    }

    /// The pipelines Ctrl+C, Ctrl+Z and Ctrl+\ reach: those running in front.
    fn foreground_groups(state: &State<S>) -> Vec<u64> {
        state
            .groups
            .iter()
            .filter(|(_, g)| g.foreground && g.token.is_none() && g.killed.is_none() && g.live())
            .map(|(&id, _)| id)
            .collect()
    }

    /// What became of a process: removed from its pipeline; the status to report.
    fn exited(&self, group: u64, pid: Pid, exit: Exit) -> u8 {
        let mut state = self.lock();
        state.member_of.remove(&pid);
        state.stopped.remove(&pid);
        let alone = state.statuses.remove(&pid);
        let killed = state.groups.get_mut(&group).and_then(|g| {
            // The `ctl` end closes here: an interrupt thread in the process ends.
            g.children.remove(&pid);
            g.killed
        });
        match exit {
            // The low byte, as a Unix shell reports an exit code.
            Exit::Code(code) => code.to_le_bytes()[0],
            Exit::Killed => alone.or(killed).unwrap_or(KILLED_STATUS),
        }
    }

    /// Lets go of what nothing needs any more: pipelines with nothing running and no token,
    /// and pumps whose file brush holds no more (their threads end when the last process
    /// given them does). A pipeline let go has its job killed (unless a kill already ended
    /// it): what its processes started and left running goes with it (phase 7.5b review
    /// Task 5 item 6), so nothing of a finished pipeline holds its console job open, which
    /// would never end and would keep one of the console's jobs (invariants P3, P7).
    fn sweep(&self, state: &mut State<S>) {
        let done: Vec<u64> = state
            .groups
            .iter()
            .filter(|(_, g)| !g.live() && g.token.is_none())
            .map(|(&id, _)| id)
            .collect();
        for id in done {
            if let Some(g) = state.groups.remove(&id)
                && g.killed.is_none()
            {
                self.spawner.kill_job(&g.job);
            }
        }
        let groups = &state.groups;
        state.leaders.retain(|_, id| groups.contains_key(id));
        if state.fronted.is_some_and(|id| !groups.contains_key(&id)) {
            state.fronted = None;
        }
        state
            .pumps
            .retain(|p| Arc::strong_count(&p.shared.file) > 1 || p.users > 0);
    }

    /// A process given the read file of `pump` exited (or never started). When it was the
    /// last, the pump stops and the file is set back by what the pump read and no process did
    /// (ruling T3-I2): the bytes still in its stream and any it held unwritten. A later
    /// process given the file gets a new pump, and a builtin `read` reads on from there.
    fn reader_exited(&self, state: &mut State<S>, pump: &Arc<PumpShared<S::Stream>>) {
        let Some(at) = state
            .pumps
            .iter()
            .position(|p| p.reads && Arc::ptr_eq(&p.shared, pump))
        else {
            return;
        };
        let p = &mut state.pumps[at];
        p.users = p.users.saturating_sub(1);
        if p.users > 0 {
            return;
        }
        let p = state.pumps.remove(at);
        let unread = stop_input_pump(&p.shared, &p.end);
        if unread > 0 {
            let back = i64::try_from(unread).unwrap_or(i64::MAX);
            if let Err(e) = (&*p.shared.file).seek(io::SeekFrom::Current(-back)) {
                eprintln!("fude: a file read ahead of its readers: {e}");
            }
        }
    }
}

/// Stops a read file's pump: what it read from the file and no reader took, in bytes (what is
/// left in its stream, read here through the launcher's `end`, and what the thread held).
fn stop_input_pump<E: StreamEnd>(shared: &PumpShared<E>, end: &E) -> u64 {
    shared.stop.store(true, Ordering::SeqCst);
    let mut buf = vec![0u8; PUMP_CHUNK];
    let mut unread = 0u64;
    let mut drain = |unread: &mut u64| {
        // Until the stream is empty for now (`None`) or ended (`Some(0)`).
        while let Ok(Some(n)) = end.try_read(&mut buf) {
            if n == 0 {
                break;
            }
            *unread += n as u64;
        }
    };
    loop {
        // Emptied first: the thread may be waiting to write into a full stream.
        drain(&mut unread);
        let ended = shared.ended.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(held) = *ended {
            drop(ended);
            drain(&mut unread);
            return unread + held as u64;
        }
        let _ = shared
            .ended_cv
            .wait_timeout(ended, PUMP_STOP_POLL)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

impl<S: Spawner> Launcher<S> {
    /// A launcher over `spawner`; `own` is the shell's own console job, if it has a terminal
    /// (and then the launcher puts the runs' console jobs in front, and the shell's own again
    /// after each).
    #[must_use]
    pub fn new(spawner: S, own: Option<u32>) -> Self {
        Self::with_terminal(spawner, own, 0)
    }

    /// [`Launcher::new`], for a shell whose own `fd:0`–`fd:2` have the terminal marks
    /// `terminal` (`std`'s `startup::terminal_marks`): a process given one of those that is a
    /// terminal is told so ([`terminal_mask`]).
    #[must_use]
    pub fn with_terminal(spawner: S, own: Option<u32>, terminal: u8) -> Self {
        Self {
            inner: Arc::new_cyclic(|this| Inner {
                this: this.clone(),
                spawner,
                own,
                terminal,
                take_refused_said: AtomicBool::new(false),
                functions_said: Mutex::new(BTreeSet::new()),
                state: Mutex::new(State {
                    run: None,
                    front: own,
                    groups: BTreeMap::new(),
                    last_group: 0,
                    leaders: BTreeMap::new(),
                    member_of: BTreeMap::new(),
                    stopped: BTreeSet::new(),
                    statuses: BTreeMap::new(),
                    fronted: None,
                    pumps: Vec::new(),
                }),
                stops: watch::Sender::new(0),
                interrupts: watch::Sender::new(0),
            }),
        }
    }

    /// The spawner.
    #[must_use]
    pub fn spawner(&self) -> &S {
        &self.inner.spawner
    }

    /// The shell's own stdin while it has a terminal: the run's input ([`ConsoleInput`]).
    #[must_use]
    pub fn console_input(&self) -> ConsoleInput<S> {
        ConsoleInput(Arc::downgrade(&self.inner))
    }

    /// A command line was read: its console job is opened and put in front (with a terminal).
    pub fn begin_run(&self) {
        let mut state = self.inner.lock();
        let _ = self.inner.run_console(&mut state);
    }

    /// The prompt comes: the run's console job closes (it ends once its programs have) and
    /// the shell's own comes in front again; what nothing needs any more is let go.
    pub fn end_run(&self) {
        let mut state = self.inner.lock();
        self.inner.sweep(&mut state);
        // Closed first: if it was in front, the console restores the terminal (D10).
        drop(state.run.take());
        if let Some(own) = self.inner.own {
            self.inner.front(&mut state, own);
        }
    }

    /// A key the console reported (Ctrl+C, Ctrl+Z, Ctrl+\): see the module docs.
    pub fn key(&self, key: Key) {
        let inner = &self.inner;
        let mut state = inner.lock();
        let groups = Inner::foreground_groups(&state);
        if groups.is_empty() {
            if key == Key::Interrupt {
                inner.interrupts.send_modify(|n| *n += 1);
            }
            return;
        }
        match key {
            Key::Interrupt => {
                for id in groups {
                    let Some(g) = state.groups.get_mut(&id) else {
                        continue;
                    };
                    if g.interrupted {
                        inner.kill_group(&mut state, id, INTERRUPTED_STATUS);
                        continue;
                    }
                    g.interrupted = true;
                    let mut reached = false;
                    for ctl in g.children.values_mut() {
                        if ctl.handles_interrupts() && ctl.interrupt().is_ok() {
                            reached = true;
                        }
                    }
                    if !reached {
                        inner.kill_group(&mut state, id, INTERRUPTED_STATUS);
                    }
                }
            }
            Key::Quit => {
                for id in groups {
                    inner.kill_group(&mut state, id, QUIT_STATUS);
                }
            }
            Key::Suspend => {
                let mut any = false;
                for id in groups {
                    any |= inner.suspend_group(&mut state, id);
                }
                if any {
                    // The stopped pipeline keeps the run's console; the rest of the line, if
                    // it starts programs, gets another.
                    state.run = None;
                    if let Some(own) = inner.own {
                        inner.front(&mut state, own);
                    }
                    inner.stops.send_modify(|n| *n += 1);
                }
            }
        }
    }

    /// The terminal hung up (spec §12.6): every pipeline's job is killed.
    pub fn hang_up(&self) {
        let mut state = self.inner.lock();
        let ids: Vec<u64> = state.groups.keys().copied().collect();
        for id in ids {
            self.inner.kill_group(&mut state, id, KILLED_STATUS);
        }
    }

    /// How many of the processes it started are running (started and not yet seen to end).
    #[must_use]
    pub fn running(&self) -> usize {
        self.inner
            .lock()
            .groups
            .values()
            .map(|g| g.children.len())
            .sum()
    }

    /// How many of its pipelines run in front (Ctrl+C, Ctrl+Z and Ctrl+\ reach them).
    #[must_use]
    pub fn in_front(&self) -> usize {
        Inner::foreground_groups(&self.inner.lock()).len()
    }

    /// Kills the process `pid` the launcher started (a peek cut short).
    pub fn kill_process(&self, pid: Pid) {
        let mut state = self.inner.lock();
        let Some(&id) = state.member_of.get(&pid) else {
            return;
        };
        state.statuses.insert(pid, KILLED_STATUS);
        state.stopped.remove(&pid);
        if let Some(ctl) = state.groups.get(&id).and_then(|g| g.children.get(&pid)) {
            ctl.kill();
        }
    }

    /// What a process gets as `fd`: see [`Fd`]. Pumps the files (ruling L10); the pumps it
    /// gets go into `pumps`, with whether it reads them (a written file's is drained when it
    /// exits, a read file's let go: [`Inner::reader_exited`]). `foreground` is whether the
    /// process's pipeline runs in front: only then may it read the console.
    fn fd(
        &self,
        state: &mut State<S>,
        fd: brush_core::ShellFd,
        file: Option<OpenFile>,
        foreground: bool,
        pumps: &mut Vec<(Arc<PumpShared<S::Stream>>, bool)>,
    ) -> io::Result<Fd<S>> {
        let input = fd == OpenFiles::STDIN_FD;
        Ok(match file {
            None => Fd::Null,
            Some(OpenFile::Stdin(_)) if input => Fd::Shell(0),
            Some(OpenFile::Stdout(_)) if !input => Fd::Shell(1),
            Some(OpenFile::Stderr(_)) if !input => Fd::Shell(2),
            Some(file @ OpenFile::PipeReader(_)) if input => Fd::Pipe(file),
            Some(file @ OpenFile::PipeWriter(_)) if !input => Fd::Pipe(file),
            Some(OpenFile::Stream(stream))
                if input
                    && stream
                        .as_any()
                        .is_some_and(|a| a.downcast_ref::<ConsoleInput<S>>().is_some()) =>
            {
                // A background launch never takes the console (review of Task 6, O-1). `&`
                // gives a null stdin, but a redirection from a saved descriptor
                // (`exec 3<&0; cat <&3 &`) names the shell's console input: opening the
                // run's console for it would put a job in front over the prompt, and the
                // background program would read the keys. It reads nothing instead.
                // Its stdin as it is now: after a Ctrl+D the job's new one (spec §5.5.1).
                match foreground.then(|| self.inner.run_console(state)).flatten() {
                    Some(console) => Fd::Console(self.inner.launch_input(&console)?),
                    None => Fd::Null,
                }
            }
            Some(OpenFile::File(file)) => {
                let pump = self.pump(state, &file, input)?;
                let end = pump.end.duplicate()?;
                if input {
                    pump.users += 1;
                }
                pumps.push((Arc::clone(&pump.shared), input));
                Fd::Stream(end)
            }
            // A stream the shell was started with (review of Task 5d, I1).
            Some(OpenFile::Stream(ref stream)) if let Some(given) = given::<S>(&**stream) => {
                Fd::Stream(given.0.duplicate()?)
            }
            Some(_) => Fd::Null,
        })
    }

    /// What a process gets as descriptor `n` from 3 up (phase 7.6 spec §5.5.4), as [`Self::fd`]
    /// gives 0 to 2: `None` for what is not handed on (nothing there, a stream of no kind it
    /// knows, the terminal's input in the background, a file read beside the shell). `fds` are
    /// the process's 0 to 2: the terminal's input there is given again, not taken a second
    /// time. `may_read` says a file opened for reading may be given (ruling 76-T5b-rfd: the
    /// process runs in the foreground on its own, or its own command redirected `n`): its
    /// pump reads ahead on the offset the shell's own `read -u n` uses, so a file is not given
    /// to a process that runs while the shell may read it.
    fn more_fd(
        &self,
        state: &mut State<S>,
        file: OpenFile,
        foreground: bool,
        may_read: bool,
        fds: &[Fd<S>; 3],
        pumps: &mut Vec<(Arc<PumpShared<S::Stream>>, bool)>,
    ) -> io::Result<Option<Fd<S>>> {
        Ok(Some(match file {
            OpenFile::Stdin(_) => Fd::Shell(0),
            OpenFile::Stdout(_) => Fd::Shell(1),
            OpenFile::Stderr(_) => Fd::Shell(2),
            file @ (OpenFile::PipeReader(_) | OpenFile::PipeWriter(_)) => Fd::Pipe(file),
            OpenFile::Stream(stream)
                if stream
                    .as_any()
                    .is_some_and(|a| a.downcast_ref::<ConsoleInput<S>>().is_some()) =>
            {
                if let Some(given) = fds.iter().find_map(|fd| match fd {
                    Fd::Console(s) => Some(s),
                    _ => None,
                }) {
                    Fd::Console(given.duplicate()?)
                } else {
                    match foreground.then(|| self.inner.run_console(state)).flatten() {
                        Some(console) => Fd::Console(self.inner.launch_input(&console)?),
                        None => return Ok(None),
                    }
                }
            }
            OpenFile::File(file) => {
                let input = !writes(&file);
                if input && !may_read {
                    return Ok(None);
                }
                let pump = self.pump(state, &file, input)?;
                let end = pump.end.duplicate()?;
                if input {
                    pump.users += 1;
                }
                pumps.push((Arc::clone(&pump.shared), input));
                Fd::Stream(end)
            }
            // A stream the shell was started with (review of Task 5d, I1).
            OpenFile::Stream(ref stream) if let Some(given) = given::<S>(&**stream) => {
                Fd::Stream(given.0.duplicate()?)
            }
            // A stream of no kind it knows, or one brush adds later.
            _ => return Ok(None),
        }))
    }

    /// The pump of `file` (one a file, whichever way it goes), started if it has none.
    fn pump<'s>(
        &self,
        state: &'s mut State<S>,
        file: &Arc<std::fs::File>,
        reads: bool,
    ) -> io::Result<&'s mut Pump<S>> {
        let at = state
            .pumps
            .iter()
            .position(|p| Arc::ptr_eq(&p.shared.file, file) && p.reads == reads);
        let at = match at {
            Some(at) => at,
            None => {
                let (writer, reader) = self.inner.spawner.stream_pair()?;
                let (end, shared, thread_writer) = if reads {
                    (reader, Arc::new(PumpShared::new(file, None)), Some(writer))
                } else {
                    (writer, Arc::new(PumpShared::new(file, Some(reader))), None)
                };
                let thread = Arc::clone(&shared);
                std::thread::Builder::new()
                    .name("fude-pump".into())
                    .stack_size(PUMP_STACK)
                    .spawn(move || match thread_writer {
                        Some(writer) => pump_in(&thread, &writer),
                        None => pump_out(&thread),
                    })?;
                state.pumps.push(Pump {
                    shared,
                    end,
                    reads,
                    users: 0,
                });
                state.pumps.len() - 1
            }
        };
        Ok(&mut state.pumps[at])
    }

    /// Starts the `&` list `list` in a Fude of its own (phase 7.6 Task 5d, spec §5.5.3,
    /// invariant P3), as brush's hook asks ([`JobControl::launch_list`]): [`LIST_PROGRAM`]
    /// `--list`, launched as any program of an `&` pipeline is (a job of its own, no terminal,
    /// the files `request` holds, the read ones from fd 3 up only where the list's own command
    /// asked for them: ruling 76-T5b-rfd), told the shell's pid ([`SHELL_PID_VAR`]). Its
    /// `list` stream carries `LEN\n`, the prelude (`LEN` bytes) and the list.
    ///
    /// [`JobControl::launch_list`]: brush_core::jobcontrol::JobControl::launch_list
    ///
    /// # Errors
    ///
    /// When its stream, its thread or the launch fails: the error is the line brush shows
    /// before it runs the list in the shell, as before 5d (`fude: the list runs inside this
    /// shell: its Fude did not start: …`).
    pub fn launch_list(
        &self,
        list: &str,
        prelude: &str,
        request: LaunchRequest,
    ) -> io::Result<ChildProcess> {
        self.start_list(list, prelude, request).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("fude: the list runs inside this shell: its Fude did not start: {e}"),
            )
        })
    }

    /// [`Self::launch_list`]'s work.
    fn start_list(
        &self,
        list: &str,
        prelude: &str,
        mut request: LaunchRequest,
    ) -> io::Result<ChildProcess> {
        let text = format!("{}\n{prelude}{list}", prelude.len());
        let (writer, reader) = self.inner.spawner.stream_pair()?;
        if text.len() <= LIST_INLINE_MAX {
            writer.write_all(text.as_bytes())?;
            drop(writer);
        } else {
            // A Fude that cannot start leaves no reader: the write ends with `BrokenPipe`.
            std::thread::Builder::new()
                .name("fude-list".into())
                .stack_size(PUMP_STACK)
                .spawn(move || {
                    let _ = writer.write_all(text.as_bytes());
                })?;
        }
        request.program = PathBuf::from(LIST_PROGRAM);
        request.argv0 = String::from("fude");
        request.args = vec![String::from("--list")];
        request
            .env
            .retain(|(name, _)| name != SHELL_PID_VAR && name != ONLY_VAR);
        request
            .env
            .push((SHELL_PID_VAR.to_owned(), std::process::id().to_string()));
        self.launch(request, Some(reader))
    }

    /// Starts `request` (see the module docs); an `&` list's Fude gets `list` as its `list`.
    fn launch(
        &self,
        mut request: LaunchRequest,
        list: Option<S::Stream>,
    ) -> io::Result<ChildProcess> {
        let inner = &self.inner;
        // Narrowed: its view first, so that a refusal starts nothing.
        let ns = match take_narrowing(&mut request.env)? {
            Some(narrowing) => {
                let shell = self
                    .shell_view(&narrowing)
                    .map_err(|e| io::Error::new(e.kind(), format!("only: {e}")))?;
                let keep = narrowing.keeps(&shell);
                Some(inner.spawner.derive_view(&keep).map_err(|e| {
                    io::Error::new(e.kind(), format!("only: no narrower view: {e}"))
                })?)
            }
            None => None,
        };
        // Its descriptors from 3 up, lowest first: more than it may be given refuse the start,
        // before anything is made for it (phase 7.6 spec §5.5.4).
        let mut more: Vec<brush_core::ShellFd> = request
            .open_files
            .iter_fds()
            .map(|(fd, _)| fd)
            .filter(|&fd| fd > OpenFiles::STDERR_FD)
            .collect();
        more.sort_unstable();
        if more.len() > FDS_PASSED_MAX {
            let line = too_many_fds(&request.argv0);
            if let Some(mut err) = request.open_files.remove_fd(OpenFiles::STDERR_FD) {
                let _ = err.write_all(line.as_bytes());
                let _ = err.flush();
            }
            return Ok(ChildProcess::from_future(std::future::ready(Ok(
                ExecutionResult::new(REFUSED_STATUS),
            ))));
        }
        // In the background: a stage of an `&` pipeline brush launched itself (brush patch 10),
        // or a launch from an `&` list's task.
        let foreground = !request.background && !crate::tasks::in_background();
        let mut pumps = Vec::new();
        // Under the lock: the pipeline, the process's streams and its `tty`.
        let (id, job, launch) = {
            let mut state = inner.lock();
            inner.sweep(&mut state);
            let joining = match request.process_group {
                ProcessGroup::Join(pgid) => state.leaders.get(&pgid).copied(),
                _ => None,
            };
            let id = match joining {
                Some(id) => id,
                None => {
                    let job = inner.spawner.create_job()?;
                    let console = if foreground {
                        inner.run_console(&mut state)
                    } else {
                        None
                    };
                    state.last_group += 1;
                    let id = state.last_group;
                    let leader = match request.process_group {
                        ProcessGroup::Join(pgid) => {
                            state.leaders.insert(pgid, id);
                            Some(pgid)
                        }
                        _ => None,
                    };
                    state.groups.insert(
                        id,
                        Group {
                            job: Arc::new(job),
                            console,
                            foreground,
                            children: BTreeMap::new(),
                            starting: 0,
                            leader,
                            interrupted: false,
                            killed: None,
                            token: None,
                            modes: None,
                        },
                    );
                    id
                }
            };
            let killed = state.groups.get(&id).and_then(|g| g.killed);
            if let Some(status) = killed {
                // A later stage of a pipeline already killed (Ctrl+C while it started).
                return Ok(ChildProcess::from_future(std::future::ready(Ok(
                    ExecutionResult::new(status),
                ))));
            }
            let mut fds = [Fd::Null, Fd::Null, Fd::Null];
            let mut more_fds = Vec::with_capacity(more.len());
            let given = (|| {
                for (fd, slot) in fds.iter_mut().enumerate() {
                    let fd = fd as brush_core::ShellFd;
                    let file = request.open_files.remove_fd(fd);
                    *slot = self.fd(&mut state, fd, file, foreground, &mut pumps)?;
                }
                for &fd in &more {
                    let Some(file) = request.open_files.remove_fd(fd) else {
                        continue;
                    };
                    // A file read at `fd` goes only to a process the shell waits for, alone,
                    // or one whose own command asked for it (ruling 76-T5b-rfd).
                    let may_read =
                        (foreground && !request.in_pipeline) || request.own_fds.contains(&fd);
                    if let Some(given) =
                        self.more_fd(&mut state, file, foreground, may_read, &fds, &mut pumps)?
                    {
                        more_fds.push((u32::try_from(fd).unwrap_or(u32::MAX), given));
                    }
                }
                Ok::<(), io::Error>(())
            })();
            if let Err(e) = given {
                // It never starts: the files it was to read are let go, as for a failed
                // spawn, so their pumps stop (final review item 8).
                for (pump, reads) in &pumps {
                    if *reads {
                        inner.reader_exited(&mut state, pump);
                    }
                }
                return Err(e);
            }
            let Some(g) = state.groups.get_mut(&id) else {
                return Err(io::Error::other("the pipeline is gone"));
            };
            g.starting += 1;
            let job = Arc::clone(&g.job);
            let console = g.console.clone();
            let tty = console.and_then(|c| match inner.spawner.connect_job(c.number) {
                Ok(conn) => Some(conn),
                Err(e) => {
                    eprintln!("fude: no terminal for {}: {e}", request.program.display());
                    None
                }
            });
            let terminal = stage_terminal(&fds, inner.terminal, inner.own, tty.is_some());
            let launch = Launch {
                program: std::mem::take(&mut request.program),
                args: std::mem::take(&mut request.args),
                env: std::mem::take(&mut request.env),
                cwd: std::mem::take(&mut request.working_dir),
                fds,
                more_fds,
                tty,
                terminal,
                // Narrowed: no session (ruling 76-C8 m3).
                session: ns.is_none(),
                ns,
                list,
            };
            (id, job, launch)
        };
        // Outside the lock: a key may come meanwhile (and kill the job: checked after).
        let spawned = inner.spawner.spawn(&job, launch);
        let mut state = inner.lock();
        let Some(g) = state.groups.get_mut(&id) else {
            return Err(io::Error::other("the pipeline is gone"));
        };
        g.starting -= 1;
        let spawned = match spawned {
            Ok(spawned) => spawned,
            Err(e) => {
                if let Some(status) = g.killed {
                    for (pump, reads) in &pumps {
                        if *reads {
                            inner.reader_exited(&mut state, pump);
                        }
                    }
                    return Ok(ChildProcess::from_future(std::future::ready(Ok(
                        ExecutionResult::new(status),
                    ))));
                }
                // Never tried again (ruling L11): the pipeline's job goes.
                inner.spawner.kill_job(&g.job);
                for (pump, reads) in &pumps {
                    if *reads {
                        inner.reader_exited(&mut state, pump);
                    }
                }
                return Err(e);
            }
        };
        let Spawned { pid, ctl, exit } = spawned;
        g.children.insert(pid, ctl);
        if g.killed.is_some() {
            // Killed while it started: whatever started meanwhile goes too.
            inner.spawner.kill_job(&g.job);
        } else if g.token.is_some() {
            state.stopped.insert(pid);
        }
        let Some(g) = state.groups.get_mut(&id) else {
            return Err(io::Error::other("the pipeline is gone"));
        };
        let leader = *g.leader.get_or_insert(pid);
        let reported = match request.process_group {
            ProcessGroup::Inherit => None,
            _ => Some(leader),
        };
        state.leaders.entry(leader).or_insert(id);
        state.member_of.insert(pid, id);
        drop(state);
        let weak = Arc::downgrade(inner);
        let future = async move {
            let exit = exit.await;
            let inner = weak.upgrade();
            let status = match &inner {
                Some(inner) => inner.exited(id, pid, exit),
                None => KILLED_STATUS,
            };
            // What it wrote is in its files before its end is reported (ruling L10), and a
            // file it read is back where its readers stopped (ruling T3-I2).
            for (pump, reads) in &pumps {
                if !*reads {
                    drain(pump);
                } else if let Some(inner) = &inner {
                    let mut state = inner.lock();
                    inner.reader_exited(&mut state, pump);
                }
            }
            Ok(ExecutionResult::new(status))
        };
        Ok(ChildProcess::from_future(future).with_id(pid, reported))
    }
}

/// The caps of a pipeline's job (ruling L28, invariant P3): half the session's frames and
/// kernel bytes (its caps in force, `job_info`), no reserve, nothing else capped beyond the
/// session. Here, not in the Sumi spawner, so the host tests reach it.
#[must_use]
pub fn pipeline_limits(session: &sumi_abi::JobLimits) -> sumi_abi::JobLimits {
    sumi_abi::JobLimits {
        frames: session.frames / 2,
        kernel_bytes: session.kernel_bytes / 2,
        ..sumi_abi::JobLimits::UNLIMITED
    }
}

/// Takes [`ONLY_VAR`] out of `env`: the narrowing it carries, if any. A value that does not
/// decode is an error (it never runs the program with more than was asked).
fn take_narrowing(env: &mut Vec<(String, String)>) -> io::Result<Option<Narrowing>> {
    let mut found = None;
    env.retain(|(name, value)| {
        let ours = name == ONLY_VAR;
        if ours {
            found = Some(Narrowing::decode(value));
        }
        !ours
    });
    match found {
        None => Ok(None),
        Some(Some(narrowing)) => Ok(Some(narrowing)),
        Some(None) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("only: {ONLY_VAR} does not say what to give"),
        )),
    }
}

/// The runs: one for each line the editor reads (see [`Launcher::begin_run`]).
impl<S: Spawner> crate::backend::LineHooks for Launcher<S> {
    fn before_read(&self) {
        self.end_run();
        // The stacks of the threads the line's tasks ran on are freed before the next line
        // runs, programs included (Task 2 re-review N1, ruling T3c-C2).
        crate::tasks::join_ended();
        // This thread, the interpreter's, is never joined: if a function of the line went
        // deep, it hands the stack it touched back here, where the line is over and the
        // thread is shallow again (phase 7.5b Task 9); not while a run of the `prompt`
        // function is still live on it (`crate::stack`).
        let _ = crate::stack::settle();
        // New storage alerts and owner notices, before the prompt (6I-11c).
        #[cfg(target_os = "sumi")]
        crate::alerts::at_prompt();
    }

    fn after_read(&self) {
        self.begin_run();
    }
}

impl<S: Spawner> HasView for Launcher<S> {
    fn shell_view(&self, n: &Narrowing) -> io::Result<ShellView> {
        ShellView::read(n, |dir| self.inner.spawner.names_in(dir))
    }
}

impl<S: Spawner + Default> ProcessLauncher for Launcher<S> {
    fn spawn(&self, request: LaunchRequest) -> io::Result<ChildProcess> {
        self.launch(request, None)
    }

    /// An `&` list runs in a Fude of its own (phase 7.6 Task 5d): the shell's state as shell
    /// text ([`super::prelude::for_list`]).
    fn list_prelude(
        &self,
        shell: &brush_core::Shell<impl brush_core::ShellExtensions>,
        list: &str,
    ) -> Option<Result<String, String>> {
        Some(super::prelude::for_list(shell, list).map_err(|e| {
            // A function's line once: it would come again at every `&` (brush shows none for
            // an empty one).
            match &e.function {
                Some(name)
                    if !self
                        .inner
                        .functions_said
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(name.clone()) =>
                {
                    String::new()
                }
                _ => e.line(),
            }
        }))
    }
}

/// Copies `file` into the stream (`<`) until the file ends, no reader is left or the launcher
/// stops it; then the write end closes, the readers' end of input. When it stops it says what
/// it read and did not write (`ended`).
fn pump_in<E: StreamEnd>(shared: &PumpShared<E>, writer: &E) {
    let mut buf = vec![0u8; PUMP_CHUNK];
    let held = loop {
        if shared.stop.load(Ordering::SeqCst) {
            break 0;
        }
        match (&*shared.file).read(&mut buf) {
            Ok(0) => break 0,
            Ok(n) => {
                if shared.stop.load(Ordering::SeqCst) {
                    break n;
                }
                if writer.write_all(&buf[..n]).is_err() {
                    break 0;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break 0,
        }
    };
    *shared.ended.lock().unwrap_or_else(PoisonError::into_inner) = Some(held);
    shared.ended_cv.notify_all();
}

/// Copies the stream into `file` (`>`, `>>`) until no writer is left.
fn pump_out<E: StreamEnd>(shared: &PumpShared<E>) {
    let Some(reader) = &shared.reader else {
        return;
    };
    let mut buf = vec![0u8; PUMP_CHUNK];
    loop {
        if reader.wait_readable().is_err() {
            return;
        }
        match copy_ready(shared, &mut buf) {
            Ok(true) => {}
            Ok(false) | Err(_) => return,
        }
    }
}

/// Copies what a written file's stream holds now into the file, holding the pump's lock:
/// `false` at the stream's end (no writer left).
fn copy_ready<E: StreamEnd>(shared: &PumpShared<E>, buf: &mut [u8]) -> io::Result<bool> {
    let Some(reader) = &shared.reader else {
        return Ok(false);
    };
    let _copying = shared
        .copying
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    loop {
        match reader.try_read(buf)? {
            Some(0) => return Ok(false),
            Some(n) => (&*shared.file).write_all(&buf[..n])?,
            None => return Ok(true),
        }
    }
}

/// At the exit of a process that wrote to the pump's file: everything it wrote (all in the
/// stream by now) goes into the file before its end is reported. The thread may be copying
/// too; the lock keeps the bytes in order.
fn drain<E: StreamEnd>(pump: &PumpShared<E>) {
    let mut buf = vec![0u8; PUMP_CHUNK];
    if let Err(e) = copy_ready(pump, &mut buf) {
        eprintln!("fude: writing a file: {e}");
    }
}

/// `stream` as a [`Given`] of the launcher's streams, if it is one.
fn given<S: Spawner>(stream: &dyn brush_core::openfiles::Stream) -> Option<&Given<S::Stream>> {
    stream.as_any()?.downcast_ref::<Given<S::Stream>>()
}

/// A stream end the process was started with as a descriptor from 3 up (`fd:N`), as an open
/// file of the shell's (review of Task 5d, I1; ruling 76-T5d-fds): its builtins read and write
/// it (`echo >&3`, `read -u 3`), and a program it starts is given it again (a duplicate), as
/// a pipe end is. Clones share the end.
pub struct Given<T: StreamEnd>(Arc<T>);

impl<T: StreamEnd> Given<T> {
    /// `end` as an open file.
    #[must_use]
    pub fn open_file(end: T) -> OpenFile {
        OpenFile::Stream(Box::new(Self(Arc::new(end))))
    }
}

impl<T: StreamEnd> Clone for Given<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T: StreamEnd> io::Read for Given<T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.0.try_read(buf)? {
                Some(n) => return Ok(n),
                None => self.0.wait_readable()?,
            }
        }
    }
}

impl<T: StreamEnd> io::Write for Given<T> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write_all(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<T: StreamEnd> brush_core::openfiles::Stream for Given<T> {
    fn clone_box(&self) -> Box<dyn brush_core::openfiles::Stream> {
        Box::new(self.clone())
    }

    #[cfg(unix)]
    fn try_clone_to_owned(&self) -> Result<std::os::fd::OwnedFd, brush_core::Error> {
        Err(io::Error::from(io::ErrorKind::Unsupported).into())
    }

    #[cfg(unix)]
    fn try_borrow_as_fd(&self) -> Result<std::os::fd::BorrowedFd<'_>, brush_core::Error> {
        Err(io::Error::from(io::ErrorKind::Unsupported).into())
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
}

/// The shell's own stdin while it has a terminal: reads the run's console job's input (opening
/// one if there is none), so a builtin's `read` reads what is typed for its command line and
/// Ctrl+D ends that line's input alone (ruling T2-I3). It is a reader of the job's input as a
/// launched program is: its first read after a launch, or after a read that found the end,
/// takes the job's input again (`TAKE_INPUT`: after Ctrl+D the next stream; phase 7.6 spec
/// §5.5.1, ruling 76-T5a-eof), unless it is the run's first reader. The launcher knows it again among a process's streams (brush patch 7) and
/// gives the process the run's stdin.
pub struct ConsoleInput<S: Spawner>(Weak<Inner<S>>);

impl<S: Spawner> Clone for ConsoleInput<S> {
    fn clone(&self) -> Self {
        Self(Weak::clone(&self.0))
    }
}

impl<S: Spawner> io::Read for ConsoleInput<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Some(inner) = self.0.upgrade() else {
            return Ok(0);
        };
        let console = {
            let mut state = inner.lock();
            inner.run_console(&mut state)
        };
        let Some(console) = console else {
            return Ok(0);
        };
        // Its first read after a launch or an end takes the job's input, as a launch does.
        let stream = if !console.handed.load(Ordering::SeqCst)
            || console.retake.swap(false, Ordering::SeqCst)
        {
            inner.next_input(&console)
        } else {
            console.input()
        };
        drop(inner);
        loop {
            match stream.try_read(buf)? {
                Some(0) => {
                    console.retake.store(true, Ordering::SeqCst);
                    return Ok(0);
                }
                Some(n) => return Ok(n),
                None => stream.wait_readable()?,
            }
        }
    }
}

impl<S: Spawner> io::Write for ConsoleInput<S> {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the terminal's input is not written to",
        ))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<S: Spawner> brush_core::openfiles::Stream for ConsoleInput<S> {
    fn clone_box(&self) -> Box<dyn brush_core::openfiles::Stream> {
        Box::new(self.clone())
    }

    /// The terminal's input: its echo (`read -s`) goes through the job-control hook to the
    /// run's console job (brush patch 11; [`crate::sumi::control`]).
    fn is_terminal(&self) -> bool {
        true
    }

    #[cfg(unix)]
    fn try_clone_to_owned(&self) -> Result<std::os::fd::OwnedFd, brush_core::Error> {
        Err(io::Error::from(io::ErrorKind::Unsupported).into())
    }

    #[cfg(unix)]
    fn try_borrow_as_fd(&self) -> Result<std::os::fd::BorrowedFd<'_>, brush_core::Error> {
        Err(io::Error::from(io::ErrorKind::Unsupported).into())
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
}
