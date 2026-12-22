//! Per-file behaviour: the happy path and resume, damage, names, space, errors, warnings.

use std::collections::BTreeSet;

use super::*;
use export::{Collisions, Outcome, Refusal, Stop};
use sumi_fat::Volume;

fn outcome<'a>(r: &'a Report, path: &str) -> &'a Outcome {
    let want: Vec<Vec<u8>> = path.split('/').map(|c| c.as_bytes().to_vec()).collect();
    &r.files
        .iter()
        .find(|f| f.source == want)
        .unwrap_or_else(|| panic!("{path} not in the report"))
        .outcome
}

fn line<'a>(r: &'a Report, path: &str) -> &'a export::FileReport {
    let want: Vec<Vec<u8>> = path.split('/').map(|c| c.as_bytes().to_vec()).collect();
    r.files.iter().find(|f| f.source == want).unwrap()
}

#[test]
fn verified_files_are_published_under_a_closed_record_and_a_rerun_exports_nothing_twice() {
    let files = [
        ("empty", vec![]),
        ("one", vec![7]),
        ("docs/a.txt", pattern(1, 700)),
        ("docs/sub/b.bin", pattern(2, 150_000)),
        ("docs/sub/c.bin", pattern(3, 4096)),
    ];
    let (mut src, sels) = world(&files);
    let mut dev = fresh();
    let mut j = job(sels);
    j.options.batch_files = 2;
    let r = export(&mut dev, &mut src, &j);
    assert!(r.complete(), "{r:#?}");
    assert!(r.files.iter().all(|f| f.outcome == Outcome::Exported));
    let o = oracle(&dev);
    o.assert_clean();
    let got = files_below(&o, "/Recovered");
    for (p, d) in &files {
        assert_eq!(got.get(&format!("/Recovered/{p}")), Some(d), "{p}");
    }
    let extra: Vec<_> = got
        .keys()
        .filter(|k| !k.contains('.') || is_staging(k))
        .collect();
    assert!(extra.iter().all(|k| !is_staging(k)), "{extra:?}");
    let records: Vec<_> = got.keys().filter(|k| is_record(k)).collect();
    assert_eq!(records.len(), 1, "{records:?}");
    assert!(records[0].ends_with(&format!("/{:08}.REC", r.record_generation)));
    assert_eq!(got.len(), files.len() + 1);

    // The same job again: every file validated on the disk, nothing written twice.
    let r2 = export(&mut dev, &mut src, &j);
    assert!(r2.complete());
    assert!(
        r2.files
            .iter()
            .all(|f| f.outcome == Outcome::AlreadyExported),
        "{r2:#?}"
    );
    assert_eq!(r2.files.len(), files.len());
    let o2 = oracle(&dev);
    o2.assert_clean();
    let got2 = files_below(&o2, "/Recovered");
    assert_eq!(got2.len(), files.len() + 1, "{:?}", got2.keys());
    assert!(r2.record_generation > r.record_generation);
}

#[test]
fn the_source_is_read_and_never_written() {
    // Every read is a salvage read through the trait; the scripted source counts them.
    let (mut src, sels) = world(&[("a", pattern(5, 200_000))]);
    let mut dev = fresh();
    let r = export(&mut dev, &mut src, &job(sels));
    assert!(r.complete());
    // 200 000 bytes in 64 KiB reads.
    assert_eq!(src.reads.borrow().get(&10), Some(&4));
}

#[test]
fn damage_is_left_out_by_default_and_best_effort_writes_a_partial_with_its_report() {
    let mut f = FakeFile::new(pattern(9, 20_000));
    f.unreadable = vec![4096..8192];
    f.holes = vec![12_288..16_384];
    f.data[12_288..16_384].fill(0);
    let mut src = FakeSource::default();
    src.files.insert(10, f.clone());
    src.files.insert(11, FakeFile::new(pattern(10, 300)));
    let sels = vec![sel("photo.jpg", 10, 20_000), sel("ok.txt", 11, 300)];

    let mut dev = fresh();
    let r = export(&mut dev, &mut src, &job(sels.clone()));
    match outcome(&r, "photo.jpg") {
        Outcome::Damaged(d) => {
            assert_eq!((d.len, d.unreadable, d.holes), (20_000, 4096, 4096));
        }
        o => panic!("{o:?}"),
    }
    assert_eq!(outcome(&r, "ok.txt"), &Outcome::Exported);
    assert!(!r.complete());
    let o = oracle(&dev);
    o.assert_clean();
    let got = files_below(&o, "/Recovered");
    assert!(got.keys().all(|k| !k.contains("photo")), "{:?}", got.keys());

    let mut dev = fresh();
    let mut j = job(sels);
    j.options.best_effort = true;
    let r = export(&mut dev, &mut src, &j);
    let (partial, report) = match outcome(&r, "photo.jpg") {
        Outcome::Partial {
            partial,
            report,
            damage,
        } => {
            assert_eq!(damage.unreadable, 4096);
            (partial.clone(), report.clone())
        }
        o => panic!("{o:?}"),
    };
    assert_eq!(partial, "photo.jpg.partial");
    assert_eq!(report, "photo.jpg.damage.txt");
    assert!(r.complete(), "a verified partial pair counts as recovered");
    let o = oracle(&dev);
    o.assert_clean();
    let got = files_below(&o, "/Recovered");
    assert!(
        !got.contains_key("/Recovered/photo.jpg"),
        "never under the original name"
    );
    assert_eq!(got["/Recovered/photo.jpg.partial"], f.exported());
    let text = String::from_utf8(got["/Recovered/photo.jpg.damage.txt"].clone()).unwrap();
    for want in [
        "Original length:  20000 bytes",
        "Unreadable ranges (substituted: zeros in the partial copy):\r\n  4096-8192\r\n",
        "Holes (zeros in the source too):\r\n  12288-16384\r\n",
        "Verified ranges (copied as read):\r\n  0-4096\r\n  8192-12288\r\n  16384-20000\r\n",
        "Partial copy:     photo.jpg.partial",
        "Source file:      /photo.jpg",
    ] {
        assert!(text.contains(want), "{want:?} missing in\n{text}");
    }
}

#[test]
fn a_whole_damaged_extent_is_marked_whole() {
    let mut f = FakeFile::new(pattern(4, 200_000));
    f.unreadable = vec![65_536..196_608];
    let mut src = FakeSource::default();
    src.files.insert(10, f);
    let mut dev = fresh();
    let mut j = job(vec![sel("big", 10, 200_000)]);
    j.options.best_effort = true;
    let r = export(&mut dev, &mut src, &j);
    assert!(
        matches!(outcome(&r, "big"), Outcome::Partial { .. }),
        "{r:#?}"
    );
    let got = files_below(&oracle(&dev), "/Recovered");
    let text = String::from_utf8(got["/Recovered/big.damage.txt"].clone()).unwrap();
    // One unit, listed once although three reads met it.
    assert_eq!(
        text.matches("65536-196608 (checksum mismatch, one checksum covers the whole extent)")
            .count(),
        1,
        "{text}"
    );
}

