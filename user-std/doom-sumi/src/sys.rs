//! The Sumi side (on Sumi only): Doom's `main` and the six `DG_*` functions doomgeneric calls,
//! over the screen borrow (spec §9) on the job connection `sumi-posix` kept, and libc for the
//! rest (stderr, `exit`, `nanosleep`, the mark file).
//!
//! The borrow's state is one [`Screen`] behind one lock: Doom calls these from its one thread,
//! and nothing here calls back into Doom or holds the lock across `exit`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::{CStr, c_char, c_int, c_void};

use sumi_abi::{MSG_MAX_HANDLES, SIG_PEER_CLOSED, SIG_READABLE};
use sumi_proto::header::Header;
use sumi_proto::screen::{
    self, ASPECT_4_3, ASPECT_SQUARE, FORMAT_32, Input, LOST, PRESENTED, Present,
};
use sumi_proto::term;
use sumi_rt::supervise::StatusName;
use sumi_rt::sync::Mutex;
use sumi_rt::{
    Error, Handle, MAP_WRITE, MsgInfo, WAIT_FOREVER, call, channel_read, channel_write, clock_get,
    deadline_after, handle_close, quota_create, vm, wait_one,
};

use crate::keys::Keys;

/// The picture Doom draws (`-DDOOMGENERIC_RESX=320 -DDOOMGENERIC_RESY=200`).
const WIDTH: usize = 320;
const HEIGHT: usize = 200;
/// The pages the borrow's quota allows: two 320×200 32-bit buffers (63 pages each), and a
/// little room for a wider stride.
const QUOTA_PAGES: u64 = 128;
/// How long the console may take to answer the borrow.
const BORROW_WAIT_NS: u64 = 10_000_000_000;
/// The frame at which `SUMI_DOOM_MARK`'s file is written: two seconds in, the title screen.
const MARK_FRAME: u64 = 70;
/// What Doom says when a borrow channel closes (ruling 75-L21).
const TAKEN_BACK: &str = "the screen was taken back";
/// Linux's `open` flags (musl's `fcntl.h` on x86_64).
const O_WRONLY: c_int = 0o1;
const O_CREAT: c_int = 0o100;
const O_TRUNC: c_int = 0o1000;

#[repr(C)]
struct Timespec {
    sec: i64,
    nsec: i64,
}

unsafe extern "C" {
    /// doomgeneric's frame, `DOOMGENERIC_RESX` × `DOOMGENERIC_RESY` pixels `0x00RRGGBB`,
    /// allocated by `doomgeneric_Create` before it calls `DG_Init`. Mutable: C assigns it
    /// after Rust's code has started, so it is only ever read through a raw pointer.
    static mut DG_ScreenBuffer: *mut u32;
    fn doomgeneric_Create(argc: c_int, argv: *mut *mut c_char);
    fn doomgeneric_Tick();
    fn getenv(name: *const c_char) -> *const c_char;
    fn exit(code: c_int) -> !;
    fn write(fd: c_int, buf: *const c_void, len: usize) -> isize;
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn nanosleep(request: *const Timespec, remaining: *mut Timespec) -> c_int;
}

/// The borrowed screen.
struct Screen {
    control: Handle,
    input: Handle,
    /// Buffers A and B, mapped writable for the rest of the process: `stride · HEIGHT` pixels.
    buffers: [usize; 2],
    stride: usize,
    /// The buffer the next frame goes into.
    next: usize,
    /// A `PRESENT` was sent and its `PRESENTED` has not come yet.
    waiting: bool,
    /// Frames drawn.
    frame: u64,
    keys: Keys,
    /// `SUMI_DOOM_CRASH_AFTER`.
    crash_after: Option<u64>,
    /// `SUMI_DOOM_MARK`, with its terminating zero.
    mark: Option<Vec<u8>>,
}

static SCREEN: Mutex<Option<Screen>> = Mutex::new(None);

/// Says `doom: <why>` on stderr and exits 1 (libc's `exit`: stdio is flushed).
fn die(why: &str) -> ! {
    let line = format!("doom: {why}\n");
    // SAFETY: `line` is valid for its length; `exit` never returns.
    unsafe {
        write(2, line.as_ptr().cast(), line.len());
        exit(1)
    }
}

