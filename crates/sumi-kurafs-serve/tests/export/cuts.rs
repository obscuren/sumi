//! Power cuts at every write of an export, staging and publication alike (K-E2).
//!
//! The export runs once on a recording device, through [`Spy`], which notes when each final
//! name was published (the flush after its rename returned). Each prefix of the operations is
//! then a cut, with every unflushed write kept, none, or a random half. For each cut:
//!
//! - the oracle finds only what a FAT checker repairs (K-E1);
//! - a volume whose FAT copies disagree is refused, to write and to check alike, with the
//!   re-export message (owner ruling 2026-12-19);
//! - a dirty volume whose copies agree is refused for writing ([`OpenRefusal::NeedsCheck`])
//!   and validated read-only ([`export::check`] through `open_to_check`), writing nothing; a
//!   volume that is not dirty opens and [`export::prepare`] validates it;
//! - that restart validation counts every file published before the cut (no published file
//!   lost), counts nothing whose bytes differ from what the source gave, and names each source
//!   file at most once;
//! - after a checker's repair (the test's [`repair`]) the volume opens clean, validates the
//!   same way, and resuming the job completes it with every file on the disk where its line
//!   says; any other file is one the run reports as left (never removed, since the job cannot
//!   prove it made it), never an unrecorded staging file; with nothing left, the names are the
//!   uncut run's.
//!
//! [`OpenRefusal::NeedsCheck`]: export::OpenRefusal::NeedsCheck

use std::collections::BTreeSet;

use super::*;
use export::{Outcome, Stop};
use fat::{Rng, cut_image};

struct Script {
    base: Vec<u8>,
    ops: Vec<fat::Op>,
    /// Final path to the operation count from which it is published.
    published: BTreeMap<String, usize>,
    /// The uncut run's final files below `/Recovered` (records aside).
    files: BTreeMap<String, Vec<u8>>,
    job: Job,
    src: FakeSource,
}

fn script() -> Script {
    let mut base_dev = fresh();
    {
        let mut vol = sumi_fat::Volume::open(&mut base_dev).unwrap();
        let root = vol.root();
        let rec = vol.create_dir(root, "Recovered", fat::t0()).unwrap();
        fat::put(&mut vol, rec, "Readme.txt", b"an earlier file", 100);
        vol.close().unwrap();
    }
    let base = base_dev.data.clone();
    let mut damaged = FakeFile::new(pattern(50, 9000));
    damaged.unreadable = vec![1024..3072];
    let mut src = FakeSource::default();
    let plain: [(&str, usize); 6] = [
        ("readme.txt", 700),
        ("docs/a", 0),
        ("docs/b", 1500),
        ("Docs/c", 600),
        ("e", 2100),
        ("f", 333),
    ];
    let mut sels = Vec::new();
    for (i, (p, n)) in plain.iter().enumerate() {
        let obj = 10 + i as u64;
        src.files.insert(obj, FakeFile::new(pattern(obj, *n)));
        sels.push(sel(p, obj, *n as u64));
    }
    src.files.insert(30, damaged);
    sels.insert(3, sel("photo.jpg", 30, 9000));
    let mut j = job(sels);
    j.options.best_effort = true;
    j.options.batch_files = 2;

    let (mut dev, log) = MemDevice::recording(base.clone());
    let published = Rc::new(RefCell::new(BTreeMap::new()));
    {
        let mut spy = Spy {
            log: log.clone(),
            published: published.clone(),
            ..Spy::new(open(&mut dev))
        };
        let p = export::prepare(&mut spy, &j).unwrap();
        let r = export::execute(&mut src.clone(), spy, &j, p);
        assert!(r.complete(), "{r:#?}");
    }
    let o = oracle(&dev);
    o.assert_clean();
    let files = files_below(&o, "/Recovered")
        .into_iter()
        .filter(|(k, _)| !is_record(k))
        .collect();
    let ops = log.borrow().clone();
    let published = published.borrow().clone();
    Script {
        base,
        ops,
        published,
        files,
        job: j,
        src,
    }
}

