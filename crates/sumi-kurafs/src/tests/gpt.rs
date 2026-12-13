use crate::crc32::crc32;
use crate::gpt::{self, ESP_TYPE, GptError, KURA_POOL_TYPE};
use crate::sim::{Rng, SimDisk};
use crate::{BLOCK, Disk, SECTOR};
use std::vec;

fn guid_from_text(text: &str) -> [u8; 16] {
    let hex: std::vec::Vec<u8> = text
        .bytes()
        .filter(|&c| c != b'-')
        .map(|c| (c as char).to_digit(16).unwrap() as u8)
        .collect();
    let b: std::vec::Vec<u8> = hex.chunks(2).map(|p| p[0] << 4 | p[1]).collect();
    let mut g = [0u8; 16];
    g[0..4].copy_from_slice(&[b[3], b[2], b[1], b[0]]);
    g[4..6].copy_from_slice(&[b[5], b[4]]);
    g[6..8].copy_from_slice(&[b[7], b[6]]);
    g[8..16].copy_from_slice(&b[8..16]);
    g
}

#[test]
fn guids_are_mixed_endian() {
    assert_eq!(
        ESP_TYPE,
        guid_from_text("c12a7328-f81f-11d2-ba4b-00a0c93ec93b")
    );
    assert_eq!(ESP_TYPE[0..4], [0x28, 0x73, 0x2a, 0xc1]);
    assert_eq!(
        KURA_POOL_TYPE,
        guid_from_text("8f3c2a71-5b9e-4d0c-a6e1-4b5552414653")
    );
}

#[test]
fn crc32_matches_the_check_value() {
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    assert_eq!(crc32(b""), 0);
}

fn made() -> (SimDisk, (u64, u64)) {
    let mut d = SimDisk::new(64 << 20);
    let r = gpt::write_one(&mut d, &KURA_POOL_TYPE, [1; 16], [2; 16]).unwrap();
    (d, r)
}

#[test]
fn gpt_round_trip() {
    let (mut d, written) = made();
    let found = gpt::find(&mut d, &KURA_POOL_TYPE).unwrap().unwrap();
    assert_eq!(found, written);
    assert_eq!(found.0, 1 << 20);
    let backup_entries = (64u64 << 20) - 33 * SECTOR as u64;
    assert!(found.0 + found.1 <= backup_entries);
    assert!(found.0 + found.1 + BLOCK as u64 > backup_entries);
    assert_eq!(found.1 % BLOCK as u64, 0);
    assert_eq!(gpt::find(&mut d, &ESP_TYPE), Ok(None));
    // The protective MBR.
    assert_eq!(&d.image()[510..512], &[0x55, 0xAA]);
    assert_eq!(d.image()[450], 0xEE);
    assert_eq!(&d.image()[512..520], b"EFI PART");
}

#[test]
fn gpt_falls_back_to_backup() {
    let (mut d, written) = made();
    d.corrupt(512, &[0xFF; 512]); // primary header gone (xor of zeros would leave bytes; use the bytes)
    assert_eq!(gpt::find(&mut d, &KURA_POOL_TYPE), Ok(Some(written)));
    // Zeroing LBA 1 outright (not just xor).
    let (mut d, written) = made();
    let zeros = [0u8; 512];
    d.write(512, &zeros).unwrap();
    d.flush().unwrap();
    assert_eq!(gpt::find(&mut d, &KURA_POOL_TYPE), Ok(Some(written)));
    // Primary entries damaged: the entries CRC fails, the backup serves.
    let (mut d, written) = made();
    d.corrupt(1024 + 40, &[0x01]);
    assert_eq!(gpt::find(&mut d, &KURA_POOL_TYPE), Ok(Some(written)));
    // Both headers damaged.
    let (mut d, _) = made();
    d.corrupt(512 + 40, &[0x01]);
    let last = (64u64 << 20) - 512;
    d.corrupt(last + 40, &[0x01]);
    assert_eq!(gpt::find(&mut d, &KURA_POOL_TYPE), Err(GptError::Damaged));
    // Both zeroed: the protective MBR is still there.
    let (mut d, _) = made();
    d.write(512, &zeros).unwrap();
    d.write(last, &zeros).unwrap();
    d.flush().unwrap();
    assert_eq!(gpt::find(&mut d, &KURA_POOL_TYPE), Err(GptError::Damaged));
    // Nothing at all.
    let mut d = SimDisk::new(1 << 20);
    assert_eq!(gpt::find(&mut d, &KURA_POOL_TYPE), Err(GptError::NoGpt));
}

#[test]
fn gpt_survives_random_images() {
    let mut rng = Rng::new(42);
    for _ in 0..10_000 {
        let mut img = vec![0u8; 64 << 10];
        rng.fill(&mut img);
        let mut d = SimDisk::from_image(img);
        let _ = gpt::find(&mut d, &KURA_POOL_TYPE);
    }
}

#[test]
fn gpt_survives_mutated_tables() {
    // Valid tables with a few random bytes changed (and CRCs often broken): never a panic.
    let mut rng = Rng::new(7);
    let (d, _) = made();
    for _ in 0..100 {
        let mut e = SimDisk::from_image(d.image().to_vec());
        for _ in 0..4 {
            let region = rng.below(4);
            let base = match region {
                0 => 0,
                1 => 512,
                2 => 1024,
                _ => (64u64 << 20) - 33 * 512,
            };
            e.corrupt(base + rng.below(1024), &[(rng.below(255) + 1) as u8]);
        }
        let _ = gpt::find(&mut e, &KURA_POOL_TYPE);
    }
}

#[test]
fn write_one_refuses_small_or_ragged_disks() {
    let mut d = SimDisk::new(1 << 20);
    assert!(gpt::write_one(&mut d, &KURA_POOL_TYPE, [1; 16], [2; 16]).is_err());
    let mut d = SimDisk::new((8 << 20) + 100);
    assert!(gpt::write_one(&mut d, &KURA_POOL_TYPE, [1; 16], [2; 16]).is_err());
}
