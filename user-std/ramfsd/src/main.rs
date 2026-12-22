//! `ramfsd`, files in RAM (consoles spec §14.3; plan 7d Task 3): `/tmp`, whose tree, rules and
//! limits are `sumi-ramfs`'s (host-tested). Its job pays for every page. The homes, and their
//! node `/admin/homes`, are `kurafsd`'s since phase 10 stage 3 (Task 10).
//!
//! 1. Waits up to 4 s for the kernel's wall clock to be set (the times it gives files, asked
//!    for each time; while there is no date, times from 1970), then makes `/tmp` (root's, mode
//!    `1777`). It logs
//!    `/tmp: 64 MiB and at most 43662 files per user` at the full cap (the most nodes a
//!    quarter holds, below spec §23's 65 536: task 3 re-review N3; the login boot's smaller
//!    cap gives `61 MiB and at most 41615`).
//! 2. Serves the node `tmp` its supervisor publishes (`NODE` opens on `outgoing`).
//!    The namespace service forwards each client's open on such a node connection with the
//!    client's stamp, which is trusted there (plan 7d Task 1); the connection it makes acts as
//!    that stamp's uid, gid and groups for every request on it, and so does every connection
//!    opened on it in turn (`Who::for_open`, ruling T3-I1): a held directory connection is its
//!    opener's capability. Only a connection that never had a stamped identity (a node open
//!    `nsd` forwarded without one) acts as `nobody` (uid 65534). Root is not special (N10):
//!    every check is `sumi_ramfs::check`'s owner, group and mode rule (invariant F1).
//! 3. Each owner may hold a quarter of the cap (its config's `frames`: `sumi_ramfs::CAP_FRAMES`,
//!    or less given as the argument `frames N` too, `sumi_ramfs::cap_from_args`, ruling
//!    T6-NC1; a bad argument is logged and it ends with 2) in bytes, pages and nodes' metadata
//!    both, and 65 536 nodes (about 43 660 reachable in a 64 MiB quarter); past it the answer
//!    is `NO_SPACE` (invariant F2). The first time a user reaches it is logged, with how much
//!    more the heap could get then (`uid N is out of room; the heap can grow M KiB more`, or
//!    `at least 4096 KiB`: `sumi_ramfs::probe_room` takes at most 4 MiB and gives it back at
//!    once; rulings T6-NC1, T6-I1). Before each open, and each request that can grow the
//!    heap (`sumi_ramfs::needs_heap_room`), the heap's room is probed
//!    (`sumi_ramfs::heap_room`): a heap that cannot grow answers `NO_SPACE` rather than
//!    aborting the service (ruling T3-I2), and still serves `Unlink`, `SetSize`, `SetMode`,
//!    `Sync` and `Stat`, so space can be given back (task 3 re-review N2).
//!
//! Requests: a directory connection answers `ReadDir`, `Stat`, `Mkdir`, `Unlink`, `Rename` and
//! `SetMode`; a file connection `Stat`, `Read` (if it was opened by someone who may read),
//! `Write`, `SetSize` (if opened with `WRITE` by someone who may write), `SetTimes` (Linux's
//! rule: `Fs::set_mtime`), `Sync` and
//! `GetSnapshot` (below); anything else is `UNSUPPORTED` (`GetVmo` and `GetSlice` too: its
//! files are written, never shared as objects; ruling 78-D3), and what does not decode
//! `BAD_MESSAGE`. Only `GetSnapshot` carries a handle (its quota); every other request's
//! handles are closed unread.
//!
//! **Snapshots** (phase 7.8 Task 5; spec §5.3, invariants F1, F2, J13). `ramfsd` is granted
//! the code authority (`code_authority`: `CODE`, with which it freezes a memory object into
//! code; with `kurafsd`, the services that hold it, ruling 78-D2 and phase 10 stage 3). A `GetSnapshot` on a file connection
//! is answered only if the connection may read (`ACCESS_DENIED` otherwise), and only if its
//! identity has **execute** permission on the file by F1's one rule, the owner's bits for the
//! owner, else the group's, else the others' (`sumi_ramfs::Fs::snapshot_allowed`; no uid is
//! special: `ACCESS_DENIED`). An empty file is answered with its size, 0, and no object. Any
//! other: a memory object of the file's size in whole pages is made against the quota that
//! came with the request (`vmo_create_charged`: the asker's job pays, frames and record, for
//! as long as the snapshot lives; a quota too small is the kernel's `NoMemory`, sent on as
//! `NO_SPACE`), the file's bytes are written in (in pieces of at most `READ_MAX`; the object
//! is born zeroed, so what lies after the file's end is zeros, never this heap's bytes), it is
//! frozen (`vmo_freeze`), the writable handle and the quota are closed, and the frozen handle
//! is sent, with exactly `VMO_FROZEN_RIGHTS` (`READ | MAP | EXECUTE | DUPLICATE | TRANSFER`).
//! Every ask makes a new object; nothing is cached, and nothing of it counts in the file
//! owner's quarter. One request is served at a time, so the snapshot is the file at one
//! instant; later writes, cuts and removals of the file leave it as it was. Without the code
//! authority (a configuration that does not grant it) `GetSnapshot` is `UNSUPPORTED`, and no
//! file of `ramfsd` runs.
//!
//! A `Stat` names the file (phase 7.7): `file_id` is the node's number (`sumi-ramfs`: never
//! 0, never given again), `service_id` a random number drawn at start, so no file here is
//! taken for one of another server's.
//!
//! Exit codes: 1 a bootstrap handle is missing; 3 no port or server; 4 the port failed.

