//! The disk must see only reads, including when a bad replica could be
//! repaired and a writable store could accept the repair.
use super::*;
use crate::sim::Attempt;
use crate::store::ReplicaFault;

#[test]
fn writable_fallback_and_inspection_leave_each_stripe_untouched() {
    let mut s = store();
    for (kind, ty, blocks) in [
        (Meta, KIND_NODE, 1),
        (System, KIND_NODE, 1),
        (ChunkKind::DataDup, KIND_DATA, crate::BIG),
    ] {
        let bytes = vec![0x4b; usize::from(blocks) * BLOCK];
        let ptr = s.write_new(kind, &bytes, 1, 0, ty, Normal).unwrap();
        s.flush().unwrap();
        let [Some(a), Some(b)] = copies(&s, &ptr) else {
            panic!("missing replica for {kind:?}");
        };
        let offsets = [a * BLOCK as u64, b * BLOCK as u64];
        for (replica, off) in offsets.into_iter().enumerate().rev() {
            // Corrupt the last byte, so a BIG extent must be read in full.
            let last = off + bytes.len() as u64 - 1;
            s.disk_mut().corrupt(last, &[1]);
            s.disk_mut().start_attempts();
            assert_eq!(s.read(&ptr).unwrap(), bytes);
            let read = |i: usize| Attempt::Read(offsets[i], bytes.len());
            let mut expected = vec![read(0)];
            if replica == 0 {
                expected.push(read(1));
            }
            assert_eq!(s.disk_mut().take_attempts(), expected);
            assert!(s.take_events().is_empty());
            s.disk_mut().start_attempts();
            let observed = s.read_all(&ptr).unwrap();
            assert_eq!(observed.bytes.unwrap(), bytes);
            assert_eq!(s.disk_mut().take_attempts(), [read(0), read(1)]);
            assert!(!observed.repaired);
            assert_eq!(observed.faults[1 - replica], None);
            assert_eq!(
                observed.faults[replica],
                Some(ReplicaFault {
                    replica: replica as u8,
                    physical: [a, b][replica],
                    what: DamageKind::Checksum,
                })
            );
            assert!(s.take_events().is_empty());
            assert_ne!(raw(&mut s, [a, b][replica], blocks), bytes);
            assert_eq!(raw(&mut s, [b, a][replica], blocks), bytes);
            s.disk_mut().corrupt(last, &[1]);
        }
    }
}

#[test]
fn replica_faults_remain_distinct_without_a_verified_copy() {
    let mut s = store();
    let bytes = vec![0x31; BLOCK];
    let ptr = s.write_new(Meta, &bytes, 1, 0, KIND_NODE, Normal).unwrap();
    s.flush().unwrap();
    let [Some(a), Some(b)] = copies(&s, &ptr) else {
        panic!("missing metadata replica");
    };
    let failed = |replica, physical, what| {
        Some(ReplicaFault {
            replica,
            physical,
            what,
        })
    };
    let io = DamageKind::Unreadable;
    let checksum = DamageKind::Checksum;
    let first = failed(0, a, io);
    let at = a * BLOCK as u64;
    let other = b * BLOCK as u64;
    s.disk_mut().fail_reads(at, 1);

    for read_only in [false, true] {
        s.set_read_only(read_only);
        s.disk_mut().start_attempts();
        let observed = s.read_all(&ptr).unwrap();
        assert_eq!(observed.faults, [first, None]);
        assert_eq!(observed.bytes.unwrap(), bytes);
        assert!(!observed.repaired);
        assert_eq!(
            s.disk_mut().take_attempts(),
            [Attempt::Read(at, BLOCK), Attempt::Read(other, BLOCK)]
        );
    }
    s.set_read_only(false);
    s.disk_mut().corrupt(other, &[1]);
    s.disk_mut().start_attempts();
    let mixed = s.read_all(&ptr).unwrap();
    assert_eq!(mixed.faults, [first, failed(1, b, checksum)]);
    assert_eq!(mixed.bytes, Err(checksum));
    assert!(!mixed.repaired);
    s.disk_mut().fail_reads(other, 1);
    let both = s.read_all(&ptr).unwrap();
    assert_eq!(both.faults, [first, failed(1, b, io)]);
    assert_eq!(both.bytes, Err(io));
    assert!(!both.repaired);
    assert_eq!(
        s.disk_mut().take_attempts(),
        [
            Attempt::Read(at, BLOCK),
            Attempt::Read(other, BLOCK),
            Attempt::Read(at, BLOCK),
            Attempt::Read(other, BLOCK),
        ]
    );
    assert!(s.take_events().is_empty());
}

#[test]
fn inspection_never_invents_a_replica() {
    let mut s = store();
    let ptr = s
        .write_new(Data, &[7; BLOCK], 2, 0, KIND_DATA, Normal)
        .unwrap();
    let [Some(a), None] = copies(&s, &ptr) else {
        panic!("expected single data");
    };
    let off = a * BLOCK as u64;
    s.disk_mut().corrupt(off, &[1]);
    s.disk_mut().start_attempts();
    let single = s.read_all(&ptr).unwrap();
    assert_eq!(single.bytes, Err(DamageKind::Checksum));
    assert_eq!(
        single.faults,
        [
            Some(ReplicaFault {
                replica: 0,
                physical: a,
                what: DamageKind::Checksum
            }),
            None,
        ]
    );
    assert_eq!(s.disk_mut().take_attempts(), [Attempt::Read(off, BLOCK)]);

    let invalid = BlockPtr {
        csum_alg: u8::MAX,
        ..ptr
    };
    s.disk_mut().start_attempts();
    let evidence = s.read_all(&invalid).unwrap();
    assert_eq!(evidence.bytes, Err(DamageKind::Decode));
    assert_eq!(evidence.faults, [None; 2]);
    assert!(s.disk_mut().take_attempts().is_empty());

    s.disk_mut().arm_cut_after(0);
    assert_eq!(s.disk_mut().write(off, &[0; BLOCK]), Err(DiskError::Gone));
    s.disk_mut().start_attempts();
    assert!(matches!(
        s.read_all(&ptr),
        Err(Error::Disk(DiskError::Gone))
    ));
    assert_eq!(s.disk_mut().take_attempts(), [Attempt::Read(off, BLOCK)]);
    assert!(s.take_events().is_empty());
}
