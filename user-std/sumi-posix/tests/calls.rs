//! The Linux system calls over a fake Sumi (`calls::Os`): what musl is answered, and what
//! reaches Sumi for it.

use std::collections::BTreeMap;
use std::ffi::CString;

use sumi_abi::Handle;
use sumi_posix::calls::{Os, Posix, nr};
use sumi_posix::errno::*;
use sumi_posix::fd::{End, Fd};
use sumi_posix::mem::Space;
use sumi_proto::file::StatReply;
use sumi_proto::kind;
use sumi_proto::term::{Modes, Size};

/// The console's modes for the fake's job: cooked to start with.
struct Console(Modes);

impl Default for Console {
    fn default() -> Console {
        Console(Modes::COOKED)
    }
}

impl std::ops::Deref for Console {
    type Target = Modes;
    fn deref(&self) -> &Modes {
        &self.0
    }
}

impl std::ops::DerefMut for Console {
    fn deref_mut(&mut self) -> &mut Modes {
        &mut self.0
    }
}

/// A Sumi with files in memory, streams as byte buffers and a bump allocator of addresses.
#[derive(Default)]
struct Fake {
    files: BTreeMap<String, Vec<u8>>,
    dirs: Vec<String>,
    /// Open connections: handle → path.
    conns: BTreeMap<u64, String>,
    /// What each stream end has written, or has waiting to be read.
    streams: BTreeMap<u64, Vec<u8>>,
    next: u64,
    closed: Vec<u64>,
    next_addr: u64,
    unmapped: Vec<(u64, u64)>,
    fs_base: u64,
    made: Vec<String>,
    /// The console's modes for the job, and whether it refuses `SetModes` (not in front).
    modes: Console,
    refuse_modes: bool,
    set_modes: Vec<Modes>,
    /// Whether the process has a job connection (the terminal's requests).
    has_tty: bool,
    /// `ctl`: whether it is still the library's, the messages written on it, and the
    /// `Interrupt`s queued on it (`None`: the starter closed its end after them).
    ctl: Option<u64>,
    ctl_sent: Vec<&'static str>,
    interrupts: Option<u32>,
    /// The uid and gid the kernel stamps on the process's messages.
    stamp: (u32, u32),
    /// The ranges `vm_protect` was asked to make read-only, and the error it gives if any.
    protected: Vec<(u64, u64)>,
    refuse_protect: Option<i32>,
}

impl Fake {
    fn new() -> Fake {
        let mut f = Fake {
            next: 100,
            next_addr: 0x2000_0000_0000,
            ..Fake::default()
        };
        f.dirs = vec!["/".into(), "/tmp".into(), "/boot".into()];
        f.files
            .insert("/boot/hello".into(), b"hello, file\n".to_vec());
        for h in [10, 11, 12] {
            f.streams.insert(h, Vec::new());
        }
        f.has_tty = true;
        f.ctl = Some(30);
        f.interrupts = Some(0);
        f
    }
}

impl Space for Fake {
    fn map(&mut self, len: u64) -> Result<u64, i32> {
        self.next_addr += len;
        Ok(self.next_addr - len)
    }

    fn unmap_range(&mut self, start: u64, len: u64) -> Result<(), i32> {
        self.unmapped.push((start, len));
        Ok(())
    }
}

impl Os for Fake {
    fn stream_read(&mut self, h: Handle, buf: &mut [u8], _wait: bool) -> Result<usize, i32> {
        let s = self.streams.get_mut(&h.0).ok_or(EBADF)?;
        let n = buf.len().min(s.len());
        buf[..n].copy_from_slice(&s[..n]);
        s.drain(..n);
        Ok(n)
    }

    fn stream_write(&mut self, h: Handle, buf: &[u8]) -> Result<usize, i32> {
        let s = self.streams.get_mut(&h.0).ok_or(EPIPE)?;
        // A small ring: partial writes, which the caller must finish.
        let n = buf.len().min(5);
        s.extend_from_slice(&buf[..n]);
        Ok(n)
    }

    fn open(&mut self, path: &str, flags: u32) -> Result<(Handle, u32), i32> {
        use sumi_proto::dir::{CREATE, EXCLUSIVE, TRUNCATE};
        let kind = if self.dirs.iter().any(|d| d == path) {
            kind::DIR
        } else if self.files.contains_key(path) {
            if flags & CREATE != 0 && flags & EXCLUSIVE != 0 {
                return Err(EEXIST);
            }
            if flags & TRUNCATE != 0 {
                self.files.insert(path.into(), Vec::new());
            }
            kind::FILE
        } else if flags & CREATE != 0 {
            self.files.insert(path.into(), Vec::new());
            kind::FILE
        } else {
            return Err(ENOENT);
        };
        self.next += 1;
        self.conns.insert(self.next, path.into());
        Ok((Handle(self.next), kind))
    }

    fn read_at(&mut self, conn: Handle, offset: u64, buf: &mut [u8]) -> Result<usize, i32> {
        let path = self.conns.get(&conn.0).ok_or(EBADF)?;
        let data = &self.files[path];
        let start = (offset as usize).min(data.len());
        // At most 4 bytes a request, as a server may answer less.
        let n = buf.len().min(data.len() - start).min(4);
        buf[..n].copy_from_slice(&data[start..start + n]);
        Ok(n)
    }

    fn write_at(&mut self, conn: Handle, offset: u64, buf: &[u8]) -> Result<usize, i32> {
        let path = self.conns.get(&conn.0).ok_or(EBADF)?.clone();
        let data = self.files.get_mut(&path).unwrap();
        let end = offset as usize + buf.len();
        if data.len() < end {
            data.resize(end, 0);
        }
        data[offset as usize..end].copy_from_slice(buf);
        Ok(buf.len())
    }

    fn stat(&mut self, conn: Handle) -> Result<StatReply, i32> {
        let path = self.conns.get(&conn.0).ok_or(EBADF)?;
        // Which file it is: by its path here (one file a path), on one server.
        let file_id = 100 + path.len() as u64;
        Ok(match self.files.get(path) {
            Some(data) => StatReply {
                size: data.len() as u64,
                kind: kind::FILE,
                uid: 1001,
                gid: 1001,
                mode: 0o644,
                mtime_ns: 3_000_000_005,
                file_id,
                service_id: SERVICE_ID,
            },
            None => StatReply {
                kind: kind::DIR,
                mode: 0o755,
                file_id,
                service_id: SERVICE_ID,
                ..StatReply::default()
            },
        })
    }

