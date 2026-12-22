//! Exercise the real format, projection, GPT readers and cold pool opens.
//! Every case supplies synthetic payloads and a separate simulated disk.

use super::*;
use crate::{
    gpt::{GptError, KURA_POOL_TYPE},
    sim::{Attempt, SimDisk},
};
use sumi_install::{Arch, Identity};

const SIZE: u64 = 48 << 20;
const EDIT: &str = "share/applications/Edit.app/bin/Edit";
const CONF: &[u8] = b"timezone = UTC\n";

fn system() -> Vec<u8> {
    SystemManifest::for_arch(SystemArch::this().unwrap())
        .encode()
        .into_bytes()
}

fn media(desktop: bool) -> Manifest {
    let identity = Identity {
        arch: Arch::from_name(SystemArch::this().unwrap().name()).unwrap(),
        label: "blank installation test".into(),
    };
    let mut entries = vec![
        Entry::of("bin/program", 0o755, &vec![3; WINDOW + 17]),
        Entry::of("bin/tool", 0o755, b""),
        Entry::of("etc/system", 0o644, &system()),
    ];
    if desktop {
        entries.push(Entry::of(EDIT, 0o755, &vec![7; WINDOW + 2]));
    }
    Manifest::new(identity, entries).unwrap()
}

fn read(entry: &Entry, offset: u64, out: &mut [u8]) -> bool {
    if out.is_empty() {
        return offset == entry.size;
    }
    match entry.path.as_str() {
        "etc/system" => out.copy_from_slice(&system()),
        EDIT => out.fill(7),
        _ => out.fill(3),
    }
    true
}

fn generator() -> impl FnMut() -> Option<Guid> {
    let mut next = 0;
    move || {
        next += 1;
        Some([next; 16])
    }
}

fn plan(disk: &mut impl Disk, m: &Manifest) -> Result<BlankPlan, BlankError> {
    BlankPlan::prepare(disk, m, &system(), CONF, 1, generator(), read)
}

fn assert_no_write(d: &mut SimDisk) {
    for attempt in d.take_attempts() {
        assert!(matches!(attempt, Attempt::Read(..)), "{attempt:?}");
    }
}

#[test]
fn provision_only_after_publication_with_the_exact_desktop_bundle_or_none() {
    for desktop in [false, true] {
        let m = media(desktop);
        let mut d = SimDisk::new(SIZE);
        d.start_attempts();
        let p = plan(&mut d, &m).unwrap();
        assert_ne!(p.required_bytes(), 0);
        assert_no_write(&mut d);
        let receipt = p.execute(&mut d, &m, read, || true).unwrap();
        let mut reopened = SimDisk::from_image(d.image().to_vec());
        reopened.start_attempts();
        receipt.verify(&mut reopened, &m).unwrap();
        assert_no_write(&mut reopened);

        let part = gpt::recovery_partition(&mut reopened).unwrap();
        assert_eq!(
            gpt::find(&mut reopened, &KURA_POOL_TYPE),
            Ok(Some((part.start, part.len)))
        );
        let mut pool = Pool::open(
            Partition::new(reopened, part.start, part.len).unwrap(),
            Mode::ReadWrite,
        )
        .unwrap();
        let rec = pool.install_record().unwrap();
        assert!(rec.fresh);
        assert_eq!(rec.provisioned, None);
        assert_eq!(
            pool.system_to_serve(None).unwrap().uuid,
            rec.default_system.unwrap()
        );
        assert_eq!(pool.volume("service/accountd"), Ok(None));
        let etc = pool.volume("etc").unwrap().unwrap();
        for path in ["passwd", "group", "hashes", "retired"] {
            assert_eq!(pool.lookup(etc, ROOT_OBJ, path.as_bytes()), Ok(None));
        }
        let conf = pool
            .lookup(etc, ROOT_OBJ, b"console.conf")
            .unwrap()
            .unwrap();
        let mut got = [0; CONF.len()];
        assert_eq!(pool.read(etc, conf, 0, &mut got), Ok(CONF.len()));
        assert_eq!(got, CONF);
        let apps = pool.volume("applications").unwrap().unwrap();
        assert_eq!(
            pool.lookup(apps, ROOT_OBJ, b"Edit.app").unwrap().is_some(),
            desktop
        );
        for (volume, path) in [
            ("usr", "local/bin"),
            ("usr", "local/lib"),
            ("usr", "bin"),
            ("usr", "lib"),
            ("var", "log"),
            ("var", "private"),
            ("var", "state"),
        ] {
            let v = pool.volume(volume).unwrap().unwrap();
            let mut at = ROOT_OBJ;
            for step in path.split('/') {
                at = pool.lookup(v, at, step.as_bytes()).unwrap().unwrap();
                assert_eq!(pool.stat(v, at).unwrap().kind, ObjKind::Dir);
            }
        }
        d.start_attempts();
        assert_eq!(plan(&mut d, &m).err(), Some(Refused));
        assert_no_write(&mut d);
    }
}