/// What one cut left, by the way recovery opens it.
#[derive(Default)]
struct Seen {
    mismatch: usize,
    dirty: usize,
    clean: usize,
    /// Resumed runs that left a file (half a pair, a short-name copy) and reported it.
    left: usize,
}

/// Restart validation's kept lines are truthful for this cut: each source at most once, each
/// counted file's bytes on the disk what the source gave, every name published durably before
/// the cut counted.
fn assert_truthful(
    s: &Script,
    cut: usize,
    kept: &[export::FileReport],
    on_disk: &BTreeMap<String, Vec<u8>>,
) {
    let last_flush = s.ops[..cut]
        .iter()
        .rposition(|o| matches!(o, fat::Op::Flush));
    let mut sources = BTreeSet::new();
    for k in kept {
        assert!(
            sources.insert(k.source.clone()),
            "cut {cut}: {:?} twice",
            k.source
        );
    }
    let path_in = |k: &export::FileReport, n: &str| {
        let mut p = String::from("/Recovered/");
        for c in &k.dir {
            p.push_str(c);
            p.push('/');
        }
        p + n
    };
    for k in kept {
        let (name, want) = match &k.outcome {
            Outcome::AlreadyExported => {
                let f = s.job.files.iter().find(|f| f.path == k.source).unwrap();
                (k.name.clone(), s.src.files[&f.file.obj.0].exported())
            }
            Outcome::AlreadyPartial { partial, .. } => {
                (partial.clone(), s.src.files[&30].exported())
            }
            o => panic!("cut {cut}: kept as {o:?}"),
        };
        let path = path_in(k, &name);
        assert_eq!(
            on_disk.get(&path),
            Some(&want),
            "cut {cut}: {path} counted but differs"
        );
    }
    // No published file lost.
    for (path, at) in &s.published {
        let durable = last_flush.is_some_and(|f| f + 1 >= *at);
        if !durable || path.ends_with(".damage.txt") {
            continue;
        }
        assert!(s.files.contains_key(path), "{path} not in the uncut run");
        let found = kept.iter().any(|k| {
            let n = match &k.outcome {
                Outcome::AlreadyPartial { partial, .. } => partial,
                _ => &k.name,
            };
            &path_in(k, n) == path
        });
        assert!(
            found,
            "cut {cut}: published {path} not counted after the restart"
        );
    }
}