    fn close(&mut self, h: Handle) {
        self.conns.remove(&h.0);
        self.closed.push(h.0);
    }

    fn mkdir(&mut self, dir: &str, name: &str, _mode: u16) -> Result<(), i32> {
        let path = format!("{}/{name}", dir.trim_end_matches('/'));
        if self.dirs.contains(&path) || self.files.contains_key(&path) {
            return Err(EEXIST);
        }
        self.made.push(path.clone());
        self.dirs.push(path);
        Ok(())
    }

    fn unlink(&mut self, dir: &str, name: &str) -> Result<(), i32> {
        let path = format!("{}/{name}", dir.trim_end_matches('/'));
        self.files.remove(&path).map(drop).ok_or(ENOENT)
    }

    fn rename(&mut self, dir: &str, from: &str, to: &str) -> Result<(), i32> {
        let d = dir.trim_end_matches('/');
        let data = self.files.remove(&format!("{d}/{from}")).ok_or(ENOENT)?;
        self.files.insert(format!("{d}/{to}"), data);
        Ok(())
    }

    fn monotonic_ns(&mut self) -> u64 {
        5_000_000_123
    }

    fn wall_at_boot_ns(&mut self) -> u64 {
        1_700_000_000_000_000_000
    }

    fn sleep_until(&mut self, deadline_ns: u64) {
        self.made.push(format!("slept until {deadline_ns}"));
    }

    fn random(&mut self, buf: &mut [u8]) -> Result<(), i32> {
        buf.fill(7);
        Ok(())
    }

    fn set_fs_base(&mut self, addr: u64) -> Result<(), i32> {
        self.fs_base = addr;
        Ok(())
    }

    fn pid(&mut self) -> u64 {
        42
    }

    fn identity(&mut self) -> (u32, u32) {
        self.stamp
    }

    fn protect(&mut self, start: u64, len: u64) -> Result<(), i32> {
        self.protected.push((start, len));
        self.refuse_protect.map_or(Ok(()), Err)
    }

    fn exit(&mut self, code: i32) -> ! {
        panic!("exit {code}")
    }

    fn term_modes(&mut self) -> Result<Modes, i32> {
        if !self.has_tty {
            return Err(ENOTTY);
        }
        Ok(*self.modes)
    }

    fn set_term_modes(&mut self, modes: Modes) -> Result<(), i32> {
        if !self.has_tty {
            return Err(ENOTTY);
        }
        if self.refuse_modes {
            return Err(EIO);
        }
        self.set_modes.push(modes);
        *self.modes = modes;
        Ok(())
    }

    fn term_size(&mut self) -> Result<Size, i32> {
        if !self.has_tty {
            return Err(ENOTTY);
        }
        Ok(Size {
            cols: 160,
            rows: 50,
            width: 1280,
            height: 800,
        })
    }

    fn handle_interrupts(&mut self) -> Result<Handle, i32> {
        let ctl = self.ctl.take().ok_or(ENOENT)?;
        self.ctl_sent.push("HandlesInterrupts");
        Ok(Handle(ctl))
    }

    fn next_interrupt(&mut self, ctl: Handle, wait: bool) -> Result<bool, i32> {
        assert_eq!(ctl, Handle(30));
        match &mut self.interrupts {
            Some(0) if wait => panic!("would wait for ever"),
            Some(0) => Err(EAGAIN),
            Some(n) => {
                *n -= 1;
                Ok(true)
            }
            None => Ok(false),
        }
    }
}

/// A `Posix` over the fake, started in `/tmp` with streams 10 (stdin), 11 and 12.
fn posix() -> Posix<Fake> {
    let mut p = Posix::new(Fake::new(), b"/tmp", false);
    p.fds().insert(Fd::Stream(Handle(10), End::Reader)).unwrap();
    p.fds().insert(Fd::Stream(Handle(11), End::Writer)).unwrap();
    p.fds().insert(Fd::Stream(Handle(12), End::Writer)).unwrap();
    p
}

fn call(p: &mut Posix<Fake>, n: i64, args: &[u64]) -> i64 {
    let mut a = [0u64; 6];
    a[..args.len()].copy_from_slice(args);
    p.syscall(n, a)
}

fn ptr<T>(x: &T) -> u64 {
    x as *const T as u64
}

fn stderr(p: &Posix<Fake>) -> String {
    String::from_utf8(p.os().streams[&12].clone()).unwrap()
}

/// The fake server's id in its `Stat` replies.
const SERVICE_ID: u64 = 0xfeed_0000_0000_0007;
const O_WRONLY: u64 = 1;
const O_RDWR: u64 = 2;
const O_CREAT: u64 = 0o100;
const O_EXCL: u64 = 0o200;
const O_TRUNC: u64 = 0o1000;
const O_APPEND: u64 = 0o2000;

#[test]
fn brk_always_fails() {
    let mut p = posix();
    // Linux's brk answers the break: 0 is no heap, and no request ever moves it, so musl's
    // allocator takes its memory from mmap.
    assert_eq!(call(&mut p, nr::BRK, &[0]), 0);
    for want in [0x1000u64, 0x40_0000, 0x1000_0000_0000] {
        assert_ne!(call(&mut p, nr::BRK, &[want]), want as i64);
    }
    assert!(stderr(&p).is_empty());
}

