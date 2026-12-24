//! Power cuts (K3, with K1 checked on every kept root): a cut between any two writes leaves the
//! last commit that returned `Ok`, or the one in progress, never a mix; every kept root still
//! reads whole, every copy, with nothing repaired (Task 9's check, R23); the allocator rebuilt at
//! open holds exactly what the kept roots need (the check, clean); and the pool goes on committing without harming any of them. 32 MiB pools.
//! A file's contents replaced are the old or the new ones after such a cut, never a mix.

use super::check::clean;
use super::pool::{
    MIB, Model, S, allocation_matches, commits, items, opts, rewrite_all, tkey, verify_kept_roots,
};
use super::volume::ROOT;
use crate::pool::Pool;
use crate::ring::{COPIES, recent_pos, slot_block};
use crate::sim::{Rng, SimDisk};
use crate::{
    BLOCK, Disk, DiskError, Error, Event, Mode, ObjId, ObjKind, ROOT_OBJ, SnapshotKind,
    SnapshotRequest, VolId, VolumeKind,
};
use std::collections::BTreeSet;
use std::format;
use std::vec;
use std::vec::Vec;

const POOL: u64 = 32 * MIB;

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

/// What a scenario got to: the model after the last commit that returned `Ok` (and its
/// number), and the model of the commit in progress when a call failed.
struct Outcome {
    ok: Model,
    ok_commit: u64,
    in_progress: Option<Model>,
}

impl Outcome {
    /// Checks the reopened pool against this outcome.
    fn check<D: Disk>(&self, q: &mut Pool<D>, what: &str) {
        let last = q.last_commit();
        let want = if last == self.ok_commit {
            &self.ok
        } else {
            assert_eq!(
                Some(last),
                self.in_progress.as_ref().map(|_| self.ok_commit + 1),
                "{what}: reopened at commit {last}"
            );
            self.in_progress.as_ref().unwrap()
        };
        assert_eq!(&items(q), want, "{what}: commit {last}");
    }
}

/// The changes of the scenario's commit `c` on top of `ok`: 50 new items; from the second
/// commit on, 10 of the commit before's removed and 10 rewritten. Returns the model with them.
fn scenario_changes<D: Disk>(p: &mut Pool<D>, ok: &Model, c: u64) -> Model {
    let mut next = ok.clone();
    for i in 0..50u64 {
        let k = tkey(c * 100 + i);
        let v = vec![(c * 7 + i) as u8; 8 + ((c * 31 + i * 17) % 200) as usize];
        p.test_put(k, &v).unwrap();
        next.insert(k, v);
    }
    if c > 1 {
        for i in 0..10u64 {
            let k = tkey((c - 1) * 100 + i);
            p.test_remove(&k).unwrap();
            next.remove(&k);
        }
        for i in 10..20u64 {
            let k = tkey((c - 1) * 100 + i);
            let v = vec![0xEE; 300];
            p.test_put(k, &v).unwrap();
            next.insert(k, v);
        }
    }
    next
}

/// Six commits of [`scenario_changes`], commit c at c × 10 s. Stops at the first commit that
/// fails (the disk is gone).
fn scenario<D: Disk>(p: &mut Pool<D>) -> Outcome {
    let mut ok = Model::new();
    let mut ok_commit = 0;
    for c in 1..=6u64 {
        let next = scenario_changes(p, &ok, c);
        match p.commit(c * 10 * S) {
            Ok(n) => {
                assert_eq!(n, c);
                ok = next;
                ok_commit = n;
            }
            Err(e) => {
                assert_eq!(e, Error::Disk(DiskError::Gone));
                return Outcome {
                    ok,
                    ok_commit,
                    in_progress: Some(next),
                };
            }
        }
    }
    Outcome {
        ok,
        ok_commit,
        in_progress: None,
    }
}

/// The check clean and nothing repaired, by it or by any read since the pool opened: in an
/// honest cut image every copy of every kept block is whole (K1, R23). A torn copy that the
/// reads heal (store.rs `repair`) or the check rewrites is a K1 break all the same.
fn whole<D: Disk>(q: &mut Pool<D>, what: &str) {
    let r = clean(q, what);
    assert!(r.repaired.is_empty(), "{what}: repaired {:?}", r.repaired);
    let healed: Vec<Event> = q
        .take_events()
        .into_iter()
        .filter(|e| matches!(e, Event::Repaired { .. }))
        .collect();
    assert!(healed.is_empty(), "{what}: {healed:?}");
}

