//! Health events: who sees what, coalescing and the owner's file identity.
use super::super::{HOUR, KEEP, TY_EVENT, TY_NOTICE, item};
use super::{FILE_BYTES, NoticeFile, OWNER_ROOM};
use crate::{
    BLOCK, Error, FileRange, FormatOptions,
    HealthDisposition::*,
    MIN_POOL_BYTES, Mode, ObjId, ObjKind, Owner, Pool, ROOT_OBJ, Reason, VolId, VolumeKind,
    sim::{Attempt, SimDisk},
};
use alloc::{format, string::String, vec::Vec};

mod pressure;
mod refusals;
mod shape;

const T: u64 = 1_800_000_000_000_000_000;
type P = Pool<SimDisk>;

const ADMIN: [Reason; 5] = [
    Reason::ScrubVerified,
    Reason::MetadataRepaired,
    Reason::HealthAlert,
    Reason::RepeatedDamage,
    Reason::ReadOnly,
];

fn fresh(size: u64) -> P {
    Pool::format(
        SimDisk::new(size),
        &FormatOptions {
            pool_uuid: [1; 16],
            device_uuid: [2; 16],
            install_uuid: [0x49; 16],
            now_ns: T,
        },
    )
    .unwrap()
}

fn reopen(p: P) -> P {
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    assert!(p.check().unwrap().is_clean());
    p
}

fn owner(uid: u32) -> Owner {
    Owner {
        uid,
        gid: uid,
        mode: 0o700,
    }
}

/// A committed one-block file owned by `uid` in a new volume.
fn owned(p: &mut P, name: &str, kind: VolumeKind, uid: u32) -> (VolId, FileRange) {
    let mut uuid = [0x40; 16];
    let n = name.len().min(16);
    uuid[..n].copy_from_slice(&name.as_bytes()[..n]);
    let v = p.create_volume(name, uuid, kind, owner(uid), T).unwrap();
    let f = p
        .create(v, ROOT_OBJ, b"a", ObjKind::File, owner(uid), T)
        .unwrap();
    p.write(v, f, 0, &[7; BLOCK], T).unwrap();
    p.commit(T).unwrap();
    (v, p.integrity(v, f).unwrap().file())
}

/// Another file of the same owner in the same volume as `f`.
fn sibling(p: &mut P, v: VolId, f: &FileRange, name: &[u8]) -> FileRange {
    let o = p
        .create(v, ROOT_OBJ, name, ObjKind::File, owner(f.owner), T)
        .unwrap();
    p.commit(T).unwrap();
    p.integrity(v, o).unwrap().file()
}

fn ring_text(p: &P) -> String {
    let (a, b) = p.event_range();
    String::from_utf8(p.event_read(a, b, 0, b as usize).unwrap()).unwrap()
}

#[test]
fn admin_events_coalesce_per_reason_and_hour_and_name_nothing() {
    let mut p = fresh(MIN_POOL_BYTES);
    let (_, f) = owned(&mut p, "home/a", VolumeKind::File, 7);
    for (i, reason) in ADMIN.into_iter().enumerate() {
        let n = p.next_commit().unwrap();
        assert_eq!(p.record_health(reason, None, T + 1), Ok(Recorded));
        let a = *p.events_since(0).last().unwrap();
        assert_eq!((a.reason, a.number, a.utc), (reason, n, T + 1));
        assert_eq!((a.owner, a.actor), (u32::MAX, u32::MAX));
        assert_eq!((a.volume, a.target), (0, [0; 16]));
        assert_eq!(p.record_health(reason, None, T + 2), Ok(Coalesced));
        assert_eq!(p.dropped_diagnostics(), i as u64 + 1);
        assert_eq!(p.notice(7), None);
    }
    // Only the latest entry covers a call: another reason in between
    // starts a new one, and so does the next hour.
    assert_eq!(p.record_health(ADMIN[0], None, T + 3), Ok(Recorded));
    let seq = p.events_since(0).last().unwrap().seq;
    assert_eq!(p.record_health(ADMIN[0], None, T + HOUR), Ok(Recorded));
    assert_eq!(p.events_since(seq).count(), 1);
    let text = ring_text(&p);
    for word in ["home", "owner="] {
        assert!(!text.contains(word), "{word}");
    }
    assert!(text.contains("op=ReadOnly result=warning"));
    assert!(text.contains("op=ScrubVerified result=verified"));
    let mut p = reopen(p);
    assert_eq!(p.record_health(ADMIN[0], None, T + HOUR + 1), Ok(Coalesced));
    // The file the owner is told about stays out of the ring entry.
    assert_eq!(
        p.record_health(Reason::FileDamaged, Some(&f), T + HOUR),
        Ok(Recorded)
    );
    let a = *p.events_since(0).last().unwrap();
    assert_eq!((a.owner, a.volume, a.target), (7, 0, [0; 16]));
    let raw = p.test_read(&item(TY_EVENT, a.seq % KEEP, 0)).unwrap();
    let raw = raw.unwrap();
    assert_eq!(raw.len(), 64);
    assert!(raw[32..40].iter().chain(&raw[48..]).all(|&b| b == 0));
    assert!(!ring_text(&p).contains("home"));
}

