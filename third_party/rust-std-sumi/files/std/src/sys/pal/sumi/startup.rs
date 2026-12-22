//! The start-up message (consoles spec §11.2): the handles the process was started with, by
//! name, then its arguments, environment and working directory. [`init`] reads it once, at
//! start, from the bootstrap channel (`Handle(1)`, closed after), as `sumi-rt`'s `bootstrap`
//! does: into a buffer of `SPAWN_NAMES_MAX` bytes first, and if the message is larger (it
//! carries start-up bytes, up to 64 KiB in all) into one of its size on the heap.
//!
//! **The terminal** (phase 7.5b spec §5.1, invariants P2, P7): `std` keeps the job connection
//! the process was started with, `tty:job` if it has one (a login shell's: `logind` gives it
//! the session connection as `tty` beside it, which stays the program's to take), else `tty`;
//! and the start-up message's marks, which say which of `fd:0`–`fd:2` are the console's. A
//! standard stream is a terminal only if it is marked and the connection is kept
//! ([`is_terminal`]). [`take`] of the kept name gives another connection to the same job
//! (`ConnectAgain` through `std`'s terminal, `sys::terminal::kept`), so `std` goes on with its
//! own.
//!
//! **The session** (phase 7.6, invariant P2): `std` keeps the `session` handle the process
//! was started with (a login session's job, `SESSION_RIGHTS`: list and describe), so that
//! `Command` can hand a duplicate of it on to every child; [`take`] of it gives a duplicate
//! too, as for the other names `std` keeps.
//!
//! **Listen grants** (phase 11, invariant NET4): a service's `net_listen`, `net_listen:1`, ...
//! are the program's to [`take`] like any other handle. Until it does, `std::net`'s `bind`
//! shows them to `netd` ([`with_listen_grants`]), which hands each back.
//!
//! A program started without start-up bytes (by `init`, a `no_std` spawner, a test) has no
//! arguments, no environment and working directory `/` (plan 7b Review Focus 1). Malformed
//! bytes from a hostile spawner are that too, with one warning on `debug_log` if the process
//! has one (Review Focus 2): `sumi-proto`'s decoder never panics.

use sumi_abi::{SPAWN_MAX_HANDLES, SPAWN_NAMES_MAX};
use sumi_proto::net::is_listen_grant_name;
use sumi_proto::startup::{Startup, split_bootstrap};
use sumi_sys::{Error, Handle, LOG_WARN, MsgInfo};

use crate::ffi::OsString;
use crate::os::sumi::ffi::OsStringExt;
use crate::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use crate::sync::{Mutex, MutexGuard, OnceLock, PoisonError, RwLock};
use crate::sys::pal::handle::{self, OwnedHandle};

/// The channel end every process starts with, holding its bootstrap message.
const BOOTSTRAP: Handle = Handle(1);

/// The handles the process was started with, under their names; [`LENT`] for a listen grant
/// that `netd` is looking at.
static HANDLES: Mutex<Vec<(Vec<u8>, u64)>> = Mutex::new(Vec::new());
/// What stands in [`HANDLES`] for a listen grant on loan, so that its name and place are kept
/// (no handle has this value).
const LENT: u64 = 0;
/// Held while listen grants are lent ([`with_listen_grants`]) and while one is taken, so that
/// neither meets a grant on loan. Taken before [`HANDLES`], never after it.
static LENDING: Mutex<()> = Mutex::new(());
/// The arguments, the program's own name first (by convention).
static ARGS: OnceLock<Vec<OsString>> = OnceLock::new();
/// The working directory, an absolute path in the process's namespace.
static CWD: RwLock<Vec<u8>> = RwLock::new(Vec::new());