/// Reopens a cut disk: the outcome's model, and the check clean with nothing repaired at the
/// open, by the reads or by the check (every kept root whole, every copy; the allocator exactly
/// what the kept roots and the pending lists need); then one more commit, after which the same
/// holds, and after a reopen too.
fn check_cut(disk: &mut SimDisk, out: &Outcome, what: &str, extra: bool) {
    let mut q = Pool::open(&mut *disk, Mode::ReadWrite).unwrap_or_else(|e| panic!("{what}: {e:?}"));
    out.check(&mut q, what);
    whole(&mut q, what);
    if !extra {
        return;
    }
    let last = q.last_commit();
    q.test_put(tkey(9999), b"after").unwrap();
    assert_eq!(q.commit(10_000 * S).unwrap(), last + 1, "{what}");
    whole(&mut q, &format!("{what}, one commit on"));
    drop(q);
    let mut q = Pool::open(&mut *disk, Mode::ReadOnly).unwrap();
    whole(&mut q, &format!("{what}, one commit on, reopened"));
}

fn fresh() -> Pool<SimDisk> {
    Pool::format(SimDisk::new(POOL), &opts(0)).unwrap()
}

/// Runs the scenario with the disk gone after `k` writes, then checks `seeds` power cuts of it.
fn cut_after(k: u64, seeds: u64) {
    let mut p = fresh();
    p.disk_mut().arm_cut_after(k);
    let out = scenario(&mut p);
    if out.in_progress.is_some() {
        // A commit that failed part way fails the pool (decision 10): it only gives up its disk,
        // and every call says so (R26).
        assert!(p.is_failed(), "cut after {k} writes");
        assert_eq!(p.commit(0), Err(Error::Failed), "cut after {k} writes");
        assert_eq!(p.test_put(tkey(1), b"x"), Err(Error::Failed));
        assert_eq!(p.test_get(&tkey(1)), Err(Error::Failed));
        assert_eq!(p.last_commit(), out.ok_commit);
    }
    let disk = p.into_disk();
    for seed in 0..seeds {
        let mut cut = disk.power_cut(&mut Rng::new(k * 1000 + seed + 1));
        check_cut(
            &mut cut,
            &out,
            &format!("cut after {k} writes, seed {seed}"),
            seed == 0,
        );
    }
}

/// The scenario's writes, counted on a run without a cut.
fn scenario_writes() -> u64 {
    let mut p = fresh();
    let w0 = p.disk_mut().writes();
    let out = scenario(&mut p);
    assert!(out.in_progress.is_none());
    p.disk_mut().writes() - w0
}

#[test]
fn cut_between_any_two_writes() {
    let total = scenario_writes();
    for k in 0..=total {
        cut_after(k, 5);
    }
}

/// What [`refused_commit`] got to: the pool, the models after commit 3 and after commit 4's
/// changes, the commit's result and the disk's writes before it.
struct Refused {
    p: Pool<SimDisk>,
    ok: Model,
    next: Model,
    r: Result<u64, Error>,
    w0: u64,
}

/// The scenario's commits 1..=3, then commit 4's changes with both copies of its recent
/// position refusing writes and the disk gone after `k` of that commit's writes (if `Some`).
fn refused_commit(k: Option<u64>) -> Refused {
    let mut p = fresh();
    let mut ok = Model::new();
    for c in 1..=3u64 {
        ok = scenario_changes(&mut p, &ok, c);
        assert_eq!(p.commit(c * 10 * S), Ok(c));
    }
    let blocks = POOL / BLOCK as u64;
    for copy in 0..COPIES {
        let at = slot_block(blocks, copy, recent_pos(4)) * BLOCK as u64;
        p.disk_mut().fail_writes(at, BLOCK as u64);
    }
    let next = scenario_changes(&mut p, &ok, 4);
    if let Some(k) = k {
        p.disk_mut().arm_cut_after(k);
    }
    let w0 = p.disk_mut().writes();
    let r = p.commit(40 * S);
    Refused { p, ok, next, r, w0 }
}

