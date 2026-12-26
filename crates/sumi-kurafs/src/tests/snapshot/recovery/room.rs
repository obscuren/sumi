//! Room for a restore (recovery.rs "Room"): the ceiling of a job is never below what its commit
//! draws, no job is refused that the rule before it let through, and a job that runs out under
//! the estimate leaves the disk and the pool as they were.
use super::*;
use crate::allocator::RestoreProbe;
use crate::scrub::{Phase, ScrubProgress, ScrubWorker};

/// One restore, and the pool that it meets.
#[derive(Clone, Copy, Debug)]
struct Shape {
    files: u64,
    /// Pages with data in each file.
    pages: u64,
    /// Every second page of a file is a hole, so every page is an extent of its own.
    holes: bool,
    /// Other files in the home, with long names: they make its tree deep.
    others: u64,
    /// One page in this many is free, in chunks all over the pool (0: no such chunks).
    scattered: u64,
    mode: u8,
    /// The destination has writes that no commit has taken yet.
    waiting: bool,
}
const PLAIN: Shape = Shape {
    files: 1,
    pages: 2048,
    holes: false,
    others: 0,
    scattered: 0,
    mode: COPY,
    waiting: false,
};

/// A pool of `mib` with a home to restore in, a filler file and a clock.
struct Bench {
    p: P,
    home: VolId,
    fill: (VolId, ObjId),
    filled: u64,
    t: u64,
}
fn long(tag: &str, i: u64, len: usize) -> Vec<u8> {
    let mut name = format!("{tag}-{i}-").into_bytes();
    name.resize(len, b'n');
    name
}
fn page_of(file: u64, page: u64) -> Vec<u8> {
    (0..PAGE)
        .map(|i| (i * 7 + file * 13 + page * 31) as u8 | 1)
        .collect()
}
impl Bench {
    fn new(mib: u64) -> Bench {
        let mut p = Pool::format(SimDisk::new(mib << 20), &opts(0)).unwrap();
        let (home, _) = add(&mut p, 1, VolumeKind::File);
        let (v, f) = add(&mut p, 2, VolumeKind::File);
        let mut b = Bench {
            p,
            home,
            fill: (v, f),
            filled: 0,
            t: S,
        };
        b.commit();
        b
    }
    fn commit(&mut self) {
        self.t += 400 * S;
        self.p.commit(self.t).unwrap();
    }
    fn make(&mut self, dir: ObjId, name: &[u8], kind: ObjKind) -> ObjId {
        let done = self.p.create(self.home, dir, name, kind, ROOT, S);
        if done == Err(Error::NoSpace) {
            self.commit();
            return self.p.create(self.home, dir, name, kind, ROOT, S).unwrap();
        }
        done.unwrap()
    }
    fn write(&mut self, v: VolId, f: ObjId, off: u64, data: &[u8]) {
        let done = self.p.write(v, f, off, data, S);
        if done == Err(Error::NoSpace) {
            self.commit();
            self.p.write(v, f, off, data, S).unwrap();
        } else {
            done.unwrap();
        }
    }
    /// Takes one MiB of whole chunk places. False when the pool gives no more.
    fn squeeze(&mut self) -> bool {
        let (v, f) = self.fill;
        for _ in 0..16 {
            let off = self.filled * 65536;
            if self.p.write(v, f, off, &[0x44; 65536], S).is_err() {
                self.commit();
                return false;
            }
            self.filled += 1;
        }
        self.commit();
        true
    }
    /// Fills chunks with single pages and frees one in `every` again.
    fn scatter(&mut self, pages: u64, every: u64) {
        let (v, _) = self.fill;
        let f = self
            .p
            .create(v, ROOT_OBJ, b"scattered", ObjKind::File, ROOT, S)
            .unwrap();
        // A window with a hole keeps its pages apart.
        let at = |i: u64| (i + i / 31) * PAGE;
        for i in 0..pages {
            self.write(v, f, at(i), &[0x55; BLOCK]);
        }
        self.commit();
        for i in (0..pages).step_by(every as usize) {
            self.write(v, f, at(i), &[0x56; BLOCK]);
        }
        // The old pages come free when no kept root names them.
        for _ in 0..70 {
            self.write(v, f, 0, &[0x57; BLOCK]);
            self.commit();
        }
    }
    fn room(&self) -> u64 {
        self.p.store.space().room().0.map_or(0, |n| n.meta)
    }
    fn data_room(&self) -> u64 {
        self.p.store.space().room().0.map_or(0, |n| n.data)
    }
    fn probe(&mut self) -> &mut RestoreProbe {
        &mut self.p.store.space_mut().restore
    }
    fn tries(&mut self, q: &Job, old_rule: bool) -> Result<ResultRow, Error> {
        self.probe().old_rule = old_rule;
        let done = self.p.preview_recovery(q);
        self.probe().old_rule = false;
        done
    }
}