#[test]
fn collisions_and_case_get_numbered_names_and_a_mapping_report() {
    let mut dev = fresh();
    {
        let mut vol = Volume::open(&mut dev).unwrap();
        let root = vol.root();
        let rec = vol.create_dir(root, "Recovered", fat::t0()).unwrap();
        fat::put(&mut vol, rec, "Readme.txt", b"theirs", 100);
        let photos = vol.create_dir(rec, "Photos", fat::t0()).unwrap();
        fat::put(&mut vol, photos, "p.jpg", b"their photo", 100);
        vol.close().unwrap();
    }
    let files = [
        ("readme.txt", pattern(1, 10)),
        ("README.TXT", pattern(2, 20)),
        ("a:b?.txt", pattern(3, 30)),
        ("Docs/x", pattern(4, 40)),
        ("docs/y", pattern(5, 50)),
        ("Photos/p.jpg", pattern(6, 60)),
        ("Photos/q.jpg", pattern(7, 70)),
    ];
    let (mut src, sels) = world(&files);
    let r = export(&mut dev, &mut src, &job(sels.clone()));
    assert!(r.complete(), "{r:#?}");
    let o = oracle(&dev);
    o.assert_clean();
    let got = files_below(&o, "/Recovered");
    let expect = [
        ("/Recovered/Readme.txt", b"theirs".to_vec()),
        ("/Recovered/Photos/p.jpg", b"their photo".to_vec()),
        ("/Recovered/readme (2).txt", files[0].1.clone()),
        ("/Recovered/README (3).TXT", files[1].1.clone()),
        ("/Recovered/a_b_.txt", files[2].1.clone()),
        ("/Recovered/Docs/x", files[3].1.clone()),
        ("/Recovered/docs (2)/y", files[4].1.clone()),
        ("/Recovered/Photos/p (2).jpg", files[5].1.clone()),
        ("/Recovered/Photos/q.jpg", files[6].1.clone()),
    ];
    for (p, d) in &expect {
        assert_eq!(got.get(*p), Some(d), "{p} in {:?}", got.keys());
    }
    // The mapping report names every changed path, and only those.
    let mapped: Vec<String> = r
        .mapping()
        .map(|f| {
            let mut p = f.dir.join("/");
            if !p.is_empty() {
                p.push('/');
            }
            p + &f.name
        })
        .collect();
    assert_eq!(
        mapped,
        [
            "readme (2).txt",
            "README (3).TXT",
            "a_b_.txt",
            "docs (2)/y",
            "Photos/p (2).jpg"
        ]
    );
    assert_eq!(
        line(&r, "a:b?.txt").name_changes,
        sumi_fat::name::change::CHARACTER
    );
    assert!(!line(&r, "a:b?.txt").renamed);
    assert!(line(&r, "docs/y").renamed);
    assert!(
        !line(&r, "Photos/q.jpg").renamed,
        "merged into the existing directory"
    );

    // Skipping collisions instead: nothing renamed, the colliding files refused.
    let mut dev2 = fresh();
    {
        let mut vol = Volume::open(&mut dev2).unwrap();
        let root = vol.root();
        let rec = vol.create_dir(root, "Recovered", fat::t0()).unwrap();
        fat::put(&mut vol, rec, "Readme.txt", b"theirs", 100);
        vol.close().unwrap();
    }
    let mut j = job(sels);
    j.options.collisions = Collisions::Skip;
    let r = export(&mut dev2, &mut src, &j);
    assert_eq!(
        outcome(&r, "readme.txt"),
        &Outcome::Refused(Refusal::Collision)
    );
    assert_eq!(
        outcome(&r, "README.TXT"),
        &Outcome::Refused(Refusal::Collision)
    );
    assert_eq!(outcome(&r, "docs/y"), &Outcome::Refused(Refusal::Collision));
    assert_eq!(outcome(&r, "Docs/x"), &Outcome::Exported);
    assert_eq!(r.mapping().count(), 1); // a_b_.txt
    let got = files_below(&oracle(&dev2), "/Recovered");
    assert_eq!(got["/Recovered/Readme.txt"], b"theirs");
}

#[test]
fn the_job_folders_name_is_never_taken_by_a_source_file() {
    let (mut src, sels) = world(&[
        (FOLDER, pattern(1, 10)),
        ("abababab.kex/inner", pattern(2, 10)),
    ]);
    let mut dev = fresh();
    let r = export(&mut dev, &mut src, &job(sels));
    assert!(r.complete(), "{r:#?}");
    assert!(r.files.iter().all(|f| f.renamed));
    let got = files_below(&oracle(&dev), "/Recovered");
    assert!(
        got.contains_key(&format!("/Recovered/_{FOLDER}")),
        "{:?}",
        got.keys()
    );
    assert_eq!(got[&format!("/Recovered/_{FOLDER}")], pattern(1, 10));
    assert_eq!(
        got.get("/Recovered/_abababab (2).kex/inner"),
        Some(&pattern(2, 10)),
        "{:?}",
        got.keys()
    );
    // The folder holds the record and nothing of the source.
    let mine: Vec<_> = got
        .keys()
        .filter(|k| k.contains(&format!("/{FOLDER}/")))
        .collect();
    assert_eq!(mine.len(), 1);
    assert!(is_record(mine[0]));
}

#[test]
fn too_large_and_no_space_are_refused_whole_and_the_job_goes_on() {
    let mut src = FakeSource::default();
    src.files.insert(
        10,
        FakeFile {
            never_read: true,
            ..Default::default()
        },
    );
    src.files.insert(
        11,
        FakeFile {
            never_read: true,
            ..Default::default()
        },
    );
    src.files.insert(12, FakeFile::new(pattern(3, 5000)));
    let sels = vec![
        sel("huge", 10, 5 << 30),
        sel("bigger than the disk", 11, 40 << 20),
        sel("small", 12, 5000),
    ];
    let mut dev = fresh();
    let mut d = open(&mut dev);
    let free = d.free_bytes();
    let p = export::prepare(&mut d, &job(sels.clone())).unwrap();
    assert_eq!(p.plan[0].refused, Some(Refusal::TooLarge));
    assert!(p.bytes > free, "the plan shows the shortfall");
    let r = export::execute(&mut src, d, &job(sels), p);
    assert_eq!(outcome(&r, "huge"), &Outcome::Refused(Refusal::TooLarge));
    assert_eq!(outcome(&r, "bigger than the disk"), &Outcome::NoSpace);
    assert_eq!(outcome(&r, "small"), &Outcome::Exported);
    assert_eq!(r.stopped, None);
    let o = oracle(&dev);
    o.assert_clean();
    let got = files_below(&o, "/Recovered");
    assert_eq!(got.len(), 2, "small and the record: {:?}", got.keys());
}

#[test]
fn a_full_disk_mid_job_refuses_files_whole_and_keeps_the_rest() {
    // Fill the disk so only some files fit.
    let mut dev = fresh();
    {
        let mut vol = Volume::open(&mut dev).unwrap();
        let root = vol.root();
        let free = vol.info().free_bytes();
        let filler = vec![1u8; (free - 600_000) as usize];
        fat::put(&mut vol, root, "filler", &filler, 1 << 20);
        vol.close().unwrap();
    }
    let files: Vec<(String, Vec<u8>)> = (0..8)
        .map(|i| (format!("f{i}"), pattern(i, 150_000)))
        .collect();
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(p, d)| (p.as_str(), d.clone())).collect();
    let (mut src, sels) = world(&refs);
    let r = export(&mut dev, &mut src, &job(sels));
    let exported = r
        .files
        .iter()
        .filter(|f| f.outcome == Outcome::Exported)
        .count();
    let nospace = r
        .files
        .iter()
        .filter(|f| f.outcome == Outcome::NoSpace)
        .count();
    assert!(exported >= 2 && nospace >= 1, "{r:#?}");
    assert_eq!(exported + nospace, 8);
    let o = oracle(&dev);
    o.assert_clean();
    let got = files_below(&o, "/Recovered");
    for f in r.files.iter().filter(|f| f.outcome == Outcome::Exported) {
        let i: usize = f.name[1..].parse().unwrap();
        assert_eq!(got[&format!("/Recovered/{}", f.name)], files[i].1);
    }
    assert!(got.keys().all(|k| !is_staging(k)));
}

#[test]
fn a_files_own_errors_do_not_stop_the_job() {
    let mut src = FakeSource::default();
    for (obj, fault) in [
        (10, Some(SourceFault::NotFound)),
        (11, Some(SourceFault::Metadata)),
        (12, None),
        (14, None),
    ] {
        let mut f = FakeFile::new(pattern(obj, 3000));
        f.fault = fault;
        src.files.insert(obj, f);
    }
    let mut short = FakeFile::new(pattern(13, 3000));
    short.shorter = Some(1000);
    src.files.insert(13, short);
    let sels = vec![
        sel("gone", 10, 3000),
        sel("bad inode", 11, 3000),
        sel("fine", 12, 3000),
        sel("shrunk", 13, 3000),
        sel("also fine", 14, 3000),
        sel("fine", 12, 3000),
        sel("", 12, 3000),
    ];
    let mut dev = fresh();
    let r = export(&mut dev, &mut src, &job(sels));
    assert_eq!(r.stopped, None, "{r:#?}");
    assert_eq!(
        outcome(&r, "gone"),
        &Outcome::SourceError(SourceFault::NotFound)
    );
    assert_eq!(
        outcome(&r, "bad inode"),
        &Outcome::SourceError(SourceFault::Metadata)
    );
    assert_eq!(
        outcome(&r, "shrunk"),
        &Outcome::SourceError(SourceFault::Changed)
    );
    assert_eq!(outcome(&r, "also fine"), &Outcome::Exported);
    let fine: Vec<_> = r
        .files
        .iter()
        .filter(|f| f.source == [b"fine".to_vec()])
        .collect();
    assert_eq!(fine[0].outcome, Outcome::Exported);
    assert_eq!(fine[1].outcome, Outcome::Refused(Refusal::Duplicate));
    assert!(
        r.files
            .iter()
            .any(|f| f.outcome == Outcome::Refused(Refusal::BadPath))
    );
    let o = oracle(&dev);
    o.assert_clean();
    assert_eq!(files_below(&o, "/Recovered").len(), 3);
}

