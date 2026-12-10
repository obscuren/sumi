//! Host tests of the `/boot` tree: building it from an archive (non-canonical and clashing
//! paths skipped and reported), the file and directory protocols it answers, and random input.

use super::*;
use std::format;
use std::vec::Vec;

use sumi_initrd::Writer;
use sumi_proto::dir::ReadDir;
use sumi_proto::file::{GetSlice, GetSliceReply, GetVmoReply};
use sumi_proto::{BAD_PATH, OK, from_error};
use sumi_sysimg::{Data, Image, Kind, Source};

/// The ramdisk layout xtask packs: directories first, then files.
fn ramdisk() -> Vec<u8> {
    let mut w = Writer::new();
    w.add_dir("bin").unwrap();
    w.add_dir("etc").unwrap();
    w.add_file("bin/init", b"\x7fELF init").unwrap();
    w.add_file("bin/nsd", b"\x7fELF nsd").unwrap();
    w.add_file("etc/services.conf", b"[service a]\n").unwrap();
    w.add_file("etc/empty", b"").unwrap();
    w.finish()
}

/// Encodes `msg` with `txid` 7.
fn request(encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>) -> Vec<u8> {
    let mut buf = vec![0u8; 64];
    let n = encode(&mut buf).unwrap();
    buf.truncate(n);
    set_txid(&mut buf, 7).unwrap();
    buf
}

fn reply(r: Response<'_>) -> Vec<u8> {
    match r {
        Response::Reply(bytes) => bytes,
        other => panic!("expected a reply, got {other:?}"),
    }
}

fn status_of(bytes: &[u8]) -> Status {
    let h = Header::decode(bytes).unwrap();
    assert_eq!(h.txid, 7, "a reply carries its request's txid");
    h.status
}

fn list(tree: &Tree<'_>, id: NodeId) -> Vec<(String, u32)> {
    let mut out = Vec::new();
    let mut cursor = 0;
    for _ in 0..100 {
        let bytes = reply(tree.request(id, false, &request(|b| ReadDir { cursor }.encode(b))));
        assert_eq!(status_of(&bytes), OK);
        let page = ReadDirReply::decode(&bytes).unwrap();
        out.extend(page.entries.iter().map(|e| (e.name.to_string(), e.kind)));
        if page.next_cursor == 0 {
            return out;
        }
        cursor = page.next_cursor;
    }
    panic!("ReadDir never ended");
}

#[test]
fn directories_and_files_from_the_ramdisk() {
    let bytes = ramdisk();
    let (tree, skipped) = Tree::from_archive(&Archive::new(&bytes));
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(tree.files(), 4);
    let root = Tree::root();
    assert_eq!(
        list(&tree, root),
        [
            ("bin".to_string(), kind::DIR),
            ("etc".to_string(), kind::DIR)
        ]
    );
    let bin = tree.lookup(root, "bin").unwrap();
    assert_eq!(
        list(&tree, bin),
        [
            ("init".to_string(), kind::FILE),
            ("nsd".to_string(), kind::FILE)
        ]
    );
    let conf = tree.lookup(root, "etc/services.conf").unwrap();
    assert_eq!(tree.kind(conf), kind::FILE);
    assert_eq!(tree.file(conf), Some(&b"[service a]\n"[..]));
    assert_eq!(tree.lookup(bin, "init"), tree.lookup(root, "bin/init"));
    assert_eq!(tree.lookup(root, ""), Ok(root));
    assert_eq!(tree.lookup(root, "nope"), Err(NOT_FOUND));
    assert_eq!(tree.lookup(root, "bin/init/x"), Err(NOT_DIR));
    assert_eq!(tree.lookup(root, "bin/../etc"), Err(BAD_PATH));
    assert_eq!(tree.lookup(root, "/bin"), Err(BAD_PATH));
}

#[test]
fn directories_come_from_paths_alone() {
    // No directory entries at all: they are made from the files' paths.
    let mut w = Writer::new();
    w.add_file("a/b/c", b"deep").unwrap();
    let bytes = w.finish();
    let (tree, skipped) = Tree::from_archive(&Archive::new(&bytes));
    assert!(skipped.is_empty());
    let a = tree.lookup(Tree::root(), "a").unwrap();
    assert_eq!(tree.kind(a), kind::DIR);
    assert_eq!(list(&tree, a), [("b".to_string(), kind::DIR)]);
    assert_eq!(
        tree.file(tree.lookup(a, "b/c").unwrap()),
        Some(&b"deep"[..])
    );
}