/// The pool of `s` and its job. The bytes of file `n` are [`page_of`]`(n, ..)`.
fn build(mib: u64, s: &Shape) -> (Bench, Job) {
    let mut b = Bench::new(mib);
    let home = b.home;
    for i in 0..s.others {
        b.make(ROOT_OBJ, &long("other", i, 200), ObjKind::File);
    }
    let step = 1 + u64::from(s.holes);
    let mut files = vec![];
    for n in 0..s.files {
        let f = b.make(ROOT_OBJ, &long("item", n, 200), ObjKind::File);
        for i in 0..s.pages {
            b.write(home, f, i * step * PAGE, &page_of(n, i));
        }
        files.push(f);
    }
    b.commit();
    let point = save(&mut b.p, home, 11);
    if s.mode == REPLACE {
        for f in &files {
            for i in (0..s.pages).step_by(3) {
                b.write(home, *f, i * step * PAGE, &[0x33; BLOCK]);
            }
        }
        b.commit();
    }
    if s.scattered > 0 {
        b.scatter((mib - 40) * 100, s.scattered);
    }
    if s.waiting {
        let f = b.make(ROOT_OBJ, b"waiting", ObjKind::File);
        for i in 0..40 {
            b.write(home, f, 2 * i * PAGE, &[0x66; BLOCK]);
        }
    }
    let reader = b.p.open_snapshot(point).unwrap();
    let mut q = job(&b.p, home, reader, ROOT_OBJ);
    q.mode = s.mode;
    q.actions.clear();
    for (n, f) in files.iter().enumerate() {
        let name = long("item", n as u64, 200);
        if s.mode == REPLACE {
            q.actions.push(Action::Remove {
                parent: ROOT_OBJ,
                name: name.clone(),
                expected: *f,
            });
        }
        q.actions.push(make(
            ROOT_OBJ,
            if s.mode == REPLACE {
                name
            } else {
                long("copy", n as u64, 200)
            },
            *f,
        ));
    }
    (b, q)
}
fn make(dir: ObjId, name: Vec<u8>, source: ObjId) -> Action {
    Action::Make {
        parent: Parent::Live(dir),
        name,
        source: Some(source),
        kind: ObjKind::File,
        mode: 0o600,
        mtime: S,
    }
}
/// A job stays valid for a while after a commit; its number has to follow the pool.
fn renew(b: &Bench, q: &mut Job) {
    q.op = operation(&b.p, 87);
    q.now = b.t + S;
}
fn same_bytes(b: &mut Bench, s: &Shape) {
    let step = 1 + u64::from(s.holes);
    for n in 0..s.files {
        let tag = if s.mode == REPLACE { "item" } else { "copy" };
        let f =
            b.p.lookup(b.home, ROOT_OBJ, &long(tag, n, 200))
                .unwrap()
                .unwrap();
        let mut got = [0; BLOCK];
        for i in 0..s.pages {
            b.p.read(b.home, f, i * step * PAGE, &mut got).unwrap();
            assert!(got[..] == page_of(n, i)[..], "{s:?}: file {n} page {i}");
        }
    }
}
/// The job is refused for room, and everything is as it was.
fn refused_cleanly(b: &mut Bench, q: &Job, what: &str) {
    let before = (
        b.p.disk_mut().writes(),
        b.p.last_commit(),
        b.p.store.space().reserved(),
        b.p.store.space().room().0,
        b.p.snapshots(b.home).unwrap().len(),
    );
    assert_eq!(b.p.restore(q), Err(Error::NoSpace), "{what}");
    let after = (
        b.p.disk_mut().writes(),
        b.p.last_commit(),
        b.p.store.space().reserved(),
        b.p.store.space().room().0,
        b.p.snapshots(b.home).unwrap().len(),
    );
    assert_eq!(after, before, "{what}");
    assert!(!b.p.is_failed(), "{what}");
    assert_eq!(b.p.recovery_result(q.op, q.uid, q.scope), Ok(None));
    let (v, f) = b.fill;
    b.p.write(v, f, 0, b"after", S).unwrap();
    b.commit();
    let mut got = [0; 5];
    b.p.read(v, f, 0, &mut got).unwrap();
    assert_eq!(&got, b"after");
    clean(&mut b.p, what);
    scrub(b, what);
}
/// A whole scrub of a copy of the disk, which must find nothing. Older formats have no scrub.
fn scrub(b: &mut Bench, what: &str) {
    if !crate::format::STAGE6 {
        return;
    }
    let copy = SimDisk::from_image(b.p.disk_mut().image().to_vec());
    let mut p = Pool::open(Shared(Arc::new(Mutex::new(copy))), Mode::ReadWrite).unwrap();
    p.start_scrub([91; 16], b.t + S).unwrap();
    let mut worker = ScrubWorker::default();
    let last = loop {
        let now = worker
            .step(&mut p, crate::CheckSteps::MAX_BUDGET, b.t + S)
            .unwrap();
        if now != ScrubProgress::Checking {
            break now;
        }
    };
    assert_eq!(last, ScrubProgress::Finished(Phase::Clean), "{what}");
}

