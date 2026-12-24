//! Fude on Sumi (plan 7e Task 2; consoles spec §13): what the shell needs from Sumi that brush's
//! `sumi` platform branch, which uses `std` only, cannot give it.
//!
//! - **The session** ([`Session::start`]): the handles `logind` started the shell with (spec
//!   §11.2, invariant P2): `tty` (the session connection), `tty:job` and `fd:0`–`fd:2` (the job
//!   the shell is in front as), `job`, `ns`. The number of that job comes as `SUMI_TTY_JOB`
//!   (ruling L12), taken out of the environment before brush reads it, so no child sees it.
//!   Without it the shell opens a job of its own on the session connection (`OPEN_JOB`), puts
//!   it in front and edits on it. A shell started without `tty:job` is a program of another
//!   shell: its `tty` is a connection to the job it runs in, not a session. If it reads its
//!   lines from that job's terminal (**Fude inside Fude**, `fude` or `sudo fude` typed at a
//!   prompt; phase 7.5b spec §5.5), it opens a **sub-session** on the job
//!   (`OPEN_SUBSESSION`), which is to it what the session connection is to a login shell: it
//!   opens its own job there and puts it in front, which takes the keys from the outer line
//!   until the sub-session ends (this shell ends, or the outer session hangs up), and its
//!   pipelines' console jobs are the sub-session's, so Ctrl+C and Ctrl+Z are its own. Refused
//!   a sub-session or a job in it (`BUSY`: the job has a sub-session already, the console's
//!   jobs are all taken), it says so and runs without job control, reading its lines from its
//!   stdin as a script's shell does. Run with `-c` or a script, or with its stdin not the
//!   terminal, it opens nothing and has no terminal of its own. The
//!   user's uid is the kernel's stamp on a message the shell sends itself ([`own_uid`]: no
//!   service asked, so no wait; phase 7.6 spec §5.5.7), handed to brush before the shell is
//!   built (brush patch 18, `set_own_ids`), which makes `UID` and `EUID` shell variables that
//!   are not exported, as bash does. Other accounts (`~bob`) and the user's groups are asked of
//!   `/svc/accounts` too, through brush's accounts seam ([`install_accounts`]; brush patch
//!   16), so accounts made while the system runs are seen. The session's job (`job`) is where
//!   the pipelines' jobs are made, with half its caps (ruling L28). Every program it starts
//!   unnarrowed gets `session` (phase 7.6 spec §5.4): the shell's own if it was given one
//!   (a shell inside a shell), else a `SESSION_RIGHTS` duplicate of its `job`; a narrowed one
//!   gets none (ruling 76-C8 m3). `ps` lists the session through it.
//! - **The editors' terminals.** Fude's own editor ([`editor`], reedline on a thread of its
//!   own; phase 7.5b Task 7) edits on `std`'s terminal, which is the shell's own job
//!   ([`Session::editor`]); brush's `vt` editor, the fallback, on
//!   [`terminal::SessionTerminal`], another connection to the same job and its stdin, closed
//!   when Fude's own editor is the one that reads.
//! - **The reactor** ([`reactor`]): one thread that waits on one port and wakes tokio tasks
//!   (tokio's own I/O driver and timers are Unix's and Windows').
//! - **The launcher** ([`launcher`], [`control`]; plan 7e Task 3): a job per pipeline, the
//!   run's console job in front, Ctrl+C, Ctrl+Z, `fg`, `bg`, `jobs`, files through pumps, over
//!   [`SumiSpawner`]: programs started with `std::process` in the pipelines' jobs, the term
//!   protocol through the reactor. [`install`] makes it brush's job-control hook and the
//!   target of the console's keys and of the hang-up.
//! - `getrandom`'s backend over `random_get` (ruling L2), for brush's `$RANDOM`.

pub mod control;
pub mod editor;
pub mod launcher;
pub mod prelude;
pub mod reactor;
pub mod terminal;

use std::io;
use std::os::sumi::handle::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle};
use std::os::sumi::process::{ChildExt, CommandExt};
use std::os::sumi::startup;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use brush_core::openfiles::OpenFile;
use sumi_abi::{
    JOB_RIGHTS, JobLimits, MSG_MAX_BYTES, MSG_MAX_HANDLES, RANDOM_GET_MAX, STATUS_EXITED, rights,
};
use sumi_proto::accounts::{GroupsOf, GroupsReply, LookupName, LookupUid, UserReply};
use sumi_proto::ctl;
use sumi_proto::header::Header;
use sumi_proto::term::{
    ConnectJob, CurrentModes, EVENT_INTERRUPT, EVENT_QUIT, EVENT_SUSPEND, GetModes, JobOpened,
    Modes, OpenJob, SetForeground, SetModes, TakeInput,
};
use sumi_proto::{NOT_FOUND, OK, Status};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Handle, MsgInfo, SESSION_RIGHTS, SIG_EXITED, SIG_PEER_CLOSED, SIG_READABLE, SIG_WRITABLE,
    WAIT_FOREVER, call, channel_read, channel_write, deadline_after, handle_close,
    handle_duplicate, job_create, job_info, job_kill, job_suspend, job_usage, ns, quota_create,
    stream_create, stream_read, stream_write, wait_one,
};

use terminal::SessionTerminal;

/// The interpreter thread's stack (ruling L8): a `std` thread has 2 MiB by default, too little
/// for brush's deepest call chains. Since phase 7.5b Task 3 a thread's stack is fill-on-touch
/// (invariant T3): a page is taken when the thread first touches it, and stays taken until the
/// thread ends or hands it back (this thread does, once a deep command is over:
/// [`crate::stack`], phase 7.5b Task 9), so 16 MiB costs a session only what a recursion
/// reaches, while it runs. Before, the
/// stack was 1 MiB taken whole at the start (256 frames in every session's start) and held a
/// function recursing 30 deep.
///
/// Two measurements, of two things.
///
/// **The session's frames** (phase 7.5b Task 3, a fude boot: `job_usage` of the session's job
/// at each prompt, with the caps lifted; the session's caps are 12 185 frames and 4 089 446
/// kernel bytes, and the shell's own job is a leaf without caps of its own inside it, so its
/// frames are the session's): a session at its first prompt uses 963 frames; with
/// `f() { f; }` recursing 50 deep it uses 296 more (5.9 a level), 100 deep 590, 200 deep
/// 1 306 (6.5 a level), 400 deep 3 043 (7.6 a level: 11.9 MiB, the session at 4 492
/// frames). That is the session's whole growth, stack and heap together, not the stack's
/// depth.
///
/// **The stack itself** (the final fix wave, the fude and fude-start boots: the thread's
/// stack pointer at its deepest call against its real bounds, `crate::stack::left`): the same
/// 400 levels reach 5 494 KiB below the prompt (13.7 KiB, 3.4 frames, a level) and leave
/// 10.6 MiB of the 16; these pages go back to the system when the command is over. The rest
/// of the 3 043 frames is the shell's heap (the boxed futures of the nested calls, about 690
/// frames, which stay the heap's and the next run uses again) and what else a deep run
/// takes. A level costs more stack the more compound commands lie around the call: 35.9 KiB
/// inside `for`, `if` and `case`, 43.5 KiB with a `while`, locals and an argument too
/// ([`crate::tasks::STACK_HEADROOM`], which is what keeps such a chain off the stack's end).
///
/// Nested
/// command substitutions take about 68 frames a level (two threads, the level's and its pipe's
/// reader, each with its area, the stack pages it touched and its page tables, and the
/// subshell's copy of the shell on the heap) and about 137 KiB of kernel heap a level (the two
/// threads' kernel objects and stacks): 11 levels deep the session was at 1 742 frames and
/// 1 595 840 kernel bytes, 21 deep at 2 402 and 2 998 592, 26 deep at 2 748 and 3 704 064,
/// where the 27th thread was refused (`cannot start: no memory`: the kernel bytes left were
/// under [`crate::tasks::KERNEL_HEADROOM`] beside it). A level took about 0.19 s, a function
/// call level about 7 ms.
pub const INTERPRETER_STACK: usize = 16 << 20;

