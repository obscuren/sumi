//! The wire: what each connection reaches and as whom ([`Conn`]), and the requests on it
//! ([`Kurafsd`], the `sumi_rt::serve::Handler`). See the crate docs for the rules.

use std::collections::BTreeMap;

use sumi_kurafs_serve::{Fs, Node, SkelEntry};
use sumi_proto::dir::{
    self, CREATE, Entry, Mkdir, NODE, ReadDir, ReadDirReply, Rename, SetMode, TRUNCATE, Unlink,
};
use sumi_proto::file::{
    self, GetSnapshot, GetSnapshotReply, READ_MAX, Read, ReadReply, SET_TIMES_NOW, SetSize,
    SetTimes, Stat, StatReply, Sync, Write, WriteReply,
};
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::homes::{MAKE_HOME, MakeHome, REMOVE_HOME, RemoveHome};
use sumi_proto::{
    BAD_MESSAGE, NO_SPACE, NOT_DIR, NOT_FOUND, OK, Status, UNSUPPORTED, from_error, kind,
};
use sumi_ramfs::{PAGE, Who, heap_room, needs_heap_room};
use sumi_rt::serve::{Handler, OpenRequest, Reply};
use sumi_rt::supervise::StatusName;
use sumi_rt::{
    Error, Handle, MsgInfo, debug_format, handle_close, vmo_create_charged, vmo_freeze, vmo_write,
};

use crate::{PoolDisk, now};

/// The node the homes connection is opened on (`admin:/admin/homes`).
const ADMIN_NODE: &str = "admin";
/// The nodes of the tree its supervisor publishes: `/home` and the volumes `etc` and `var`.
const TREE_NODES: [&str; 3] = ["home", "etc", "var"];

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// Where a connection is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    /// A node connection of the tree (`home`, `etc`, `var`): only opens, below this node.
    TreeNode(Node),
    /// The `admin` node: only opens of `""`, which are homes connections.
    AdminNode,
    /// A homes connection (phase 7.6): `MAKE_HOME` and `REMOVE_HOME`, no tree behind it.
    Homes,
    /// A directory or file of the tree.
    Tree(Node),
}

/// What a connection reaches, and as whom.
pub struct Conn {
    pub at: At,
    pub who: Who,
    /// `kind::DIR`, `kind::FILE` or `kind::SERVICE`.
    pub kind: u32,
    /// The opener may read the file, or write it (`Opened`): the tree does not check these
    /// again on each request, so the wire does.
    pub read: bool,
    pub write: bool,
}

impl Conn {
    /// A connection that reaches no file: a node or a homes connection.
    fn bare(at: At, kind: u32) -> Conn {
        Conn {
            at,
            who: Who::nobody(),
            kind,
            read: false,
            write: false,
        }
    }
}

/// The service's state between requests.
pub struct Kurafsd {
    pub log: Handle,
    pub fs: Fs<PoolDisk>,
    /// The skeleton a new home gets, read once at start: what `REMOVE_HOME` compares with.
    pub skel: Vec<SkelEntry>,
    pub conns: BTreeMap<u64, Conn>,
    /// The code authority (snapshots); none: `GET_SNAPSHOT` is `UNSUPPORTED`.
    pub code: Option<Handle>,
    /// The `SYNC`s waiting for the commit after the drain, and their headers.
    pub syncs: Vec<(u64, Header)>,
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

fn denied() -> Status {
    from_error(Error::AccessDenied)
}

impl Kurafsd {
    fn say(&self, args: std::fmt::Arguments) {
        let _ = debug_format(self.log, args);
    }

    /// The node a tree node connection's name reaches (`NOT_FOUND` for any other name).
    fn tree_node(&mut self, name: &str) -> Result<Node, Status> {
        match name {
            "home" => Ok(Node::Homes),
            _ if TREE_NODES.contains(&name) => self.fs.volume_root(name),
            _ => Err(NOT_FOUND),
        }
    }