#[test]
fn a_large_file_is_restored_in_the_room_that_the_desktop_check_had() {
    // The disk of the check that failed: 128 MiB, and 8 700 blocks of metadata room when it
    // reviewed the copy of an 8 MiB file.
    let (mut b, mut q) = build(128, &PLAIN);
    while b.room() > 8700 {
        assert!(b.squeeze());
    }
    renew(&b, &mut q);
    assert_eq!(b.tries(&q, true), Err(Error::NoSpace));
    assert_eq!(b.tries(&q, false).unwrap().phase, COPY);

    // On down to the last MiB with room.
    let mut last = b.room();
    loop {
        assert!(b.squeeze());
        renew(&b, &mut q);
        if b.tries(&q, false).is_err() {
            break;
        }
        last = b.room();
    }
    // Metadata and file data take their chunks from the same free places. What is left is the
    // file, twice the ceiling, and what other calls may not take: a tenth of the pool.
    let (data, margin) = (b.data_room(), b.p.store.space().margin());
    std::println!(
        "8 MiB: passes with {last} blocks of metadata room; not with {}, and {data} of data",
        b.room()
    );
    assert!(last < 8700 / 2, "{last}");
    assert!(data < 2048 + 2 * 427 + 4 * margin, "{data}");
    refused_cleanly(&mut b, &q, "one MiB too few");

    let (mut b, mut q) = build(128, &PLAIN);
    while b.room() > last {
        assert!(b.squeeze());
    }
    renew(&b, &mut q);
    b.p.restore(&q).unwrap();
    let (used, held) = b.probe().spent;
    assert!(used.meta <= held.meta, "{used:?} of {held:?}");
    b.p = reopen(b.p);
    same_bytes(&mut b, &PLAIN);
    clean(&mut b.p, "8 MiB in the least room");
}