/// The deepest function calls nest on Sumi, on the interpreter's stack or a task thread's
/// (16 MiB each, fill-on-touch: [`INTERPRETER_STACK`] has the measurements): the largest
/// multiple of 50 measured to leave at least 2 MiB of the session's frames at its deepest.
/// 400 levels of `f() { f; }` take 3 043 of the session's frames (11.9 MiB, stack and heap
/// together), leaving it 7 693, and 5.4 MiB of the stack, leaving that 10.6 MiB. The cost of
/// a level in frames grows with the depth (5.9 at 50, 7.6 at 400). Deeper recursion is an
/// error (`maximum function call depth exceeded`). The fude boot's deepest step (400 levels)
/// takes about 3 s.
///
/// The cap counts calls, so it does not by itself keep a chain off its stack's end: a level
/// whose call lies inside compound commands takes three times the stack of the plain one, and
/// such a chain reaches the end before level 400. That is kept by a check of the thread's
/// own stack at every call ([`crate::tasks::STACK_HEADROOM`], the final review's I-2): a call
/// with under 1 MiB of its stack left is refused (`function call refused: no room left on
/// the stack`), which fails the command and not the shell.
///
/// This bounds one chain of calls, on one thread, not the shell's threads together: what a
/// thread touched stays paid until it is joined (the interpreter's and the background runtime's
/// `fude-jobs` never are: each hands its stack back once a deep command is over and no task
/// is live on it, [`crate::stack`], phase 7.5b Task 9), and each pipeline stage counts from
/// its parent's depth, so several runaway stages at once would pass the session's budget (six
/// do in the fude-start boot; four at the cap were measured to fit). The session's budget is
/// kept by a second check, of its room at every call ([`crate::tasks::CALL_HEADROOM`], review
/// I-1 of Task 3).
pub const FUNCTION_DEPTH_MAX: usize = 400;

/// The environment variable that names the job the shell is in front as (ruling L12).
pub const TTY_JOB_VAR: &str = "SUMI_TTY_JOB";

/// How long a request to a service at start may take.
const ANSWER_NS: u64 = 10_000_000_000;

/// The most pages a narrowed program's view may take from the shell's job (`nsd`'s deposit:
/// a page for a few paths; `nsd`'s own limit for a view, `VIEW_SIZE_MAX`, is 16 pages). A
/// quota is the right to charge, not memory taken.
const VIEW_QUOTA_PAGES: u64 = 16;