/// Plan 7d Task 2 (invariant A1): the ramdisk's `private/` directory is never in the tree, so
/// `/boot` never serves it (no lookup, no listing); [`private_files`] gives one node's files,
/// the files directly in `private/<node>/` only.
#[test]
fn private_files_are_never_served() {
    let mut w = Writer::new();
    w.add_dir("etc").unwrap();
    w.add_dir("private").unwrap();
    w.add_dir("private/accountd").unwrap();
    w.add_file("etc/passwd", b"root:0:0::/:/x\n").unwrap();
    w.add_file("private/accountd/hashes", b"root:\n").unwrap();
    w.add_file("private/accountd/deep/no", b"too deep").unwrap();
    w.add_file("private/other/x", b"another node's").unwrap();
    w.add_file("private/loose", b"no node").unwrap();
    let bytes = w.finish();
    let archive = Archive::new(&bytes);
    let (tree, skipped) = Tree::from_archive(&archive);
    assert!(skipped.is_empty(), "{skipped:?}");
    let root = Tree::root();
    assert_eq!(list(&tree, root), [("etc".to_string(), kind::DIR)]);
    for path in ["private", "private/accountd", "private/accountd/hashes"] {
        assert_eq!(tree.lookup(root, path), Err(NOT_FOUND), "{path}");
    }
    assert_eq!(tree.files(), 1);
    assert_eq!(
        private_files(&archive, "accountd"),
        [("hashes".to_string(), &b"root:\n"[..])]
    );
    assert_eq!(
        private_files(&archive, "other"),
        [("x".to_string(), &b"another node's"[..])]
    );
    assert!(private_files(&archive, "nobody").is_empty());
    assert!(private_files(&archive, "").is_empty());
    assert!(
        private_files(&archive, "accountd/deep").is_empty(),
        "a node name, not a path"
    );
}

/// Carried item 5: the ustar reader hands out paths as the archive stores them, so the tree
/// skips and reports every non-canonical one, and serves none of it.
#[test]
fn non_canonical_paths_are_skipped_and_reported() {
    let mut w = Writer::new();
    w.add_file("../x", b"escape").unwrap();
    w.add_file("a//b", b"empty component").unwrap();
    w.add_file("./c", b"dot").unwrap();
    w.add_file("/abs", b"absolute").unwrap();
    w.add_file("d/./e", b"dot inside").unwrap();
    w.add_file("ok", b"fine").unwrap();
    let bytes = w.finish();
    // The reader does give them out as they are.
    let raw: Vec<String> = Archive::new(&bytes)
        .entries()
        .map(|e| e.unwrap().path().to_string())
        .collect();
    assert_eq!(raw, ["../x", "a//b", "./c", "/abs", "d/./e", "ok"]);
    let (tree, skipped) = Tree::from_archive(&Archive::new(&bytes));
    let paths: Vec<&str> = skipped.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(paths, ["../x", "a//b", "./c", "/abs", "d/./e"]);
    assert!(skipped.iter().all(|s| s.why == "not a canonical path"));
    // Only `ok` made it: no directory was created on the way to a skipped file.
    assert_eq!(list(&tree, Tree::root()), [("ok".to_string(), kind::FILE)]);
    assert_eq!(tree.files(), 1);
}

#[test]
fn clashes_are_skipped_and_reported() {
    let mut w = Writer::new();
    w.add_file("a", b"first").unwrap();
    w.add_file("a", b"second").unwrap();
    w.add_file("a/b", b"through a file").unwrap();
    w.add_dir("a").unwrap();
    w.add_dir("d").unwrap();
    w.add_dir("d").unwrap();
    let bytes = w.finish();
    let (tree, skipped) = Tree::from_archive(&Archive::new(&bytes));
    let paths: Vec<(&str, &str)> = skipped.iter().map(|s| (s.path.as_str(), s.why)).collect();
    assert_eq!(
        paths,
        [
            ("a", "clashes with an earlier entry"),
            ("a/b", "a file is where a directory should be"),
            ("a", "clashes with an earlier entry"),
        ]
    );
    // The first file wins.
    assert_eq!(
        tree.file(tree.lookup(Tree::root(), "a").unwrap()),
        Some(&b"first"[..])
    );
}

#[test]
fn a_malformed_archive_keeps_what_came_before() {
    let mut bytes = ramdisk();
    // Break the third header's checksum (bin/init's: two directory headers come first).
    bytes[2 * 512] ^= 1;
    let (tree, skipped) = Tree::from_archive(&Archive::new(&bytes));
    assert_eq!(skipped.len(), 1);
    assert!(skipped[0].path.is_empty());
    assert_eq!(list(&tree, Tree::root()).len(), 2);
    assert_eq!(tree.files(), 0);
}

