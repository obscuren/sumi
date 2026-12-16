//! The Sumi side (on Sumi only): [`Sumi`], what [`calls::Os`](crate::calls::Os) asks of the
//! system, over `sumi-rt` (streams, the namespace, the file protocol, memory objects, the
//! clock), and musl's hook `__sumi_syscall`.
//!
//! The process's Linux state is one [`Posix`] behind one lock, taken for each call. A C
//! program has one thread in 7.5 (`clone` is `ENOSYS`), so a call that waits (a read of
//! stdin) holding it stops nothing; the descriptor table's in-use counts (`fd.rs`), with each
//! call setting its file's offset before it lets the descriptor go (`Posix::set_offset`), are
//! what keep a `close` from reaching another call's handle or offset once threads come and the
//! lock is let go around waits.

use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use sumi_abi::{
    MSG_MAX_BYTES, MSG_MAX_HANDLES, SIG_PEER_CLOSED, SIG_READABLE, SIG_SIGNALED, SIG_WRITABLE,
};
use sumi_proto::ctl::Message;
use sumi_proto::dir::{Mkdir, Rename, SetMode, Unlink};
use sumi_proto::file::{READ_MAX, Read, ReadReply, Stat, StatReply, WRITE_MAX, Write, WriteReply};
use sumi_proto::header::{HEADER_LEN, Header};
use sumi_proto::rtc::{GetTime, Time};
use sumi_proto::term::{CurrentModes, GetModes, GetSize, Modes, SetModes, Size};
use sumi_proto::{OK, Status, kind};
use sumi_rt::sync::Mutex;
use sumi_rt::{Error, Handle, MAP_EXEC, MAP_REPLACE, MAP_WRITE, MsgInfo, WAIT_FOREVER};

use crate::calls::{Os, Posix, Road};
use crate::errno::{
    EACCES, EAGAIN, ENOENT, ENOMEM, ENOTDIR, ENOTTY, EPIPE, Errno, from_error, from_status,
};
use crate::mem::{Access, PAGE, Space};

/// The process's Linux state, from `_start`'s [`install`] on.
static POSIX: Mutex<Option<Posix<Sumi>>> = Mutex::new(None);
/// The job connection the process was started with (`tty`), 0 if none.
static TTY: AtomicU64 = AtomicU64::new(0);

/// Where the wall clock is served, and how long its first read may take (`std`'s rule, plan
/// 7c ruling H20).
const RTC_PATH: &str = "/dev/rtc0";
const RTC_READ_NS: u64 = 1_000_000_000;
/// The bytes a reply to `Read` takes at most.
const READ_REPLY_MAX: usize = HEADER_LEN + 4 + READ_MAX;
/// The bytes a `Write` request takes at most.
const WRITE_REQUEST_MAX: usize = HEADER_LEN + 12 + WRITE_MAX;

/// The job connection (`tty`) the process was started with, still this library's: for a C
/// program's Rust library (Task 3's `doom-sumi` borrows the screen through it). `None` if it
/// had none.
pub fn tty() -> Option<Handle> {
    // Relaxed: set once by `_start`, before the C program runs.
    match TTY.load(Ordering::Relaxed) {
        0 => None,
        h => Some(Handle(h)),
    }
}

/// Makes `posix` the process's state and keeps `tty` (`_start`, once).
pub(crate) fn install(posix: Posix<Sumi>, tty: Option<Handle>) {
    // Relaxed: read only after `_start` has gone on to the C program, on the same thread.
    TTY.store(tty.map_or(0, |h| h.0), Ordering::Relaxed);
    *POSIX.lock() = Some(posix);
}

/// musl's system call hook (`arch/x86_64/syscall_arch.h`): the Linux call `n` with its
/// arguments, answered by [`Posix::syscall`]. Called before the thread pointer is set (from
/// `__set_thread_area`), so nothing on this path uses thread-local storage.
#[unsafe(no_mangle)]
pub extern "C" fn __sumi_syscall(n: i64, a: i64, b: i64, c: i64, d: i64, e: i64, f: i64) -> i64 {
    let args = [a, b, c, d, e, f].map(|x| x as u64);
    #[cfg(target_arch = "aarch64")]
    // SAFETY: this is musl's entry point with the original user arguments.
    let (n, args) = match unsafe { crate::calls::arm64::decode(n, args) } {
        Ok(call) => call,
        Err(errno) => return -i64::from(errno),
    };
    match POSIX.lock().as_mut() {
        Some(posix) => posix.syscall(n, args),
        None => -i64::from(crate::errno::ENOSYS),
    }
}