/// Goes from an empty pool to a full one, and compares the rules at every step. Restores in
/// the least room that the new one takes. Returns (used, reserved, under the bound).
fn down_to_the_last_room(mib: u64, s: &Shape, steps: &mut [u64; 4]) -> Option<(u64, u64, bool)> {
    let (mut b, mut q) = build(mib, s);
    let mut squeezed = 0;
    let mut last = None;
    loop {
        renew(&b, &mut q);
        let (old, new) = (b.tries(&q, true).is_ok(), b.tries(&q, false).is_ok());
        assert!(new || !old, "{s:?}: refused with {} blocks", b.room());
        steps[usize::from(old) + 2 * usize::from(new)] += 1;
        if new {
            last = Some(squeezed);
        }
        if !b.squeeze() {
            break;
        }
        squeezed += 1;
    }
    let last = last?;
    let (mut b, mut q) = build(mib, s);
    for _ in 0..last {
        assert!(b.squeeze());
    }
    renew(&b, &mut q);
    b.p.restore(&q).unwrap_or_else(|e| panic!("{s:?}: {e:?}"));
    let probe = *b.probe();
    let (used, held) = probe.spent;
    assert!(
        used.meta <= held.meta && used.data <= held.data,
        "{s:?}: {used:?} of {held:?}"
    );
    assert_eq!((b.p.overruns(), b.p.fallbacks()), (0, 0), "{s:?}");
    same_bytes(&mut b, s);
    clean(&mut b.p, "restored in the least room");
    Some((used.meta, held.meta, probe.bound))
}

/// Runs `shapes`, checks what each used, and prints the smallest margin.
fn over_shapes(shapes: &[Shape]) {
    let mut least = (u64::MAX, 0, 0, PLAIN);
    let mut steps = [0; 4];
    for s in shapes {
        let Some((used, held, bound)) = down_to_the_last_room(128, s, &mut steps) else {
            std::println!("never fits: {s:?}");
            continue;
        };
        let actions = s.files * if s.mode == REPLACE { 2 } else { 1 };
        std::println!("used {used} of {held}, bound {bound}: {s:?}");
        if actions <= 16 && held - used < least.0 {
            least = (held - used, used, held, *s);
        }
    }
    std::println!(
        "smallest margin up to 16 items: {} (used {} of {}) {:?}",
        least.0,
        least.1,
        least.2,
        least.3
    );
    std::println!(
        "steps: both refuse {}, both take {}, only the new rule takes {}",
        steps[0],
        steps[3],
        steps[2]
    );
    assert_eq!(steps[1], 0);
    assert!(steps[2] > 0 && steps[3] > 0);
}

#[test]
fn a_ceiling_holds_all_that_a_restore_uses() {
    let s = PLAIN;
    over_shapes(&[
        s,
        Shape {
            holes: true,
            scattered: 9,
            ..s
        },
        Shape {
            files: 16,
            pages: 128,
            others: 1500,
            scattered: 9,
            ..s
        },
        Shape {
            files: 8,
            pages: 64,
            others: 1500,
            mode: REPLACE,
            holes: true,
            ..s
        },
        Shape {
            files: 17,
            pages: 17,
            waiting: true,
            ..s
        },
    ]);
}

#[test]
#[ignore = "explicit recovery capacity qualification"]
fn a_ceiling_holds_all_that_any_shape_uses() {
    let mut shapes = vec![];
    for (files, pages) in [
        (1, 1),
        (1, 15),
        (1, 16),
        (1, 17),
        (1, 31),
        (1, 32),
        (1, 33),
        (1, 511),
        (1, 2047),
        (1, 2048),
        (2, 1024),
        (7, 292),
        (8, 256),
        (9, 200),
        (15, 1),
        (15, 136),
        (16, 1),
        (16, 128),
        (17, 1),
        (17, 16),
        (17, 120),
        (33, 62),
        (64, 32),
        (300, 1),
    ] {
        for mode in [COPY, REPLACE] {
            for (holes, others, scattered, waiting) in [
                (false, 0, 0, false),
                (true, 0, 9, false),
                (false, 3000, 9, true),
                (true, 3000, 0, true),
                (true, 3000, 25, false),
            ] {
                shapes.push(Shape {
                    files,
                    pages,
                    holes,
                    others,
                    scattered,
                    mode,
                    waiting,
                });
            }
        }
    }
    std::thread::scope(|t| {
        for part in shapes.chunks(shapes.len().div_ceil(3)) {
            t.spawn(|| over_shapes(part));
        }
    });
}