#[test]
fn a_lost_source_stops_the_job_and_keeps_what_was_published() {
    let files: Vec<(String, Vec<u8>)> = (0..6)
        .map(|i| (format!("f{i}"), pattern(i, 1000)))
        .collect();
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(p, d)| (p.as_str(), d.clone())).collect();
    let (mut src, sels) = world(&refs);
    src.lost_after = Some(3);
    let mut dev = fresh();
    let mut j = job(sels);
    j.options.batch_files = 2;
    let r = export(&mut dev, &mut src, &j);
    assert_eq!(r.stopped, Some(Stop::SourceLost(SourceFault::Lost)));
    let outcomes: Vec<_> = r.files.iter().map(|f| f.outcome.clone()).collect();
    assert_eq!(outcomes[..2], [Outcome::Exported, Outcome::Exported]);
    assert!(
        outcomes[2..].iter().all(|o| *o == Outcome::NotAttempted),
        "{outcomes:?}"
    );
    // Closed cleanly; the third file was staged but never recorded or renamed.
    let o = oracle(&dev);
    o.assert_clean();
    let got = files_below(&o, "/Recovered");
    assert_eq!(got.len(), 3, "f0, f1 and the record: {:?}", got.keys());
    // A later run resumes: the two are kept, the rest exported.
    src.lost_after = None;
    let r = export(&mut dev, &mut src, &j);
    assert!(r.complete(), "{r:#?}");
    assert_eq!(
        r.files
            .iter()
            .filter(|f| f.outcome == Outcome::AlreadyExported)
            .count(),
        2
    );
    let got = files_below(&oracle(&dev), "/Recovered");
    assert_eq!(
        got.keys()
            .filter(|k| !is_record(k) && !is_staging(k))
            .count(),
        6
    );
    assert!(got.keys().all(|k| !is_staging(k)));
}

#[test]
fn a_lost_destination_stops_the_job_and_the_disk_is_checked_or_exported_again() {
    let files: Vec<(String, Vec<u8>)> = (0..6)
        .map(|i| (format!("f{i}"), pattern(i, 3000)))
        .collect();
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(p, d)| (p.as_str(), d.clone())).collect();
    let (mut checked, mut refused) = (0, 0);
    // The disk fails at one write after another: some leave the FAT copies equal, some not.
    for at in (40..200).step_by(5) {
        let (mut src, sels) = world(&refs);
        let mut dev = fresh();
        let faults = dev.faults.clone();
        let mut j = job(sels);
        j.options.batch_files = 2;
        let mut d = open(&mut dev);
        let p = export::prepare(&mut d, &j).unwrap();
        faults.write_at.set(Some(at));
        let r = export::execute(&mut src, d, &j, p);
        if r.stopped.is_none() {
            break; // the job needed fewer writes
        }
        assert!(
            matches!(
                r.stopped,
                Some(Stop::DestinationLost(_) | Stop::CloseFailed(_))
            ),
            "{at}: {r:#?}"
        );
        assert!(!r.complete());
        if at == 40 {
            assert!(r.files.iter().any(|f| f.outcome == Outcome::NotAttempted));
        }
        // Not closed (or a failed close): a dirty volume is not written again.
        oracle(&dev).assert_repairable();
        faults.write_at.set(None);
        let writes = dev.writes;
        let c = match FatDestination::open(&mut dev, Rule::UTC) {
            Err(e @ export::OpenRefusal::ReExport(sumi_fat::CheckReason::FatMismatch)) => {
                assert!(e.message().contains("export again"));
                refused += 1;
                continue;
            }
            Err(e @ export::OpenRefusal::NeedsCheck(sumi_fat::CheckReason::Dirty)) => {
                assert!(e.message().contains("export again"));
                assert!(e.message().contains("checked"));
                // What was published before the loss still validates, read-only.
                checked += 1;
                let mut d = FatDestination::open_to_check(&mut dev, Rule::UTC).unwrap();
                export::check(&mut d, &j).unwrap()
            }
            Err(e) => panic!("{at}: {e:?}"),
            // The close failed after the clean mark was written.
            Ok(mut d) => export::check(&mut d, &j).unwrap(),
        };
        let with = |o: &[Outcome]| -> BTreeSet<Vec<Vec<u8>>> {
            r.files
                .iter()
                .filter(|f| o.contains(&f.outcome))
                .map(|f| f.source.clone())
                .collect()
        };
        let kept: BTreeSet<_> = c.kept.iter().map(|f| f.source.clone()).collect();
        // Every file reported exported validates; a file whose rename was not confirmed may
        // or may not have reached the disk; nothing else counts.
        assert!(
            with(&[Outcome::Exported]).is_subset(&kept),
            "{at}: {kept:?}"
        );
        assert!(
            kept.is_subset(&with(&[Outcome::Exported, Outcome::Unconfirmed])),
            "{at}: {kept:?}"
        );
        // A closed record survives only a loss after it was durable: every file is in it.
        assert!(!c.closed || kept.len() == files.len(), "{at}: {c:?}");
        assert_eq!(dev.writes, writes, "{at}: checking wrote");
    }
    assert!(checked > 0 && refused > 0, "{checked} {refused}");
}

#[test]
fn a_failed_close_is_reported() {
    let (mut src, sels) = world(&[("a", pattern(1, 100))]);
    let mut dev = fresh();
    let log = Rc::new(RefCell::new(Vec::new()));
    let j = job(sels);
    let mut spy = Spy {
        log,
        fail_close: Some(export::DestFault::Lost),
        ..Spy::new(open(&mut dev))
    };
    let p = export::prepare(&mut spy, &j).unwrap();
    let r = export::execute(&mut src, spy, &j, p);
    assert_eq!(r.stopped, Some(Stop::CloseFailed(export::DestFault::Lost)));
    assert_eq!(
        r.files[0].outcome,
        Outcome::Exported,
        "what was published stays reported"
    );
    assert!(!r.complete());
}

#[test]
fn a_failed_flush_stops_the_job() {
    let (mut src, sels) = world(&[("a", pattern(1, 100))]);
    let mut dev = fresh();
    let faults = dev.faults.clone();
    let j = job(sels);
    let mut d = open(&mut dev);
    let p = export::prepare(&mut d, &j).unwrap();
    // Every flush fails: the first batch's flush already stops the job.
    faults.flush.set(true);
    let r = export::execute(&mut src, d, &j, p);
    assert!(
        matches!(r.stopped, Some(Stop::DestinationLost(_))),
        "{r:#?}"
    );
    assert_eq!(r.files[0].outcome, Outcome::NotAttempted);
}

#[test]
fn the_private_data_warning_counts_private_and_foreign_files() {
    let mut a = sel("a", 10, 10);
    a.private = true;
    let mut b = sel("b", 11, 10);
    b.uid = 1001;
    let c = sel("c", 12, 10);
    let mut dev = fresh();
    let mut d = open(&mut dev);
    let p = export::prepare(&mut d, &job(vec![a, b, c.clone()])).unwrap();
    let w = p.warnings;
    assert!(w.unprotected && w.coarse_times);
    assert_eq!((w.private_files, w.other_owners), (1, 1));
    assert!(w.private_data());
    let t = w.text();
    assert!(t.contains("anyone who has it can read"), "{t}");
    assert!(t.contains("1 of the files are private"), "{t}");
    assert!(t.contains("1 of the files belong to other accounts"), "{t}");
    assert!(t.contains("two-second steps"), "{t}");
    let p = export::prepare(&mut d, &job(vec![c])).unwrap();
    assert!(p.warnings.unprotected && !p.warnings.private_data());
    // The report carries the same flags.
    let (mut src, sels) = world(&[("x", vec![1])]);
    let mut s2 = sels[0].clone();
    s2.private = true;
    let r = export(&mut dev, &mut src, &job(vec![s2]));
    assert_eq!(r.warnings.private_files, 1);
}

#[test]
fn a_record_of_the_same_job_from_another_source_is_refused() {
    let (mut src, sels) = world(&[("a", vec![1, 2, 3])]);
    let mut dev = fresh();
    let r = export(&mut dev, &mut src, &job(sels.clone()));
    assert!(r.complete());
    let mut j = job(sels);
    j.source.commit += 1;
    let mut d = open(&mut dev);
    assert_eq!(
        export::prepare(&mut d, &j).err(),
        Some(Stop::RecordForOtherSource)
    );
}