#[test]
fn unknown_syscall_enosys() {
    let mut p = posix();
    // `clone` and `fork` are unknown in 7.5: never 0 (a child's answer).
    for n in [999, 56, 57, 999, 400] {
        assert_eq!(call(&mut p, n, &[1, 2, 3]), -i64::from(ENOSYS), "{n}");
    }
    // Logged once per number, on stderr.
    assert_eq!(
        stderr(&p),
        "sumi-posix: no syscall 999\nsumi-posix: no syscall 56\nsumi-posix: no syscall 57\nsumi-posix: no syscall 400\n"
    );
    // Some unknown calls are expected and quiet (ruling 75-L16).
    let mut q = posix();
    assert_eq!(call(&mut q, nr::MADVISE, &[0, 4096, 4]), -i64::from(ENOSYS));
    assert_eq!(
        call(&mut q, nr::MREMAP, &[0, 4096, 8192, 1]),
        -i64::from(ENOSYS)
    );
    assert!(stderr(&q).is_empty());
    // Negative or huge numbers too.
    assert_eq!(call(&mut q, -1, &[]), -i64::from(ENOSYS));
    assert_eq!(call(&mut q, i64::MAX, &[]), -i64::from(ENOSYS));
}

#[test]
fn trace_prints_each_number_once() {
    let mut p = posix();
    p.set_trace(true);
    call(&mut p, nr::GETPID, &[]);
    call(&mut p, nr::GETPID, &[]);
    call(&mut p, nr::BRK, &[0]);
    assert_eq!(stderr(&p), "sumi-posix: call 39\nsumi-posix: call 12\n");
}

#[test]
fn signals_and_thread_start_are_answered() {
    let mut p = posix();
    let mut old = [0xffu8; 32];
    assert_eq!(
        call(
            &mut p,
            nr::RT_SIGPROCMASK,
            &[0, 0, old.as_mut_ptr() as u64, 8]
        ),
        0
    );
    assert_eq!(&old[..8], [0; 8]);
    assert_eq!(&old[8..], [0xff; 24]);
    old = [0xff; 32];
    assert_eq!(
        call(
            &mut p,
            nr::RT_SIGACTION,
            &[6, 0, old.as_mut_ptr() as u64, 8]
        ),
        0
    );
    assert_eq!(old, [0; 32]);
    // Linux takes only `sigsetsize == 8` (final review F-M3): any other is `EINVAL`, and
    // nothing past C's object (`struct k_sigaction` is 32 bytes, a mask 8) is written.
    let mut big = [0xffu8; 160];
    for size in [0, 4, 16, 128, u64::MAX] {
        for n in [nr::RT_SIGACTION, nr::RT_SIGPROCMASK] {
            assert_eq!(
                call(&mut p, n, &[6, 0, big.as_mut_ptr() as u64, size]),
                -i64::from(EINVAL),
                "{n} {size}"
            );
            assert_eq!(big, [0xff; 160], "{n} {size}");
        }
    }
    assert_eq!(
        call(&mut p, nr::RT_SIGPROCMASK, &[0, 0, 0, 16]),
        -i64::from(EINVAL)
    );
    assert_eq!(call(&mut p, nr::ARCH_PRCTL, &[0x1002, 0x7000_0000]), 0);
    assert_eq!(p.os().fs_base, 0x7000_0000);
    assert_eq!(
        call(&mut p, nr::ARCH_PRCTL, &[0x1001, 0]),
        -i64::from(EINVAL)
    );
    assert_eq!(call(&mut p, nr::SET_TID_ADDRESS, &[0x1234]), 42);
    assert_eq!(call(&mut p, nr::GETPID, &[]), 42);
    assert_eq!(call(&mut p, nr::MPROTECT, &[0x2000_0000_0000, 4096, 3]), 0);
}

#[test]
fn files_open_write_read_and_close() {
    let mut p = posix();
    let name = CString::new("out.txt").unwrap();
    // Relative to the working directory; the lowest free number.
    let fd = call(
        &mut p,
        nr::OPEN,
        &[name.as_ptr() as u64, O_WRONLY | O_CREAT | O_TRUNC, 0o644],
    );
    assert_eq!(fd, 3);
    let text = b"chello wrote this\n";
    assert_eq!(
        call(&mut p, nr::WRITE, &[3, ptr(&text[0]), text.len() as u64]),
        18
    );
    assert_eq!(p.os().files["/tmp/out.txt"], text);
    // Not readable.
    let mut buf = [0u8; 64];
    assert_eq!(
        call(&mut p, nr::READ, &[3, buf.as_mut_ptr() as u64, 64]),
        -i64::from(EBADF)
    );
    assert_eq!(call(&mut p, nr::CLOSE, &[3]), 0);
    assert_eq!(call(&mut p, nr::CLOSE, &[3]), -i64::from(EBADF));
    // Read back whole, though the server answers 4 bytes at a time.
    let abs = CString::new("/tmp/out.txt").unwrap();
    assert_eq!(
        call(
            &mut p,
            nr::OPENAT,
            &[(-100i64) as u64, abs.as_ptr() as u64, 0]
        ),
        3
    );
    assert_eq!(
        call(&mut p, nr::READ, &[3, buf.as_mut_ptr() as u64, 64]),
        18
    );
    assert_eq!(&buf[..18], text);
    assert_eq!(call(&mut p, nr::READ, &[3, buf.as_mut_ptr() as u64, 64]), 0);
    // Seek back and read again; streams cannot seek.
    assert_eq!(call(&mut p, nr::LSEEK, &[3, (-5i64) as u64, 2]), 13);
    assert_eq!(call(&mut p, nr::READ, &[3, buf.as_mut_ptr() as u64, 64]), 5);
    assert_eq!(&buf[..5], b"this\n");
    assert_eq!(
        call(&mut p, nr::LSEEK, &[3, (-50i64) as u64, 1]),
        -i64::from(EINVAL)
    );
    assert_eq!(call(&mut p, nr::LSEEK, &[1, 0, 1]), -i64::from(ESPIPE));
    // Exclusive creation of what is there.
    assert_eq!(
        call(
            &mut p,
            nr::OPEN,
            &[abs.as_ptr() as u64, O_RDWR | O_CREAT | O_EXCL, 0]
        ),
        -i64::from(EEXIST)
    );
    let missing = CString::new("/tmp/none").unwrap();
    assert_eq!(
        call(&mut p, nr::OPEN, &[missing.as_ptr() as u64, 0, 0]),
        -i64::from(ENOENT)
    );
    assert_eq!(call(&mut p, nr::OPEN, &[0, 0, 0]), -i64::from(EFAULT));
    // The closed connection was closed once; 3 is still open.
    let conns = p.os().closed.clone();
    assert_eq!(conns.len(), 1);
    assert_eq!(call(&mut p, nr::CLOSE, &[3]), 0);
}