/// What the shell started with, set up for brush.
pub struct Session {
    /// The terminal to edit on: none when the shell was started without one (`fude -c`, or as
    /// a program of another shell).
    pub terminal: Option<SessionTerminal>,
    /// The number of the job the shell edits as (its `SET_FOREGROUND` number), if known.
    pub own_job: Option<u32>,
    /// Whether `std`'s terminal (`std::os::sumi::terminal::current()`) is the job the shell
    /// edits as, with its key input: what Fude's own editor edits on (crossterm's Sumi
    /// backend), through a connection of its own beside [`Session::terminal`]'s, so neither
    /// undoes the other's modes (pre-flight A9).
    pub editor: bool,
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
    /// Sets the shell up from its start-up handles and environment; `lines`: it will read
    /// command lines (no `-c`, no script), so started on another shell's line it opens a
    /// sub-session there. Call it first, before any other thread runs (it changes the
    /// environment). Starts the reactor.
    ///
    /// # Errors
    ///
    /// If the reactor cannot start.
    pub fn start(lines: bool) -> io::Result<Session> {
        let own_job = take_tty_job();
        install_accounts();
        // Who the shell runs as, from the kernel (brush patch 18): `UID` and `EUID` are
        // brush's shell variables, never the environment's, so no program inherits them.
        if let Some(uid) = own_uid() {
            brush_core::sys::users::set_own_ids(uid, uid);
        }
        // The session's job, where the pipelines' jobs are made (ruling L28).
        if let Some(job) = startup::take("job")
            && let Ok(caps) = job_info(Handle(job.as_raw_handle()))
        {
            let limits = launcher::pipeline_limits(&caps);
            let _ = SYSTEM.set(System { job, limits });
        } else {
            // Said once, here, and not only by each command that then fails (review of
            // Task 7, m-9): the shell still reads its lines and runs its builtins.
            eprintln!("fude: no job to start programs in: only builtins will run");
        }
        // The session its programs get (phase 7.6 spec §5.4, invariant P2): the one it was
        // given (a shell inside a shell), else a `READ`-only duplicate of its job, the
        // session's job a login shell is given.
        let session = startup::take("session").or_else(|| {
            let job = SYSTEM.get()?;
            handle_duplicate(Handle(job.job.as_raw_handle()), SESSION_RIGHTS)
                .ok()
                .map(owned)
        });
        if let Some(session) = session {
            let _ = SESSION.set(session);
        }
        let reactor = reactor::start()?;
        // Without `tty:job` the shell is a program of another shell: its `tty` is a job
        // connection, not a session, and the shell has no terminal of its own.
        let tty_job = startup::take("tty:job").map(raw);
        let mut session = tty_job.and_then(|_| startup::take("tty")).map(raw);
        // Fude inside Fude: a sub-session on the job this shell runs in, which is its
        // session from here on.
        let nested = tty_job.is_none() && lines;
        if nested {
            session = open_subsession();
        }
        let mut started_in = None;
        let mut editor = false;
        let (terminal, own_job) = match (tty_job, own_job) {
            (Some(job_conn), Some(number)) => match startup::take("fd:0").map(raw) {
                Some(input) => {
                    // The job the shell was started in front as is the one `std` keeps as
                    // the program's terminal, with the job's stdin as its key input when
                    // that is the console's: `job_conn` is a second connection to it.
                    editor = startup::terminal_marks() & 1 != 0;
                    (
                        Some(SessionTerminal::new(owned(job_conn), owned(input))),
                        Some(number),
                    )
                }
                None => {
                    let _ = handle_close(job_conn);
                    (None, Some(number))
                }
            },
            (job_conn, _) => {
                started_in = job_conn.map(owned);
                match session.map(open_own_job) {
                    Some(Ok((terminal, number, edits))) => {
                        editor = edits;
                        (Some(terminal), Some(number))
                    }
                    Some(Err(e)) => {
                        eprintln!("fude: no job of its own on the terminal: {e}");
                        // A sub-session without a job is closed again, so the job this
                        // shell runs in keeps the keys: the shell reads its lines from its
                        // stdin, without job control.
                        if nested && let Some(conn) = session.take() {
                            let _ = handle_close(conn);
                        }
                        (None, None)
                    }
                    None => (None, None),
                }
            }
        };
        // From here on only the reactor reads the session connection.
        if let Some(conn) = session {
            reactor.watch_session(owned(conn))?;
        }
        Ok(Session {
            terminal,
            own_job,
            editor,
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

/// An `&` list's Fude (phase 7.6 Task 5d): the pid of the shell that started it, from
/// [`launcher::SHELL_PID_VAR`], taken out of the environment (the programs the list starts
/// must not see it). Call it first, before any other thread runs, as [`Session::start`].
#[must_use]
pub fn take_shell_pid() -> Option<u32> {
    let value = std::env::var(launcher::SHELL_PID_VAR).ok();
    // SAFETY: called from `main`, before any other thread runs.
    unsafe { std::env::remove_var(launcher::SHELL_PID_VAR) };
    value?.parse().ok().filter(|&n| n != 0)
}

/// An `&` list's Fude (phase 7.6 Task 5d): all that comes on its `list` stream, to its end
/// (the shell's launcher wrote it: [`launcher::Launcher::launch_list`]).
///
/// # Errors
///
/// When it was given no `list`, or it cannot be read or is not UTF-8.
pub fn read_list() -> io::Result<String> {
    use launcher::StreamEnd as _;
    let h = startup::take("list")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no list was given"))?;
    let stream = SumiStream { h, writes: false };
    let mut text = Vec::new();
    let mut buf = vec![0u8; 4096];
    loop {
        match stream.try_read(&mut buf)? {
            Some(0) => break,
            Some(n) => text.extend_from_slice(&buf[..n]),
            None => stream.wait_readable()?,
        }
    }
    String::from_utf8(text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// The descriptors from 3 up the process was started with (`fd:N`, a stream end; `fd:N:file`,
/// a file connection; review of Task 5d, I1, ruling 76-T5d-fds), as open files for brush:
/// every Fude takes them at its start, before anything runs, so an `&` list's Fude given the
/// shell's `exec 3>f` writes there with `>&3`, and a script started with an fd 3 reads it with
/// `read -u 3`. Before, brush on Sumi held 0 to 2 alone (Task 5b's re-review, m12). A stream
/// end is the shell's [`launcher::Given`], handed on to the programs it starts; a file
/// connection is read at an offset of its own, as `std` reads an `fd:0:file`, and not handed
/// on (no starter gives one but for a descriptor 0 to 2 of its own that is one). Only
/// canonical numbers, one name a number, at most [`launcher::FDS_PASSED_MAX`]: the others are
/// taken and closed ([`launcher::given_fd_names`]; final fix wave, T5d re-review).
#[must_use]
pub fn given_fds() -> Vec<(brush_core::ShellFd, OpenFile)> {
    let names = startup::names();
    let (keep, unused) = launcher::given_fd_names(names.iter().map(String::as_str));
    for name in unused {
        // Taken and closed (dropped) at once.
        let _ = startup::take(name);
    }
    let mut fds = Vec::new();
    for (name, n, file) in keep {
        let Some(h) = startup::take(name) else {
            continue;
        };
        let open = if file {
            OpenFile::Stream(Box::new(GivenFile(std::sync::Arc::new(
                std::sync::Mutex::new((h, 0)),
            ))))
        } else {
            // Its rights say which way it goes: a read end may read.
            let writes = match handle_duplicate(Handle(h.as_raw_handle()), rights::READ) {
                Ok(probe) => {
                    let _ = handle_close(probe);
                    false
                }
                Err(_) => true,
            };
            launcher::Given::open_file(SumiStream { h, writes })
        };
        fds.push((n, open));
    }
    fds
}

/// A file connection the process was started with as a descriptor from 3 up ([`given_fds`]):
/// read with the file protocol at an offset its clones share; not written (as `std`'s stdio
/// does not write an `fd:N:file`).
#[derive(Clone)]
struct GivenFile(std::sync::Arc<std::sync::Mutex<(OwnedHandle, u64)>>);

impl io::Read for GivenFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut file = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (conn, offset) = &mut *file;
        let n = sumi_rt::file::read(Handle(conn.as_raw_handle()), *offset, buf, WAIT_FOREVER)
            .map_err(|s| io::Error::other(format!("{}", StatusName(s))))?;
        *offset += n as u64;
        Ok(n)
    }
}

impl io::Write for GivenFile {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "writing to a file connection is not supported yet",
        ))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl brush_core::openfiles::Stream for GivenFile {
    fn clone_box(&self) -> Box<dyn brush_core::openfiles::Stream> {
        Box::new(self.clone())
    }
}

/// This process's uid, as the kernel stamps it on the messages it writes: read from a message
/// it sends itself through a fresh channel, as `sumi-posix`'s `own_identity` does (phase 7.6
/// spec §5.5.7). No service is asked, so a start never waits for one (before, `/svc/accounts`'
/// `ME`, with a 10 s deadline). `None` only without room for a channel. An answer for `$UID`,
/// never a gate: what the shell may do is its handles'.
fn own_uid() -> Option<u32> {
    let (a, b) = sumi_rt::channel_create().ok()?;
    let mut info = MsgInfo::default();
    let read =
        channel_write(a, b"u", &[]).and_then(|()| channel_read(b, &mut [0; 1], &mut [], &mut info));
    let _ = handle_close(a);
    let _ = handle_close(b);
    read.ok().map(|()| info.stamp.uid)
}

/// How long one question of the accounts seam may take: a user's own prompt or a `~name` waits
/// no longer than this for `accountd`.
const ACCOUNTS_NS: u64 = 2_000_000_000;

/// Gives brush's `users` the accounts service (brush patch 16, pre-flight A15: brush speaks no
/// Sumi protocol, so the embedder installs the lookup): a user by name (`LOOKUP_NAME`) or uid
/// (`LOOKUP_UID`) and the groups of a user (`GROUPS_OF`), each on a connection of its own to
/// `/svc/accounts`, opened for the question and closed after (brush asks from any thread).
/// `NOT_FOUND` is [`Answer::Missing`]; any other failure is no answer, and brush reads
/// `/boot/etc` as it did before. Called from [`Session::start`], before the interpreter runs.
fn install_accounts() {
    use brush_core::sys::accounts::{Answer, Query, User, set_accounts};
    set_accounts(|query| {
        let reply = match query {
            Query::UserByName(name) => accounts_call(|b| LookupName { name }.encode(b)),
            Query::UserByUid(uid) => accounts_call(|b| LookupUid { uid }.encode(b)),
            Query::GroupsOf(uid) => accounts_call(|b| GroupsOf { uid }.encode(b)),
        };
        let reply = match reply {
            Ok(Some(reply)) => reply,
            Ok(None) => return Some(Answer::Missing),
            Err(_) => return None,
        };
        match query {
            Query::GroupsOf(_) => GroupsReply::decode(&reply)
                .ok()
                .map(|r| Answer::Groups(r.gids)),
            _ => UserReply::decode(&reply).ok().map(|r| {
                Answer::User(User {
                    name: r.user.name.to_owned(),
                    uid: r.user.uid,
                    gid: r.user.gid,
                    home: r.user.home.to_owned(),
                    shell: r.user.shell.to_owned(),
                })
            }),
        }
    });
}

/// One request on a new connection to `/svc/accounts`: the reply (`Some`), `NOT_FOUND` (`None`),
/// or why it could not be asked.
fn accounts_call(
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
) -> io::Result<Option<Vec<u8>>> {
    let mut request = encoded(encode)?;
    let view = ns::root().ok_or_else(|| io::Error::other("no namespace"))?;
    let opened = ns::open(view, "/svc/accounts", 0, deadline_after(ACCOUNTS_NS));
    let _ = handle_close(view);
    let (conn, _) = opened.map_err(|s| io::Error::other(StatusName(s).to_string()))?;
    // The reply is a user's fields or a group list: past `ask`'s 512 bytes.
    let mut reply = vec![0u8; MSG_MAX_BYTES];
    let called = call(
        conn,
        &mut request,
        &[],
        &mut reply,
        &mut [],
        deadline_after(ACCOUNTS_NS),
    );
    let _ = handle_close(conn);
    let info = called.map_err(|e| io::Error::other(format!("{e:?}")))?;
    reply.truncate((info.bytes as usize).min(reply.len()));
    match status_of(&reply) {
        OK => Ok(Some(reply)),
        NOT_FOUND => Ok(None),
        s => Err(io::Error::other(StatusName(s).to_string())),
    }
}

/// A sub-session on the job this shell runs in (`OPEN_SUBSESSION` on the job connection `std`
/// keeps), if that job's terminal is where the shell's stdin comes from: its connection, which
/// the shell uses as a login shell uses its session's. `None` without such a terminal, and,
/// with a word on stderr, if the console refuses one (`BUSY`).
fn open_subsession() -> Option<Handle> {
    if startup::terminal_marks() & 1 == 0 {
        return None;
    }
    let terminal = std::os::sumi::terminal::current()?;
    match terminal.open_subsession() {
        Ok(conn) => Some(raw(conn)),
        Err(e) => {
            eprintln!("fude: no job control here: {e}");
            None
        }
    }
}

/// Makes job `job` of `session`, whose stdin's read end is `stdin`, the program's terminal for
/// `std` (`terminal::set_current`), through a second connection to it (`CONNECT_JOB`) and a
/// duplicate of `stdin`: what Fude's own editor edits on, beside the first connection, brush's
/// editor's (pre-flight A9). Whether it did (the console may refuse the connection).
fn set_editor_terminal(session: Handle, job: u32, stdin: Handle) -> bool {
    let Ok(mut request) = encoded(|b| ConnectJob { job }.encode(b)) else {
        return false;
    };
    let mut handles = [Handle(0); 1];
    let Ok((reply, count)) = ask(session, &mut request, &mut handles) else {
        return false;
    };
    if status_of(&reply) != OK || count != 1 {
        if count == 1 {
            let _ = handle_close(handles[0]);
        }
        return false;
    }
    let [conn] = handles;
    let Ok(input) = handle_duplicate(stdin, READ_END) else {
        let _ = handle_close(conn);
        return false;
    };
    std::os::sumi::terminal::set_current(std::os::sumi::terminal::Terminal::from_handles(
        owned(conn),
        owned(input),
    ));
    true
}

/// Opens a job of the shell's own on the session connection `session` (`OPEN_JOB`) and puts it
/// in front (ruling L12's fallback; a sub-session's connection for a shell inside a shell): its
/// terminal, its number, and whether it is `std`'s terminal too, for Fude's own editor
/// ([`set_editor_terminal`]). The job's stdout and stderr are closed (the shell writes to its
/// own `fd:1` and `fd:2`, shown while in the background).
fn open_own_job(session: Handle) -> io::Result<(SessionTerminal, u32, bool)> {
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
    // Its own from here: closed (and with it the job) if it is not put in front.
    let terminal = SessionTerminal::new(owned(job_conn), owned(stdin));
    let mut request = encoded(|b| SetForeground { job: opened.job }.encode(b))?;
    let (reply, _) = ask(session, &mut request, &mut [])?;
    match status_of(&reply) {
        OK => {
            let edits = set_editor_terminal(session, opened.job, stdin);
            Ok((terminal, opened.job, edits))
        }
        s => Err(io::Error::other(format!(
            "SetForeground answered {}",
            StatusName(s)
        ))),
    }
}

/// The session's job and the pipelines' caps (ruling L28), set by [`Session::start`].
struct System {
    /// The session's job (`job`, with `JOB_RIGHTS`): pipelines' jobs are made below it.
    job: OwnedHandle,
    /// Half the session's frames and kernel bytes, no reserve.
    limits: JobLimits,
}

static SYSTEM: OnceLock<System> = OnceLock::new();

/// What the shell gives every program it starts unnarrowed as `session` (phase 7.6 spec §5.4,
/// invariant P2), set by [`Session::start`]: a handle on the login session's job with
/// `SESSION_RIGHTS` (list, describe, hand on). `ps` lists the session through it.
static SESSION: OnceLock<OwnedHandle> = OnceLock::new();

/// Only the immediate shell is given a launch channel. Each ordinary child
/// gets a distinct request channel. The broker binds it to the process
/// returned by spawn. A stopped desktop must never prevent a text command.
fn direct_child(command: &mut Command) -> Option<(std::sync::Arc<OwnedHandle>, OwnedHandle)> {
    use std::sync::{Arc, Mutex};
    static DIRECT: OnceLock<Option<Arc<OwnedHandle>>> = OnceLock::new();
    static CONTROL: OnceLock<Option<OwnedHandle>> = OnceLock::new();
    static ACTIVE: Mutex<Option<Arc<OwnedHandle>>> = Mutex::new(None);
    let desktop = if let Some(h) = DIRECT.get_or_init(|| startup::take("direct-issuer").map(Arc::new)) {
        h.clone()
    } else {
        let control = CONTROL.get_or_init(|| startup::take("desktop-link")).as_ref()?;
        let mut active = ACTIVE.lock().ok()?;
        // Only logind can send here. Consume queued approvals without
        // ever waiting on the graphical session during console startup.
        let mut bytes = [0; 4];
        let mut ends = [Handle(0)];
        let mut info = MsgInfo::default();
        while channel_read(Handle(control.as_raw_handle()), &mut bytes, &mut ends, &mut info).is_ok() {
            let end = (info.handles == 1).then(|| owned(ends[0]));
            *active = end.filter(|_| info.bytes == 4 && bytes == *b"DL01").map(Arc::new);
        }
        if wait_one(Handle(active.as_ref()?.as_raw_handle()), SIG_PEER_CLOSED, 0).is_ok() {
            *active = None;
        }
        active.clone()?
    };
    let (a, b) = sumi_rt::channel_create().ok()?;
    command.handle("direct", owned(b));
    Some((desktop, owned(a)))
}

/// The channel to appd that Suzuri gave this shell, until appd closes it. The first call takes
/// it. The shell can only offer a program on it, and gets no answer.
fn issuer() -> Option<&'static OwnedHandle> {
    static CHANNEL: OnceLock<Option<OwnedHandle>> = OnceLock::new();
    let channel = CHANNEL
        .get_or_init(|| startup::take("app-issuer"))
        .as_ref()?;
    let closed = wait_one(Handle(channel.as_raw_handle()), SIG_PEER_CLOSED, 0).is_ok();
    (!closed).then_some(channel)
}

/// For `open`, `tell` and `security` alone ([`crate::desktop::wants_apps`]): a channel of the
/// program's own to appd. The shell keeps its own channel, `app-issuer`, on which it offers the
/// other end once the program runs. None if this shell was not started by Suzuri, or if appd
/// closed the channel. Then the program starts without `apps`, and says so itself.
fn apps_child(command: &mut Command) -> Option<(&'static OwnedHandle, OwnedHandle)> {
    let issuer = issuer()?;
    let (a, b) = sumi_rt::channel_create().ok()?;
    command.handle(sumi_proto::app::tool::HANDLE, owned(b));
    Some((issuer, owned(a)))
}

/// Sends `offer`, the message that names `child`, with `channel` and a wait-only handle on the
/// process. If that fails, the program finds its channel closed. It never waits, and never stops
/// the program.
fn offer_channel(to: Handle, offer: &[u8], channel: OwnedHandle, child: &std::process::Child) {
    let Ok(wait) = handle_duplicate(Handle(child.process()), rights::WAIT | rights::TRANSFER) else {
        return;
    };
    let process = owned(wait);
    if channel_write(to, offer, &[Handle(channel.as_raw_handle()), wait]).is_ok() {
        let _ = channel.into_raw_handle();
        let _ = process.into_raw_handle();
    }
}

/// A duplicate of [`SESSION`] for one start, if the shell has one.
fn session_for_a_launch() -> io::Result<Option<OwnedHandle>> {
    let Some(session) = SESSION.get() else {
        return Ok(None);
    };
    handle_duplicate(Handle(session.as_raw_handle()), SESSION_RIGHTS)
        .map(|h| Some(owned(h)))
        .map_err(io_error)
}

/// What the session has left (its caps in force less its use), if the shell has its job.
pub fn room() -> Option<crate::tasks::Room> {
    let job = Handle(SYSTEM.get()?.job.as_raw_handle());
    let caps = job_info(job).ok()?;
    let used = job_usage(job).ok()?;
    Some(crate::tasks::Room {
        frames: caps.frames.saturating_sub(used.frames),
        kernel_bytes: caps.kernel_bytes.saturating_sub(used.kernel_bytes),
    })
}

/// The shell variable that reads as the memory the session is charged at that moment, in
/// KiB: `$FUDE_SESSION_KIB` ([`session_kib_variable`]).
pub const SESSION_KIB_VAR: &str = "FUDE_SESSION_KIB";

/// The value of [`SESSION_KIB_VAR`]: computed each time it is read, the frames the session's
/// job is charged (the shell's own memory and everything it runs) times 4, in decimal; empty
/// if the shell has no job to ask. Read-only. It is how a person, and the `fude-start` boot,
/// can see that a deep run's stack went back to the system once the run was over
/// ([`crate::stack`], phase 7.5b Task 9).
#[must_use]
pub fn session_kib_variable() -> brush_core::ShellVariable {
    let mut variable = brush_core::ShellVariable::new(brush_core::ShellValue::Dynamic {
        getter: |_| {
            let kib = SYSTEM
                .get()
                .and_then(|system| job_usage(Handle(system.job.as_raw_handle())).ok())
                .map(|used| (used.frames * 4).to_string());
            brush_core::ShellValue::String(kib.unwrap_or_default())
        },
        setter: |_| (),
    });
    variable.set_readonly();
    variable
}

/// Which of the shell's own `fd:0`–`fd:2` are terminals (phase 7.5b, invariant P7): the marks
/// its starter gave, as `std` keeps them (none without a connection to a console job).
#[must_use]
pub fn own_terminal() -> u8 {
    startup::terminal_marks()
}

/// The launcher, once [`install`] has run: for [`kill`].
static LAUNCHER: OnceLock<SumiLauncher> = OnceLock::new();

/// Fude's launcher on Sumi.
pub type SumiLauncher = launcher::Launcher<SumiSpawner>;

/// Makes `launcher` the shell's: brush's job-control hook, the target of the console's keys
/// (on a thread of their own: a key's work asks the console, whose replies the reactor reads)
/// and of the hang-up.
///
/// # Errors
///
/// If the keys' thread cannot start (the hang-up is still the launcher's).
pub fn install(launcher: &SumiLauncher) -> io::Result<()> {
    let _ = LAUNCHER.set(launcher.clone());
    brush_core::jobcontrol::set_job_control(launcher.control());
    let Some(reactor) = reactor::get() else {
        return Ok(());
    };
    let (tx, rx) = std::sync::mpsc::channel();
    // The hang-up first, so it kills the pipelines' jobs even if the keys' thread cannot
    // start (final review item 9); keys sent meanwhile wait in the channel.
    let hung_up = launcher.clone();
    reactor.on_events(tx, Box::new(move || hung_up.hang_up()));
    let keys = launcher.clone();
    std::thread::Builder::new()
        .name("fude-keys".into())
        .stack_size(KEYS_STACK)
        .spawn(move || {
            while let Ok(kind) = rx.recv() {
                let key = match kind {
                    EVENT_INTERRUPT => launcher::Key::Interrupt,
                    EVENT_SUSPEND => launcher::Key::Suspend,
                    EVENT_QUIT => launcher::Key::Quit,
                    _ => continue,
                };
                keys.key(key);
            }
        })?;
    Ok(())
}

/// The keys' thread's stack.
const KEYS_STACK: usize = 256 * 1024;

/// Ends the process `pid` the launcher started, if it still runs (a peek cut short).
pub fn kill(pid: i32) {
    if let Some(launcher) = LAUNCHER.get() {
        launcher.kill_process(pid);
    }
}

/// A handle the spawner owns (a job, a suspend token, a job connection), closed when dropped.
pub struct Owned(OwnedHandle);

impl Owned {
    fn raw(&self) -> Handle {
        Handle(self.0.as_raw_handle())
    }
}

/// The rights of a stream's read end and of its write end (as `consoled`'s and a pipe's).
const READ_END: u32 = rights::READ | rights::WAIT | rights::DUPLICATE | rights::TRANSFER;
const WRITE_END: u32 = rights::WRITE | rights::WAIT | rights::DUPLICATE | rights::TRANSFER;

/// One end of a Sumi stream, one way.
pub struct SumiStream {
    h: OwnedHandle,
    writes: bool,
}

impl SumiStream {
    fn raw(&self) -> Handle {
        Handle(self.h.as_raw_handle())
    }

    /// `h` narrowed to one way (`h` is closed).
    fn narrowed(h: Handle, writes: bool) -> io::Result<Self> {
        let rights = if writes { WRITE_END } else { READ_END };
        let one_way = handle_duplicate(h, rights);
        let _ = handle_close(h);
        Ok(Self {
            h: owned(one_way.map_err(io_error)?),
            writes,
        })
    }
}

fn io_error(e: sumi_rt::Error) -> io::Error {
    io::Error::other(format!("{e:?}"))
}

impl launcher::StreamEnd for SumiStream {
    fn duplicate(&self) -> io::Result<Self> {
        let rights = if self.writes { WRITE_END } else { READ_END };
        Ok(Self {
            h: owned(handle_duplicate(self.raw(), rights).map_err(io_error)?),
            writes: self.writes,
        })
    }

    fn try_read(&self, buf: &mut [u8]) -> io::Result<Option<usize>> {
        match stream_read(self.raw(), buf) {
            Ok(n) => Ok(Some(n)),
            Err(sumi_rt::Error::ShouldWait) => Ok(None),
            Err(sumi_rt::Error::PeerClosed) => Ok(Some(0)),
            Err(e) => Err(io_error(e)),
        }
    }

    fn wait_readable(&self) -> io::Result<()> {
        wait_one(self.raw(), SIG_READABLE | SIG_PEER_CLOSED, WAIT_FOREVER)
            .map(drop)
            .map_err(io_error)
    }

    fn write_all(&self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            match stream_write(self.raw(), bytes) {
                Ok(n) => bytes = &bytes[n..],
                Err(sumi_rt::Error::ShouldWait) => {
                    wait_one(self.raw(), SIG_WRITABLE | SIG_PEER_CLOSED, WAIT_FOREVER)
                        .map_err(io_error)?;
                }
                Err(sumi_rt::Error::PeerClosed) => return Err(io::ErrorKind::BrokenPipe.into()),
                Err(e) => return Err(io_error(e)),
            }
        }
        Ok(())
    }
}

/// The launcher's end of a process's `ctl` (spec §12.4), and its process handle.
pub struct SumiCtl {
    ctl: OwnedHandle,
    process: OwnedHandle,
    handles_interrupts: bool,
}

impl launcher::ChildCtl for SumiCtl {
    fn handles_interrupts(&mut self) -> bool {
        if self.handles_interrupts {
            return true;
        }
        // What the process sent so far: `HandlesInterrupts` once, at its start. Anything else
        // (untrusted bytes, handles) is let go.
        let ctl = Handle(self.ctl.as_raw_handle());
        let mut buf = [0u8; 64];
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        for _ in 0..CTL_READS {
            let mut info = MsgInfo::default();
            match channel_read(ctl, &mut buf, &mut handles, &mut info) {
                Ok(()) => {
                    for &h in &handles[..(info.handles as usize).min(MSG_MAX_HANDLES)] {
                        let _ = handle_close(h);
                    }
                    let len = (info.bytes as usize).min(buf.len());
                    if ctl::Message::decode(&buf[..len]) == Ok(ctl::Message::HandlesInterrupts) {
                        self.handles_interrupts = true;
                    }
                }
                // Too large for any `ctl` message: read into a buffer of its size, let go.
                Err(sumi_rt::Error::Invalid) => {
                    let mut big = vec![0u8; (info.bytes as usize).min(MSG_MAX_BYTES)];
                    let mut again = MsgInfo::default();
                    if channel_read(ctl, &mut big, &mut handles, &mut again).is_err() {
                        break;
                    }
                    for &h in &handles[..(again.handles as usize).min(MSG_MAX_HANDLES)] {
                        let _ = handle_close(h);
                    }
                }
                Err(_) => break,
            }
        }
        self.handles_interrupts
    }