#[test]
fn examine_every_sector_twice_including_the_last_short_window() {
    // Add a sector past a full window and make sure no read error at
    // either boundary can be confused with a successful zero comparison.
    let m = media(false);
    let mut d = SimDisk::new(SIZE + SECTOR as u64);
    d.start_attempts();
    let pending = plan(&mut d, &m).unwrap();
    let reads = d.take_attempts();
    let mut at = 0;
    for attempt in reads {
        let Attempt::Read(off, n) = attempt else {
            panic!("proposal changed storage")
        };
        if off == at {
            at += n as u64;
        }
    }
    assert_eq!(at, d.size());
    d.corrupt(d.size() - 1, &[1]);
    d.start_attempts();
    assert_eq!(
        pending.execute(&mut d, &m, read, || true).err(),
        Some(Refused)
    );
    assert_eq!(plan(&mut d, &m).err(), Some(Refused));
    assert_no_write(&mut d);
    for off in [0, SIZE / 2, SIZE] {
        let mut d = SimDisk::new(SIZE + SECTOR as u64);
        d.fail_reads(off, SECTOR as u64);
        d.start_attempts();
        assert_eq!(plan(&mut d, &m).err(), Some(Refused));
        assert_no_write(&mut d);
    }
    for kind in [gpt::ESP_TYPE, KURA_POOL_TYPE] {
        let mut d = SimDisk::new(SIZE);
        gpt::write_one(&mut d, &kind, [11; 16], [12; 16]).unwrap();
        d.start_attempts();
        assert_eq!(plan(&mut d, &m).err(), Some(Refused));
        assert_no_write(&mut d);
    }
}

#[test]
fn refusal_before_writes_for_capacity_identity_schema_and_stale_review() {
    let m = media(false);
    let mut small = SimDisk::new(MIN_POOL_BYTES);
    small.start_attempts();
    assert_eq!(plan(&mut small, &m).err(), Some(NoSpace));
    assert_no_write(&mut small);
    let mut d = SimDisk::new(SIZE);
    d.start_attempts();
    for id in [None, Some([0; 16]), Some([1; 16])] {
        let attempt = BlankPlan::prepare(&mut d, &m, &system(), CONF, 1, || id, read);
        assert_eq!(attempt.err(), Some(Refused));
    }
    let mut foreign = SystemManifest::for_arch(SystemArch::this().unwrap());
    foreign.data += 1;
    let bytes = foreign.encode();
    let wrong = Manifest::new(
        m.identity().clone(),
        vec![Entry::of(MANIFEST_PATH, 0o644, bytes.as_bytes())],
    )
    .unwrap();
    assert_eq!(
        BlankPlan::prepare(&mut d, &wrong, bytes.as_bytes(), CONF, 1, generator(), read).err(),
        Some(Incompatible)
    );
    let mut foreign = m.identity().clone();
    foreign.arch = if foreign.arch == Arch::X86_64 {
        Arch::Aarch64
    } else {
        Arch::X86_64
    };
    let other = Manifest::new(foreign, m.entries().to_vec()).unwrap();
    assert_eq!(plan(&mut d, &other).err(), Some(Incompatible));
    for action in 0..5 {
        let p = plan(&mut d, &m).unwrap();
        let r = p.execute(
            &mut d,
            if action == 0 { &other } else { &m },
            |entry, off, out| {
                if action == 1 && !out.is_empty() {
                    out.fill(0);
                    return true;
                }
                if action == 2 && !out.is_empty() || action == 3 && out.is_empty() {
                    return false;
                }
                read(entry, off, out)
            },
            || action != 4,
        );
        assert_eq!(r.err(), Some(if action == 4 { Refused } else { Media }));
    }
    assert_no_write(&mut d);
    assert!(d.image().iter().all(|b| *b == 0));
}

