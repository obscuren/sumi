//! Host tests of the `/boot` tree: building it from an archive (non-canonical and clashing
//! paths skipped and reported), the file and directory protocols it answers, and random input.

use super::*;
use std::format;
use std::vec::Vec;

use sumi_initrd::Writer;
use sumi_proto::dir::ReadDir;
use sumi_proto::file::{GetSlice, GetVmoReply};
use sumi_proto::{BAD_PATH, OK, from_error};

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

/// `GetSlice` is answered only by a server whose files are ranges of one object it can cut
/// (phase 7.7; `kurafsd`'s versions since phase 10 stage 4): `/boot`'s tree, made from the
/// archive, answers `UNSUPPORTED`, on a file, an empty file and a directory, and on a node
/// connection, so its client falls back to `GetVmo`.
#[test]
fn get_slice_is_unsupported() {
    let bytes = ramdisk();
    let (tree, _) = Tree::from_archive(&Archive::new(&bytes));
    let get = request(|b| GetSlice.encode(b));
    for path in ["etc/services.conf", "etc/empty", "etc", ""] {
        let id = tree.lookup(Tree::root(), path).unwrap();
        for node_conn in [false, true] {
            let r = reply(tree.request(id, node_conn, &get));
            assert_eq!(status_of(&r), UNSUPPORTED, "{path:?}");
        }
    }
}