    fn interrupt(&mut self) -> io::Result<()> {
        let mut msg = [0u8; sumi_proto::HEADER_LEN];
        let n = ctl::Message::Interrupt
            .encode(&mut msg)
            .map_err(|s| io::Error::other(format!("{}", StatusName(s))))?;
        channel_write(Handle(self.ctl.as_raw_handle()), &msg[..n], &[]).map_err(io_error)
    }

    fn kill(&self) {
        let _ = sumi_rt::process_kill(Handle(self.process.as_raw_handle()));
    }
}

/// At most this many messages are read from a `ctl` at a time (a process sends one).
const CTL_READS: usize = 16;

/// Sumi's side of the launcher: `std::process` in the pipelines' jobs, the console's term
/// protocol through the reactor, the kernel's jobs, streams and suspend tokens.
#[derive(Clone, Copy, Default)]
pub struct SumiSpawner;

/// `request` on the session connection, through the reactor: the reply and its handles.
fn session_call(
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
) -> io::Result<(Vec<u8>, Vec<OwnedHandle>)> {
    let reactor = reactor::get().ok_or_else(|| io::Error::other("the reactor is not running"))?;
    let mut request = encoded(encode)?;
    reactor.session_call(&mut request, ANSWER_NS)
}

/// `request` on a job connection: the reply's bytes.
fn job_call(
    conn: &Owned,
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
) -> io::Result<Vec<u8>> {
    let mut request = encoded(encode)?;
    ask(conn.raw(), &mut request, &mut []).map(|(reply, _)| reply)
}

fn refused(what: &str, reply: &[u8]) -> io::Error {
    io::Error::other(format!("{what} answered {}", StatusName(status_of(reply))))
}

impl launcher::Spawner for SumiSpawner {
    type Job = Owned;
    type Stream = SumiStream;
    type Conn = Owned;
    type Token = Owned;
    type Modes = Modes;
    type Ctl = SumiCtl;
    type View = Owned;