#[test]
fn a_target_that_is_a_file_is_refused() {
    let mut dev = fresh();
    {
        let mut vol = Volume::open(&mut dev).unwrap();
        let root = vol.root();
        fat::put(&mut vol, root, "Recovered", b"x", 10);
        vol.close().unwrap();
    }
    let mut d = open(&mut dev);
    assert_eq!(
        export::prepare(&mut d, &job(vec![])).err(),
        Some(Stop::BadTarget)
    );
    let mut j = job(vec![]);
    j.target = vec!["a:b".into()];
    assert_eq!(export::prepare(&mut d, &j).err(), Some(Stop::BadTarget));
}

#[test]
fn a_changed_or_missing_published_file_is_exported_again() {
    let (mut src, sels) = world(&[("a", pattern(1, 900)), ("b", pattern(2, 900))]);
    let mut dev = fresh();
    let j = job(sels);
    assert!(export(&mut dev, &mut src, &j).complete());
    {
        let mut vol = Volume::open(&mut dev).unwrap();
        let root = vol.root();
        let rec = vol.open_dir(root, "Recovered").unwrap();
        vol.remove_file(rec, "a").unwrap();
        vol.remove_file(rec, "b").unwrap();
        fat::put(&mut vol, rec, "b", &pattern(3, 900), 100); // same length, other bytes
        vol.close().unwrap();
    }
    let mut d = open(&mut dev);
    let p = export::prepare(&mut d, &j).unwrap();
    assert!(p.kept.is_empty());
    assert_eq!(p.lost.len(), 2);
    let r = export::execute(&mut src, d, &j, p);
    assert!(r.complete(), "{r:#?}");
    let got = files_below(&oracle(&dev), "/Recovered");
    assert_eq!(got["/Recovered/a"], pattern(1, 900));
    assert_eq!(got["/Recovered/b"], pattern(3, 900), "theirs is kept");
    assert_eq!(got["/Recovered/b (2)"], pattern(2, 900));
}

#[test]
fn a_copy_that_reads_back_wrong_is_not_published_and_the_job_goes_on() {
    let (mut src, sels) = world(&[("bad", pattern(1, 5000)), ("good", pattern(2, 5000))]);
    let mut dev = fresh();
    let j = job(sels);
    let mut spy = Spy::new(open(&mut dev));
    spy.flip = 1;
    let p = export::prepare(&mut spy, &j).unwrap();
    let r = export::execute(&mut src, spy, &j, p);
    assert_eq!(r.stopped, None, "{r:#?}");
    assert_eq!(*outcome(&r, "bad"), Outcome::VerifyFailed);
    assert_eq!(*outcome(&r, "good"), Outcome::Exported);
    let o = oracle(&dev);
    o.assert_clean();
    let got = files_below(&o, "/Recovered");
    assert!(!got.contains_key("/Recovered/bad"), "{:?}", got.keys());
    assert_eq!(got["/Recovered/good"], pattern(2, 5000));
    assert!(
        !got.keys().any(|k| is_staging(k)),
        "the bad copy is removed"
    );
    // A restart counts only the good file.
    let mut d = open(&mut dev);
    let c = export::check(&mut d, &j).unwrap();
    assert_eq!(c.kept.len(), 1);
    assert_eq!(c.kept[0].name, "good");
}

#[test]
fn a_job_folder_holding_another_jobs_record_is_refused() {
    let (mut src, sels) = world(&[("a", pattern(1, 100))]);
    let mut dev = fresh();
    let j = job(sels.clone());
    assert!(export(&mut dev, &mut src, &j).complete());
    // Another job whose id starts with the same four bytes, same target.
    let mut other = job(sels);
    other.id[15] ^= 1;
    let mut d = open(&mut dev);
    assert_eq!(
        export::prepare(&mut d, &other).err(),
        Some(Stop::FolderOfAnotherJob)
    );
}

#[test]
fn a_record_that_does_not_check_out_counts_nothing() {
    let (mut src, sels) = world(&[("a", pattern(1, 100)), ("b", pattern(2, 100))]);
    let mut dev = fresh();
    let j = job(sels);
    assert!(export(&mut dev, &mut src, &j).complete());
    let mut d = open(&mut dev);
    assert_eq!(export::check(&mut d, &j).unwrap().kept.len(), 2);
    drop(d);
    // One byte of the record's body changes on the disk (its length stays); older
    // generations' bytes in free clusters change too, which nothing reads.
    let at: Vec<usize> = dev
        .data
        .windows(8)
        .enumerate()
        .filter(|(_, w)| *w == b"SUMIEXPR")
        .map(|(i, _)| i)
        .collect();
    assert!(!at.is_empty(), "the record on the disk");
    for i in at {
        dev.data[i + 40] ^= 1;
    }
    let mut d = open(&mut dev);
    let c = export::check(&mut d, &j).unwrap();
    assert_eq!(
        c.record_generation, None,
        "a record whose digest fails is not read"
    );
    assert!(c.kept.is_empty());
    // A rerun counts nothing as exported and never overwrites: the copies get new names.
    let p = export::prepare(&mut d, &j).unwrap();
    assert!(p.kept.is_empty());
    assert!(p.plan.iter().all(|f| f.renamed && f.refused.is_none()));
}

#[test]
fn names_taken_after_the_plan_are_still_never_overwritten() {
    let (mut src, sels) = world(&[("a", pattern(1, 100))]);
    let mut dev = fresh();
    let j = job(sels);
    let mut d = open(&mut dev);
    let root = d.root();
    let rec = d.create_dir(root, "Recovered", NOW).unwrap();
    let p = export::prepare(&mut d, &j).unwrap();
    assert_eq!(p.plan[0].name, "a");
    // Someone else takes the planned name and the first numbered one before the run.
    for (n, body) in [("A", b"theirs".as_slice()), ("a (2)", b"theirs too")] {
        let new = export::NewFile {
            mtime_ns: NOW,
            owner: None,
        };
        let mut w = d.create(rec, n, new).unwrap();
        d.write(&mut w, body).unwrap();
        d.finish(w).unwrap();
    }
    d.flush().unwrap();
    let r = export::execute(&mut src, d, &j, p);
    assert!(r.complete(), "{r:#?}");
    assert_eq!(r.files[0].name, "a (3)");
    assert!(r.files[0].renamed);
    let got = files_below(&oracle(&dev), "/Recovered");
    assert_eq!(got["/Recovered/A"], b"theirs");
    assert_eq!(got["/Recovered/a (2)"], b"theirs too");
    assert_eq!(got["/Recovered/a (3)"], pattern(1, 100));
}

/// Marks deleted the long-name slots of the entry whose long name starts with `first5` (five
/// ASCII characters), leaving its short entry: what a checker does with long-name entries it
/// does not trust.
fn drop_long_name(img: &mut [u8], first5: &str) {
    let want: Vec<u8> = first5.bytes().flat_map(|b| [b, 0]).collect();
    let mut hit = None;
    for o in (0..img.len() - 32).step_by(32) {
        if img[o + 11] == 0x0F
            && img[o] & 0x3F == 1
            && img[o] != 0xE5
            && img[o + 1..o + 11] == want[..]
        {
            hit = Some(o);
        }
    }
    let mut o = hit.expect("the long name on the disk");
    loop {
        let seq = img[o];
        img[o] = 0xE5;
        if seq & 0x40 != 0 || o < 32 || img[o - 32 + 11] != 0x0F {
            break;
        }
        o -= 32;
    }
}

#[test]
fn a_copy_left_under_its_short_name_alone_is_left_and_reported() {
    let (mut src, sels) = world(&[("longname-file.txt", pattern(1, 3000))]);
    let mut dev = fresh();
    let j = job(sels);
    assert!(export(&mut dev, &mut src, &j).complete());
    // A cut inside the rename and a checker leave only the short entry.
    drop_long_name(&mut dev.data, "longn");
    let before = files_below(&oracle(&dev), "/Recovered");
    let short: Vec<_> = before.keys().filter(|k| k.contains('~')).cloned().collect();
    assert_eq!(short.len(), 1, "{:?}", before.keys());
    let short_name = short[0].rsplit('/').next().unwrap().to_string();
    let r = export(&mut dev, &mut src, &j);
    assert!(r.complete(), "{r:#?}");
    assert_eq!(r.files[0].outcome, Outcome::Exported);
    assert_eq!(r.files[0].name, "longname-file.txt");
    assert_eq!(
        r.left,
        [export::Left {
            dir: vec![],
            name: short_name.clone(),
            why: export::LeftReason::MaybeEarlierCopy {
                of: "longname-file.txt".into()
            },
        }]
    );
    assert_eq!(
        r.left[0].text(),
        format!(
            "A copy that may be from an earlier run of longname-file.txt was left as {short_name}."
        )
    );
    let o = oracle(&dev);
    o.assert_clean();
    let got = files_below(&o, "/Recovered");
    assert_eq!(got["/Recovered/longname-file.txt"], pattern(1, 3000));
    assert_eq!(got.get(&short[0]), Some(&pattern(1, 3000)), "never removed");
}

