//! `std::process` (consoles spec §11.2, §15.3; plan 7b Task 6): starting a program with
//! `spawn` and its start-up message, waiting for it with `SIG_EXITED` and `process_status`.
//!
//! `Command::spawn`:
//! 1. **The program.** A name with a `/` is a path, resolved against the working directory;
//!    any other name is looked for in each entry of `PATH` (the command's environment's, as
//!    the child will see it), in order. Its file is asked for as it is (`GetSlice`: a file
//!    of the system image, whose code and read-only data the kernel then maps into the child
//!    in place, shared with every other program started from it); a server that does not
//!    share its files answers `Unsupported`, and a **snapshot** is asked for (`GetSnapshot`,
//!    phase 7.8: `ramfsd`, for a file of `/tmp` or a home whose execute bit this process has;
//!    a frozen copy of the file as it is now, paid for from a quota of its size made from this
//!    process's own job; its code and read-only data are mapped into the child in place, as
//!    the image's, so the snapshot stays charged here while the child runs, and this process
//!    closes its handle once the child is started). `PermissionDenied` there ends the start:
//!    `<program>: permission denied`, and nothing else is tried. A server that makes no
//!    snapshots answers `Unsupported` again, and the file is fetched as a copy with `GetVmo`
//!    (`/boot`: paid for from a quota of its size, frozen by `/boot`'s server, since `spawn`
//!    runs only code; handed to `spawn` without `MAP`, phase 7.8 Task 4), every byte of which
//!    the kernel copies again. An empty file has no object: refused as the kernel refuses a
//!    file too short to be a program.
//!    **Its run-time linker** (phase 7.7; invariant B15). A file that names one (a
//!    `PT_INTERP` header: a C program linked against the shared C library) is started with
//!    it: `sumi_abi::INTERP_PATH`, the one linker Sumi has, opened through this process's own
//!    view and asked for with `GetSlice` alone, goes to `spawn` as its second object. Any
//!    other name is refused here (`<program>: its run-time linker is <path>; Sumi has only
//!    /sys/lib/ld-musl-x86_64.so.1`): the kernel reads no path, so what a file names is this
//!    code's to check.
//! 2. **The job.** The child starts in the job `CommandExt::job` gave, else in the process's
//!    own `job` (the start-up handle of a program that may start programs, spec §11.2); without
//!    either it is `Unsupported`. It runs as this process's user, or as the one
//!    `CommandExt::identity` gave (through the identity authority, plan 7d ruling K17).
//! 3. **Its handles**, by name: `ns`, a **fresh** connection to the root of this process's view
//!    (`Open("", 0)`, never a duplicate of its own: invariant P2), if this process has a
//!    namespace and `CommandExt::handle` gave no `ns` of its own; `fd:0`–`fd:2` as each `Stdio`
//!    says (below); `ctl`, a new channel whose other end the `Child` keeps
//!    (`std::os::sumi::process::ChildExt::ctl`, spec §12.4); the extra handles
//!    `CommandExt::handle` gave (they leave with the first spawn); and `session` (phase 7.6,
//!    invariant P2): the one `CommandExt::session` gave (or none, if it said `None`), else a
//!    duplicate of this process's own `session` narrowed to `SESSION_RIGHTS` (none if it has
//!    none, or one it may not hand on), unless `CommandExt::handle` gave one.
//! 4. **Its command line** (phase 7.6, invariant J14): `sumi_abi::cmdline_of` of the arguments,
//!    the program as given first (as the child sees them; bytes that are not UTF-8 shown as
//!    U+FFFD), passed to `spawn_with_cmdline` for `process_info` to show. `cmdline_of` cuts it
//!    to 256 bytes and replaces what the kernel would refuse, so no start fails for it.
//! 5. **Its start-up message**: the arguments (the program as given first), the environment
//!    (the command's changes over this process's), the working directory (the command's,
//!    resolved, else this process's), the terminal marks (below), and the flags: none,
//!    or `FLAG_SECURE` for a command `CommandExt::secure` marked (phase 7.7 spec §4.5,
//!    invariant A8). The mark is never inherited: this process's own start-up flags are
//!    not kept, so a marked program's children start unmarked unless it marks them.
//!
//! **The terminal** (phase 7.5b spec §5.1, invariants P2, P7): the child's `fd:i` is marked a
//! terminal when it is one of this process's own standard streams (inherited, or
//! `ParentStdout`/`ParentStderr`) and that one is a terminal here
//! (`sumi_proto::startup::child_terminal`); a redirected stream (null, a pipe, a file) never is.
//! `CommandExt::terminal` sets the marks instead. A child with a mark that was given no job
//! connection (`tty` or `tty:job` through `CommandExt::handle`) gets one as `tty`: another
//! connection to this process's terminal's job (`ConnectAgain` through
//! `std::os::sumi::terminal::current`). If the console refuses one (`BUSY`: the job has its
//! most), the child starts anyway, with no `tty` and no marks.
//!
//! `Stdio` for `fd:N`: inherit gives a duplicate of this process's own `fd:N` stream (none if
//! it has none; a file connection is not shared, since two holders would read each other's
//! replies, so the child gets none); null gives none; piped makes a stream and keeps one end
//! (`ChildStdin`, `ChildStdout`, `ChildStderr`); a pipe or `ChildStd*` passed in gives a
//! duplicate of that stream end; a `File` passed in gives its connection as `fd:N:file` (it
//! leaves with the first spawn). The name says which protocol the child speaks on it (spec
//! §11.4: `fd:N` a stream, `fd:N:file` a file connection).
//!
//! `ExitStatus::code()` is the exit code, `None` for a killed process. `Child::kill` is
//! `process_kill`.