    fn names_in(&self, dir: &str) -> io::Result<Vec<String>> {
        let said = |s| io::Error::other(format!("nsd answered {} for {dir}", StatusName(s)));
        let view = ns::root().ok_or_else(|| io::Error::other("the shell has no namespace"))?;
        let deadline = deadline_after(ANSWER_NS);
        let opened = ns::open(view, dir, 0, deadline);
        let _ = handle_close(view);
        let (conn, _) = opened.map_err(said)?;
        let entries = ns::read_dir(conn, deadline);
        let _ = handle_close(conn);
        Ok(entries
            .map_err(said)?
            .into_iter()
            .map(|(name, _)| name)
            .collect())
    }

    fn derive_view(&self, keep: &[String]) -> io::Result<Owned> {
        let view = ns::root().ok_or_else(|| io::Error::other("the shell has no namespace"))?;
        let quota = match quota_create(VIEW_QUOTA_PAGES) {
            Ok(quota) => quota,
            Err(e) => {
                let _ = handle_close(view);
                return Err(io_error(e));
            }
        };
        let keep: Vec<&str> = keep.iter().map(String::as_str).collect();
        // `quota` is given away whatever happens; the shell's own connection is closed here.
        let derived = ns::derive(view, &keep, &[], quota, deadline_after(ANSWER_NS));
        let _ = handle_close(view);
        derived
            .map(|h| Owned(owned(h)))
            .map_err(|s| io::Error::other(format!("nsd answered {}", StatusName(s))))
    }