/// `/boot` is read-only (plan 7d Task 3): an open asking to write, make, cut or exclusively
/// make is `AccessDenied`; `DIRECTORY` on a file is `NOT_DIR`; what reads is as `lookup`.
#[test]
fn opens_that_would_write_are_refused() {
    let bytes = ramdisk();
    let (tree, _) = Tree::from_archive(&Archive::new(&bytes));
    let denied = from_error(sumi_abi::Error::AccessDenied);
    let conf = tree.lookup(Tree::root(), "etc/services.conf").unwrap();
    assert_eq!(tree.open(Tree::root(), "etc/services.conf", 0), Ok(conf));
    assert_eq!(
        tree.open(Tree::root(), "etc/services.conf", dir::NODE),
        Ok(conf)
    );
    for flags in [
        dir::WRITE,
        dir::CREATE,
        dir::WRITE | dir::CREATE | dir::EXCLUSIVE,
        dir::WRITE | dir::TRUNCATE,
        dir::EXCLUSIVE,
        dir::TRUNCATE,
    ] {
        assert_eq!(
            tree.open(Tree::root(), "etc/services.conf", flags),
            Err(denied)
        );
        // Before the lookup: a path that is not there is refused the same way.
        assert_eq!(tree.open(Tree::root(), "etc/new", flags), Err(denied));
    }
    assert_eq!(
        tree.open(Tree::root(), "etc/services.conf", dir::DIRECTORY),
        Err(NOT_DIR)
    );
    let etc = tree.lookup(Tree::root(), "etc").unwrap();
    assert_eq!(tree.open(Tree::root(), "etc", dir::DIRECTORY), Ok(etc));
    assert_eq!(tree.open(Tree::root(), "nothing", 0), Err(NOT_FOUND));
}

#[test]
fn file_protocol() {
    let bytes = ramdisk();
    let (tree, _) = Tree::from_archive(&Archive::new(&bytes));
    let conf = tree.lookup(Tree::root(), "etc/services.conf").unwrap();
    let stat = reply(tree.request(conf, false, &request(|b| Stat.encode(b))));
    assert_eq!(status_of(&stat), OK);
    assert_eq!(
        StatReply::decode(&stat).unwrap(),
        StatReply {
            size: 12,
            kind: kind::FILE,
            // The node's index and 1: the root, `bin`, `etc`, `bin/init`, `bin/nsd`, then it.
            file_id: 6,
            ..StatReply::default()
        }
    );
    let read = |offset, len| {
        let r = reply(tree.request(conf, false, &request(|b| Read { offset, len }.encode(b))));
        assert_eq!(status_of(&r), OK);
        ReadReply::decode(&r).unwrap().bytes.to_vec()
    };
    assert_eq!(read(0, 100), b"[service a]\n");
    assert_eq!(read(1, 7), b"service");
    assert_eq!(read(11, 100), b"\n");
    assert_eq!(read(12, 100), b"");
    assert_eq!(read(u64::MAX, u32::MAX), b"");
    match tree.request(conf, false, &request(|b| GetVmo.encode(b))) {
        Response::GetVmo { header, data } => {
            assert_eq!(header.txid, 7);
            assert_eq!(data, b"[service a]\n");
            let r = get_vmo_reply(&header, data.len() as u64);
            assert_eq!(status_of(&r), OK);
            assert_eq!(GetVmoReply::decode(&r).unwrap().size, 12);
        }
        other => panic!("expected GetVmo, got {other:?}"),
    }
    // A file does not list; a node connection to a file speaks only the directory protocol.
    let r = reply(tree.request(conf, false, &request(|b| ReadDir { cursor: 0 }.encode(b))));
    assert_eq!(status_of(&r), UNSUPPORTED);
    let r = reply(tree.request(conf, true, &request(|b| Stat.encode(b))));
    assert_eq!(status_of(&r), UNSUPPORTED);
    // A directory answers `Stat` (its kind and its id, phase 7.7) and nothing else of the
    // file protocol.
    let r = reply(tree.request(Tree::root(), false, &request(|b| Stat.encode(b))));
    assert_eq!(status_of(&r), OK);
    assert_eq!(
        StatReply::decode(&r).unwrap(),
        StatReply {
            kind: kind::DIR,
            file_id: 1,
            ..StatReply::default()
        }
    );
    for msg in [
        request(|b| Read { offset: 0, len: 1 }.encode(b)),
        request(|b| GetVmo.encode(b)),
    ] {
        let r = reply(tree.request(Tree::root(), false, &msg));
        assert_eq!(status_of(&r), UNSUPPORTED);
    }
}

#[test]
fn reads_are_capped_at_read_max() {
    let big = vec![0xabu8; file::READ_MAX * 2 + 5];
    let mut w = Writer::new();
    w.add_file("big", &big).unwrap();
    let bytes = w.finish();
    let (tree, _) = Tree::from_archive(&Archive::new(&bytes));
    let id = tree.lookup(Tree::root(), "big").unwrap();
    let r = reply(tree.request(
        id,
        false,
        &request(|b| {
            Read {
                offset: 3,
                len: u32::MAX,
            }
            .encode(b)
        }),
    ));
    assert_eq!(ReadReply::decode(&r).unwrap().bytes.len(), file::READ_MAX);
}