fn check_cut(
    s: &Script,
    cut: usize,
    keep: &mut dyn FnMut() -> bool,
    resume: bool,
    seen: &mut Seen,
) {
    let img = cut_image(&s.base, &s.ops, cut, keep);
    let r = check(&img);
    assert!(r.damage().is_empty(), "cut {cut}: damage {:#?}", r.damage());
    let mut dev = MemDevice::new(img.to_vec());
    let differ = r
        .problems
        .iter()
        .any(|p| matches!(p, fat::Problem::FatCopiesDiffer(_)));
    let dirty = r.problems.contains(&fat::Problem::Dirty);
    use export::OpenRefusal as R;
    use sumi_fat::CheckReason as C;
    let writes = dev.writes;
    if differ {
        // Copies disagree: never opened, not even to check.
        seen.mismatch += 1;
        for e in [
            FatDestination::open(&mut dev, Rule::UTC).err(),
            FatDestination::open_to_check(&mut dev, Rule::UTC).err(),
        ] {
            assert_eq!(e, Some(R::ReExport(C::FatMismatch)), "cut {cut}");
        }
        assert_eq!(dev.writes, writes, "cut {cut}: a refusal wrote");
        return;
    }
    let on_disk = files_below(&r, "/Recovered");
    if dirty {
        seen.dirty += 1;
        match FatDestination::open(&mut dev, Rule::UTC) {
            Err(R::NeedsCheck(C::Dirty)) => {}
            Err(e) => panic!("cut {cut}: {e:?}"),
            Ok(_) => panic!("cut {cut}: a dirty disk opened for writing"),
        }
        // Read-only restart validation, before any checker.
        let mut d = FatDestination::open_to_check(&mut dev, Rule::UTC)
            .unwrap_or_else(|e| panic!("cut {cut}: {e:?}"));
        let c = export::check(&mut d, &s.job).unwrap_or_else(|e| panic!("cut {cut}: {e:?}"));
        assert_truthful(s, cut, &c.kept, &on_disk);
        // Even handed to `execute`, a volume opened to check is not written.
        let p = export::prepare(&mut d, &s.job).unwrap();
        let rep = export::execute(&mut s.src.clone(), d, &s.job, p);
        assert_eq!(rep.stopped, Some(Stop::ReadOnly), "cut {cut}");
        assert_eq!(dev.writes, writes, "cut {cut}: checking wrote");
        if !resume {
            return;
        }
        // A checker repairs it (whether recovery may then write to it is the owner's call).
        repair(&mut dev.data);
    } else {
        seen.clean += 1;
    }
    let fixed = check(&dev);
    assert!(
        fixed.damage().is_empty(),
        "cut {cut}: after repair {:#?}",
        fixed.damage()
    );
    let on_disk = files_below(&fixed, "/Recovered");
    let mut d = open(&mut dev);
    let p = export::prepare(&mut d, &s.job).unwrap_or_else(|e| panic!("cut {cut}: {e:?}"));
    assert_truthful(s, cut, &p.kept, &on_disk);
    if !resume {
        return;
    }
    let mut src = s.src.clone();
    src.reads = Rc::default();
    let rep = export::execute(&mut src, d, &s.job, p);
    assert!(rep.complete(), "cut {cut}: {rep:#?}");
    let o = check(&dev);
    // The test's repair leaves orphan long-name parts (a checker drops them); nothing else.
    let orphans = |r: &fat::Report| {
        r.problems
            .iter()
            .filter(|p| matches!(p, fat::Problem::OrphanLfn(_)))
            .count()
    };
    assert!(
        o.problems
            .iter()
            .all(|p| matches!(p, fat::Problem::OrphanLfn(_)))
            && orphans(&o) <= orphans(&fixed),
        "cut {cut}: {:#?}",
        o.problems
    );
    let after: BTreeMap<String, Vec<u8>> = files_below(&o, "/Recovered")
        .into_iter()
        .filter(|(k, _)| !is_record(k))
        .collect();
    let path_in = |dir: &[String], n: &str| {
        let mut p = String::from("/Recovered/");
        for c in dir {
            p.push_str(c);
            p.push('/');
        }
        p + n
    };
    // Every file is on the disk where its line says, with the source's bytes.
    let mut accounted: BTreeSet<String> = BTreeSet::new();
    accounted.insert("/Recovered/Readme.txt".into());
    assert_eq!(
        after.get("/Recovered/Readme.txt").map(Vec::as_slice),
        Some(&b"an earlier file"[..])
    );
    for f in &rep.files {
        let sel = s.job.files.iter().find(|x| x.path == f.source).unwrap();
        let want = s.src.files[&sel.file.obj.0].exported();
        let (file, report) = match &f.outcome {
            Outcome::Exported | Outcome::AlreadyExported => (f.name.clone(), None),
            Outcome::Partial {
                partial, report, ..
            }
            | Outcome::AlreadyPartial {
                partial, report, ..
            } => (partial.clone(), Some(report.clone())),
            o => panic!("cut {cut}: {o:?}"),
        };
        let fp = path_in(&f.dir, &file);
        assert_eq!(after.get(&fp), Some(&want), "cut {cut}: {fp}");
        accounted.insert(fp);
        if let Some(r) = report {
            let rp = path_in(&f.dir, &r);
            assert!(after.contains_key(&rp), "cut {cut}: {rp}");
            accounted.insert(rp);
        }
    }
    // Anything else is a file the run left and reported, never one it made silently; a
    // staging file is always one a record identified, so none is left.
    for l in &rep.left {
        let lp = path_in(&l.dir, &l.name);
        assert!(
            after.contains_key(&lp) || is_record(&lp),
            "cut {cut}: left {lp} is not there"
        );
        assert!(
            !matches!(l.why, export::LeftReason::UnrecordedStaging),
            "cut {cut}: {l:?}"
        );
        accounted.insert(lp);
    }
    for k in after.keys() {
        assert!(
            accounted.contains(k),
            "cut {cut}: {k} unaccounted: {:#?}",
            rep.left
        );
    }
    // With no cut inside a publication the result is the uncut run's, file for file.
    if rep.left.is_empty() {
        assert_eq!(after, s.files, "cut {cut}");
    }
    seen.left += usize::from(!rep.left.is_empty());
}

