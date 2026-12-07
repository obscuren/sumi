//! Host tests of BAR sizing against a fake configuration space: QEMU's virtio-blk layout, I/O
//! BARs, absent ones, a 64-bit BAR 5 (no upper half), an access error, and random registers.

use super::*;
use core::cell::RefCell;
use std::vec::Vec;

/// A function's six BAR registers: each reads back `(written & mask) | fixed`, as hardware
/// does (the low bits that say I/O, 64-bit and prefetchable are fixed; the bits below the
/// size read 0). Every access is recorded.
struct Fake {
    regs: RefCell<[u32; BARS]>,
    mask: [u32; BARS],
    fixed: [u32; BARS],
    writes: RefCell<Vec<(u8, u32)>>,
}

impl Fake {
    /// `(value, mask, fixed)` per BAR; `value` includes the fixed bits.
    fn new(bars: [(u32, u32, u32); BARS]) -> Fake {
        Fake {
            regs: RefCell::new(bars.map(|b| b.0)),
            mask: bars.map(|b| b.1),
            fixed: bars.map(|b| b.2),
            writes: RefCell::new(Vec::new()),
        }
    }

    fn index(at: u8) -> usize {
        assert!(
            (BAR0..BAR0 + 24).contains(&at) && at.is_multiple_of(4),
            "access at {at:#x}"
        );
        usize::from((at - BAR0) / 4)
    }

    fn size(&self) -> Result<[Bar; BARS], ()> {
        size_all(
            |at| Ok(self.regs.borrow()[Fake::index(at)]),
            |at, v| {
                let i = Fake::index(at);
                self.writes.borrow_mut().push((at, v));
                self.regs.borrow_mut()[i] = v & self.mask[i] | self.fixed[i];
                Ok(())
            },
        )
    }
}

const ABSENT: (u32, u32, u32) = (0, 0, 0);

#[test]
fn qemus_virtio_blk_layout() {
    // 00:03.0 under QEMU: BAR1 a 4 KiB 32-bit BAR (the MSI-X table), BAR4+5 a 16 KiB 64-bit
    // prefetchable BAR at 0xC0_0000_0000 (the virtio structures).
    let originals = [
        ABSENT,
        (0xFEBD_1000, 0xFFFF_F000, 0),
        ABSENT,
        ABSENT,
        (0x0000_000C, 0xFFFF_C000, 0xC),
        (0x0000_00C0, 0xFFFF_FFFF, 0),
    ];
    let fake = Fake::new(originals);
    let bars = fake.size().unwrap();
    assert_eq!(
        bars,
        [
            Bar::default(),
            Bar {
                kind: BarKind::Mem32,
                base: 0xFEBD_1000,
                size: 0x1000
            },
            Bar::default(),
            Bar::default(),
            Bar {
                kind: BarKind::Mem64,
                base: 0xC0_0000_0000,
                size: 0x4000
            },
            Bar::default(),
        ]
    );
    assert_eq!(
        *fake.regs.borrow(),
        originals.map(|b| b.0),
        "every register restored"
    );
}

#[test]
fn a_64_bit_bar_5_is_refused_not_truncated() {
    // BAR 5 says 64 bits wide, but there is no BAR 6 for its upper half.
    let originals = [
        ABSENT,
        ABSENT,
        ABSENT,
        ABSENT,
        ABSENT,
        (0x8000_0004, 0xFFFF_F000, 0x4),
    ];
    let fake = Fake::new(originals);
    let bars = fake.size().unwrap();
    assert_eq!(bars[5], Bar::default());
    assert_eq!(*fake.regs.borrow(), originals.map(|b| b.0));
    assert!(
        fake.writes.borrow().iter().all(|&(at, _)| at != BAR0 + 20),
        "BAR 5 is not probed"
    );
}

#[test]
fn an_io_bar_decodes_16_bits() {
    // A 32-port I/O BAR at 0xC040 whose upper half is hardwired to 0.
    let originals = [
        (0xC041, 0x0000_FFE0, 1),
        ABSENT,
        ABSENT,
        ABSENT,
        ABSENT,
        ABSENT,
    ];
    let fake = Fake::new(originals);
    let bars = fake.size().unwrap();
    assert_eq!(
        bars[0],
        Bar {
            kind: BarKind::Io,
            base: 0xC040,
            size: 32
        }
    );
    assert_eq!(bars[1..], [Bar::default(); 5]);
    // The same BAR with its upper half writable reads the same.
    let fake = Fake::new([
        (0xC041, 0xFFFF_FFE0, 1),
        ABSENT,
        ABSENT,
        ABSENT,
        ABSENT,
        ABSENT,
    ]);
    assert_eq!(fake.size().unwrap()[0], bars[0]);
}

#[test]
fn absent_bars_are_none() {
    let fake = Fake::new([ABSENT; BARS]);
    assert_eq!(fake.size().unwrap(), [Bar::default(); BARS]);
    // An I/O BAR that sizes to nothing is absent too.
    let fake = Fake::new([(1, 0, 1), ABSENT, ABSENT, ABSENT, ABSENT, ABSENT]);
    assert_eq!(fake.size().unwrap()[0], Bar::default());
}

#[test]
fn an_error_ends_sizing() {
    let r = size_all(|_| Err::<u32, _>("read"), |_, _| Ok(()));
    assert_eq!(r, Err("read"));
    let r = size_all(|_| Ok(0x0000_0000), |_, _| Err("write"));
    assert_eq!(r, Err("write"));
}

#[test]
fn random_registers_never_panic() {
    // Any answers at all: sizing ends, and every BAR it returns is self-consistent.
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x as u32
    };
    for _ in 0..10_000 {
        let bars: [(u32, u32, u32); BARS] = core::array::from_fn(|_| {
            let fixed = next() & 0xF;
            (next() & !0xF | fixed, next(), fixed)
        });
        let sized = Fake::new(bars).size().unwrap();
        if bars[5].0 & 7 == 4 {
            assert_eq!(sized[5], Bar::default(), "a 64-bit BAR 5 is refused");
        }
        for (i, b) in sized.iter().enumerate() {
            match b.kind {
                BarKind::None => assert_eq!((b.base, b.size), (0, 0)),
                BarKind::Io => assert!(b.base <= 0xFFFC && b.size <= 0x1_0000),
                BarKind::Mem32 => assert!(b.base <= u64::from(u32::MAX)),
                BarKind::Mem64 => assert!(i < BARS - 1 && sized[i + 1].kind == BarKind::None),
            }
        }
    }
}
