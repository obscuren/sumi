use crate::format::*;
use crate::sim::Rng;
use crate::{BLOCK, DamageKind, Error};
use std::vec;
use std::vec::Vec;

/// Random blocks per run of `decoders_never_panic` (each round feeds the decoders about 7).
const DECODER_ITERS: usize = 100_000;

fn random_ptr(rng: &mut Rng) -> BlockPtr {
    let mut checksum = [0u8; 32];
    rng.fill(&mut checksum);
    BlockPtr {
        addr: 1 + rng.below(1 << 40),
        blocks: 1 + rng.below(32) as u16,
        kind: 1 + rng.below(3) as u8,
        level: rng.below(8) as u8,
        birth: rng.next_u64(),
        csum_alg: CSUM_BLAKE3,
        checksum,
    }
}

fn random_key(rng: &mut Rng) -> Key {
    Key {
        obj: rng.next_u64(),
        ty: rng.below(256) as u8,
        off: rng.next_u64(),
    }
}

fn random_slot(rng: &mut Rng) -> Slot {
    let mut bootstrap = Vec::new();
    for _ in 0..rng.below(BOOTSTRAP_MAX as u64 + 1) {
        bootstrap.push(BootstrapChunk {
            index: rng.next_u64(),
            kind: 1 + rng.below(3) as u8,
            profile: 1 + rng.below(2) as u8,
            stripes: [rng.next_u64(), rng.next_u64()],
        });
    }
    let mut devices = Vec::new();
    for _ in 0..rng.below(DEVICES_MAX as u64 + 1) {
        let mut uuid = [0u8; 16];
        rng.fill(&mut uuid);
        devices.push(DeviceEntry {
            id: rng.next_u64() as u32,
            uuid,
            blocks: rng.next_u64(),
        });
    }
    Slot {
        commit: rng.next_u64(),
        time_ns: rng.next_u64(),
        compat: rng.next_u64(),
        ro_compat: rng.next_u64(),
        incompat: rng.next_u64(),
        chunk_root: random_ptr(rng),
        pool_root: random_ptr(rng),
        bootstrap,
        devices,
    }
}

fn random_label(rng: &mut Rng) -> Label {
    let mut pool_uuid = [0u8; 16];
    rng.fill(&mut pool_uuid);
    Label {
        version: FORMAT_VERSION,
        pool_uuid,
        pool_blocks: rng.next_u64(),
        chunk_blocks: rng.next_u64(),
        created_ns: rng.next_u64(),
    }
}

/// Keys in strictly ascending order.
fn ascending_keys(rng: &mut Rng, n: usize) -> Vec<Key> {
    let mut obj = rng.below(1000);
    let mut keys = Vec::new();
    for _ in 0..n {
        obj += 1 + rng.below(1000);
        keys.push(Key {
            obj,
            ty: rng.below(256) as u8,
            off: rng.next_u64(),
        });
    }
    keys
}

fn random_leaf(rng: &mut Rng, tree: u64) -> Node {
    let mut items = Vec::new();
    let mut used = NODE_HEADER;
    let mut obj = rng.below(1000);
    loop {
        let len = rng.below(VALUE_MAX as u64 + 1) as usize;
        if used + ITEM_HEAD + len > BLOCK {
            break;
        }
        used += ITEM_HEAD + len;
        obj += 1 + rng.below(1000);
        let mut value = vec![0u8; len];
        rng.fill(&mut value);
        items.push((
            Key {
                obj,
                ty: rng.below(256) as u8,
                off: rng.next_u64(),
            },
            value,
        ));
        if rng.below(50) == 0 {
            break;
        }
    }
    Node::Leaf {
        tree,
        birth: rng.next_u64(),
        items,
    }
}

fn random_interior(rng: &mut Rng, tree: u64) -> Node {
    let n = 1 + rng.below(INTERIOR_MAX as u64) as usize;
    let items = ascending_keys(rng, n)
        .into_iter()
        .map(|k| (k, random_ptr(rng)))
        .collect();
    Node::Interior {
        tree,
        birth: rng.next_u64(),
        level: 1 + rng.below(MAX_HEIGHT as u64 - 1) as u8,
        items,
    }
}

