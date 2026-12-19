//! The oracle: an independent FAT32 reader and checker, written for the tests from Microsoft's
//! FAT specification. It shares no code with the writer (only the image bytes), and answers
//! the volume's tree with every problem it finds.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};

/// Something the oracle can read bytes from.
pub trait Image {
    fn read_at(&self, off: u64, buf: &mut [u8]);
}

/// What the oracle found wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    // A checker repairs these without touching a complete file.
    /// Clusters allocated in FAT 1 that no entry reaches.
    Lost(u32),
    /// The FAT copies differ in this many entries.
    FatCopiesDiffer(usize),
    /// The clean-shutdown bit is clear.
    Dirty,
    /// FSInfo's free count is not the real one.
    FsInfoFree {
        stored: u32,
        actual: u32,
    },
    /// Long-name entries whose short entry does not match (out of order, wrong checksum),
    /// followed by a short entry: checkers drop the long name and keep the short one.
    OrphanLfn(String),

    // Damage.
    /// Long-name entries followed by no short entry (an end marker, a deleted entry, another
    /// long name, the label or the directory's end). Damage here: `fsck_msdos` (macOS 27)
    /// crashes on it.
    DanglingLfn(String),
    BadBoot(String),
    BadChain(String),
    CrossLink(String),
    ChainLength(String),
    BadLfn(String),
    BadShortName(String),
    DuplicateName(String),
    BadDots(String),
    AfterEnd(String),
    BadEntry(String),
}

impl Problem {
    /// Whether a FAT checker repairs it without losing a complete file.
    pub fn repairable(&self) -> bool {
        matches!(
            self,
            Problem::Lost(_)
                | Problem::FatCopiesDiffer(_)
                | Problem::Dirty
                | Problem::FsInfoFree { .. }
                | Problem::OrphanLfn(_)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    Dir,
    /// `hash` and `data` only for files up to 16 MiB (`hash` 0 past that).
    File {
        len: u64,
        hash: u64,
        data: Option<Vec<u8>>,
    },
}

/// A file's stored details beyond its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meta {
    pub short: String,
    pub attr: u8,
    pub cluster: u32,
    pub wdate: u16,
    pub wtime: u16,
    pub cdate: u16,
    pub ctime: u16,
    pub ctenth: u8,
    pub adate: u16,
}

pub struct Report {
    pub tree: BTreeMap<String, Node>,
    pub meta: BTreeMap<String, Meta>,
    pub problems: Vec<Problem>,
    pub free: u32,
    pub clusters: u32,
    pub cluster_bytes: u32,
}

impl Report {
    pub fn damage(&self) -> Vec<&Problem> {
        self.problems.iter().filter(|p| !p.repairable()).collect()
    }

    /// Panics with the problems unless there are none.
    pub fn assert_clean(&self) {
        assert!(
            self.problems.is_empty(),
            "oracle problems: {:#?}",
            self.problems
        );
    }

    /// Panics unless every problem is one a checker repairs.
    pub fn assert_repairable(&self) {
        let d = self.damage();
        assert!(d.is_empty(), "oracle damage: {d:#?}");
    }