/// `folders` large folders with long names in the home, and one small new file for each.
fn wide(mib: u64, folders: u64, own: u64) -> (Bench, Job) {
    let mut b = Bench::new(mib);
    let home = b.home;
    let f = b.p.lookup(home, ROOT_OBJ, b"a").unwrap().unwrap();
    b.write(home, f, 0, &[7; 1000]);
    let mut dirs = vec![];
    for d in 0..folders {
        let dir = b.make(ROOT_OBJ, &long("folder", d, 250), ObjKind::Dir);
        for i in 0..own {
            b.make(dir, &long("entry", i, 250), ObjKind::Dir);
        }
        dirs.push(dir);
    }
    b.commit();
    let point = save(&mut b.p, home, 11);
    let reader = b.p.open_snapshot(point).unwrap();
    let mut q = job(&b.p, home, reader, f);
    q.mode = MERGE;
    q.actions = dirs
        .iter()
        .map(|&d| make(d, long("new", 1, 250), f))
        .collect();
    renew(&b, &mut q);
    (b, q)
}

#[test]
fn a_merge_into_many_large_folders_goes_through_where_there_is_room() {
    let (mut b, q) = wide(320, 120, 200);
    b.p.restore(&q).unwrap();
    let probe = *b.probe();
    let (used, held) = probe.spent;
    std::println!(
        "merge used {} of {}, was {}",
        used.meta,
        held.meta,
        128 + 3 * 120
    );
    assert!(probe.bound);
    assert!(used.meta <= held.meta);
    clean(&mut b.p, "wide merge");
}

#[test]
fn a_restore_that_runs_out_under_its_ceiling_changes_nothing() {
    // The ceiling is lowered block by block, so the job runs out at one point after another of
    // its commit: in the trees of the home, its history, the bitmaps and the pool's trees.
    let (mut b, mut q) = wide(128, 40, 60);
    b.p.preview_recovery(&q).unwrap();
    let mut refused = 0;
    for less in (0..).step_by(3) {
        renew(&b, &mut q);
        b.probe().ceiling = Some(less);
        if b.p.preview_recovery(&q).is_ok() {
            break;
        }
        refused_cleanly(&mut b, &q, &format!("ceiling {less}"));
        refused += 1;
    }
    std::println!("ran out at {refused} points");
    assert!(refused >= 10, "{refused}");
    b.probe().ceiling = None;
    renew(&b, &mut q);
    b.p.restore(&q).unwrap();
    clean(&mut b.p, "restored after the refusals");
}

#[test]
#[ignore = "explicit recovery capacity qualification"]
fn a_merge_that_outgrows_the_estimate_is_refused_before_it_writes() {
    // Four hundred large folders use more than the estimate, and the bound asks for more than
    // this pool has. The rule before the bound refused it as well.
    let (mut b, mut q) = wide(384, 400, 150);
    while b.room() > 20_000 {
        assert!(b.squeeze());
    }
    renew(&b, &mut q);
    std::println!("refused with {} blocks of metadata room", b.room());
    assert_eq!(b.tries(&q, true), Err(Error::NoSpace));
    refused_cleanly(&mut b, &q, "past the estimate");
    assert!(!b.probe().bound);
}