#[test]
fn recovery_refuses_an_oversized_destination_listing_instead_of_planning_a_prefix() {
    let mut dev = fresh();
    let mut vol = Volume::open(&mut dev).unwrap();
    let target = vol.create_dir(vol.root(), "Recovered", fat::t0()).unwrap();
    for i in 0..16_385 {
        let w = vol
            .create_file(target, &format!("{i:X}"), fat::t0())
            .unwrap();
        vol.finish(w).unwrap();
    }
    vol.close().unwrap();
    let writes = dev.writes;
    let (mut src, files) = world(&[("a", vec![7])]);
    let j = job(files);
    let mut d = open(&mut dev);
    let refused = export::prepare_verified(&mut d, &j, &mut src).err();
    assert_eq!(refused, Some(Stop::DestinationTooLarge));
    assert_eq!(export::prepare_review(&mut d, &j).err(), refused);
    // The limit belongs to service planning. Direct 6K engine users
    // can still open and list the same clean, structurally valid disk.
    assert!(!d.damaged());
    assert!(export::prepare(&mut d, &j).is_ok());
    drop(d);
    assert_eq!(dev.writes, writes);
}

#[test]
fn bounded_planning_counts_short_entries_across_many_directories() {
    let mut dev = fresh();
    let mut vol = Volume::open(&mut dev).unwrap();
    let target = vol.create_dir(vol.root(), "Recovered", fat::t0()).unwrap();
    for (sub, count) in [("ONE", 16_384), ("TWO", 16_383)] {
        let d = vol.create_dir(target, sub, fat::t0()).unwrap();
        for i in 0..count {
            let w = vol.create_file(d, &format!("{i:X}"), fat::t0()).unwrap();
            vol.finish(w).unwrap();
        }
    }
    vol.close().unwrap();
    let writes = dev.writes;
    let (mut src, files) = world(&[("ONE/new", vec![7]), ("TWO/new", vec![8])]);
    let mut d = open(&mut dev);
    // Exactly 16,384 entries in one folder are permitted. With the
    // two parent entries, the full plan would visit 32,769 entries.
    let first = job(files[..1].to_vec());
    assert!(export::prepare_verified(&mut d, &first, &mut src).is_ok());
    assert_eq!(
        export::prepare_verified(&mut d, &job(files), &mut src).err(),
        Some(Stop::DestinationTooLarge)
    );
    drop(d);
    assert_eq!(dev.writes, writes);
}

#[test]
fn bounded_planning_charges_names_across_directories_and_never_uses_a_prefix() {
    let mut dev = fresh();
    let mut vol = Volume::open(&mut dev).unwrap();
    let target = vol.create_dir(vol.root(), "Recovered", fat::t0()).unwrap();
    // Each directory fits separately. Every long name also needs a
    // short alias. Together the names exhaust the 2 MiB path budget
    // well before reaching either directory's entry limit.
    for sub in ["one", "two"] {
        let d = vol.create_dir(target, sub, fat::t0()).unwrap();
        for i in 0..2000 {
            let name = format!("{i:05}{}", "界".repeat(155));
            let w = vol.create_file(d, &name, fat::t0()).unwrap();
            vol.finish(w).unwrap();
        }
    }
    vol.close().unwrap();
    let writes = dev.writes;
    let (mut src, files) = world(&[("one/a", vec![7]), ("two/b", vec![8])]);
    let mut d = open(&mut dev);
    for file in &files {
        let j = job(vec![file.clone()]);
        assert!(export::prepare_verified(&mut d, &j, &mut src).is_ok());
    }
    let j = job(files);
    assert_eq!(
        export::prepare_verified(&mut d, &j, &mut src).err(),
        Some(Stop::DestinationTooLarge)
    );
    assert_eq!(
        export::prepare_review(&mut d, &j).err(),
        Some(Stop::DestinationTooLarge)
    );
    assert!(!d.damaged());
    drop(d);
    assert_eq!(dev.writes, writes);
}

#[test]
fn recovery_cannot_credit_a_file_through_an_alias_of_its_parent() {
    let mut dev = fresh();
    let mut vol = Volume::open(&mut dev).unwrap();
    let target = vol.create_dir(vol.root(), "Recovered", fat::t0()).unwrap();
    let long = "A long directory name";
    vol.create_dir(target, long, fat::t0()).unwrap();
    let alias = vol.lookup(target, long).unwrap().unwrap().short_name();
    vol.close().unwrap();
    let (mut src, files) = world(&[(&format!("{alias}/a"), vec![7])]);
    let j = job(files);
    // The earlier planner allows merging through the alias. That
    // spelling cannot serve as evidence of a separate directory.
    let first = export(&mut dev, &mut src, &j);
    assert_eq!(first.files[0].dir, [alias]);
    let mut d = open(&mut dev);
    let p = export::prepare_verified(&mut d, &j, &mut src).unwrap();
    assert!(p.kept.is_empty());
    assert_eq!(p.plan.len(), 1);
    assert!(p.plan[0].renamed);
}

#[test]
fn recovery_reuses_a_verified_numbered_copy_without_writing_another_record() {
    let (mut src, files) = world(&[("docs/a.txt", vec![7])]);
    let j = job(files);
    let mut dev = fresh();
    plant(&mut dev, &["Recovered", "docs"], "a.txt", b"unrelated");
    let first = export(&mut dev, &mut src, &j);
    assert_eq!(first.files[0].name, "a (2).txt");
    let mut d = open(&mut dev);
    let p = export::prepare_verified(&mut d, &j, &mut src).unwrap();
    assert_eq!(p.kept.len(), 1);
    let again = export::execute(&mut src, d, &j, p);
    assert_eq!(again.record_generation, first.record_generation);
    assert_eq!(again.files[0].outcome, Outcome::AlreadyExported);
    let got = files_below(&oracle(&dev), "/Recovered");
    assert_eq!(got.len(), 3);
    assert_eq!(got["/Recovered/docs/a.txt"], b"unrelated");

    // Even a matching job field can't import paths from another selection.
    let mut changed = j.clone();
    changed.files[0].path[0] = b"private".to_vec();
    let mut d = open(&mut dev);
    let p = export::prepare_verified(&mut d, &changed, &mut src).unwrap();
    assert_eq!(p.record_generation(), None);
    assert!(p.kept.is_empty());
    assert_eq!(p.plan[0].dir, ["private"]);
}

#[test]
fn recovery_resume_requires_the_authorized_source_to_match() {
    let (mut src, sels) = world(&[("a", pattern(1, 200)), ("b", pattern(2, 300))]);
    let mut dev = fresh();
    let j = job(sels);
    assert!(export(&mut dev, &mut src, &j).complete());
    // The disk's record still matches every byte on that disk. Only a
    // comparison to the requested source reveals the false credit.
    src.files.get_mut(&10).unwrap().data[0] ^= 1;
    let mut d = open(&mut dev);
    let p = export::prepare_verified(&mut d, &j, &mut src).unwrap();
    assert_eq!(p.kept.len(), 1);
    assert_eq!(p.kept[0].source, j.files[1].path);
    assert_eq!(p.lost.len(), 1);
    assert_eq!(p.plan.len(), 1);
    assert!(p.plan[0].renamed);
    let r = export::execute(&mut src, d, &j, p);
    assert!(r.complete());
    let files = files_below(&oracle(&dev), "/Recovered");
    assert_eq!(files["/Recovered/a"], pattern(1, 200));
    assert_eq!(files["/Recovered/a (2)"], src.files[&10].data);
}