    fn create_job(&self) -> io::Result<Owned> {
        let system = SYSTEM
            .get()
            .ok_or_else(|| io::Error::other("no job to start programs in"))?;
        let parent = Handle(system.job.as_raw_handle());
        job_create(parent, &system.limits, 0)
            .map(|h| Owned(owned(h)))
            .map_err(|e| io::Error::other(format!("a job for the pipeline: {e:?}")))
    }

    fn open_job(&self) -> io::Result<launcher::Console<Self>> {
        let (reply, handles) = session_call(|b| OpenJob.encode(b))?;
        let opened = JobOpened::decode(&reply).map_err(|_| refused("OpenJob", &reply))?;
        let [stdin, _stdout, _stderr, conn]: [OwnedHandle; JobOpened::HANDLES] = handles
            .try_into()
            .map_err(|_| io::Error::other("OpenJob gave too few handles"))?;
        Ok(launcher::Console::new(
            opened.job,
            SumiStream {
                h: stdin,
                writes: false,
            },
            Owned(conn),
        ))
    }

    fn take_input(&self, conn: &Owned) -> io::Result<SumiStream> {
        let mut request = encoded(|b| TakeInput.encode(b))?;
        let mut handles = [Handle(0); TakeInput::REPLY_HANDLES];
        let (reply, got) = ask(conn.raw(), &mut request, &mut handles)?;
        let got = got.min(handles.len());
        match (status_of(&reply), got) {
            (OK, 1) => Ok(SumiStream {
                h: owned(handles[0]),
                writes: false,
            }),
            _ => {
                for &h in &handles[..got] {
                    let _ = handle_close(h);
                }
                Err(refused("TakeInput", &reply))
            }
        }
    }