#[test]
fn a_ceiling_follows_the_job_and_not_the_sizes_it_names() {
    let mut b = Bench::new(128);
    let home = b.home;
    // One page of data at the end of the largest file.
    let f = b.make(ROOT_OBJ, b"sparse", ObjKind::File);
    let at = crate::MAX_FILE - PAGE;
    b.write(home, f, at, &page_of(1, 1));
    b.commit();
    let point = save(&mut b.p, home, 11);
    let reader = b.p.open_snapshot(point).unwrap();
    let mut q = job(&b.p, home, reader, f);
    q.actions = vec![make(ROOT_OBJ, b"copy".to_vec(), f)];
    renew(&b, &mut q);
    b.p.restore(&q).unwrap();
    let probe = *b.probe();
    assert!(probe.bound && probe.spent.1.meta < 400, "{probe:?}");

    // The most actions that a job can have.
    q.actions = (0..MAX_ACTIONS as u64)
        .map(|i| make(ROOT_OBJ, long("many", i, 40), f))
        .map(|a| match a {
            Action::Make {
                parent,
                name,
                mode,
                mtime,
                ..
            } => Action::Make {
                parent,
                name,
                source: None,
                kind: ObjKind::Dir,
                mode,
                mtime,
            },
            a => a,
        })
        .collect();
    renew(&b, &mut q);
    q.op = operation(&b.p, 88);
    b.p.restore(&q).unwrap();
    let probe = *b.probe();
    let (used, held) = probe.spent;
    std::println!("{MAX_ACTIONS} folders used {} of {}", used.meta, held.meta);
    assert!(!probe.bound && used.meta <= held.meta);
    clean(&mut b.p, "the most actions");
}

#[test]
fn a_ceiling_pays_for_the_bitmap_of_every_chunk_written() {
    let s = Shape {
        holes: true,
        scattered: 25,
        ..PLAIN
    };
    let (mut b, mut q) = build(128, &s);
    renew(&b, &mut q);
    let data = b.p.data_kind(b.home).unwrap();
    let paid = b.p.bitmaps(data, s.pages, 100);
    b.p.restore(&q).unwrap();
    let copy = b.p.lookup(b.home, ROOT_OBJ, &long("copy", 0, 200));
    let copy = copy.unwrap().unwrap();
    let cb = b.p.store.chunks().chunk_blocks();
    let chunks: std::collections::BTreeSet<u64> = (0..s.pages)
        .filter_map(|i| b.p.file_reference(b.home, copy, 2 * i * PAGE).unwrap())
        .map(|(at, _)| at.addr / cb)
        .collect();
    std::println!("{} chunks written, {paid} blocks for bitmaps", chunks.len());
    assert!(chunks.len() > 30, "{}", chunks.len());
    assert!(paid > chunks.len() as u64);
    // The commit's own blocks and the receipt, the leaves of the extents, and the bitmaps.
    let held = b.probe().spent.1.meta;
    assert!(held >= 64 + 34 + 146 + paid, "{held}");
}

#[test]
fn no_job_is_refused_at_the_edge_of_the_room_that_was_let_through_before() {
    let mut b = Bench::new(128);
    let home = b.home;
    let f = b.p.lookup(home, ROOT_OBJ, b"a").unwrap().unwrap();
    let point = save(&mut b.p, home, 11);
    while b.room() > 2400 {
        assert!(b.squeeze());
    }
    let reader = b.p.open_snapshot(point).unwrap();
    let mut q = job(&b.p, home, reader, f);
    q.mode = MERGE;
    q.actions.clear();
    renew(&b, &mut q);
    let (mut taken, mut refused) = (0, 0);
    for n in 0..800 {
        q.actions.push(make(ROOT_OBJ, long("new", n, 40), f));
        if q.actions.len() < 17 {
            continue;
        }
        let old = b.tries(&q, true).is_ok();
        assert!(!old || b.tries(&q, false).is_ok(), "{n} files");
        taken += u64::from(old);
        refused += u64::from(!old);
    }
    std::println!("{taken} jobs taken, {refused} refused by the rule before");
    assert!(taken > 50 && refused > 50);
}
