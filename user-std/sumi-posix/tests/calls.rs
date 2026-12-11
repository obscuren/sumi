//! The Linux system calls over a fake Sumi (`calls::Os`): what musl is answered, and what
//! reaches Sumi for it.

use std::collections::BTreeMap;
use std::ffi::CString;

use sumi_abi::Handle;
use sumi_posix::calls::{Os, Posix, Road, image_path, nr};
use sumi_posix::errno::*;
use sumi_posix::fd::{End, Fd, File};
use sumi_posix::mem::{Access, Page, Space};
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

/// What the fake was asked to do to the address space, in order (phase 7.7 Task 7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Vm {
    /// `Space::map`: an anonymous mapping of so many bytes, at this address.
    Anon(u64, u64),
    /// `Space::reserve`: the address given, and the length.
    Reserve(u64, u64),
    /// `Space::release`.
    Release(u64, u64),
    /// `Space::unmap_held`.
    UnmapHeld(u64, u64),
    /// `Space::object`: the handle given, and the length.
    Object(u64, u64),
    /// `Space::map_object`.
    Map {
        object: u64,
        at: u64,
        offset: u64,
        len: u64,
        access: Access,
        replace: bool,
    },
}

/// A Sumi with files in memory, streams as byte buffers and a bump allocator of addresses.
/// The files below `/sys` are the system image's: their server shares each as an object
/// (`GetSlice`); the others' servers do not.
///
/// Two roots (phase 7.7 Task 8): the process's view, whose files are kept by their absolute
/// path, and the system image as a marked start's starter gave it (the handle `sys`,
/// [`Road::Sys`]), whose files are kept as [`SYS`] and their path below it. What the view
/// shows at `/sys` and `/bin` is the view's maker's to choose, so the two trees hold
/// different bytes under the same names.
#[derive(Default)]
struct Fake {
    /// Whether the process was started with a `sys` handle.
    has_sys: bool,
    /// Every path request ([`Os::open`], `mkdir`, `unlink`, `rename`), in order: its road
    /// and what was asked, as it was given.
    asks: Vec<(Road, String)>,
    /// Folders of the view outside `/sys` whose server hands out its files' objects too (a
    /// name bound to the image's files, or a server that is not honest).
    shares: Vec<String>,
    /// Every call on the address space but `unmap_range` (see `unmapped`), in order.
    vm: Vec<Vm>,
    /// The objects made (`Space::object`), by handle: what was written into each.
    objects: BTreeMap<u64, Vec<u8>>,
    /// The file objects handed out (`Os::file_object`), by handle: the file's path.
    slices: BTreeMap<u64, String>,
    /// How many times a server was asked for a file's object.
    asked: u32,
    /// What the address-space calls that can fail answer instead of working.
    refuse_vm: Option<i32>,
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
    /// Files of `/tmp` and `/home` whose execute bit the process has (phase 7.8 Task 6):
    /// their server (`ramfsd`) makes a snapshot of them for [`Os::file_snapshot`] and
    /// refuses one of the others (`EACCES`); no other server makes any (`ENOTSUP`).
    executable: Vec<String>,
    /// The snapshots made, by handle: the file's bytes as they were then, in whole pages
    /// (zeros after the file's end).
    snapshots: BTreeMap<u64, Vec<u8>>,
    /// How many times a server was asked for a snapshot.
    snapshot_asked: u32,
    /// How many `Read`s of a file were made ([`Os::read_at`]).
    reads: u32,
    /// The `dir::Open` flags of every [`Os::open`], in order.
    open_flags: Vec<u32>,
    /// Every mode set ([`Os::set_mode`]): the node's path, and the mode.
    chmods: Vec<(String, u16)>,
    /// What [`Os::set_mode`] answers instead of working.
    refuse_set_mode: Option<i32>,
    /// Files another process removes the moment an exclusive create finds them there (the
    /// race between `open`'s exclusive create and its second open: Task 6's review, m1).
    vanish_on_exists: Vec<String>,
    /// A file that is always there for an exclusive create and never there for any other
    /// open (another process making and removing it without end).
    flicker: Option<String>,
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
        f.files.insert(LIBRARY.into(), library());
        f.files.insert(COPY.into(), library());
        f.files.insert("/sys/etc/empty".into(), Vec::new());
        // What the view shows as the image, and the image itself behind `sys`.
        f.dirs.extend(
            [
                "/sys", "/sys/lib", "/bin", SYS, "@sys/lib", "@sys/bin", "@sys/etc",
            ]
            .map(String::from),
        );
        for (path, bytes) in [
            ("/sys/lib/x", VIEWS),
            ("/bin/x", VIEWS),
            ("/tmp/x", VIEWS),
            ("/system/x", VIEWS),
            ("@sys/lib/x", IMAGES),
            ("@sys/bin/x", IMAGES),
        ] {
            f.files.insert(path.into(), bytes.to_vec());
        }
        f.files.insert(format!("{SYS}/lib/libgreet.so"), library());
        for h in [10, 11, 12] {
            f.streams.insert(h, Vec::new());
        }
        f.has_tty = true;
        f.ctl = Some(30);
        f.interrupts = Some(0);
        f
    }
}

impl Fake {
    /// The key of `path` on `road` in `files` and `dirs`, noting the request `what`. A path
    /// for `sys` must be one a directory connection takes (no leading slash, no `.`, `..`
    /// or empty part): anything else is the library's mistake, and fails the test.
    fn key(&mut self, road: Road, path: &str, what: &str) -> Result<String, i32> {
        self.asks.push((road, format!("{what}{path}")));
        match road {
            Road::View => Ok(path.to_string()),
            Road::Sys => {
                assert!(
                    sumi_proto::path::check(path, false).is_ok(),
                    "{path:?} was sent to a directory connection"
                );
                if !self.has_sys {
                    return Err(EACCES);
                }
                Ok(match path {
                    "" => SYS.to_string(),
                    below => format!("{SYS}/{below}"),
                })
            }
        }
    }
}

impl Space for Fake {
    fn map(&mut self, len: u64) -> Result<u64, i32> {
        self.next_addr += len;
        self.vm.push(Vm::Anon(self.next_addr - len, len));
        Ok(self.next_addr - len)
    }

    fn unmap_range(&mut self, start: u64, len: u64) -> Result<(), i32> {
        self.unmapped.push((start, len));
        Ok(())
    }

    fn reserve(&mut self, len: u64) -> Result<u64, i32> {
        self.refuse_vm.map_or(Ok(()), Err)?;
        self.next_addr += len;
        self.vm.push(Vm::Reserve(self.next_addr - len, len));
        Ok(self.next_addr - len)
    }

    fn release(&mut self, start: u64, len: u64) {
        self.vm.push(Vm::Release(start, len));
    }

    fn unmap_held(&mut self, start: u64, len: u64) -> Result<(), i32> {
        self.refuse_vm.map_or(Ok(()), Err)?;
        self.vm.push(Vm::UnmapHeld(start, len));
        Ok(())
    }

    fn object(&mut self, len: u64) -> Result<Handle, i32> {
        self.next += 1;
        self.objects.insert(self.next, vec![0; len as usize]);
        self.vm.push(Vm::Object(self.next, len));
        Ok(Handle(self.next))
    }

    fn write_object(&mut self, object: Handle, offset: u64, bytes: &[u8]) -> Result<(), i32> {
        let data = self.objects.get_mut(&object.0).ok_or(EBADF)?;
        data.get_mut(offset as usize..offset as usize + bytes.len())
            .ok_or(EINVAL)?
            .copy_from_slice(bytes);
        Ok(())
    }

    fn read_object(&mut self, object: Handle, offset: u64, buf: &mut [u8]) -> Result<(), i32> {
        // A slice of the image is the file's bytes and zeros to its last page's end.
        let data = match (
            self.objects.get(&object.0),
            self.snapshots.get(&object.0),
            self.slices.get(&object.0),
        ) {
            (Some(data), _, _) | (_, Some(data), _) => data.clone(),
            (_, _, Some(path)) => {
                let mut data = self.files[path].clone();
                data.resize(data.len().next_multiple_of(PAGE as usize), 0);
                data
            }
            _ => return Err(EBADF),
        };
        let from = offset as usize;
        buf.copy_from_slice(data.get(from..from + buf.len()).ok_or(EINVAL)?);
        Ok(())
    }