unsafe extern "C" {
    /// musl's `errno` (thread-local, behind the thread pointer `__init_tls` set).
    fn __errno_location() -> *mut core::ffi::c_int;
}

/// `int sumi_interrupt_fd(void)` (`<sumi/interrupt.h>`; phase 7.5b spec §5.4): a descriptor
/// that reads one byte, `0x03`, for each Ctrl+C ([`Posix::interrupt_fd`]); `-1` with `errno`
/// set if there is none (`EBUSY` once given, `ENOENT` with no `ctl`). Called from `main`, after
/// musl's start: `errno` is there.
///
/// In `libc.so` (the feature `dso`) the symbol is `__sumi_interrupt_fd`, and the link
/// (`xtask`'s `libc_so_link_command`, `--defsym`) gives it the name programs bind by: the
/// link hides every symbol of this library (`--exclude-libs=ALL`), a name made by `--defsym`
/// belongs to no library, and so it is exported.
#[cfg_attr(not(feature = "dso"), unsafe(no_mangle))]
#[cfg_attr(feature = "dso", unsafe(export_name = "__sumi_interrupt_fd"))]
pub extern "C" fn sumi_interrupt_fd() -> core::ffi::c_int {
    let got = match POSIX.lock().as_mut() {
        Some(posix) => posix.interrupt_fd(),
        None => Err(crate::errno::ENOSYS),
    };
    got.unwrap_or_else(|errno| {
        // SAFETY: musl's thread pointer is set before `main` runs, so `errno`'s place is the
        // calling thread's, valid and writable.
        unsafe { *__errno_location() = errno };
        -1
    })
}

/// Sumi, for [`Posix`]: the namespace root, the system image as the starter gave it (a
/// marked start's), the job connection and `ctl` the process was started with, and the
/// buffers file requests use.
pub struct Sumi {
    root: Option<Handle>,
    /// The start-up handle `sys`: a connection to the image's root that the starter opened
    /// in its own view ([`Road::Sys`]; invariant A8). [`Posix`] sends a path there only in a
    /// marked process.
    sys: Option<Handle>,
    tty: Option<Handle>,
    ctl: Option<Handle>,
    timer: Option<Handle>,
    read_reply: Vec<u8>,
    write_request: Vec<u8>,
    /// The process's user id and primary group, read once ([`own_identity`]).
    identity: (u32, u32),
}

/// The user id and the group of a process whose own could not be read (no room for a
/// channel): nobody's, as Linux names an id it cannot show. Never root's.
const NOBODY: (u32, u32) = (65534, 65534);

/// This process's user id and primary group, as the kernel stamps them on the messages it
/// writes: read from a message it sends itself through a fresh channel, as
/// `sumi_sys::own_pid` reads the pid. An answer for `getuid` and the start-up vector, never
/// a gate: what the process may do is its handles'.
fn own_identity() -> (u32, u32) {
    let Ok((a, b)) = sumi_rt::channel_create() else {
        return NOBODY;
    };
    let mut info = MsgInfo::default();
    let read = sumi_rt::channel_write(a, b"i", &[])
        .and_then(|()| sumi_rt::channel_read(b, &mut [0; 1], &mut [], &mut info));
    let _ = sumi_rt::handle_close(a);
    let _ = sumi_rt::handle_close(b);
    read.map_or(NOBODY, |()| (info.stamp.uid, info.stamp.gid))
}

impl Sumi {
    /// Over the namespace connection `root` (the start-up `ns`), the image connection `sys`
    /// (the start-up `sys`), the job connection `tty` (the terminal's requests) and the
    /// control channel `ctl` (`sumi_interrupt_fd`).
    pub fn new(
        root: Option<Handle>,
        sys: Option<Handle>,
        tty: Option<Handle>,
        ctl: Option<Handle>,
    ) -> Sumi {
        Sumi {
            root,
            sys,
            tty,
            ctl,
            timer: None,
            read_reply: Vec::new(),
            write_request: Vec::new(),
            identity: own_identity(),
        }
    }

    /// Opens `path` on `road` until `deadline`: through the view's root (`ENOENT` without
    /// one), or below the image connection `sys` (`EACCES` without one: a marked start that
    /// was given no image loads nothing).
    fn open_until(
        &mut self,
        road: Road,
        path: &str,
        flags: u32,
        mode: u16,
        deadline: u64,
    ) -> Result<(Handle, u32), Errno> {
        let root = match road {
            Road::View => self.root.ok_or(ENOENT)?,
            Road::Sys => self.sys.ok_or(EACCES)?,
        };
        sumi_rt::ns::open_mode(root, path, flags, mode, deadline).map_err(from_status)
    }

