//! The `/boot` file tree `init` serves from the ramdisk (design spec §10.4, §10.5, §12.5).
//!
//! [`Tree::from_archive`] builds directories from the ramdisk's paths: every path is checked
//! by `sumi-proto`'s rules (relative, no empty, `.` or `..` components), and an entry whose
//! path is not canonical, or that clashes with an earlier one (a second file at one path, a
//! file where a directory is), is **skipped and reported**, never served (carried item 5: the
//! ustar reader accepts such paths as the archive gives them). [`Tree::open`] admits an open:
//! the tree is read-only, so one asking to write, make or cut a file is `AccessDenied` (plan 7d
//! Task 3). [`Tree::request`] answers what
//! arrives on a connection to a node: `ReadDir` on a directory, `Stat`, `Read` and `GetVmo` on
//! a file (`GetVmo` needs system calls, so it is handed back to the caller), `UNSUPPORTED` for
//! anything else, and `BAD_MESSAGE` for what does not decode.
//!
//! **Private files** (plan 7d Task 2, invariant A1): the ramdisk's top-level `private/`
//! directory holds files for one service each (`private/<node>/<file>`, `accountd`'s hash
//! file). The tree never holds anything below it, so `/boot` never serves them; `init` hands a
//! node granted `private` its own ([`private_files`]).
//!
//! `GetSlice` is answered with `UNSUPPORTED`: the tree's files are not ranges of one object a
//! server could cut (the second kind of tree, phase 7.7's list of a system image's files,
//! retired with the image in phase 10 stage 4), so a client falls back to `GetVmo`.
//!
//! **Ids** (phase 7.7 Task 3): `Stat` answers each node's `file_id` and the tree's
//! `service_id` ([`Tree::set_service_id`]). A node's id is its index and 1 (no two paths of an
//! archive are one file). So two opens stat to one `(service_id, file_id)` exactly when they
//! reach one file.
//!
//! The archive is trusted to be the ramdisk (the kernel loaded it), but the code does not lean
//! on that: nothing here panics, indexes out of bounds or loops without bound on any archive
//! or message.
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use sumi_abi::Error;
use sumi_initrd::{Archive, EntryKind};
use sumi_proto::dir::{self, Entry, ReadDir, ReadDirReply};
use sumi_proto::file::{self, GetVmo, Read, ReadReply, Stat, StatReply};
use sumi_proto::header::{HEADER_LEN, Header, set_txid};
use sumi_proto::{BAD_MESSAGE, NOT_DIR, NOT_FOUND, Status, UNSUPPORTED, from_error, kind, path};

/// The ramdisk's top-level directory of private files, never in the tree.
pub const PRIVATE: &str = "private";

/// Whether `path` (as the archive gives it) is `private/` or below it.
fn is_private(path: &str) -> bool {
    path.strip_prefix(PRIVATE)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The private files of the service `node` (a config node's name): each file directly in the
/// ramdisk's `private/<node>/`, with its name, in archive order. Anything deeper, a name that
/// breaks the path rules, or a `node` that is not one name, gives nothing.
pub fn private_files<'a>(archive: &Archive<'a>, node: &str) -> Vec<(String, &'a [u8])> {
    let mut out = Vec::new();
    if path::check_name(node).is_err() {
        return out;
    }
    // A walk error ends the walk, as in `Tree::from_archive`.
    for entry in archive.entries().map_while(Result::ok) {
        if entry.kind != EntryKind::File {
            continue;
        }
        let Some(rest) = entry
            .path()
            .strip_prefix(PRIVATE)
            .and_then(|r| r.strip_prefix('/'))
            .and_then(|r| r.strip_prefix(node))
            .and_then(|r| r.strip_prefix('/'))
        else {
            continue;
        };
        if path::check_name(rest).is_ok() {
            out.push((rest.to_string(), entry.data));
        }
    }
    out
}

/// A node of the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct NodeId(usize);

/// What a node is.
enum Body<'a> {
    /// Children by name.
    Dir(BTreeMap<String, NodeId>),
    /// The file's bytes, borrowed from the archive.
    File(&'a [u8]),
}

/// A node: what it is. (`Stat` says its mode is 0: the archive carries none; its id is its
/// index and 1, see the crate docs, "Ids".)
struct Node<'a> {
    body: Body<'a>,
}