#[test]
fn recovery_rechecks_damage_even_when_the_bytes_match() {
    let (mut src, sels) = world(&[("a", vec![0; 8192])]);
    src.files.get_mut(&10).unwrap().unreadable = vec![0..4096];
    let mut dev = fresh();
    let mut j = job(sels);
    j.options.best_effort = true;
    let r = export(&mut dev, &mut src, &j);
    assert!(matches!(outcome(&r, "a"), Outcome::Partial { .. }));
    let mut d = open(&mut dev);
    let p = export::prepare_verified(&mut d, &j, &mut src).unwrap();
    assert!(matches!(p.kept[0].outcome, Outcome::AlreadyPartial { .. }));
    // Same bytes and counts, different damage map. The original report is now stale.
    src.files.get_mut(&10).unwrap().unreadable = vec![4096..8192];
    let p = export::prepare_verified(&mut d, &j, &mut src).unwrap();
    assert!(p.kept.is_empty());
    // A readable source needs a whole copy under the ordinary name.
    src.files.get_mut(&10).unwrap().unreadable.clear();
    let p = export::prepare_verified(&mut d, &j, &mut src).unwrap();
    assert!(p.kept.is_empty());
    let r = export::execute(&mut src, d, &j, p);
    assert_eq!(outcome(&r, "a"), &Outcome::Exported);
    let got = files_below(&oracle(&dev), "/Recovered");
    for path in ["a.partial", "a.damage.txt", "a"] {
        assert!(got.contains_key(&format!("/Recovered/{path}")));
    }
    // A destination checksum alone cannot prove a whole file when the
    // current source no longer verifies, even if the damaged bytes are zero.
    let mut d = open(&mut dev);
    src.files.get_mut(&10).unwrap().unreadable = vec![0..4096];
    let p = export::prepare_verified(&mut d, &j, &mut src).unwrap();
    assert!(p.kept.is_empty());
    src.lost_after = Some(0);
    assert_eq!(
        export::prepare_verified(&mut d, &j, &mut src).err(),
        Some(Stop::SourceLost(SourceFault::Lost))
    );
}

#[test]
fn recovery_never_treats_a_record_as_permission_to_delete() {
    let (mut src, sels) = world(&[("a", vec![1])]);
    let j = job(sels);
    let mut dev = fresh();
    assert!(export(&mut dev, &mut src, &j).complete());
    let got = files_below(&oracle(&dev), "/Recovered");
    let (name, record) = got.iter().find(|(k, _)| is_record(k)).unwrap();
    // Forge a checksummed reservation of a foreign file in a one-cluster record.
    assert!(record.len() < 512);
    let at = dev
        .data
        .windows(8)
        .enumerate()
        .find(|(i, b)| {
            *b == b"SUMIEXPR" && dev.data.get(*i..*i + record.len()) == Some(record.as_slice())
        })
        .unwrap()
        .0;
    let bytes = &mut dev.data[at..at + record.len()];
    let (body, checksum) = bytes.split_at_mut(record.len() - 32);
    body[60..68].copy_from_slice(&99u64.to_le_bytes());
    body[68..76].copy_from_slice(&100u64.to_le_bytes());
    checksum.copy_from_slice(&blake3::derive_key("org.sumi.export.record.v2", body));
    let forged = bytes.to_vec();
    plant(
        &mut dev,
        &["Recovered", FOLDER],
        "00000099.TMP",
        b"unrelated",
    );
    src.files.get_mut(&10).unwrap().data[0] = 2;
    let mut d = open(&mut dev);
    let p = export::prepare_verified(&mut d, &j, &mut src).unwrap();
    assert!(p.record_generation().is_some(), "the forgery decoded");
    assert_eq!(p.lost.len(), 1);
    let r = export::execute(&mut src, d, &j, p);
    assert!(r.complete());
    let got = files_below(&oracle(&dev), "/Recovered");
    assert_eq!(got[name], forged);
    assert_eq!(
        got[&format!("/Recovered/{FOLDER}/00000099.TMP")],
        b"unrelated"
    );
    assert_eq!(got["/Recovered/a"], [1]);
}

#[test]
fn recovery_never_credits_a_file_unreadable_under_its_final_name() {
    let (mut src, sels) = world(&[("a", pattern(1, 100))]);
    let j = job(sels);
    let mut dev = fresh();
    let mut spy = Spy::new(open(&mut dev));
    spy.damage_on_read = Some("a");
    let p = export::prepare(&mut spy, &j).unwrap();
    let r = export::execute(&mut src, spy, &j, p);
    assert_eq!(r.stopped, Some(Stop::DestinationDamaged));
    assert!(!r.files[0].outcome.recovered());
}

#[test]
fn files_renamed_before_a_failed_flush_are_unconfirmed() {
    let (mut src, sels) = world(&[("a", pattern(1, 100)), ("b", pattern(2, 100))]);
    let mut dev = fresh();
    let j = job(sels);
    let mut spy = Spy::new(open(&mut dev));
    spy.fail_flush_after_rename = true;
    let p = export::prepare(&mut spy, &j).unwrap();
    let r = export::execute(&mut src, spy, &j, p);
    assert_eq!(
        r.stopped,
        Some(Stop::DestinationLost(export::DestFault::Lost))
    );
    assert!(
        r.files.iter().all(|f| f.outcome == Outcome::Unconfirmed),
        "{r:#?}"
    );
    assert!(!r.complete());
}

#[test]
fn a_sparse_file_is_not_damage() {
    let mut f = FakeFile::new(pattern(3, 20_000));
    f.holes = vec![0..8192, 12_288..20_000];
    f.data[0..8192].fill(0);
    f.data[12_288..20_000].fill(0);
    let mut src = FakeSource::default();
    src.files.insert(10, f.clone());
    let mut dev = fresh();
    let r = export(&mut dev, &mut src, &job(vec![sel("sparse", 10, 20_000)]));
    assert_eq!(r.files[0].outcome, Outcome::Exported, "{r:#?}");
    assert_eq!(
        files_below(&oracle(&dev), "/Recovered")["/Recovered/sparse"],
        f.data
    );
}

#[test]
fn a_record_that_reads_back_wrong_stops_the_job_and_publishes_nothing_it_covered() {
    let (mut src, sels) = world(&[("a", pattern(1, 100)), ("b", pattern(2, 100))]);
    let mut dev = fresh();
    let j = job(sels);
    // Record 1 reserves the first batch's staging numbers; record 2 covers the batch.
    let mut spy = Spy::new(open(&mut dev));
    spy.flip_record = Some(2);
    let p = export::prepare(&mut spy, &j).unwrap();
    let r = export::execute(&mut src, spy, &j, p);
    assert_eq!(r.stopped, Some(Stop::RecordUnverified), "{r:#?}");
    assert!(
        r.files.iter().all(|f| f.outcome == Outcome::NotAttempted),
        "{r:#?}"
    );
    let o = oracle(&dev);
    o.assert_clean();
    let got = files_below(&o, "/Recovered");
    // Neither file got its final name, the batch's staging files and the bad record are gone,
    // and the reservation record stays the newest.
    let names: Vec<_> = got.keys().collect();
    assert_eq!(names.len(), 1, "{names:?}");
    assert!(is_record(names[0]));
    let mut d = open(&mut dev);
    let c = export::check(&mut d, &j).unwrap();
    assert!(c.kept.is_empty() && c.lost.is_empty() && !c.closed);
    // A rerun finishes the job.
    drop(d);
    assert!(export(&mut dev, &mut src, &j).complete());
}

#[test]
fn a_finished_export_leaves_a_closed_record() {
    let (mut src, sels) = world(&[("a", pattern(1, 100))]);
    let mut dev = fresh();
    let j = job(sels);
    let r = export(&mut dev, &mut src, &j);
    assert!(r.complete());
    let mut d = open(&mut dev);
    let c = export::check(&mut d, &j).unwrap();
    assert!(c.closed, "{c:?}");
    assert_eq!(c.record_generation, Some(r.record_generation));
    // A lost source before the end: the record is not closed.
    let (mut src2, sels2) = world(&[("x", pattern(4, 100)), ("y", pattern(5, 100))]);
    let mut dev2 = fresh();
    let j2 = job(sels2);
    src2.lost_after = Some(1);
    let r2 = export(&mut dev2, &mut src2, &j2);
    assert!(matches!(r2.stopped, Some(Stop::SourceLost(_))), "{r2:#?}");
    let mut d2 = open(&mut dev2);
    assert!(!export::check(&mut d2, &j2).unwrap().closed);
}

