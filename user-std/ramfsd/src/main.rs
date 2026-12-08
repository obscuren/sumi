//! `ramfsd`, files in RAM (consoles spec §14.3; plan 7d Task 3): `/tmp` and `/home`, whose
//! tree, rules and limits are `sumi-ramfs`'s (host-tested). Its job pays for every page.
//!
//! 1. Makes `/tmp` (root's, mode `1777`) and `/home` (root's, `0755`); reads the wall clock
//!    once (`/dev/rtc0`, waited for up to 2 s: the times it gives files; without it, times from
//!    1970); and asks `/svc/accounts` for the accounts: `root` by name, then uids from 1000 up
//!    to the first 100 missing in a row. Each user gets `/home/<name>`, its own, mode `0700`,
//!    with `.config/fude/init` from `/boot/share/skel/` if that is there. It logs
//!    `N homes; 64 MiB and 65536 files per user`.
//! 2. Serves the nodes `tmp` and `home` its supervisor publishes (`NODE` opens on `outgoing`).
//!    The namespace service forwards each client's open on such a node connection with the
//!    client's stamp, which is trusted there (plan 7d Task 1); the connection it makes acts as
//!    that stamp's uid, gid and groups for every request on it, and so does every connection
//!    opened on it in turn (`Who::for_open`, ruling T3-I1): a held directory connection is its
//!    opener's capability. Only a connection that never had a stamped identity (a node open
//!    `nsd` forwarded without one) acts as `nobody` (uid 65534). Root is not special (N10):
//!    every check is `sumi_ramfs::check`'s owner, group and mode rule (invariant F1).
//! 3. Each owner may hold a quarter of the cap (`sumi_ramfs::CAP_FRAMES`, its config's
//!    `frames`) in bytes, pages and nodes' metadata both, and 65 536 nodes; past it the answer
//!    is `NO_SPACE` (invariant F2). The first time a user reaches it is logged. Before each
//!    open and request the heap's room is probed (`sumi_ramfs::heap_room`): a heap that cannot
//!    grow answers `NO_SPACE` rather than aborting the service (ruling T3-I2).
//!
//! Requests: a directory connection answers `ReadDir`, `Stat`, `Mkdir`, `Unlink`, `Rename` and
//! `SetMode`; a file connection `Stat`, `Read` (if it was opened by someone who may read),
//! `Write`, `SetSize` (if opened with `WRITE` by someone who may write) and `Sync`; anything
//! else is `UNSUPPORTED`, and what does not decode `BAD_MESSAGE`.
//!
//! Exit codes: 1 a bootstrap handle is missing; 3 no port or server; 4 the port failed.

use std::collections::{BTreeMap, BTreeSet};
use std::process::ExitCode;
use std::time::SystemTime;

use sumi_proto::accounts::{LookupName, LookupUid, UserReply};
use sumi_proto::dir::{self, Entry, Mkdir, NODE, ReadDir, ReadDirReply, Rename, SetMode, Unlink};
use sumi_proto::file::{
    self, READ_MAX, Read, ReadReply, SetSize, Stat, StatReply, Sync, Write, WriteReply,
};
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::{
    BAD_MESSAGE, NO_SPACE, NOT_DIR, NOT_FOUND, OK, Status, UNSUPPORTED, from_error, kind,
};
use sumi_ramfs::{CAP_FRAMES, Fs, Ino, Limits, Who, heap_room};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::{
    Error, Handle, MsgInfo, bootstrap, call, deadline_after, debug_format, debug_write,
    handle_close, ns, port_create,
};

const SECOND: u64 = 1_000_000_000;
/// How long the wall clock may take to appear (devd binds `/dev/rtc0` as it starts).
const RTC_WAIT_NS: u64 = 2 * SECOND;
/// How long `/svc/accounts` may take to appear, and to answer each lookup.
const ACCOUNTS_WAIT_NS: u64 = 10 * SECOND;
/// The first uid of a person (spec §16.2), and how many missing in a row end the search.
const FIRST_PERSON: u32 = 1000;
const GAP: u32 = 100;
/// Where a new home's start files come from, and the one it copies.
const SKEL: &str = "/boot/share/skel";
const SKEL_FILES: &[&str] = &[".config/fude/init"];
/// The most bytes of a start file copied.
const SKEL_MAX: u64 = 1 << 20;
/// The mode of a home, and of the directories made in it for the start files.
const HOME_MODE: u16 = 0o700;
const SKEL_DIR_MODE: u16 = 0o755;

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// What a connection reaches, and as whom.
struct Conn {
    ino: Ino,
    who: Who,
    /// A node connection (`tmp`, `home`): only opens.
    node: bool,
    kind: u32,
    read: bool,
    write: bool,
}

