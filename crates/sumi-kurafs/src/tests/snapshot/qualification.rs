//! Client-side model with independent name, identity and byte histories.
//! Seeds and the exact operation index are printed before any assertion.
use super::*;
use crate::{
    quota::Limits,
    tests::pool::{allocation_matches, verify_with_history},
};
use std::collections::BTreeMap;

#[test]
fn shared_metadata_is_verified_once_per_validation_and_never_across_opens() {
    let mut p = fresh();
    let (v, f) = add(&mut p, 1, VolumeKind::File);
    p.write(v, f, 0, b"common value", S).unwrap();
    p.commit(S).unwrap();
    for i in 10..22 {
        save(&mut p, v, i);
    }
    let root = p.vol(v).unwrap().disk_root.unwrap();
    let at = copies(&p, &root);
    assert_eq!(at.len(), 2);
    let mut disk = p.into_disk();
    disk.start_trace();
    let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
    let reads = p.disk_mut().take_read_offsets();
    for &block in &at {
        assert_eq!(reads.iter().filter(|off| **off == block * PAGE).count(), 1);
    }
    let mut d = p.into_disk();
    d.take_trace();
    for block in at {
        d.corrupt(block * PAGE + 21, &[0x91]);
    }
    assert!(Pool::open(d, Mode::ReadWrite).is_err());
}

type State = BTreeMap<u8, (ObjId, Vec<u8>)>;
struct Cut {
    id: SnapshotId,
    held: bool,
    automatic: bool,
    data: State,
}
fn verify(p: &mut P, v: VolId, live: &State, cuts: &[Cut]) {
    let entries = p.read_dir(v, ROOT_OBJ, 0, 20).unwrap();
    assert!(entries.next.is_none());
    assert_eq!(entries.entries.len(), live.len());
    for (&name, (obj, bytes)) in live {
        assert_eq!(p.lookup(v, ROOT_OBJ, &[name]).unwrap(), Some(*obj));
        let mut got = vec![0; bytes.len() + 1];
        assert_eq!(p.read(v, *obj, 0, &mut got).unwrap(), bytes.len());
        assert_eq!(&got[..bytes.len()], bytes);
    }
    let list = p.snapshots(v).unwrap();
    assert_eq!(list.len(), cuts.len());
    for (point, model) in list.iter().zip(cuts) {
        assert_eq!(point.id, model.id);
        assert_eq!(point.holds, u32::from(model.held));
        let reader = p.open_snapshot(point.id).unwrap();
        for name in b'a'..=b'f' {
            match model.data.get(&name) {
                Some((obj, bytes)) => saved(p, &reader, &[name], *obj, bytes),
                None => assert_eq!(p.snapshot_lookup(&reader, ROOT_OBJ, &[name]), Ok(None)),
            }
        }
    }
    quota::oracle(p, v);
    assert_eq!(p.store.space().overruns(), 0);
}