#[test]
fn cut_while_a_slot_is_refused() {
    // No copy of 4 lands (no timed slot is due at 40 s), so the commit retries as 5. A cut at
    // any of its writes leaves 3 or 5, never 4, each whole (R23).
    let mut run = refused_commit(None);
    assert_eq!(run.r, Ok(5));
    let total = run.p.disk_mut().writes() - run.w0;
    for k in 0..=total {
        let Refused { p, ok, next, r, .. } = refused_commit(Some(k));
        let disk = p.into_disk();
        for seed in 0..5 {
            let what = format!("cut after {k} of {total} writes, seed {seed} ({r:?})");
            let mut cut = disk.power_cut(&mut Rng::new(k * 1000 + seed + 1));
            let mut q =
                Pool::open(&mut cut, Mode::ReadWrite).unwrap_or_else(|e| panic!("{what}: {e:?}"));
            // A commit that returned 5 is durable: its retry flushed the slot before returning.
            if r == Ok(5) {
                assert_eq!(q.last_commit(), 5, "{what}");
            }
            match q.last_commit() {
                3 => assert_eq!(items(&mut q), ok, "{what}"),
                5 => assert_eq!(items(&mut q), next, "{what}"),
                c => panic!("{what}: reopened at {c}"),
            }
            whole(&mut q, &what);
        }
    }
}

#[test]
#[ignore = "every write, 40 power cuts each; run in release"]
fn cut_between_any_two_writes_long() {
    let total = scenario_writes();
    for k in 0..=total {
        cut_after(k, 40);
    }
}

/// 70 commits 5 s apart on a 32 MiB pool, the image and the model of each commit.
fn seventy_commits() -> (Vec<u8>, Vec<Model>) {
    let mut p = fresh();
    let mut models = vec![Model::new()];
    for c in 1..=70u64 {
        let mut m = models[c as usize - 1].clone();
        let v = format!("item {c}").into_bytes();
        p.test_put(tkey(c), &v).unwrap();
        m.insert(tkey(c), v);
        assert_eq!(p.commit(5 * c * S).unwrap(), c);
        models.push(m);
    }
    (p.into_disk().image().to_vec(), models)
}

#[test]
fn a_rewind_to_the_oldest_root_survives_a_cut() {
    // Kept roots are 6 (timed) and 7..=70 (see rewind_to_a_kept_root); 7 is the oldest recent
    // root, in no timed position. After a rewind to 7 the next commit is 8, on the position
    // the rewind zeroed (it held the dropped 8), never 7's own: a cut in that commit's slot
    // writes cannot leave the pool without the root it was rewound to.
    let (image, models) = seventy_commits();
    let mut want = models[7].clone();
    want.insert(tkey(5000), b"after the rewind".to_vec());
    // The rewind (its zeroed slots flushed), then the commit with the disk gone after `k` of its
    // writes: the commit's result and its writes.
    let run = |disk: &mut SimDisk, k: Option<u64>| -> (Result<u64, Error>, u64) {
        let mut q = Pool::open_at(&mut *disk, 7, Mode::ReadWrite).unwrap();
        assert_eq!(commits(&q), vec![6, 7]);
        if let Some(k) = k {
            q.disk_mut().arm_cut_after(k);
        }
        let w0 = q.disk_mut().writes();
        q.test_put(tkey(5000), b"after the rewind").unwrap();
        let r = q.commit(1000 * S);
        (r, q.disk_mut().writes() - w0)
    };
    let (r, total) = run(&mut SimDisk::from_image(image.clone()), None);
    assert_eq!(r, Ok(8));
    // The commit's last four writes are its slot (the recent position in ring A and ring B,
    // then the timed one); a cut between them is where a wrong number would lose every root, so
    // it gets many power cuts.
    let slot_writes = total.saturating_sub(4)..total;
    for k in 0..=total {
        let mut disk = SimDisk::from_image(image.clone());
        let (r, _) = run(&mut disk, Some(k));
        let seeds = if slot_writes.contains(&k) { 128 } else { 5 };
        for seed in 0..seeds {
            let what = format!("cut after {k} writes, seed {seed}");
            let mut cut = disk.power_cut(&mut Rng::new(k * 1000 + seed + 1));
            let reached = verify_kept_roots(&mut cut);
            let mut q =
                Pool::open(&mut cut, Mode::ReadWrite).unwrap_or_else(|e| panic!("{what}: {e:?}"));
            match q.last_commit() {
                7 => assert_eq!(items(&mut q), models[7], "{what}"),
                8 => assert_eq!(items(&mut q), want, "{what}"),
                c => panic!("{what}: reopened at {c} ({r:?})"),
            }
            allocation_matches(&q, &reached, &what);
        }
    }
}

/// A 32 MiB pool filled as `pressure_shortens_the_keep` fills it, up to the round that runs
/// short: the image before that round, the model and the round's number.
fn before_the_short_round() -> (Vec<u8>, Model, u64) {
    let mut p = fresh();
    let mut model = Model::new();
    let mut image = p.disk_mut().image().to_vec();
    for c in 1..=40u64 {
        let before = model.clone();
        rewrite_all(&mut p, &mut model, c, 900);
        assert_eq!(p.commit(c * S).unwrap(), c);
        if p.take_events().contains(&Event::KeepShortened { floor: 4 }) {
            return (image, before, c);
        }
        image = p.disk_mut().image().to_vec();
    }
    panic!("the pool never ran short");
}

