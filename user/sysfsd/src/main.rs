//! `sysfsd`, the system image's file service (phase 7.7 spec §4.1; plan 7.7 Task 3).
//!
//! The system image is one read-only memory object the boot loader loaded beside the
//! ramdisk (format: `sumi-sysimg`). `init` gives this service a handle to it (the grant
//! `system_image`: read, map, execute, duplicate, transfer; never write), and it serves the
//! image's files as a tree through two nodes of its `outgoing`:
//!
//! - `sys`, the tree's root, published at `/sys`;
//! - `bin`, the tree's `bin` directory, published at `/bin`: the same nodes by another way,
//!   so `/bin/x` and `/sys/bin/x` are one file, with one pair of ids in a `Stat`.
//!
//! The tree is `sumi_bootfs::Tree` (`Tree::from_files`), the one `/boot` is served from: the
//! same lookups, listings, reads and refusals. **Read-only**: every open that would write
//! is refused (`Tree::open`), and no request changes anything.
//!
//! **A file's object** comes two ways:
//! - `GetSlice`: a slice of the image (`vmo_slice`) covering the file's pages, with read,
//!   map, execute, duplicate and transfer and never write. Nothing is copied: every program
//!   that maps a library maps the image's own pages. **One slice a file** (pre-flight
//!   amendment A5): the first `GetSlice` of a file makes its slice, kept for good, and every
//!   answer is a duplicate of it, so what this job's kernel memory holds is bounded by the
//!   image's entries however often a client asks and whatever it keeps. The whole image's
//!   handle never leaves this process.
//! - `GetVmo`: a copy charged to the quota the client sends, as `/boot` answers it
//!   (`sumi_rt::file::answer_get_vmo`): for a client that wants pages of its own.
//!
//! **Ids**: a `Stat` answers the entry's `file_id` (`sumi_sysimg::Entry::file_id`: two names
//! of the same bytes share it, nothing else does) and this server's `service_id`, a random
//! number drawn at start.
//!
//! **A malformed image** is refused whole, never served in part and never a panic: one log
//! line, `system image: unusable (<why>)`, and exit 2. (`sumi_sysimg::Image::parse` checks
//! every field of the table; what `Tree::from_files` would still leave out is logged.)
//!
//! Bootstrap: `debug_log`, `outgoing`, `sysimage`. Its view is empty: it opens no path.
//!
//! It logs `serving <m> entries, <n> KiB` once it serves.
//!
//! Exit codes: 1 no `sysimage` handle (or no `debug_log` or `outgoing`); 2 the image cannot
//! be read or mapped or does not parse (logged, a parse error with its `Bad` variant); 3 no
//! port or server, or the port failed.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::vec;

use sumi_abi::VMO_SLICE_RIGHTS;
use sumi_bootfs::{NodeId, Response, Slices, Tree, get_slice_reply, status_reply};
use sumi_proto::{NOT_FOUND, Status, dir, from_error, kind};
use sumi_rt::serve::{Handler, OpenRequest, Reply, Server};
use sumi_rt::{
    Error, Handle, MsgInfo, bootstrap, debug_format, debug_write, file, handle_close,
    handle_duplicate, lifecycle, port_create, vm, vmo_map_range, vmo_read, vmo_slice,
};
use sumi_sysimg::{HEADER_LEN, Header, Image, Kind, PAGE};

/// The most entries `Tree::from_files` left out that are logged one by one.
const SKIPPED_LOGGED_MAX: usize = 8;

fn close(handles: &[Handle]) {
    for &h in handles {
        let _ = handle_close(h);
    }
}

/// The whole image mapped read-only, for good: its bytes, as the header says how many.
///
/// The header comes through `vmo_read`; the mapping is exactly `total_len` bytes (a whole
/// number of pages, at most `IMAGE_MAX`: `Header::parse` checks both) in a range of
/// addresses of its own, so an object shorter than its header says is refused by the
/// kernel, and one longer is mapped only that far.
fn map_image(image: Handle) -> Result<&'static [u8], Unusable> {
    let mut header = [0u8; HEADER_LEN];
    vmo_read(image, 0, &mut header).map_err(Unusable::Read)?;
    let header = Header::parse(&header).map_err(Unusable::Bad)?;
    let len = header.total_len;
    let addr = vm::reserve(len).ok_or(Unusable::Map(Error::NoMemory))?;
    if let Err(e) = vmo_map_range(image, addr, 0, len, 0) {
        vm::release(addr, len);
        return Err(Unusable::Map(e));
    }
    // SAFETY: the object's first `len` bytes are mapped readable at `addr` from here on
    // (this process never unmaps them, and the range is its own: `vm::reserve`). No handle
    // to the image has WRITE (the kernel makes it without, and a slice never gains it:
    // invariant M12), so nothing changes the bytes.
    Ok(unsafe { core::slice::from_raw_parts(addr as *const u8, len as usize) })
}