    pub fn file(&self, path: &str) -> Option<Vec<u8>> {
        match self.tree.get(path) {
            Some(Node::File { data: Some(d), .. }) => Some(d.clone()),
            _ => None,
        }
    }
}

/// FNV-1a over a byte string.
pub fn hash(data: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in data {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Files up to this length keep their bytes in the report.
const KEEP: u64 = 16 << 20;

fn u16le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

struct Vol<'a> {
    img: &'a dyn Image,
    bps: u64,
    spc: u64,
    first_data: u64,
    max: u32,
    fat: Vec<u32>,
    owner: Vec<bool>,
    problems: Vec<Problem>,
    tree: BTreeMap<String, Node>,
    meta: BTreeMap<String, Meta>,
}

impl Vol<'_> {
    fn cb(&self) -> u64 {
        self.bps * self.spc
    }

    fn cluster(&self, c: u32) -> Vec<u8> {
        let mut b = vec![0u8; self.cb() as usize];
        let off = (self.first_data + u64::from(c - 2) * self.spc) * self.bps;
        self.img.read_at(off, &mut b);
        b
    }

    /// Walks a chain from `first`, claiming each cluster for `what`; `None` when broken.
    fn chain(&mut self, first: u32, what: &str) -> Option<Vec<u32>> {
        let mut out = Vec::new();
        let mut c = first;
        loop {
            if c < 2 || c > self.max {
                self.problems.push(Problem::BadChain(format!(
                    "{what}: cluster {c} outside the volume"
                )));
                return None;
            }
            if self.owner[c as usize] {
                self.problems.push(Problem::CrossLink(format!(
                    "{what}: cluster {c} already used"
                )));
                return None;
            }
            self.owner[c as usize] = true;
            out.push(c);
            let v = self.fat[c as usize] & 0x0FFF_FFFF;
            if v >= 0x0FFF_FFF8 {
                return Some(out);
            }
            if v == 0 || v == 0x0FFF_FFF7 {
                self.problems.push(Problem::BadChain(format!(
                    "{what}: cluster {c} links to {v:#x}"
                )));
                return None;
            }
            c = v;
        }
    }

    fn dir(&mut self, path: &str, first: u32, parent: u32, root: bool) {
        let Some(chain) = self.chain(first, path) else {
            return;
        };
        let mut bytes = Vec::new();
        for &c in &chain {
            bytes.extend(self.cluster(c));
        }
        if bytes.len() > 65_536 * 32 {
            self.problems
                .push(Problem::BadEntry(format!("{path}: directory too long")));
        }
        let slots = bytes.len() / 32;
        if !root {
            let dot = &bytes[0..32];
            let dotdot = &bytes[32..64];
            let cl = |e: &[u8]| (u32::from(u16le(e, 20)) << 16) | u32::from(u16le(e, 26));
            if &dot[0..11] != b".          " || dot[11] & 0x10 == 0 || cl(dot) != first {
                self.problems
                    .push(Problem::BadDots(format!("{path}: bad '.'")));
            }
            if &dotdot[0..11] != b"..         " || dotdot[11] & 0x10 == 0 || cl(dotdot) != parent {
                self.problems.push(Problem::BadDots(format!(
                    "{path}: bad '..' ({} not {parent})",
                    cl(dotdot)
                )));
            }
        }
        let mut parts: BTreeMap<u8, Vec<u16>> = BTreeMap::new();
        let mut expect: Option<(u8, u8, u8)> = None; // (count, next, checksum)
        let mut names: BTreeSet<String> = BTreeSet::new();
        let mut shorts: BTreeSet<[u8; 11]> = BTreeSet::new();
        let mut ended = false;
        let start = if root { 0 } else { 2 };
        let orphan = |p: &mut Vec<Problem>, why: &str| {
            p.push(Problem::OrphanLfn(format!("{path}: {why}")));
        };
        let dangling = |p: &mut Vec<Problem>, why: &str| {
            p.push(Problem::DanglingLfn(format!("{path}: {why}")));
        };
        for i in start..slots {
            let e = &bytes[i * 32..i * 32 + 32];
            if ended {
                if e.iter().any(|&b| b != 0) {
                    self.problems.push(Problem::AfterEnd(format!(
                        "{path}: slot {i} after the end marker"
                    )));
                }
                continue;
            }
            if e[0] == 0 {
                ended = true;
                if expect.is_some() {
                    dangling(&mut self.problems, "long name before the end");
                    expect = None;
                }
                continue;
            }
            if e[0] == 0xE5 {
                if expect.is_some() {
                    dangling(&mut self.problems, "long name before a deleted entry");
                    expect = None;
                }
                continue;
            }
            if e[11] & 0x3F == 0x0F {
                let ord = e[0] & 0x3F;
                let sum = e[13];
                if e[12] != 0 || u16le(e, 26) != 0 {
                    self.problems.push(Problem::BadLfn(format!(
                        "{path}: slot {i} type or cluster set"
                    )));
                }
                if e[0] & 0x40 != 0 {
                    if expect.is_some() {
                        dangling(&mut self.problems, "long name cut by another");
                    }
                    let n = ord & 0x1F;
                    if !(1..=20).contains(&n) || ord & 0x20 != 0 {
                        self.problems.push(Problem::BadLfn(format!(
                            "{path}: slot {i} ordinal {ord:#x}"
                        )));
                        expect = None;
                        continue;
                    }
                    parts.clear();
                    expect = Some((n, n, sum));
                } else {
                    match expect {
                        Some((c, next, s)) if ord + 1 == next && s == sum && ord >= 1 => {
                            expect = Some((c, ord, s));
                        }
                        _ => {
                            orphan(&mut self.problems, "long name part out of order");
                            expect = None;
                            continue;
                        }
                    }
                }
                let offs = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
                parts.insert(ord & 0x1F, offs.iter().map(|&o| u16le(e, o)).collect());
                continue;
            }
            if e[11] & 0x08 != 0 {
                // The volume label: only in the root, never with a long name.
                if !root {
                    self.problems
                        .push(Problem::BadEntry(format!("{path}: label outside the root")));
                }
                if expect.take().is_some() {
                    dangling(&mut self.problems, "long name before the label");
                }
                continue;
            }
            let mut short = [0u8; 11];
            short.copy_from_slice(&e[0..11]);
            let sum = short.iter().fold(0u8, |s, &b| {
                (if s & 1 != 0 { 0x80u8 } else { 0 })
                    .wrapping_add(s >> 1)
                    .wrapping_add(b)
            });
            let shown = show_short(&short, e[12]);
            check_short(&short, &mut self.problems, path);
            if !shorts.insert(short) {
                self.problems.push(Problem::DuplicateName(format!(
                    "{path}: short name {shown} twice"
                )));
            }
            let mut name = shown.clone();
            match expect.take() {
                Some((count, 1, s)) if s == sum => {
                    // Assemble from part 1 upwards, then check the terminator and padding.
                    let mut units: Vec<u16> = Vec::new();
                    for p in parts.values() {
                        units.extend(p);
                    }
                    let len = units.iter().position(|&u| u == 0).unwrap_or(units.len());
                    if units[len..].iter().skip(1).any(|&u| u != 0xFFFF) {
                        self.problems
                            .push(Problem::BadLfn(format!("{path}: padding after {shown}")));
                    }
                    if usize::from(count) != len.div_ceil(13) {
                        self.problems.push(Problem::BadLfn(format!(
                            "{path}: extra long-name entry for {shown}"
                        )));
                    }
                    let n = String::from_utf16(&units[..len]);
                    match n {
                        Ok(n) if !n.is_empty() && valid_long(&n) => name = n,
                        Ok(n) => self
                            .problems
                            .push(Problem::BadLfn(format!("{path}: invalid long name {n:?}"))),
                        Err(_) => self
                            .problems
                            .push(Problem::BadLfn(format!("{path}: long name not UTF-16"))),
                    }
                }
                Some((_, next, s)) => {
                    orphan(
                        &mut self.problems,
                        &format!(
                            "long name for {shown} incomplete ({next}) or checksum {s:#x} != {sum:#x}"
                        ),
                    );
                }
                None => {}
            }
            parts.clear();
            let key: String = name.chars().flat_map(char::to_uppercase).collect();
            let short_key: String = shown.chars().flat_map(char::to_uppercase).collect();
            if !names.insert(key.clone()) {
                self.problems.push(Problem::DuplicateName(format!(
                    "{path}: {name} twice (case ignored)"
                )));
            }
            if short_key != key && !names.insert(short_key) {
                self.problems.push(Problem::DuplicateName(format!(
                    "{path}: short {shown} matches a name"
                )));
            }
            let full = if path == "/" {
                format!("/{name}")
            } else {
                format!("{path}/{name}")
            };
            let attr = e[11];
            let cluster = (u32::from(u16le(e, 20)) << 16) | u32::from(u16le(e, 26));
            let size = u32le(e, 28);
            self.meta.insert(
                full.clone(),
                Meta {
                    short: shown.clone(),
                    attr,
                    cluster,
                    wdate: u16le(e, 24),
                    wtime: u16le(e, 22),
                    cdate: u16le(e, 16),
                    ctime: u16le(e, 14),
                    ctenth: e[13],
                    adate: u16le(e, 18),
                },
            );
            if attr & 0x10 != 0 {
                if size != 0 {
                    self.problems
                        .push(Problem::BadEntry(format!("{full}: directory with a size")));
                }
                self.tree.insert(full.clone(), Node::Dir);
                if cluster == 0 {
                    self.problems.push(Problem::BadEntry(format!(
                        "{full}: directory without a cluster"
                    )));
                } else {
                    self.dir(&full, cluster, if root { 0 } else { first }, false);
                }
            } else {
                let data = self.file(&full, cluster, size);
                if let Some((h, d)) = data {
                    self.tree.insert(
                        full,
                        Node::File {
                            len: u64::from(size),
                            hash: h,
                            data: d,
                        },
                    );
                }
            }
        }
        if expect.is_some() {
            dangling(&mut self.problems, "long name at the end of the directory");
        }
    }

    fn file(&mut self, path: &str, cluster: u32, size: u32) -> Option<(u64, Option<Vec<u8>>)> {
        if size == 0 {
            if cluster != 0 {
                self.problems.push(Problem::ChainLength(format!(
                    "{path}: empty file with cluster {cluster}"
                )));
                // Claim it, so it is not also reported lost.
                self.chain(cluster, path);
            }
            return Some((hash(&[]), Some(Vec::new())));
        }
        let chain = self.chain(cluster, path)?;
        let need = u64::from(size).div_ceil(self.cb());
        if chain.len() as u64 != need {
            self.problems.push(Problem::ChainLength(format!(
                "{path}: {} clusters for {size} bytes",
                chain.len()
            )));
            return None;
        }
        // Bytes (and their hash) only for files up to KEEP: past that the chain is checked
        // and the contents left alone (the 4 GiB test would spend its time hashing zeros).
        if u64::from(size) > KEEP {
            return Some((0, None));
        }
        let mut data = Vec::with_capacity(size as usize);
        let mut left = u64::from(size);
        for c in chain {
            let b = self.cluster(c);
            let n = left.min(self.cb()) as usize;
            data.extend_from_slice(&b[..n]);
            left -= n as u64;
        }
        let h = hash(&data);
        Some((h, Some(data)))
    }
}

fn show_short(s: &[u8; 11], nt: u8) -> String {
    let mut out = String::new();
    let base: Vec<u8> = s[..8].to_vec();
    let blen = base.iter().rposition(|&b| b != b' ').map_or(0, |i| i + 1);
    for (i, &b) in base[..blen].iter().enumerate() {
        let b = if i == 0 && b == 5 { 0xE5 } else { b };
        let c = char::from(b);
        out.push(if nt & 0x08 != 0 {
            c.to_ascii_lowercase()
        } else {
            c
        });
    }
    let elen = s[8..].iter().rposition(|&b| b != b' ').map_or(0, |i| i + 1);
    if elen > 0 {
        out.push('.');
        for &b in &s[8..8 + elen] {
            let c = char::from(b);
            out.push(if nt & 0x10 != 0 {
                c.to_ascii_lowercase()
            } else {
                c
            });
        }
    }
    out
}

fn check_short(s: &[u8; 11], p: &mut Vec<Problem>, path: &str) {
    let ok = |b: u8| {
        b >= 0x80
            || b.is_ascii_uppercase()
            || b.is_ascii_digit()
            || b" !#$%&'()-@^_`{}~".contains(&b)
    };
    let bad = s[0] == b' '
        || !s.iter().all(|&b| ok(b))
        // Spaces only as padding.
        || s[..8].windows(2).any(|w| w[0] == b' ' && w[1] != b' ')
        || s[8..].windows(2).any(|w| w[0] == b' ' && w[1] != b' ');
    if bad {
        p.push(Problem::BadShortName(format!(
            "{path}: {:?}",
            String::from_utf8_lossy(s)
        )));
    }
}

fn valid_long(n: &str) -> bool {
    !n.chars()
        .any(|c| (c as u32) < 0x20 || "\"*/:<>?\\|".contains(c))
}

/// Reads and checks a whole volume.
pub fn check(img: &dyn Image) -> Report {
    let mut bs = [0u8; 512];
    img.read_at(0, &mut bs);
    let mut problems = Vec::new();
    let bps = u64::from(u16le(&bs, 11));
    let spc = u64::from(bs[13]);
    let reserved = u64::from(u16le(&bs, 14));
    let nfats = u64::from(bs[16]);
    let total = u64::from(u32le(&bs, 32));
    let fatsz = u64::from(u32le(&bs, 36));
    let root = u32le(&bs, 44);
    let fsinfo = u64::from(u16le(&bs, 48));
    if bs[510] != 0x55 || bs[511] != 0xAA || bps < 512 || spc == 0 || nfats == 0 || fatsz == 0 {
        return Report {
            tree: BTreeMap::new(),
            meta: BTreeMap::new(),
            problems: vec![Problem::BadBoot("boot sector".into())],
            free: 0,
            clusters: 0,
            cluster_bytes: 0,
        };
    }
    let first_data = reserved + nfats * fatsz;
    let clusters = ((total - first_data) / spc) as u32;
    let max = clusters + 1;
    let read_fat = |copy: u64| -> Vec<u32> {
        let mut b = vec![0u8; ((u64::from(max) + 1) * 4) as usize];
        img.read_at((reserved + copy * fatsz) * bps, &mut b);
        b.as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect()
    };
    let fat = read_fat(0);
    for copy in 1..nfats {
        let other = read_fat(copy);
        // From entry 2: the flags in entry 1 are read from the first FAT only, and checkers
        // (fsck_msdos -y) set the clean bit there alone.
        let diff = fat
            .iter()
            .zip(&other)
            .skip(2)
            .filter(|(a, b)| a != b)
            .count();
        if diff != 0 {
            problems.push(Problem::FatCopiesDiffer(diff));
        }
    }
    if fat[0] & 0xFF != u32::from(bs[21]) {
        problems.push(Problem::BadBoot("FAT[0] media byte".into()));
    }
    if fat[1] & 0x0800_0000 == 0 {
        problems.push(Problem::Dirty);
    }
    let mut v = Vol {
        img,
        bps,
        spc,
        first_data,
        max,
        fat,
        owner: vec![false; max as usize + 1],
        problems,
        tree: BTreeMap::new(),
        meta: BTreeMap::new(),
    };
    v.tree.insert("/".into(), Node::Dir);
    v.dir("/", root, 0, true);
    let mut lost = 0;
    let mut free = 0;
    for c in 2..=max {
        let e = v.fat[c as usize] & 0x0FFF_FFFF;
        if e == 0 {
            free += 1;
        } else if e != 0x0FFF_FFF7 && !v.owner[c as usize] {
            lost += 1;
        }
    }
    if lost > 0 {
        v.problems.push(Problem::Lost(lost));
    }
    let mut fsi = vec![0u8; bps as usize];
    img.read_at(fsinfo * bps, &mut fsi);
    if u32le(&fsi, 0) != 0x4161_5252
        || u32le(&fsi, 484) != 0x6141_7272
        || u32le(&fsi, 508) != 0xAA55_0000
    {
        v.problems
            .push(Problem::BadBoot("FSInfo signatures".into()));
    }
    let stored = u32le(&fsi, 488);
    if stored != free {
        v.problems.push(Problem::FsInfoFree {
            stored,
            actual: free,
        });
    }
    let next = u32le(&fsi, 492);
    if next != 0xFFFF_FFFF && !(2..=max).contains(&next) {
        v.problems
            .push(Problem::BadBoot(format!("FSInfo next free {next}")));
    }
    Report {
        tree: v.tree,
        meta: v.meta,
        problems: v.problems,
        free,
        clusters,
        cluster_bytes: (bps * spc) as u32,
    }
}