// Host time is diagnostic only. Gate physical sharing, positive headroom,
// integrity and bounded steps. TCG timings are recorded separately.
#[test]
fn five_homes_clone_history_and_retirement_costs() {
    use std::time::{Duration, Instant};
    let mut p = Pool::format(SimDisk::new(128 << 20), &opts(0)).unwrap();
    let mut homes = Vec::new();
    for i in 1..=5 {
        let v = p
            .create_volume(&format!("home/u{i}"), [i; 16], VolumeKind::File, ROOT, S)
            .unwrap();
        let f = p
            .create(v, ROOT_OBJ, b"data", ObjKind::File, ROOT, S)
            .unwrap();
        homes.push((v, f));
    }
    p.commit(S).unwrap();
    let mut peak = Duration::ZERO;
    let mut slowest = Duration::ZERO;
    let mut largest = 0;
    let mut total_saved = 0;
    let mut clock = S;
    for &(v, f) in &homes {
        for i in 0..32u64 {
            p.write(v, f, i * WINDOW as u64, &[0x5c; BLOCK], clock)
                .unwrap();
        }
        p.commit(clock).unwrap();
        let before = p.file_extents(v, f).unwrap();
        let mut copy = p.begin_clone(v, f, ROOT_OBJ, b"copy", ROOT, clock).unwrap();
        let cloned = loop {
            let start = Instant::now();
            let reply = p
                .advance_clone(&mut copy, clock, |b| {
                    largest = largest.max(b.extents);
                    Ok(())
                })
                .unwrap();
            peak = peak.max(start.elapsed());
            if let Some(new) = reply {
                break new;
            }
        };
        assert_eq!(before, p.file_extents(v, cloned).unwrap());
        total_saved += before
            .iter()
            .map(|(_, ptr)| u64::from(ptr.blocks) * PAGE)
            .sum::<u64>();
    }
    for n in 10..18 {
        for (i, &(v, f)) in homes.iter().enumerate() {
            clock += S;
            save(&mut p, v, n + 8 * i as u8);
            p.write(v, f, (n - 10) as u64 * WINDOW as u64, &[n; BLOCK], clock)
                .unwrap();
            p.commit(clock).unwrap();
        }
    }
    let start = Instant::now();
    for _ in 0..20 {
        for &(v, _) in &homes {
            assert_eq!(p.snapshots(v).unwrap().len(), 8);
        }
    }
    let elapsed = start.elapsed();
    let space = p.capacity(p.last_commit()).unwrap();
    let mut passes = 0;
    for &(v, _) in &homes {
        for point in p.snapshots(v).unwrap() {
            clock += S;
            let mut op = [0x92; 16];
            op[..8].copy_from_slice(&clock.to_le_bytes());
            p.remove_snapshot(point.id, 501, op, clock).unwrap();
            while p.has_background_work() {
                let start = Instant::now();
                p.commit(clock).unwrap();
                slowest = slowest.max(start.elapsed());
                passes += 1;
                assert!(passes < 1024);
            }
        }
    }
    assert!(space.available > 0 && space.freeing_meta > 0 && passes > 0 && total_saved > 0);
    assert_eq!(p.store.space().overruns(), 0);
    assert!(largest <= 16);
    clean(&mut p, "five homes");
    std::println!(
        "clone saved={total_saved} B max entries={largest} max advance={peak:?} list 100={elapsed:?} max free commit={slowest:?} passes={passes} capacity={space:?}"
    );
}