use sumi_abi::{
    INTERP_PATH, KILL_BY_MANAGE, SESSION_RIGHTS, SPAWN_CMDLINE_MAX, SPAWN_NAME_MAX,
    VMO_FROZEN_RIGHTS, cmdline_of, process_name_ok, rights,
};
use sumi_proto::kind;
use sumi_proto::startup::{FLAG_SECURE, Startup, child_terminal};
use sumi_sys::{
    Error, Handle, MAX_GROUPS, SIG_EXITED, STATUS_EXITED, STATUS_KILLED, SpawnIdentity,
    WAIT_FOREVER,
};

use super::env::{CommandEnv, CommandEnvs, CommandResolvedEnvs};
pub use crate::ffi::OsString as EnvKey;
use crate::ffi::{OsStr, OsString};
use crate::num::NonZero;
use crate::os::sumi::ffi::OsStrExt;
use crate::path::Path;
use crate::process::StdioPipes;
use crate::sys::fs::File;
use crate::sys::pal::handle::{self, OwnedHandle};
use crate::sys::pal::{error, ns, startup, terminal};
use crate::sys::pipe::{Pipe, pipe};
use crate::{fmt, io, mem};

////////////////////////////////////////////////////////////////////////////////
// Command
////////////////////////////////////////////////////////////////////////////////

pub struct Command {
    program: OsString,
    interpreter: Option<(OwnedHandle, u64)>,
    frozen: Option<(OwnedHandle, u64)>,
    args: Vec<OsString>,
    env: CommandEnv,

    cwd: Option<OsString>,
    stdin: Option<Stdio>,
    stdout: Option<Stdio>,
    stderr: Option<Stdio>,
    /// Extra handles for the child, by name (`CommandExt::handle`): given at the next spawn.
    handles: Vec<(Vec<u8>, OwnedHandle)>,
    /// The job to start the child in (`CommandExt::job`), else the process's own `job`.
    job: Option<OwnedHandle>,
    /// The user to start the child as (`CommandExt::identity`), else this process's; `Err`
    /// (more than `MAX_GROUPS` groups) fails the spawn.
    identity: Option<Result<SpawnIdentity, ()>>,
    /// The terminal marks to give (`CommandExt::terminal`), else those of the streams the
    /// child inherits.
    terminal: Option<u8>,
    /// Whether the child's start is marked (`CommandExt::secure`): `FLAG_SECURE` in its
    /// start-up message.
    secure: bool,
    /// The child's `session` as the starter chose it (`CommandExt::session`): `Some(Some(h))`
    /// that one (it leaves with the next spawn, which leaves `Some(None)`), `Some(None)` none;
    /// `None`: this process's own, narrowed to `SESSION_RIGHTS`.
    session: Option<Option<OwnedHandle>>,
}

#[derive(Debug)]
pub enum Stdio {
    Inherit,
    Null,
    MakePipe,
    ParentStdout,
    ParentStderr,
    /// A stream end: the child gets a duplicate.
    Pipe(Pipe),
    /// A file connection: the child gets it (`fd:N:file`), once.
    File(File),
}

impl Command {
    pub fn new(program: &OsStr) -> Command {
        Command {
            program: program.to_owned(),
            frozen: None,
            interpreter: None,
            args: vec![program.to_owned()],
            env: Default::default(),
            cwd: None,
            stdin: None,
            stdout: None,
            stderr: None,
            handles: Vec::new(),
            job: None,
            identity: None,
            terminal: None,
            secure: false,
            session: None,
        }
    }

    /// The child's `session` (`std::os::sumi::process::CommandExt::session`): `Some` that
    /// handle, `None` none.
    pub fn set_session(&mut self, session: Option<OwnedHandle>) {
        self.session = Some(session);
    }

    pub fn set_frozen_program(&mut self, snapshot: OwnedHandle, len: u64) {
        self.frozen = Some((snapshot, len));
        self.interpreter = None;
    }

    pub fn set_frozen_interpreter(&mut self, snapshot: OwnedHandle, len: u64) {
        self.interpreter = Some((snapshot, len));
        self.secure = true;
    }

    /// Marks the child's start (`std::os::sumi::process::CommandExt::secure`).
    pub fn set_secure(&mut self) {
        self.secure = true;
    }

    /// Gives the child these terminal marks (`std::os::sumi::process::CommandExt::terminal`;
    /// bits past 2 are dropped).
    pub fn set_terminal(&mut self, marks: u8) {
        self.terminal = Some(marks & sumi_proto::startup::TERMINAL_STREAMS);
    }

    pub fn arg(&mut self, arg: &OsStr) {
        self.args.push(arg.to_owned());
    }

    pub fn env_mut(&mut self) -> &mut CommandEnv {
        &mut self.env
    }

    pub fn cwd(&mut self, dir: &OsStr) {
        self.cwd = Some(dir.to_owned());
    }

    pub fn stdin(&mut self, stdin: Stdio) {
        self.stdin = Some(stdin);
    }

    pub fn stdout(&mut self, stdout: Stdio) {
        self.stdout = Some(stdout);
    }