#[test]
fn append_writes_at_the_end() {
    let mut p = posix();
    let path = CString::new("/boot/hello").unwrap();
    let fd = call(
        &mut p,
        nr::OPEN,
        &[path.as_ptr() as u64, O_WRONLY | O_APPEND, 0],
    );
    assert_eq!(fd, 3);
    assert_eq!(call(&mut p, nr::WRITE, &[3, ptr(&b"more"[0]), 4]), 4);
    assert_eq!(p.os().files["/boot/hello"], b"hello, file\nmore");
    assert_eq!(
        call(&mut p, nr::FCNTL, &[3, 3]),
        (O_WRONLY | O_APPEND) as i64
    );
    assert_eq!(call(&mut p, nr::FCNTL, &[3, 1]), 0);
    assert_eq!(call(&mut p, nr::FCNTL, &[3, 2, 1]), 0);
    assert_eq!(call(&mut p, nr::FCNTL, &[9, 1]), -i64::from(EBADF));
}

#[test]
fn streams_take_writev_and_readv() {
    let mut p = posix();
    let (a, b) = (b"chello  argc 2", b" argv[1] x\n");
    let iov: [u64; 4] = [ptr(&a[0]), a.len() as u64, ptr(&b[0]), b.len() as u64];
    // The fake ring takes 5 bytes a write: every byte still goes, in order.
    assert_eq!(call(&mut p, nr::WRITEV, &[1, ptr(&iov[0]), 2]), 25);
    assert_eq!(p.os().streams[&11], b"chello  argc 2 argv[1] x\n");
    assert_eq!(
        call(&mut p, nr::WRITEV, &[0, ptr(&iov[0]), 2]),
        -i64::from(EBADF)
    );
    p.os_mut().streams.insert(10, b"typed\n".to_vec());
    let (mut x, mut y) = ([0u8; 4], [0u8; 8]);
    let iov: [u64; 4] = [x.as_mut_ptr() as u64, 4, y.as_mut_ptr() as u64, 8];
    assert_eq!(call(&mut p, nr::READV, &[0, ptr(&iov[0]), 2]), 6);
    assert_eq!((&x, &y[..2]), (b"type", &b"d\n"[..]));
    x = [0; 4];
    // The end of the input reads as 0.
    assert_eq!(call(&mut p, nr::READ, &[0, x.as_mut_ptr() as u64, 4]), 0);
    // Nothing `_start` did not mark is a terminal (phase 7.5b: P7).
    let ws = [0u16; 4];
    for fd in 0..3 {
        assert_eq!(
            call(&mut p, nr::IOCTL, &[fd, 0x5413, ptr(&ws[0])]),
            -i64::from(ENOTTY)
        );
    }
    assert_eq!(
        call(&mut p, nr::IOCTL, &[7, 0x5413, ptr(&ws[0])]),
        -i64::from(EBADF)
    );
}

fn u64_at(st: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(st[o..o + 8].try_into().unwrap())
}

fn u32_at(st: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(st[o..o + 4].try_into().unwrap())
}

#[test]
fn stat_fills_linux_struct_stat() {
    let mut p = posix();
    let mut st = [0u8; 144];
    let path = CString::new("/boot/hello").unwrap();
    assert_eq!(
        call(
            &mut p,
            nr::STAT,
            &[path.as_ptr() as u64, st.as_mut_ptr() as u64]
        ),
        0
    );
    assert_eq!(u32_at(&st, 24), 0o100644); // st_mode: S_IFREG | 0644
    assert_eq!((u32_at(&st, 28), u32_at(&st, 32)), (1001, 1001));
    assert_eq!(u64_at(&st, 48), 12); // st_size
    assert_eq!(u64_at(&st, 16), 1); // st_nlink
    assert_eq!((u64_at(&st, 88), u64_at(&st, 96)), (3, 5)); // st_mtim
    // The connection opened for it is closed.
    assert_eq!(p.os().conns.len(), 0);
    let dir = CString::new("/tmp").unwrap();
    assert_eq!(
        call(
            &mut p,
            nr::STAT,
            &[dir.as_ptr() as u64, st.as_mut_ptr() as u64]
        ),
        0
    );
    assert_eq!(u32_at(&st, 24), 0o040755);
    st = [0; 144];
    assert_eq!(call(&mut p, nr::FSTAT, &[1, st.as_mut_ptr() as u64]), 0);
    assert_eq!(u32_at(&st, 24) & 0o170000, 0o010000); // a stream is a FIFO
    let none = CString::new("/nope").unwrap();
    assert_eq!(
        call(
            &mut p,
            nr::STAT,
            &[none.as_ptr() as u64, st.as_mut_ptr() as u64]
        ),
        -i64::from(ENOENT)
    );
}

/// Phase 7.7 Task 3: a `Stat` reply's `service_id` and `file_id` are `st_dev` and `st_ino`,
/// the pair musl tells files apart by (its loader takes two paths with one pair for one
/// library): the same for `stat` of a path and `fstat` of the file opened there, another for
/// another file, and zeros for what has no file behind it (a stream).
#[test]
fn stat_names_the_file_in_st_dev_and_st_ino() {
    let mut p = posix();
    let ids = |st: &[u8; 144]| (u64_at(st, 0), u64_at(st, 8));
    let stat = |p: &mut Posix<Fake>, path: &str| {
        let mut st = [0u8; 144];
        let path = CString::new(path).unwrap();
        assert_eq!(
            call(p, nr::STAT, &[path.as_ptr() as u64, st.as_mut_ptr() as u64]),
            0
        );
        st
    };
    let hello = stat(&mut p, "/boot/hello");
    assert_eq!(ids(&hello), (SERVICE_ID, 111));
    // Its other fields are where they were.
    assert_eq!(u64_at(&hello, 16), 1);
    assert_eq!(u32_at(&hello, 24), 0o100644);
    assert_eq!(ids(&stat(&mut p, "/boot/hello")), ids(&hello));
    let path = CString::new("/boot/hello").unwrap();
    let fd = call(&mut p, nr::OPEN, &[path.as_ptr() as u64, 0, 0]);
    assert!(fd >= 3, "{fd}");
    let mut st = [0u8; 144];
    assert_eq!(
        call(&mut p, nr::FSTAT, &[fd as u64, st.as_mut_ptr() as u64]),
        0
    );
    assert_eq!(ids(&st), ids(&hello));
    // Another file, and a directory: other pairs.
    p.os_mut().files.insert("/tmp/a".into(), b"x".to_vec());
    assert_eq!(ids(&stat(&mut p, "/tmp/a")), (SERVICE_ID, 106));
    assert_eq!(ids(&stat(&mut p, "/tmp")), (SERVICE_ID, 104));
    // A stream is no file: zeros.
    assert_eq!(call(&mut p, nr::FSTAT, &[1, st.as_mut_ptr() as u64]), 0);
    assert_eq!(ids(&st), (0, 0));
}