#[test]
fn bad_messages() {
    let bytes = ramdisk();
    let (tree, _) = Tree::from_archive(&Archive::new(&bytes));
    let conf = tree.lookup(Tree::root(), "etc/services.conf").unwrap();
    // Shorter than a header: answered with txid 0.
    let r = reply(tree.request(conf, false, b"short"));
    assert_eq!(Header::decode(&r).unwrap().status, BAD_MESSAGE);
    // A `Read` cut short, and a `Stat` with a trailing byte.
    let mut read = request(|b| Read { offset: 0, len: 4 }.encode(b));
    read.pop();
    assert_eq!(
        status_of(&reply(tree.request(conf, false, &read))),
        BAD_MESSAGE
    );
    let mut stat = request(|b| Stat.encode(b));
    stat.push(0);
    assert_eq!(
        status_of(&reply(tree.request(conf, false, &stat))),
        BAD_MESSAGE
    );
    // An unknown ordinal.
    let mut unknown = request(|b| Stat.encode(b));
    unknown[4..8].copy_from_slice(&0x7777u32.to_le_bytes());
    assert_eq!(
        status_of(&reply(tree.request(conf, false, &unknown))),
        UNSUPPORTED
    );
}

#[test]
fn read_dir_pages() {
    // 300 entries of 100-byte names: 102 bytes each, so 80 fit in a page.
    let mut w = Writer::new();
    for i in 0..300 {
        w.add_file(&format!("d/{i:03}{}", "n".repeat(97)), b"")
            .unwrap();
    }
    let bytes = w.finish();
    let (tree, skipped) = Tree::from_archive(&Archive::new(&bytes));
    assert!(skipped.is_empty());
    let d = tree.lookup(Tree::root(), "d").unwrap();
    let first = reply(tree.request(d, false, &request(|b| ReadDir { cursor: 0 }.encode(b))));
    let page = ReadDirReply::decode(&first).unwrap();
    assert_eq!(page.entries.len(), dir::READ_DIR_MAX / 102);
    assert_eq!(page.next_cursor as usize, page.entries.len());
    let all = list(&tree, d);
    assert_eq!(all.len(), 300);
    let mut sorted = all.clone();
    sorted.sort();
    assert_eq!(all, sorted, "in name order, each once");
    sorted.dedup();
    assert_eq!(sorted.len(), 300);
}

/// xorshift64*: deterministic, so a failure reproduces.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

/// Random requests and mutated archives: nothing panics (global constraints).
#[test]
fn random_input_never_panics() {
    let base = ramdisk();
    let mut rng = Rng(0x00b0_07f5);
    for _ in 0..10_000 {
        let mut bytes = base.clone();
        for _ in 0..(rng.next() % 4) {
            let at = (rng.next() as usize) % bytes.len();
            bytes[at] = rng.next() as u8;
        }
        let (tree, _) = Tree::from_archive(&Archive::new(&bytes));
        let len = (rng.next() % 40) as usize;
        let mut msg: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        if msg.len() >= 8 && rng.next().is_multiple_of(2) {
            let ordinal = [
                dir::READ_DIR,
                file::STAT,
                file::READ,
                file::GET_VMO,
                file::GET_SLICE,
            ][(rng.next() % 5) as usize];
            msg[4..8].copy_from_slice(&ordinal.to_le_bytes());
        }
        for id in 0..tree.nodes.len() + 1 {
            let _ = tree.request(NodeId(id), rng.next().is_multiple_of(2), &msg);
            let _ = tree.lookup(NodeId(id), "bin/init");
        }
    }
}

/// What [`ramdisk`] holds, as [`Tree::from_files`] takes it: directories before what is in
/// them, each with a mode and an id of its own.
fn files() -> Vec<(&'static str, u32, u16, &'static [u8], u64)> {
    vec![
        ("bin", kind::DIR, 0o755, b"", 10),
        ("etc", kind::DIR, 0o755, b"", 11),
        ("bin/init", kind::FILE, 0o755, b"\x7fELF init", 12),
        ("bin/nsd", kind::FILE, 0o755, b"\x7fELF nsd", 13),
        ("etc/services.conf", kind::FILE, 0o644, b"[service a]\n", 14),
        ("etc/empty", kind::FILE, 0o644, b"", 15),
    ]
}

/// The `Stat` of the node `id`, as a client's connection to it gets it.
fn stat(tree: &Tree<'_>, id: NodeId) -> StatReply {
    let r = reply(tree.request(id, false, &request(|b| Stat.encode(b))));
    assert_eq!(status_of(&r), OK);
    StatReply::decode(&r).unwrap()
}

