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
        f
    }
}

impl Space for Fake {
    fn map(&mut self, len: u64) -> Result<u64, i32> {
        self.next_addr += len;
        Ok(self.next_addr - len)
    }

    fn unmap(&mut self, start: u64, len: u64) {
        self.unmapped.push((start, len));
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
        Ok(match self.files.get(path) {
            Some(data) => StatReply {
                size: data.len() as u64,
                kind: kind::FILE,
                uid: 1001,
                gid: 1001,
                mode: 0o644,
                mtime_ns: 3_000_000_005,
            },
            None => StatReply {
                kind: kind::DIR,
                mode: 0o755,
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

    fn exit(&mut self, code: i32) -> ! {
        panic!("exit {code}")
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
    // Nothing is a terminal yet (owner, 2026-12-09: isatty is false until terminal handles).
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
    assert_eq!(call(&mut p, nr::MUNMAP, &[a as u64 + 4096, 4096]), 0);
    assert!(p.os().unmapped.is_empty());
    assert_eq!(call(&mut p, nr::MUNMAP, &[a as u64, 3 * 4096]), 0);
    assert_eq!(p.os().unmapped, [(a as u64, 3 * 4096)]);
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