/// The environment variable `name` (with its terminating zero), if set.
fn env(name: &CStr) -> Option<&'static [u8]> {
    // SAFETY: `name` is a C string; musl's `getenv` returns null or a C string of the
    // environment, which lives (unchanged: nothing here sets variables) for the process.
    unsafe {
        let value = getenv(name.as_ptr());
        (!value.is_null()).then(|| CStr::from_ptr(value).to_bytes())
    }
}

/// Runs `f` on the borrowed screen; its error if `DG_Init` has not borrowed one.
fn with_screen<R>(f: impl FnOnce(&mut Screen) -> Result<R, String>) -> Result<R, String> {
    let mut guard = SCREEN.lock();
    let screen = guard
        .as_mut()
        .ok_or("DG_Init has not borrowed the screen")?;
    f(screen)
}

/// `BORROW` on `tty` for the whole screen, the buffers mapped.
fn borrow() -> Result<Screen, String> {
    let tty = sumi_posix::tty().ok_or("no console to borrow the screen of (no tty)")?;
    let aspect = match env(c"SUMI_DOOM_ASPECT") {
        Some(b"4:3") => ASPECT_4_3,
        _ => ASPECT_SQUARE,
    };
    let quota = quota_create(QUOTA_PAGES).map_err(|e| format!("a quota: {e:?}"))?;
    let mut request = [0u8; 64];
    let len = term::Borrow(screen::Borrow {
        width: WIDTH as u32,
        height: HEIGHT as u32,
        format: FORMAT_32,
        aspect,
    })
    .encode(&mut request)
    .map_err(|s| format!("Borrow: {}", StatusName(s)))?;
    let mut reply = [0u8; 128];
    let mut handles = [Handle(0); MSG_MAX_HANDLES];
    let info = call(
        tty,
        &mut request[..len],
        &[quota],
        &mut reply,
        &mut handles,
        deadline_after(BORROW_WAIT_NS),
    )
    .map_err(|e| format!("Borrow: {e:?}"))?;
    let reply = &reply[..(info.bytes as usize).min(reply.len())];
    let got = (info.handles as usize).min(handles.len());
    let refused = |why: String| {
        for &h in &handles[..got] {
            let _ = handle_close(h);
        }
        why
    };
    let b = match term::Borrowed::decode(reply) {
        Ok(b) if got == screen::Borrowed::HANDLES => b.0,
        Ok(_) => return Err(refused(format!("Borrow: {got} handles, not 4"))),
        Err(_) => {
            let status = Header::decode(reply).map_or_else(|s| s, |h| h.status);
            return Err(refused(format!(
                "the screen could not be borrowed: {}",
                StatusName(status)
            )));
        }
    };
    if (b.width as usize, b.height as usize) != (WIDTH, HEIGHT) {
        return Err(refused(format!(
            "Borrow: a picture of {}x{}",
            b.width, b.height
        )));
    }
    let stride = b.stride as usize;
    let bytes = (stride * HEIGHT * 4) as u64;
    let mut buffers = [0usize; 2];
    for (i, buffer) in buffers.iter_mut().enumerate() {
        let mapped = vm::map_anywhere(handles[i], bytes, MAP_WRITE);
        // The mapping keeps the object; the handle is not needed.
        let _ = handle_close(handles[i]);
        *buffer = mapped.map_err(|e| format!("map buffer {i}: {e:?}"))? as usize;
    }
    let number = |name: &CStr| {
        env(name)
            .and_then(|v| core::str::from_utf8(v).ok())
            .and_then(|v| v.parse::<u64>().ok())
    };
    Ok(Screen {
        input: handles[2],
        control: handles[3],
        buffers,
        stride,
        next: 0,
        waiting: false,
        frame: 0,
        keys: Keys::new(),
        crash_after: number(c"SUMI_DOOM_CRASH_AFTER"),
        mark: env(c"SUMI_DOOM_MARK").map(|v| [v, b"\0"].concat()),
    })
}

impl Screen {
    /// The top `rows` rows of Doom's frame into buffer `next`.
    fn draw(&mut self, rows: usize) {
        // SAFETY: doomgeneric allocated `DG_ScreenBuffer` (WIDTH · HEIGHT pixels) before
        // `DG_Init`, and draws into it only between our calls; `buffers[next]` maps
        // `stride · HEIGHT` writable pixels of this process for good, which nothing else
        // here refers to while this runs (`dispd` reads them only by a kernel copy).
        let (src, dst) = unsafe {
            let frame = (&raw const DG_ScreenBuffer).read();
            if frame.is_null() {
                return;
            }
            (
                core::slice::from_raw_parts(frame, WIDTH * HEIGHT),
                core::slice::from_raw_parts_mut(
                    self.buffers[self.next] as *mut u32,
                    self.stride * HEIGHT,
                ),
            )
        };
        for (from, to) in src
            .chunks_exact(WIDTH)
            .zip(dst.chunks_exact_mut(self.stride))
            .take(rows)
        {
            to[..WIDTH].copy_from_slice(from);
        }
    }