    /// Opens the directory `dir` on `road`, sends the request `encode` writes on it and waits
    /// for its bare status reply.
    fn dir_request(
        &mut self,
        road: Road,
        dir: &str,
        encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
    ) -> Result<(), Errno> {
        let (conn, node) = self.open_until(road, dir, 0, 0, WAIT_FOREVER)?;
        let result = if node == kind::DIR {
            let mut request = vec![0u8; HEADER_LEN + 2 * (2 + sumi_proto::PATH_MAX) + 2];
            match encode(&mut request) {
                Ok(n) => request_on(
                    conn,
                    &mut request[..n],
                    &mut [0u8; HEADER_LEN],
                    WAIT_FOREVER,
                )
                .map(drop),
                Err(status) => Err(from_status(status)),
            }
        } else {
            Err(ENOTDIR)
        };
        let _ = sumi_rt::handle_close(conn);
        result
    }
}

/// How long the console may take to answer a request on the job connection (`tcgetattr`,
/// `tcsetattr`, `TIOCGWINSZ`): it answers at once, so only a console that dropped its reply
/// (it had no kernel memory to write it: final review M-3) is given up on, with `ETIMEDOUT`,
/// where the program waited for ever before (review of Task 6, m-8). As `std`'s terminal.
const ANSWER_NS: u64 = 10_000_000_000;

/// The deadline of a request to the console made now ([`ANSWER_NS`]).
fn answer_deadline() -> u64 {
    sumi_rt::deadline_after(ANSWER_NS)
}

/// Sends `request` on `conn` and waits until `deadline` for its reply into `reply`; the
/// reply's length. A reply whose status is not OK is that status's errno; handles that come
/// with it are closed.
fn request_on(
    conn: Handle,
    request: &mut [u8],
    reply: &mut [u8],
    deadline: u64,
) -> Result<usize, Errno> {
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let info =
        sumi_rt::call(conn, request, &[], reply, &mut handles, deadline).map_err(from_error)?;
    for &h in &handles[..(info.handles as usize).min(MSG_MAX_HANDLES)] {
        let _ = sumi_rt::handle_close(h);
    }
    let len = (info.bytes as usize).min(reply.len());
    let header = Header::decode(&reply[..len]).map_err(from_status)?;
    if header.status != OK {
        return Err(from_status(header.status));
    }
    Ok(len)
}

impl Space for Sumi {
    fn map(&mut self, len: u64) -> Result<u64, Errno> {
        let vmo = sumi_rt::vmo_create(len).map_err(from_error)?;
        let mapped = sumi_rt::vm::map_anywhere(vmo, len, MAP_WRITE);
        // The mapping holds the object (ruling 75-L3: no handle per mapping).
        let _ = sumi_rt::handle_close(vmo);
        mapped.map_err(from_error)
    }

    fn unmap_range(&mut self, start: u64, len: u64) -> Result<(), Errno> {
        // `NoMemory` (the job has no room for the record of a mapping cut in two) is
        // `ENOMEM`, as Linux answers a `munmap` that would make one mapping too many.
        sumi_rt::vm::unmap_range(start, len).map_err(from_error)
    }

    fn reserve(&mut self, len: u64) -> Result<u64, Errno> {
        // Addresses of the same zone anonymous mappings come from (its start is random
        // for each process: invariant M9), with nothing mapped there.
        sumi_rt::vm::reserve(len).ok_or(ENOMEM)
    }

    fn release(&mut self, start: u64, len: u64) {
        sumi_rt::vm::release(start, len);
    }

    fn unmap_held(&mut self, start: u64, len: u64) -> Result<(), Errno> {
        // The pages go; the addresses stay out of the allocator's hands.
        sumi_rt::vm_unmap(start, len).map_err(from_error)
    }

    fn object(&mut self, len: u64) -> Result<Handle, Errno> {
        sumi_rt::vmo_create(len).map_err(from_error)
    }

    fn write_object(&mut self, object: Handle, offset: u64, bytes: &[u8]) -> Result<(), Errno> {
        sumi_rt::vmo_write(object, offset, bytes).map_err(from_error)
    }