#[test]
fn owner_notices_name_one_file_to_its_owner_only() {
    let mut p = fresh(MIN_POOL_BYTES);
    let (v, f) = owned(&mut p, "home/a", VolumeKind::File, 7);
    let (w, g) = owned(&mut p, "home/b", VolumeKind::File, 9);
    assert_eq!(
        p.record_health(Reason::FileDamaged, Some(&f), T),
        Ok(Recorded)
    );
    assert_eq!(
        p.record_health(Reason::FileRepaired, Some(&g), T),
        Ok(Recorded)
    );
    let mut p = reopen(p);
    let n = p.notice(7).unwrap();
    assert_eq!((n.reason, n.owner), (Reason::FileDamaged, 7));
    assert_eq!((n.volume, n.target), (0, [0; 16]));
    let mine = NoticeFile {
        volume: v,
        uuid: f.volume,
        object: f.object,
        data_generation: f.data_generation,
    };
    assert_eq!(p.notice_file(7, n.seq), Some(mine));
    assert_eq!(p.notice_detail(7, n.seq), "");
    // Nobody else's question finds it, and the other owner's names theirs.
    assert_eq!(p.notice_file(9, n.seq), None);
    let m = p.notice(9).unwrap();
    assert_eq!(p.notice_file(9, m.seq).unwrap().volume, w);
    assert_eq!(p.notice_file(7, m.seq), None);
    // On disk: the ring header, then volume ID, UUID, object, generation.
    let raw = p.test_read(&item(TY_NOTICE, 7, n.seq)).unwrap().unwrap();
    assert_eq!(raw.len(), 64 + FILE_BYTES);
    assert_eq!(raw[64..], mine.encode());
    assert_eq!(raw[64..72], v.0.to_le_bytes());
    assert_eq!(raw[72..88], f.volume);
    assert_eq!(raw[88..96], f.object.0.to_le_bytes());
    assert_eq!(raw[96..], f.data_generation.to_le_bytes());
    let ring = p.test_read(&item(TY_EVENT, n.seq, 0)).unwrap().unwrap();
    assert_eq!(raw[..64], ring[..]);
    assert_eq!(p.acknowledge(9, n.seq, T), Err(Error::NotFound));
    p.acknowledge(7, n.seq, T).unwrap();
    assert_eq!(p.notice_file(7, n.seq), None);
    let p = reopen(p);
    assert_eq!(p.notice(7), None);
    assert_eq!(p.notice_file(7, n.seq), None);
    assert_eq!(p.notice(9), Some(m));
}

#[test]
fn file_notices_coalesce_per_file_and_reason_until_acknowledged() {
    let mut p = fresh(MIN_POOL_BYTES);
    let (v, f) = owned(&mut p, "home/a", VolumeKind::File, 7);
    let g = sibling(&mut p, v, &f, b"b");
    let damaged =
        |p: &mut P, file: &FileRange| p.record_health(Reason::FileDamaged, Some(file), T + HOUR);
    assert_eq!(damaged(&mut p, &f), Ok(Recorded));
    let first = p.notice(7).unwrap();
    let events = p.event_range();
    assert_eq!(damaged(&mut p, &f), Ok(Coalesced));
    assert_eq!(p.event_range(), events);
    assert_eq!(p.dropped_diagnostics(), 1);
    // A newer generation of the same file is still the same file.
    p.write(v, f.object, 0, &[8; BLOCK], T).unwrap();
    p.commit(T).unwrap();
    let newer = p.integrity(v, f.object).unwrap().file();
    assert_ne!(newer.data_generation, f.data_generation);
    assert_eq!(damaged(&mut p, &newer), Ok(Coalesced));
    // Another file, or another reason, gets its own notice.
    assert_eq!(damaged(&mut p, &g), Ok(Recorded));
    assert_eq!(
        p.record_health(Reason::FileRepaired, Some(&f), T + HOUR),
        Ok(Recorded)
    );
    let mut p = reopen(p);
    assert_eq!(p.dropped_diagnostics(), 2);
    assert_eq!(p.notice(7), Some(first));
    p.acknowledge(7, first.seq, T + HOUR).unwrap();
    let next = p.notice(7).unwrap().seq;
    assert_eq!(p.notice_file(7, next).unwrap().object, g.object);
    assert_eq!(damaged(&mut p, &newer), Ok(Recorded));
    let last = p.events_since(0).last().copied().unwrap();
    let named = p.notice_file(7, last.seq).unwrap();
    assert_eq!(
        (named.object, named.data_generation),
        (f.object, newer.data_generation)
    );
}

