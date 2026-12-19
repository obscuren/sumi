//! Time validity, and saved findings seen through the service: across a restart, after a
//! rewind, and without a status page ever scanning, repairing or writing.
use super::*;
use crate::tests::POOL_UUID;
use alloc::rc::Rc;
use core::cell::RefCell;
use sumi_kurafs::{BLOCK, DiskError, Mode, Pool, RepairProgress, RepairWorker};

/// The earliest valid wall time (2000-01-01 UTC).
const FIRST: u64 = 946_684_800_000_000_000;

/// As `kurafsd`'s device: the repair worker's clone reads the same storage.
#[derive(Clone)]
struct Shared(Rc<RefCell<SimDisk>>);

impl Disk for Shared {
    fn size(&self) -> u64 {
        self.0.borrow().size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.0.borrow_mut().read(off, buf)
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        self.0.borrow_mut().write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        self.0.borrow_mut().flush()
    }
}

fn fresh<D: Disk>(pool: Pool<D>) -> Fs<D> {
    Fs::new(pool, POOL_UUID, || Ok([90; 16]))
}

/// As `kurafsd` stopping and starting again on the same disk.
fn reopen<D: Disk>(mut fs: Fs<D>) -> Fs<D> {
    fs.pool_mut().commit(NOW + 1).unwrap();
    fresh(Pool::open(fs.into_pool().into_disk(), Mode::ReadWrite).unwrap())
}

#[test]
fn only_live_reads_credit_coverage_and_an_invalid_clock_is_marked() {
    let mut fs = world().fs;
    let node = put(&mut fs, Node::Homes, "test/note", &test(), b"data").unwrap();
    let (vol, obj) = parts(node);
    fs.pool_mut().commit(NOW).unwrap();
    let point = save(&mut fs, vol, 21);
    fs.read_at_time(Node::Saved { point, obj }, 0, 4, NOW)
        .unwrap();
    let saved = first(&mut fs, node, &test()).unwrap();
    assert_eq!(saved.state, State::NeverVerified);
    // Zero is what a caller passes when its clock is unknown or ran backward; the engine
    // refuses an unvalidated stamp too.
    for stamp in [0, FIRST - 1, u64::MAX] {
        fs.read_at_time(node, 0, 4, stamp).unwrap();
        let live = first(&mut fs, node, &test()).unwrap();
        let seen = (live.state, live.verified);
        assert_eq!(seen, (State::Verified, Verified::ClockInvalid));
        round_trip(&live);
        // Repeated reads of one generation coalesce. Finish each trial on a newly committed
        // generation.
        fs.write(node, 0, b"next", NOW).unwrap();
        fs.pool_mut().commit(NOW).unwrap();
    }
    // A plain read knows no time.
    fs.read(node, 0, 4).unwrap();
    let plain = first(&mut fs, node, &test()).unwrap();
    assert_eq!(plain.verified, Verified::ClockInvalid);
    fs.write(node, 0, b"last", NOW).unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    fs.read_at_time(node, 0, 4, FIRST).unwrap();
    let dated = first(&mut fs, node, &test()).unwrap();
    assert_eq!(
        (dated.state, dated.verified),
        (State::Verified, Verified::At(FIRST))
    );
}

fn assert_damaged<D: Disk>(fs: &mut Fs<D>, node: Node, repair: Repair) {
    let page = first(fs, node, &test()).unwrap();
    assert_eq!(
        (page.state, page.replicas, page.repair),
        (State::Damaged, Replicas::Unavailable, repair)
    );
    let range = Detail::Range {
        offset: 0,
        length: BLOCK as u64,
        issue: Issue::Damaged,
    };
    assert_eq!(page.details, [range]);
    round_trip(&page);
    assert_eq!(first(fs, node, &guest()), Err(DENIED));
}