    pub fn stderr(&mut self, stderr: Stdio) {
        self.stderr = Some(stderr);
    }

    /// Gives the child `handle` under `name` (`std::os::sumi::process::CommandExt::handle`).
    pub fn add_handle(&mut self, name: &str, handle: OwnedHandle) {
        self.handles.push((name.as_bytes().to_vec(), handle));
    }

    /// Starts the child in `job` (`std::os::sumi::process::CommandExt::job`).
    pub fn set_job(&mut self, job: OwnedHandle) {
        self.job = Some(job);
    }

    /// Starts the child as `uid`, `gid` and `groups` through the identity authority
    /// `authority` (`std::os::sumi::process::CommandExt::identity`), which the caller keeps.
    pub fn set_identity(&mut self, authority: u64, uid: u32, gid: u32, groups: &[u32]) {
        self.identity = Some(if groups.len() > MAX_GROUPS {
            Err(())
        } else {
            let mut identity = SpawnIdentity {
                authority,
                uid,
                gid,
                ngroups: groups.len() as u32,
                ..SpawnIdentity::default()
            };
            identity.groups[..groups.len()].copy_from_slice(groups);
            Ok(identity)
        });
    }

    pub fn get_program(&self) -> &OsStr {
        &self.program
    }

    pub fn get_args(&self) -> CommandArgs<'_> {
        let mut iter = self.args.iter();
        iter.next();
        CommandArgs { iter }
    }

    pub fn get_envs(&self) -> CommandEnvs<'_> {
        self.env.iter()
    }

    pub fn get_env_clear(&self) -> bool {
        self.env.does_clear()
    }

    pub fn get_resolved_envs(&self) -> CommandResolvedEnvs {
        CommandResolvedEnvs::new(self.env.capture())
    }

    pub fn get_current_dir(&self) -> Option<&Path> {
        self.cwd.as_ref().map(|cs| Path::new(cs))
    }

    pub fn spawn(
        &mut self,
        default: Stdio,
        needs_stdin: bool,
    ) -> io::Result<(Process, StdioPipes)> {
        let job = match &self.job {
            Some(job) => job.sys(),
            None => startup::std_handle(startup::JOB).ok_or(io::const_error!(
                io::ErrorKind::Unsupported,
                "this process may not start programs (it has no `job`)",
            ))?,
        };
        let identity = match &self.identity {
            None => None,
            Some(Ok(identity)) => Some(identity),
            Some(Err(())) => {
                return Err(io::const_error!(
                    io::ErrorKind::InvalidInput,
                    "more supplementary groups than a process may have",
                ));
            }
        };
        if self.interpreter.is_some()
            && (self.frozen.is_none() || !self.handles.iter().any(|(key, _)| key == b"sys"))
        {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "missing bound runtime"));
        }
        let env = self.env.capture();
        let (path, elf, file_len) = if let Some((snapshot, len)) = &self.frozen {
            let raw = sumi_sys::handle_duplicate(snapshot.sys(), VMO_FROZEN_RIGHTS).map_err(error)?;
            let elf = OwnedHandle::from_raw(raw.0);
            let name = String::from_utf8_lossy(self.program.as_bytes()).into_owned();
            (name, elf, *len)
        } else {
            let (path, conn) = self.find_program(env.get(OsStr::new("PATH")).map(|p| p.as_bytes()))?;
            let (elf, len) = program_object(conn.sys(), process_name(&path))?;
            (path, elf, len)
        };
        let name = process_name(&path);
        // Read before the spawn: what the file's headers say against it, and the run-time
        // linker it names.
        let (refusal, interp) = match read_headers(&elf, file_len) {
            None => (None, None),
            Some(Err(why)) => (Some(why), None),
            Some(Ok(head)) => match sumi_elf::parse_headers(&head, file_len) {
                Err(why) => (Some(why), None),
                Ok(image) if self.frozen.is_some() && image.interp && self.interpreter.is_none() => {
                    return Err(io::const_error!(
                        io::ErrorKind::Unsupported,
                        "frozen program requires a verified interpreter",
                    ));
                }
                Ok(image) => match linker(&elf, &head, file_len, name, self.interpreter.as_ref())? {
                    None => (None, None),
                    Some((interp, len)) => {
                        let refusal = if image.headers_vaddr.is_none() {
                            Some(sumi_elf::ElfError::HeadersNotLoaded)
                        } else {
                            linker_refusal(&interp, len)
                        };
                        (refusal, Some(interp))
                    }
                },
            },
        };

        // The child's handles under their names; closed (by drop) if the spawn fails.
        let mut given: Vec<(Vec<u8>, OwnedHandle)> = Vec::new();
        // A starter's own `ns` for the child (`CommandExt::handle("ns", …)`: a narrower view,
        // or a test's server) replaces the fresh root.
        let own_ns = self.handles.iter().any(|(name, _)| name == b"ns");
        if !own_ns && startup::std_handle(startup::NS).is_some() {
            given.push((b"ns".to_vec(), ns::fresh_root()?));
        }
        let mut ours: [Option<Pipe>; 3] = [None, None, None];
        // Which of this process's streams each of the child's is (inherited), if any.
        let mut sources: [Option<usize>; 3] = [None; 3];
        let slots = [&mut self.stdin, &mut self.stdout, &mut self.stderr];
        for (which, slot) in slots.into_iter().enumerate() {
            // An unset slot takes this spawn's default (all `std` passes is `Inherit`, `Null`
            // or `MakePipe`), without keeping it: the next spawn may have another.
            let mut fallback = match &default {
                _ if which == startup::STDIN && !needs_stdin => Stdio::Null,
                Stdio::Inherit => Stdio::Inherit,
                Stdio::MakePipe => Stdio::MakePipe,
                _ => Stdio::Null,
            };
            let stdio = match slot {
                Some(stdio) => stdio,
                None => &mut fallback,
            };
            let source = match stdio {
                Stdio::Inherit => Some(which),
                Stdio::ParentStdout => Some(startup::STDOUT),
                Stdio::ParentStderr => Some(startup::STDERR),
                _ => None,
            };
            let (child, kept) = descriptor(which, stdio)?;
            sources[which] = source.filter(|_| child.is_some());
            given.extend(child);
            ours[which] = kept;
        }
        let (ctl, theirs) = sumi_sys::channel_create().map_err(error)?;
        let ctl = OwnedHandle::from_raw(ctl.0);
        given.push((b"ctl".to_vec(), OwnedHandle::from_raw(theirs.0)));
        given.append(&mut self.handles);
        // `session` (invariant P2): the starter's choice, else this process's own narrowed;
        // one given through `CommandExt::handle` replaces the default, as `ns` does.
        let session = match &mut self.session {
            Some(chosen) => chosen.take(),
            None if given.iter().any(|(name, _)| name == b"session") => None,
            None => own_session()?,
        };
        given.extend(session.map(|h| (b"session".to_vec(), h)));
        let mut marks = self.terminal.unwrap_or_else(|| inherited_marks(sources));
        let has_tty = given
            .iter()
            .any(|(name, _)| name == b"tty" || name == b"tty:job");
        if marks != 0 && !has_tty {
            match terminal::current().map(|t| t.connect_again()) {
                Some(Ok(tty)) => given.push((b"tty".to_vec(), tty)),
                // No connection to give: no stream of the child's is a terminal (P7).
                _ => marks = 0,
            }
        }

        let cwd = match &self.cwd {
            Some(dir) => ns::resolve(dir.as_bytes())?,
            None => String::from_utf8(startup::cwd()).unwrap_or_else(|_| String::from("/")),
        };
        let start = Startup {
            args: self.args.iter().map(|a| a.as_bytes()).collect(),
            env: env
                .iter()
                .map(|(k, v)| (k.as_bytes(), v.as_bytes()))
                .collect(),
            cwd: cwd.as_bytes(),
            terminal: marks,
            flags: if self.secure { FLAG_SECURE } else { 0 },
        };
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(start.encoded_len())?;
        bytes.resize(start.encoded_len(), 0);
        let n = start.encode(&mut bytes).map_err(|_| {
            io::const_error!(
                io::ErrorKind::InvalidInput,
                "the arguments, environment and directory do not fit a start-up message",
            )
        })?;

        let mut names = Vec::new();
        for (name, _) in &given {
            names.extend_from_slice(name);
            names.push(0);
        }
        let handles: Vec<Handle> = given.iter().map(|(_, h)| h.sys()).collect();
        let mut cmdline = [0u8; SPAWN_CMDLINE_MAX];
        let cmdline_len = {
            let args: Vec<crate::borrow::Cow<'_, str>> = self
                .args
                .iter()
                .map(|a| String::from_utf8_lossy(a.as_bytes()))
                .collect();
            let args: Vec<&str> = args.iter().map(|a| &**a).collect();
            cmdline_of(&args, &mut cmdline)
        };
        let (pid, process) = sumi_sys::spawn_with_cmdline(
            job,
            elf.sys(),
            interp.as_ref().map(|interp| interp.sys()),
            &handles,
            &names,
            name,
            identity,
            &bytes[..n],
            &cmdline[..cmdline_len],
        )
        .map_err(|e| match (e, refusal) {
            // The kernel decides, and logs why (`<name>: asks for …`); the caller is told the
            // same, which an errno could not say.
            (sumi_sys::Error::Invalid, Some(why)) => refused(name, why),
            (e, _) => error(e),
        })?;
        // Spawned: the handles have left this process.
        for (_, h) in given {
            let _ = h.into_raw();
        }
        // The program's object (and the linker's) are no longer needed here: the child's
        // mappings hold what it shares. A snapshot kept would stay charged to this process's
        // job start after start (phase 7.8, Review Focus 4).
        drop(elf);
        drop(interp);
        let [stdin, stdout, stderr] = ours;
        Ok((
            Process {
                handle: OwnedHandle::from_raw(process.0),
                ctl,
                pid,
                status: None,
            },
            StdioPipes {
                stdin,
                stdout,
                stderr,
            },
        ))
    }

    /// The program's resolved path and a connection to it (a file): a path if the name holds a
    /// `/`, else the first entry of `path_var` (`PATH`) holding a file of that name. A relative
    /// path (the name, or an entry of `PATH`) is taken from the child's working directory when
    /// the command sets one (phase 7.8 Task 5), as on Unix, where the program is looked up after
    /// the child's `chdir`: a shell that runs `./prog` after `cd` keeps its directory in its
    /// commands, not in its process.
    fn find_program(&self, path_var: Option<&[u8]>) -> io::Result<(String, OwnedHandle)> {
        let program = self.program.as_bytes();
        let resolve = |path: &[u8]| -> io::Result<String> {
            match &self.cwd {
                Some(dir) if path.first() != Some(&b'/') => {
                    let mut joined = ns::resolve(dir.as_bytes())?.into_bytes();
                    joined.push(b'/');
                    joined.extend_from_slice(path);
                    ns::resolve(&joined)
                }
                _ => ns::resolve(path),
            }
        };
        let found = |path: String| -> io::Result<(String, OwnedHandle)> {
            let (conn, node) = ns::open_resolved(&path)?;
            if node != kind::FILE {
                return Err(io::const_error!(
                    io::ErrorKind::InvalidInput,
                    "the program is not a file",
                ));
            }
            Ok((path, conn))
        };
        if program.contains(&b'/') {
            return found(resolve(program)?);
        }
        // One step per entry of `PATH`.
        for dir in path_var.unwrap_or_default().split(|&b| b == b':') {
            if dir.is_empty() {
                continue;
            }
            let mut candidate = dir.to_vec();
            candidate.push(b'/');
            candidate.extend_from_slice(program);
            let Ok(path) = resolve(&candidate) else {
                continue;
            };
            match found(path) {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::NotFound
                            | io::ErrorKind::NotADirectory
                            | io::ErrorKind::InvalidInput
                    ) => {}
                result => return result,
            }
        }
        Err(io::const_error!(
            io::ErrorKind::NotFound,
            "no such program in any directory of `PATH`",
        ))
    }
}