#[test]
fn bad_targets_are_refused_before_anything_is_written() {
    let mut p = fresh(MIN_POOL_BYTES);
    let (v, f) = owned(&mut p, "home/a", VolumeKind::File, 7);
    let (_, s) = owned(&mut p, "service/x", VolumeKind::File, 7);
    let (_, k) = owned(&mut p, "svc", VolumeKind::Service, 7);
    let mut cases: Vec<(Reason, Option<FileRange>, Error)> = Vec::new();
    for reason in ADMIN {
        cases.push((reason, Some(f), Error::Invalid));
    }
    for reason in [Reason::FileRepaired, Reason::FileDamaged] {
        cases.push((reason, None, Error::Invalid));
    }
    for old in [Reason::Damage, Reason::Warning, Reason::CleanFile] {
        cases.push((old, None, Error::Invalid));
        cases.push((old, Some(f), Error::Invalid));
    }
    let bad = [
        (
            FileRange {
                owner: u32::MAX,
                ..f
            },
            Error::Invalid,
        ),
        (
            FileRange {
                snapshot: Some(1),
                ..f
            },
            Error::Invalid,
        ),
        (
            FileRange {
                volume: [0; 16],
                ..f
            },
            Error::Invalid,
        ),
        (
            FileRange {
                object: ObjId(0),
                ..f
            },
            Error::Invalid,
        ),
        (s, Error::Invalid),
        (k, Error::Invalid),
        (
            FileRange {
                volume: [0x55; 16],
                ..f
            },
            Error::NotFound,
        ),
        (FileRange { owner: 8, ..f }, Error::NotFound),
        (
            FileRange {
                object: ROOT_OBJ,
                ..f
            },
            Error::NotFound,
        ),
    ];
    for (file, error) in bad {
        cases.push((Reason::FileDamaged, Some(file), error));
    }
    let n = p.last_commit();
    p.disk_mut().start_attempts();
    for (reason, file, error) in cases {
        let got = p.record_health(reason, file.as_ref(), T);
        assert_eq!(got, Err(error), "{reason:?} {file:?}");
    }
    let ops = p.disk_mut().take_attempts();
    assert!(
        ops.iter().all(|a| matches!(a, Attempt::Read(..))),
        "{ops:?}"
    );
    // An owner change since the event leaves no recipient to name.
    p.set_owner(v, f.object, 8, 8, T).unwrap();
    p.commit(T).unwrap();
    assert_eq!(
        p.record_health(Reason::FileDamaged, Some(&f), T),
        Err(Error::NotFound)
    );
    assert_eq!(p.last_commit(), n + 1);
    assert!(p.events_since(0).all(|a| !a.reason.health()));
    assert_eq!(p.dropped_diagnostics(), 0);
}

#[test]
fn an_owner_has_bounded_room_and_others_keep_theirs() {
    let mut p = fresh(64 << 20);
    let (v, f) = owned(&mut p, "home/a", VolumeKind::File, 7);
    let (_, g) = owned(&mut p, "home/b", VolumeKind::File, 9);
    let mut files = alloc::vec![f];
    for i in 1..=OWNER_ROOM {
        files.push(sibling(&mut p, v, &f, format!("f{i}").as_bytes()));
    }
    for file in &files[..OWNER_ROOM] {
        assert_eq!(
            p.record_health(Reason::FileDamaged, Some(file), T),
            Ok(Recorded)
        );
    }
    // The latest ring entry covers a dropped notice in the same hour, as
    // for any administrative entry. The next hour gets its own.
    let full = &files[OWNER_ROOM];
    let seq = p.events_since(0).last().unwrap().seq;
    assert_eq!(
        p.record_health(Reason::FileDamaged, Some(full), T),
        Ok(Dropped)
    );
    assert_eq!(p.events_since(seq).count(), 0);
    let later = T + HOUR;
    assert_eq!(
        p.record_health(Reason::FileDamaged, Some(full), later),
        Ok(Dropped)
    );
    // The ring holds the event, without a notice.
    let a = *p.events_since(seq).next().unwrap();
    assert_eq!((a.reason, a.owner, a.utc), (Reason::FileDamaged, 7, later));
    assert_eq!(p.notice_file(7, a.seq), None);
    assert_eq!(
        p.record_health(Reason::FileDamaged, Some(&g), later),
        Ok(Recorded)
    );
    // Another owner's entry in the same hour covers nobody else's event.
    assert_eq!(
        p.record_health(Reason::FileDamaged, Some(full), later),
        Ok(Dropped)
    );
    let b = *p.events_since(0).last().unwrap();
    assert_eq!((b.reason, b.owner, b.utc), (Reason::FileDamaged, 7, later));
    assert_eq!(p.notice_file(7, b.seq), None);
    let p = reopen(p);
    assert_eq!(p.dropped_diagnostics(), 3);
    assert!(p.notice(9).is_some());
    let mine = p
        .history
        .records
        .ledger
        .notices
        .range((7, 0)..=(7, u64::MAX));
    assert_eq!(mine.count(), OWNER_ROOM);
}