use std::collections::{BTreeMap, BTreeSet};
use std::process::ExitCode;
use std::time::SystemTime;

use sumi_proto::dir::{self, Entry, Mkdir, NODE, ReadDir, ReadDirReply, Rename, SetMode, Unlink};
use sumi_proto::file::{
    self, GetSnapshot, GetSnapshotReply, READ_MAX, Read, ReadReply, SET_TIMES_NOW, SetSize,
    SetTimes, Stat, StatReply, Sync, Write, WriteReply,
};
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::{
    BAD_MESSAGE, NO_SPACE, NOT_DIR, NOT_FOUND, OK, Status, UNSUPPORTED, from_error, kind,
};
use sumi_ramfs::{
    Fs, Ino, Limits, Room, Who, cap_from_args, heap_room, needs_heap_room, probe_room,
};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::{
    Error, Handle, MsgInfo, bootstrap, deadline_after, debug_format, debug_write, handle_close,
    port_create, vmo_create, vmo_create_charged, vmo_freeze, vmo_write, wall_clock_missing,
    wall_clock_wait,
};

const SECOND: u64 = 1_000_000_000;
/// How long the wall clock may take to be set: longer than `clockd` itself may take, 3.2 s when
/// the clock's driver restarts (three tries of 1 s, 100 ms apart), or the first files would be
/// dated from 1970 just before the date came.
const CLOCK_WAIT_NS: u64 = 4 * SECOND;

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// What a connection reaches, and as whom.
struct Conn {
    access: dir::Access,
    ino: Ino,
    who: Who,
    /// A node connection (`tmp`): only opens.
    node: bool,
    kind: u32,
    read: bool,
    write: bool,
}

struct Ramfsd {
    log: Handle,
    fs: Fs,
    /// The root: `tmp`.
    tmp: Ino,
    conns: BTreeMap<u64, Conn>,
    /// The owners whose limit was logged.
    warned: BTreeSet<u32>,
    /// What `Stat` names this server by (phase 7.7): random, drawn at start, never 0.
    service_id: u64,
    /// The code authority (phase 7.8), with which snapshots are frozen; none: no snapshots.
    code: Option<Handle>,
}

/// Nanoseconds since 1970 now (since boot while the system has no date).
fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