/// Everything a client can see of `tree` that both constructors must answer the same:
/// lookups, opens, listings, stats (without the mode and the ids, which only
/// [`Tree::from_files`] is given), reads, `GetVmo`, and the refusals.
fn behaviour(tree: &Tree<'_>) -> Vec<String> {
    let root = Tree::root();
    let mut seen = Vec::new();
    for path in [
        "",
        "bin",
        "etc",
        "bin/init",
        "bin/nsd",
        "etc/services.conf",
        "etc/empty",
        "nope",
        "bin/nope",
        "bin/init/x",
        "bin/../etc",
        "/bin",
        "etc/",
    ] {
        let found = tree.lookup(root, path);
        seen.push(format!("lookup {path:?}: {:?}", found.map(|id| id.0 > 0)));
        for flags in [
            0,
            dir::NODE,
            dir::DIRECTORY,
            dir::WRITE,
            dir::CREATE,
            dir::WRITE | dir::CREATE | dir::EXCLUSIVE,
            dir::WRITE | dir::TRUNCATE,
            dir::EXCLUSIVE,
            dir::TRUNCATE,
        ] {
            let opened = tree.open(root, path, flags);
            seen.push(format!("open {path:?} {flags:#x}: {:?}", opened.err()));
        }
        let Ok(id) = found else { continue };
        seen.push(format!("kind {path:?}: {}", tree.kind(id)));
        seen.push(format!("file {path:?}: {:?}", tree.file(id)));
        let st = stat(tree, id);
        seen.push(format!(
            "stat {path:?}: {} bytes, kind {}",
            st.size, st.kind
        ));
        assert_eq!((st.uid, st.gid, st.mtime_ns), (0, 0, 0));
        if tree.kind(id) == kind::DIR {
            seen.push(format!("list {path:?}: {:?}", list(tree, id)));
        }
        let read = |offset, len| request(|b| Read { offset, len }.encode(b));
        let mut stat_long = request(|b| Stat.encode(b));
        stat_long.push(0);
        let mut read_short = read(0, 4);
        read_short.pop();
        let mut unknown = request(|b| Stat.encode(b));
        unknown[4..8].copy_from_slice(&0x7777u32.to_le_bytes());
        for (what, msg) in [
            ("read 0 100", read(0, 100)),
            ("read 1 7", read(1, 7)),
            ("read past the end", read(u64::MAX, u32::MAX)),
            ("list", request(|b| ReadDir { cursor: 0 }.encode(b))),
            ("stat and a byte", stat_long),
            ("a short read", read_short),
            ("an unknown ordinal", unknown),
            ("short", b"short".to_vec()),
        ] {
            for node_conn in [false, true] {
                let r = match tree.request(id, node_conn, &msg) {
                    Response::Reply(r) => r,
                    other => panic!("{what} on {path:?}: {other:?}"),
                };
                seen.push(format!("{what} on {path:?} ({node_conn}): {r:?}"));
            }
        }
        let get = request(|b| GetVmo.encode(b));
        seen.push(format!(
            "GetVmo on {path:?}: {:?}",
            tree.request(id, false, &get)
        ));
        seen.push(format!(
            "GetVmo on a node connection to {path:?}: {:?}",
            tree.request(id, true, &get)
        ));
    }
    seen
}

/// Phase 7.7 Task 3: a tree made from a list of files serves as the tree made from the
/// ramdisk's archive does: the same lookups, opens, listings, reads and refusals, for every
/// path. Only what the archive does not carry differs: each node's mode and id.
#[test]
fn tree_from_files_serves_like_the_archive() {
    let bytes = ramdisk();
    let (archive, skipped) = Tree::from_archive(&Archive::new(&bytes));
    assert!(skipped.is_empty(), "{skipped:?}");
    let (listed, skipped) = Tree::from_files(files());
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(listed.files(), archive.files());
    let (a, b) = (behaviour(&archive), behaviour(&listed));
    assert!(a.len() > 250, "{} answers compared", a.len());
    for (a, b) in a.iter().zip(&b) {
        assert_eq!(a, b);
    }
    assert_eq!(a.len(), b.len());
    // The same answers, and the right ones (the archive's have their own tests above).
    let conf = listed.lookup(Tree::root(), "etc/services.conf").unwrap();
    assert_eq!(listed.file(conf), Some(&b"[service a]\n"[..]));
    assert_eq!(
        stat(&listed, conf),
        StatReply {
            size: 12,
            kind: kind::FILE,
            mode: 0o644,
            file_id: 14,
            ..StatReply::default()
        }
    );
    let bin = listed.lookup(Tree::root(), "bin").unwrap();
    assert_eq!(
        stat(&listed, bin),
        StatReply {
            kind: kind::DIR,
            mode: 0o755,
            file_id: 10,
            ..StatReply::default()
        }
    );
    assert_eq!(listed.file_id(bin), Some(10));
    assert_eq!(listed.file_id(NodeId(99)), None);
    // Read-only, as `/boot`: every open that would write is refused before the lookup.
    let denied = from_error(sumi_abi::Error::AccessDenied);
    for path in ["etc/services.conf", "etc/new", "new"] {
        assert_eq!(listed.open(Tree::root(), path, dir::WRITE), Err(denied));
        assert_eq!(listed.open(bin, path, dir::CREATE), Err(denied));
    }
}