#[test]
fn directories_and_names() {
    let mut p = posix();
    let d = CString::new("sub").unwrap();
    assert_eq!(call(&mut p, nr::MKDIR, &[d.as_ptr() as u64, 0o755]), 0);
    assert_eq!(p.os().made, ["/tmp/sub"]);
    assert_eq!(
        call(&mut p, nr::MKDIR, &[d.as_ptr() as u64, 0o755]),
        -i64::from(EEXIST)
    );
    // unlink of a directory is EISDIR.
    assert_eq!(
        call(&mut p, nr::UNLINK, &[d.as_ptr() as u64]),
        -i64::from(EISDIR)
    );
    p.os_mut().files.insert("/tmp/a".into(), b"x".to_vec());
    let (a, b) = (CString::new("/tmp/a").unwrap(), CString::new("b").unwrap());
    assert_eq!(
        call(&mut p, nr::RENAME, &[a.as_ptr() as u64, b.as_ptr() as u64]),
        0
    );
    assert!(p.os().files.contains_key("/tmp/b"));
    assert_eq!(call(&mut p, nr::ACCESS, &[b.as_ptr() as u64, 0]), 0);
    assert_eq!(
        call(&mut p, nr::ACCESS, &[a.as_ptr() as u64, 0]),
        -i64::from(ENOENT)
    );
    assert_eq!(call(&mut p, nr::UNLINK, &[b.as_ptr() as u64]), 0);
    assert!(!p.os().files.contains_key("/tmp/b"));
    let mut buf = [0u8; 8];
    assert_eq!(call(&mut p, nr::GETCWD, &[buf.as_mut_ptr() as u64, 8]), 5);
    assert_eq!(&buf[..5], b"/tmp\0");
    assert_eq!(
        call(&mut p, nr::GETCWD, &[buf.as_mut_ptr() as u64, 4]),
        -i64::from(ERANGE)
    );
    // `..` is resolved lexically, never past the root.
    let up = CString::new("../../boot/hello").unwrap();
    assert_eq!(call(&mut p, nr::ACCESS, &[up.as_ptr() as u64, 0]), 0);
}

#[test]
fn anonymous_memory_only() {
    let mut p = posix();
    const PROT_RW: u64 = 3;
    const ANON_PRIVATE: u64 = 0x22;
    let a = call(
        &mut p,
        nr::MMAP,
        &[0, 3 * 4096, PROT_RW, ANON_PRIVATE, u64::MAX, 0],
    );
    assert_eq!(a, 0x2000_0000_0000);
    // PROT_NONE is mapped too (mallocng then calls mprotect).
    let b = call(&mut p, nr::MMAP, &[0, 4096, 0, ANON_PRIVATE, u64::MAX, 0]);
    assert_eq!(b, a + 3 * 4096);
    assert_eq!(
        call(&mut p, nr::MMAP, &[0, 4096, PROT_RW, 0x02, 3, 0]),
        -i64::from(ENODEV)
    );
    assert_eq!(
        call(&mut p, nr::MMAP, &[0, 4096, PROT_RW, 0x32, u64::MAX, 0]),
        -i64::from(EINVAL)
    );
    assert_eq!(
        call(
            &mut p,
            nr::MMAP,
            &[0, 4096, 4 | PROT_RW, ANON_PRIVATE, u64::MAX, 0]
        ),
        -i64::from(ENOTSUP)
    );
    assert_eq!(
        call(
            &mut p,
            nr::MMAP,
            &[0, 0, PROT_RW, ANON_PRIVATE, u64::MAX, 0]
        ),
        -i64::from(EINVAL)
    );
    // A part of a mapping is unmapped at once (phase 7.7 Task 2), and the rest when it is
    // freed: the two pages around the hole, each once.
    assert_eq!(call(&mut p, nr::MUNMAP, &[a as u64 + 4096, 4096]), 0);
    assert_eq!(p.os().unmapped, [(a as u64 + 4096, 4096)]);
    assert_eq!(call(&mut p, nr::MUNMAP, &[a as u64, 3 * 4096]), 0);
    assert_eq!(
        p.os().unmapped[1..],
        [(a as u64, 4096), (a as u64 + 2 * 4096, 4096)]
    );
    // Not page-aligned, or no length.
    assert_eq!(
        call(&mut p, nr::MUNMAP, &[b as u64 + 1, 4096]),
        -i64::from(EINVAL)
    );
    assert_eq!(call(&mut p, nr::MUNMAP, &[b as u64, 0]), -i64::from(EINVAL));
    assert_eq!(p.os().unmapped.len(), 3);
}

/// Phase 7.7 Task 6: `getuid`, `geteuid`, `getgid` and `getegid` (Linux 102, 107, 104, 108)
/// answer the uid and gid the kernel stamps on the process's own messages. The real and the
/// effective id are the same: Sumi has no set-uid files.
#[test]
fn getuid_and_geteuid_answer_the_stamp() {
    let mut p = posix();
    p.os_mut().stamp = (1002, 100);
    assert_eq!((nr::GETUID, nr::GETEUID), (102, 107));
    assert_eq!((nr::GETGID, nr::GETEGID), (104, 108));
    assert_eq!(call(&mut p, nr::GETUID, &[]), 1002);
    assert_eq!(call(&mut p, nr::GETEUID, &[]), 1002);
    assert_eq!(call(&mut p, nr::GETGID, &[]), 100);
    assert_eq!(call(&mut p, nr::GETEGID, &[]), 100);
    // Root's 0 is an answer like any other, and nothing is written to stderr for the calls.
    p.os_mut().stamp = (0, 0);
    assert_eq!(call(&mut p, nr::GETUID, &[]), 0);
    assert_eq!(call(&mut p, nr::GETEGID, &[]), 0);
    assert_eq!(stderr(&p), "");
}