/// A whole reply with the request's `txid`: `len` bytes at most, written by `encode`; a status
/// reply if it does not encode.
fn reply_with(
    header: &Header,
    len: usize,
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
) -> Reply {
    let mut bytes = vec![0u8; len];
    match encode(&mut bytes) {
        Ok(n) => {
            bytes.truncate(n);
            let _ = set_txid(&mut bytes, header.txid);
            Reply {
                bytes,
                handles: Vec::new(),
            }
        }
        Err(status) => Reply::status(header, status),
    }
}

fn status(header: &Header, result: Result<(), Status>) -> Reply {
    Reply::status(header, result.err().unwrap_or(OK))
}

impl Ramfsd {
    fn say(&self, args: std::fmt::Arguments) {
        let _ = debug_format(self.log, args);
    }

    /// Logs the first `NO_SPACE` of the file `ino`'s owner.
    fn note_full(&mut self, ino: Ino, result: Status) {
        if result != NO_SPACE {
            return;
        }
        let Some(uid) = self.fs.node(ino).map(|n| n.uid) else {
            return;
        };
        self.out_of_room(uid);
    }

    /// Logs the first `NO_SPACE` of `uid`, with how much more the heap could get then (ruling
    /// T6-NC1: the login boot checks the machine still has room when `guest`'s quarter is full,
    /// so the quota, not the machine, refused it).
    fn out_of_room(&mut self, uid: u32) {
        if self.warned.insert(uid) {
            // At most 4 MiB, given back at once, and nothing allocated (ruling T6-I1).
            let room = probe_room(|size| vmo_create(size).ok(), |h| close(&[h]));
            self.say(format_args!(
                "uid {uid} is out of room; the heap can grow {} more",
                Room(room)
            ));
        }
    }

    /// A directory connection's request.
    fn dir_request(&mut self, c: &Conn, header: &Header, msg: &[u8]) -> Reply {
        let (ino, who) = (c.ino, &c.who);
        let t = now();
        match header.ordinal {
            dir::READ_DIR => match ReadDir::decode(msg) {
                Ok(r) => match self.fs.read_dir(ino, who, r.cursor, dir::READ_DIR_MAX) {
                    Ok((names, next_cursor)) => {
                        let reply = ReadDirReply {
                            next_cursor,
                            entries: names
                                .iter()
                                .map(|(name, kind)| Entry {
                                    kind: *kind,
                                    name: name.as_str(),
                                })
                                .collect(),
                        };
                        reply_with(header, HEADER_LEN + 10 + dir::READ_DIR_MAX, |b| {
                            reply.encode(b)
                        })
                    }
                    Err(s) => Reply::status(header, s),
                },
                Err(s) => Reply::status(header, s),
            },
            dir::MKDIR => {
                let r = Mkdir::decode(msg)
                    .and_then(|m| self.fs.mkdir(ino, m.path, m.mode, who, t).map(drop));
                if r == Err(NO_SPACE) {
                    self.out_of_room(who.uid);
                }
                status(header, r)
            }
            dir::UNLINK => status(
                header,
                Unlink::decode(msg).and_then(|m| self.fs.unlink(ino, m.path, who, t)),
            ),
            dir::RENAME => status(
                header,
                Rename::decode(msg).and_then(|m| self.fs.rename(ino, m.from, m.to, who, t)),
            ),
            dir::SET_MODE => status(
                header,
                SetMode::decode(msg).and_then(|m| self.fs.set_mode(ino, m.path, m.mode, who, t)),
            ),
            file::STAT => self.stat(ino, header, msg),
            _ => Reply::status(header, UNSUPPORTED),
        }
    }

    fn stat(&self, ino: Ino, header: &Header, msg: &[u8]) -> Reply {
        let st = Stat::decode(msg).and_then(|_| self.fs.stat(ino));
        match st {
            Ok(st) => reply_with(header, StatReply::LEN, |b| {
                StatReply {
                    size: st.size,
                    kind: st.kind,
                    uid: st.uid,
                    gid: st.gid,
                    mode: st.mode,
                    mtime_ns: st.mtime_ns,
                    file_id: st.file_id,
                    service_id: self.service_id,
                }
                .encode(b)
            }),
            Err(s) => Reply::status(header, s),
        }
    }