/// Cuts at `ks(total, zeroed)` writes into the round that shortens the keep, `seeds` power cuts
/// each: `total` is the round's writes, `zeroed` the first cut after which the shortening is
/// durable (the oldest root's slot zeroed on the disk).
fn cut_while_shortening(ks: &dyn Fn(u64, u64) -> Vec<u64>, seeds: u64) {
    let (image, before, n) = before_the_short_round();
    let round = |disk: &mut SimDisk, k: Option<u64>| -> (Result<u64, Error>, Model, Vec<Event>) {
        let mut q = Pool::open(&mut *disk, Mode::ReadWrite).unwrap();
        assert_eq!(q.last_commit(), n - 1);
        if let Some(k) = k {
            q.disk_mut().arm_cut_after(k);
        }
        let mut model = before.clone();
        rewrite_all(&mut q, &mut model, n, 900);
        let r = q.commit(n * S);
        (r, model, q.take_events())
    };
    let mut disk = SimDisk::from_image(image.clone());
    let w0 = disk.writes();
    let (r, after, events) = round(&mut disk, None);
    assert_eq!(r, Ok(n));
    assert!(events.contains(&Event::KeepShortened { floor: 4 }));
    let total = disk.writes() - w0;
    // Commit 0's slot (ring A, position 0, pool block 1) is the first the shortening zeroes.
    let zeroed = |k: u64| {
        let mut disk = SimDisk::from_image(image.clone());
        let _ = round(&mut disk, Some(k));
        disk.image()[BLOCK..2 * BLOCK].iter().all(|&b| b == 0)
    };
    let (mut lo, mut hi) = (0, total);
    assert!(!zeroed(lo) && zeroed(hi));
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if zeroed(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    for k in ks(total, hi) {
        let mut disk = SimDisk::from_image(image.clone());
        let (r, _, _) = round(&mut disk, Some(k));
        let out = if r.is_ok() {
            Outcome {
                ok: after.clone(),
                ok_commit: n,
                in_progress: None,
            }
        } else {
            Outcome {
                ok: before.clone(),
                ok_commit: n - 1,
                in_progress: Some(after.clone()),
            }
        };
        for seed in 0..seeds {
            let mut cut = disk.power_cut(&mut Rng::new(k * 1000 + seed + 1));
            check_cut(
                &mut cut,
                &out,
                &format!("cut after {k} of {total} writes (zeroed at {hi}), seed {seed}"),
                false,
            );
        }
    }
}

#[test]
fn cut_while_the_keep_is_shortened() {
    // In the default run: every write from just before the zeroed slots to just after their
    // flush, and 13 points across the round; every write in the `_long` twin.
    cut_while_shortening(
        &|total, zeroed| {
            let mut ks: BTreeSet<u64> =
                (zeroed.saturating_sub(16)..=(zeroed + 8).min(total)).collect();
            ks.extend((0..=12).map(|i| total * i / 12));
            ks.into_iter().collect()
        },
        2,
    );
}

#[test]
#[ignore = "every write of the shortening round, 5 seeds each; run in release"]
fn cut_while_the_keep_is_shortened_long() {
    let step = env_u64("KURAFS_ITERS", 1).max(1);
    cut_while_shortening(&|total, _| (0..=total).step_by(step as usize).collect(), 5);
}

/// Non-zero bytes that differ from one `seed` to the next.
fn body(seed: u8, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31) ^ seed | 1)
        .collect()
}

fn contents<D: Disk>(p: &mut Pool<D>, v: VolId, f: ObjId) -> Vec<u8> {
    let size = p.stat(v, f).unwrap().size as usize;
    let mut buf = vec![0; size];
    assert_eq!(p.read(v, f, 0, &mut buf), Ok(size));
    buf
}