/// A duplicate of this process's own `session` for a child (invariant P2), with exactly
/// `SESSION_RIGHTS`: never more than a session handle has, whatever this process was given.
/// `None` if it has none, or one that cannot be handed on so (without `DUPLICATE`, or without
/// one of `SESSION_RIGHTS`: `AccessDenied`). Any other failure (a full handle table, no kernel
/// memory) fails the start, as a fresh `ns` that cannot be made does.
fn own_session() -> io::Result<Option<OwnedHandle>> {
    let Some(own) = startup::std_handle(startup::SESSION) else {
        return Ok(None);
    };
    match sumi_sys::handle_duplicate(own, SESSION_RIGHTS) {
        Ok(h) => Ok(Some(OwnedHandle::from_raw(h.0))),
        Err(Error::AccessDenied) => Ok(None),
        Err(e) => Err(error(e)),
    }
}

/// The marks of a child whose `fd:i` is this process's own stream `sources[i]` (none: not
/// inherited): a mark for each that is a terminal here. `child_terminal` for the streams that
/// keep their number; one moved (`ParentStdout` as `fd:2`) carries its own mark across.
fn inherited_marks(sources: [Option<usize>; 3]) -> u8 {
    let own = startup::terminal_marks();
    let mut marks = child_terminal(own, crate::array::from_fn(|i| sources[i] == Some(i)));
    for (i, source) in sources.iter().enumerate() {
        if let Some(s) = *source
            && s != i
            && startup::is_terminal(s)
        {
            marks |= 1 << i;
        }
    }
    marks
}