    /// A file connection's request.
    fn file_request(&mut self, c: &Conn, header: &Header, msg: &[u8]) -> Reply {
        let denied = from_error(Error::AccessDenied);
        match header.ordinal {
            file::STAT => self.stat(c.ino, header, msg),
            file::READ => match Read::decode(msg) {
                Ok(_) if !c.read => Reply::status(header, denied),
                Ok(r) => {
                    let mut data = vec![0u8; (r.len as usize).min(READ_MAX)];
                    match self.fs.read(c.ino, r.offset, &mut data) {
                        Ok(n) => reply_with(header, HEADER_LEN + 4 + n, |b| {
                            ReadReply { bytes: &data[..n] }.encode(b)
                        }),
                        Err(s) => Reply::status(header, s),
                    }
                }
                Err(s) => Reply::status(header, s),
            },
            file::WRITE => match Write::decode(msg) {
                Ok(_) if !c.write => Reply::status(header, denied),
                Ok(w) => match self.fs.write(c.ino, w.offset, w.bytes, now()) {
                    // At most WRITE_MAX (32 KiB): fits.
                    Ok(n) => reply_with(header, HEADER_LEN + 4, |b| {
                        WriteReply { written: n as u32 }.encode(b)
                    }),
                    Err(s) => {
                        self.note_full(c.ino, s);
                        Reply::status(header, s)
                    }
                },
                Err(s) => Reply::status(header, s),
            },
            file::SET_SIZE => match SetSize::decode(msg) {
                Ok(_) if !c.write => Reply::status(header, denied),
                Ok(s) => status(header, self.fs.set_size(c.ino, s.size, now())),
                Err(s) => Reply::status(header, s),
            },
            // Linux's rule (`Fs::set_mtime`, invariant F1): "now" by the owner or a connection
            // opened for writing, a given time by the owner only.
            file::SET_TIMES => status(
                header,
                SetTimes::decode(msg).and_then(|t| {
                    let when = (t.mtime_ns != SET_TIMES_NOW).then_some(t.mtime_ns);
                    self.fs.set_mtime(c.ino, &c.who, when, c.write, now())
                }),
            ),
            file::SYNC => status(header, Sync::decode(msg).map(drop)),
            _ => Reply::status(header, UNSUPPORTED),
        }
    }

    /// A file connection's `GetSnapshot` with its `handles` (which must be exactly the quota;
    /// closed either way): see the crate docs.
    fn snapshot(&mut self, c: &Conn, header: &Header, msg: &[u8], handles: &[Handle]) -> Reply {
        let quota = match (self.code, GetSnapshot::decode(msg), handles) {
            (None, _, _) => Err(UNSUPPORTED),
            (_, Err(s), _) => Err(s),
            (Some(code), Ok(_), &[quota]) => Ok((code, quota)),
            _ => Err(BAD_MESSAGE),
        };
        let made = match quota {
            Ok((code, quota)) => {
                let made = self.make_snapshot(c, code, quota);
                close(&[quota]);
                made
            }
            Err(s) => {
                close(handles);
                Err(s)
            }
        };
        let (object, size) = match made {
            Ok(made) => made,
            Err(s) => return Reply::status(header, s),
        };
        let mut reply = reply_with(header, HEADER_LEN + 8, |b| {
            GetSnapshotReply { size }.encode(b)
        });
        match object {
            // A reply that did not encode (it always does) is a status: the object is closed.
            Some(object) if reply.bytes.len() == HEADER_LEN + 8 => reply.handles.push(object),
            Some(object) => close(&[object]),
            None => {}
        }
        reply
    }