/// Phase 7.7 Task 6: musl's run-time linker makes a library's RELRO run read-only with
/// `mprotect(start, len, PROT_READ)` after relocating it, and stops the program if that
/// fails. On memory that is not an `mmap` of `sumi-posix`'s own (the program, `libc.so`:
/// what the kernel loaded) the call is the kernel's `vm_protect`, and its error is the
/// call's. On `sumi-posix`'s own mappings, and for any other protection, it stays what it
/// was: accepted and not enforced (musl's allocator maps `PROT_NONE` and then asks for
/// read-write). The full rules are Task 7's.
#[test]
fn mprotect_read_only_outside_own_mappings_is_vm_protect() {
    const PROT_READ: u64 = 1;
    const PROT_RW: u64 = 3;
    const ANON_PRIVATE: u64 = 0x22;
    let mut p = posix();
    let relro = 0x0000_0400_0000_3000u64;
    assert_eq!(call(&mut p, nr::MPROTECT, &[relro, 0x2000, PROT_READ]), 0);
    assert_eq!(p.os().protected, [(relro, 0x2000)]);
    // The length rounds up to whole pages, as Linux's does.
    assert_eq!(call(&mut p, nr::MPROTECT, &[relro, 0x1001, PROT_READ]), 0);
    assert_eq!(p.os().protected[1], (relro, 0x2000));
    // An address inside a page, a length of nothing, a range past the end of memory.
    assert_eq!(
        call(&mut p, nr::MPROTECT, &[relro + 8, 0x1000, PROT_READ]),
        -i64::from(EINVAL)
    );
    assert_eq!(call(&mut p, nr::MPROTECT, &[relro, 0, PROT_READ]), 0);
    assert_eq!(
        call(&mut p, nr::MPROTECT, &[u64::MAX - 0xfff, 0x2000, PROT_READ]),
        -i64::from(ENOMEM)
    );
    assert_eq!(p.os().protected.len(), 2);
    // The kernel's refusal is the call's answer: musl then ends the start.
    p.os_mut().refuse_protect = Some(EINVAL);
    assert_eq!(
        call(&mut p, nr::MPROTECT, &[relro, 0x1000, PROT_READ]),
        -i64::from(EINVAL)
    );
    p.os_mut().refuse_protect = None;
    let asked = p.os().protected.len();
    // Any other protection of such memory is accepted and changes nothing.
    assert_eq!(call(&mut p, nr::MPROTECT, &[relro, 0x1000, PROT_RW]), 0);
    assert_eq!(call(&mut p, nr::MPROTECT, &[relro, 0x1000, 0]), 0);
    assert_eq!(p.os().protected.len(), asked);
    // An `mmap` of the library's own: whatever is asked, nothing reaches the kernel.
    let a = call(
        &mut p,
        nr::MMAP,
        &[0, 3 * 4096, 0, ANON_PRIVATE, u64::MAX, 0],
    ) as u64;
    for prot in [PROT_READ, PROT_RW, 0] {
        assert_eq!(call(&mut p, nr::MPROTECT, &[a + 4096, 4096, prot]), 0);
    }
    // Even a range that only touches one.
    assert_eq!(
        call(&mut p, nr::MPROTECT, &[a - 4096, 2 * 4096, PROT_READ]),
        0
    );
    assert_eq!(p.os().protected.len(), asked);
}

#[test]
fn time_sleep_and_randomness() {
    let mut p = posix();
    let mut ts = [0i64; 2];
    assert_eq!(
        call(&mut p, nr::CLOCK_GETTIME, &[1, ts.as_mut_ptr() as u64]),
        0
    );
    assert_eq!(ts, [5, 123]);
    assert_eq!(
        call(&mut p, nr::CLOCK_GETTIME, &[0, ts.as_mut_ptr() as u64]),
        0
    );
    assert_eq!(ts, [1_700_000_005, 123]);
    assert_eq!(
        call(&mut p, nr::CLOCK_GETTIME, &[2, ts.as_mut_ptr() as u64]),
        -i64::from(EINVAL)
    );
    let req = [1i64, 500];
    assert_eq!(call(&mut p, nr::NANOSLEEP, &[ptr(&req[0]), 0]), 0);
    assert_eq!(p.os().made, ["slept until 6000000623"]);
    let bad = [0i64, 1_000_000_000];
    assert_eq!(
        call(&mut p, nr::NANOSLEEP, &[ptr(&bad[0]), 0]),
        -i64::from(EINVAL)
    );
    let mut r = [0u8; 9];
    assert_eq!(
        call(&mut p, nr::GETRANDOM, &[r.as_mut_ptr() as u64, 9, 0]),
        9
    );
    assert_eq!(r, [7; 9]);
}

/// Final review F-M4: an object of C's that would run past the end of memory is `EFAULT`,
/// never a sum that wraps (each is refused before anything is read).
#[test]
fn objects_past_the_end_of_memory_are_efault() {
    let mut p = posix();
    let end = u64::MAX - 7;
    assert_eq!(call(&mut p, nr::NANOSLEEP, &[end, 0]), -i64::from(EFAULT));
    assert_eq!(call(&mut p, nr::READV, &[0, end, 1]), -i64::from(EFAULT));
    assert_eq!(call(&mut p, nr::WRITEV, &[1, end, 1]), -i64::from(EFAULT));
    let mut buf = [0u8; 4];
    assert_eq!(
        call(
            &mut p,
            nr::GETRANDOM,
            &[buf.as_mut_ptr() as u64, u64::MAX, 0]
        ),
        -i64::from(EFAULT)
    );
    assert!(p.os().made.is_empty());
}

// The terminal (phase 7.5b spec §5.2, §5.4; invariants P4, P7).