/// The handles `std` itself uses, by name, kept where a write finds them without a lock:
/// stdin, stdout and stderr (`fd:N`, a stream, or `fd:N:file`, a file connection: consoles
/// spec §11.4, plan 7b Task 6), the log, the namespace, the job children are started in, and
/// the session handed on to them (phase 7.6).
pub const STDIN: usize = 0;
pub const STDOUT: usize = 1;
pub const STDERR: usize = 2;
pub const DEBUG_LOG: usize = 3;
pub const NS: usize = 4;
pub const JOB: usize = 5;
pub const SESSION: usize = 6;
const STD_NAMES: [&[u8]; 7] = [
    b"fd:0",
    b"fd:1",
    b"fd:2",
    b"debug_log",
    b"ns",
    b"job",
    b"session",
];
/// What a standard descriptor's name ends in when it is a file connection, not a stream.
const FILE_SUFFIX: &[u8] = b":file";
/// The values of the handles [`STD_NAMES`] names; 0: none.
static STD_HANDLES: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
/// Whether `fd:0`, `fd:1`, `fd:2` are file connections (`fd:N:file`).
static STD_FILES: [AtomicBool; 3] = [const { AtomicBool::new(false) }; 3];
/// The names `std` may keep the job connection under, in the order it looks for them.
const TTY_NAMES: [&[u8]; 2] = [b"tty:job", b"tty"];
/// The job connection `std` keeps (0: none), and which of [`TTY_NAMES`] it came as (1 or 2;
/// 0: none).
static KEPT_TTY: AtomicU64 = AtomicU64::new(0);
static KEPT_NAME: AtomicU8 = AtomicU8::new(0);
/// The start-up message's terminal marks (bit `i`: `fd:i` is the console's), if a job
/// connection is kept; 0 otherwise.
static MARKS: AtomicU8 = AtomicU8::new(0);

/// The handle the process was started with under the `which`th of [`STD_NAMES`] (`STDIN`,
/// `STDOUT`, `STDERR`, `DEBUG_LOG`, `NS`, `JOB`, `SESSION`), if any. It stays `std`'s.
pub(crate) fn std_handle(which: usize) -> Option<Handle> {
    // Relaxed: set by `init`, before `main` and before any other thread.
    match STD_HANDLES[which].load(Ordering::Relaxed) {
        0 => None,
        h => Some(Handle(h)),
    }
}

/// Whether the standard descriptor `which` (`STDIN`, `STDOUT`, `STDERR`) is a file connection
/// (`fd:N:file`) rather than a stream.
pub fn is_file(which: usize) -> bool {
    // Relaxed: as in `std_handle`.
    STD_FILES
        .get(which)
        .is_some_and(|f| f.load(Ordering::Relaxed))
}

/// The job connection `std` keeps, if the process was started with one. It stays `std`'s
/// (`sys::terminal::kept` wraps it).
pub(crate) fn kept_tty() -> Option<Handle> {
    // Relaxed: as in `std_handle`.
    match KEPT_TTY.load(Ordering::Relaxed) {
        0 => None,
        h => Some(Handle(h)),
    }
}

/// The name the kept job connection came under (`tty:job` or `tty`), if there is one.
fn kept_name() -> Option<&'static [u8]> {
    // Relaxed: as in `std_handle`.
    match KEPT_NAME.load(Ordering::Relaxed) {
        0 => None,
        n => TTY_NAMES.get(usize::from(n) - 1).copied(),
    }
}

/// The start-up message's terminal marks, with a kept job connection; 0 without one (a mark
/// alone is no terminal: invariant P7).
pub fn terminal_marks() -> u8 {
    // Relaxed: as in `std_handle`.
    MARKS.load(Ordering::Relaxed)
}

/// Whether the standard stream `which` (`STDIN`, `STDOUT`, `STDERR`) is a terminal: marked by
/// the starter, with the job connection kept, and a stream this process was in fact given. A
/// mark on a stream it has no handle for (a starter that marked all three and passed
/// `Stdio::null()` for one) is no terminal: there is nothing to read or write there (review
/// of phase 7.5b Task 6, m-9).
pub fn is_terminal(which: usize) -> bool {
    which <= STDERR && terminal_marks() & (1 << which) != 0 && std_handle(which).is_some()
}

/// Which of [`STD_NAMES`] `name` is, and whether it is the file form of a descriptor.
fn std_name(name: &[u8]) -> Option<(usize, bool)> {
    STD_NAMES.iter().enumerate().find_map(|(which, std)| {
        if name == *std {
            Some((which, false))
        } else if which <= STDERR && name.strip_suffix(FILE_SUFFIX) == Some(std) {
            Some((which, true))
        } else {
            None
        }
    })
}

