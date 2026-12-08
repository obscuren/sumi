//! The start-up message (consoles spec §11.2): the handles the process was started with, by
//! name, then its arguments, environment and working directory. [`init`] reads it once, at
//! start, from the bootstrap channel (`Handle(1)`, closed after), as `sumi-rt`'s `bootstrap`
//! does: into a buffer of `SPAWN_NAMES_MAX` bytes first, and if the message is larger (it
//! carries start-up bytes, up to 64 KiB in all) into one of its size on the heap.
//!
//! A program started without start-up bytes (by `init`, a `no_std` spawner, a test) has no
//! arguments, no environment and working directory `/` (plan 7b Review Focus 1). Malformed
//! bytes from a hostile spawner are that too, with one warning on `debug_log` if the process
//! has one (Review Focus 2): `sumi-proto`'s decoder never panics.

use sumi_abi::{SPAWN_MAX_HANDLES, SPAWN_NAMES_MAX};
use sumi_proto::startup::{Startup, split_bootstrap};
use sumi_sys::{Error, Handle, LOG_WARN, MsgInfo};

use crate::ffi::OsString;
use crate::os::sumi::ffi::OsStringExt;
use crate::sync::atomic::{AtomicU64, Ordering};
use crate::sync::{Mutex, OnceLock, PoisonError, RwLock};

/// The channel end every process starts with, holding its bootstrap message.
const BOOTSTRAP: Handle = Handle(1);

/// The handles the process was started with, under their names.
static HANDLES: Mutex<Vec<(Vec<u8>, u64)>> = Mutex::new(Vec::new());
/// The arguments, the program's own name first (by convention).
static ARGS: OnceLock<Vec<OsString>> = OnceLock::new();
/// The working directory, an absolute path in the process's namespace.
static CWD: RwLock<Vec<u8>> = RwLock::new(Vec::new());

/// The handles `std` itself uses, by name, kept where a write finds them without a lock.
pub const STDIN: usize = 0;
pub const STDOUT: usize = 1;
pub const STDERR: usize = 2;
pub const DEBUG_LOG: usize = 3;
const STD_NAMES: [&[u8]; 4] = [b"fd:0", b"fd:1", b"fd:2", b"debug_log"];
/// The values of the handles [`STD_NAMES`] names; 0: none.
static STD_HANDLES: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// The handle the process was started with under the `which`th of [`STD_NAMES`] (`STDIN`,
/// `STDOUT`, `STDERR`, `DEBUG_LOG`), if any. It stays the start-up table's.
pub fn std_handle(which: usize) -> Option<Handle> {
    // Relaxed: set by `init`, before `main` and before any other thread.
    match STD_HANDLES[which].load(Ordering::Relaxed) {
        0 => None,
        h => Some(Handle(h)),
    }
}

/// Reads the bootstrap message and keeps what it holds. `NoMemory` only if the message is
/// larger than the inline buffer and the heap cannot hold it: the process must not go on then,
/// since its handles are still in the unread message.
pub fn init() -> Result<(), Error> {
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
    let table: Vec<(Vec<u8>, u64)> = names
        .split(|&b| b == 0)
        .zip(&handles[..count])
        .map(|(n, h)| (n.to_vec(), h.0))
        .collect();
    for (which, name) in STD_NAMES.iter().enumerate() {
        if let Some(&(_, h)) = table.iter().find(|(n, _)| n == name) {
            // Relaxed: see `std_handle`.
            STD_HANDLES[which].store(h, Ordering::Relaxed);
        }
    }
    *HANDLES.lock().unwrap_or_else(PoisonError::into_inner) = table;

    let startup = Startup::decode(start).unwrap_or_else(|status| {
        if let Some(log) = std_handle(DEBUG_LOG) {
            let text = crate::format!("startup message refused: {}", StatusName(status));
            let _ = sumi_sys::log_write(log, LOG_WARN, &text);
        }
        Startup::empty()
    });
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

/// Makes `path` (absolute) the working directory.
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