    fn connect_job(&self, number: u32) -> io::Result<Owned> {
        let (reply, handles) = session_call(|b| ConnectJob { job: number }.encode(b))?;
        match (status_of(&reply), <[OwnedHandle; 1]>::try_from(handles)) {
            (OK, Ok([conn])) => Ok(Owned(conn)),
            (OK, Err(_)) => Err(io::Error::other("ConnectJob gave no handle")),
            _ => Err(refused("ConnectJob", &reply)),
        }
    }

    fn stream_pair(&self) -> io::Result<(SumiStream, SumiStream)> {
        let (a, b) = stream_create().map_err(io_error)?;
        let writer = SumiStream::narrowed(a, true).inspect_err(|_| {
            let _ = handle_close(b);
        })?;
        let reader = SumiStream::narrowed(b, false)?;
        Ok((writer, reader))
    }

    fn spawn(
        &self,
        job: &Owned,
        launch: launcher::Launch<Self>,
    ) -> io::Result<launcher::Spawned<SumiCtl>> {
        let reactor =
            reactor::get().ok_or_else(|| io::Error::other("the reactor is not running"))?;
        let duplicate_job = || {
            handle_duplicate(job.raw(), JOB_RIGHTS)
                .map(owned)
                .map_err(io_error)
        };
        let mut command = Command::new(&launch.program);
        command
            .args(&launch.args)
            .env_clear()
            .envs(launch.env.iter().map(|(k, v)| (k, v)))
            .current_dir(&launch.cwd)
            // The pipeline's job, to start in and (as `job`) to start programs in.
            .job(duplicate_job()?)
            .handle("job", duplicate_job()?);
        let [stdin, stdout, stderr] = launch.fds;
        let (given_stdin, stream_in) = stdio(stdin)?;
        let (given_stdout, stream_out) = stdio(stdout)?;
        let (given_stderr, stream_err) = stdio(stderr)?;
        command
            .stdin(given_stdin)
            .stdout(given_stdout)
            .stderr(given_stderr);
        for (name, stream) in [
            ("fd:0", stream_in),
            ("fd:1", stream_out),
            ("fd:2", stream_err),
        ] {
            if let Some(stream) = stream {
                command.handle(name, stream);
            }
        }
        // Its descriptors from 3 up (phase 7.6 spec §5.5.4), each by name: a stream as `fd:N`
        // (a file's comes through its pump, ruling L10), or one of the shell's own streams as
        // it has it.
        for (n, given) in launch.more_fds {
            if let Some((file, handle)) = more_handle(given)? {
                let name = if file {
                    format!("fd:{n}:file")
                } else {
                    format!("fd:{n}")
                };
                command.handle(&name, handle);
            }
        }
        if let Some(tty) = launch.tty {
            command.handle("tty", tty.0);
        }
        // Which of its streams are the console's (phase 7.5b, invariant P7). A stage of an
        // interactive shell is marked only with its run's `tty` (`stage_terminal`: never a
        // background one, which `std` would else connect to the shell's own job, in front at
        // every prompt); a script shell's marks with no `tty` make `std` connect it to the
        // script's own terminal.
        command.terminal(launch.terminal);
        // Narrowed (plan 7e Task 4): its own view, in place of a connection to the shell's.
        if let Some(view) = launch.ns {
            command.handle("ns", view.0);
        }
        // The session (phase 7.6 spec §5.4): the shell's, unless narrowed (ruling 76-C8 m3);
        // always named, so `std` never passes one on by its own default.
        command.session(if launch.session {
            session_for_a_launch()?
        } else {
            None
        });
        // An `&` list's Fude (phase 7.6 Task 5d): its prelude and its list come on `list`.
        if let Some(list) = launch.list {
            command.handle("list", list.h);
        }
        // Never widen a narrowed launch. The child never gets the issuer.
        let direct = if launch.session { direct_child(&mut command) } else { None };
        let apps = if crate::desktop::wants_apps(&launch.program, launch.session) {
            apps_child(&mut command)
        } else {
            None
        };
        // A failed spawn consumes the handles (`std` 7b follow-up); it is not tried again.
        let child = command.spawn()?;
        let pid = u64::from(child.id());
        if let Some((desktop, channel)) = direct {
            let offer = sumi_proto::window::direct::Offer(pid).encode();
            offer_channel(Handle(desktop.as_raw_handle()), &offer, channel, &child);
        }
        if let Some((issuer, channel)) = apps {
            let offer = sumi_proto::app::tool::Offer(pid).encode();
            offer_channel(Handle(issuer.as_raw_handle()), &offer, channel, &child);
        }
        let pid = i32::try_from(child.id()).map_err(|_| io::Error::other("a pid past i32"))?;
        let (process, ctl) = child.into_handles();
        let killer = owned(
            handle_duplicate(Handle(process.as_raw_handle()), rights::MANAGE).map_err(io_error)?,
        );
        // Without a watch its end could not be told from its running: it is ended now (the
        // launcher then kills its pipeline's job).
        let ended = match reactor.watch(Handle(process.as_raw_handle()), SIG_EXITED) {
            Ok(ended) => ended,
            Err(e) => {
                let _ = sumi_rt::process_kill(Handle(process.as_raw_handle()));
                return Err(e);
            }
        };
        let exit = Box::pin(async move {
            ended.await;
            let status = sumi_rt::process_status(Handle(process.as_raw_handle()));
            drop(process);
            match status {
                Ok(s) if s.state == STATUS_EXITED => {
                    launcher::Exit::Code(i32::try_from(s.code).unwrap_or(1))
                }
                _ => launcher::Exit::Killed,
            }
        });
        Ok(launcher::Spawned {
            pid,
            ctl: SumiCtl {
                ctl,
                process: killer,
                handles_interrupts: false,
            },
            exit,
        })
    }