/// What the child gets as `fd:<which>` for `stdio` (its name and handle), and the end this
/// process keeps (piped).
fn descriptor(
    which: usize,
    stdio: &mut Stdio,
) -> io::Result<(Option<(Vec<u8>, OwnedHandle)>, Option<Pipe>)> {
    let stream_name = format!("fd:{which}").into_bytes();
    let own = |of: usize| -> io::Result<Option<(Vec<u8>, OwnedHandle)>> {
        match startup::std_handle(of) {
            // A file connection is not shared (see the module's notes).
            Some(_) if startup::is_file(of) => Ok(None),
            Some(h) => {
                let dup = handle::duplicate(h).map_err(error)?;
                Ok(Some((stream_name.clone(), dup)))
            }
            None => Ok(None),
        }
    };
    Ok(match stdio {
        Stdio::Inherit => (own(which)?, None),
        Stdio::Null => (None, None),
        Stdio::MakePipe => {
            let (reader, writer) = pipe()?;
            let (theirs, ours) = if which == startup::STDIN {
                (reader, writer)
            } else {
                (writer, reader)
            };
            (Some((stream_name, theirs.into_handle())), Some(ours))
        }
        Stdio::ParentStdout => (own(startup::STDOUT)?, None),
        Stdio::ParentStderr => (own(startup::STDERR)?, None),
        Stdio::Pipe(p) => (Some((stream_name, p.try_clone()?.into_handle())), None),
        Stdio::File(_) => match mem::replace(stdio, Stdio::Null) {
            Stdio::File(f) => {
                let name = format!("fd:{which}:file").into_bytes();
                (Some((name, f.into_handle())), None)
            }
            _ => (None, None),
        },
    })
}

/// The error of a program file refused for `why`: `<name>: <why>`, as the kernel logs it.
fn refused(name: &str, why: sumi_elf::ElfError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, format!("{name}: {why}"))
}