#[test]
fn every_cut_without_publication_blocks_both_gpts_and_the_next_install() {
    use crate::sim::{Rng, Step};
    let m = media(false);
    let mut d = SimDisk::new(SIZE);
    let p = plan(&mut d, &m).unwrap();
    d.start_trace();
    p.execute(&mut d, &m, read, || true)
        .unwrap()
        .verify(&mut d, &m)
        .unwrap();
    let trace = d.take_trace();
    assert_eq!(trace.iter().filter(|s| matches!(s, Step::Flush)).count(), 4);
    let mut replay = SimDisk::new(SIZE);
    let mut rng = Rng::new(0x7f);
    let mut flushes = 0;
    let mut published = 0;
    let mut blocked = 0;
    let mut blank = 0;
    // The full disk is cloned for the unflushed sector simulation. Only
    // the publication sector can change a blocked disk into an installation.
    for step in &trace {
        replay.replay(step);
        if matches!(step, Step::Flush) {
            flushes += 1;
        }
        let mut cut = replay.power_cut(&mut rng);
        if let Ok(Some(_)) = gpt::find(&mut cut, &KURA_POOL_TYPE) {
            assert!(flushes >= 3);
            assert_eq!(cut.image(), d.image());
            published += 1;
        } else if cut.image().iter().take(SECTOR).all(|b| *b == 0) {
            assert_eq!(flushes, 0);
            assert!(cut.image().iter().all(|b| *b == 0));
            blank += 1;
        } else {
            assert!(gpt::recovery_partition(&mut cut).is_err());
            assert!(gpt::partitions(&mut cut).is_err());
            cut.start_attempts();
            assert_eq!(plan(&mut cut, &m).err(), Some(Refused));
            assert_no_write(&mut cut);
            blocked += 1;
        }
    }
    assert!(published >= 1 && blocked > 10);
    std::println!(
        "Stage 7F cuts {}: {blank} blank, {blocked} blocked, {published} published",
        trace.len()
    );
    // Individually valid primary and backup copies cannot substitute for
    // a final protective MBR, even if the other copy was lost.
    for header in [SECTOR as u64, SIZE - SECTOR as u64] {
        let mut cut = SimDisk::from_image(d.image().to_vec());
        cut.corrupt(0, &[1]);
        cut.corrupt(header, &[1]);
        assert_eq!(gpt::find(&mut cut, &KURA_POOL_TYPE), Err(GptError::Damaged));
    }
}