/// Why the image is not served.
enum Unusable {
    /// Its header cannot be read from the object.
    Read(Error),
    /// It cannot be mapped (an object shorter than its header says, or no room).
    Map(Error),
    /// Its header or its table is refused.
    Bad(sumi_sysimg::Bad),
}

/// The tree of the image `bytes`, and how many entries it has: every entry of its table
/// with its mode, its bytes in the mapping and the id the format gives it.
fn tree_of(bytes: &'static [u8], log: Handle) -> Result<(Tree<'static>, usize), Unusable> {
    let image = Image::parse(bytes).map_err(Unusable::Bad)?;
    let mut entries = 0;
    let mut outside = false;
    let (tree, skipped) = Tree::from_files(image.entries().map(|e| {
        entries += 1;
        let (kind, data) = match e.kind {
            Kind::Directory => (kind::DIR, &[][..]),
            // `Image::parse` has checked that the file lies in the image; were it not to,
            // the image is refused below, never read out of bounds.
            Kind::File => {
                let data = usize::try_from(e.offset)
                    .ok()
                    .zip(usize::try_from(e.len).ok())
                    .and_then(|(at, len)| bytes.get(at..at.checked_add(len)?));
                outside |= data.is_none();
                (kind::FILE, data.unwrap_or(&[]))
            }
        };
        (e.path, kind, e.mode, data, e.file_id())
    }));
    if outside {
        return Err(Unusable::Bad(sumi_sysimg::Bad::FilePastImage));
    }
    // Nothing a parsed image has is left out; were something, it is said, not hidden.
    for s in skipped.iter().take(SKIPPED_LOGGED_MAX) {
        let _ = debug_format(log, format_args!("skipped \"{}\": {}", s.path, s.why));
    }
    if skipped.len() > SKIPPED_LOGGED_MAX {
        let _ = debug_format(
            log,
            format_args!("skipped {} more", skipped.len() - SKIPPED_LOGGED_MAX),
        );
    }
    Ok((tree, entries))
}

/// The server's handler: the tree, the image it is cut from, and what each connection is a
/// connection to.
struct Sys {
    tree: Tree<'static>,
    /// The whole image: slices are cut from it, and it is never handed out.
    image: Handle,
    /// The image's bytes as mapped here (the tree's files are ranges of them).
    bytes: &'static [u8],
    /// The tree's `bin` directory, which the node `bin` serves; `None` if the image has none.
    bin: Option<NodeId>,
    /// Each accepted connection's node, and whether it is a node connection (`NODE`).
    conns: BTreeMap<u64, (NodeId, bool)>,
    /// The slice of each file asked for so far, by its id: one a file.
    slices: Slices<Handle>,
}

impl Sys {
    /// Answers a `GetSlice` for the file `node` (not empty): a duplicate of the file's one
    /// slice, which covers its pages.
    fn slice(&mut self, node: NodeId) -> Result<(Handle, u64), Status> {
        let data = self.tree.file(node).ok_or(NOT_FOUND)?;
        let id = self.tree.file_id(node).ok_or(NOT_FOUND)?;
        // The file's place in the image: it is a range of the mapping (`tree_of`).
        let offset = (data.as_ptr() as usize)
            .checked_sub(self.bytes.as_ptr() as usize)
            .filter(|at| {
                at.checked_add(data.len())
                    .is_some_and(|end| end <= self.bytes.len())
            })
            .ok_or(from_error(Error::Invalid))? as u64;
        let len = (data.len() as u64).div_ceil(PAGE) * PAGE;
        let image = self.image;
        let slice = self
            .slices
            .get_or_make(id, || vmo_slice(image, offset, len))
            .map_err(from_error)?;
        // No WRITE to give: the image's handle has none, and a slice never does.
        let copy = handle_duplicate(slice, VMO_SLICE_RIGHTS).map_err(from_error)?;
        Ok((copy, data.len() as u64))
    }
}