#[test]
fn files_in_the_job_folder_the_record_does_not_identify_are_left() {
    let (mut src, sels) = world(&[("a", pattern(1, 100))]);
    let mut dev = fresh();
    let j = job(sels);
    assert!(export(&mut dev, &mut src, &j).complete());
    // A staging number far from any reservation, and a record that does not decode.
    plant(
        &mut dev,
        &["Recovered", FOLDER],
        "00090000.TMP",
        b"not ours",
    );
    plant(
        &mut dev,
        &["Recovered", FOLDER],
        "00090001.REC",
        b"not a record",
    );
    let r = export(&mut dev, &mut src, &j);
    assert!(r.complete(), "{r:#?}");
    let mut whys: Vec<_> = r
        .left
        .iter()
        .map(|l| (l.name.clone(), l.why.clone()))
        .collect();
    whys.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        whys,
        [
            (
                "00090000.TMP".to_string(),
                export::LeftReason::UnrecordedStaging
            ),
            (
                "00090001.REC".to_string(),
                export::LeftReason::UnreadableRecord
            ),
        ]
    );
    let got = files_below(&oracle(&dev), "/Recovered");
    assert_eq!(
        got[&format!("/Recovered/{FOLDER}/00090000.TMP")],
        b"not ours"
    );
    assert_eq!(
        got[&format!("/Recovered/{FOLDER}/00090001.REC")],
        b"not a record"
    );
}

#[test]
fn half_a_partial_pair_does_not_count_and_is_left() {
    let mut f = FakeFile::new(pattern(9, 20_000));
    f.unreadable = vec![4096..8192];
    let mut src = FakeSource::default();
    src.files.insert(10, f);
    let mut j = job(vec![sel("photo.jpg", 10, 20_000)]);
    j.options.best_effort = true;
    let mut dev = fresh();
    assert!(export(&mut dev, &mut src, &j).complete());
    let before = files_below(&oracle(&dev), "/Recovered");
    let partial = before["/Recovered/photo.jpg.partial"].clone();
    // The report goes (a user, a checker): the pair is no longer a recovered file.
    {
        let mut vol = sumi_fat::Volume::open(&mut dev).unwrap();
        let root = vol.root();
        let d = vol.open_dir(root, "Recovered").unwrap();
        vol.remove_file(d, "photo.jpg.damage.txt").unwrap();
        vol.close().unwrap();
    }
    let mut d = open(&mut dev);
    let c = export::check(&mut d, &j).unwrap();
    assert!(
        c.kept.is_empty(),
        "a pair without its report is not AlreadyPartial: {c:#?}"
    );
    assert_eq!(c.lost.len(), 1);
    drop(d);
    let r = export(&mut dev, &mut src, &j);
    assert!(r.complete(), "{r:#?}");
    match &r.files[0].outcome {
        Outcome::Partial {
            partial, report, ..
        } => {
            assert_eq!(
                (partial.as_str(), report.as_str()),
                ("photo (2).jpg.partial", "photo (2).jpg.damage.txt")
            );
        }
        o => panic!("{o:?}"),
    }
    assert_eq!(
        r.left,
        [export::Left {
            dir: vec![],
            name: "photo.jpg.partial".into(),
            why: export::LeftReason::PairIncomplete {
                of: vec![b"photo.jpg".to_vec()]
            },
        }]
    );
    let got = files_below(&oracle(&dev), "/Recovered");
    assert_eq!(
        got["/Recovered/photo.jpg.partial"], partial,
        "never removed"
    );
    assert!(got.contains_key("/Recovered/photo (2).jpg.partial"));
    assert!(got.contains_key("/Recovered/photo (2).jpg.damage.txt"));
}

#[test]
fn the_private_data_warning_reads_in_full() {
    let mut a = sel("a", 10, 10);
    a.private = true;
    let mut b = sel("b", 11, 10);
    b.uid = 1001;
    let mut dev = fresh();
    let mut d = open(&mut dev);
    let p = export::prepare(&mut d, &job(vec![a.clone(), b.clone()])).unwrap();
    assert_eq!(
        p.warnings.text(),
        "The export disk keeps no owners or permissions: anyone who has it can read every \
         exported file. 1 of the files are private on this system; on the disk, anyone who has \
         it can read them. 1 of the files belong to other accounts. Times are kept in \
         two-second steps, as local time, between 1980 and 2107."
    );
    // Other owners are counted against the exporting account, not the first file.
    let mut j = job(vec![b, a]);
    j.account = 1001;
    let p = export::prepare(&mut d, &j).unwrap();
    assert_eq!(p.warnings.other_owners, 1);
    j.account = 7;
    let p = export::prepare(&mut d, &j).unwrap();
    assert_eq!(p.warnings.other_owners, 2);
}

#[test]
fn a_kept_file_is_never_reported_as_left_and_a_lookalike_is_never_removed() {
    // A literal 8.3 `~` source name and another file with the same bytes.
    let c = pattern(9, 2000);
    let (mut src, sels) = world(&[("X~1.TXT", c.clone()), ("Xylophone.txt", c.clone())]);
    let mut dev = fresh();
    let mut j = job(sels);
    j.options.batch_files = 1;
    assert!(export(&mut dev, &mut src, &j).complete());
    {
        let mut vol = sumi_fat::Volume::open(&mut dev).unwrap();
        let root = vol.root();
        let d = vol.open_dir(root, "Recovered").unwrap();
        vol.remove_file(d, "Xylophone.txt").unwrap();
        vol.close().unwrap();
    }
    let r = export(&mut dev, &mut src, &j);
    assert!(r.complete(), "{r:#?}");
    assert!(
        r.left.is_empty(),
        "the kept X~1.TXT is not a left file: {:#?}",
        r.left
    );
    let got = files_below(&oracle(&dev), "/Recovered");
    assert_eq!(got["/Recovered/X~1.TXT"], c);
    assert_eq!(got["/Recovered/Xylophone.txt"], c);
}

/// A resumed job places a new file by its own directories' names: a kept file's own rename
/// or name changes never pass to its siblings, and a directory's do.
#[test]
fn a_resumed_job_places_new_files_by_each_directorys_own_name() {
    use sumi_fat::name::change::CHARACTER;
    let mut dev = fresh();
    plant(&mut dev, &["Recovered", "d"], "x.txt", b"theirs");
    plant(
        &mut dev,
        &["Recovered"],
        "e",
        b"a file where the directory goes",
    );
    let first = [
        ("d/x.txt", pattern(1, 10)),
        ("d/Bad:name", pattern(2, 20)),
        ("e/k", pattern(3, 30)),
        ("a:b/k", pattern(4, 40)),
    ];
    let added = [
        ("d/y.txt", pattern(5, 50)),
        ("e/z", pattern(6, 60)),
        ("a:b/w", pattern(7, 70)),
    ];
    let all: Vec<_> = first.iter().chain(&added).cloned().collect();
    let (mut src, sels) = world(&all);
    let r = export(&mut dev, &mut src, &job(sels[..first.len()].to_vec()));
    assert!(r.complete(), "{r:#?}");
    assert_eq!(line(&r, "d/x.txt").name, "x (2).txt");
    assert!(line(&r, "d/x.txt").renamed);
    assert_eq!(line(&r, "d/Bad:name").name_changes, CHARACTER);
    assert_eq!(line(&r, "e/k").dir, ["e (2)"]);
    assert_eq!(line(&r, "a:b/k").dir, ["a_b"]);

    let r = export(&mut dev, &mut src, &job(sels));
    assert!(r.complete(), "{r:#?}");
    let y = line(&r, "d/y.txt");
    assert_eq!(
        (y.dir.as_slice(), y.name.as_str()),
        (&["d".to_string()][..], "y.txt")
    );
    assert_eq!(y.outcome, Outcome::Exported);
    assert!(!y.renamed, "a kept sibling's rename is its own");
    assert_eq!(
        y.name_changes, 0,
        "a kept sibling's name changes are its own"
    );
    let z = line(&r, "e/z");
    assert_eq!(z.dir, ["e (2)"]);
    assert!(z.renamed, "its directory was renamed");
    let w = line(&r, "a:b/w");
    assert_eq!(w.dir, ["a_b"]);
    assert_eq!(
        w.name_changes, CHARACTER,
        "its directory's name was changed"
    );
    assert!(!w.renamed);
    let mapped: Vec<&[Vec<u8>]> = r
        .mapping()
        .filter(|f| f.outcome == Outcome::Exported)
        .map(|f| f.source.as_slice())
        .collect();
    assert_eq!(mapped, [&sels_path("e/z")[..], &sels_path("a:b/w")[..]]);
    let got = files_below(&oracle(&dev), "/Recovered");
    assert_eq!(got.get("/Recovered/d/y.txt"), Some(&added[0].1));
    assert_eq!(got.get("/Recovered/e (2)/z"), Some(&added[1].1));
    assert_eq!(got.get("/Recovered/a_b/w"), Some(&added[2].1));
}