#[test]
fn pointer_round_trip_and_reserved() {
    let mut rng = Rng::new(0x5107);
    for _ in 0..2000 {
        let p = random_ptr(&mut rng);
        let mut b = [0u8; 96];
        p.encode(&mut b);
        assert_eq!(BlockPtr::decode(&b), Ok(p));
        let mut b2 = [0u8; 96];
        BlockPtr::decode(&b).unwrap().encode(&mut b2);
        assert_eq!(b, b2);
        // reserved bytes
        for at in [56usize, 70, 84, 21, 22, 23, 90] {
            let mut bad = b;
            bad[at] = 1;
            assert_eq!(BlockPtr::decode(&bad), Err(DamageKind::Decode), "byte {at}");
        }
        // blocks out of range, unknown checksum algorithm
        let mut bad = b;
        bad[8..10].copy_from_slice(&33u16.to_le_bytes());
        assert_eq!(BlockPtr::decode(&bad), Err(DamageKind::Decode));
        let mut bad = b;
        bad[8..10].copy_from_slice(&0u16.to_le_bytes());
        assert_eq!(BlockPtr::decode(&bad), Err(DamageKind::Decode));
        let mut bad = b;
        bad[20] = 2;
        assert_eq!(BlockPtr::decode(&bad), Err(DamageKind::Decode));
        let mut bad = b;
        bad[0..8].copy_from_slice(&0u64.to_le_bytes());
        assert_eq!(BlockPtr::decode(&bad), Err(DamageKind::Decode));
    }
    // the null pointer is all zeros and round-trips
    let mut b = [0u8; 96];
    BlockPtr::NULL.encode(&mut b);
    assert_eq!(b, [0u8; 96]);
    assert!(BlockPtr::decode(&b).unwrap().is_null());
    // null with an address, or an address with no blocks
    let mut bad = [0u8; 96];
    bad[0] = 1;
    assert_eq!(BlockPtr::decode(&bad), Err(DamageKind::Decode));
    let mut bad = [0u8; 96];
    bad[8] = 1;
    assert_eq!(BlockPtr::decode(&bad), Err(DamageKind::Decode));
}

#[test]
fn key_round_trip_and_order() {
    let mut rng = Rng::new(0x4e1);
    for _ in 0..1000 {
        let k = random_key(&mut rng);
        let mut b = [0u8; 17];
        k.encode(&mut b);
        assert_eq!(Key::decode(&b), k);
    }
    let a = Key {
        obj: 1,
        ty: 9,
        off: 9,
    };
    let b = Key {
        obj: 2,
        ty: 0,
        off: 0,
    };
    let c = Key {
        obj: 2,
        ty: 1,
        off: 0,
    };
    let d = Key {
        obj: 2,
        ty: 1,
        off: 1,
    };
    assert!(a < b && b < c && c < d);
}

#[test]
fn slot_and_label_checksums() {
    let mut rng = Rng::new(0xc5);
    let label = random_label(&mut rng);
    let enc = label.encode();
    assert_eq!(&enc[0..8], b"KURAFS\0L");
    assert_eq!(Label::decode(&enc), Ok(label));
    for bit in 0..BLOCK * 8 {
        let mut bad = enc;
        bad[bit / 8] ^= 1 << (bit % 8);
        assert!(Label::decode(&bad).is_err(), "label bit {bit}");
    }
    let slot = random_slot(&mut rng);
    let enc = slot.encode().unwrap();
    assert_eq!(&enc[0..8], b"KURAFS\0S");
    assert_eq!(Slot::decode(&enc), Ok(slot.clone()));
    for bit in 0..BLOCK * 8 {
        let mut bad = enc;
        bad[bit / 8] ^= 1 << (bit % 8);
        assert!(Slot::decode(&bad).is_err(), "slot bit {bit}");
    }
    // a label is not a slot and the other way round
    assert!(Slot::decode(&label.encode()).is_err());
    assert!(Label::decode(&enc).is_err());
    // too many bootstrap chunks or devices cannot be encoded
    let mut big = slot.clone();
    big.bootstrap = vec![
        BootstrapChunk {
            index: 1,
            kind: 1,
            profile: 2,
            stripes: [1, 2]
        };
        BOOTSTRAP_MAX + 1
    ];
    assert_eq!(big.encode(), Err(Error::TooBig));
    let mut big = slot;
    big.devices = vec![
        DeviceEntry {
            id: 1,
            uuid: [0; 16],
            blocks: 1
        };
        DEVICES_MAX + 1
    ];
    assert_eq!(big.encode(), Err(Error::TooBig));
}

#[test]
fn slot_counts_over_the_limit_are_refused() {
    let mut rng = Rng::new(0xc0);
    let mut enc = random_slot(&mut rng).encode().unwrap();
    for at in [SLOT_BOOTSTRAP_COUNT, SLOT_DEVICE_COUNT] {
        enc[at] = 9;
        reseal(&mut enc);
        assert_eq!(Slot::decode(&enc), Err(DamageKind::Decode));
        enc[at] = 0;
        reseal(&mut enc);
        assert!(Slot::decode(&enc).is_ok());
    }
}

fn reseal(b: &mut [u8; BLOCK]) {
    let h = blake3::hash(&b[..BLOCK - 32]);
    b[BLOCK - 32..].copy_from_slice(h.as_bytes());
}