    /// A directory connection's request; every change goes through `with_room`.
    fn dir_request(&mut self, node: Node, who: &Who, header: &Header, msg: &[u8]) -> Reply {
        let t = now();
        let fs = &mut self.fs;
        match header.ordinal {
            dir::READ_DIR => match ReadDir::decode(msg) {
                Ok(r) => match fs.read_dir(node, who, r.cursor, dir::READ_DIR_MAX) {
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
            dir::MKDIR => status(
                header,
                Mkdir::decode(msg).and_then(|m| {
                    fs.with_room(t, |fs| fs.mkdir(node, m.path, m.mode, who, t))
                        .map(drop)
                }),
            ),
            dir::UNLINK => status(
                header,
                Unlink::decode(msg)
                    .and_then(|m| fs.with_room(t, |fs| fs.unlink(node, m.path, who, t))),
            ),
            dir::RENAME => status(
                header,
                Rename::decode(msg)
                    .and_then(|m| fs.with_room(t, |fs| fs.rename(node, m.from, m.to, who, t))),
            ),
            dir::SET_MODE => status(
                header,
                SetMode::decode(msg)
                    .and_then(|m| fs.with_room(t, |fs| fs.set_mode(node, m.path, m.mode, who, t))),
            ),
            file::STAT => self.stat(node, header, msg),
            _ => Reply::status(header, UNSUPPORTED),
        }
    }

    /// A homes connection's request (phase 7.6): decided by holding the connection, never by a
    /// uid (N10). Each logs one line.
    fn homes_request(&mut self, header: &Header, msg: &[u8]) -> Reply {
        let t = now();
        let done = match header.ordinal {
            MAKE_HOME => MakeHome::decode(msg).map(|m| {
                let (fs, skel) = (&mut self.fs, &self.skel);
                let made =
                    fs.with_room(t, |fs| fs.make_home(m.name, m.uid, m.gid, skel, m.again, t));
                match made {
                    Ok(()) => self.say(format_args!("made /home/{} for uid {}", m.name, m.uid)),
                    Err(s) => self.say(format_args!(
                        "/home/{} for uid {}: {}",
                        m.name,
                        m.uid,
                        StatusName(s)
                    )),
                }
                made
            }),
            REMOVE_HOME => RemoveHome::decode(msg).map(|m| {
                let (fs, skel) = (&mut self.fs, &self.skel);
                let removed =
                    fs.with_room(t, |fs| fs.remove_home(m.name, m.uid, m.recursive, skel, t));
                match removed {
                    Ok(()) => self.say(format_args!("removed /home/{}", m.name)),
                    Err(s) => {
                        self.say(format_args!("removing /home/{}: {}", m.name, StatusName(s)))
                    }
                }
                removed
            }),
            _ => Err(UNSUPPORTED),
        };
        status(header, done.and_then(|r| r))
    }

    fn stat(&mut self, node: Node, header: &Header, msg: &[u8]) -> Reply {
        match Stat::decode(msg).and_then(|_| self.fs.stat(node)) {
            Ok(st) => reply_with(header, StatReply::LEN, |b| {
                StatReply {
                    size: st.size,
                    kind: st.kind,
                    uid: st.uid,
                    gid: st.gid,
                    mode: st.mode,
                    mtime_ns: st.mtime_ns,
                    file_id: st.file_id,
                    service_id: st.service_id,
                }
                .encode(b)
            }),
            Err(s) => Reply::status(header, s),
        }
    }

    /// A file connection's request (`None`: a `SYNC`, answered after the drain's commit).
    fn file_request(&mut self, conn: u64, c: &Conn, header: &Header, msg: &[u8]) -> Option<Reply> {
        let Conn {
            at: At::Tree(node), ..
        } = *c
        else {
            return Some(Reply::status(header, UNSUPPORTED));
        };
        let t = now();
        let fs = &mut self.fs;
        Some(match header.ordinal {
            file::STAT => self.stat(node, header, msg),
            file::READ => match Read::decode(msg) {
                Ok(_) if !c.read => Reply::status(header, denied()),
                Ok(r) => match fs.read(node, r.offset, (r.len as usize).min(READ_MAX)) {
                    Ok(data) => reply_with(header, HEADER_LEN + 4 + data.len(), |b| {
                        ReadReply { bytes: &data }.encode(b)
                    }),
                    Err(s) => Reply::status(header, s),
                },
                Err(s) => Reply::status(header, s),
            },
            file::WRITE => match Write::decode(msg) {
                Ok(_) if !c.write => Reply::status(header, denied()),
                Ok(w) => match fs.with_room(t, |fs| fs.write(node, w.offset, w.bytes, t)) {
                    // At most WRITE_MAX (32 KiB): fits.
                    Ok(n) => reply_with(header, HEADER_LEN + 4, |b| {
                        WriteReply { written: n as u32 }.encode(b)
                    }),
                    Err(s) => Reply::status(header, s),
                },
                Err(s) => Reply::status(header, s),
            },
            file::SET_SIZE => match SetSize::decode(msg) {
                Ok(_) if !c.write => Reply::status(header, denied()),
                Ok(s) => status(header, fs.with_room(t, |fs| fs.set_size(node, s.size, t))),
                Err(s) => Reply::status(header, s),
            },
            // Linux's rule (`Fs::set_mtime`, invariant F1).
            file::SET_TIMES => status(
                header,
                SetTimes::decode(msg).and_then(|st| {
                    let when = (st.mtime_ns != SET_TIMES_NOW).then_some(st.mtime_ns);
                    fs.with_room(t, |fs| fs.set_mtime(node, &c.who, when, c.write, t))
                }),
            ),
            file::SYNC => match Sync::decode(msg) {
                Ok(_) => {
                    self.syncs.push((conn, *header));
                    return None;
                }
                Err(s) => Reply::status(header, s),
            },
            _ => Reply::status(header, UNSUPPORTED),
        })
    }

    /// A file connection's `GetSnapshot` with its `handles` (which must be exactly the quota;
    /// closed either way), as `ramfsd`'s: a copy into a new memory object the asker's quota
    /// pays for, frozen with the code authority, only with execute permission. Kura has no
    /// per-user quota yet, so nothing is charged to the file's owner.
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
            Some(object) if reply.bytes.len() == HEADER_LEN + 8 => reply.handles.push(object),
            Some(object) => close(&[object]),
            None => {}
        }
        reply
    }