    fn read_object(&mut self, object: Handle, offset: u64, buf: &mut [u8]) -> Result<(), Errno> {
        sumi_rt::vmo_read(object, offset, buf).map_err(from_error)
    }

    fn map_object(
        &mut self,
        object: Handle,
        at: u64,
        offset: u64,
        len: u64,
        access: Access,
        replace: bool,
    ) -> Result<(), Errno> {
        // The kernel asks the handle for the right each flag needs: `MAP_EXEC` works only
        // on an object that carries `EXECUTE`, which only frozen ones do: the system
        // image's (M12) and snapshots (M15).
        let access = match access {
            Access::Read => 0,
            Access::Write => MAP_WRITE,
            Access::Exec => MAP_EXEC,
        };
        let replace = if replace { MAP_REPLACE } else { 0 };
        sumi_rt::vmo_map_range(object, at, offset, len, access | replace).map_err(from_error)
    }
}

impl Os for Sumi {
    fn stream_read(&mut self, h: Handle, buf: &mut [u8], wait: bool) -> Result<usize, Errno> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            match sumi_rt::stream_read(h, buf) {
                Ok(n) => return Ok(n),
                Err(Error::ShouldWait) if wait => {
                    sumi_rt::wait_one(h, SIG_READABLE | SIG_PEER_CLOSED, WAIT_FOREVER)
                        .map_err(from_error)?;
                }
                Err(Error::ShouldWait) => return Err(EAGAIN),
                // The writer is gone and nothing waits: the end.
                Err(Error::PeerClosed) => return Ok(0),
                Err(e) => return Err(from_error(e)),
            }
        }
    }

    fn stream_write(&mut self, h: Handle, buf: &[u8]) -> Result<usize, Errno> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            match sumi_rt::stream_write(h, buf) {
                Ok(n) => return Ok(n),
                Err(Error::ShouldWait) => {
                    sumi_rt::wait_one(h, SIG_WRITABLE | SIG_PEER_CLOSED, WAIT_FOREVER)
                        .map_err(from_error)?;
                }
                Err(Error::PeerClosed) => return Err(EPIPE),
                Err(e) => return Err(from_error(e)),
            }
        }
    }

    fn open(
        &mut self,
        road: Road,
        path: &str,
        flags: u32,
        mode: u16,
    ) -> Result<(Handle, u32), Errno> {
        self.open_until(road, path, flags, mode, WAIT_FOREVER)
    }

    fn read_at(&mut self, conn: Handle, offset: u64, buf: &mut [u8]) -> Result<usize, Errno> {
        let len = buf.len().min(READ_MAX);
        let mut request = [0u8; HEADER_LEN + 12];
        let n = Read {
            offset,
            // At most READ_MAX (32 KiB): fits.
            len: len as u32,
        }
        .encode(&mut request)
        .map_err(from_status)?;
        if self.read_reply.is_empty() {
            self.read_reply = vec![0u8; READ_REPLY_MAX];
        }
        let got = request_on(conn, &mut request[..n], &mut self.read_reply, WAIT_FOREVER)?;
        let bytes = ReadReply::decode(&self.read_reply[..got])
            .map_err(from_status)?
            .bytes;
        if bytes.len() > len {
            return Err(from_status(sumi_proto::BAD_MESSAGE));
        }
        buf[..bytes.len()].copy_from_slice(bytes);
        Ok(bytes.len())
    }

    fn write_at(&mut self, conn: Handle, offset: u64, buf: &[u8]) -> Result<usize, Errno> {
        let bytes = &buf[..buf.len().min(WRITE_MAX)];
        if self.write_request.is_empty() {
            self.write_request = vec![0u8; WRITE_REQUEST_MAX];
        }
        let n = Write { offset, bytes }
            .encode(&mut self.write_request)
            .map_err(from_status)?;
        let mut reply = [0u8; HEADER_LEN + 4];
        let len = request_on(conn, &mut self.write_request[..n], &mut reply, WAIT_FOREVER)?;
        let written = WriteReply::decode(&reply[..len])
            .map_err(from_status)?
            .written as usize;
        if written > bytes.len() {
            return Err(from_status(sumi_proto::BAD_MESSAGE));
        }
        Ok(written)
    }

    fn stat(&mut self, conn: Handle) -> Result<StatReply, Errno> {
        let mut request = [0u8; HEADER_LEN];
        let n = Stat.encode(&mut request).map_err(from_status)?;
        let mut reply = [0u8; StatReply::LEN];
        let len = request_on(conn, &mut request[..n], &mut reply, WAIT_FOREVER)?;
        StatReply::decode(&reply[..len]).map_err(from_status)
    }

    fn file_object(&mut self, conn: Handle) -> Result<Option<(Handle, u64)>, Errno> {
        // `UNSUPPORTED` (`/boot`, `ramfsd`) is `ENOTSUP`: the file is not the image's.
        match sumi_rt::file::get_slice(conn, WAIT_FOREVER).map_err(from_status)? {
            (Some(object), size) => Ok(Some((object, size))),
            (None, _) => Ok(None),
        }
    }

    fn file_snapshot(&mut self, conn: Handle) -> Result<Option<(Handle, u64)>, Errno> {
        // A quota of the file's pages (at least one) from this process's own job, as `std`'s
        // `Command` asks: the snapshot is the process's memory, for as long as it maps it.
        let pages = self.stat(conn)?.size.div_ceil(PAGE).max(1);
        let quota = sumi_rt::quota_create(pages).map_err(from_error)?;
        // The quota goes with the request whatever happens. `UNSUPPORTED` (`/boot`, the
        // image's) is `ENOTSUP`, `ACCESS_DENIED` (no execute bit) `EACCES`; a file that
        // grew past the quota meanwhile, or a job with no room, `ENOMEM`.
        match sumi_rt::file::get_snapshot(conn, quota, WAIT_FOREVER) {
            Ok((Some(object), size)) => Ok(Some((object, size))),
            Ok((None, _)) => Ok(None),
            Err(sumi_proto::NO_SPACE) => Err(ENOMEM),
            Err(status) => Err(from_status(status)),
        }
    }

    fn close(&mut self, h: Handle) {
        let _ = sumi_rt::handle_close(h);
    }

    fn mkdir(&mut self, road: Road, dir: &str, name: &str, mode: u16) -> Result<(), Errno> {
        self.dir_request(road, dir, |b| Mkdir { path: name, mode }.encode(b))
    }

    fn unlink(&mut self, road: Road, dir: &str, name: &str) -> Result<(), Errno> {
        self.dir_request(road, dir, |b| Unlink { path: name }.encode(b))
    }

    fn set_mode(&mut self, road: Road, dir: &str, name: &str, mode: u16) -> Result<(), Errno> {
        self.dir_request(road, dir, |b| SetMode { path: name, mode }.encode(b))
    }

    fn rename(&mut self, road: Road, dir: &str, from: &str, to: &str) -> Result<(), Errno> {
        self.dir_request(road, dir, |b| Rename { from, to }.encode(b))
    }

    fn monotonic_ns(&mut self) -> u64 {
        sumi_rt::clock_get()
    }

    /// The CMOS clock's time less the monotonic time, from `/dev/rtc0` within a second; 0 (and
    /// so 1970 plus the time since boot) if it cannot be read, as `std` on Sumi does.
    fn wall_at_boot_ns(&mut self) -> u64 {
        let deadline = sumi_rt::deadline_after(RTC_READ_NS);
        let Ok((conn, _)) = self.open_until(Road::View, RTC_PATH, 0, 0, deadline) else {
            return 0;
        };
        let mut request = [0u8; HEADER_LEN];
        let mut reply = [0u8; 64];
        let time = GetTime
            .encode(&mut request)
            .map_err(from_status)
            .and_then(|n| request_on(conn, &mut request[..n], &mut reply, deadline))
            .and_then(|len| Time::decode(&reply[..len]).map_err(from_status));
        let _ = sumi_rt::handle_close(conn);
        match time {
            Ok(Time {
                unix_seconds,
                nanos,
            }) if unix_seconds >= 0 => (unix_seconds as u64)
                .saturating_mul(1_000_000_000)
                .saturating_add(u64::from(nanos))
                .saturating_sub(sumi_rt::clock_get()),
            _ => 0,
        }
    }

    fn sleep_until(&mut self, deadline_ns: u64) {
        if self.timer.is_none() {
            self.timer = sumi_rt::timer_create().ok();
        }
        if let Some(timer) = self.timer
            && sumi_rt::timer_set(timer, deadline_ns).is_ok()
        {
            let _ = sumi_rt::wait_one(timer, SIG_SIGNALED, WAIT_FOREVER);
        }
    }

    fn random(&mut self, buf: &mut [u8]) -> Result<(), Errno> {
        sumi_rt::random_get(buf).map_err(from_error)
    }

    fn set_fs_base(&mut self, addr: u64) -> Result<(), Errno> {
        sumi_rt::set_fs_base(addr).map_err(from_error)
    }

    fn identity(&mut self) -> (u32, u32) {
        self.identity
    }

    fn protect(&mut self, start: u64, len: u64) -> Result<(), Errno> {
        sumi_rt::vm_protect(start, len).map_err(from_error)
    }

    fn pid(&mut self) -> u64 {
        sumi_rt::own_pid().unwrap_or(1)
    }

    fn term_modes(&mut self) -> Result<Modes, Errno> {
        let tty = self.tty.ok_or(ENOTTY)?;
        let mut request = [0u8; HEADER_LEN];
        let n = GetModes.encode(&mut request).map_err(from_status)?;
        let mut reply = [0u8; HEADER_LEN + 8];
        let len = request_on(tty, &mut request[..n], &mut reply, answer_deadline())?;
        Ok(CurrentModes::decode(&reply[..len])
            .map_err(from_status)?
            .modes)
    }

    fn set_term_modes(&mut self, modes: Modes) -> Result<(), Errno> {
        let tty = self.tty.ok_or(ENOTTY)?;
        let mut request = [0u8; HEADER_LEN + 8];
        let n = SetModes { modes }
            .encode(&mut request)
            .map_err(from_status)?;
        // A refusal (`UNAVAILABLE`: the job is not in front) is `EIO`.
        request_on(
            tty,
            &mut request[..n],
            &mut [0u8; HEADER_LEN],
            answer_deadline(),
        )
        .map(drop)
    }

    fn term_size(&mut self) -> Result<Size, Errno> {
        let tty = self.tty.ok_or(ENOTTY)?;
        let mut request = [0u8; HEADER_LEN];
        let n = GetSize.encode(&mut request).map_err(from_status)?;
        let mut reply = [0u8; HEADER_LEN + 16];
        let len = request_on(tty, &mut request[..n], &mut reply, answer_deadline())?;
        Size::decode(&reply[..len]).map_err(from_status)
    }

    fn handle_interrupts(&mut self) -> Result<Handle, Errno> {
        let ctl = self.ctl.take().ok_or(ENOENT)?;
        let mut msg = [0u8; HEADER_LEN];
        let sent = Message::HandlesInterrupts
            .encode(&mut msg)
            .map_err(from_status)
            .and_then(|n| sumi_rt::channel_write(ctl, &msg[..n], &[]).map_err(from_error));
        match sent {
            Ok(()) => Ok(ctl),
            Err(e) => {
                let _ = sumi_rt::handle_close(ctl);
                Err(e)
            }
        }
    }

    fn next_interrupt(&mut self, ctl: Handle, wait: bool) -> Result<bool, Errno> {
        let mut buf = [0u8; HEADER_LEN];
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        loop {
            let mut info = MsgInfo::default();
            match sumi_rt::channel_read(ctl, &mut buf, &mut handles, &mut info) {
                Ok(()) => {
                    // Untrusted: handles that came are closed, anything but `Interrupt` let go.
                    for &h in &handles[..(info.handles as usize).min(MSG_MAX_HANDLES)] {
                        let _ = sumi_rt::handle_close(h);
                    }
                    let len = (info.bytes as usize).min(buf.len());
                    if Message::decode(&buf[..len]) == Ok(Message::Interrupt) {
                        return Ok(true);
                    }
                }
                Err(Error::ShouldWait) if wait => {
                    sumi_rt::wait_one(ctl, SIG_READABLE | SIG_PEER_CLOSED, WAIT_FOREVER)
                        .map_err(from_error)?;
                }
                Err(Error::ShouldWait) => return Err(EAGAIN),
                // Too large for a `ctl` message: read into a buffer of its size, let go.
                Err(Error::Invalid) => {
                    let mut big = vec![0u8; (info.bytes as usize).min(MSG_MAX_BYTES)];
                    let mut again = MsgInfo::default();
                    sumi_rt::channel_read(ctl, &mut big, &mut handles, &mut again)
                        .map_err(from_error)?;
                    for &h in &handles[..(again.handles as usize).min(MSG_MAX_HANDLES)] {
                        let _ = sumi_rt::handle_close(h);
                    }
                }
                // The starter is gone: the end.
                Err(Error::PeerClosed) => return Ok(false),
                Err(e) => return Err(from_error(e)),
            }
        }
    }

    fn exit(&mut self, code: i32) -> ! {
        sumi_rt::exit(i64::from(code))
    }
}
