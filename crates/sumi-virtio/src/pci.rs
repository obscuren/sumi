//! Finding a modern virtio device's configuration structures through its PCI capabilities
//! (virtio 1.x §4.1.4), and its MSI-X capability.
//!
//! Configuration space is untrusted: [`Caps::parse`] checks every pointer and length, and a
//! malformed list is a [`VirtioError`], never a panic or an endless walk. The walk visits each
//! dword-aligned offset at most once (a pointer back to one already visited is a loop), so it
//! takes at most 48 steps.

use crate::VirtioError;

/// The status register (16 bits) and its "capabilities list" bit.
const STATUS: u8 = 0x06;
const STATUS_CAPABILITIES: u32 = 1 << 4;
/// The capabilities pointer (8 bits; its low 2 bits are reserved).
const CAPABILITIES_POINTER: u8 = 0x34;
/// The first offset after the type 0 header: no capability lies below it.
const FIRST_CAPABILITY: u8 = 0x40;

/// Capability ids.
const CAP_VENDOR: u8 = 0x09;
const CAP_MSIX: u8 = 0x11;

/// `cfg_type` values of `struct virtio_pci_cap` that this crate uses; the PCI configuration
/// access (5), shared memory (8) and vendor (9) capabilities, and unknown types, are skipped.
const TYPE_COMMON: u8 = 1;
const TYPE_NOTIFY: u8 = 2;
const TYPE_ISR: u8 = 3;
const TYPE_DEVICE: u8 = 4;

/// The length of `struct virtio_pci_cap`, and of `struct virtio_pci_notify_cap` (which adds
/// `notify_off_multiplier`).
const VIRTIO_CAP_LEN: u16 = 16;
const NOTIFY_CAP_LEN: u16 = 20;
/// The MSI-X capability: id, next, message control, table offset/BIR, PBA offset/BIR.
const MSIX_CAP_LEN: u16 = 12;
/// The highest BAR index; virtio reserves 6 and 7.
const LAST_BAR: u8 = 5;

/// A structure inside a BAR: `length` bytes at `offset`. Both come from the device: check
/// [`Region::fits`] against the BAR's size before mapping or touching it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    /// The BAR index, 0–5.
    pub bar: u8,
    pub offset: u32,
    pub length: u32,
}

impl Region {
    /// Whether the region lies inside a BAR of `bar_size` bytes (`offset + length <=
    /// bar_size`, computed without overflow).
    pub fn fits(&self, bar_size: u64) -> bool {
        u64::from(self.offset) + u64::from(self.length) <= bar_size
    }
}

/// The MSI-X capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Msix {
    /// The capability's own offset in configuration space: its message control register, at
    /// `cap + 2`, holds the enable bit.
    pub cap: u8,
    /// The BAR holding the table, 0–5.
    pub table_bar: u8,
    /// The table's offset in that BAR (8-aligned).
    pub table_offset: u32,
    /// The number of table entries, 1–2048.
    pub entries: u16,
}

/// Where a modern virtio device keeps its configuration structures, and its MSI-X table.
///
/// Every value comes from the device and is untrusted: a driver checks each region against
/// its BAR ([`Region::fits`]) and computes a queue's notify address with
/// [`Caps::notify_at`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    pub common: Region,
    pub notify: Region,
    /// A queue's notify address is `notify.offset + queue_notify_off × notify_off_multiplier`.
    pub notify_off_multiplier: u32,
    pub isr: Region,
    pub device: Region,
    pub msix: Msix,
}

impl Caps {
    /// Where, in the notify region's BAR, the driver writes (16 bits) to notify the queue whose
    /// `queue_notify_off` is `queue_notify_off`: `notify.offset + queue_notify_off ×
    /// notify_off_multiplier`, or `None` unless the 2 bytes there lie inside the notify region
    /// (computed in `u64`, so nothing wraps). The region itself must still fit its BAR.
    pub fn notify_at(&self, queue_notify_off: u16) -> Option<u64> {
        // At most (2^16 − 1) × (2^32 − 1) + 2 < 2^49: no overflow.
        let within = u64::from(queue_notify_off) * u64::from(self.notify_off_multiplier);
        (within + 2 <= u64::from(self.notify.length))
            .then(|| u64::from(self.notify.offset) + within)
    }