/// Replaces a file whose committed pages are `pages` (the holes between them zeros), its last
/// one `tail` bytes long, by `new` bytes, commits, and cuts the disk after every write, 4 power
/// cuts each. A snapshot, if `saved`, holds the old contents.
fn cut_while_replacing(pages: &[u64], tail: usize, new: usize, saved: bool) {
    let mut p = fresh();
    let v = p
        .create_volume("v", [7; 16], VolumeKind::File, ROOT, S)
        .unwrap();
    let f = p.create(v, ROOT_OBJ, b"f", ObjKind::File, ROOT, S).unwrap();
    for &i in pages {
        let len = if Some(&i) == pages.last() {
            tail
        } else {
            BLOCK
        };
        p.write(v, f, i * BLOCK as u64, &body(1, len), S).unwrap();
    }
    p.commit(2 * S).unwrap();
    let mut point = None;
    if saved {
        let request = SnapshotRequest {
            members: &[v],
            principal: 501,
            set: [4; 16],
            kind: SnapshotKind::Manual,
            utc_ns: Some(3 * S),
            bucket: 0,
            label: b"",
        };
        let made = p.create_snapshot_set(request, 3 * S, || Ok([5; 16]));
        point = Some(made.unwrap().members[0]);
    }
    let base = p.last_commit();
    let old = contents(&mut p, v, f);
    let before = p.stat(v, f).unwrap();
    let bytes = body(2, new);
    let image = p.into_disk().image().to_vec();
    // The replacement and its commit, with the disk gone after `k` writes: the commit's result
    // and the writes.
    let run = |disk: &mut SimDisk, k: Option<u64>| {
        let mut q = Pool::open(&mut *disk, Mode::ReadWrite).unwrap();
        if let Some(k) = k {
            q.disk_mut().arm_cut_after(k);
        }
        let w0 = q.disk_mut().writes();
        q.replace_contents(v, f, &bytes, 4 * S).unwrap();
        let r = q.commit(4 * S);
        (r, q.disk_mut().writes() - w0)
    };
    let (r, total) = run(&mut SimDisk::from_image(image.clone()), None);
    assert_eq!(r, Ok(base + 1));
    let mut seen = BTreeSet::new();
    for k in 0..=total {
        let mut disk = SimDisk::from_image(image.clone());
        let (r, _) = run(&mut disk, Some(k));
        for seed in 0..4 {
            let what = format!(
                "{} by {new} bytes, cut after {k} of {total} writes, seed {seed}",
                old.len()
            );
            let mut cut = disk.power_cut(&mut Rng::new(k * 1000 + seed + 1));
            let mut q =
                Pool::open(&mut cut, Mode::ReadWrite).unwrap_or_else(|e| panic!("{what}: {e:?}"));
            let (got, st) = (contents(&mut q, v, f), q.stat(v, f).unwrap());
            let replaced = q.last_commit() != base;
            assert!(
                !r.is_ok() || replaced,
                "{what}: a commit that returned is gone"
            );
            if replaced {
                assert_eq!(q.last_commit(), base + 1, "{what}");
                assert!(got == bytes, "{what}: not the new contents");
                assert_eq!(
                    (st.data_gen, st.mtime_ns),
                    (before.data_gen + 1, 4 * S),
                    "{what}"
                );
            } else {
                assert!(got == old, "{what}: not the old contents");
                assert_eq!(st, before, "{what}");
            }
            seen.insert(replaced);
            if let Some(point) = point {
                let reader = q.open_snapshot(point).unwrap();
                let mut buf = vec![0; old.len()];
                assert_eq!(q.snapshot_read(&reader, f, 0, &mut buf), Ok(old.len()));
                assert!(buf == old, "{what}: the snapshot");
            }
            whole(&mut q, &what);
            // It can be saved again after the cut.
            if seed == 0 {
                q.replace_contents(v, f, &body(3, 5000), 5 * S).unwrap();
                q.commit(5 * S).unwrap();
                assert!(contents(&mut q, v, f) == body(3, 5000), "{what}: again");
                whole(&mut q, &format!("{what}, saved again"));
            }
        }
    }
    assert_eq!(seen.len(), 2, "both outcomes were met");
}

#[test]
fn a_cut_during_a_replacement_leaves_old_or_new() {
    const KIB: usize = 1024;
    let ten: Vec<u64> = (0..10).collect();
    // 40 KiB by 70 KiB, and the same with a snapshot that holds the old contents.
    cut_while_replacing(&ten, BLOCK, 70 * KIB, false);
    cut_while_replacing(&ten, BLOCK, 70 * KIB, true);
    // 70 KiB (its last page half full) by 100 bytes, and by nothing.
    let eighteen: Vec<u64> = (0..18).collect();
    cut_while_replacing(&eighteen, 2 * KIB, 100, false);
    cut_while_replacing(&eighteen, 2 * KIB, 0, false);
    // 40 extents, so they leave the tree as one range that later commits let go of.
    let forty: Vec<u64> = (0..40).map(|i| 2 * i).collect();
    cut_while_replacing(&forty, BLOCK, 70 * KIB, false);
}