    /// The snapshot of the file `c` reaches, made against `quota` and frozen with `code`, and
    /// the file's size: `None` for an empty file. The quota stays the caller's to close.
    fn make_snapshot(
        &self,
        c: &Conn,
        code: Handle,
        quota: Handle,
    ) -> Result<(Option<Handle>, u64), Status> {
        if !c.read {
            return Err(from_error(Error::AccessDenied));
        }
        let size = self.fs.snapshot_allowed(c.ino, &c.who)?;
        if size == 0 {
            return Ok((None, 0));
        }
        // Whole pages (a file is at most `MAX_FILE_SIZE`: no overflow); the asker pays.
        let pages = size.div_ceil(sumi_ramfs::PAGE as u64) * sumi_ramfs::PAGE as u64;
        let vmo = vmo_create_charged(quota, pages).map_err(|e| match e {
            Error::NoMemory => NO_SPACE,
            e => from_error(e),
        })?;
        let frozen = self.fill(c.ino, vmo, size).and_then(|()| {
            // The new handle has exactly `VMO_FROZEN_RIGHTS`, what the asker needs (run it,
            // map it, pass it on): `vmo_freeze` gives no more, whatever `vmo` had (ruling
            // 78-T3-cv), and never `WRITE`.
            vmo_freeze(code, vmo).map_err(from_error)
        });
        // The writable handle: closed whatever happened (its `WRITE` is dead once frozen).
        close(&[vmo]);
        frozen.map(|frozen| (Some(frozen), size))
    }

    /// Writes the `size` bytes of the file `ino` into `vmo` from its start, in pieces of at
    /// most `READ_MAX`; what lies after them stays the zeros the object was born with.
    fn fill(&self, ino: Ino, vmo: Handle, size: u64) -> Result<(), Status> {
        let mut piece = vec![0u8; (size as usize).min(READ_MAX)];
        let mut at = 0;
        while at < size {
            let n = self.fs.read(ino, at, &mut piece)?;
            if n == 0 {
                break;
            }
            vmo_write(vmo, at, &piece[..n]).map_err(from_error)?;
            at += n as u64;
        }
        Ok(())
    }
}

impl Handler for Ramfsd {
    /// Every flag: it writes, makes and cuts files.
    fn open_flags(&self) -> u32 {
        dir::OPEN_FLAGS
    }

    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        let (ino, who, node, access) = match open.from {
            // Only the supervisor's `NODE` opens come on `outgoing`, on their own behalf.
            None => {
                let supervisor = open.flags == NODE && open.on_behalf_of.is_none();
                if !supervisor || open.path != "tmp" {
                    return Err(NOT_FOUND);
                }
                (self.tmp, Who::nobody(), true, dir::Access::Normal)
            }
            // `NODE` never gets here (`Admission` refuses it on an accepted connection).
            Some(from) => {
                let base = self.conns.get(&from).ok_or(NOT_FOUND)?;
                if base.kind != kind::DIR {
                    return Err(NOT_DIR);
                }
                // The trusted stamp on a node connection; else the held connection's own.
                let who = Who::for_open(&base.who, base.node, open.on_behalf_of);
                (base.ino, who, false, base.access.child(open.flags)?)
            }
        };
        // The connection's entry (here and in the server) comes from a block given back.
        heap_room()?;
        if node {
            self.conns.insert(
                open.conn,
                Conn {
                    ino,
                    who,
                    node: true,
                    access,
                    kind: kind::DIR,
                    read: false,
                    write: false,
                },
            );
            return Ok(kind::DIR);
        }
        let opened = self
            .fs
            .open(ino, open.path, open.flags, open.mode, &who, now());
        if opened == Err(NO_SPACE) {
            self.out_of_room(who.uid);
        }
        let opened = opened?;
        self.conns.insert(
            open.conn,
            Conn {
                ino: opened.ino,
                who,
                node: false,
                access,
                kind: opened.kind,
                read: opened.read,
                write: opened.write,
            },
        );
        Ok(opened.kind)
    }

    fn request(&mut self, conn: u64, msg: &[u8], _: &MsgInfo, handles: &[Handle]) -> Option<Reply> {
        let header = match Header::decode(msg) {
            Ok(h) => h,
            Err(_) => {
                close(handles);
                return Some(Reply::status(&Header::new(0), BAD_MESSAGE));
            }
        };
        // Taken out while it is served, so the tree can be changed; put back after.
        let Some(mut c) = self.conns.remove(&conn) else {
            close(handles);
            return None;
        };
        if !c.node {
            if let Some(code) = c.access.intercept(header, msg, handles.len()) {
                close(handles);
                self.conns.insert(conn, c);
                return Some(Reply::status(&header, code));
            }
        }
        // Only a file's `GetSnapshot` carries a handle (its quota), which `snapshot` takes; any
        // other request's are closed unread (a `GetVmo`'s quota: unsupported).
        let snapshot = !c.node && c.kind == kind::FILE && header.ordinal == file::GET_SNAPSHOT;
        if !snapshot {
            close(handles);
        }
        // The reply's buffers come from a block given back (a heap that cannot grow:
        // `NO_SPACE`, never an abort); a request that allocates nothing but a small reply is
        // served anyway, so space can be given back at the cap (task 3 re-review N2).
        let probed = if c.node || !needs_heap_room(c.kind, header.ordinal) {
            Ok(())
        } else {
            heap_room()
        };
        let reply = if let Err(s) = probed {
            if snapshot {
                close(handles);
            }
            Reply::status(&header, s)
        } else if c.node {
            Reply::status(&header, UNSUPPORTED)
        } else if c.kind == kind::DIR {
            self.dir_request(&c, &header, msg)
        } else if snapshot {
            self.snapshot(&c, &header, msg, handles)
        } else {
            self.file_request(&c, &header, msg)
        };
        self.conns.insert(conn, c);
        Some(reply)
    }

    fn closed(&mut self, conn: u64) {
        self.conns.remove(&conn);
    }
}