#[test]
fn node_round_trip() {
    let mut rng = Rng::new(0x20de);
    for i in 0..300 {
        let tree = 256 + i;
        let leaf = random_leaf(&mut rng, tree);
        let enc = leaf.encode().unwrap();
        assert_eq!(&enc[0..4], b"KRND");
        assert_eq!(Node::decode(&enc, tree), Ok(leaf.clone()));
        // the wrong tree
        assert_eq!(Node::decode(&enc, tree + 1), Err(DamageKind::Decode));
        let int = random_interior(&mut rng, tree);
        let enc = int.encode().unwrap();
        assert_eq!(Node::decode(&enc, tree), Ok(int));
    }
    // an empty leaf, a full interior
    let empty = Node::Leaf {
        tree: 2,
        birth: 1,
        items: Vec::new(),
    };
    assert_eq!(Node::decode(&empty.encode().unwrap(), 2), Ok(empty));
    let keys = ascending_keys(&mut rng, INTERIOR_MAX);
    let full = Node::Interior {
        tree: 2,
        birth: 1,
        level: 1,
        items: keys
            .into_iter()
            .map(|k| (k, random_ptr(&mut rng)))
            .collect(),
    };
    assert_eq!(Node::decode(&full.encode().unwrap(), 2), Ok(full.clone()));
    // does not fit: values too long, too many, 36 interior entries
    let keys = ascending_keys(&mut rng, 5);
    let items: Vec<_> = keys
        .into_iter()
        .map(|k| (k, vec![7u8; VALUE_MAX]))
        .collect();
    let leaf = Node::Leaf {
        tree: 2,
        birth: 1,
        items,
    };
    assert_eq!(leaf.encode(), Err(Error::TooBig));
    let one = Node::Leaf {
        tree: 2,
        birth: 1,
        items: vec![(random_key(&mut rng), vec![0u8; VALUE_MAX + 1])],
    };
    assert_eq!(one.encode(), Err(Error::TooBig));
    let keys = ascending_keys(&mut rng, INTERIOR_MAX + 1);
    let over = Node::Interior {
        tree: 2,
        birth: 1,
        level: 1,
        items: keys
            .into_iter()
            .map(|k| (k, random_ptr(&mut rng)))
            .collect(),
    };
    assert_eq!(over.encode(), Err(Error::TooBig));
    // unsorted and duplicate keys cannot be encoded
    let k = Key {
        obj: 5,
        ty: 1,
        off: 0,
    };
    let dup = Node::Leaf {
        tree: 2,
        birth: 1,
        items: vec![(k, vec![]), (k, vec![])],
    };
    assert_eq!(dup.encode(), Err(Error::Invalid));
}

#[test]
fn node_structure_is_checked() {
    let mut rng = Rng::new(0xbad);
    let keys = ascending_keys(&mut rng, 3);
    let leaf = Node::Leaf {
        tree: 2,
        birth: 1,
        items: keys.iter().map(|&k| (k, vec![1u8, 2, 3, 4])).collect(),
    };
    let enc = leaf.encode().unwrap();
    // swap two item heads' keys: unsorted
    let mut bad = enc;
    let (h0, h1) = (NODE_HEADER, NODE_HEADER + ITEM_HEAD);
    for i in 0..17 {
        bad.swap(h0 + i, h1 + i);
    }
    assert_eq!(Node::decode(&bad, 2), Err(DamageKind::Decode));
    // a duplicate key
    let mut bad = enc;
    let first: Vec<u8> = bad[h0..h0 + 17].to_vec();
    bad[h1..h1 + 17].copy_from_slice(&first);
    assert_eq!(Node::decode(&bad, 2), Err(DamageKind::Decode));
    // overlapping values: item 1's offset onto item 0's
    let mut bad = enc;
    let off0 = [bad[h0 + 17], bad[h0 + 18]];
    bad[h1 + 17] = off0[0];
    bad[h1 + 18] = off0[1];
    assert_eq!(Node::decode(&bad, 2), Err(DamageKind::Decode));
    // a value past the end of the block
    let mut bad = enc;
    bad[h0 + 17..h0 + 19].copy_from_slice(&4095u16.to_le_bytes());
    assert_eq!(Node::decode(&bad, 2), Err(DamageKind::Decode));
    // a value inside the item heads
    let mut bad = enc;
    bad[h0 + 17..h0 + 19].copy_from_slice(&40u16.to_le_bytes());
    assert_eq!(Node::decode(&bad, 2), Err(DamageKind::Decode));
    // a value longer than VALUE_MAX
    let mut bad = enc;
    bad[h0 + 19..h0 + 21].copy_from_slice(&1025u16.to_le_bytes());
    assert_eq!(Node::decode(&bad, 2), Err(DamageKind::Decode));
    // nitems past the block
    let mut bad = enc;
    bad[6..8].copy_from_slice(&5000u16.to_le_bytes());
    assert_eq!(Node::decode(&bad, 2), Err(DamageKind::Decode));
    // wrong magic, a level too deep, nonzero reserved bytes
    let mut bad = enc;
    bad[0] = b'X';
    assert_eq!(Node::decode(&bad, 2), Err(DamageKind::Decode));
    let mut bad = enc;
    bad[5] = 1;
    assert_eq!(Node::decode(&bad, 2), Err(DamageKind::Decode));
    let mut bad = enc;
    bad[24] = 1;
    assert_eq!(Node::decode(&bad, 2), Err(DamageKind::Decode));
    // interiors: no entries, level too deep, a bad pointer inside
    let int = random_interior(&mut rng, 2);
    let enc = int.encode().unwrap();
    let mut bad = enc;
    bad[6..8].copy_from_slice(&0u16.to_le_bytes());
    assert_eq!(Node::decode(&bad, 2), Err(DamageKind::Decode));
    let mut bad = enc;
    bad[4] = MAX_HEIGHT as u8;
    assert_eq!(Node::decode(&bad, 2), Err(DamageKind::Decode));
    let mut bad = enc;
    bad[6..8].copy_from_slice(&36u16.to_le_bytes());
    assert_eq!(Node::decode(&bad, 2), Err(DamageKind::Decode));
    let mut bad = enc;
    bad[NODE_HEADER + 17 + 56] = 1; // first pointer's nonce
    assert_eq!(Node::decode(&bad, 2), Err(DamageKind::Decode));
}