    /// One frame: drawn into the free buffer, then presented once the one before is shown.
    fn frame(&mut self) -> Result<(), String> {
        self.frame += 1;
        if self.crash_after.is_some_and(|n| self.frame > n) {
            self.draw(HEIGHT / 2);
            crash();
        }
        self.draw(HEIGHT);
        if self.waiting {
            self.control(true)?;
        }
        let mut buf = [0u8; 64];
        let len = Present {
            buffer: self.next as u8,
            rects: Vec::new(),
        }
        .encode(&mut buf)
        .map_err(|s| format!("Present: {}", StatusName(s)))?;
        match channel_write(self.control, &buf[..len], &[]) {
            Ok(()) => {}
            Err(Error::PeerClosed) => return Err(TAKEN_BACK.into()),
            Err(e) => return Err(format!("Present: {e:?}")),
        }
        self.waiting = true;
        self.next ^= 1;
        if self.frame == MARK_FRAME
            && let Some(path) = &self.mark
        {
            mark(path);
        }
        Ok(())
    }

    /// Reads the control channel: `PRESENTED` ends the wait for it, `LOST` releases every
    /// key held (Review Focus 5), `REGAINED` needs nothing (the owed `PRESENTED` follows).
    /// With `until_presented` it waits for `PRESENTED`; else it returns once nothing is queued.
    fn control(&mut self, until_presented: bool) -> Result<(), String> {
        let mut buf = [0u8; 256];
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        loop {
            let mut info = MsgInfo::default();
            match channel_read(self.control, &mut buf, &mut handles, &mut info) {
                Ok(()) => {
                    close_all(&handles, &info);
                    let msg = &buf[..(info.bytes as usize).min(buf.len())];
                    match Header::decode(msg).map(|h| h.ordinal) {
                        Ok(PRESENTED) => {
                            self.waiting = false;
                            if until_presented {
                                return Ok(());
                            }
                        }
                        Ok(LOST) => self.keys.lost(),
                        _ => {}
                    }
                }
                Err(Error::ShouldWait) if until_presented => {
                    wait_one(self.control, SIG_READABLE | SIG_PEER_CLOSED, WAIT_FOREVER)
                        .map_err(|e| format!("control channel: {e:?}"))?;
                }
                Err(Error::ShouldWait) => return Ok(()),
                Err(Error::PeerClosed) => return Err(TAKEN_BACK.into()),
                Err(e) => return Err(format!("control channel: {e:?}")),
            }
        }
    }

    /// Reads the input channel's queued keys into [`Keys`].
    fn input(&mut self) -> Result<(), String> {
        let mut buf = [0u8; 2048];
        let mut handles = [Handle(0); MSG_MAX_HANDLES];
        loop {
            let mut info = MsgInfo::default();
            match channel_read(self.input, &mut buf, &mut handles, &mut info) {
                Ok(()) => {
                    close_all(&handles, &info);
                    let msg = &buf[..(info.bytes as usize).min(buf.len())];
                    // A message that is not `Input` is skipped.
                    if let Ok(Input { events }) = Input::decode(msg) {
                        for e in events {
                            self.keys.event(e.kind, e.code, e.value);
                        }
                    }
                }
                Err(Error::ShouldWait) => return Ok(()),
                Err(Error::PeerClosed) => return Err(TAKEN_BACK.into()),
                Err(e) => return Err(format!("input channel: {e:?}")),
            }
        }
    }
}

/// Closes the handles a message brought (none are expected).
fn close_all(handles: &[Handle], info: &MsgInfo) {
    for &h in &handles[..(info.handles as usize).min(handles.len())] {
        let _ = handle_close(h);
    }
}