/// An archive entry the tree left out, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    /// The entry's path as the archive gives it (empty when the walk itself failed).
    pub path: String,
    pub why: &'static str,
}

/// The `/boot` tree (see the crate docs).
pub struct Tree<'a> {
    /// `nodes[0]` is the root directory.
    nodes: Vec<Node<'a>>,
    /// What `Stat` answers as the service's id (0 until [`Tree::set_service_id`]).
    service_id: u64,
}

/// What [`Tree::request`] answers.
#[derive(Debug, PartialEq, Eq)]
pub enum Response<'a> {
    /// A whole reply message to write.
    Reply(Vec<u8>),
    /// A `GetVmo` for this file: the caller makes the memory object from the request's quota
    /// and answers with [`get_vmo_reply`] (or a status reply, [`status_reply`]).
    GetVmo { header: Header, data: &'a [u8] },
}

/// A bare status reply to the request with `header`.
pub fn status_reply(header: &Header, status: Status) -> Vec<u8> {
    let mut bytes = vec![0u8; HEADER_LEN];
    // A header always fits its own length.
    let _ = header.reply(status).encode(&mut bytes);
    bytes
}

/// `msg`'s encoding with the request's `txid`, or a status reply if it does not encode.
fn reply_with(
    header: &Header,
    len: usize,
    encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
) -> Vec<u8> {
    let mut bytes = vec![0u8; len];
    match encode(&mut bytes) {
        Ok(n) => {
            bytes.truncate(n);
            // The encoding holds at least a header.
            let _ = set_txid(&mut bytes, header.txid);
            bytes
        }
        Err(status) => status_reply(header, status),
    }
}

/// The reply to the `GetVmo` with `header`: the file's `size` (the memory object goes with it).
pub fn get_vmo_reply(header: &Header, size: u64) -> Vec<u8> {
    reply_with(header, HEADER_LEN + 8, |b| {
        file::GetVmoReply { size }.encode(b)
    })
}