struct Ramfsd {
    log: Handle,
    fs: Fs,
    /// The roots: `tmp` and `home`.
    roots: [(&'static str, Ino); 2],
    conns: BTreeMap<u64, Conn>,
    /// The owners whose limit was logged.
    warned: BTreeSet<u32>,
}

/// Nanoseconds since 1970 now (since boot if the wall clock was not read).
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
        if self.warned.insert(uid) {
            self.say(format_args!("uid {uid} is out of room"));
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
                        reply_with(header, HEADER_LEN + 6 + dir::READ_DIR_MAX, |b| {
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
                if r == Err(NO_SPACE) && self.warned.insert(who.uid) {
                    self.say(format_args!("uid {} is out of room", who.uid));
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
            file::SYNC => status(header, Sync::decode(msg).map(drop)),
            _ => Reply::status(header, UNSUPPORTED),
        }
    }
}

impl Handler for Ramfsd {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        let (ino, who, node) = match open.from {
            // Only the supervisor's `NODE` opens come on `outgoing`, on their own behalf.
            None => {
                let root = self.roots.iter().find(|(name, _)| *name == open.path);
                match root {
                    Some(&(_, ino)) if open.flags == NODE && open.on_behalf_of.is_none() => {
                        (ino, Who::nobody(), true)
                    }
                    _ => return Err(NOT_FOUND),
                }
            }
            // `NODE` never gets here (`Admission` refuses it on an accepted connection).
            Some(from) => {
                let base = self.conns.get(&from).ok_or(NOT_FOUND)?;
                if base.kind != kind::DIR {
                    return Err(NOT_DIR);
                }
                // The trusted stamp on a node connection; else the held connection's own.
                let who = Who::for_open(&base.who, base.node, open.on_behalf_of);
                (base.ino, who, false)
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
                    kind: kind::DIR,
                    read: false,
                    write: false,
                },
            );
            return Ok(kind::DIR);
        }
        let opened = self.fs.open(ino, open.path, open.flags, &who, now());
        if opened == Err(NO_SPACE) && self.warned.insert(who.uid) {
            self.say(format_args!("uid {} is out of room", who.uid));
        }
        let opened = opened?;
        self.conns.insert(
            open.conn,
            Conn {
                ino: opened.ino,
                who,
                node: false,
                kind: opened.kind,
                read: opened.read,
                write: opened.write,
            },
        );
        Ok(opened.kind)
    }

    fn request(&mut self, conn: u64, msg: &[u8], _: &MsgInfo, handles: &[Handle]) -> Option<Reply> {
        // No request here carries a handle (a `GetVmo`'s quota is closed: unsupported).
        close(handles);
        let header = match Header::decode(msg) {
            Ok(h) => h,
            Err(_) => return Some(Reply::status(&Header::new(0), BAD_MESSAGE)),
        };
        // Taken out while it is served, so the tree can be changed; put back after.
        let c = self.conns.remove(&conn)?;
        // The reply's buffers come from a block given back (a heap that cannot grow:
        // `NO_SPACE`, never an abort).
        let reply = if let Err(s) = heap_room() {
            Reply::status(&header, s)
        } else if c.node {
            Reply::status(&header, UNSUPPORTED)
        } else if c.kind == kind::DIR {
            self.dir_request(&c, &header, msg)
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

/// Reads the wall clock once, after waiting for `/dev/rtc0` (std keeps its first reading).
fn read_clock(log: Handle) {
    let rtc = ns::root().map(|view| {
        let got = ns::open_wait(view, "/dev/rtc0", 0, deadline_after(RTC_WAIT_NS));
        close(&[view]);
        got
    });
    match rtc {
        Some(Ok((conn, _))) => close(&[conn]),
        _ => {
            let _ = debug_write(log, "no wall clock: file times count from 1970");
        }
    }
    // The first reading fixes the clock for the process.
    let _ = SystemTime::now();
}

/// One lookup on `/svc/accounts`: the user's name, uid and gid, or `None` (none, or no
/// answer).
fn lookup(
    accounts: Handle,
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
) -> Option<(String, u32, u32)> {
    let mut request = vec![0u8; 512];
    let n = encode(&mut request).ok()?;
    let mut reply = vec![0u8; 4096];
    let info = call(
        accounts,
        &mut request[..n],
        &[],
        &mut reply,
        &mut [],
        deadline_after(ACCOUNTS_WAIT_NS),
    )
    .ok()?;
    let reply = UserReply::decode(&reply[..(info.bytes as usize).min(reply.len())]).ok()?;
    Some((reply.user.name.to_string(), reply.user.uid, reply.user.gid))
}

/// The accounts that get a home: `root`, then uids from [`FIRST_PERSON`] up to the first
/// [`GAP`] missing in a row. Empty (and logged) without `/svc/accounts`.
fn accounts(log: Handle) -> Vec<(String, u32, u32)> {
    let Some(view) = ns::root() else {
        let _ = debug_write(log, "no namespace: no homes");
        return Vec::new();
    };
    let opened = ns::open_wait(view, "/svc/accounts", 0, deadline_after(ACCOUNTS_WAIT_NS));
    close(&[view]);
    let conn = match opened {
        Ok((conn, _)) => conn,
        Err(s) => {
            let _ = debug_format(
                log,
                format_args!(
                    "no /svc/accounts ({}): no homes",
                    sumi_rt::supervise::StatusName(s)
                ),
            );
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    if let Some(root) = lookup(conn, |b| LookupName { name: "root" }.encode(b)) {
        out.push(root);
    }
    let mut missing = 0;
    let mut uid = FIRST_PERSON;
    while missing < GAP {
        match lookup(conn, |b| LookupUid { uid }.encode(b)) {
            Some(user) => {
                missing = 0;
                out.push(user);
            }
            None => missing += 1,
        }
        let Some(next) = uid.checked_add(1) else {
            break;
        };
        uid = next;
    }
    close(&[conn]);
    out
}

/// The start files of a new home, read once: `(path below the home, bytes)`.
fn skel_files() -> Vec<(&'static str, Vec<u8>)> {
    let mut out = Vec::new();
    for &rel in SKEL_FILES {
        let path = format!("{SKEL}/{rel}");
        let small = std::fs::metadata(&path).is_ok_and(|m| m.len() <= SKEL_MAX);
        if small && let Ok(bytes) = std::fs::read(&path) {
            out.push((rel, bytes));
        }
    }
    out
}

/// Makes `/home/<name>` for the user, with the start files; whether it did.
fn make_home(
    fs: &mut Fs,
    home: Ino,
    (name, uid, gid): &(String, u32, u32),
    skel: &[(&str, Vec<u8>)],
) -> Result<(), Status> {
    let t = now();
    let dir = fs.make_dir_as(home, name, *uid, *gid, HOME_MODE, t)?;
    for (rel, bytes) in skel {
        let mut at = dir;
        let mut parts = rel.split('/').peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_some() {
                at = match fs.make_dir_as(at, part, *uid, *gid, SKEL_DIR_MODE, t) {
                    Ok(ino) => ino,
                    Err(s) if s == sumi_proto::EXISTS => {
                        fs.lookup(at, part, &Who::new(*uid, *gid, &[]))?
                    }
                    Err(s) => return Err(s),
                };
            } else {
                let file = fs.make_file_as(at, part, *uid, *gid, sumi_ramfs::CREATE_MODE, t)?;
                fs.write(file, 0, bytes, t)?;
            }
        }
    }
    Ok(())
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
    let limits = Limits::of_cap(CAP_FRAMES);
    let mut fs = Fs::new(limits);
    read_clock(log);
    let t = now();
    // Two roots: nothing is there yet, so they are made.
    let (Ok(tmp), Ok(home)) = (fs.make_root(0, 0, 0o1777, t), fs.make_root(0, 0, 0o755, t)) else {
        let _ = debug_write(log, "cannot make /tmp and /home");
        return ExitCode::from(3);
    };
    let skel = skel_files();
    let mut homes = 0;
    for user in accounts(log) {
        match make_home(&mut fs, home, &user, &skel) {
            Ok(()) => homes += 1,
            Err(s) => {
                let _ = debug_format(
                    log,
                    format_args!(
                        "no home for {}: {}",
                        user.0,
                        sumi_rt::supervise::StatusName(s)
                    ),
                );
            }
        }
    }
    let _ = debug_format(
        log,
        format_args!(
            "{homes} homes; {} MiB and {} files per user",
            limits.user_bytes >> 20,
            limits.user_inodes
        ),
    );
    let Ok(port) = port_create() else {
        let _ = debug_write(log, "no port");
        return ExitCode::from(3);
    };
    let Ok(mut server) = Server::new(port, outgoing) else {
        let _ = debug_write(log, "cannot serve /tmp and /home");
        return ExitCode::from(3);
    };
    server.set_log(log);
    let mut r = Ramfsd {
        log,
        fs,
        roots: [("tmp", tmp), ("home", home)],
        conns: BTreeMap::new(),
        warned: BTreeSet::new(),
    };
    let e = server.run(&mut r);
    let _ = debug_format(log, format_args!("port failed: {e:?}"));
    ExitCode::from(4)
}