/// Crashes on purpose (`SUMI_DOOM_CRASH_AFTER`): a write through a null pointer.
fn crash() -> ! {
    // SAFETY: none: this faults, on purpose; the kernel ends the process.
    unsafe {
        #[cfg(target_arch = "aarch64")]
        core::arch::asm!("str wzr, [{p}]", p = in(reg) 0usize, options(nostack));
        #[cfg(target_arch = "x86_64")]
        core::arch::asm!("mov dword ptr [{p}], 0", p = in(reg) 0usize, options(nostack));
    }
    unreachable!("a write to address 0 faults")
}

/// Writes `frame 70` to the file `path` (zero-terminated); errors are dropped.
fn mark(path: &[u8]) {
    let text = b"frame 70\n";
    // SAFETY: `path` ends in a zero; `text` is valid for its length.
    unsafe {
        let fd = open(
            path.as_ptr().cast(),
            O_WRONLY | O_CREAT | O_TRUNC,
            0o644 as c_int,
        );
        if fd >= 0 {
            write(fd, text.as_ptr().cast(), text.len());
            close(fd);
        }
    }
}

/// C's `main` (musl's `__libc_start_main` calls it): Doom, tick after tick; it ends through
/// `exit` (Quit, an error, or a borrow channel closing).
#[unsafe(no_mangle)]
pub extern "C" fn main(argc: c_int, argv: *mut *mut c_char) -> c_int {
    // Only the no-argument invocation needs the configured default. Keep the
    // writable C strings and pointer array alive for the entire game loop.
    let mut option = *b"-iwad\0";
    let mut path = Vec::new();
    let mut args;
    let (argc, argv) = if argc == 1
        && let Some(iwad) = option_env!("SUMI_IMAGE_IWAD")
    {
        path.extend_from_slice(iwad.as_bytes());
        path.push(0);
        // SAFETY: argc == 1 guarantees the program name at argv[0].
        args = [
            unsafe { *argv },
            option.as_mut_ptr().cast(),
            path.as_mut_ptr().cast(),
            core::ptr::null_mut(),
        ];
        (3, args.as_mut_ptr())
    } else {
        (argc, argv)
    };
    // SAFETY: both vectors provide argc C strings followed by a null pointer.
    unsafe { doomgeneric_Create(argc, argv) };
    loop {
        // SAFETY: doomgeneric's own loop, after `doomgeneric_Create`.
        unsafe { doomgeneric_Tick() };
    }
}

/// Borrows the screen, or says why not and exits.
#[unsafe(no_mangle)]
pub extern "C" fn DG_Init() {
    match borrow() {
        Ok(screen) => *SCREEN.lock() = Some(screen),
        Err(why) => die(&why),
    }
}

/// Shows `DG_ScreenBuffer`.
#[unsafe(no_mangle)]
pub extern "C" fn DG_DrawFrame() {
    if let Err(why) = with_screen(Screen::frame) {
        die(&why);
    }
}

/// Sleeps `ms` milliseconds.
#[unsafe(no_mangle)]
pub extern "C" fn DG_SleepMs(ms: u32) {
    let request = Timespec {
        sec: i64::from(ms / 1000),
        nsec: i64::from(ms % 1000) * 1_000_000,
    };
    // SAFETY: `request` is valid; no remainder is asked for.
    unsafe { nanosleep(&request, core::ptr::null_mut()) };
}

/// Milliseconds on the monotonic clock (since boot; wraps after 49 days, as Doom expects of a
/// 32-bit count).
#[unsafe(no_mangle)]
pub extern "C" fn DG_GetTicksMs() -> u32 {
    (clock_get() / 1_000_000) as u32
}

/// The next key: 1 with `*pressed` and `*key` set, or 0 if none waits.
///
/// # Safety
/// `pressed` and `key` are null or valid for a write (doomgeneric's `I_GetEvent` passes its
/// locals).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DG_GetKey(pressed: *mut c_int, key: *mut u8) -> c_int {
    if pressed.is_null() || key.is_null() {
        return 0;
    }
    let next = with_screen(|s| {
        s.control(false)?;
        s.input()?;
        Ok(s.keys.pop())
    });
    match next {
        Err(why) => die(&why),
        Ok(None) => 0,
        Ok(Some((down, k))) => {
            // SAFETY: both checked non-null; the caller's to write.
            unsafe {
                *pressed = c_int::from(down);
                *key = k;
            }
            1
        }
    }
}

/// Doom's window title: there is no window.
#[unsafe(no_mangle)]
pub extern "C" fn DG_SetWindowTitle(_title: *const c_char) {}