/// Anything `Node::decode` accepts has sorted keys and values inside the block.
fn check_node_valid(n: &Node) {
    match n {
        Node::Leaf { items, .. } => {
            assert!(items.windows(2).all(|w| w[0].0 < w[1].0));
            assert!(items.iter().all(|(_, v)| v.len() <= VALUE_MAX));
        }
        Node::Interior { items, level, .. } => {
            assert!(!items.is_empty() && items.len() <= INTERIOR_MAX);
            assert!(*level >= 1 && (*level as usize) < MAX_HEIGHT);
            assert!(items.windows(2).all(|w| w[0].0 < w[1].0));
        }
    }
}

fn iters() -> usize {
    std::env::var("KURAFS_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DECODER_ITERS)
}

fn decoders_never_panic_n(total: usize) {
    let mut rng = Rng::new(0xdec0de);
    let mut done = 0;
    while done < total {
        // pure noise
        let mut b = [0u8; BLOCK];
        rng.fill(&mut b);
        if let Ok(n) = Node::decode(&b, rng.next_u64()) {
            check_node_valid(&n);
        }
        assert!(Slot::decode(&b).is_err());
        assert!(Label::decode(&b).is_err());
        // noise with a plausible node header
        let mut b = [0u8; BLOCK];
        rng.fill(&mut b);
        b[0..4].copy_from_slice(b"KRND");
        b[4] = rng.below(3) as u8;
        b[5] = 0;
        b[6..8].copy_from_slice(&(rng.below(300) as u16).to_le_bytes());
        b[8..16].copy_from_slice(&7u64.to_le_bytes());
        b[24..32].fill(0);
        if let Ok(n) = Node::decode(&b, 7) {
            check_node_valid(&n);
        }
        // mutations of valid blocks
        let valid = [
            random_leaf(&mut rng, 7).encode().unwrap(),
            random_interior(&mut rng, 7).encode().unwrap(),
        ];
        for mut b in valid {
            for _ in 0..1 + rng.below(4) {
                let at = rng.below(BLOCK as u64) as usize;
                b[at] ^= 1 + rng.below(255) as u8;
            }
            if let Ok(n) = Node::decode(&b, 7) {
                check_node_valid(&n);
            }
        }
        let mut sb = random_slot(&mut rng).encode().unwrap();
        let mut lb = random_label(&mut rng).encode();
        for _ in 0..1 + rng.below(3) {
            let at = rng.below(BLOCK as u64) as usize;
            sb[at] ^= 1 + rng.below(255) as u8;
            let at = rng.below(BLOCK as u64) as usize;
            lb[at] ^= 1 + rng.below(255) as u8;
        }
        assert!(Slot::decode(&sb).is_err());
        assert!(Label::decode(&lb).is_err());
        // mutated and re-sealed: structure decides
        reseal(&mut sb);
        reseal(&mut lb);
        if let Ok(s) = Slot::decode(&sb) {
            assert!(s.bootstrap.len() <= BOOTSTRAP_MAX && s.devices.len() <= DEVICES_MAX);
        }
        let _ = Label::decode(&lb);
        done += 7;
    }
}

#[test]
fn decoders_never_panic() {
    decoders_never_panic_n(iters());
}