/// The handle the process was started with under `name`, for the program
/// (`std::os::sumi::startup::take`). A name `std` keeps for itself (`fd:0`–`fd:2` in either
/// form, `debug_log`, `job`, `session`) gives a duplicate with the same rights, so `std`'s own use goes
/// on; `ns` gives a fresh connection to the root of the view (never the start-up one, whose
/// opens `std` makes: ruling G13). Any other name is taken once: `None` after that. `None` is
/// also what a kept name gives when the duplicate or the fresh connection could not be made
/// (out of memory, a full handle table): the program sees no handle, as for a name it was
/// never given. The kept job connection's name gives another connection to its job
/// (`ConnectAgain`), or `None` if the console refuses one (`BUSY`). A listen grant's name waits
/// for a `bind` of another thread that is showing the grants, and gives the grant after it.
pub fn take(name: &[u8]) -> Option<OwnedHandle> {
    if kept_name() == Some(name) {
        return crate::sys::pal::terminal::kept()?.connect_again().ok();
    }
    if let Some((which, file)) = std_name(name) {
        let h = std_handle(which).filter(|_| which > STDERR || is_file(which) == file)?;
        return if which == NS {
            crate::sys::pal::ns::fresh_root().ok()
        } else {
            handle::duplicate(h).ok()
        };
    }
    let _lending = is_listen_grant_name(name).then(|| lock(&LENDING));
    let mut table = lock(&HANDLES);
    let i = table.iter().position(|(n, _)| n == name)?;
    Some(OwnedHandle::from_raw(table.remove(i).1))
}