/// What [`Tree::from_files`] leaves out, and says so: a path that is no canonical path, a
/// kind that is neither a file nor a directory, an entry with no directory given above it
/// (none is made on the way: each needs an id of its own), a second entry at one path, and
/// an id that is 0, the root's, or another file's.
#[test]
fn from_files_skips_and_reports() {
    let (tree, skipped) = Tree::from_files([
        ("a", kind::DIR, 0o755, &b""[..], 1),
        ("a/f", kind::FILE, 0o644, &b"one"[..], 2),
        ("../x", kind::FILE, 0o644, &b"x"[..], 3),
        ("a//b", kind::FILE, 0o644, &b"x"[..], 4),
        ("/abs", kind::FILE, 0o644, &b"x"[..], 5),
        ("a/svc", kind::SERVICE, 0o644, &b"x"[..], 6),
        ("b/f", kind::FILE, 0o644, &b"x"[..], 7),
        ("a/f/g", kind::FILE, 0o644, &b"x"[..], 8),
        ("a/f", kind::FILE, 0o644, &b"two"[..], 9),
        ("a", kind::DIR, 0o755, &b""[..], 10),
        ("a/zero", kind::FILE, 0o644, &b"x"[..], 0),
        ("a/root", kind::FILE, 0o644, &b"x"[..], ROOT_FILE_ID),
        ("a/other", kind::FILE, 0o644, &b"two"[..], 2),
        ("a/dir", kind::DIR, 0o755, &b""[..], 2),
        ("a/empty", kind::FILE, 0o644, &b""[..], 11),
        ("a/empty2", kind::FILE, 0o644, &b""[..], 11),
        ("a/modes", kind::FILE, 0o17777, &b"m"[..], 12),
    ]);
    let got: Vec<(&str, &str)> = skipped.iter().map(|s| (s.path.as_str(), s.why)).collect();
    assert_eq!(
        got,
        [
            ("../x", "not a canonical path"),
            ("a//b", "not a canonical path"),
            ("/abs", "not a canonical path"),
            ("a/svc", "neither a file nor a directory"),
            ("b/f", "no directory above it"),
            ("a/f/g", "a file is where a directory should be"),
            ("a/f", "clashes with an earlier entry"),
            ("a", "clashes with an earlier entry"),
            ("a/zero", "its id is not a file's"),
            ("a/root", "its id is not a file's"),
            ("a/other", "its id is another file's"),
            ("a/dir", "its id is another file's"),
            ("a/empty2", "its id is another file's"),
        ]
    );
    let a = tree.lookup(Tree::root(), "a").unwrap();
    assert_eq!(
        list(&tree, a),
        [
            ("empty".to_string(), kind::FILE),
            ("f".to_string(), kind::FILE),
            ("modes".to_string(), kind::FILE)
        ]
    );
    // The first entry wins, and a mode keeps only the bits a mode has.
    assert_eq!(tree.file(tree.lookup(a, "f").unwrap()), Some(&b"one"[..]));
    assert_eq!(stat(&tree, tree.lookup(a, "modes").unwrap()).mode, 0o7777);
    assert_eq!(stat(&tree, Tree::root()).file_id, ROOT_FILE_ID);
}

/// Phase 7.7 Task 3: `GetSlice` is answered only by a tree whose files are ranges of one
/// object the server can cut (`Tree::from_files`): `/boot`'s tree, made from the archive,
/// answers `UNSUPPORTED`, so its client falls back to `GetVmo`.
#[test]
fn get_slice_only_for_a_sharing_tree() {
    let bytes = ramdisk();
    let (archive, _) = Tree::from_archive(&Archive::new(&bytes));
    let get = request(|b| GetSlice.encode(b));
    for path in ["etc/services.conf", "etc/empty", "etc", ""] {
        let id = archive.lookup(Tree::root(), path).unwrap();
        for node_conn in [false, true] {
            let r = reply(archive.request(id, node_conn, &get));
            assert_eq!(status_of(&r), UNSUPPORTED, "{path:?} of the archive's tree");
        }
    }

    let (tree, skipped) = Tree::from_files(files());
    assert!(skipped.is_empty());
    let conf = tree.lookup(Tree::root(), "etc/services.conf").unwrap();
    match tree.request(conf, false, &get) {
        Response::Slice { header, node } => {
            assert_eq!((header.txid, node), (7, conf));
            // What the server answers with once it has cut the slice.
            let r = get_slice_reply(&header, 12);
            assert_eq!(status_of(&r), OK);
            assert_eq!(GetSliceReply::decode(&r).unwrap().size, 12);
        }
        other => panic!("expected Slice, got {other:?}"),
    }
    // An empty file has no pages to cut: size 0, answered at once, and no handle goes with it.
    let empty = tree.lookup(Tree::root(), "etc/empty").unwrap();
    let r = reply(tree.request(empty, false, &get));
    assert_eq!(status_of(&r), OK);
    assert_eq!(GetSliceReply::decode(&r).unwrap().size, 0);
    // A directory has no object, and a node connection speaks only the directory protocol.
    for (id, node_conn) in [
        (Tree::root(), false),
        (tree.lookup(Tree::root(), "etc").unwrap(), false),
        (conf, true),
        (empty, true),
    ] {
        let r = reply(tree.request(id, node_conn, &get));
        assert_eq!(status_of(&r), UNSUPPORTED);
    }
    // What does not decode is a bad message, as for every request.
    let mut long = get.clone();
    long.push(0);
    for id in [conf, empty] {
        assert_eq!(
            status_of(&reply(tree.request(id, false, &long))),
            BAD_MESSAGE
        );
    }
    // `GetVmo` still copies, from a sharing tree too.
    assert!(matches!(
        tree.request(conf, false, &request(|b| GetVmo.encode(b))),
        Response::GetVmo { data, .. } if data == b"[service a]\n"
    ));
}