impl Handler for Sys {
    fn open(&mut self, open: &OpenRequest<'_>) -> Result<u32, Status> {
        let Some(from) = open.from else {
            // Only the supervisor's `NODE` opens come on `outgoing`, on their own behalf:
            // the two nodes it publishes.
            let node = match open.path {
                "sys" => Some(Tree::root()),
                "bin" => self.bin,
                _ => None,
            };
            return match node {
                Some(node) if open.flags == dir::NODE && open.on_behalf_of.is_none() => {
                    self.conns.insert(open.conn, (node, true));
                    Ok(kind::DIR)
                }
                _ => Err(NOT_FOUND),
            };
        };
        // Every accepted connection is in `conns`; an unknown one is not served (it must
        // not widen to the root).
        let &(from, _) = self.conns.get(&from).ok_or(NOT_FOUND)?;
        // Read-only: an open that would write is refused (`Tree::open`).
        let node = self.tree.open(from, open.path, open.flags)?;
        self.conns
            .insert(open.conn, (node, open.flags & dir::NODE != 0));
        Ok(self.tree.kind(node))
    }

    fn request(&mut self, conn: u64, msg: &[u8], _: &MsgInfo, handles: &[Handle]) -> Option<Reply> {
        let Some(&(node, node_conn)) = self.conns.get(&conn) else {
            close(handles);
            return None;
        };
        let bytes = match self.tree.request(node, node_conn, msg) {
            Response::Reply(bytes) => {
                close(handles);
                bytes
            }
            // A copy, never code: this server holds no code authority (its programs run
            // from slices, which have EXECUTE).
            Response::GetVmo { header, data } => {
                return Some(file::answer_get_vmo(&header, data, handles, None));
            }
            Response::Slice { header, node } => {
                // A `GetSlice` carries no handle.
                close(handles);
                match self.slice(node) {
                    Ok((slice, size)) => {
                        return Some(Reply {
                            bytes: get_slice_reply(&header, size),
                            handles: vec![slice],
                        });
                    }
                    Err(status) => status_reply(&header, status),
                }
            }
        };
        Some(Reply {
            bytes,
            handles: vec![],
        })
    }

    fn closed(&mut self, conn: u64) {
        self.conns.remove(&conn);
    }
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(outgoing), Some(image)) = (
        boot.take("debug_log"),
        boot.take("outgoing"),
        boot.take("sysimage"),
    ) else {
        return 1;
    };
    let served = map_image(image).and_then(|bytes| Ok((bytes, tree_of(bytes, log)?)));
    let (bytes, (mut tree, entries)) = match served {
        Ok(served) => served,
        Err(why) => {
            let _ = match why {
                Unusable::Read(e) => debug_format(
                    log,
                    format_args!("system image: unusable (cannot read it: {e:?})"),
                ),
                Unusable::Map(e) => debug_format(
                    log,
                    format_args!("system image: unusable (cannot map it: {e:?})"),
                ),
                Unusable::Bad(bad) => {
                    debug_format(log, format_args!("system image: unusable ({bad:?})"))
                }
            };
            return 2;
        }
    };
    // What `Stat` names this server by (with an entry's id: which file it is).
    tree.set_service_id(file::service_id());
    let bin = tree
        .lookup(Tree::root(), "bin")
        .ok()
        .filter(|&node| tree.kind(node) == kind::DIR);
    if bin.is_none() {
        let _ = debug_write(log, "the image has no bin directory: /bin serves nothing");
    }
    let own = lifecycle::take();
    let Ok(mut server) = port_create().and_then(|port| Server::new(port, outgoing)) else {
        let _ = debug_write(log, "no port or server");
        return 3;
    };
    server.set_log(log);
    let mut handler = Sys {
        tree,
        image,
        bytes,
        bin,
        conns: BTreeMap::new(),
        slices: Slices::new(),
    };
    let _ = debug_format(
        log,
        format_args!("serving {entries} entries, {} KiB", bytes.len() / 1024),
    );
    // A `STOP` on its `lifecycle` (shutdown spec §6.5): nothing to save; it exits at once.
    match server.run_until_stop(&mut handler, own) {
        Ok(_) => 0,
        Err(error) => {
            let _ = debug_format(log, format_args!("port failed: {error:?}"));
            3
        }
    }
}