const TCGETS: u64 = 0x5401;
const TCSETS: u64 = 0x5402;
const TCSETSW: u64 = 0x5403;
const TCSETSF: u64 = 0x5404;
const TIOCGWINSZ: u64 = 0x5413;
const ICANON: u32 = 0o2;
const ECHO: u32 = 0o10;
const ISIG: u32 = 0o1;
const IEXTEN: u32 = 0o100000;
const OPOST: u32 = 0o1;
const ONLCR: u32 = 0o4;
const ICRNL: u32 = 0o400;
const IXON: u32 = 0o2000;

/// A `Posix` whose descriptors 0–2 `_start` marked terminals (the starter said they are the
/// console's, and gave the job connection).
fn on_terminal() -> Posix<Fake> {
    let mut p = posix();
    for fd in 0..3 {
        p.fds().mark_terminal(fd);
    }
    p
}

/// The kernel termios `TCGETS` writes, read from its 36 bytes (a guard byte after it must stay
/// untouched).
fn tcgets(p: &mut Posix<Fake>, fd: u64) -> [u8; 37] {
    let mut t = [0xAAu8; 37];
    assert_eq!(call(p, nr::IOCTL, &[fd, TCGETS, t.as_mut_ptr() as u64]), 0);
    assert_eq!(t[36], 0xAA, "TCGETS wrote past the kernel's 36 bytes");
    t
}

fn word(t: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(t[4 * i..4 * i + 4].try_into().unwrap())
}