/// `home/test/note`, one block, made unreadable on disk and read once. The repair finds no
/// source, and the finding is saved. Returns the commits before and after saving it.
fn damaged() -> (Fs<Shared>, Node, u64, u64) {
    let mut fs = world().fs;
    let node = put(&mut fs, Node::Homes, "test/note", &test(), &[0x47; BLOCK]).unwrap();
    fs.pool_mut().commit(NOW).unwrap();
    let mut disk = fs.into_pool().into_disk();
    let block = disk
        .image()
        .as_chunks::<BLOCK>()
        .0
        .iter()
        .position(|b| b == &[0x47; BLOCK])
        .unwrap();
    disk.corrupt((block * BLOCK) as u64, &[1]);
    let disk = Shared(Rc::new(RefCell::new(disk)));
    let writes = disk.0.borrow().writes();
    let mut fs = fresh(Pool::open(disk.clone(), Mode::ReadWrite).unwrap());
    // A status page neither scans, queues a repair nor writes, before or after the finding.
    let epoch = fs.pool().repair_epoch();
    let unknown = first(&mut fs, node, &test()).unwrap();
    assert_eq!((unknown.state, unknown.details.len()), (State::Unknown, 0));
    assert_eq!(fs.pool().repair_epoch(), epoch);
    assert_eq!(fs.pool().repair_status().pending, 0);
    assert_eq!(fs.read_at_time(node, 0, 1, NOW), Err(sumi_proto::IO));
    let pending = fs.pool().repair_status();
    assert!(pending.pending > 0);
    assert_damaged(&mut fs, node, Repair::Pending);
    assert_damaged(&mut fs, node, Repair::Pending);
    assert_eq!(fs.pool().repair_status(), pending);
    assert_eq!(disk.0.borrow().writes(), writes);
    let mut worker = RepairWorker::default();
    let progress = loop {
        match worker.step(fs.pool_mut(), 64).unwrap() {
            RepairProgress::Checking => continue,
            done => break done,
        }
    };
    assert_eq!(progress, RepairProgress::NoSource);
    assert_damaged(&mut fs, node, Repair::Failed);
    let before = fs.pool().last_commit();
    while fs.pool().integrity_pending() {
        fs.pool_mut().checkpoint_integrity(NOW).unwrap();
    }
    let saved = fs.pool().last_commit();
    assert!(saved > before);
    (fs, node, before, saved)
}

#[test]
fn saved_findings_are_served_after_a_restart() {
    let (fs, node, ..) = damaged();
    let mut fs = reopen(fs);
    assert_damaged(&mut fs, node, Repair::Failed);
    // The same incarnation and evidence: a binding from before still matches.
    let page = first(&mut fs, node, &test()).unwrap();
    let mut fs = reopen(fs);
    assert_eq!(first(&mut fs, node, &test()), Ok(page));
}

#[test]
fn a_rewind_drops_saved_findings_through_the_service() {
    let (fs, node, before, saved) = damaged();
    let disk = fs.into_pool().into_disk();
    let at = |commit, mode| {
        let image = SimDisk::from_image(disk.0.borrow().image().to_vec());
        fresh(Pool::open_at(image, commit, mode).unwrap())
    };
    // The commit that saved the finding serves it, even read-only; the one before never held
    // it, so a restart there cannot prove anything about the file.
    assert_damaged(&mut at(saved, Mode::ReadOnly), node, Repair::Failed);
    let older = first(&mut at(before, Mode::ReadOnly), node, &test()).unwrap();
    assert_eq!(older.state, State::Unknown);
    // A rewind below it drops it for good.
    let mut fs = at(before, Mode::ReadWrite);
    let page = first(&mut fs, node, &test()).unwrap();
    assert_eq!((page.state, page.details.len()), (State::Unknown, 0));
    let mut fs = reopen(fs);
    let page = first(&mut fs, node, &test()).unwrap();
    assert_eq!((page.state, page.details.len()), (State::Unknown, 0));
    assert_eq!(first(&mut fs, node, &guest()), Err(DENIED));
}
