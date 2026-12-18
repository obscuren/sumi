use super::*;

#[test]
fn reject_torn_noncanonical_or_conflicting_records() {
    let mut row = IntegrityRecord::new(FILE).unwrap();
    row.fault(at(PAGE), PTR, 0, true).unwrap();
    row.fault(at(PAGE * 2), PTR, 1, true).unwrap();
    row.read(FILE, 2, NOW).unwrap();
    row.read(at(4), 2, NOW).unwrap();
    let b = row.encode().unwrap();
    assert_eq!(b.len(), 224);
    assert_eq!(&b[..8], &[1, 0, 2, 2, 42, 0, 0, 0]);
    assert_eq!(&b[120..152], &PTR.checksum);
    for key in [
        Key { obj: 0, ..KEY },
        Key {
            obj: u64::MAX,
            ..KEY
        },
        Key { ty: 37, ..KEY },
        Key { off: 20, ..KEY },
    ] {
        assert_eq!(IntegrityRecord::decode(key, &b), Err(BAD));
    }
    for n in 0..b.len() {
        assert_eq!(IntegrityRecord::decode(KEY, &b[..n]), Err(BAD));
    }
    let reject = |at: usize, bytes: &[u8]| {
        let mut bad = b.clone();
        bad[at..at + bytes.len()].copy_from_slice(bytes);
        assert_eq!(IntegrityRecord::decode(KEY, &bad), Err(BAD), "byte {at}");
    };
    for (i, v) in [
        (0, 2),
        (1, 128),
        (1, 1),
        (1, 2),
        (1, 4),
        (1, 16),
        (1, 32),
        (2, 255),
        (3, 0),
        (48, 0),
        (56, 1),
        (72, 0),
        (80, 1),
        (80, 2),
        (96, 1),
        (104, 0),
        (112, 0),
        (152, 2),
        (153, 4),
        (154, 2),
        (155, 1),
        (156, 2),
        (157, 1),
    ] {
        reject(i, &[v]);
    }
    reject(8, &[0; 16]);
    reject(40, &(MAX_FILE + 1).to_le_bytes());
    reject(56, &u64::MAX.to_le_bytes());
    reject(56, &NOW.to_le_bytes());
    reject(88, &(PAGE + 1).to_le_bytes());
    reject(160, &PAGE.to_le_bytes());
    let mut extra = b;
    extra.push(0);
    assert_eq!(IntegrityRecord::decode(KEY, &extra), Err(BAD));
}