/// Lends `show` each listen grant the process was started with and has not taken
/// (`net_listen`, `net_listen:1`, ..., in the order they came), one at a time, until it gives
/// an answer: that answer, or `None` if no grant got one. `show` leaves in its argument what is
/// to be put back under the grant's name, as `netd` hands it back in its reply; a grant it does
/// not leave there is gone: `netd` ended before it replied, or this program had no room for the
/// reply in all the time `sumi-net` tries to read it.
///
/// One lock is held over the whole search, so a second thread's `bind` waits for the first
/// one's rather than miss a grant on loan. [`HANDLES`] is not locked while `show` runs: taking
/// any other handle, and [`names`], never wait for `netd`.
pub(crate) fn with_listen_grants<R>(
    mut show: impl FnMut(&mut Option<Handle>) -> Option<R>,
) -> Option<R> {
    let _lending = lock(&LENDING);
    let grants: Vec<Vec<u8>> = lock(&HANDLES)
        .iter()
        .filter(|(name, _)| is_listen_grant_name(name))
        .map(|(name, _)| name.clone())
        .collect();
    grants.iter().find_map(|name| {
        // Looked for by name each time: other handles may be taken meanwhile, which moves it.
        let mut grant = {
            let mut table = lock(&HANDLES);
            let (_, h) = table.iter_mut().find(|(n, _)| n == name)?;
            Some(Handle(crate::mem::replace(h, LENT)))
        };
        let answer = show(&mut grant);
        let mut table = lock(&HANDLES);
        if let Some(i) = table.iter().position(|(n, _)| n == name) {
            match grant {
                Some(h) => table[i].1 = h.0,
                None => drop(table.remove(i)),
            }
        }
        answer
    })
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The names of the handles [`take`] can still give: every one the process was started with
/// but those taken.
pub fn names() -> Vec<Vec<u8>> {
    let table = lock(&HANDLES);
    let mut names: Vec<Vec<u8>> = table.iter().map(|(n, _)| n.clone()).collect();
    names.extend(kept_name().map(<[u8]>::to_vec));
    names
}

/// Reads the bootstrap message and keeps what it holds. `NoMemory` only if the message is
/// larger than the inline buffer and the heap cannot hold it: the process must not go on then,
/// since its handles are still in the unread message.
pub(crate) fn init() -> Result<(), Error> {
    let mut inline = [0u8; SPAWN_NAMES_MAX];
    let mut handles = [Handle(0); SPAWN_MAX_HANDLES];
    let mut info = MsgInfo::default();
    let mut heap: Vec<u8> = Vec::new();
    let mut read = sumi_sys::channel_read(BOOTSTRAP, &mut inline, &mut handles, &mut info);
    let size = info.bytes as usize;
    if read == Err(Error::Invalid) && size > SPAWN_NAMES_MAX {
        heap.try_reserve_exact(size).map_err(|_| Error::NoMemory)?;
        heap.resize(size, 0);
        read = sumi_sys::channel_read(BOOTSTRAP, &mut heap, &mut handles, &mut info);
    }
    // No message (or none this process can read) is no handles and no start-up bytes.
    let (bytes, count) = match read {
        Ok(()) => {
            let _ = sumi_sys::handle_close(BOOTSTRAP);
            let bytes = if heap.is_empty() {
                &inline[..]
            } else {
                &heap[..]
            };
            let count = (info.handles as usize).min(SPAWN_MAX_HANDLES);
            (bytes.get(..info.bytes as usize).unwrap_or(&[]), count)
        }
        Err(_) => (&[][..], 0),
    };
    let (names, start) = split_bootstrap(bytes, count);
    let mut table: Vec<(Vec<u8>, u64)> = names
        .split(|&b| b == 0)
        .zip(&handles[..count])
        .map(|(n, h)| (n.to_vec(), h.0))
        .collect();
    // The job connection `std` keeps, out of the table (`take` gives others to its job).
    let kept = TTY_NAMES.iter().enumerate().find_map(|(i, tty)| {
        let at = table.iter().position(|(n, _)| n == tty)?;
        Some((i, table.remove(at).1))
    });
    if let Some((i, h)) = kept {
        // Relaxed: see `std_handle`.
        KEPT_TTY.store(h, Ordering::Relaxed);
        KEPT_NAME.store(i as u8 + 1, Ordering::Relaxed);
    }
    for (name, h) in &table {
        if let Some((which, file)) = std_name(name) {
            // Relaxed: see `std_handle`.
            STD_HANDLES[which].store(*h, Ordering::Relaxed);
            if let Some(f) = STD_FILES.get(which) {
                f.store(file, Ordering::Relaxed);
            }
        }
    }
    *lock(&HANDLES) = table;

    let startup = Startup::decode(start).unwrap_or_else(|status| {
        if let Some(log) = std_handle(DEBUG_LOG) {
            let text = crate::format!("startup message refused: {}", StatusName(status));
            let _ = sumi_sys::log_write(log, LOG_WARN, &text);
        }
        Startup::empty()
    });
    if kept.is_some() {
        // Relaxed: see `std_handle`.
        MARKS.store(startup.terminal, Ordering::Relaxed);
    }
    let _ = ARGS.set(
        startup
            .args
            .iter()
            .map(|a| OsString::from_vec(a.to_vec()))
            .collect(),
    );
    crate::sys::env::init(
        startup
            .env
            .iter()
            .map(|(k, v)| {
                (
                    OsString::from_vec(k.to_vec()),
                    OsString::from_vec(v.to_vec()),
                )
            })
            .collect(),
    );
    *CWD.write().unwrap_or_else(PoisonError::into_inner) = startup.cwd.to_vec();
    Ok(())
}

/// The arguments the process was started with.
pub fn args() -> Vec<OsString> {
    ARGS.get().cloned().unwrap_or_default()
}

/// The working directory: an absolute path.
pub fn cwd() -> Vec<u8> {
    let cwd = CWD.read().unwrap_or_else(PoisonError::into_inner);
    if cwd.is_empty() {
        b"/".to_vec()
    } else {
        cwd.clone()
    }
}

/// Makes `path` (absolute, resolved: `ns::resolve`) the working directory.
pub fn set_cwd(path: Vec<u8>) {
    *CWD.write().unwrap_or_else(PoisonError::into_inner) = path;
}

/// A protocol status by name, as `sumi-rt`'s warning gives it.
struct StatusName(i32);

impl crate::fmt::Display for StatusName {
    fn fmt(&self, f: &mut crate::fmt::Formatter<'_>) -> crate::fmt::Result {
        match self.0 {
            sumi_proto::BAD_MESSAGE => f.write_str("BAD_MESSAGE"),
            s => match Error::from_code(i64::from(s)) {
                Some(e) => crate::fmt::Debug::fmt(&e, f),
                None => crate::write!(f, "status {s}"),
            },
        }
    }
}