fn sels_path(p: &str) -> Vec<Vec<u8>> {
    p.split('/').map(|c| c.as_bytes().to_vec()).collect()
}

/// Paths the record's decoder would not take back are refused before anything is written.
#[test]
fn source_paths_that_are_not_kura_names_are_refused() {
    let (mut src, mut sels) = world(&[("ok", pattern(1, 10))]);
    for (i, bad) in [&b"."[..], b"..", b"a/b", b"a\0b", &[b'n'; 256]]
        .iter()
        .enumerate()
    {
        let mut s = sel("x", 20 + i as u64, 0);
        s.path = vec![b"dir".to_vec(), bad.to_vec()];
        sels.push(s);
    }
    let mut dev = fresh();
    let r = export(&mut dev, &mut src, &job(sels));
    assert_eq!(r.files[0].outcome, Outcome::Exported);
    for f in &r.files[1..] {
        assert_eq!(f.outcome, Outcome::Refused(Refusal::BadPath), "{f:?}");
    }
    assert_eq!(r.stopped, None, "{r:#?}");
    // And a rerun reads the record back whole.
    let mut d = open(&mut dev);
    assert_eq!(
        export::check(&mut d, &job(Vec::new())).unwrap().kept.len(),
        1
    );
}

/// A FAT export of 60 small files and one of `big` bytes, in one batch: whether the big file
/// was exported, and whether the job stopped.
fn small_files_and_one_big(big: usize) -> (bool, Option<Stop>) {
    let mut files: Vec<(String, Vec<u8>)> = (0..60)
        .map(|i| (format!("small{i}"), pattern(i, 100)))
        .collect();
    files.push((String::from("big"), pattern(99, big)));
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(p, d)| (p.as_str(), d.clone())).collect();
    let (mut src, sels) = world(&refs);
    let mut j = job(sels);
    j.options.batch_files = 1000;
    let mut dev = fresh();
    let r = export(&mut dev, &mut src, &j);
    let big = r
        .files
        .iter()
        .any(|f| f.name == "big" && f.outcome == Outcome::Exported);
    (big, r.stopped)
}

#[test]
fn a_file_that_would_leave_no_record_room_is_refused_alone() {
    // K-E2's record room: past the largest file that fits beside two records (naming the
    // batch's 60 small files and itself), every larger one is refused alone, and the job
    // never stops for its record. Found by halving; then every 1 KiB step of the next 16 KiB
    // (a record's entry is about 100 bytes, a file's entry at its longest about 2 KiB).
    let (mut lo, mut hi) = (30usize << 20, 36usize << 20);
    assert!(small_files_and_one_big(lo).0);
    assert!(!small_files_and_one_big(hi).0);
    while hi - lo > 512 {
        let mid = lo + (hi - lo) / 2;
        let (exported, stopped) = small_files_and_one_big(mid);
        assert_eq!(stopped, None, "{mid}");
        if exported {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    for big in (lo + 1..lo + (16 << 10)).step_by(1024) {
        let (exported, stopped) = small_files_and_one_big(big);
        assert_eq!(stopped, None, "{big}");
        assert!(!exported || big <= lo + 512, "{big}");
    }
}

/// A best-effort FAT export, in one batch, of a `filler`-byte file and then a 1 MiB file with
/// 1024 unreadable ranges (a long damage report): whether the filler was exported, whether
/// the damaged file was (as a partial with its report), the report's length if written, and
/// whether the job stopped.
fn filler_and_a_damaged_file(filler: usize) -> (bool, bool, usize, Option<Stop>) {
    let mut f = FakeFile::new(pattern(7, 1 << 20));
    f.unreadable = (0..1024u64).map(|i| i * 1024..i * 1024 + 512).collect();
    let mut src = FakeSource::default();
    src.files.insert(10, FakeFile::new(pattern(8, filler)));
    src.files.insert(11, f);
    let sels = vec![
        sel("filler", 10, filler as u64),
        sel("damaged", 11, 1 << 20),
    ];
    let mut j = job(sels);
    j.options.best_effort = true;
    j.options.batch_files = 1000;
    let mut dev = fresh();
    let r = export(&mut dev, &mut src, &j);
    let exported = outcome(&r, "filler") == &Outcome::Exported;
    let partial = matches!(outcome(&r, "damaged"), Outcome::Partial { .. });
    let report = files_below(&oracle(&dev), "/Recovered")
        .get("/Recovered/damaged.damage.txt")
        .map_or(0, Vec::len);
    (exported, partial, report, r.stopped)
}

/// The largest `x` in `lo..hi` for which `holds` (true at `lo`, false at `hi`, true below
/// some point and false above it), to within 512.
fn last_holding(mut lo: usize, mut hi: usize, mut holds: impl FnMut(usize) -> bool) -> usize {
    assert!(holds(lo) && !holds(hi));
    while hi - lo > 512 {
        let mid = lo + (hi - lo) / 2;
        if holds(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

#[test]
fn a_damage_report_that_would_leave_no_record_room_is_refused_with_its_partial() {
    // The record room is kept for a damage report too (K-E2): past the largest filler that
    // leaves room for the partial, its long report and two records, the damaged file is
    // refused whole, and the job never stops for its record. Found by halving below the
    // largest filler the disk takes; then every 4 KiB step across the report's length.
    let (exported, partial, report, stopped) = filler_and_a_damaged_file(20 << 20);
    assert!(exported && partial && stopped.is_none());
    assert!(report > 32 << 10, "{report}");
    let cap = last_holding(20 << 20, 40 << 20, |f| filler_and_a_damaged_file(f).0);
    let lo = last_holding(20 << 20, cap, |f| {
        let (_, partial, _, stopped) = filler_and_a_damaged_file(f);
        assert_eq!(stopped, None, "{f}");
        partial
    });
    for filler in (lo + 1..(lo + report + (16 << 10)).min(cap)).step_by(4096) {
        let (_, partial, _, stopped) = filler_and_a_damaged_file(filler);
        assert_eq!(stopped, None, "{filler}");
        assert!(!partial || filler <= lo + 512, "{filler}");
    }
}

/// The same bounded damage map is required to credit an existing pair
/// and to stage a new one. Use the original library planner to create a
/// larger pair first. Its full report must survive a recovery attempt.
#[test]
fn recovery_never_publishes_or_credits_a_truncated_damage_map() {
    let (mut src, sels) = world(&[
        ("fragmented", vec![42; 16384]),
        ("healthy", b"keep".to_vec()),
    ]);
    src.files.get_mut(&sels[0].file.obj.0).unwrap().unreadable =
        (0..4096u64).map(|i| 2 * i..2 * i + 1).collect();
    let mut j = job(sels);
    j.options.best_effort = true;
    let mut dev = fresh();
    let first = export(&mut dev, &mut src, &j);
    assert!(matches!(first.files[0].outcome, Outcome::Partial { .. }));
    let original = files_below(&oracle(&dev), "/Recovered");
    let mut d = open(&mut dev);
    let p = export::prepare_verified(&mut d, &j, &mut src).unwrap();
    assert_eq!((p.kept.len(), p.lost.len()), (1, 1));
    let report = export::execute(&mut src, d, &j, p);
    assert!(matches!(
        outcome(&report, "fragmented"),
        Outcome::SourceError(SourceFault::DamageMapTooLarge)
    ));
    assert_eq!(outcome(&report, "healthy"), &Outcome::AlreadyExported);
    let actual = oracle(&dev);
    actual.assert_clean();
    let contents = |tree: std::collections::BTreeMap<String, Vec<u8>>| {
        tree.into_iter()
            .filter(|(k, _)| !is_record(k))
            .collect::<Vec<_>>()
    };
    assert!(contents(files_below(&actual, "/Recovered")) == contents(original));

    let mut dev = fresh();
    let mut d = open(&mut dev);
    let p = export::prepare_verified(&mut d, &j, &mut src).unwrap();
    let report = export::execute(&mut src, d, &j, p);
    assert!(matches!(
        outcome(&report, "fragmented"),
        Outcome::SourceError(SourceFault::DamageMapTooLarge)
    ));
    assert_eq!(outcome(&report, "healthy"), &Outcome::Exported);
    let actual = oracle(&dev);
    actual.assert_clean();
    assert!(!actual.tree.keys().any(|k| k.contains("fragmented")));
}