/// A system image with two names of one file, two files of the same bytes, empty files and
/// directories.
fn image() -> Vec<u8> {
    let file = |path: &str, bytes: &[u8]| Source {
        path: path.to_string(),
        mode: 0o755,
        data: Data::Bytes(bytes.to_vec()),
    };
    sumi_sysimg::write(&[
        file("bin/x", b"\x7fELF the program x"),
        file("lib/ld-musl-x86_64.so.1", b"\x7fELF the C library"),
        Source {
            path: "lib/libc.so".to_string(),
            mode: 0o755,
            // The second name of the library.
            data: Data::SameAs(1),
        },
        // Another file, though its bytes are the library's.
        file("lib/copy.so", b"\x7fELF the C library"),
        file("lib/big", &vec![0x5a; 3 * 4096 + 1]),
        file("etc/image", b"sumi system image 1\n"),
        file("etc/empty", b""),
        file("etc/empty2", b""),
        Source {
            path: "share/nothing".to_string(),
            mode: 0o755,
            data: Data::Directory,
        },
    ])
    .unwrap()
}

/// The tree `sysfsd` makes of the system image `bytes` (its `tree_of`, user/sysfsd): every
/// entry with its bytes in the image and the id the image's format gives it
/// (`sumi_sysimg::Entry::file_id`).
fn image_tree(bytes: &[u8]) -> Tree<'_> {
    let image = Image::parse(bytes).unwrap();
    let (tree, skipped) = Tree::from_files(image.entries().map(|e| {
        let (kind, data) = match e.kind {
            Kind::Directory => (kind::DIR, &[][..]),
            Kind::File => (
                kind::FILE,
                &bytes[e.offset as usize..(e.offset + e.len) as usize],
            ),
        };
        (e.path, kind, e.mode, data, e.file_id())
    }));
    assert!(skipped.is_empty(), "{skipped:?}");
    tree
}

/// Review Focus 3 of plan 7.7 (one library taken for two, or two for one): musl tells files
/// apart by the pair `st_dev`, `st_ino`, which are a `Stat` reply's `service_id` and
/// `file_id`. Two names of one file give one pair, by whatever way they are reached (the
/// root, or the `bin` node that `/bin` is); two files never do, were their bytes the same;
/// directories and empty files have ids of their own; and the same file of two services
/// (two trees) differs in the service's id.
#[test]
fn ids_follow_the_data() {
    let bytes = image();
    let mut tree = image_tree(&bytes);
    tree.set_service_id(0xfeed_0001);
    let root = Tree::root();
    let at = |path: &str| tree.lookup(root, path).unwrap();
    let pair = |id: NodeId| {
        let st = stat(&tree, id);
        (st.service_id, st.file_id)
    };

    // Two names, one file: one pair.
    assert_eq!(pair(at("lib/libc.so")), pair(at("lib/ld-musl-x86_64.so.1")));
    assert_ne!(
        at("lib/libc.so"),
        at("lib/ld-musl-x86_64.so.1"),
        "two nodes"
    );
    // `/bin/x` and `/sys/bin/x`: the `bin` node `sysfsd` publishes as `/bin` is the tree's
    // `bin`, so both ways reach one node, and each of two opens stats to the same pair.
    let bin = at("bin");
    assert_eq!(tree.lookup(bin, "x").unwrap(), at("bin/x"));
    assert_eq!(pair(tree.open(bin, "x", 0).unwrap()), pair(at("bin/x")));
    assert_eq!(pair(at("bin/x")), pair(at("bin/x")));

    // Every other two differ: files (the copy of the library's bytes too), empty files and
    // directories, the root among them.
    let all = [
        "",
        "bin",
        "bin/x",
        "etc",
        "etc/empty",
        "etc/empty2",
        "etc/image",
        "lib",
        "lib/big",
        "lib/copy.so",
        "lib/ld-musl-x86_64.so.1",
        "share",
        "share/nothing",
    ];
    for (i, a) in all.iter().enumerate() {
        let (service, file) = pair(at(a));
        assert_eq!(service, 0xfeed_0001, "{a:?}");
        assert_ne!(file, 0, "{a:?}");
        for b in &all[i + 1..] {
            assert_ne!(pair(at(a)), pair(at(b)), "{a:?} and {b:?}");
        }
    }
    assert_eq!(tree.file(at("lib/copy.so")), tree.file(at("lib/libc.so")));
    assert_eq!(stat(&tree, at("etc/empty")).size, 0);
    assert_eq!(stat(&tree, at("etc")).kind, kind::DIR);

    // The same image served by another service: the same files, another pair for each.
    let mut second = image_tree(&bytes);
    second.set_service_id(0xfeed_0002);
    for path in all {
        let (a, b) = (stat(&tree, at(path)), stat(&second, at(path)));
        assert_eq!(a.file_id, b.file_id, "{path:?}");
        assert_ne!((a.service_id, a.file_id), (b.service_id, b.file_id));
    }

    // `/boot`'s tree gives each node an id of its own too (its index and 1), and its
    // server's id: no two of its nodes, and none of it and one of the image's, are one pair.
    let ramdisk = ramdisk();
    let (mut boot, _) = Tree::from_archive(&Archive::new(&ramdisk));
    boot.set_service_id(0xfeed_0003);
    let mut seen = Vec::new();
    for path in [
        "",
        "bin",
        "etc",
        "bin/init",
        "bin/nsd",
        "etc/services.conf",
        "etc/empty",
    ] {
        let st = stat(&boot, boot.lookup(root, path).unwrap());
        assert_eq!(st.service_id, 0xfeed_0003);
        assert!(st.file_id != 0 && !seen.contains(&st.file_id), "{path:?}");
        seen.push(st.file_id);
    }
    // A tree nobody gave an id answers 0 for the service: "no ids here".
    let (unnamed, _) = Tree::from_archive(&Archive::new(&ramdisk));
    assert_eq!(stat(&unnamed, root).service_id, 0);
}