/// Waits until the kernel has the date or knows that there is none (`clockd`), so that the
/// first times given are right. [`now`] asks the kernel each time: a clock set later than this
/// wait is followed too.
fn wait_for_clock(log: Handle) {
    if wall_clock_wait(deadline_after(CLOCK_WAIT_NS)).is_none()
        && let Some(why) = wall_clock_missing()
    {
        let _ = debug_format(log, format_args!("{why}: file times count from 1970"));
    }
}

fn main() -> ExitCode {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return ExitCode::from(1);
    };
    let Some(outgoing) = boot.take("outgoing") else {
        let _ = debug_write(log, "a bootstrap handle is missing");
        return ExitCode::from(1);
    };
    // Phase 7.8: the code authority, if the configuration grants it (`GetSnapshot`).
    let code = boot.take("code_authority");
    // Ruling T6-NC1: the cap it runs with (its config's `frames`, given as `frames N`), or
    // none at all: a cap it was not meant to have is never served.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cap = match cap_from_args(args.iter().map(String::as_str)) {
        Ok(cap) => cap,
        Err(why) => {
            let _ = debug_format(log, format_args!("{why}; not starting"));
            return ExitCode::from(2);
        }
    };
    let limits = Limits::of_cap(cap);
    let mut fs = Fs::new(limits);
    wait_for_clock(log);
    let t = now();
    // The root: nothing is there yet, so it is made.
    let Ok(tmp) = fs.make_root(0, 0, 0o1777, t) else {
        let _ = debug_write(log, "cannot make /tmp");
        return ExitCode::from(3);
    };
    let _ = debug_format(
        log,
        format_args!(
            "/tmp: {} MiB and at most {} files per user",
            limits.user_bytes >> 20,
            limits.user_nodes_reachable()
        ),
    );
    let own = sumi_rt::lifecycle::take();
    let Ok(port) = port_create() else {
        let _ = debug_write(log, "no port");
        return ExitCode::from(3);
    };
    let Ok(mut server) = Server::new(port, outgoing) else {
        let _ = debug_write(log, "cannot serve /tmp");
        return ExitCode::from(3);
    };
    server.set_log(log);
    let mut r = Ramfsd {
        log,
        fs,
        tmp,
        conns: BTreeMap::new(),
        warned: BTreeSet::new(),
        service_id: sumi_rt::file::service_id(),
        code,
    };
    // A `STOP` on its `lifecycle` (shutdown spec §6.5): files in RAM, nothing to save.
    match server.run_until_stop(&mut r, own) {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = debug_format(log, format_args!("port failed: {e:?}"));
            ExitCode::from(4)
        }
    }
}
