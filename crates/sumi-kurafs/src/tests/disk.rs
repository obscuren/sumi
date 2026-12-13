use crate::sim::{Rng, SimDisk};
use crate::{Disk, DiskError, Partition, SECTOR};
use std::vec;
use std::vec::Vec;

#[test]
fn flushed_writes_survive_a_cut() {
    let (mut whole, mut torn, mut absent) = (0, 0, 0);
    let a = [0xAAu8; 1024];
    let b = [0xBBu8; 2048]; // four sectors
    for seed in 0..200u64 {
        let mut d = SimDisk::new(1 << 20);
        d.write(0, &a).unwrap();
        d.flush().unwrap();
        d.write(4096, &b).unwrap();
        let cut = d.power_cut(&mut Rng::new(seed + 1));
        assert_eq!(
            &cut.image()[..1024],
            &a[..],
            "flushed write lost (seed {seed})"
        );
        let sectors = (0..4)
            .filter(|s| cut.image()[4096 + s * SECTOR..4096 + (s + 1) * SECTOR] == [0xBBu8; SECTOR])
            .count();
        let zeros = (0..4)
            .filter(|s| cut.image()[4096 + s * SECTOR..4096 + (s + 1) * SECTOR] == [0u8; SECTOR])
            .count();
        assert_eq!(
            sectors + zeros,
            4,
            "a sector is neither new nor old (seed {seed})"
        );
        match sectors {
            4 => whole += 1,
            0 => absent += 1,
            _ => torn += 1,
        }
    }
    assert!(
        whole > 0 && torn > 0 && absent > 0,
        "{whole} {torn} {absent}"
    );
}

#[test]
fn reads_see_the_cache_and_a_cut_disk_is_fresh() {
    let mut d = SimDisk::new(1 << 16);
    d.write(512, &[7u8; 512]).unwrap();
    let mut buf = [0u8; 512];
    d.read(512, &mut buf).unwrap();
    assert_eq!(buf, [7u8; 512]);
    assert_eq!(d.writes(), 1);
    let mut cut = d.power_cut(&mut Rng::new(3));
    d.arm_cut_after(0);
    // The cut disk is not armed and its cache is empty: flushing changes nothing.
    let before = cut.image().to_vec();
    cut.flush().unwrap();
    assert_eq!(cut.image(), &before[..]);
    cut.write(0, &[1u8; 512]).unwrap();
}

#[test]
fn armed_cut_stops_the_disk() {
    let mut d = SimDisk::new(1 << 16);
    d.arm_cut_after(2);
    d.write(0, &[1u8; 512]).unwrap();
    d.write(512, &[2u8; 512]).unwrap();
    assert_eq!(d.write(1024, &[3u8; 512]), Err(DiskError::Gone));
    assert_eq!(d.flush(), Err(DiskError::Gone));
    assert_eq!(d.read(0, &mut [0u8; 512]), Err(DiskError::Gone));
    assert_eq!(d.write(0, &[3u8; 512]), Err(DiskError::Gone));
}

#[test]
fn sim_disk_checks_ranges() {
    let mut d = SimDisk::new(4096);
    assert_eq!(d.write(1, &[0u8; 512]), Err(DiskError::Unaligned));
    assert_eq!(d.write(0, &[0u8; 100]), Err(DiskError::Unaligned));
    assert_eq!(d.read(4096, &mut [0u8; 512]), Err(DiskError::OutOfRange));
    assert_eq!(
        d.read(u64::MAX - 511, &mut [0u8; 512]),
        Err(DiskError::OutOfRange)
    );
}

#[test]
fn corrupt_flips_bits() {
    let mut d = SimDisk::from_image(vec![0u8; 4096]);
    d.corrupt(10, &[0xFF, 0x01]);
    assert_eq!(&d.image()[10..12], &[0xFF, 0x01]);
    let mut buf = [0u8; 512];
    d.read(0, &mut buf).unwrap();
    assert_eq!(&buf[10..12], &[0xFF, 0x01]);
}

#[test]
fn rng_is_deterministic_and_bounded() {
    let mut a = Rng::new(9);
    let mut b = Rng::new(9);
    let xs: Vec<u64> = (0..8).map(|_| a.next_u64()).collect();
    let ys: Vec<u64> = (0..8).map(|_| b.next_u64()).collect();
    assert_eq!(xs, ys);
    assert!(xs.windows(2).any(|w| w[0] != w[1]));
    let mut z = Rng::new(0);
    assert_ne!(z.next_u64(), 0);
    for _ in 0..100 {
        assert!(a.below(7) < 7);
    }
    assert_eq!(a.below(0), 0);
    let mut buf = [0u8; 13];
    a.fill(&mut buf);
    assert!(buf.iter().any(|&x| x != 0));
}

#[test]
fn partition_maps_and_bounds() {
    let mut d = SimDisk::new(4 << 20);
    d.write(1 << 20, &[9u8; 512]).unwrap();
    let mut p = Partition::new(d, 1 << 20, 2 << 20).unwrap();
    assert_eq!(p.size(), 2 << 20);
    let mut buf = [0u8; 512];
    p.read(0, &mut buf).unwrap();
    assert_eq!(buf, [9u8; 512]);
    p.write(1024, &[5u8; 1024]).unwrap();
    p.flush().unwrap();
    let mut d = p.into_inner();
    let mut buf = [0u8; 1024];
    d.read((1 << 20) + 1024, &mut buf).unwrap();
    assert_eq!(buf, [5u8; 1024]);
    let mut p = Partition::new(d, 1 << 20, 2 << 20).unwrap();
    assert_eq!(p.read(2 << 20, &mut [0u8; 512]), Err(DiskError::OutOfRange));
    assert_eq!(
        p.write((2 << 20) - 512, &[0u8; 1024]),
        Err(DiskError::OutOfRange)
    );
    assert_eq!(
        p.read(u64::MAX - 511, &mut [0u8; 512]),
        Err(DiskError::OutOfRange)
    );
    assert_eq!(p.read(100, &mut [0u8; 512]), Err(DiskError::Unaligned));
    assert_eq!(p.write(0, &[0u8; 10]), Err(DiskError::Unaligned));
    let d = p.into_inner();
    assert!(matches!(
        Partition::new(d, 3 << 20, 2 << 20),
        Err(DiskError::OutOfRange)
    ));
}

#[test]
fn partition_new_checks_its_arguments() {
    let d = SimDisk::new(1 << 20);
    assert!(matches!(
        Partition::new(d, 100, 512),
        Err(DiskError::Unaligned)
    ));
    let d = SimDisk::new(1 << 20);
    assert!(matches!(
        Partition::new(d, u64::MAX - 511, 1024),
        Err(DiskError::OutOfRange)
    ));
}