/// Pre-flight amendment A5: a server makes one slice a file, whoever asks and however often
/// (each slice costs the server's job a kernel record, and a client that keeps what it is
/// handed must not make the server hold more than one a file).
#[test]
fn one_slice_per_file() {
    let mut slices = Slices::new();
    let mut made = 0u64;
    for _ in 0..1000 {
        let got: Result<u64, ()> = slices.get_or_make(7, || {
            made += 1;
            Ok(100 + made)
        });
        assert_eq!(got, Ok(101));
    }
    assert_eq!((made, slices.len()), (1, 1));
    // Another file is another slice; a slice that could not be made is not kept, and is
    // tried again the next time.
    assert_eq!(
        slices.get_or_make(8, || Err::<u64, _>("no room")),
        Err("no room")
    );
    assert_eq!(slices.len(), 1);
    assert_eq!(slices.get_or_make(8, || Ok::<_, ()>(200)), Ok(200));
    assert_eq!(slices.get_or_make(8, || Ok::<_, ()>(201)), Ok(200));
    assert_eq!(slices.get_or_make(7, || Ok::<_, ()>(300)), Ok(101));
    assert_eq!(slices.len(), 2);
    assert!(!slices.is_empty());
}

/// Random lists of files and random requests: nothing panics, and no two nodes of a tree
/// share an id unless they are files of the very same bytes.
#[test]
fn from_files_random_input_never_panics() {
    let names = [
        "a", "b", "a/b", "a/c", "a/b/c", "b/a", "..", "a//c", "", "/a", "c",
    ];
    let pool: [&[u8]; 4] = [b"", b"one", b"two", b"one"];
    let mut rng = Rng(0x0005_11ce);
    for _ in 0..10_000 {
        let count = (rng.next() % 12) as usize;
        let entries: Vec<(&str, u32, u16, &[u8], u64)> = (0..count)
            .map(|_| {
                (
                    names[(rng.next() % names.len() as u64) as usize],
                    (rng.next() % 4) as u32,
                    rng.next() as u16,
                    pool[(rng.next() % 4) as usize],
                    [0, 1, 2, 3, ROOT_FILE_ID, u64::MAX][(rng.next() % 6) as usize],
                )
            })
            .collect();
        let (tree, skipped) = Tree::from_files(entries.iter().copied());
        assert!(tree.nodes.len() + skipped.len() == count + 1);
        for (i, a) in tree.nodes.iter().enumerate() {
            for b in &tree.nodes[i + 1..] {
                if a.file_id == b.file_id {
                    match (&a.body, &b.body) {
                        (Body::File(x), Body::File(y)) => {
                            assert!(
                                !x.is_empty() && x.as_ptr() == y.as_ptr() && x.len() == y.len()
                            );
                        }
                        _ => panic!("a directory shares the id {}", a.file_id),
                    }
                }
            }
        }
        let len = (rng.next() % 40) as usize;
        let mut msg: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        if msg.len() >= 8 {
            let ordinal =
                [dir::READ_DIR, file::STAT, file::READ, file::GET_SLICE][(rng.next() % 4) as usize];
            msg[4..8].copy_from_slice(&ordinal.to_le_bytes());
        }
        for id in 0..tree.nodes.len() + 1 {
            let _ = tree.request(NodeId(id), rng.next().is_multiple_of(2), &msg);
            let _ = tree.lookup(NodeId(id), "a/b");
            let _ = tree.file_id(NodeId(id));
        }
    }
}