#[test]
fn failed_flush_lost_media_or_a_false_acknowledgement_never_earns_success() {
    let m = media(false);
    for (phase, step) in [
        BlankStep::Inputs,
        BlankStep::Guard,
        BlankStep::Body,
        BlankStep::Tables,
    ]
    .into_iter()
    .enumerate()
    {
        let mut d = SimDisk::new(SIZE);
        let p = plan(&mut d, &m).unwrap();
        d.fail_flush_after(phase as u64);
        assert_eq!(
            p.execute(&mut d, &m, read, || true).err(),
            Some(Uncertain(step))
        );
        let mut cold = SimDisk::from_image(d.image().to_vec());
        assert!(gpt::find(&mut cold, &KURA_POOL_TYPE).is_err());
        let mut d = SimDisk::new(SIZE);
        let p = plan(&mut d, &m).unwrap();
        let mut checks = 0;
        let r = p.execute(
            &mut d,
            &m,
            |entry, at, buf| {
                if buf.is_empty() {
                    checks += 1;
                    if checks == phase + 1 {
                        return false;
                    }
                }
                read(entry, at, buf)
            },
            || true,
        );
        assert_eq!(
            r.err(),
            Some(if phase == 0 { Media } else { Uncertain(step) })
        );
        assert!(gpt::find(&mut d, &KURA_POOL_TYPE).is_err());
    }
    for (off, step) in [
        (0, BlankStep::Inputs),
        (1 << 20, BlankStep::Guard),
        (SECTOR as u64, BlankStep::Body),
    ] {
        let mut d = SimDisk::new(SIZE);
        let p = plan(&mut d, &m).unwrap();
        d.lose_next_write_at = Some(off);
        assert_eq!(
            p.execute(&mut d, &m, read, || true).err(),
            Some(Uncertain(step))
        );
        assert!(gpt::find(&mut d, &KURA_POOL_TYPE).is_err());
    }
}

#[test]
fn receipt_rejects_even_a_single_bad_redundant_copy() {
    let m = media(true);
    let mut d = SimDisk::new(SIZE);
    let receipt = plan(&mut d, &m)
        .unwrap()
        .execute(&mut d, &m, read, || true)
        .unwrap();
    // The other label still names a usable pool. A fresh publication
    // demands both, including the bytes a read-only open could recover.
    let part = gpt::recovery_partition(&mut d).unwrap();
    d.corrupt(part.start, &[1]);
    d.start_attempts();
    assert_eq!(
        receipt.verify(&mut d, &m),
        Err(Uncertain(BlankStep::Published))
    );
    assert_no_write(&mut d);
}

/// Match the file shape of the preserving reinstall fixture and include
/// the separate application copy in both the physical and metadata plans.
#[test]
fn desktop_batch_fits_both_copies_and_rejects_an_oversize_projection() {
    let source = media(true);
    let mut entries = source.entries().to_vec();
    entries.push(Entry::of("bin/main", 0o755, &vec![3; 4 << 20]));
    let mut file = Entry::of("", 0o644, &vec![3; 36 << 10]);
    for i in 0..385 {
        file.path = alloc::format!("share/{}/{}", i % 20, i);
        entries.push(file.clone());
    }
    let m = Manifest::new(source.identity().clone(), entries).unwrap();
    let mut d = SimDisk::new(80 << 20);
    let p = plan(&mut d, &m).unwrap();
    assert!(p.required_bytes() > m.total_size() + m.entry(EDIT).unwrap().size);
    assert!(p.required_bytes() <= STAGING_LIMIT);
    p.execute(&mut d, &m, read, || true)
        .unwrap()
        .verify(&mut d, &m)
        .unwrap();

    // Claim a file that cannot fit. Never allocate its length or read
    // even the first byte. The fresh target must stay untouched.
    let mut entries = source.entries().to_vec();
    entries[0].size = STAGING_LIMIT;
    let m = Manifest::new(source.identity().clone(), entries).unwrap();
    let mut d = SimDisk::new(80 << 20);
    d.start_attempts();
    let p = BlankPlan::prepare(&mut d, &m, &system(), CONF, 1, generator(), |_, _, _| {
        panic!("oversized file was read")
    });
    assert_eq!(p.err(), Some(NoSpace));
    assert_no_write(&mut d);
}