#[test]
fn mixed_history_restarts_and_home_removal() {
    for seed in 0x5c01..=0x5c04 {
        let mut rng = Rng::new(seed);
        let mut p = fresh();
        let v = p
            .create_volume("home/test", [1; 16], VolumeKind::File, ROOT, S)
            .unwrap();
        let control = p
            .create_volume("data/control", [2; 16], VolumeKind::File, ROOT, S)
            .unwrap();
        let marker = p
            .create(control, ROOT_OBJ, b"untouched", ObjKind::File, ROOT, S)
            .unwrap();
        let mut sentinel = [0; 64];
        rng.fill(&mut sentinel);
        p.write(control, marker, 0, &sentinel, S).unwrap();
        p.commit(S).unwrap();
        let mut live = State::new();
        let mut cuts: Vec<Cut> = Vec::new();
        let mut held_tokens = BTreeMap::new();
        let mut hits = [0; 10];
        for i in 1..=96u8 {
            let at = u64::from(i + 1) * S;
            let source = live
                .keys()
                .nth(rng.below(live.len() as u64) as usize)
                .copied();
            let name = b'a' + rng.below(6) as u8;
            let pick = rng.below(cuts.len() as u64) as usize;
            let op = rng.below(10);
            let nonce = (u128::from(seed) << 64 | u128::from(i)).to_le_bytes();
            std::println!(
                "seed={seed} step={i} op={op} source={source:?} target={name} cut={pick}"
            );
            let actual = match (op, source) {
                (0, _) if !live.contains_key(&name) => {
                    let obj = p
                        .create(v, ROOT_OBJ, &[name], ObjKind::File, ROOT, at)
                        .unwrap();
                    live.insert(name, (obj, Vec::new()));
                    0
                }
                (1, Some(s)) if s != name => {
                    p.rename(v, ROOT_OBJ, &[s], ROOT_OBJ, &[name], at).unwrap();
                    let entry = live.remove(&s).unwrap();
                    live.insert(name, entry);
                    1
                }
                (2, Some(s)) if !live.contains_key(&name) => {
                    let (obj, bytes) = &live[&s];
                    let id = p.clone_file(v, *obj, ROOT_OBJ, &[name], ROOT, at).unwrap();
                    live.insert(name, (id, bytes.clone()));
                    2
                }
                (3, _) if cuts.len() < 6 => {
                    let members = [v];
                    let mut q = request(&members, i, b"");
                    let automatic = i % 2 == 0;
                    if automatic {
                        q.kind = SnapshotKind::Automatic;
                        q.bucket = u64::from(i);
                    }
                    let point = p
                        .create_snapshot_set(q, at, || Ok([i + 100; 16]))
                        .unwrap()
                        .members[0];
                    cuts.push(Cut {
                        id: point,
                        held: false,
                        automatic,
                        data: live.clone(),
                    });
                    3
                }
                (4, _) if !cuts.is_empty() && !cuts[pick].automatic => {
                    let m = &mut cuts[pick];
                    let token = if m.held {
                        held_tokens.remove(&m.id.number).unwrap()
                    } else {
                        let token = HoldToken {
                            principal: 501,
                            token: nonce,
                        };
                        held_tokens.insert(m.id.number, token);
                        token
                    };
                    p.set_snapshot_hold(m.id, token, !m.held, at).unwrap();
                    m.held = !m.held;
                    4
                }
                (5, _) if !cuts.is_empty() && !cuts[pick].held => {
                    if cuts[pick].automatic {
                        let plan = p.clean_plan(v, "home/test", Some(u64::MAX)).unwrap();
                        let selected = cuts.iter().filter(|c| c.automatic).count();
                        assert_eq!(plan.points().len(), selected);
                        let mut op = nonce;
                        op[..8].copy_from_slice(&p.last_commit().to_le_bytes());
                        p.apply_management(op, 1 << 32, b"automatic", Edit::Clean(&plan), at)
                            .unwrap();
                        cuts.retain(|c| !c.automatic);
                    } else {
                        let m = cuts.remove(pick);
                        p.remove_snapshot(m.id, 501, nonce, at).unwrap();
                    }
                    p = reopen(p);
                    deletion::drain(&mut p, 128);
                    5
                }
                (6, _) => {
                    let limits = Limits {
                        limit: if i % 2 == 0 { 4 << 20 } else { 0 },
                        warning: 1 << 20,
                        reserve: 0,
                    };
                    p.set_limits(v, limits, at).unwrap();
                    assert_eq!(p.limits(v).unwrap(), limits);
                    6
                }
                (7, Some(s)) => {
                    p.unlink(v, ROOT_OBJ, &[s], at).unwrap();
                    live.remove(&s);
                    7
                }
                (8, _) => {
                    p = reopen(p);
                    8
                }
                (_, Some(s)) => {
                    let (obj, bytes) = live.get_mut(&s).unwrap();
                    let mut contents = vec![0; 1 + rng.below(2 * PAGE) as usize];
                    rng.fill(&mut contents);
                    let off = rng.below(4) * PAGE;
                    p.write(v, *obj, off, &contents, at).unwrap();
                    let off = off as usize;
                    bytes.resize(bytes.len().max(off + contents.len()), 0);
                    bytes[off..off + contents.len()].copy_from_slice(&contents);
                    9
                }
                _ => {
                    let id = p
                        .create(v, ROOT_OBJ, &[name], ObjKind::File, ROOT, at)
                        .unwrap();
                    live.insert(name, (id, Vec::new()));
                    0
                }
            };
            hits[actual] += 1;
            p.commit(at).unwrap();
            deletion::drain(&mut p, 128);
            if i % 12 == 0 {
                p = reopen(p);
                clean(&mut p, "mixed");
            }
            verify(&mut p, v, &live, &cuts);
        }
        std::println!("seed={seed} distribution {hits:?}");
        assert!(hits.iter().all(|n| *n > 0), "{seed}: {hits:?}");
        if !cuts.is_empty() {
            assert_eq!(p.prepare_home(v, ROOT.uid, 100 * S), Err(Error::Busy));
        }
        for m in &mut cuts {
            if m.held {
                p.set_snapshot_hold(m.id, held_tokens[&m.id.number], false, 101 * S)
                    .unwrap();
                m.held = false;
            }
        }
        // Rotate past old in-progress drains. Retain all visible manual and
        // automatic points, even ones that only refer to a now-deleted file.
        for j in 1..=crate::ring::RING_SLOTS as u64 {
            p.commit((101 + j * 40) * S).unwrap();
        }
        let name = cuts
            .iter()
            .flat_map(|m| m.data.keys())
            .copied()
            .next()
            .or_else(|| live.keys().next().copied())
            .unwrap_or(b'a');
        let path = format!("{}", char::from(name));
        for pass in 0..2u8 {
            if pass == 1 || live.is_empty() && cuts.iter().all(|m| m.data.is_empty()) {
                let obj = p
                    .create(v, ROOT_OBJ, &[name], ObjKind::File, ROOT, 3100 * S)
                    .unwrap();
                let mut bytes = vec![0; BLOCK + 1];
                rng.fill(&mut bytes);
                p.write(v, obj, 0, &bytes, 3100 * S).unwrap();
                live.insert(name, (obj, bytes));
            }
            cuts.push(Cut {
                id: save(&mut p, v, 97 + pass),
                held: false,
                automatic: false,
                data: live.clone(),
            });
            verify(&mut p, v, &live, &cuts);
            let r = p.review_purge("home/test", &path).unwrap();
            assert_eq!(r.live, live.remove(&name).is_some());
            let mut op = [44 + pass; 16];
            op[..8].copy_from_slice(&p.last_commit().to_le_bytes());
            let expected = cuts.iter().filter(|c| c.data.contains_key(&name)).count();
            assert_eq!(r.points.len(), expected);
            p.purge_authorized(crate::purge::Authorized {
                volume: "home/test",
                path: &path,
                review: &r,
                actor: 501,
                op,
                request_hash: [42 + pass; 32],
                now: 3200 * S,
            })
            .unwrap();
            p = reopen(p);
            for (prev, point) in cuts.iter_mut().zip(p.snapshots(v).unwrap()) {
                if prev.data.remove(&name).is_some() {
                    assert_ne!(point.id.guid, prev.id.guid);
                    assert_eq!(point.id.number, prev.id.number);
                    assert_eq!(p.purge_trace(point.id), Some((1, 501, 3200 * S, op)));
                    prev.id = point.id;
                } else {
                    assert_eq!(prev.id, point.id);
                }
            }
            clean(&mut p, "mixed purge");
            verify(&mut p, v, &live, &cuts);
            let mut disk = p.into_disk();
            let reached = verify_with_history(&mut disk);
            p = Pool::open(disk, Mode::ReadWrite).unwrap();
            allocation_matches(&p, &reached, "mixed purge");
        }
        for m in cuts {
            p.remove_snapshot(m.id, 501, [200 + m.id.number as u8; 16], 102 * S)
                .unwrap();
            deletion::drain(&mut p, 128);
        }
        p.prepare_home(v, ROOT.uid, 103 * S).unwrap();
        p = reopen(p);
        let ticket = p.pending_homes().unwrap().remove(0);
        p.resolve_home(&ticket, true, 104 * S).unwrap();
        deletion::drain(&mut p, 128);
        let mut disk = p.into_disk();
        let reached = verify_with_history(&mut disk);
        let mut p = Pool::open(disk, Mode::ReadWrite).unwrap();
        assert_eq!(p.volume("home/test").unwrap(), None);
        allocation_matches(&p, &reached, "removed home");
        let mut got = [0; 64];
        p.read(control, marker, 0, &mut got).unwrap();
        assert_eq!(got, sentinel);
        clean(&mut p, "mixed final");
    }
}

#[test]
fn writable_open_cost() {
    for points in [0, 12] {
        let mut p = fresh();
        let (v, f) = add(&mut p, 1, VolumeKind::File);
        p.write(v, f, 0, &[7; BLOCK], S).unwrap();
        p.commit(S).unwrap();
        for i in 0..points {
            save(&mut p, v, 10 + i);
            p.write(v, f, 0, &[i; BLOCK], S).unwrap();
            p.commit(S).unwrap();
        }
        let mut disk = p.into_disk();
        let mut times = Vec::new();
        let mut reads = 0;
        for _ in 0..11 {
            disk.start_trace();
            let start = std::time::Instant::now();
            let pool = Pool::open(&mut disk, Mode::ReadWrite).unwrap();
            times.push(start.elapsed());
            drop(pool);
            let offsets = disk.take_read_offsets();
            // The ring is read once per mount, even with multiple roots.
            assert_eq!(offsets.iter().filter(|&&off| off == PAGE).count(), 1);
            reads = offsets.len();
            assert!(disk.take_trace().is_empty());
        }
        times.sort();
        std::println!("points={points} reads={reads} median={:?}", times[5]);
    }
}