    fn kill_job(&self, job: &Owned) {
        let _ = job_kill(job.raw());
    }

    fn suspend(&self, job: &Owned) -> io::Result<Owned> {
        job_suspend(job.raw())
            .map(|h| Owned(owned(h)))
            .map_err(io_error)
    }

    fn set_foreground(&self, number: u32) -> io::Result<()> {
        let (reply, _) = session_call(|b| SetForeground { job: number }.encode(b))?;
        match status_of(&reply) {
            OK => Ok(()),
            _ => Err(refused("SetForeground", &reply)),
        }
    }

    fn get_modes(&self, conn: &Owned) -> io::Result<Modes> {
        let reply = job_call(conn, |b| GetModes.encode(b))?;
        CurrentModes::decode(&reply)
            .map(|m| m.modes)
            .map_err(|_| refused("GetModes", &reply))
    }

    fn set_modes(&self, conn: &Owned, modes: Modes) -> io::Result<()> {
        let reply = job_call(conn, |b| SetModes { modes }.encode(b))?;
        match status_of(&reply) {
            OK => Ok(()),
            _ => Err(refused("SetModes", &reply)),
        }
    }

    fn echo(&self, conn: &Owned) -> io::Result<bool> {
        Ok(self.get_modes(conn)?.echo)
    }

    fn set_echo(&self, conn: &Owned, on: bool) -> io::Result<()> {
        let modes = self.get_modes(conn)?;
        if modes.echo == on {
            return Ok(());
        }
        self.set_modes(conn, Modes { echo: on, ..modes })
    }
}

/// What a process gets as a standard stream: its `Stdio`, and a stream end to give as `fd:N`
/// in its place (the `Stdio` is null then).
fn stdio(given: launcher::Fd<SumiSpawner>) -> io::Result<(Stdio, Option<OwnedHandle>)> {
    Ok(match given {
        launcher::Fd::Null => (Stdio::null(), None),
        launcher::Fd::Shell(0) => (Stdio::inherit(), None),
        launcher::Fd::Shell(1) => (Stdio::from(std::io::stdout()), None),
        launcher::Fd::Shell(_) => (Stdio::from(std::io::stderr()), None),
        launcher::Fd::Pipe(OpenFile::PipeReader(r)) => (Stdio::from(r.try_clone()?), None),
        launcher::Fd::Pipe(OpenFile::PipeWriter(w)) => (Stdio::from(w.try_clone()?), None),
        launcher::Fd::Pipe(_) => (Stdio::null(), None),
        launcher::Fd::Console(stream) | launcher::Fd::Stream(stream) => {
            (Stdio::null(), Some(stream.h))
        }
    })
}

/// What a process gets as a descriptor from 3 up (phase 7.6 spec §5.5.4): a handle to give it
/// by name, and whether it is a file connection (`fd:N:file`; only one of the shell's own
/// streams that is one, as `Stdio::from` gives it for 0 to 2: a file the shell opened comes
/// through its pump). `None` for nothing.
fn more_handle(given: launcher::Fd<SumiSpawner>) -> io::Result<Option<(bool, OwnedHandle)>> {
    let duplicate = |h: u64, rights: u32| {
        handle_duplicate(Handle(h), rights)
            .map(owned)
            .map_err(io_error)
    };
    Ok(match given {
        launcher::Fd::Null => None,
        launcher::Fd::Shell(n) => {
            // `std` keeps its own `fd:0`-`fd:2`: `take` gives a duplicate.
            let stream = startup::take(&format!("fd:{n}")).map(|h| (false, h));
            stream.or_else(|| startup::take(&format!("fd:{n}:file")).map(|h| (true, h)))
        }
        launcher::Fd::Pipe(OpenFile::PipeReader(r)) => {
            Some((false, duplicate(r.as_raw_handle(), READ_END)?))
        }
        launcher::Fd::Pipe(OpenFile::PipeWriter(w)) => {
            Some((false, duplicate(w.as_raw_handle(), WRITE_END)?))
        }
        launcher::Fd::Pipe(_) => None,
        launcher::Fd::Console(stream) | launcher::Fd::Stream(stream) => Some((false, stream.h)),
    })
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