/// The memory object to start the program behind `conn` from, and the file's size, asked
/// for in this order (invariant B15): the file itself where its server shares its files
/// (`GetSlice`: the system image, whose pages the kernel maps into the child in place of a
/// copy); on `Unsupported`, a snapshot (`GetSnapshot`, phase 7.8: `ramfsd`; frozen, shared
/// as the image's pages are, and paid for by this process's job while the child runs); on
/// `Unsupported` again, a copy (`GetVmo`: `/boot`; [`run_copied`]). A snapshot refused
/// (`PermissionDenied`: the file's execute bit) ends the start, `<name>: permission denied`,
/// with no fall-back. An empty file has no object: it is refused as the kernel refuses a file
/// with no ELF header (`<name>: is too short to be a program`).
fn program_object(conn: Handle, name: &str) -> io::Result<(OwnedHandle, u64)> {
    let unsupported = |e: &io::Error| e.kind() == io::ErrorKind::Unsupported;
    let got = match ns::get_slice(conn) {
        Err(e) if unsupported(&e) => match ns::get_snapshot(conn) {
            Err(e) if unsupported(&e) => {
                return ns::get_vmo(conn).and_then(|(vmo, len)| Ok((run_copied(vmo)?, len)));
            }
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("{name}: permission denied"),
                ));
            }
            got => got,
        },
        got => got,
    };
    match got? {
        (Some(elf), len) => Ok((elf, len)),
        (None, _) => Err(refused(name, sumi_elf::ElfError::TooShort)),
    }
}

/// A `GetVmo` copy as `spawn` gets it (phase 7.8 Task 4): `/boot`'s copies are frozen (code,
/// which `spawn` asks for), and go without `MAP`, so that the kernel copies the program into
/// the child's job as before rather than map the copy's pages, which stay charged to this
/// process's quota. A copy that lacks those rights (not frozen: no `EXECUTE`) goes as it is,
/// for the kernel to refuse and say why; any other failure to narrow it (a full handle
/// table) is an error, never the copy with `MAP` (Task 4 review).
fn run_copied(vmo: OwnedHandle) -> io::Result<OwnedHandle> {
    match sumi_sys::handle_duplicate(vmo.sys(), VMO_FROZEN_RIGHTS & !rights::MAP) {
        // `vmo` is closed as it drops.
        Ok(narrowed) => Ok(OwnedHandle::from_raw(narrowed.0)),
        Err(Error::AccessDenied) => Ok(vmo),
        Err(e) => Err(error(e)),
    }
}

/// The first bytes of the program file in `elf` (`file_len` bytes long): its ELF header and
/// program-header table, as the kernel's loader reads them. `Some(Err(…))` for a file that
/// has no such headers, `None` if they cannot be read (the spawn will say).
fn read_headers(elf: &OwnedHandle, file_len: u64) -> Option<Result<Vec<u8>, sumi_elf::ElfError>> {
    let len = usize::try_from(file_len).unwrap_or(usize::MAX);
    let mut ehdr = [0u8; sumi_elf::EHDR_SIZE];
    if len < ehdr.len() {
        return Some(Err(sumi_elf::ElfError::TooShort));
    }
    sumi_sys::vmo_read(elf.sys(), 0, &mut ehdr).ok()?;
    let headers = match sumi_elf::headers_len(&ehdr) {
        Ok(headers) => headers.min(len),
        Err(why) => return Some(Err(why)),
    };
    let mut head = Vec::new();
    head.try_reserve_exact(headers).ok()?;
    head.resize(headers, 0);
    sumi_sys::vmo_read(elf.sys(), 0, &mut head).ok()?;
    Some(Ok(head))
}

/// The run-time linker of the program `name` in `elf`, whose headers are `head`: `None` for
/// a file that names none; else the one linker Sumi has ([`INTERP_PATH`]), opened through
/// this process's view, as the object behind its file (`GetSlice` alone: it is a file of
/// the system image, and a copy would not be shared) with the file's size.
///
/// The name in the file is only compared: a file that names anything else is refused
/// (`<name>: its run-time linker is <path>; Sumi has only /sys/lib/ld-musl-x86_64.so.1`),
/// as is one whose name cannot be read. The kernel never sees the name.
fn linker(
    elf: &OwnedHandle,
    head: &[u8],
    file_len: u64,
    name: &str,
    pinned: Option<&(OwnedHandle, u64)>,
) -> io::Result<Option<(OwnedHandle, u64)>> {
    let (offset, len) = match sumi_elf::interp_range(head, file_len) {
        Ok(None) => return Ok(None),
        Ok(Some(range)) => range,
        Err(why) => return Err(refused(name, why)),
    };
    // At most `sumi_elf::INTERP_NAME_MAX` (256) bytes, inside the file.
    let mut named = [0u8; sumi_elf::INTERP_NAME_MAX as usize];
    let named = &mut named[..len as usize];
    sumi_sys::vmo_read(elf.sys(), offset, named).map_err(error)?;
    // A C string: up to its NUL.
    let named = named.split(|&b| b == 0).next().unwrap_or_default();
    if named != INTERP_PATH.as_bytes() {
        // The file's own bytes: shown so that they cannot be taken for anything else.
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "{name}: its run-time linker is {}; Sumi has only {INTERP_PATH}",
                named.escape_ascii()
            ),
        ));
    }
    if let Some((snapshot, len)) = pinned {
        let handle = sumi_sys::handle_duplicate(snapshot.sys(), VMO_FROZEN_RIGHTS).map_err(error)?;
        return Ok(Some((OwnedHandle::from_raw(handle.0), *len)));
    }
    let unusable = |e: io::Error| {
        io::Error::new(
            e.kind(),
            format!("{name}: its run-time linker {INTERP_PATH} cannot be used: {e}"),
        )
    };
    let (conn, node) = ns::open_resolved(INTERP_PATH).map_err(unusable)?;
    if node != kind::FILE {
        return Err(refused(name, sumi_elf::ElfError::LinkerNotPlain));
    }
    match ns::get_slice(conn.sys()).map_err(unusable)? {
        (Some(interp), len) => Ok(Some((interp, len))),
        (None, _) => Err(refused(name, sumi_elf::ElfError::LinkerNotPlain)),
    }
}