fn set_word(t: &mut [u8], i: usize, v: u32) {
    t[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
}

#[test]
fn tcgets_writes_the_kernel_termios_layout() {
    let mut p = on_terminal();
    let t = tcgets(&mut p, 0);
    // Linux's cooked defaults (`tty_std_termios`): iflag, oflag, cflag, lflag, c_line, c_cc.
    assert_eq!(word(&t, 0), ICRNL | IXON);
    assert_eq!(word(&t, 1), OPOST | ONLCR);
    assert_eq!(word(&t, 2), 0o17 | 0o60 | 0o200 | 0o2000);
    assert_eq!(
        word(&t, 3),
        ISIG | ICANON | ECHO | 0o20 | 0o40 | 0o1000 | 0o4000 | IEXTEN
    );
    assert_eq!(t[16], 0);
    assert_eq!(
        t[17..36],
        [
            3, 0o34, 0o177, 0o25, 4, 0, 1, 0, 0o21, 0o23, 0o32, 0, 0o22, 0o17, 0o27, 0o26, 0, 0, 0
        ]
    );
    // The four mapped bits are the console's: echo off there reads as `ECHO` clear.
    p.os_mut().modes.echo = false;
    p.os_mut().modes.map_newline = false;
    let t = tcgets(&mut p, 1);
    assert_eq!(word(&t, 3) & ECHO, 0);
    assert_eq!(word(&t, 3) & ICANON, ICANON);
    assert_eq!(word(&t, 1), OPOST);
}

#[test]
fn tcsets_maps_the_four_bits() {
    let mut p = on_terminal();
    let mut t = tcgets(&mut p, 0);
    // cfmakeraw's flags, as an editor sets them.
    let (iflag, oflag, lflag) = (word(&t, 0), word(&t, 1), word(&t, 3));
    set_word(&mut t, 3, lflag & !(ICANON | ECHO | ISIG | IEXTEN));
    set_word(&mut t, 1, oflag & !OPOST);
    set_word(&mut t, 0, iflag & !(ICRNL | IXON));
    assert_eq!(call(&mut p, nr::IOCTL, &[0, TCSETSF, t.as_ptr() as u64]), 0);
    assert_eq!(p.os().set_modes, [Modes::RAW]);
    // Each bit alone, through each of the three requests.
    for (req, lflag, oflag, want) in [
        (
            TCSETS,
            ICANON | ECHO,
            OPOST,
            Modes {
                canonical: true,
                echo: true,
                keys_as_events: false,
                map_newline: false,
            },
        ),
        (
            TCSETSW,
            ISIG,
            OPOST | ONLCR,
            Modes {
                canonical: false,
                echo: false,
                keys_as_events: true,
                map_newline: true,
            },
        ),
        (
            TCSETSF,
            ICANON,
            ONLCR,
            Modes {
                canonical: true,
                echo: false,
                keys_as_events: false,
                map_newline: false,
            },
        ),
    ] {
        set_word(&mut t, 3, lflag);
        set_word(&mut t, 1, oflag);
        assert_eq!(call(&mut p, nr::IOCTL, &[2, req, t.as_ptr() as u64]), 0);
        assert_eq!(*p.os().set_modes.last().unwrap(), want, "{req:#x}");
    }
    // A job not in front is refused by the console: `EIO`, as Linux's background `tcsetattr`.
    p.os_mut().refuse_modes = true;
    assert_eq!(
        call(&mut p, nr::IOCTL, &[0, TCSETS, t.as_ptr() as u64]),
        -i64::from(EIO)
    );
    // A bad pointer is `EFAULT`, and nothing is asked of the console.
    p.os_mut().refuse_modes = false;
    let before = p.os().set_modes.len();
    assert_eq!(call(&mut p, nr::IOCTL, &[0, TCSETS, 0]), -i64::from(EFAULT));
    assert_eq!(call(&mut p, nr::IOCTL, &[0, TCGETS, 0]), -i64::from(EFAULT));
    assert_eq!(p.os().set_modes.len(), before);
}

#[test]
fn unmapped_bits_kept_and_reported() {
    let mut p = on_terminal();
    let mut t = tcgets(&mut p, 0);
    // Echo off, and bits the console has no use for: `ECHONL`, `IXON` cleared, `VMIN` 0.
    let lflag = (word(&t, 3) & !ECHO) | 0o100;
    set_word(&mut t, 3, lflag);
    set_word(&mut t, 0, ICRNL);
    t[17 + 6] = 0;
    t[17 + 5] = 9;
    assert_eq!(call(&mut p, nr::IOCTL, &[0, TCSETS, t.as_ptr() as u64]), 0);
    let back = tcgets(&mut p, 0);
    assert_eq!(back[..36], t[..36], "what was set reads back");
    assert!(!p.os().modes.echo);
    // The console's modes win for the four bits (a restore when another program closed).
    *p.os_mut().modes = Modes::COOKED;
    let back = tcgets(&mut p, 0);
    assert_eq!(word(&back, 3), lflag | ECHO);
    assert_eq!((word(&back, 0), back[17 + 6], back[17 + 5]), (ICRNL, 0, 9));
}

#[test]
fn tiocgwinsz_from_get_size() {
    let mut p = on_terminal();
    let mut ws = [0xAAu8; 9];
    assert_eq!(
        call(&mut p, nr::IOCTL, &[1, TIOCGWINSZ, ws.as_mut_ptr() as u64]),
        0
    );
    let half = |i: usize| u16::from_le_bytes([ws[2 * i], ws[2 * i + 1]]);
    // ws_row, ws_col, ws_xpixel, ws_ypixel.
    assert_eq!([half(0), half(1), half(2), half(3)], [50, 160, 1280, 800]);
    assert_eq!(ws[8], 0xAA);
}

#[test]
fn ioctl_enotty_unless_marked() {
    let mut p = posix();
    p.fds().mark_terminal(0);
    let mut buf = [0u8; 64];
    // An unmarked stream (redirected) answers none of them.
    for req in [TCGETS, TCSETS, TCSETSW, TCSETSF, TIOCGWINSZ] {
        for fd in [1, 2] {
            assert_eq!(
                call(&mut p, nr::IOCTL, &[fd, req, buf.as_mut_ptr() as u64]),
                -i64::from(ENOTTY),
                "{fd} {req:#x}"
            );
        }
    }
    // Other requests on a marked one: `TIOCSWINSZ`, `TIOCGPGRP`, `FIONREAD`, `TCFLSH`.
    for req in [0x5414, 0x540F, 0x541B, 0x540B] {
        assert_eq!(
            call(&mut p, nr::IOCTL, &[0, req, buf.as_mut_ptr() as u64]),
            -i64::from(ENOTTY),
            "{req:#x}"
        );
    }
    // A file is never one; a closed descriptor is `EBADF`, and its mark goes with it.
    let path = CString::new("/boot/hello").unwrap();
    let fd = call(&mut p, nr::OPEN, &[path.as_ptr() as u64, 0, 0]) as u64;
    p.fds().mark_terminal(fd as i32);
    assert!(p.fds().is_terminal(fd as i32));
    assert_eq!(call(&mut p, nr::CLOSE, &[fd]), 0);
    assert!(!p.fds().is_terminal(fd as i32));
    assert_eq!(
        call(&mut p, nr::IOCTL, &[fd, TCGETS, buf.as_mut_ptr() as u64]),
        -i64::from(EBADF)
    );
    let fd = call(&mut p, nr::OPEN, &[path.as_ptr() as u64, 0, 0]) as u64;
    assert_eq!(
        call(&mut p, nr::IOCTL, &[fd, TCGETS, buf.as_mut_ptr() as u64]),
        -i64::from(ENOTTY)
    );
    // Marked, but the job connection is gone: what the console path says (`ENOTTY`).
    p.os_mut().has_tty = false;
    assert_eq!(
        call(&mut p, nr::IOCTL, &[0, TCGETS, buf.as_mut_ptr() as u64]),
        -i64::from(ENOTTY)
    );
}

#[test]
fn isatty_true_only_for_marked() {
    // musl's `isatty(fd)` is `ioctl(fd, TIOCGWINSZ, &ws) == 0`.
    let isatty = |p: &mut Posix<Fake>, fd: u64| {
        let mut ws = [0u8; 8];
        call(p, nr::IOCTL, &[fd, TIOCGWINSZ, ws.as_mut_ptr() as u64]) == 0
    };
    let mut p = posix();
    p.fds().mark_terminal(0);
    p.fds().mark_terminal(2);
    let got: Vec<bool> = (0..4).map(|fd| isatty(&mut p, fd)).collect();
    assert_eq!(got, [true, false, true, false]);
}

#[test]
fn interrupt_fd_one_byte_per_interrupt() {
    let mut p = posix();
    p.os_mut().interrupts = Some(2);
    // The lowest free descriptor, after `HandlesInterrupts` went out on `ctl`.
    assert_eq!(p.interrupt_fd(), Ok(3));
    assert_eq!(p.os().ctl_sent, ["HandlesInterrupts"]);
    let mut buf = [0u8; 8];
    for _ in 0..2 {
        assert_eq!(call(&mut p, nr::READ, &[3, buf.as_mut_ptr() as u64, 8]), 1);
        assert_eq!(buf[0], 0x03);
    }
    // Not a writable descriptor, not a terminal.
    assert_eq!(
        call(&mut p, nr::WRITE, &[3, buf.as_ptr() as u64, 1]),
        -i64::from(EBADF)
    );
    assert_eq!(
        call(&mut p, nr::IOCTL, &[3, TCGETS, buf.as_mut_ptr() as u64]),
        -i64::from(ENOTTY)
    );
    // The starter gone: the end.
    p.os_mut().interrupts = None;
    assert_eq!(call(&mut p, nr::READ, &[3, buf.as_mut_ptr() as u64, 8]), 0);
    // Closing it closes `ctl`.
    assert_eq!(call(&mut p, nr::CLOSE, &[3]), 0);
    assert_eq!(p.os().closed, [30]);
}

#[test]
fn interrupt_fd_once() {
    let mut p = posix();
    assert_eq!(p.interrupt_fd(), Ok(3));
    assert_eq!(p.interrupt_fd(), Err(EBUSY));
    assert_eq!(call(&mut p, nr::CLOSE, &[3]), 0);
    // Still once: `ctl` was given over and closed.
    assert_eq!(p.interrupt_fd(), Err(EBUSY));
    assert_eq!(p.os().ctl_sent, ["HandlesInterrupts"]);
    // Without `ctl` there is none to give.
    let mut q = posix();
    q.os_mut().ctl = None;
    assert_eq!(q.interrupt_fd(), Err(ENOENT));
    assert_eq!(q.interrupt_fd(), Err(ENOENT));
}