    /// The snapshot of the file `c` reaches, made against `quota` and frozen with `code`, and
    /// the file's size: `None` for an empty file. The quota stays the caller's to close.
    fn make_snapshot(
        &mut self,
        c: &Conn,
        code: Handle,
        quota: Handle,
    ) -> Result<(Option<Handle>, u64), Status> {
        let At::Tree(node) = c.at else {
            return Err(UNSUPPORTED);
        };
        if !c.read {
            return Err(denied());
        }
        let size = self.fs.snapshot_allowed(node, &c.who)?;
        if size == 0 {
            return Ok((None, 0));
        }
        let pages = size.div_ceil(PAGE as u64) * PAGE as u64;
        let vmo = vmo_create_charged(quota, pages).map_err(|e| match e {
            Error::NoMemory => NO_SPACE,
            e => from_error(e),
        })?;
        let frozen = self
            .fill(node, vmo, size)
            .and_then(|()| vmo_freeze(code, vmo).map_err(from_error));
        close(&[vmo]);
        frozen.map(|frozen| (Some(frozen), size))
    }

    /// Writes the `size` bytes of the file `node` into `vmo` from its start, in pieces of at
    /// most `READ_MAX`; what lies after them stays the zeros the object was born with.
    fn fill(&mut self, node: Node, vmo: Handle, size: u64) -> Result<(), Status> {
        let mut at = 0;
        while at < size {
            let piece = self.fs.read(node, at, READ_MAX)?;
            if piece.is_empty() {
                break;
            }
            vmo_write(vmo, at, &piece).map_err(from_error)?;
            at += piece.len() as u64;
        }
        Ok(())
    }
}

impl Handler for Kurafsd {
    /// Every flag: it writes, makes and cuts files (the homes node ignores them).
    fn open_flags(&self) -> u32 {
        dir::OPEN_FLAGS
    }

    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        let (from, who) = match open.from {
            // Only the supervisor's `NODE` opens come on `outgoing`, on their own behalf.
            None => {
                if open.flags != NODE || open.on_behalf_of.is_some() {
                    return Err(NOT_FOUND);
                }
                let conn = if open.path == ADMIN_NODE {
                    Conn::bare(At::AdminNode, kind::SERVICE)
                } else {
                    Conn::bare(At::TreeNode(self.tree_node(open.path)?), kind::DIR)
                };
                heap_room()?;
                let kind = conn.kind;
                self.conns.insert(open.conn, conn);
                return Ok(kind);
            }
            // `NODE` never gets here (`Admission` refuses it on an accepted connection).
            Some(from) => {
                let base = self.conns.get(&from).ok_or(NOT_FOUND)?;
                match base.at {
                    // The homes node: only an open of `""` on it, a homes connection; the
                    // write flags a service that writes no file ignores are refused.
                    At::AdminNode => {
                        if !open.path.is_empty() {
                            return Err(NOT_FOUND);
                        }
                        if let Some(status) = dir::open_refused(open.flags, 0) {
                            return Err(status);
                        }
                        heap_room()?;
                        self.conns
                            .insert(open.conn, Conn::bare(At::Homes, kind::SERVICE));
                        return Ok(kind::SERVICE);
                    }
                    At::Homes => return Err(NOT_FOUND),
                    _ if base.kind != kind::DIR => return Err(NOT_DIR),
                    At::TreeNode(node) => (node, Who::for_open(&base.who, true, open.on_behalf_of)),
                    At::Tree(node) => (node, Who::for_open(&base.who, false, open.on_behalf_of)),
                }
            }
        };
        // The connection's entry (here and in the server) comes from a block given back.
        heap_room()?;
        let t = now();
        let (path, flags, mode) = (open.path, open.flags, open.mode);
        // An open that may make or cut a file is a change (items 55 and 58).
        let opened = if flags & (CREATE | TRUNCATE) != 0 {
            self.fs
                .with_room(t, |fs| fs.open(from, path, flags, mode, &who, t))
        } else {
            self.fs.open(from, path, flags, mode, &who, t)
        }?;
        self.conns.insert(
            open.conn,
            Conn {
                at: At::Tree(opened.node),
                who,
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
        let Some(c) = self.conns.remove(&conn) else {
            close(handles);
            return None;
        };
        let tree = matches!(c.at, At::Tree(_));
        // Only a file's `GetSnapshot` carries a handle (its quota); any other request's are
        // closed unread.
        let snapshot = tree && c.kind == kind::FILE && header.ordinal == file::GET_SNAPSHOT;
        if !snapshot {
            close(handles);
        }
        // Requests that may grow the heap find room first (a heap that cannot grow answers
        // `NO_SPACE`, never an abort); the rest are served anyway, so room can be given back.
        let probed = match c.at {
            At::Tree(_) if needs_heap_room(c.kind, header.ordinal) => heap_room(),
            At::Homes if header.ordinal == MAKE_HOME => heap_room(),
            _ => Ok(()),
        };
        let reply = match (probed, c.at) {
            (Err(s), _) => {
                if snapshot {
                    close(handles);
                }
                Some(Reply::status(&header, s))
            }
            (Ok(()), At::Homes) => Some(self.homes_request(&header, msg)),
            (Ok(()), At::TreeNode(_) | At::AdminNode) => Some(Reply::status(&header, UNSUPPORTED)),
            (Ok(()), At::Tree(node)) if c.kind == kind::DIR => {
                Some(self.dir_request(node, &c.who, &header, msg))
            }
            (Ok(()), At::Tree(_)) if snapshot => Some(self.snapshot(&c, &header, msg, handles)),
            (Ok(()), At::Tree(_)) => self.file_request(conn, &c, &header, msg),
        };
        self.conns.insert(conn, c);
        reply
    }

    fn closed(&mut self, conn: u64) {
        self.conns.remove(&conn);
        // A sync whose connection went needs no answer.
        self.syncs.retain(|&(c, _)| c != conn);
    }
}