/// Why the kernel will not take the file in `interp` (`len` bytes) as a run-time linker, as
/// its loader decides it: anything but a position-independent program file that names no
/// linker itself and spans at most `sumi_abi::layout::INTERP_SPAN_MAX`. `None` if it is
/// one, or its headers cannot be read. As for the program's own headers, this is this
/// reading's reason, given only when the kernel refused the spawn.
fn linker_refusal(interp: &OwnedHandle, len: u64) -> Option<sumi_elf::ElfError> {
    let plain = match read_headers(interp, len)? {
        Err(_) => false,
        Ok(head) => sumi_elf::parse_headers(&head, len).is_ok_and(|image| {
            let span = image.segments.iter().map(|s| s.vaddr + s.memsz).max();
            image.kind == sumi_elf::ElfKind::Dyn
                && !image.interp
                && span.unwrap_or(0) <= sumi_abi::layout::INTERP_SPAN_MAX
        }),
    };
    (!plain).then_some(sumi_elf::ElfError::LinkerNotPlain)
}

/// The child's process name (its log tag): the program's file name, cut to
/// [`SPAWN_NAME_MAX`] bytes on a character boundary; `child` if that is not a valid name.
fn process_name(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or("");
    let mut end = name.len().min(SPAWN_NAME_MAX);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    let name = &name[..end];
    if name.is_empty() || !process_name_ok(name) {
        "child"
    } else {
        name
    }
}

pub fn output(cmd: &mut Command) -> io::Result<(ExitStatus, Vec<u8>, Vec<u8>)> {
    let (mut process, mut pipes) = cmd.spawn(Stdio::MakePipe, false)?;
    drop(pipes.stdin.take());
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    match (pipes.stdout.take(), pipes.stderr.take()) {
        (None, None) => {}
        (Some(out), None) => {
            out.read_to_end(&mut stdout)?;
        }
        (None, Some(err)) => {
            err.read_to_end(&mut stderr)?;
        }
        (Some(out), Some(err)) => read_output(out, &mut stdout, err, &mut stderr)?,
    }
    let status = process.wait()?;
    Ok((status, stdout, stderr))
}

impl From<ChildPipe> for Stdio {
    fn from(pipe: ChildPipe) -> Stdio {
        Stdio::Pipe(pipe)
    }
}

impl From<io::Stdout> for Stdio {
    fn from(_: io::Stdout) -> Stdio {
        Stdio::ParentStdout
    }
}

impl From<io::Stderr> for Stdio {
    fn from(_: io::Stderr) -> Stdio {
        Stdio::ParentStderr
    }
}

impl From<File> for Stdio {
    fn from(file: File) -> Stdio {
        Stdio::File(file)
    }
}

impl fmt::Debug for Command {
    // show all attributes
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if f.alternate() {
            let mut debug_command = f.debug_struct("Command");
            debug_command
                .field("program", &self.program)
                .field("args", &self.args);
            if !self.env.is_unchanged() {
                debug_command.field("env", &self.env);
            }

            if self.cwd.is_some() {
                debug_command.field("cwd", &self.cwd);
            }

            if self.stdin.is_some() {
                debug_command.field("stdin", &self.stdin);
            }
            if self.stdout.is_some() {
                debug_command.field("stdout", &self.stdout);
            }
            if self.stderr.is_some() {
                debug_command.field("stderr", &self.stderr);
            }

            debug_command.finish()
        } else {
            if let Some(ref cwd) = self.cwd {
                write!(f, "cd {cwd:?} && ")?;
            }
            if self.env.does_clear() {
                write!(f, "env -i ")?;
                // Altered env vars will be printed next, that should exactly work as expected.
            } else {
                // Removed env vars need the command to be wrapped in `env`.
                let mut any_removed = false;
                for (key, value_opt) in self.get_envs() {
                    if value_opt.is_none() {
                        if !any_removed {
                            write!(f, "env ")?;
                            any_removed = true;
                        }
                        write!(f, "-u {} ", key.to_string_lossy())?;
                    }
                }
            }
            // Altered env vars can just be added in front of the program.
            for (key, value_opt) in self.get_envs() {
                if let Some(value) = value_opt {
                    write!(f, "{}={value:?} ", key.to_string_lossy())?;
                }
            }
            if self.program != self.args[0] {
                write!(f, "[{:?}] ", self.program)?;
            }
            write!(f, "{:?}", self.args[0])?;

            for arg in &self.args[1..] {
                write!(f, " {:?}", arg)?;
            }
            Ok(())
        }
    }
}

/// How a child ended: its exit code, or killed (by an exception's vector, or through a handle:
/// `KILL_BY_MANAGE`).
#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum ExitStatus {
    Exited(i64),
    Killed(u32),
}

impl Default for ExitStatus {
    fn default() -> ExitStatus {
        ExitStatus::Exited(0)
    }
}

impl ExitStatus {
    pub fn exit_ok(&self) -> Result<(), ExitStatusError> {
        if *self == ExitStatus::Exited(0) {
            Ok(())
        } else {
            Err(ExitStatusError(*self))
        }
    }