    /// Walks the function's capability list. `read_config(offset)` returns the configuration
    /// dword at `offset`, which is always a multiple of 4.
    ///
    /// Of several capabilities of one type, the first in the list is used (virtio 1.x
    /// §4.1.4); a virtio capability naming a reserved BAR (6 or 7) is ignored. All four
    /// virtio structures and MSI-X must be present ([`VirtioError::MissingCapability`]). A
    /// capability of a type this crate uses that is shorter than its structure or runs past
    /// offset 0xFF, or an MSI-X table in BAR 6 or 7, is [`VirtioError::BadCapability`]; a
    /// pointer below 0x40 or back to a capability already visited is
    /// [`VirtioError::BadCapabilityList`].
    pub fn parse(read_config: impl Fn(u8) -> u32) -> Result<Caps, VirtioError> {
        let byte = |offset: u8| (read_config(offset & !3) >> ((offset & 3) * 8)) as u8;
        if read_config(STATUS & !3) >> 16 & STATUS_CAPABILITIES == 0 {
            return Err(VirtioError::NoCapabilities);
        }
        let mut at = byte(CAPABILITIES_POINTER) & !3;
        if at == 0 {
            return Err(VirtioError::NoCapabilities);
        }
        let (mut common, mut notify, mut isr, mut device, mut msix) =
            (None, None, None, None, None);
        // Bit n: the dword at 4n has been visited.
        let mut visited = 0u64;
        while at != 0 {
            if at < FIRST_CAPABILITY || visited & 1 << (at / 4) != 0 {
                return Err(VirtioError::BadCapabilityList);
            }
            visited |= 1 << (at / 4);
            let header = read_config(at);
            let [id, next, len, cfg_type] = header.to_le_bytes();
            // `at` is at most 0xFC, so these sums stay well inside u16.
            let fits = |need: u16| u16::from(at) + need <= 0x100;
            match id {
                CAP_VENDOR => {
                    let slot = match cfg_type {
                        TYPE_COMMON => &mut common,
                        TYPE_NOTIFY => &mut notify,
                        TYPE_ISR => &mut isr,
                        TYPE_DEVICE => &mut device,
                        _ => {
                            at = next & !3;
                            continue;
                        }
                    };
                    let need = if cfg_type == TYPE_NOTIFY {
                        NOTIFY_CAP_LEN
                    } else {
                        VIRTIO_CAP_LEN
                    };
                    if u16::from(len) < need || !fits(need) {
                        return Err(VirtioError::BadCapability);
                    }
                    // Fits: `at + 16 <= 0x100` (or `+ 20`), so every read is in range.
                    let region = Region {
                        bar: read_config(at + 4) as u8,
                        offset: read_config(at + 8),
                        length: read_config(at + 12),
                    };
                    if region.bar <= LAST_BAR && slot.is_none() {
                        let multiplier = if cfg_type == TYPE_NOTIFY {
                            read_config(at + 16)
                        } else {
                            0
                        };
                        *slot = Some((region, multiplier));
                    }
                }
                CAP_MSIX => {
                    if !fits(MSIX_CAP_LEN) {
                        return Err(VirtioError::BadCapability);
                    }
                    let control = (header >> 16) as u16;
                    let table = read_config(at + 4);
                    let table_bar = (table & 7) as u8;
                    if table_bar > LAST_BAR {
                        return Err(VirtioError::BadCapability);
                    }
                    msix.get_or_insert(Msix {
                        cap: at,
                        table_bar,
                        table_offset: table & !7,
                        entries: (control & 0x7FF) + 1,
                    });
                }
                _ => {}
            }
            at = next & !3;
        }
        match (common, notify, isr, device, msix) {
            (
                Some((common, _)),
                Some((notify, multiplier)),
                Some((isr, _)),
                Some((device, _)),
                Some(msix),
            ) => Ok(Caps {
                common,
                notify,
                notify_off_multiplier: multiplier,
                isr,
                device,
                msix,
            }),
            _ => Err(VirtioError::MissingCapability),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    /// The configuration space of QEMU's `virtio-blk-pci,disable-legacy=on` at 00:03.0 as this
    /// project's QEMU presents it (q35, OVMF, `xtask/src/qemu.rs`), recorded on 2026-12-07 by
    /// reading its 64 dwords through the kernel's `pci::config_read` at boot.
    ///
    /// Capabilities: MSI-X at 0x98 (5 entries, table in BAR 1 at 0, PBA at 0x800) → PCI
    /// configuration access (type 5) at 0x84 → notify at 0x70 (multiplier 4) → device at 0x60
    /// → ISR at 0x50 → common at 0x40, all four in BAR 4.
    pub(crate) const QEMU_VIRTIO_BLK: [u32; 64] = [
        0x10421af4, 0x00100007, 0x01000001, 0x00000000, // 00
        0x00000000, 0x81085000, 0x00000000, 0x00000000, // 10
        0x0000000c, 0x000000c0, 0x00000000, 0x11001af4, // 20
        0x00000000, 0x00000098, 0x00000000, 0x0000010b, // 30
        0x01100009, 0x00000004, 0x00000000, 0x00001000, // 40
        0x03104009, 0x00000004, 0x00001000, 0x00001000, // 50
        0x04105009, 0x00000004, 0x00002000, 0x00001000, // 60
        0x02146009, 0x00000004, 0x00003000, 0x00001000, // 70
        0x00000004, 0x05147009, 0x00000000, 0x00000000, // 80
        0x00000000, 0x00000000, 0x00048411, 0x00000001, // 90
        0x00000801, 0x00000000, 0x00000000, 0x00000000, // a0
        0x00000000, 0x00000000, 0x00000000, 0x00000000, // b0
        0x00000000, 0x00000000, 0x00000000, 0x00000000, // c0
        0x00000000, 0x00000000, 0x00000000, 0x00000000, // d0
        0x00000000, 0x00000000, 0x00000000, 0x00000000, // e0
        0x00000000, 0x00000000, 0x00000000, 0x00000000, // f0
    ];

    fn parse(image: &[u32; 64]) -> Result<Caps, VirtioError> {
        Caps::parse(|offset| {
            assert_eq!(offset % 4, 0, "unaligned read at {offset:#x}");
            image[usize::from(offset) / 4]
        })
    }

    /// Sets byte `at` of `image`.
    fn poke(image: &mut [u32; 64], at: u8, value: u8) {
        let (word, shift) = (usize::from(at) / 4, u32::from(at % 4) * 8);
        image[word] = image[word] & !(0xFF << shift) | u32::from(value) << shift;
    }

    fn region(bar: u8, offset: u32, length: u32) -> Region {
        Region {
            bar,
            offset,
            length,
        }
    }

    #[test]
    fn parses_qemus_virtio_blk() {
        assert_eq!(
            parse(&QEMU_VIRTIO_BLK),
            Ok(Caps {
                common: region(4, 0, 0x1000),
                notify: region(4, 0x3000, 0x1000),
                notify_off_multiplier: 4,
                isr: region(4, 0x1000, 0x1000),
                device: region(4, 0x2000, 0x1000),
                msix: Msix {
                    cap: 0x98,
                    table_bar: 1,
                    table_offset: 0,
                    entries: 5,
                },
            })
        );
    }

    #[test]
    fn regions_must_fit_their_bar() {
        assert!(region(4, 0, 0x1000).fits(0x4000));
        assert!(region(4, 0x3000, 0x1000).fits(0x4000));
        assert!(region(4, 0, 0).fits(0));
        assert!(!region(4, 0x3000, 0x1001).fits(0x4000));
        assert!(!region(4, 0x4000, 1).fits(0x4000));
        // No wrap: u32::MAX + u32::MAX is computed in u64.
        assert!(!region(4, u32::MAX, u32::MAX).fits(u64::from(u32::MAX)));
        assert!(region(4, u32::MAX, u32::MAX).fits(2 * u64::from(u32::MAX)));
    }

    #[test]
    fn notify_addresses_are_checked() {
        let caps = parse(&QEMU_VIRTIO_BLK).expect("parses");
        // QEMU: multiplier 4, a 4 KiB notify region at 0x3000.
        assert_eq!(caps.notify_at(0), Some(0x3000));
        assert_eq!(caps.notify_at(3), Some(0x300C));
        // The last 2 bytes of the region, and one past.
        assert_eq!(caps.notify_at(1023), Some(0x3FFC));
        let mut caps = caps;
        caps.notify_off_multiplier = 2;
        assert_eq!(caps.notify_at(2047), Some(0x3FFE));
        assert_eq!(caps.notify_at(2048), None);
        // A huge multiplier or offset never wraps.
        caps.notify_off_multiplier = u32::MAX;
        assert_eq!(caps.notify_at(u16::MAX), None);
        assert_eq!(caps.notify_at(0), Some(0x3000));
        caps.notify = region(4, u32::MAX, u32::MAX);
        caps.notify_off_multiplier = 0;
        assert_eq!(caps.notify_at(7), Some(u64::from(u32::MAX)));
        // A region shorter than one 16-bit write.
        caps.notify = region(4, 0, 1);
        assert_eq!(caps.notify_at(0), None);
    }

    #[test]
    fn no_capability_list() {
        let mut image = QEMU_VIRTIO_BLK;
        poke(&mut image, 0x06, 0x00); // status: no capabilities
        assert_eq!(parse(&image), Err(VirtioError::NoCapabilities));
        let mut image = QEMU_VIRTIO_BLK;
        poke(&mut image, 0x34, 0x00);
        assert_eq!(parse(&image), Err(VirtioError::NoCapabilities));
    }

    #[test]
    fn the_pointer_low_bits_are_ignored() {
        let mut image = QEMU_VIRTIO_BLK;
        poke(&mut image, 0x34, 0x9B);
        poke(&mut image, 0x99, 0x86);
        assert_eq!(parse(&image), parse(&QEMU_VIRTIO_BLK));
    }

    #[test]
    fn a_loop_in_the_list_is_an_error() {
        let mut image = QEMU_VIRTIO_BLK;
        poke(&mut image, 0x41, 0x98); // common → back to MSI-X
        assert_eq!(parse(&image), Err(VirtioError::BadCapabilityList));
        let mut image = QEMU_VIRTIO_BLK;
        poke(&mut image, 0x99, 0x98); // MSI-X → itself
        assert_eq!(parse(&image), Err(VirtioError::BadCapabilityList));
    }

    #[test]
    fn a_pointer_into_the_header_is_an_error() {
        // (0 is not one: it ends the list.)
        for to in [0x04, 0x10, 0x3C] {
            let mut image = QEMU_VIRTIO_BLK;
            poke(&mut image, 0x51, to);
            assert_eq!(
                parse(&image),
                Err(VirtioError::BadCapabilityList),
                "{to:#x}"
            );
        }
    }

    #[test]
    fn a_capability_past_the_end_is_an_error() {
        // A virtio capability at 0xFC (16 bytes would run to 0x10B), and an MSI-X one at 0xF8.
        let mut image = QEMU_VIRTIO_BLK;
        poke(&mut image, 0x41, 0xFC);
        image[0xFC / 4] = 0x0110_0009;
        assert_eq!(parse(&image), Err(VirtioError::BadCapability));
        let mut image = QEMU_VIRTIO_BLK;
        poke(&mut image, 0x41, 0xF8);
        image[0xF8 / 4] = 0x0004_0011;
        assert_eq!(parse(&image), Err(VirtioError::BadCapability));
        // The notify capability's multiplier would lie past the end.
        let mut image = QEMU_VIRTIO_BLK;
        poke(&mut image, 0x41, 0xF0);
        image[0xF0 / 4..].copy_from_slice(&[0x0214_0009, 4, 0x3000, 0x1000]);
        assert_eq!(parse(&image), Err(VirtioError::BadCapability));
    }

    #[test]
    fn a_short_capability_is_an_error() {
        let mut image = QEMU_VIRTIO_BLK;
        poke(&mut image, 0x42, 12); // common: 12 bytes
        assert_eq!(parse(&image), Err(VirtioError::BadCapability));
        let mut image = QEMU_VIRTIO_BLK;
        poke(&mut image, 0x72, 16); // notify without its multiplier
        assert_eq!(parse(&image), Err(VirtioError::BadCapability));
        // A short capability of a kind this crate does not use is skipped.
        let mut image = QEMU_VIRTIO_BLK;
        poke(&mut image, 0x86, 2);
        assert_eq!(parse(&image), parse(&QEMU_VIRTIO_BLK));
    }

    #[test]
    fn unknown_types_and_reserved_bars_are_skipped() {
        // The PCI-access capability (type 5) as an unknown type: skipped, as type 5 is.
        let mut image = QEMU_VIRTIO_BLK;
        poke(&mut image, 0x87, 0x42);
        assert_eq!(parse(&image), parse(&QEMU_VIRTIO_BLK));
        // The only ISR capability with an unknown type: missing.
        let mut image = QEMU_VIRTIO_BLK;
        poke(&mut image, 0x53, 0x07);
        assert_eq!(parse(&image), Err(VirtioError::MissingCapability));
        // The only device capability in a reserved BAR (6): ignored, so missing.
        let mut image = QEMU_VIRTIO_BLK;
        poke(&mut image, 0x64, 6);
        assert_eq!(parse(&image), Err(VirtioError::MissingCapability));
        // No MSI-X: the list starts at the PCI-access capability.
        let mut image = QEMU_VIRTIO_BLK;
        poke(&mut image, 0x34, 0x84);
        assert_eq!(parse(&image), Err(VirtioError::MissingCapability));
    }

    #[test]
    fn an_msix_table_in_an_impossible_bar_is_an_error() {
        let mut image = QEMU_VIRTIO_BLK;
        poke(&mut image, 0x9C, 0x07);
        assert_eq!(parse(&image), Err(VirtioError::BadCapability));
    }

    #[test]
    fn the_first_capability_of_a_type_wins() {
        // The PCI-access capability (listed before the real notify one) turned into a notify
        // capability in BAR 2: it is the one used.
        let mut image = QEMU_VIRTIO_BLK;
        poke(&mut image, 0x87, 2);
        poke(&mut image, 0x88, 2);
        image[0x8C / 4] = 0x40;
        image[0x90 / 4] = 0x80;
        image[0x94 / 4] = 8;
        let caps = parse(&image).unwrap();
        assert_eq!(caps.notify, region(2, 0x40, 0x80));
        assert_eq!(caps.notify_off_multiplier, 8);
    }

    /// xorshift64*: deterministic, so a failure reproduces.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    #[test]
    fn random_images_never_panic() {
        let mut rng = Rng(0x5EED_0B1C);
        let mut outcomes = Vec::new();
        for _ in 0..10_000 {
            let mut image = [0u32; 64];
            for word in &mut image {
                *word = rng.next() as u32;
            }
            // Mostly with a capability list, its pointers and types often plausible.
            if rng.below(4) != 0 {
                poke(&mut image, 0x06, 0x10);
            }
            for _ in 0..rng.below(48) {
                let at = 0x40 + 4 * rng.below(48) as u8;
                poke(&mut image, at, [0x09, 0x11, rng.next() as u8][rng.below(3)]);
                poke(&mut image, at + 2, [16, 20, rng.next() as u8][rng.below(3)]);
                poke(&mut image, at + 3, 1 + rng.below(5) as u8);
            }
            outcomes.push(parse(&image));
        }
        // The images reach past the first checks.
        assert!(outcomes.contains(&Err(VirtioError::BadCapabilityList)));
        assert!(outcomes.contains(&Err(VirtioError::MissingCapability)));
    }

    #[test]
    fn random_mutations_never_panic() {
        let mut rng = Rng(0x5EED_0B1D);
        let mut ok = 0;
        for _ in 0..10_000 {
            let mut image = QEMU_VIRTIO_BLK;
            for _ in 0..1 + rng.below(4) {
                let at = match rng.below(3) {
                    // The pointer, or a byte of a capability.
                    0 => 0x34,
                    1 => 0x40 + rng.below(0x70) as u8,
                    _ => rng.next() as u8,
                };
                poke(&mut image, at, rng.next() as u8);
            }
            ok += usize::from(parse(&image).is_ok());
        }
        assert!(ok > 0);
    }
}