impl<'a> Tree<'a> {
    /// A tree of the root directory alone.
    fn empty() -> Tree<'a> {
        Tree {
            nodes: vec![Node {
                body: Body::Dir(BTreeMap::new()),
            }],
            service_id: 0,
        }
    }

    /// The tree of `archive`'s files and directories, and the entries it left out. A walk
    /// error ends the walk: what came before it is kept, and the error is reported. A node's
    /// id is its index and 1 (the root's is 1).
    pub fn from_archive(archive: &Archive<'a>) -> (Tree<'a>, Vec<Skipped>) {
        let mut tree = Tree::empty();
        let mut skipped = Vec::new();
        for entry in archive.entries() {
            let entry = match entry {
                Ok(e) => e,
                Err(_) => {
                    skipped.push(Skipped {
                        path: String::new(),
                        why: "the archive is malformed from here on",
                    });
                    break;
                }
            };
            // Never served: `init` hands each node its own (`private_files`).
            if is_private(entry.path()) {
                continue;
            }
            let kind = entry.kind;
            if let Err(why) = tree.insert(entry.path(), kind, entry.data) {
                skipped.push(Skipped {
                    path: entry.path().to_string(),
                    why,
                });
            }
        }
        (tree, skipped)
    }

    /// Adds `path` (a file holding `data`, or a directory), creating the directories above it.
    fn insert(&mut self, path: &str, kind: EntryKind, data: &'a [u8]) -> Result<(), &'static str> {
        let components = path::check_nonempty(path, false).map_err(|_| "not a canonical path")?;
        let names: Vec<&str> = components.collect();
        let Some((last, above)) = names.split_last() else {
            return Err("not a canonical path");
        };
        let mut dir = Tree::root();
        for name in above {
            dir = match self.child(dir, name) {
                Some(id) if self.is_dir(id) => id,
                Some(_) => return Err("a file is where a directory should be"),
                None => self.add(dir, name, Body::Dir(BTreeMap::new())),
            };
        }
        match (self.child(dir, last), kind) {
            (Some(id), EntryKind::Dir) if self.is_dir(id) => Ok(()),
            (Some(_), _) => Err("clashes with an earlier entry"),
            (None, EntryKind::Dir) => {
                self.add(dir, last, Body::Dir(BTreeMap::new()));
                Ok(())
            }
            (None, EntryKind::File) => {
                self.add(dir, last, Body::File(data));
                Ok(())
            }
        }
    }

    /// Adds a node named `name` to the directory `dir`.
    fn add(&mut self, dir: NodeId, name: &str, body: Body<'a>) -> NodeId {
        let id = NodeId(self.nodes.len());
        self.nodes.push(Node { body });
        if let Some(Body::Dir(children)) = self.nodes.get_mut(dir.0).map(|n| &mut n.body) {
            children.insert(name.to_string(), id);
        }
        id
    }

    fn child(&self, dir: NodeId, name: &str) -> Option<NodeId> {
        match self.nodes.get(dir.0).map(|n| &n.body) {
            Some(Body::Dir(children)) => children.get(name).copied(),
            _ => None,
        }
    }

    fn is_dir(&self, id: NodeId) -> bool {
        matches!(self.nodes.get(id.0).map(|n| &n.body), Some(Body::Dir(_)))
    }

    /// Sets what `Stat` answers as the service's id: a number the server drew at random
    /// when it started, never 0, so that files of two servers are never taken for one.
    pub fn set_service_id(&mut self, service_id: u64) {
        self.service_id = service_id;
    }

    /// The id of the node `id` (see the crate docs, "Ids": its index and 1); `None` if there is
    /// no such node.
    pub fn file_id(&self, id: NodeId) -> Option<u64> {
        (id.0 < self.nodes.len()).then_some(id.0 as u64 + 1)
    }

    /// The root directory (`/boot` itself).
    pub const fn root() -> NodeId {
        NodeId(0)
    }

    /// How many files the tree holds.
    pub fn files(&self) -> usize {
        self.nodes
            .iter()
            .filter(|n| matches!(n.body, Body::File(_)))
            .count()
    }

    /// The node at `path` below `from`: `path` as the serving helper admitted it (relative,
    /// checked; "" is `from` itself). `NOT_FOUND` if nothing is there, `NOT_DIR` if it walks
    /// through a file, `BAD_PATH` if it breaks the path rules.
    pub fn lookup(&self, from: NodeId, path: &str) -> Result<NodeId, Status> {
        let mut at = from;
        for name in path::check(path, false)? {
            if !self.is_dir(at) {
                return Err(NOT_DIR);
            }
            at = self.child(at, name).ok_or(NOT_FOUND)?;
        }
        if at.0 < self.nodes.len() {
            Ok(at)
        } else {
            Err(NOT_FOUND)
        }
    }

    /// The node an open of `path` below `from` with `flags` reaches: as [`Tree::lookup`], but
    /// an open asking to write, make or cut (`WRITE`, `CREATE`, `EXCLUSIVE`, `TRUNCATE`) is
    /// `AccessDenied` before the lookup (the tree is read-only), and one with `DIRECTORY`
    /// that reaches a file is `NOT_DIR`.
    pub fn open(&self, from: NodeId, path: &str, flags: u32) -> Result<NodeId, Status> {
        const WRITING: u32 = dir::WRITE | dir::CREATE | dir::EXCLUSIVE | dir::TRUNCATE;
        if flags & WRITING != 0 {
            return Err(from_error(Error::AccessDenied));
        }
        let node = self.lookup(from, path)?;
        if flags & dir::DIRECTORY != 0 && !self.is_dir(node) {
            return Err(NOT_DIR);
        }
        Ok(node)
    }

    /// The node's kind on the wire (`DIR` or `FILE`).
    pub fn kind(&self, id: NodeId) -> u32 {
        if self.is_dir(id) {
            kind::DIR
        } else {
            kind::FILE
        }
    }

    /// The bytes of the file `id`; `None` for a directory.
    pub fn file(&self, id: NodeId) -> Option<&'a [u8]> {
        match self.nodes.get(id.0).map(|n| &n.body) {
            Some(Body::File(data)) => Some(data),
            _ => None,
        }
    }

    /// Answers `msg`, a request on a connection to the node `id` (`node_conn`: opened with
    /// `NODE`, so it speaks only the directory protocol). `Open` never comes here: the serving
    /// helper handles it.
    pub fn request(&self, id: NodeId, node_conn: bool, msg: &[u8]) -> Response<'a> {
        let Ok(header) = Header::decode(msg) else {
            return Response::Reply(status_reply(&Header::new(0), BAD_MESSAGE));
        };
        let file = if node_conn { None } else { self.file(id) };
        let reply = match (header.ordinal, file) {
            (dir::READ_DIR, _) if self.is_dir(id) => match ReadDir::decode(msg) {
                Ok(r) => self.read_dir(id, &header, r.cursor),
                Err(status) => status_reply(&header, status),
            },
            (file::STAT, _) if !node_conn && id.0 < self.nodes.len() => match Stat::decode(msg) {
                // No owners or times here: zeros. A directory answers too (its size is 0).
                Ok(_) => reply_with(&header, StatReply::LEN, |b| {
                    StatReply {
                        size: file.map_or(0, |data| data.len() as u64),
                        kind: self.kind(id),
                        file_id: self.file_id(id).unwrap_or(0),
                        service_id: self.service_id,
                        ..StatReply::default()
                    }
                    .encode(b)
                }),
                Err(status) => status_reply(&header, status),
            },
            (file::READ, Some(data)) => match Read::decode(msg) {
                Ok(r) => {
                    let start = usize::try_from(r.offset)
                        .unwrap_or(usize::MAX)
                        .min(data.len());
                    let len = (r.len as usize).min(file::READ_MAX);
                    let bytes = &data[start..start.saturating_add(len).min(data.len())];
                    reply_with(&header, HEADER_LEN + 4 + bytes.len(), |b| {
                        ReadReply { bytes }.encode(b)
                    })
                }
                Err(status) => status_reply(&header, status),
            },
            (file::GET_VMO, Some(data)) => match GetVmo::decode(msg) {
                Ok(_) => return Response::GetVmo { header, data },
                Err(status) => status_reply(&header, status),
            },
            _ => status_reply(&header, UNSUPPORTED),
        };
        Response::Reply(reply)
    }

    /// The `ReadDir` reply for the directory `id` from `cursor` (the number of entries already
    /// listed): as many entries as fit in [`dir::READ_DIR_MAX`] bytes, and the next cursor (0
    /// once the last entry is listed).
    fn read_dir(&self, id: NodeId, header: &Header, cursor: u64) -> Vec<u8> {
        let Some(Body::Dir(children)) = self.nodes.get(id.0).map(|n| &n.body) else {
            return status_reply(header, UNSUPPORTED);
        };
        // A cursor past `usize` is past the end.
        let start = usize::try_from(cursor).unwrap_or(usize::MAX);
        let mut entries = Vec::new();
        let mut bytes = 0;
        for (name, &child) in children.iter().skip(start) {
            let size = dir::ENTRY_OVERHEAD + name.len();
            if bytes + size > dir::READ_DIR_MAX {
                break;
            }
            bytes += size;
            entries.push(Entry {
                kind: self.kind(child),
                name,
            });
        }
        let listed = start.saturating_add(entries.len());
        let next_cursor = if listed >= children.len() {
            0
        } else {
            listed as u64
        };
        let reply = ReadDirReply {
            next_cursor,
            entries,
        };
        reply_with(header, HEADER_LEN + 10 + bytes, |b| reply.encode(b))
    }
}

#[cfg(test)]
mod tests;