#[test]
fn every_cut_of_an_export_keeps_published_files_and_a_truthful_restart() {
    let s = script();
    assert!(s.ops.len() > 150, "{}", s.ops.len());
    assert!(s.published.len() >= 8, "{:?}", s.published);
    let mut rng = Rng::new(7);
    let mut seen = Seen::default();
    for cut in 0..=s.ops.len() {
        check_cut(&s, cut, &mut || true, true, &mut seen);
        check_cut(&s, cut, &mut || false, true, &mut seen);
        check_cut(&s, cut, &mut || rng.chance(1, 2), cut % 4 == 0, &mut seen);
    }
    // Every way a cut leaves the disk was met, and some resumed runs left a file.
    eprintln!(
        "mismatch {} dirty {} clean {} left {}",
        seen.mismatch, seen.dirty, seen.clean, seen.left
    );
    assert!(seen.left > 0);
    assert!(
        seen.mismatch > 0 && seen.dirty > 0 && seen.clean > 0,
        "{} {} {}",
        seen.mismatch,
        seen.dirty,
        seen.clean
    );
}

/// Stage 7C uses stricter trust rules than the original cut campaign.
/// Stop on either side of the first rename of each file and its next
/// flush. Include a cut before any final name exists. Never repair a
/// dirty test image in order to give its records credit.
#[test]
fn recovery_checks_cuts_at_staging_and_publication_without_writes() {
    let s = script();
    let mut cuts = BTreeSet::new();
    let first = *s.published.values().min().unwrap();
    cuts.insert(first / 2);
    for &at in s.published.values() {
        cuts.insert(at - 1);
        cuts.insert(at);
        let flush = s.ops[at..]
            .iter()
            .position(|op| matches!(op, fat::Op::Flush))
            .unwrap();
        cuts.insert(at + flush + 1);
    }
    let mut dirty = 0;
    let mut credited = 0;
    for cut in cuts {
        let image = cut_image(&s.base, &s.ops, cut, &mut || true);
        let listing = check(&image);
        assert!(listing.damage().is_empty());
        let mut dev = MemDevice::new(image.to_vec());
        if listing
            .problems
            .iter()
            .any(|e| matches!(e, fat::Problem::FatCopiesDiffer(_)))
        {
            assert!(FatDestination::open_to_check(&mut dev, Rule::UTC).is_err());
        } else {
            if listing.problems.contains(&fat::Problem::Dirty) {
                dirty += 1;
            }
            let mut d = FatDestination::open_to_check(&mut dev, Rule::UTC).unwrap();
            let p = export::prepare_verified(&mut d, &s.job, &mut s.src.clone()).unwrap();
            let files = files_below(&listing, "/Recovered");
            assert_truthful(&s, cut, &p.kept, &files);
            credited += p.kept.len();
        }
        assert_eq!((dev.writes, dev.flushes), (0, 0));
    }
    assert!(dirty > 0 && credited > 0);
}