    fn map_object(
        &mut self,
        object: Handle,
        at: u64,
        offset: u64,
        len: u64,
        access: Access,
        replace: bool,
    ) -> Result<(), i32> {
        self.refuse_vm.map_or(Ok(()), Err)?;
        assert!(
            self.objects.contains_key(&object.0)
                || self.slices.contains_key(&object.0)
                || self.snapshots.contains_key(&object.0),
            "no object {object:?}"
        );
        self.vm.push(Vm::Map {
            object: object.0,
            at,
            offset,
            len,
            access,
            replace,
        });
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

    fn open(&mut self, road: Road, path: &str, flags: u32) -> Result<(Handle, u32), i32> {
        use sumi_proto::dir::{CREATE, EXCLUSIVE, TRUNCATE};
        self.open_flags.push(flags);
        let path = &self.key(road, path, "")?;
        let path = path.as_str();
        if self.flicker.as_deref() == Some(path) {
            return Err(if flags & EXCLUSIVE != 0 {
                EEXIST
            } else {
                ENOENT
            });
        }
        let kind = if self.dirs.iter().any(|d| d == path) {
            kind::DIR
        } else if self.files.contains_key(path) {
            if flags & CREATE != 0 && flags & EXCLUSIVE != 0 {
                if let Some(at) = self.vanish_on_exists.iter().position(|p| p == path) {
                    self.vanish_on_exists.remove(at);
                    self.files.remove(path);
                }
                return Err(EEXIST);
            }
            if flags & TRUNCATE != 0 {
                self.files.insert(path.into(), Vec::new());
            }
            kind::FILE
        } else if flags & CREATE != 0 {
            // Only in a folder that is there.
            let parent = match path.rsplit_once('/') {
                Some(("", _)) => "/",
                Some((dir, _)) => dir,
                None => SYS,
            };
            if !self.dirs.iter().any(|d| d == parent) {
                return Err(ENOENT);
            }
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
        self.reads += 1;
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

    fn file_object(&mut self, conn: Handle) -> Result<Option<(Handle, u64)>, i32> {
        let path = self.conns.get(&conn.0).ok_or(EBADF)?.clone();
        self.asked += 1;
        let shared = path.starts_with("/sys/")
            || path.starts_with("@sys/")
            || self.shares.iter().any(|dir| path.starts_with(dir));
        if !shared {
            return Err(ENOTSUP);
        }
        let size = self.files.get(&path).ok_or(ENOTSUP)?.len() as u64;
        if size == 0 {
            return Ok(None);
        }
        self.next += 1;
        self.slices.insert(self.next, path);
        Ok(Some((Handle(self.next), size)))
    }

    fn file_snapshot(&mut self, conn: Handle) -> Result<Option<(Handle, u64)>, i32> {
        let path = self.conns.get(&conn.0).ok_or(EBADF)?.clone();
        self.snapshot_asked += 1;
        if !(path.starts_with("/tmp/") || path.starts_with("/home/")) {
            return Err(ENOTSUP);
        }
        if !self.executable.contains(&path) {
            return Err(EACCES);
        }
        let mut frozen = self.files.get(&path).ok_or(ENOENT)?.clone();
        let size = frozen.len() as u64;
        if size == 0 {
            return Ok(None);
        }
        frozen.resize(frozen.len().next_multiple_of(PAGE as usize), 0);
        self.next += 1;
        self.snapshots.insert(self.next, frozen);
        Ok(Some((Handle(self.next), size)))
    }

    fn close(&mut self, h: Handle) {
        self.conns.remove(&h.0);
        self.closed.push(h.0);
    }

    fn set_mode(&mut self, road: Road, dir: &str, name: &str, mode: u16) -> Result<(), i32> {
        let dir = &self.key(road, dir, &format!("set mode {mode:o} of {name} in "))?;
        let path = format!("{}/{name}", dir.trim_end_matches('/'));
        if !self.files.contains_key(&path) && !self.dirs.contains(&path) {
            return Err(ENOENT);
        }
        self.refuse_set_mode.map_or(Ok(()), Err)?;
        self.chmods.push((path, mode));
        Ok(())
    }

    fn mkdir(&mut self, road: Road, dir: &str, name: &str, _mode: u16) -> Result<(), i32> {
        let dir = &self.key(road, dir, &format!("mkdir {name} in "))?;
        let path = format!("{}/{name}", dir.trim_end_matches('/'));
        if self.dirs.contains(&path) || self.files.contains_key(&path) {
            return Err(EEXIST);
        }
        self.made.push(path.clone());
        self.dirs.push(path);
        Ok(())
    }

    fn unlink(&mut self, road: Road, dir: &str, name: &str) -> Result<(), i32> {
        let dir = &self.key(road, dir, &format!("unlink {name} in "))?;
        let path = format!("{}/{name}", dir.trim_end_matches('/'));
        self.files.remove(&path).map(drop).ok_or(ENOENT)
    }

    fn rename(&mut self, road: Road, dir: &str, from: &str, to: &str) -> Result<(), i32> {
        let dir = &self.key(road, dir, &format!("rename {from} to {to} in "))?;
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

/// A library in the fake's system image, and a copy of it outside the image.
const LIBRARY: &str = "/sys/lib/libgreet.so";
const COPY: &str = "/tmp/x.so";

/// The fake's key for the root of the image behind the handle `sys` (no path of the view
/// starts so).
const SYS: &str = "@sys";
/// What a file named `x` holds in the view (`/sys/lib/x`, `/bin/x`, `/tmp/x`, `/system/x`),
/// and what the image's own `lib/x` and `bin/x` hold.
const VIEWS: &[u8] = b"the view's";
const IMAGES: &[u8] = b"the image's own";

/// The library's bytes: two and a half pages, so three pages of file.
fn library() -> Vec<u8> {
    (0..2 * 4096 + 2048).map(|i| (i % 251) as u8).collect()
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

/// Anonymous memory, as musl's allocator asks for it. (Files, fixed places and what is
/// refused: the tests of phase 7.7 Task 7 below.)
#[test]
fn anonymous_memory() {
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
    // A descriptor that is not open; a fixed place that is no reservation; memory to run.
    assert_eq!(
        call(&mut p, nr::MMAP, &[0, 4096, PROT_RW, 0x02, 3, 0]),
        -i64::from(EBADF)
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
        -i64::from(EACCES)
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
/// fails. `PROT_READ` alone is the kernel's `vm_protect` on any memory, and its error is
/// the call's. Phase 7.7 Task 7: write is then refused there (`EACCES`); elsewhere
/// read-write and no protection are accepted and change nothing (musl's allocator maps
/// `PROT_NONE` and then asks for read-write). The rest of the rules:
/// `mprotect_read_is_final`, `mprotect_none_and_back_changes_nothing`.
#[test]
fn mprotect_read_only_is_vm_protect() {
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
    // Write is refused where it was taken away (Task 7), and beside it, like no
    // protection at all, accepted: neither changes anything.
    assert_eq!(
        call(&mut p, nr::MPROTECT, &[relro, 0x1000, PROT_RW]),
        -i64::from(EACCES)
    );
    assert_eq!(
        call(&mut p, nr::MPROTECT, &[relro + 0x2000, 0x1000, PROT_RW]),
        0
    );
    assert_eq!(call(&mut p, nr::MPROTECT, &[relro, 0x1000, 0]), 0);
    assert_eq!(p.os().protected.len(), asked);
    // An `mmap` of the library's own: read-write and none are answered and nothing reaches
    // the kernel (musl's allocator); `PROT_READ` alone is `vm_protect` there too (Task 7:
    // `mprotect_read_is_final`).
    let a = call(
        &mut p,
        nr::MMAP,
        &[0, 3 * 4096, 0, ANON_PRIVATE, u64::MAX, 0],
    ) as u64;
    for prot in [PROT_RW, 0] {
        assert_eq!(call(&mut p, nr::MPROTECT, &[a + 4096, 4096, prot]), 0);
    }
    assert_eq!(p.os().protected.len(), asked);
    assert_eq!(call(&mut p, nr::MPROTECT, &[a + 4096, 4096, PROT_READ]), 0);
    assert_eq!(p.os().protected[asked..], [(a + 4096, 4096)]);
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

// ---- Phase 7.7 Task 7: file `mmap`, `mprotect`, `pread`, `poll`, `/dev/null` ----

const PAGE: u64 = 4096;
const PROT_NONE: u64 = 0;
const PROT_READ: u64 = 1;
const PROT_WRITE: u64 = 2;
const PROT_EXEC: u64 = 4;
const PROT_RW: u64 = PROT_READ | PROT_WRITE;
const PROT_RX: u64 = PROT_READ | PROT_EXEC;
const MAP_SHARED: u64 = 1;
const MAP_PRIVATE: u64 = 2;
const MAP_FIXED: u64 = 0x10;
const MAP_ANON: u64 = 0x20;
/// No descriptor, as C passes -1.
const NO_FD: i64 = -1;

fn err(e: i32) -> i64 {
    -i64::from(e)
}

/// `open(path, flags)`.
fn open(p: &mut Posix<Fake>, path: &str, flags: u64) -> i64 {
    let path = CString::new(path).unwrap();
    call(p, nr::OPEN, &[path.as_ptr() as u64, flags, 0])
}

/// `mmap(addr, len, prot, flags, fd, off)`.
fn mmap(p: &mut Posix<Fake>, addr: u64, len: u64, prot: u64, flags: u64, fd: i64, off: u64) -> i64 {
    call(p, nr::MMAP, &[addr, len, prot, flags, fd as u64, off])
}

/// The pages of the reservation that starts at `at`.
fn pages(p: &Posix<Fake>, at: u64) -> Vec<Page> {
    p.mappings()
        .reservations()
        .into_iter()
        .find(|&(start, _)| start == at)
        .map(|(_, pages)| pages)
        .unwrap_or_else(|| panic!("no reservation at {at:#x}"))
}

/// The handle of the one file object the fake has handed out.
fn slice(p: &Posix<Fake>) -> u64 {
    assert_eq!(p.os().slices.len(), 1, "{:?}", p.os().slices);
    *p.os().slices.keys().next().unwrap()
}

/// musl's linker maps a library in steps (`map_library`): first the library's whole span,
/// from the file, without `MAP_FIXED`; then each further segment at its place inside the
/// span. The first call reserves the span and maps the pages the file has, from the file's
/// own object (the image's: nothing is copied); what the file does not reach stays empty
/// for the fixed calls.
#[test]
fn file_map_reserves_the_span_and_maps_what_exists() {
    use Page::{Hole, Shared};
    let mut p = posix();
    let fd = open(&mut p, LIBRARY, 0);
    assert_eq!(fd, 3);
    // Five pages asked; the file has three (two and a half).
    let a = mmap(&mut p, 0, 5 * PAGE, PROT_READ, MAP_PRIVATE, fd, 0) as u64;
    let lib = slice(&p);
    assert_eq!(
        p.os().vm,
        [
            Vm::Reserve(a, 5 * PAGE),
            Vm::Map {
                object: lib,
                at: a,
                offset: 0,
                len: 3 * PAGE,
                access: Access::Read,
                replace: false
            }
        ]
    );
    assert_eq!(pages(&p, a), [Shared, Shared, Shared, Hole, Hole]);
    // Nothing was copied: no object made, no byte of the file read.
    assert!(p.os().objects.is_empty());
    // The code segment, at its place: the same object's page, to run, in place of the
    // read-only one. The server is not asked again: the object is the descriptor's.
    assert_eq!(
        mmap(
            &mut p,
            a + PAGE,
            PAGE,
            PROT_RX,
            MAP_PRIVATE | MAP_FIXED,
            fd,
            PAGE
        ),
        (a + PAGE) as i64
    );
    assert_eq!(
        p.os().vm[2..],
        [Vm::Map {
            object: lib,
            at: a + PAGE,
            offset: PAGE,
            len: PAGE,
            access: Access::Exec,
            replace: true
        }]
    );
    assert_eq!(p.os().asked, 1);
    // The zero pages after the data: a fresh object, fixed, in the empty part.
    assert_eq!(
        mmap(
            &mut p,
            a + 3 * PAGE,
            2 * PAGE,
            PROT_RW,
            MAP_PRIVATE | MAP_FIXED | MAP_ANON,
            NO_FD,
            0
        ),
        (a + 3 * PAGE) as i64
    );
    let zero = *p.os().objects.keys().next().unwrap();
    assert_eq!(
        p.os().vm[3..],
        [
            Vm::Object(zero, 2 * PAGE),
            Vm::Map {
                object: zero,
                at: a + 3 * PAGE,
                offset: 0,
                len: 2 * PAGE,
                access: Access::Write,
                replace: true
            }
        ]
    );
    // Its handle is closed: the mapping keeps the object.
    assert_eq!(p.os().closed, [zero]);
    assert_eq!(
        pages(&p, a),
        [Shared, Shared, Shared, Page::Private, Page::Private]
    );
    // From an offset: the file's pages from there on.
    let b = mmap(&mut p, 0, 4 * PAGE, PROT_READ, MAP_PRIVATE, fd, PAGE) as u64;
    assert_eq!(
        p.os().vm[5..],
        [
            Vm::Reserve(b, 4 * PAGE),
            Vm::Map {
                object: lib,
                at: b,
                offset: PAGE,
                len: 2 * PAGE,
                access: Access::Read,
                replace: false
            }
        ]
    );
    assert_eq!(pages(&p, b), [Shared, Shared, Hole, Hole]);
    // A length inside a page is its whole page; an offset past the file maps nothing.
    let c = mmap(&mut p, 0, 100, PROT_READ, MAP_SHARED, fd, 2 * PAGE) as u64;
    assert_eq!(pages(&p, c), [Shared]);
    let d = mmap(&mut p, 0, 2 * PAGE, PROT_READ, MAP_PRIVATE, fd, 8 * PAGE) as u64;
    assert_eq!(p.os().vm[9..], [Vm::Reserve(d, 2 * PAGE)]);
    assert_eq!(pages(&p, d), [Hole, Hole]);
    // An offset inside a page, a length of nothing: Linux's `EINVAL`, and nothing asked.
    let asked = p.os().vm.len();
    assert_eq!(
        mmap(&mut p, 0, PAGE, PROT_READ, MAP_PRIVATE, fd, 8),
        err(EINVAL)
    );
    assert_eq!(
        mmap(&mut p, 0, 0, PROT_READ, MAP_PRIVATE, fd, 0),
        err(EINVAL)
    );
    assert_eq!(p.os().vm.len(), asked);
    // An empty file of the image has no object: a span with nothing in it.
    let empty = open(&mut p, "/sys/etc/empty", 0);
    let e = mmap(&mut p, 0, PAGE, PROT_RX, MAP_PRIVATE, empty, 0) as u64;
    assert_eq!(p.os().vm[asked..], [Vm::Reserve(e, PAGE)]);
    assert_eq!(pages(&p, e), [Hole]);
    // Closing the descriptor closes its connection and its object's handle; the mappings
    // stay (they keep the object), and nothing is unmapped.
    let before = p.os().vm.len();
    assert_eq!(call(&mut p, nr::CLOSE, &[fd as u64]), 0);
    assert_eq!(p.os().closed[1..], [101, lib]);
    assert_eq!(p.os().vm.len(), before);
    assert_eq!(pages(&p, b), [Shared, Shared, Hole, Hole]);
    // The address allocator refusing the span is `ENOMEM`, and a mapping the kernel refuses
    // gives the span back.
    let fd = open(&mut p, LIBRARY, 0);
    p.os_mut().refuse_vm = Some(ENOMEM);
    assert_eq!(
        mmap(&mut p, 0, PAGE, PROT_READ, MAP_PRIVATE, fd, 0),
        err(ENOMEM)
    );
    assert_eq!(p.os().vm.len(), before);
}

/// Review Focus 4: a fixed mapping goes only where this process reserved a span itself, a
/// whole range inside one reservation. Anywhere else (the program, `libc.so`, the stack,
/// the allocator's memory, addresses nobody has) it is `EINVAL`, and nothing reaches the
/// system: no page is replaced, no object made, no server asked.
#[test]
fn fixed_only_inside_a_reservation() {
    let mut p = posix();
    let fd = open(&mut p, LIBRARY, 0);
    let anon = mmap(
        &mut p,
        0,
        4 * PAGE,
        PROT_RW,
        MAP_PRIVATE | MAP_ANON,
        NO_FD,
        0,
    ) as u64;
    let a = mmap(&mut p, 0, 2 * PAGE, PROT_READ, MAP_PRIVATE, fd, 0) as u64;
    let b = mmap(&mut p, 0, 2 * PAGE, PROT_READ, MAP_PRIVATE, fd, 0) as u64;
    // The two reservations lie next to each other.
    assert_eq!(b, a + 2 * PAGE);
    let second = open(&mut p, LIBRARY, 0);
    let (vm, asked, objects) = (p.os().vm.clone(), p.os().asked, p.os().objects.len());
    let fixed_anon = MAP_PRIVATE | MAP_FIXED | MAP_ANON;
    for (addr, len) in [
        // Outside any: the program's own image, the stack's zone, nothing at all.
        (0x0000_0400_0000_0000, PAGE),
        (0x0000_7fff_ffff_0000, PAGE),
        (PAGE, PAGE),
        // Over an anonymous `mmap`, which is no reservation: whole, a part, its edge.
        (anon, 4 * PAGE),
        (anon + PAGE, PAGE),
        (anon + 3 * PAGE, 2 * PAGE),
        // Across two reservations, though every address is reserved.
        (a + PAGE, 2 * PAGE),
        (a, 4 * PAGE),
        // Past the end of one, and from before its start.
        (b + PAGE, 2 * PAGE),
        (anon + 3 * PAGE, 3 * PAGE),
        // Inside a page, or so long it wraps.
        (a + 8, PAGE),
        (a, u64::MAX - PAGE),
    ] {
        for (prot, flags, fd) in [
            (PROT_RW, fixed_anon, NO_FD),
            (PROT_NONE, fixed_anon, NO_FD),
            (PROT_READ, MAP_PRIVATE | MAP_FIXED, second),
            (PROT_RX, MAP_PRIVATE | MAP_FIXED, second),
            (PROT_RW, MAP_PRIVATE | MAP_FIXED, second),
            (PROT_READ, MAP_SHARED | MAP_FIXED, fd),
        ] {
            assert_eq!(
                mmap(&mut p, addr, len, prot, flags, fd, 0),
                err(EINVAL),
                "{addr:#x} {len:#x} prot {prot} flags {flags:#x}"
            );
        }
    }
    // `MAP_FIXED_NOREPLACE` is not known: refused, inside a reservation too.
    assert_eq!(
        mmap(
            &mut p,
            a,
            PAGE,
            PROT_RW,
            MAP_PRIVATE | MAP_ANON | 0x10_0000,
            NO_FD,
            0
        ),
        err(EINVAL)
    );
    assert_eq!(p.os().vm, vm);
    assert_eq!((p.os().asked, p.os().objects.len()), (asked, objects));
    assert!(p.os().unmapped.is_empty() && p.os().protected.is_empty());
    // Inside one, to its last page: mapped in place of what is there.
    assert_eq!(
        mmap(&mut p, a + PAGE, PAGE, PROT_RW, fixed_anon, NO_FD, 0),
        (a + PAGE) as i64
    );
    assert!(matches!(
        p.os().vm[vm.len()..],
        [
            Vm::Object(o, PAGE),
            Vm::Map { object, at, offset: 0, len: PAGE, access: Access::Write, replace: true }
        ] if o == object && at == a + PAGE
    ));
    assert_eq!(pages(&p, a), [Page::Shared, Page::Private]);
    // A page a `munmap` took is still the reservation's: a fixed mapping may go there.
    assert_eq!(call(&mut p, nr::MUNMAP, &[b, PAGE]), 0);
    assert_eq!(pages(&p, b), [Page::Gone, Page::Shared]);
    assert_eq!(
        mmap(
            &mut p,
            b,
            PAGE,
            PROT_READ,
            MAP_PRIVATE | MAP_FIXED,
            fd,
            PAGE
        ),
        b as i64
    );
    assert_eq!(pages(&p, b), [Page::Shared, Page::Shared]);
    // Once the whole reservation is unmapped its addresses are nobody's: `EINVAL` again.
    assert_eq!(call(&mut p, nr::MUNMAP, &[b, 2 * PAGE]), 0);
    let vm = p.os().vm.clone();
    assert_eq!(
        mmap(&mut p, b, PAGE, PROT_RW, fixed_anon, NO_FD, 0),
        err(EINVAL)
    );
    assert_eq!(p.os().vm, vm);
}

/// A file mapped to write, privately (a library's data segment): a fresh object of this
/// process's own with the file's bytes read in. The file's object is not asked for and the
/// file is never written.
#[test]
fn private_writable_file_map_copies() {
    let mut p = posix();
    let file = library();
    for path in [LIBRARY, COPY] {
        let fd = open(&mut p, path, 0);
        let seen = p.os().vm.len();
        let a = mmap(&mut p, 0, 3 * PAGE, PROT_RW, MAP_PRIVATE, fd, 0) as u64;
        let object = *p.os().objects.keys().next_back().unwrap();
        assert_eq!(
            p.os().vm[seen..],
            [
                Vm::Reserve(a, 3 * PAGE),
                Vm::Object(object, 3 * PAGE),
                Vm::Map {
                    object,
                    at: a,
                    offset: 0,
                    len: 3 * PAGE,
                    access: Access::Write,
                    replace: false
                }
            ],
            "{path}"
        );
        // The file's bytes, then zeros to the end of the last page.
        let mut want = file.clone();
        want.resize(3 * PAGE as usize, 0);
        assert_eq!(p.os().objects[&object], want);
        assert_eq!(p.os().closed.last(), Some(&object));
        assert_eq!(pages(&p, a), [Page::Private; 3]);
        // A segment at its place, from an offset: the bytes from there on, replacing what
        // the first call mapped.
        let seen = p.os().vm.len();
        assert_eq!(
            mmap(
                &mut p,
                a + PAGE,
                2 * PAGE,
                PROT_RW,
                MAP_PRIVATE | MAP_FIXED,
                fd,
                PAGE
            ),
            (a + PAGE) as i64
        );
        let object = *p.os().objects.keys().next_back().unwrap();
        assert_eq!(
            p.os().vm[seen..],
            [
                Vm::Object(object, 2 * PAGE),
                Vm::Map {
                    object,
                    at: a + PAGE,
                    offset: 0,
                    len: 2 * PAGE,
                    access: Access::Write,
                    replace: true
                }
            ]
        );
        let mut want = file[PAGE as usize..].to_vec();
        want.resize(2 * PAGE as usize, 0);
        assert_eq!(p.os().objects[&object], want);
        // A length inside a page is its whole page, with the file's bytes (as on Linux).
        let b = mmap(&mut p, 0, 100, PROT_RW, MAP_PRIVATE, fd, 0) as u64;
        let object = *p.os().objects.keys().next_back().unwrap();
        assert_eq!(p.os().objects[&object], file[..PAGE as usize]);
        assert_eq!(pages(&p, b), [Page::Private]);
        assert_eq!(call(&mut p, nr::CLOSE, &[fd as u64]), 0);
    }
    // No server was asked for a file's object, and neither file changed.
    assert_eq!(p.os().asked, 0);
    assert_eq!(
        (&p.os().files[LIBRARY], &p.os().files[COPY]),
        (&file, &file)
    );
    // A fixed range that passes the file's end (a data segment whose zero part is larger
    // than a page): the file's pages are mapped, and what was mapped past them is taken
    // away, as on Linux those pages belong to the new mapping and hold nothing.
    let fd = open(&mut p, LIBRARY, 0);
    let a = mmap(&mut p, 0, 6 * PAGE, PROT_READ, MAP_PRIVATE, fd, 0) as u64;
    let seen = p.os().vm.len();
    assert_eq!(
        mmap(
            &mut p,
            a + PAGE,
            4 * PAGE,
            PROT_RW,
            MAP_PRIVATE | MAP_FIXED,
            fd,
            2 * PAGE
        ),
        (a + PAGE) as i64
    );
    let object = *p.os().objects.keys().next_back().unwrap();
    assert_eq!(
        p.os().vm[seen..],
        [
            Vm::Object(object, PAGE),
            Vm::Map {
                object,
                at: a + PAGE,
                offset: 0,
                len: PAGE,
                access: Access::Write,
                replace: true
            },
            Vm::UnmapHeld(a + 2 * PAGE, 3 * PAGE)
        ]
    );
    use Page::{Hole, Private, Shared};
    assert_eq!(pages(&p, a), [Shared, Private, Hole, Hole, Hole, Hole]);
    // A descriptor not open for reading cannot be mapped (Linux's `EACCES`).
    let wo = open(&mut p, COPY, O_WRONLY);
    let seen = p.os().vm.len();
    assert_eq!(
        mmap(&mut p, 0, PAGE, PROT_RW, MAP_PRIVATE, wo, 0),
        err(EACCES)
    );
    assert_eq!(
        mmap(&mut p, 0, PAGE, PROT_READ, MAP_PRIVATE, wo, 0),
        err(EACCES)
    );
    assert_eq!(p.os().vm.len(), seen);
}

/// The handle of the one snapshot the fake has made.
fn snapshot(p: &Posix<Fake>) -> u64 {
    assert_eq!(p.os().snapshots.len(), 1, "{:?}", p.os().snapshots.keys());
    *p.os().snapshots.keys().next().unwrap()
}

/// Phase 7.8 Task 6 (ruling 78-D17, invariant P11): a file of `/tmp` or a home whose server
/// makes a snapshot of it (`ramfsd`, for a process with the file's execute bit) maps to run
/// from that snapshot, in place, as a file of the image maps from its own object: the
/// server is asked for its own object first (`GetSlice`, which `ramfsd` has not), then for
/// the snapshot. Nothing is read from the file and nothing is copied.
#[test]
fn snapshot_file_maps_executable_from_it() {
    use Page::{Hole, Shared};
    const HOME: &str = "/home/test/libgreet.so";
    let mut p = posix();
    p.os_mut()
        .dirs
        .extend(["/home".into(), "/home/test".into()]);
    p.os_mut().files.insert(HOME.into(), library());
    p.os_mut().executable.extend([COPY.into(), HOME.into()]);
    let fd = open(&mut p, COPY, 0);
    let a = mmap(&mut p, 0, 5 * PAGE, PROT_RX, MAP_PRIVATE, fd, 0) as u64;
    let snap = snapshot(&p);
    assert_eq!(
        p.os().vm,
        [
            Vm::Reserve(a, 5 * PAGE),
            Vm::Map {
                object: snap,
                at: a,
                offset: 0,
                len: 3 * PAGE,
                access: Access::Exec,
                replace: false
            }
        ]
    );
    assert_eq!(pages(&p, a), [Shared, Shared, Shared, Hole, Hole]);
    assert_eq!((p.os().asked, p.os().snapshot_asked), (1, 1));
    assert_eq!(p.os().reads, 0);
    assert!(p.os().objects.is_empty());
    // The code segment at its place, and a shared mapping to run alone: the same
    // snapshot's pages, and the server is not asked again.
    assert_eq!(
        mmap(
            &mut p,
            a + PAGE,
            PAGE,
            PROT_RX,
            MAP_PRIVATE | MAP_FIXED,
            fd,
            PAGE
        ),
        (a + PAGE) as i64
    );
    assert_eq!(
        p.os().vm.last(),
        Some(&Vm::Map {
            object: snap,
            at: a + PAGE,
            offset: PAGE,
            len: PAGE,
            access: Access::Exec,
            replace: true
        })
    );
    let b = mmap(&mut p, 0, PAGE, PROT_EXEC, MAP_SHARED, fd, 2 * PAGE) as u64;
    assert_eq!(
        p.os().vm.last(),
        Some(&Vm::Map {
            object: snap,
            at: b,
            offset: 2 * PAGE,
            len: PAGE,
            access: Access::Exec,
            replace: false
        })
    );
    assert_eq!((p.os().asked, p.os().snapshot_asked), (1, 1));
    // Its pages are never written: `mprotect` gives neither write nor anything else.
    assert_eq!(call(&mut p, nr::MPROTECT, &[a, PAGE, PROT_RW]), err(EACCES));
    assert!(p.os().protected.is_empty());
    assert_eq!(p.os().reads, 0);
    // A file in a home: the same.
    let fd = open(&mut p, HOME, 0);
    let c = mmap(&mut p, 0, 3 * PAGE, PROT_RX, MAP_PRIVATE, fd, 0) as u64;
    assert_eq!(pages(&p, c), [Shared, Shared, Shared]);
    assert_eq!(p.os().snapshots.len(), 2);
    assert_eq!(p.os().reads, 0);
}

/// R1 for libraries, phase 7.8 (invariant P11): a file whose server makes no snapshot of it
/// (`EACCES` from `ramfsd`: the process lacks the execute bit; `ENOTSUP` from `/boot`, which
/// makes none) never maps to run, whatever its bytes are. Read-only it is a private copy
/// read from the file, which is never writable. Each server is asked once for each request,
/// and the answer is the descriptor's.
#[test]
fn refused_snapshot_never_maps_executable() {
    let mut p = posix();
    for path in [COPY, "/boot/hello"] {
        let fd = open(&mut p, path, 0);
        let (seen, asked) = (p.os().vm.len(), p.os().asked);
        let snapshots = p.os().snapshot_asked;
        assert_eq!(
            mmap(&mut p, 0, 3 * PAGE, PROT_RX, MAP_PRIVATE, fd, 0),
            err(EACCES),
            "{path}"
        );
        assert_eq!(
            mmap(&mut p, 0, 3 * PAGE, PROT_EXEC, MAP_PRIVATE, fd, 0),
            err(EACCES)
        );
        assert_eq!(
            mmap(&mut p, 0, 3 * PAGE, PROT_RX, MAP_SHARED, fd, 0),
            err(EACCES)
        );
        // Nothing reserved, nothing made.
        assert_eq!(p.os().vm.len(), seen);
        assert_eq!(p.os().asked, asked + 1);
        assert_eq!(p.os().snapshot_asked, snapshots + 1);
    }
    assert!(p.os().snapshots.is_empty());
    // What musl's linker does with a library: the span first, to read (the lowest segment
    // has no code), then the code segment at its place, to run. The first is a copy; the
    // second is refused and changes nothing.
    let fd = open(&mut p, COPY, 0);
    let seen = p.os().vm.len();
    let a = mmap(&mut p, 0, 5 * PAGE, PROT_READ, MAP_PRIVATE, fd, 0) as u64;
    let object = *p.os().objects.keys().next_back().unwrap();
    assert_eq!(
        p.os().vm[seen..],
        [
            Vm::Reserve(a, 5 * PAGE),
            Vm::Object(object, 3 * PAGE),
            Vm::Map {
                object,
                at: a,
                offset: 0,
                len: 3 * PAGE,
                access: Access::Read,
                replace: false
            }
        ]
    );
    let mut want = library();
    want.resize(3 * PAGE as usize, 0);
    assert_eq!(p.os().objects[&object], want);
    use Page::{Hole, Lowered};
    assert_eq!(pages(&p, a), [Lowered, Lowered, Lowered, Hole, Hole]);
    let seen = p.os().vm.len();
    assert_eq!(
        mmap(
            &mut p,
            a + PAGE,
            PAGE,
            PROT_RX,
            MAP_PRIVATE | MAP_FIXED,
            fd,
            PAGE
        ),
        err(EACCES)
    );
    // Nor can the copy be made executable or writable afterwards.
    assert_eq!(call(&mut p, nr::MPROTECT, &[a, PAGE, PROT_RX]), err(EACCES));
    assert_eq!(call(&mut p, nr::MPROTECT, &[a, PAGE, PROT_RW]), err(EACCES));
    assert_eq!(p.os().vm.len(), seen);
    assert!(p.os().protected.is_empty());
    assert_eq!(pages(&p, a), [Lowered, Lowered, Lowered, Hole, Hole]);
    assert!(p.os().snapshots.is_empty());
    // The same calls on the file in the image: the code segment is the image's page.
    let fd = open(&mut p, LIBRARY, 0);
    let b = mmap(&mut p, 0, 5 * PAGE, PROT_READ, MAP_PRIVATE, fd, 0) as u64;
    assert_eq!(
        mmap(
            &mut p,
            b + PAGE,
            PAGE,
            PROT_RX,
            MAP_PRIVATE | MAP_FIXED,
            fd,
            PAGE
        ),
        (b + PAGE) as i64
    );
    assert_eq!(
        p.os().vm.last(),
        Some(&Vm::Map {
            object: slice(&p),
            at: b + PAGE,
            offset: PAGE,
            len: PAGE,
            access: Access::Exec,
            replace: true
        })
    );
    // A server's other errors are the call's, and nothing is reserved for them.
    let stream_like = open(&mut p, "/tmp", 0);
    assert_eq!(
        mmap(&mut p, 0, PAGE, PROT_READ, MAP_PRIVATE, stream_like, 0),
        err(ENODEV)
    );
}

/// Phase 7.8 Task 6 (ruling 78-D17): once a descriptor has its object, every mapping of it
/// comes from that object. A library's data segment (a private mapping to write) is copied
/// out of the snapshot, never read from the file again, so it holds the bytes the code was
/// mapped from even when the file has changed meanwhile: a library is loaded from one
/// moment of its file. The image's files too: their data is copied out of their own object.
#[test]
fn data_segment_copies_from_the_same_object() {
    use Page::{Hole, Private, Shared};
    let mut p = posix();
    p.os_mut().executable.push(COPY.into());
    let fd = open(&mut p, COPY, 0);
    let a = mmap(&mut p, 0, 5 * PAGE, PROT_READ, MAP_PRIVATE, fd, 0) as u64;
    let snap = snapshot(&p);
    // The file is written after the snapshot (another process, while the library loads).
    p.os_mut()
        .files
        .insert(COPY.into(), vec![0xee; 4 * PAGE as usize]);
    let seen = p.os().vm.len();
    assert_eq!(
        mmap(
            &mut p,
            a + PAGE,
            4 * PAGE,
            PROT_RW,
            MAP_PRIVATE | MAP_FIXED,
            fd,
            PAGE
        ),
        (a + PAGE) as i64
    );
    let object = *p.os().objects.keys().next_back().unwrap();
    assert_eq!(
        p.os().vm[seen..],
        [
            Vm::Object(object, 2 * PAGE),
            Vm::Map {
                object,
                at: a + PAGE,
                offset: 0,
                len: 2 * PAGE,
                access: Access::Write,
                replace: true
            },
            Vm::UnmapHeld(a + 3 * PAGE, 2 * PAGE)
        ]
    );
    // The snapshot's bytes from the offset on (the file as it was), then zeros.
    let mut want = library()[PAGE as usize..].to_vec();
    want.resize(2 * PAGE as usize, 0);
    assert_eq!(p.os().objects[&object], want);
    assert_eq!(pages(&p, a), [Shared, Private, Private, Hole, Hole]);
    // The copy's handle is closed (its mapping holds it); the snapshot's is the
    // descriptor's.
    assert_eq!(p.os().closed.last(), Some(&object));
    assert!(!p.os().closed.contains(&snap));
    // A mapping to write with no fixed place: the same.
    let b = mmap(&mut p, 0, PAGE, PROT_RW, MAP_PRIVATE, fd, 0) as u64;
    let object = *p.os().objects.keys().next_back().unwrap();
    assert_eq!(p.os().objects[&object], library()[..PAGE as usize]);
    assert_eq!(pages(&p, b), [Private]);
    assert_eq!(p.os().reads, 0);
    assert_eq!((p.os().asked, p.os().snapshot_asked), (1, 1));
    // The image's library: its data copied out of its own object, nothing read.
    let lib = open(&mut p, LIBRARY, 0);
    let c = mmap(&mut p, 0, 3 * PAGE, PROT_READ, MAP_PRIVATE, lib, 0) as u64;
    assert_eq!(
        mmap(
            &mut p,
            c + PAGE,
            2 * PAGE,
            PROT_RW,
            MAP_PRIVATE | MAP_FIXED,
            lib,
            PAGE
        ),
        (c + PAGE) as i64
    );
    let object = *p.os().objects.keys().next_back().unwrap();
    assert_eq!(p.os().objects[&object], want);
    assert_eq!(p.os().reads, 0);
}

/// Phase 7.8 Task 6 (ruling 78-D17): one object per descriptor. However many mappings, the
/// server is asked once for its own object and once for a snapshot, and the answer is kept
/// with the descriptor: a snapshot, a refusal, the image's object alike. The object is
/// closed with the descriptor (its mappings keep it); another descriptor of the same file
/// asks again and gets an object of its own.
#[test]
fn one_object_per_descriptor() {
    let mut p = posix();
    p.os_mut().executable.push(COPY.into());
    let fd = open(&mut p, COPY, 0);
    let conn = *p.os().conns.keys().next_back().unwrap();
    let a = mmap(&mut p, 0, 5 * PAGE, PROT_READ, MAP_PRIVATE, fd, 0) as u64;
    for (at, prot, off) in [(a + PAGE, PROT_RX, PAGE), (a + 2 * PAGE, PROT_RW, 2 * PAGE)] {
        assert_eq!(
            mmap(&mut p, at, PAGE, prot, MAP_PRIVATE | MAP_FIXED, fd, off),
            at as i64
        );
    }
    let snap = snapshot(&p);
    assert_eq!((p.os().asked, p.os().snapshot_asked), (1, 1));
    // Closed with the descriptor, connection and snapshot; nothing is unmapped.
    let vm = p.os().vm.len();
    assert_eq!(call(&mut p, nr::CLOSE, &[fd as u64]), 0);
    assert_eq!(p.os().closed[p.os().closed.len() - 2..], [conn, snap]);
    assert_eq!(p.os().vm.len(), vm);
    // A second descriptor of the file: a snapshot of its own.
    let fd = open(&mut p, COPY, 0);
    assert!(mmap(&mut p, 0, PAGE, PROT_RX, MAP_PRIVATE, fd, 0) > 0);
    assert_eq!((p.os().asked, p.os().snapshot_asked), (2, 2));
    assert_eq!(p.os().snapshots.len(), 2);
    // A refusal is the descriptor's too: three mappings, one question of each kind.
    let mut p = posix();
    let fd = open(&mut p, COPY, 0);
    let a = mmap(&mut p, 0, 5 * PAGE, PROT_READ, MAP_PRIVATE, fd, 0) as u64;
    assert_eq!(
        mmap(
            &mut p,
            a + PAGE,
            PAGE,
            PROT_RX,
            MAP_PRIVATE | MAP_FIXED,
            fd,
            PAGE
        ),
        err(EACCES)
    );
    assert!(mmap(&mut p, 0, PAGE, PROT_READ, MAP_SHARED, fd, 0) > 0);
    assert_eq!((p.os().asked, p.os().snapshot_asked), (1, 1));
    // The image's object: one `GetSlice`, no snapshot asked.
    let lib = open(&mut p, LIBRARY, 0);
    for _ in 0..3 {
        assert!(mmap(&mut p, 0, PAGE, PROT_RX, MAP_PRIVATE, lib, 0) > 0);
    }
    assert_eq!((p.os().asked, p.os().snapshot_asked), (2, 1));
}

/// W^X and the image's files: nothing is ever writable and executable, anonymous memory is
/// never executable, and a file is never written through a mapping. Each is `EACCES`
/// before anything is asked of the system.
#[test]
fn write_and_execute_refused() {
    let mut p = posix();
    let lib = open(&mut p, LIBRARY, 0);
    let copy = open(&mut p, COPY, O_RDWR);
    let a = mmap(&mut p, 0, 4 * PAGE, PROT_READ, MAP_PRIVATE, lib, 0) as u64;
    let anon = mmap(
        &mut p,
        0,
        2 * PAGE,
        PROT_RW,
        MAP_PRIVATE | MAP_ANON,
        NO_FD,
        0,
    ) as u64;
    let (vm, asked) = (p.os().vm.clone(), p.os().asked);
    let fixed = MAP_PRIVATE | MAP_FIXED;
    for (addr, prot, flags, fd) in [
        // A shared mapping of a file to write: the file would change under everyone.
        (0, PROT_RW, MAP_SHARED, lib),
        (0, PROT_RW, MAP_SHARED, copy),
        (0, PROT_WRITE, MAP_SHARED, copy),
        (a, PROT_RW, MAP_SHARED | MAP_FIXED, lib),
        // Writable and executable at once: a file, anonymous memory, at a fixed place.
        (0, PROT_RW | PROT_EXEC, MAP_PRIVATE, lib),
        (0, PROT_WRITE | PROT_EXEC, MAP_PRIVATE, copy),
        (0, PROT_RW | PROT_EXEC, MAP_PRIVATE | MAP_ANON, NO_FD),
        (a, PROT_RW | PROT_EXEC, fixed, lib),
        (a, PROT_RW | PROT_EXEC, fixed | MAP_ANON, NO_FD),
        // Anonymous memory to run: it was writable, or will be.
        (0, PROT_RX, MAP_PRIVATE | MAP_ANON, NO_FD),
        (0, PROT_EXEC, MAP_SHARED | MAP_ANON, NO_FD),
        (a + PAGE, PROT_RX, fixed | MAP_ANON, NO_FD),
    ] {
        assert_eq!(
            mmap(&mut p, addr, PAGE, prot, flags, fd, 0),
            err(EACCES),
            "{addr:#x} prot {prot} flags {flags:#x} fd {fd}"
        );
    }
    // `mprotect` to run, on anything: a library's code, its data, anonymous memory, the
    // program's own; and musl's answer to a library with text relocations (read, write and
    // run at once).
    for addr in [a, a + PAGE, anon, 0x0000_0400_0000_0000] {
        for prot in [PROT_RX, PROT_EXEC, PROT_RW | PROT_EXEC] {
            assert_eq!(call(&mut p, nr::MPROTECT, &[addr, PAGE, prot]), err(EACCES));
        }
    }
    assert_eq!(p.os().vm, vm);
    assert_eq!(p.os().asked, asked);
    assert!(p.os().protected.is_empty());
    // What is not a file that can be mapped: a closed number, a stream, a directory,
    // `/dev/null`; and a call that says neither shared nor private.
    let dir = open(&mut p, "/tmp", 0);
    let null = open(&mut p, "/dev/null", O_RDWR);
    assert_eq!(
        mmap(&mut p, 0, PAGE, PROT_READ, MAP_PRIVATE, 77, 0),
        err(EBADF)
    );
    assert_eq!(
        mmap(&mut p, 0, PAGE, PROT_READ, MAP_PRIVATE, NO_FD, 0),
        err(EBADF)
    );
    for fd in [0, 1, dir, null] {
        assert_eq!(
            mmap(&mut p, 0, PAGE, PROT_READ, MAP_PRIVATE, fd, 0),
            err(ENODEV),
            "{fd}"
        );
    }
    assert_eq!(mmap(&mut p, 0, PAGE, PROT_READ, 0, lib, 0), err(EINVAL));
    assert_eq!(
        mmap(&mut p, 0, PAGE, PROT_RW, MAP_ANON, NO_FD, 0),
        err(EINVAL)
    );
    assert_eq!(
        mmap(
            &mut p,
            0,
            PAGE,
            PROT_RW,
            MAP_SHARED | MAP_PRIVATE | MAP_ANON,
            NO_FD,
            0
        ),
        err(EINVAL)
    );
    assert_eq!(p.os().vm, vm);
}

/// `mprotect(PROT_READ)` takes write away for good (the kernel's `vm_protect`): musl's
/// linker does it to a library's RELRO run, and to the program's own. The range is
/// remembered, and asking for write there again is `EACCES` (never a silent 0: the page
/// stays read-only whatever is answered, and a program told otherwise would fault).
#[test]
fn mprotect_read_is_final() {
    let mut p = posix();
    let fd = open(&mut p, LIBRARY, 0);
    // A library: its span, then its data segment as a private copy.
    let a = mmap(&mut p, 0, 4 * PAGE, PROT_READ, MAP_PRIVATE, fd, 0) as u64;
    assert_eq!(
        mmap(
            &mut p,
            a + PAGE,
            3 * PAGE,
            PROT_RW,
            MAP_PRIVATE | MAP_FIXED,
            fd,
            0
        ),
        (a + PAGE) as i64
    );
    use Page::{Lowered, Private, Shared};
    assert_eq!(pages(&p, a), [Shared, Private, Private, Private]);
    // Its RELRO run: the data segment's first page.
    assert_eq!(call(&mut p, nr::MPROTECT, &[a + PAGE, PAGE, PROT_READ]), 0);
    assert_eq!(p.os().protected, [(a + PAGE, PAGE)]);
    assert_eq!(pages(&p, a), [Shared, Lowered, Private, Private]);
    for (addr, len) in [
        (a + PAGE, PAGE),
        (a, 2 * PAGE),
        (a + PAGE, 3 * PAGE),
        (a, 4 * PAGE),
    ] {
        for prot in [PROT_RW, PROT_WRITE] {
            assert_eq!(call(&mut p, nr::MPROTECT, &[addr, len, prot]), err(EACCES));
        }
    }
    // The data after it is as writable as it was.
    assert_eq!(
        call(&mut p, nr::MPROTECT, &[a + 2 * PAGE, 2 * PAGE, PROT_RW]),
        0
    );
    // A file's shared page (a library's code, its constants) was never writable: write is
    // refused there without a `PROT_READ` first.
    assert_eq!(call(&mut p, nr::MPROTECT, &[a, PAGE, PROT_RW]), err(EACCES));
    // The program's own RELRO, which is no mapping of this library's: the same.
    let relro = 0x0000_0400_0000_3000u64;
    assert_eq!(call(&mut p, nr::MPROTECT, &[relro, 0x1001, PROT_READ]), 0);
    assert_eq!(p.os().protected[1], (relro, 0x2000));
    assert_eq!(
        call(&mut p, nr::MPROTECT, &[relro + PAGE, PAGE, PROT_RW]),
        err(EACCES)
    );
    assert_eq!(
        call(&mut p, nr::MPROTECT, &[relro - PAGE, 2 * PAGE, PROT_RW]),
        err(EACCES)
    );
    // Beside it nothing is known, and nothing refused.
    assert_eq!(
        call(&mut p, nr::MPROTECT, &[relro + 2 * PAGE, PAGE, PROT_RW]),
        0
    );
    assert_eq!(
        call(&mut p, nr::MPROTECT, &[relro - PAGE, PAGE, PROT_RW]),
        0
    );
    // Anonymous memory too.
    let anon = mmap(
        &mut p,
        0,
        3 * PAGE,
        PROT_RW,
        MAP_PRIVATE | MAP_ANON,
        NO_FD,
        0,
    ) as u64;
    assert_eq!(
        call(&mut p, nr::MPROTECT, &[anon + PAGE, PAGE, PROT_READ]),
        0
    );
    assert_eq!(p.os().protected[2], (anon + PAGE, PAGE));
    assert_eq!(
        call(&mut p, nr::MPROTECT, &[anon, 3 * PAGE, PROT_RW]),
        err(EACCES)
    );
    assert_eq!(call(&mut p, nr::MPROTECT, &[anon, PAGE, PROT_RW]), 0);
    // Until the page is unmapped: its address may then be a new mapping's.
    assert_eq!(call(&mut p, nr::MUNMAP, &[anon + PAGE, PAGE]), 0);
    assert_eq!(call(&mut p, nr::MPROTECT, &[anon, 3 * PAGE, PROT_RW]), 0);
    // And a page of a reservation is new again when something is mapped over it.
    assert_eq!(
        mmap(
            &mut p,
            a + PAGE,
            PAGE,
            PROT_RW,
            MAP_PRIVATE | MAP_FIXED | MAP_ANON,
            NO_FD,
            0
        ),
        (a + PAGE) as i64
    );
    assert_eq!(call(&mut p, nr::MPROTECT, &[a + PAGE, PAGE, PROT_RW]), 0);
    // What the kernel refuses is refused (musl then ends the start), and not remembered.
    let asked = p.os().protected.len();
    p.os_mut().refuse_protect = Some(EINVAL);
    assert_eq!(
        call(&mut p, nr::MPROTECT, &[a + 2 * PAGE, PAGE, PROT_READ]),
        err(EINVAL)
    );
    assert_eq!(p.os().protected.len(), asked + 1);
    p.os_mut().refuse_protect = None;
    assert_eq!(
        call(&mut p, nr::MPROTECT, &[a + 2 * PAGE, PAGE, PROT_RW]),
        0
    );
    assert_eq!(pages(&p, a), [Shared, Private, Private, Private]);
    // A static program's start lowers its RELRO itself, before this library has any state
    // (`_start`), and tells it: write is refused there as well.
    let own = 0x0000_0400_0010_0000u64;
    p.note_lowered(own, 2 * PAGE);
    assert_eq!(
        call(&mut p, nr::MPROTECT, &[own + PAGE, PAGE, PROT_RW]),
        err(EACCES)
    );
    assert_eq!(p.os().protected.len(), asked + 1);
}

/// musl's allocator maps memory with `PROT_NONE` and asks for read and write as it uses
/// it, and takes both away again from memory it gives up. Anonymous memory is read-write
/// whatever was asked, so both calls are answered 0 and nothing reaches the kernel; the
/// same for any memory nothing is known about.
#[test]
fn mprotect_none_and_back_changes_nothing() {
    let mut p = posix();
    let a = mmap(
        &mut p,
        0,
        8 * PAGE,
        PROT_NONE,
        MAP_PRIVATE | MAP_ANON,
        NO_FD,
        0,
    ) as u64;
    assert_eq!(p.os().vm, [Vm::Anon(a, 8 * PAGE)]);
    for (addr, len, prot) in [
        (a, PAGE, PROT_RW),
        (a + PAGE, 3 * PAGE, PROT_RW),
        (a + PAGE, 3 * PAGE, PROT_NONE),
        (a, 8 * PAGE, PROT_NONE),
        (a, 8 * PAGE, PROT_RW),
        (a + 7 * PAGE, PAGE, PROT_WRITE),
    ] {
        assert_eq!(
            call(&mut p, nr::MPROTECT, &[addr, len, prot]),
            0,
            "{addr:#x} {prot}"
        );
    }
    // A library's writable data, and memory that is no mapping of this library's.
    let fd = open(&mut p, LIBRARY, 0);
    let b = mmap(&mut p, 0, 2 * PAGE, PROT_RW, MAP_PRIVATE, fd, 0) as u64;
    for addr in [b, 0x0000_0400_0000_3000] {
        for prot in [PROT_NONE, PROT_RW, PROT_NONE, PROT_RW] {
            assert_eq!(call(&mut p, nr::MPROTECT, &[addr, PAGE, prot]), 0);
        }
    }
    assert!(p.os().protected.is_empty());
    assert_eq!(p.os().vm.len(), 4);
    assert_eq!(pages(&p, b), [Page::Private, Page::Private]);
    // The usual checks still hold: an address inside a page, a range past the end of
    // memory, a length of nothing.
    assert_eq!(
        call(&mut p, nr::MPROTECT, &[a + 8, PAGE, PROT_RW]),
        err(EINVAL)
    );
    assert_eq!(
        call(
            &mut p,
            nr::MPROTECT,
            &[u64::MAX - 0xfff, 2 * PAGE, PROT_NONE]
        ),
        err(ENOMEM)
    );
    assert_eq!(call(&mut p, nr::MPROTECT, &[a, 0, PROT_RW | PROT_EXEC]), 0);
}

/// `pread64` (Linux 17) reads a file at an offset of the call's and leaves the
/// descriptor's own where it was: musl's linker reads a library's program headers so when
/// they lie past what it read first.
#[test]
fn pread_does_not_move_the_offset() {
    let mut p = posix();
    assert_eq!(nr::PREAD64, 17);
    let fd = open(&mut p, "/boot/hello", 0) as u64;
    let mut buf = [0u8; 64];
    let at = buf.as_mut_ptr() as u64;
    assert_eq!(call(&mut p, nr::READ, &[fd, at, 5]), 5);
    assert_eq!(&buf[..5], b"hello");
    assert_eq!(call(&mut p, nr::PREAD64, &[fd, at, 4, 7]), 4);
    assert_eq!(&buf[..4], b"file");
    // The whole file, though the server answers four bytes a request.
    assert_eq!(call(&mut p, nr::PREAD64, &[fd, at, 64, 0]), 12);
    assert_eq!(&buf[..12], b"hello, file\n");
    // At and past the end: nothing.
    assert_eq!(call(&mut p, nr::PREAD64, &[fd, at, 64, 12]), 0);
    assert_eq!(call(&mut p, nr::PREAD64, &[fd, at, 64, 1 << 40]), 0);
    assert_eq!(call(&mut p, nr::PREAD64, &[fd, at, 0, 3]), 0);
    // `read` goes on where it was.
    assert_eq!(call(&mut p, nr::READ, &[fd, at, 3]), 3);
    assert_eq!(&buf[..3], b", f");
    assert_eq!(call(&mut p, nr::LSEEK, &[fd, 0, 1]), 8);
    // A negative offset; a stream (no place to read at); a directory; a file not open for
    // reading; `/dev/null`; a closed number; a null buffer.
    assert_eq!(
        call(&mut p, nr::PREAD64, &[fd, at, 4, (-1i64) as u64]),
        err(EINVAL)
    );
    assert_eq!(call(&mut p, nr::PREAD64, &[0, at, 4, 0]), err(ESPIPE));
    let dir = open(&mut p, "/tmp", 0) as u64;
    assert_eq!(call(&mut p, nr::PREAD64, &[dir, at, 4, 0]), err(EISDIR));
    let wo = open(&mut p, "/boot/hello", O_WRONLY) as u64;
    assert_eq!(call(&mut p, nr::PREAD64, &[wo, at, 4, 0]), err(EBADF));
    let null = open(&mut p, "/dev/null", 0) as u64;
    assert_eq!(call(&mut p, nr::PREAD64, &[null, at, 4, 0]), 0);
    assert_eq!(call(&mut p, nr::PREAD64, &[99, at, 4, 0]), err(EBADF));
    assert_eq!(call(&mut p, nr::PREAD64, &[fd, 0, 4, 0]), err(EFAULT));
    assert_eq!(stderr(&p), "");
}

/// A `struct pollfd` array (`{ int fd; short events; short revents; }`) for `fds`.
fn pollfds(fds: &[(i32, i16)]) -> Vec<u8> {
    let mut out = Vec::new();
    for &(fd, events) in fds {
        out.extend_from_slice(&fd.to_le_bytes());
        out.extend_from_slice(&events.to_le_bytes());
        // What was there before the call.
        out.extend_from_slice(&0x7777i16.to_le_bytes());
    }
    out
}

/// The `revents` of each entry.
fn revents(fds: &[u8]) -> Vec<i16> {
    fds.chunks(8)
        .map(|f| i16::from_le_bytes([f[6], f[7]]))
        .collect()
}

const POLLIN: i16 = 1;
const POLLOUT: i16 = 4;
const POLLNVAL: i16 = 0x20;

/// `poll` (Linux 7) with a timeout of 0: no waiting, and no knowledge of what a descriptor
/// has ready, so an open descriptor answers the events asked for and a closed number
/// answers `POLLNVAL`. That is what musl's start asks of it: a program started with more
/// authority than its asker checks that descriptors 0–2 are open (`poll` with no events),
/// and opens `/dev/null` on each that is not.
#[test]
fn poll_reports_closed_descriptors() {
    let mut p = posix();
    assert_eq!(nr::POLL, 7);
    // musl's check (`__init_libc`): three entries, no events. All open: 0 ready.
    let mut fds = pollfds(&[(0, 0), (1, 0), (2, 0)]);
    assert_eq!(call(&mut p, nr::POLL, &[fds.as_mut_ptr() as u64, 3, 0]), 0);
    assert_eq!(revents(&fds), [0, 0, 0]);
    // Descriptor 1 closed: one entry answers, with `POLLNVAL`.
    assert_eq!(call(&mut p, nr::CLOSE, &[1]), 0);
    let mut fds = pollfds(&[(0, 0), (1, 0), (2, 0)]);
    assert_eq!(call(&mut p, nr::POLL, &[fds.as_mut_ptr() as u64, 3, 0]), 1);
    assert_eq!(revents(&fds), [0, POLLNVAL, 0]);
    // musl then opens `/dev/null`, which takes the lowest free number: the closed one.
    assert_eq!(open(&mut p, "/dev/null", O_RDWR), 1);
    let mut fds = pollfds(&[(0, 0), (1, 0), (2, 0)]);
    assert_eq!(call(&mut p, nr::POLL, &[fds.as_mut_ptr() as u64, 3, 0]), 0);
    assert_eq!(revents(&fds), [0, 0, 0]);
    // Events asked of open descriptors are answered as asked; a negative number is
    // skipped (Linux's rule); a number never opened is `POLLNVAL` whatever was asked.
    let file = open(&mut p, "/boot/hello", 0) as i32;
    let mut fds = pollfds(&[
        (0, POLLIN),
        (2, POLLOUT),
        (file, POLLIN | POLLOUT),
        (-1, POLLIN),
        (40, POLLIN),
        (2000, 0),
    ]);
    assert_eq!(call(&mut p, nr::POLL, &[fds.as_mut_ptr() as u64, 6, 0]), 5);
    assert_eq!(
        revents(&fds),
        [POLLIN, POLLOUT, POLLIN | POLLOUT, 0, POLLNVAL, POLLNVAL]
    );
    // The descriptor numbers and the events asked are left as they were.
    assert_eq!(fds[..6], pollfds(&[(0, POLLIN)])[..6]);
    // No entries: nothing ready, and no pointer read. A null array with entries, and more
    // entries than a process has descriptors: Linux's errors.
    assert_eq!(call(&mut p, nr::POLL, &[0, 0, 0]), 0);
    assert_eq!(call(&mut p, nr::POLL, &[0, 2, 0]), err(EFAULT));
    assert_eq!(
        call(&mut p, nr::POLL, &[fds.as_mut_ptr() as u64, 1 << 20, 0]),
        err(EINVAL)
    );
    assert_eq!(stderr(&p), "");
}

/// `poll` cannot wait yet (waiting on several descriptors is phase 13's): any timeout but
/// 0 is `ENOSYS`, never an answer that would look like "nothing came in time", and the
/// array is not touched.
#[test]
fn poll_with_a_timeout_is_enosys() {
    let mut p = posix();
    for timeout in [1i64, 100, -1, i64::from(i32::MAX)] {
        let mut fds = pollfds(&[(0, POLLIN), (9, POLLIN)]);
        assert_eq!(
            call(
                &mut p,
                nr::POLL,
                &[fds.as_mut_ptr() as u64, 2, timeout as u64]
            ),
            err(ENOSYS),
            "{timeout}"
        );
        assert_eq!(revents(&fds), [0x7777, 0x7777]);
    }
    // The timeout is a C `int`: what lies above its 32 bits is not read.
    let mut fds = pollfds(&[(0, POLLIN)]);
    assert_eq!(
        call(&mut p, nr::POLL, &[fds.as_mut_ptr() as u64, 1, 1 << 32]),
        1
    );
    // A known call that cannot be done, not an unknown one: nothing on stderr.
    assert_eq!(stderr(&p), "");
}

/// `/dev/null` is answered here, with no server behind it: reads are at the end, writes
/// take everything, `fstat` says a character device. It takes a descriptor number like any
/// other and holds no handle.
#[test]
fn dev_null_reads_empty_and_swallows() {
    let mut p = posix();
    let fd = open(&mut p, "/dev/null", O_RDWR);
    assert_eq!(fd, 3);
    // No server was asked, and no connection is open.
    assert!(p.os().conns.is_empty());
    assert_eq!(p.fds().get(3), Some(&Fd::Null));
    let fd = fd as u64;
    let mut buf = [0x55u8; 16];
    assert_eq!(
        call(&mut p, nr::READ, &[fd, buf.as_mut_ptr() as u64, 16]),
        0
    );
    assert_eq!(buf, [0x55; 16]);
    assert_eq!(call(&mut p, nr::WRITE, &[fd, buf.as_ptr() as u64, 16]), 16);
    let iov = [(buf.as_ptr() as u64, 10u64), (buf.as_ptr() as u64, 6)];
    assert_eq!(call(&mut p, nr::WRITEV, &[fd, ptr(&iov), 2]), 16);
    assert_eq!(call(&mut p, nr::READV, &[fd, ptr(&iov), 2]), 0);
    // A character device, (1, 3) as on Linux, for anyone to read and write; no file.
    let mut st = [0u8; 144];
    assert_eq!(call(&mut p, nr::FSTAT, &[fd, st.as_mut_ptr() as u64]), 0);
    assert_eq!(u32_at(&st, 24), 0o020666);
    assert_eq!(u64_at(&st, 40), 0x103);
    assert_eq!((u64_at(&st, 0), u64_at(&st, 8), u64_at(&st, 48)), (0, 0, 0));
    let mut by_path = [0u8; 144];
    let path = CString::new("/dev/null").unwrap();
    assert_eq!(
        call(
            &mut p,
            nr::STAT,
            &[path.as_ptr() as u64, by_path.as_mut_ptr() as u64]
        ),
        0
    );
    assert_eq!(by_path, st);
    assert_eq!(call(&mut p, nr::ACCESS, &[path.as_ptr() as u64, 6]), 0);
    // Seeking stays at 0; its flags are read-write; it is no terminal.
    assert_eq!(call(&mut p, nr::LSEEK, &[fd, 100, 0]), 0);
    assert_eq!(call(&mut p, nr::FCNTL, &[fd, 3]), 2);
    let mut ws = [0u8; 8];
    assert_eq!(
        call(&mut p, nr::IOCTL, &[fd, 0x5413, ws.as_mut_ptr() as u64]),
        err(ENOTTY)
    );
    // Reached by any path that names it; a directory it is not.
    assert_eq!(open(&mut p, "../dev/./null", 0), 4);
    assert_eq!(open(&mut p, "/dev/null", 0o200000), err(ENOTDIR));
    assert_eq!(open(&mut p, "/dev/null/x", 0), err(ENOENT));
    // Closing it closes no handle and frees the number.
    assert_eq!(call(&mut p, nr::CLOSE, &[fd]), 0);
    assert_eq!(call(&mut p, nr::CLOSE, &[4]), 0);
    assert!(p.os().closed.is_empty());
    assert_eq!(
        call(&mut p, nr::READ, &[fd, buf.as_mut_ptr() as u64, 16]),
        err(EBADF)
    );
    assert_eq!(open(&mut p, "/boot/hello", 0), 3);
    assert_eq!(stderr(&p), "");
}

/// What musl's linker does with `st_dev` and `st_ino` (`load_library`): after opening a
/// library it `fstat`s the descriptor and takes a library already loaded with the same
/// pair for the same file, loading nothing twice. So one file reached by two opens has one
/// pair, two files have two, and a file's pair is never all zeros (the linker's own entry
/// and the program's have zeros there: a library must not look like them).
#[test]
fn stat_ids_reach_st_dev_and_st_ino() {
    let mut p = posix();
    let ids = |p: &mut Posix<Fake>, fd: i64| {
        let mut st = [0u8; 144];
        assert_eq!(call(p, nr::FSTAT, &[fd as u64, st.as_mut_ptr() as u64]), 0);
        (u64_at(&st, 0), u64_at(&st, 8))
    };
    // `dlopen("libgreet.so")` finds it through the search path; `dlopen` with the full
    // path opens the same file again.
    let by_search = open(&mut p, LIBRARY, 0);
    let by_path = open(&mut p, "/sys/lib/../lib/libgreet.so", 0);
    assert_ne!(by_search, by_path);
    let first = ids(&mut p, by_search);
    assert_eq!(first, (SERVICE_ID, 100 + LIBRARY.len() as u64));
    assert_eq!(ids(&mut p, by_path), first);
    assert!(first.0 != 0 && first.1 != 0);
    // Mapping it changes nothing of that.
    let a = mmap(&mut p, 0, 3 * PAGE, PROT_READ, MAP_PRIVATE, by_search, 0);
    assert!(a > 0, "{a}");
    assert_eq!(ids(&mut p, by_search), first);
    // Another file, with the same bytes even: another pair.
    let copy = open(&mut p, COPY, 0);
    let other = ids(&mut p, copy);
    assert_ne!(other, first);
    assert_eq!(other, (SERVICE_ID, 100 + COPY.len() as u64));
    // What is no file has no pair: a stream, `/dev/null`.
    let null = open(&mut p, "/dev/null", 0);
    assert_eq!(ids(&mut p, 1), (0, 0));
    assert_eq!(ids(&mut p, null), (0, 0));
}

/// musl unmaps a library it could not load with one `munmap` of its whole span
/// (`unmap_library`). The pages go where they are, and the span's addresses go back to the
/// allocator only when no page of it is left: until then nothing else can be placed
/// between a library's segments.
#[test]
fn unmapping_a_reservation_frees_its_addresses() {
    let mut p = posix();
    let fd = open(&mut p, LIBRARY, 0);
    let a = mmap(&mut p, 0, 5 * PAGE, PROT_READ, MAP_PRIVATE, fd, 0) as u64;
    let seen = p.os().vm.len();
    // The whole span at once: one unmap, then the addresses.
    assert_eq!(call(&mut p, nr::MUNMAP, &[a, 5 * PAGE]), 0);
    assert_eq!(
        p.os().vm[seen..],
        [Vm::UnmapHeld(a, 5 * PAGE), Vm::Release(a, 5 * PAGE)]
    );
    assert!(p.mappings().reservations().is_empty());
    // Again: no error (as on Linux), and nothing asked.
    assert_eq!(call(&mut p, nr::MUNMAP, &[a, 5 * PAGE]), 0);
    assert_eq!(p.os().vm.len(), seen + 2);
    // Part by part: each part is unmapped in place, and nothing goes back before the last.
    let b = mmap(&mut p, 0, 5 * PAGE, PROT_READ, MAP_PRIVATE, fd, 0) as u64;
    let seen = p.os().vm.len();
    assert_eq!(call(&mut p, nr::MUNMAP, &[b + PAGE, PAGE]), 0);
    assert_eq!(p.os().vm[seen..], [Vm::UnmapHeld(b + PAGE, PAGE)]);
    use Page::{Gone, Hole, Shared};
    assert_eq!(pages(&p, b), [Shared, Gone, Shared, Hole, Hole]);
    // The part the file never reached holds nothing: marked, not unmapped.
    assert_eq!(call(&mut p, nr::MUNMAP, &[b + 3 * PAGE, 2 * PAGE]), 0);
    assert_eq!(p.os().vm.len(), seen + 1);
    assert_eq!(pages(&p, b), [Shared, Gone, Shared, Gone, Gone]);
    // A refusal (the kernel has no room for a record) leaves everything as it was.
    p.os_mut().refuse_vm = Some(ENOMEM);
    assert_eq!(call(&mut p, nr::MUNMAP, &[b, PAGE]), err(ENOMEM));
    assert_eq!(pages(&p, b), [Shared, Gone, Shared, Gone, Gone]);
    p.os_mut().refuse_vm = None;
    assert_eq!(call(&mut p, nr::MUNMAP, &[b, PAGE]), 0);
    assert_eq!(p.os().vm[seen + 1..], [Vm::UnmapHeld(b, PAGE)]);
    // The last page: now the span goes back, whole.
    assert_eq!(call(&mut p, nr::MUNMAP, &[b + 2 * PAGE, PAGE]), 0);
    assert_eq!(
        p.os().vm[seen + 2..],
        [Vm::UnmapHeld(b + 2 * PAGE, PAGE), Vm::Release(b, 5 * PAGE)]
    );
    assert!(p.mappings().reservations().is_empty());
    // None of this went the anonymous way (which gives addresses back page by page).
    assert!(p.os().unmapped.is_empty());
}

/// The start-up flags of a marked start.
const MARKED: u8 = sumi_proto::startup::FLAG_SECURE;

/// A process started in `cwd` with `flags` in its start-up message, with the handle `sys`
/// or without it, and streams 10 to 12 as descriptors 0 to 2.
fn started(cwd: &str, flags: u8, has_sys: bool) -> Posix<Fake> {
    let mut fake = Fake::new();
    fake.has_sys = has_sys;
    let mut p = Posix::new(fake, cwd.as_bytes(), false);
    p.mark(flags, has_sys);
    p.fds().insert(Fd::Stream(Handle(10), End::Reader)).unwrap();
    p.fds().insert(Fd::Stream(Handle(11), End::Writer)).unwrap();
    p.fds().insert(Fd::Stream(Handle(12), End::Writer)).unwrap();
    p
}

/// What `path` holds, read to its end through `open` and `read` (nothing, for a folder);
/// the descriptor is closed.
fn contents(p: &mut Posix<Fake>, path: &str) -> Result<Vec<u8>, i64> {
    let fd = open(p, path, 0);
    if fd < 0 {
        return Err(fd);
    }
    let mut all = Vec::new();
    let mut buf = [0u8; 64];
    loop {
        let n = call(p, nr::READ, &[fd as u64, buf.as_mut_ptr() as u64, 64]);
        // A folder opens and is not read.
        if n == 0 || n == err(EISDIR) {
            break;
        }
        assert!(n > 0, "read {path}: {n}");
        all.extend_from_slice(&buf[..n as usize]);
    }
    assert_eq!(call(p, nr::CLOSE, &[fd as u64]), 0);
    Ok(all)
}

/// The path requests the fake has had since `seen` of them.
fn asked_since(p: &Posix<Fake>, seen: usize) -> Vec<(Road, &str)> {
    p.os().asks[seen..]
        .iter()
        .map(|(road, what)| (*road, what.as_str()))
        .collect()
}

/// The auxiliary vector's `AT_SECURE` entries in a dynamic program's vector built for `p`.
fn at_secure(p: &Posix<Fake>) -> Vec<usize> {
    use sumi_posix::start::{AT_SECURE, Dynamic, Vector};
    let mut ehdr = [0u8; 64];
    ehdr[..4].copy_from_slice(b"\x7fELF");
    let dynamic = Dynamic::of_program(&ehdr, 0x1000, 0x2000, 0x3000, 1002, 100).unwrap();
    let v = Vector::build(&[b"p"], &[], [0; 16], None, Some(dynamic), p.secure());
    // `argc`, one argument, a null, a null, then the pairs.
    v.words()[4..]
        .chunks(2)
        .filter(|pair| pair[0] == AT_SECURE)
        .map(|pair| pair[1])
        .collect()
}

/// Phase 7.7 Task 8 (invariant A8, the second lock): `FLAG_SECURE` in the start-up message
/// becomes `AT_SECURE = 1` in the vector musl's linker reads, with a `sys` handle or
/// without one; any other start says 0.
#[test]
fn secure_sets_at_secure() {
    // No flags applied at all, and none set.
    assert_eq!(at_secure(&posix()), [0]);
    for has_sys in [false, true] {
        let unmarked = started("/tmp", 0, has_sys);
        assert!(!unmarked.secure());
        assert_eq!(at_secure(&unmarked), [0], "sys: {has_sys}");
        let marked = started("/tmp", MARKED, has_sys);
        assert!(marked.secure());
        assert_eq!(at_secure(&marked), [1], "sys: {has_sys}");
    }
    assert_eq!(MARKED, 1);
}

/// Phase 7.7 Task 8 (invariant A8, the third lock): a marked process takes every path that
/// is `/sys`, `/bin` or below either, once resolved, through the handle `sys`, as a path
/// below the image's root, and gets the image's own files, whatever its view shows under
/// those names. Every other path goes to the view. The decision is made after the path is
/// resolved against the working directory, which the asker chose too.
#[test]
fn secure_opens_the_image_through_sys() {
    use Road::{Sys, View};
    // (the working directory, the path the program gives, the road, what is asked there)
    let cases: &[(&str, &str, Road, &str)] = &[
        // The brief's four.
        ("/tmp", "/sys/lib/x", Sys, "lib/x"),
        ("/tmp", "/bin/x", Sys, "bin/x"),
        ("/tmp", "/sys", Sys, ""),
        ("/tmp", "/bin/../bin/x", Sys, "bin/x"),
        // The image's two names themselves, and spellings of them.
        ("/tmp", "/bin", Sys, "bin"),
        ("/tmp", "/sys/", Sys, ""),
        ("/tmp", "//sys//lib/./x", Sys, "lib/x"),
        ("/tmp", "/sys/lib/../lib/x", Sys, "lib/x"),
        ("/tmp", "/sys/bin/x", Sys, "bin/x"),
        // Climbing into the image, from the root and from the working directory.
        ("/tmp", "/tmp/../sys/lib/x", Sys, "lib/x"),
        ("/tmp", "../sys/lib/x", Sys, "lib/x"),
        ("/tmp", "../bin/x", Sys, "bin/x"),
        ("/tmp", "/bin/../../../sys/lib/x", Sys, "lib/x"),
        // A working directory inside the image (pre-flight A12 c): a relative path.
        ("/sys/lib", "x", Sys, "lib/x"),
        ("/sys/lib", ".", Sys, "lib"),
        ("/sys/lib", "..", Sys, ""),
        ("/sys/lib", "../../bin/x", Sys, "bin/x"),
        ("/bin", "x", Sys, "bin/x"),
        ("/sys", "lib/x", Sys, "lib/x"),
        // Not the image: other folders, names that only start like it, and paths that
        // climb out of it.
        ("/tmp", "/tmp/x", View, "/tmp/x"),
        ("/tmp", "x", View, "/tmp/x"),
        ("/tmp", "/system/x", View, "/system/x"),
        ("/tmp", "/sys/../tmp/x", View, "/tmp/x"),
        ("/tmp", "/bin/../tmp/x", View, "/tmp/x"),
        ("/sys/lib", "../../tmp/x", View, "/tmp/x"),
        ("/sys/lib", "../../../../tmp/x", View, "/tmp/x"),
        ("/bin", "../system/x", View, "/system/x"),
        ("/sys/lib", "/tmp/x", View, "/tmp/x"),
    ];
    for &(cwd, path, road, asked) in cases {
        let mut p = started(cwd, MARKED, true);
        let seen = p.os().asks.len();
        let got = contents(&mut p, path);
        assert_eq!(asked_since(&p, seen), [(road, asked)], "{path} from {cwd}");
        // A folder opens; a file holds what its own root holds under that name.
        if asked.ends_with('x') {
            let want = if road == Sys { IMAGES } else { VIEWS };
            assert_eq!(got.as_deref(), Ok(want), "{path} from {cwd}");
        } else {
            assert!(got.is_ok(), "{path} from {cwd}: {got:?}");
        }
        // `stat`, `access` and `openat` take the same road as `open`.
        let c = CString::new(path).unwrap();
        let mut st = [0u8; 144];
        for (n, args) in [
            (nr::STAT, [c.as_ptr() as u64, st.as_mut_ptr() as u64, 0]),
            (nr::ACCESS, [c.as_ptr() as u64, 0, 0]),
            (nr::OPENAT, [-100i64 as u64, c.as_ptr() as u64, 0]),
        ] {
            let seen = p.os().asks.len();
            assert!(call(&mut p, n, &args) >= 0, "call {n} {path} from {cwd}");
            assert_eq!(
                asked_since(&p, seen),
                [(road, asked)],
                "call {n} {path} from {cwd}"
            );
        }
    }
    // Names in the view that are not the image's are never sent to `sys`, and nothing that
    // is sent there can climb: no leading slash, no `.` or `..`, no empty part (the fake
    // fails the test on one; said here once more over everything asked).
    let mut p = started("/sys/lib", MARKED, true);
    for path in [
        "/sysx",
        "/binx/x",
        "/sys.d/x",
        "/boot/hello",
        "/tmp/sys/lib/x",
        "/tmp/bin/x",
        "/",
        "../..",
        "/sys/../..",
        "/bin/..",
    ] {
        let seen = p.os().asks.len();
        let _ = open(&mut p, path, 0);
        let asked = asked_since(&p, seen);
        assert_eq!(asked.len(), 1, "{path}");
        assert_eq!(asked[0].0, View, "{path}");
    }
    for (road, what) in &p.os().asks {
        if *road == Sys {
            assert!(sumi_proto::path::check(what, false).is_ok(), "{what}");
        }
    }
    // `/dev/null` is still answered here, with nothing asked.
    let seen = p.os().asks.len();
    assert_eq!(contents(&mut p, "/dev/null"), Ok(Vec::new()));
    assert_eq!(p.os().asks.len(), seen);

    // The pure rule the routing uses, for every case above and the edges.
    for (path, below) in [
        ("/sys", Some("")),
        ("/sys/lib/x", Some("lib/x")),
        ("/bin", Some("bin")),
        ("/bin/x", Some("bin/x")),
        ("/sys/bin/x", Some("bin/x")),
        ("/", None),
        ("/sysx", None),
        ("/system/x", None),
        ("/binx", None),
        ("/bi", None),
        ("/tmp/sys", None),
        ("/tmp/bin/x", None),
        ("/boot/bin/x", None),
    ] {
        assert_eq!(image_path(path), below, "{path}");
    }

    // The requests that change a folder go where its files are opened: to the image's
    // server through `sys` (which is read-only and refuses them itself: invariant B2).
    let mut p = started("/tmp", MARKED, true);
    let (dir, file, gone, other) = (
        CString::new("/sys/new").unwrap(),
        CString::new("/bin/x").unwrap(),
        CString::new("/bin/y").unwrap(),
        CString::new("/tmp/y").unwrap(),
    );
    let seen = p.os().asks.len();
    assert_eq!(call(&mut p, nr::MKDIR, &[dir.as_ptr() as u64, 0o755]), 0);
    assert_eq!(asked_since(&p, seen), [(Sys, "mkdir new in ")]);
    assert_eq!(p.os().made, ["@sys/new"]);
    let seen = p.os().asks.len();
    let renamed = call(
        &mut p,
        nr::RENAME,
        &[file.as_ptr() as u64, gone.as_ptr() as u64],
    );
    assert_eq!(renamed, 0);
    assert_eq!(asked_since(&p, seen), [(Sys, "rename x to y in bin")]);
    let seen = p.os().asks.len();
    assert_eq!(call(&mut p, nr::UNLINK, &[gone.as_ptr() as u64]), 0);
    assert_eq!(
        asked_since(&p, seen),
        [(Sys, "bin/y"), (Sys, "unlink y in bin")]
    );
    // The view's file of that name was not touched by any of it.
    assert_eq!(p.os().files["/bin/x"], VIEWS);
    assert!(!p.os().files.contains_key("@sys/bin/x"));
    assert!(!p.os().files.contains_key("@sys/bin/y"));
    // Between the image and the view there is no rename: two servers, and neither is asked.
    let seen = p.os().asks.len();
    for (from, to) in [(&dir, &other), (&other, &dir)] {
        let renamed = call(
            &mut p,
            nr::RENAME,
            &[from.as_ptr() as u64, to.as_ptr() as u64],
        );
        assert_eq!(renamed, err(EXDEV));
    }
    assert_eq!(p.os().asks.len(), seen);
}

/// Phase 7.7 Task 8 (invariant A8): a marked process that was given no `sys` handle cannot
/// reach the image at all. Every call on a path at or below `/sys` or `/bin` is `EACCES`,
/// and the view is not asked about it: it fails closed instead of falling back to the
/// names its asker chose. Its other paths work as before.
#[test]
fn secure_without_sys_fails_closed() {
    let mut p = started("/sys/lib", MARKED, false);
    let seen = p.os().asks.len();
    for path in [
        "/sys/lib/x",
        "/bin/x",
        "/sys",
        "/bin",
        "/bin/../bin/x",
        "/tmp/../sys/lib/x",
        "x",
        ".",
        "../../bin/x",
        LIBRARY,
    ] {
        assert_eq!(open(&mut p, path, 0), err(EACCES), "open {path}");
        let c = CString::new(path).unwrap();
        let mut st = [0u8; 144];
        for (n, args) in [
            (nr::STAT, [c.as_ptr() as u64, st.as_mut_ptr() as u64, 0]),
            (nr::ACCESS, [c.as_ptr() as u64, 0, 0]),
            (nr::OPENAT, [-100i64 as u64, c.as_ptr() as u64, 0]),
            (nr::MKDIR, [c.as_ptr() as u64, 0o755, 0]),
            (nr::UNLINK, [c.as_ptr() as u64, 0, 0]),
            (nr::RENAME, [c.as_ptr() as u64, c.as_ptr() as u64, 0]),
        ] {
            assert_eq!(call(&mut p, n, &args), err(EACCES), "call {n} {path}");
        }
        // To make a file there is refused the same way.
        assert_eq!(open(&mut p, path, O_WRONLY | O_CREAT), err(EACCES));
    }
    // Nothing was asked of anyone: not of `sys` (there is none), not of the view.
    assert_eq!(asked_since(&p, seen), []);
    // A rename into or out of the image is refused before either side is asked.
    let (inside, outside) = (
        CString::new("/sys/lib/x").unwrap(),
        CString::new("/tmp/x").unwrap(),
    );
    for (from, to) in [(&inside, &outside), (&outside, &inside)] {
        let renamed = call(
            &mut p,
            nr::RENAME,
            &[from.as_ptr() as u64, to.as_ptr() as u64],
        );
        assert_eq!(renamed, err(EACCES));
    }
    assert_eq!(asked_since(&p, seen), []);
    // Everything else is the view's, as for any program; `/dev/null` opens (musl's start
    // opens it for a marked program whose descriptors 0 to 2 are not all there).
    assert_eq!(contents(&mut p, "/tmp/x").as_deref(), Ok(VIEWS));
    assert_eq!(contents(&mut p, "/system/x").as_deref(), Ok(VIEWS));
    assert_eq!(contents(&mut p, "../../tmp/x").as_deref(), Ok(VIEWS));
    assert_eq!(contents(&mut p, "/dev/null"), Ok(Vec::new()));
    // And no file it can open gives it code.
    let fd = open(&mut p, COPY, 0);
    assert!(fd >= 0);
    assert_eq!(
        mmap(&mut p, 0, 3 * PAGE, PROT_RX, MAP_PRIVATE, fd, 0),
        err(EACCES)
    );
}

/// Phase 7.7 Task 8 (invariant A8): the mark is the starter's to set. A start without it
/// that was handed a handle named `sys` all the same never uses it: every path goes to the
/// process's own view, the image's included, and code is mapped as for any program (P11).
#[test]
fn unmarked_start_ignores_a_sys_handle() {
    let fresh = || {
        // The handle is there, and no flags were ever applied.
        let mut fake = Fake::new();
        fake.has_sys = true;
        Posix::new(fake, b"/sys/lib", false)
    };
    for mut p in [started("/sys/lib", 0, true), fresh()] {
        assert!(!p.secure());
        for path in ["/sys/lib/x", "/bin/x", "x", "../../bin/x"] {
            assert_eq!(contents(&mut p, path).as_deref(), Ok(VIEWS), "{path}");
        }
        assert!(contents(&mut p, "/sys").is_ok());
        let c = CString::new("/sys/lib/x").unwrap();
        let mut st = [0u8; 144];
        assert_eq!(
            call(
                &mut p,
                nr::STAT,
                &[c.as_ptr() as u64, st.as_mut_ptr() as u64]
            ),
            0
        );
        assert_eq!(u64_at(&st, 48), VIEWS.len() as u64);
        // The view's library gives code, as before this task: its server shares it.
        let fd = open(&mut p, LIBRARY, 0);
        assert!(mmap(&mut p, 0, 3 * PAGE, PROT_RX, MAP_PRIVATE, fd, 0) > 0);
        assert_eq!(p.os().slices.values().collect::<Vec<_>>(), [LIBRARY]);
        // Not one request went to `sys`.
        assert!(!p.os().asks.is_empty());
        assert!(
            p.os().asks.iter().all(|(road, _)| *road == Road::View),
            "{:?}",
            p.os().asks
        );
    }
}

/// Phase 7.7 Task 8 (pre-flight A6; invariant A8, what the three locks give together): a
/// marked process maps code only from a file it opened through `sys`. A file it opened
/// through its view gives none, whatever its path and whatever its server hands out: a name
/// its asker bound to the image's own files (`/alt` here), a server of the asker's that
/// hands out any pages of the image it likes under a library's name. The refusal comes
/// before the server is asked for anything. The same descriptors give an unmarked process
/// code as before (the window this task closes), and a marked one still reads them as data
/// (owner's ruling R4).
#[test]
fn secure_maps_code_only_from_sys() {
    const ALT: &str = "/alt/libgreet.so";
    let with_alt = |flags: u8| {
        let mut p = started("/tmp", flags, true);
        let os = p.os_mut();
        os.dirs.push("/alt".into());
        os.files.insert(ALT.into(), library());
        os.shares.push("/alt/".into());
        p
    };

    // Through `sys`: the image's own library, mapped to run from the file's own object,
    // as an unmarked process maps the view's (`file_map_reserves_the_span_and_maps_what_exists`).
    // The copy in `/tmp` has its execute bit, so its server would make a snapshot: what
    // refuses it below is the marked start's rule, not the bit (Task 6's review, m5).
    let mut p = with_alt(MARKED);
    p.os_mut().executable.push(COPY.into());
    let fd = open(&mut p, LIBRARY, 0);
    assert_eq!(
        p.os().asks.last(),
        Some(&(Road::Sys, "lib/libgreet.so".to_string()))
    );
    let a = mmap(&mut p, 0, 5 * PAGE, PROT_READ, MAP_PRIVATE, fd, 0) as u64;
    assert_eq!(
        mmap(
            &mut p,
            a + PAGE,
            PAGE,
            PROT_RX,
            MAP_PRIVATE | MAP_FIXED,
            fd,
            PAGE
        ),
        (a + PAGE) as i64
    );
    assert_eq!(
        p.os().slices.values().collect::<Vec<_>>(),
        ["@sys/lib/libgreet.so"]
    );
    use Page::{Hole, Shared};
    assert_eq!(pages(&p, a), [Shared, Shared, Shared, Hole, Hole]);
    assert!(mmap(&mut p, 0, 3 * PAGE, PROT_RX, MAP_PRIVATE, fd, 0) > 0);

    // Through the view, three ways to the same bytes: a copy in `/tmp` (with its bit), a
    // name bound to the image's files (its server shares them), and `/boot`.
    for path in [COPY, ALT, "/boot/hello"] {
        let fd = open(&mut p, path, 0);
        assert!(fd >= 0, "{path}");
        assert_eq!(p.os().asks.last().unwrap().0, Road::View, "{path}");
        let (vm, asked) = (p.os().vm.len(), p.os().asked);
        for (prot, flags) in [
            (PROT_RX, MAP_PRIVATE),
            (PROT_EXEC, MAP_PRIVATE),
            (PROT_RX, MAP_SHARED),
        ] {
            assert_eq!(
                mmap(&mut p, 0, 3 * PAGE, prot, flags, fd, 0),
                err(EACCES),
                "{path} {prot} {flags}"
            );
        }
        // Nothing reserved or mapped, and the file's server was not asked for its object.
        assert_eq!(p.os().vm.len(), vm, "{path}");
        assert_eq!(p.os().asked, asked, "{path}");
    }
    // What musl's linker does with a library found under such a name: the span, to read,
    // which works (data, R4: here the file's own pages, read-only); then the code segment
    // at its place, which is refused and changes nothing. musl gives the library up.
    let fd = open(&mut p, ALT, 0);
    let b = mmap(&mut p, 0, 5 * PAGE, PROT_READ, MAP_PRIVATE, fd, 0) as u64;
    assert_eq!(pages(&p, b), [Shared, Shared, Shared, Hole, Hole]);
    let vm = p.os().vm.len();
    assert_eq!(
        mmap(
            &mut p,
            b + PAGE,
            PAGE,
            PROT_RX,
            MAP_PRIVATE | MAP_FIXED,
            fd,
            PAGE
        ),
        err(EACCES)
    );
    assert_eq!(p.os().vm.len(), vm);
    assert_eq!(pages(&p, b), [Shared, Shared, Shared, Hole, Hole]);
    // `mprotect` gives no page execute either (P10): there is no second way.
    assert_eq!(
        call(&mut p, nr::MPROTECT, &[b + PAGE, PAGE, PROT_RX]),
        err(EACCES)
    );

    // A descriptor the starter handed in (a file as stdin, say) was not opened through
    // `sys`, even when it is the image's own file on the image's own server: the rule goes
    // by how this process came by the descriptor, never by what the file says it is.
    let (conn, _) = p.os_mut().open(Road::Sys, "lib/libgreet.so", 0).unwrap();
    let handed = p
        .fds()
        .insert(Fd::File(File::new(conn, true, false, false)))
        .unwrap();
    assert_eq!(
        mmap(&mut p, 0, 3 * PAGE, PROT_RX, MAP_PRIVATE, handed.into(), 0),
        err(EACCES)
    );
    assert!(
        mmap(
            &mut p,
            0,
            3 * PAGE,
            PROT_READ,
            MAP_PRIVATE,
            handed.into(),
            0
        ) > 0
    );
    // No server was asked for a snapshot (phase 7.8 Task 6): code from a file of the view,
    // of `/tmp` too, is refused before anything is asked.
    assert_eq!(p.os().snapshot_asked, 0);

    // The window, for the record: the same name in an unmarked process gives code, since
    // its server hands out an object (only P11's rule applies there).
    let mut p = with_alt(0);
    let fd = open(&mut p, ALT, 0);
    assert!(mmap(&mut p, 0, 3 * PAGE, PROT_RX, MAP_PRIVATE, fd, 0) > 0);
    assert_eq!(p.os().slices.values().collect::<Vec<_>>(), [ALT]);
}

// ---- Phase 7.8 Task 6: the mode `open` asks for, `umask`, `chmod`, `readlink` ----

/// `open(path, flags, mode)`.
fn open_mode(p: &mut Posix<Fake>, path: &str, flags: u64, mode: u64) -> i64 {
    let path = CString::new(path).unwrap();
    call(p, nr::OPEN, &[path.as_ptr() as u64, flags, mode])
}

/// A call that takes a path and a number (`chmod`, `readlink`'s first two).
fn path_call(p: &mut Posix<Fake>, n: i64, path: &str, rest: &[u64]) -> i64 {
    let path = CString::new(path).unwrap();
    let mut args = vec![path.as_ptr() as u64];
    args.extend_from_slice(rest);
    call(p, n, &args)
}

/// Ruling 78-D14: a file `open` creates gets the mode asked for less the `umask` (022 at
/// start), by an exclusive create and then the server's `SetMode`. Only the permission
/// bits count: set-uid, set-gid and sticky are dropped. TCC's 0777 becomes 0755.
#[test]
fn open_creates_with_mode_and_umask() {
    use sumi_proto::dir::{CREATE, EXCLUSIVE, TRUNCATE, WRITE};
    let mut p = posix();
    let flags = p.os().open_flags.len();
    let fd = open_mode(&mut p, "a.out", O_WRONLY | O_CREAT | O_TRUNC, 0o777);
    assert_eq!(fd, 3);
    // One open, exclusive: it made the file.
    assert_eq!(
        p.os().open_flags[flags..],
        [WRITE | CREATE | EXCLUSIVE | TRUNCATE]
    );
    assert_eq!(p.os().chmods, [("/tmp/a.out".to_string(), 0o755)]);
    let text = b"#!";
    assert_eq!(call(&mut p, nr::WRITE, &[3, ptr(&text[0]), 2]), 2);
    assert_eq!(p.os().files["/tmp/a.out"], text);
    // A mask of the process's own; `openat` takes its mode as the fourth argument.
    assert_eq!(call(&mut p, nr::UMASK, &[0o077]), 0o022);
    let path = CString::new("/tmp/private").unwrap();
    assert!(
        call(
            &mut p,
            nr::OPENAT,
            &[
                (-100i64) as u64,
                path.as_ptr() as u64,
                O_RDWR | O_CREAT | O_EXCL,
                0o666
            ]
        ) >= 0
    );
    assert!(open_mode(&mut p, "script", O_WRONLY | O_CREAT, 0o4777) >= 0);
    assert_eq!(
        p.os().chmods[1..],
        [
            ("/tmp/private".to_string(), 0o600),
            ("/tmp/script".to_string(), 0o700)
        ]
    );
    // Nothing made: no mode set.
    assert_eq!(
        open_mode(&mut p, "/tmp/none/x", O_WRONLY | O_CREAT, 0o777),
        err(ENOENT)
    );
    assert_eq!(p.os().chmods.len(), 3);
    // The server refusing the mode: the file it made is taken away again and the open
    // fails, its connection closed (the file never stands with a mode nobody asked for).
    p.os_mut().refuse_set_mode = Some(EACCES);
    let closed = p.os().closed.len();
    assert_eq!(
        open_mode(&mut p, "refused", O_WRONLY | O_CREAT, 0o700),
        err(EACCES)
    );
    assert!(!p.os().files.contains_key("/tmp/refused"));
    assert_eq!(p.os().closed.len(), closed + 1);
    // A server with no modes (`UNSUPPORTED`) keeps its own: the open goes on.
    p.os_mut().refuse_set_mode = Some(ENOTSUP);
    assert!(open_mode(&mut p, "plain", O_WRONLY | O_CREAT, 0o700) >= 0);
    assert!(p.os().files.contains_key("/tmp/plain"));
}

/// Ruling 78-D14, as POSIX says: `O_CREAT` on a file that is there opens it as before and
/// leaves its mode alone; with `O_EXCL` it is `EEXIST`. No mode is set either way.
#[test]
fn open_existing_leaves_the_mode() {
    use sumi_proto::dir::{CREATE, EXCLUSIVE, WRITE};
    let mut p = posix();
    let flags = p.os().open_flags.len();
    assert!(open_mode(&mut p, COPY, O_WRONLY | O_CREAT, 0o777) >= 0);
    // The exclusive create found it; then the open as before, but without `CREATE`: a file
    // removed in between is not made anew with the server's mode (Task 6's review, m1).
    assert_eq!(
        p.os().open_flags[flags..],
        [WRITE | CREATE | EXCLUSIVE, WRITE]
    );
    assert_eq!(p.os().files[COPY], library());
    assert_eq!(
        open_mode(&mut p, COPY, O_RDWR | O_CREAT | O_EXCL, 0o777),
        err(EEXIST)
    );
    // Without `O_CREAT` nothing is created and nothing exclusive asked.
    let flags = p.os().open_flags.len();
    assert!(open_mode(&mut p, COPY, O_RDWR, 0o777) >= 0);
    assert_eq!(p.os().open_flags[flags..], [WRITE]);
    assert!(p.os().chmods.is_empty());
}

/// Task 6's review, m1: a file that is there when the exclusive create looks and gone when
/// `open` opens it (another process removed it in between) is not made anew by that second
/// open, which carries no `CREATE` and finds nothing: the exclusive create is tried again and
/// the file it makes gets the mode asked for less the `umask`, never the server's `0644`. The
/// tries are bounded: a file that keeps coming and going ends the open with `ENOENT`.
#[test]
fn open_retries_a_create_raced_by_a_remove() {
    use sumi_proto::dir::{CREATE, EXCLUSIVE, WRITE};
    let mut p = posix();
    let path = "/tmp/raced";
    p.os_mut().files.insert(path.into(), b"old".to_vec());
    p.os_mut().vanish_on_exists.push(path.into());
    let flags = p.os().open_flags.len();
    assert!(open_mode(&mut p, path, O_WRONLY | O_CREAT, 0o600) >= 0);
    assert_eq!(
        p.os().open_flags[flags..],
        [
            WRITE | CREATE | EXCLUSIVE,
            WRITE,
            WRITE | CREATE | EXCLUSIVE
        ]
    );
    assert_eq!(p.os().chmods, [(path.to_string(), 0o600)]);
    assert_eq!(p.os().files[path], b"");
    // There at every exclusive create and gone at every second open: given up after a few
    // tries, nothing made.
    p.os_mut().flicker = Some(path.into());
    let flags = p.os().open_flags.len();
    assert_eq!(
        open_mode(&mut p, path, O_WRONLY | O_CREAT, 0o600),
        err(ENOENT)
    );
    let tries = p.os().open_flags.len() - flags;
    assert!((2..=8).contains(&tries), "{tries} opens");
    assert_eq!(p.os().chmods.len(), 1);
}

/// `chmod(path, mode)` is the server's `SetMode` on the directory that holds the path, with
/// the mode's `0o7777` bits; the server's answer is the call's.
#[test]
fn chmod_sets_the_mode() {
    let mut p = posix();
    assert_eq!(path_call(&mut p, nr::CHMOD, "x.so", &[0o755]), 0);
    assert_eq!(path_call(&mut p, nr::CHMOD, COPY, &[0o104_755]), 0);
    assert_eq!(path_call(&mut p, nr::CHMOD, "/tmp", &[0o1777]), 0);
    assert_eq!(
        p.os().chmods,
        [
            (COPY.to_string(), 0o755),
            (COPY.to_string(), 0o4755),
            ("/tmp".to_string(), 0o1777)
        ]
    );
    assert_eq!(
        path_call(&mut p, nr::CHMOD, "/tmp/none", &[0o644]),
        err(ENOENT)
    );
    assert_eq!(path_call(&mut p, nr::CHMOD, "", &[0o644]), err(ENOENT));
    p.os_mut().refuse_set_mode = Some(EACCES);
    assert_eq!(path_call(&mut p, nr::CHMOD, COPY, &[0o644]), err(EACCES));
    assert_eq!(p.os().chmods.len(), 3);
    // `fchmod` stays unanswered.
    assert_eq!(call(&mut p, 91, &[3, 0o755]), err(ENOSYS));
    assert_eq!(stderr(&p), "sumi-posix: no syscall 91\n");
}

/// `umask(mask)` sets the mask's `0o777` bits and answers the old mask: 022 at start.
#[test]
fn umask_returns_the_old() {
    let mut p = posix();
    assert_eq!(call(&mut p, nr::UMASK, &[0o077]), 0o022);
    assert_eq!(call(&mut p, nr::UMASK, &[0o7777]), 0o077);
    assert_eq!(call(&mut p, nr::UMASK, &[0]), 0o777);
    assert_eq!(call(&mut p, nr::UMASK, &[0o022]), 0);
    assert!(stderr(&p).is_empty());
}

/// Sumi has no links: `readlink` of a path that exists is `EINVAL` ("not a link"), of one
/// that does not `ENOENT`, so musl's `realpath` walks a path without finding a link in it.
/// Nothing is written to the buffer, and the connection opened to look is closed.
#[test]
fn readlink_is_einval_or_enoent() {
    let mut p = posix();
    let mut buf = [0xaau8; 16];
    let at = buf.as_mut_ptr() as u64;
    for path in [COPY, "x.so", "/tmp", "/", "../boot/hello", "/dev/null"] {
        let conns = p.os().conns.len();
        assert_eq!(
            path_call(&mut p, nr::READLINK, path, &[at, 16]),
            err(EINVAL),
            "{path}"
        );
        assert_eq!(p.os().conns.len(), conns, "{path}");
    }
    for path in ["/tmp/none", "none/x", ""] {
        assert_eq!(
            path_call(&mut p, nr::READLINK, path, &[at, 16]),
            err(ENOENT),
            "{path}"
        );
    }
    assert_eq!(buf, [0xaa; 16]);
    assert!(stderr(&p).is_empty());
}

/// Phase 7.6 spec §5.5.4: descriptor 3 as the start finds it (`start::descriptors`, a stream's
/// read end) reads what its stream holds, and one the starter passed as a write end is written.
#[test]
fn fd_three_from_the_start_reads_its_stream() {
    let mut fake = Fake::new();
    fake.streams.insert(13, b"three\n".to_vec());
    fake.streams.insert(17, Vec::new());
    let mut p = Posix::new(fake, b"/tmp", false);
    let given = ["fd:0", "fd:1", "fd:2", "fd:3", "fd:7"];
    let handles = [10, 11, 12, 13, 17];
    for (n, fd) in sumi_posix::start::descriptors(
        |name| {
            given
                .iter()
                .position(|g| *g == name)
                .map(|i| Handle(handles[i]))
        },
        |h| h == Handle(13),
    ) {
        p.fds().insert_at(n, fd).unwrap();
    }
    let mut buf = [0u8; 64];
    assert_eq!(call(&mut p, nr::READ, &[3, buf.as_mut_ptr() as u64, 64]), 6);
    assert_eq!(&buf[..6], b"three\n");
    let text = b"sev";
    assert_eq!(call(&mut p, nr::WRITE, &[7, ptr(&text[0]), 3]), 3);
    assert_eq!(p.os().streams[&17], b"sev");
    assert_eq!(
        call(&mut p, nr::READ, &[7, buf.as_mut_ptr() as u64, 64]),
        -i64::from(EBADF)
    );
}