    /// The exit code (cut to 32 bits, as every platform's is); `None` for a killed process.
    pub fn code(&self) -> Option<i32> {
        match *self {
            ExitStatus::Exited(code) => Some(code as i32),
            ExitStatus::Killed(_) => None,
        }
    }
}

impl fmt::Display for ExitStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            ExitStatus::Exited(code) => write!(f, "exit code: {code}"),
            ExitStatus::Killed(KILL_BY_MANAGE) => write!(f, "killed"),
            ExitStatus::Killed(vector) => write!(f, "killed by exception {vector}"),
        }
    }
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub struct ExitStatusError(ExitStatus);

impl Into<ExitStatus> for ExitStatusError {
    fn into(self) -> ExitStatus {
        self.0
    }
}

impl ExitStatusError {
    pub fn code(self) -> Option<NonZero<i32>> {
        self.0.code().and_then(NonZero::new)
    }
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub struct ExitCode(u8);

impl ExitCode {
    pub const SUCCESS: ExitCode = ExitCode(0);
    pub const FAILURE: ExitCode = ExitCode(1);

    pub fn as_i32(&self) -> i32 {
        self.0 as i32
    }
}

impl From<u8> for ExitCode {
    fn from(code: u8) -> Self {
        Self(code)
    }
}

/// A child this process started: its process handle, the starter's end of its `ctl` channel,
/// and how it ended once that is known.
pub struct Process {
    handle: OwnedHandle,
    ctl: OwnedHandle,
    pid: u64,
    status: Option<ExitStatus>,
}

impl Process {
    /// The pid, cut to 32 bits (`std`'s type).
    pub fn id(&self) -> u32 {
        self.pid as u32
    }

    /// Kills it (`process_kill`); nothing happens to a child that has ended.
    pub fn kill(&mut self) -> io::Result<()> {
        sumi_sys::process_kill(self.handle.sys()).map_err(error)
    }

    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        if let Some(status) = self.status {
            return Ok(status);
        }
        sumi_sys::wait_one(self.handle.sys(), SIG_EXITED, WAIT_FOREVER).map_err(error)?;
        self.ended()
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        if let Some(status) = self.status {
            return Ok(Some(status));
        }
        // A deadline in the past polls.
        match sumi_sys::wait_one(self.handle.sys(), SIG_EXITED, 0) {
            Ok(_) => self.ended().map(Some),
            Err(Error::TimedOut) => Ok(None),
            Err(e) => Err(error(e)),
        }
    }

    /// How it ended, once it asserted `SIG_EXITED`.
    fn ended(&mut self) -> io::Result<ExitStatus> {
        let status = sumi_sys::process_status(self.handle.sys()).map_err(error)?;
        let status = match status.state {
            STATUS_EXITED => ExitStatus::Exited(status.code),
            STATUS_KILLED => ExitStatus::Killed(status.vector),
            _ => {
                return Err(io::const_error!(
                    io::ErrorKind::Other,
                    "the process has not ended",
                ));
            }
        };
        self.status = Some(status);
        Ok(status)
    }

    /// The starter's end of the child's `ctl` channel (`ChildExt::ctl`); it stays the
    /// `Child`'s.
    pub fn ctl(&self) -> u64 {
        self.ctl.raw()
    }

    /// The process handle (`ChildExt::process`); it stays the `Child`'s.
    pub fn handle(&self) -> u64 {
        self.handle.raw()
    }

    /// The process handle and the starter's end of `ctl`, owned (`ChildExt::into_handles`).
    pub fn into_handles(self) -> (OwnedHandle, OwnedHandle) {
        (self.handle, self.ctl)
    }
}

pub struct CommandArgs<'a> {
    iter: crate::slice::Iter<'a, OsString>,
}

impl<'a> Iterator for CommandArgs<'a> {
    type Item = &'a OsStr;
    fn next(&mut self) -> Option<&'a OsStr> {
        self.iter.next().map(|os| &**os)
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.iter.size_hint()
    }
}

impl<'a> ExactSizeIterator for CommandArgs<'a> {
    fn len(&self) -> usize {
        self.iter.len()
    }
    fn is_empty(&self) -> bool {
        self.iter.is_empty()
    }
}

impl<'a> fmt::Debug for CommandArgs<'a> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter.clone()).finish()
    }
}

pub type ChildPipe = crate::sys::pipe::Pipe;

/// Reads both of a child's output streams to their ends at once (stderr on a second thread),
/// so the child cannot stall filling one while the other is read. An error if no thread can be
/// started.
pub fn read_output(
    out: ChildPipe,
    stdout: &mut Vec<u8>,
    err: ChildPipe,
    stderr: &mut Vec<u8>,
) -> io::Result<()> {
    crate::thread::scope(|s| {
        let reader = crate::thread::Builder::new().spawn_scoped(s, move || {
            let mut bytes = Vec::new();
            err.read_to_end(&mut bytes).map(|_| bytes)
        })?;
        let out_res = out.read_to_end(stdout);
        let err_res = reader.join().unwrap_or_else(|_| {
            Err(io::const_error!(
                io::ErrorKind::Other,
                "the stderr reader panicked"
            ))
        });
        out_res?;
        stderr.extend_from_slice(&err_res?);
        Ok(())
    })
}

pub fn getpid() -> u32 {
    sumi_sys::own_pid().map_or(0, |pid| pid as u32)
}
