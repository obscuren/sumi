//! Exercises PCI configuration access, MMIO objects and DMA objects on QEMU's virtio disk
//! (`1af4:1042`, which xtask always puts at `00:03.0`). Exits with 0 if every rule held,
//! otherwise with the number of the first check that failed.
//!
//! Its bootstrap passes the debug log as `debug_log` and the hardware authority as
//! `hardware_authority`.
#![no_std]
#![no_main]

use sumi_rt::{
    Error, HARDWARE_AUTHORITY_RIGHTS, Handle, MAP_EXEC, MAP_WRITE, bootstrap, dma_create,
    dma_create_raw, dma_pin, dma_pin_raw, dma_unpin, handle_close, handle_duplicate, mmio_create,
    pci_config_read, pci_config_read_raw, pci_config_write, pci_config_write_raw, rights,
    vmo_create, vmo_map, vmo_read, vmo_unmap, vmo_write,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

const PAGE: u64 = 4096;
/// Where the disk's registers are mapped.
const AT: u64 = 0x1000_0000;

/// Configuration-space offsets.
const VENDOR: u8 = 0x00;
const DEVICE: u8 = 0x02;
const COMMAND: u8 = 0x04;
const STATUS: u8 = 0x06;
const BAR4: u8 = 0x20;
const BAR5: u8 = 0x24;
const CAPABILITIES: u8 = 0x34;
/// Command register bits.
const MEMORY_SPACE: u32 = 1 << 1;
const BUS_MASTER: u32 = 1 << 2;
/// Status register bit: the function has a capability list.
const HAS_CAPABILITIES: u32 = 1 << 4;
/// A vendor-specific capability: virtio's.
const CAP_VENDOR: u32 = 0x09;

/// The disk's function, found by scanning bus 0 (device 3 by xtask's command line).
fn find_disk(hw: Handle) -> Option<u16> {
    (0..32u16).map(|dev| dev << 3).find(|&bdf| {
        pci_config_read(hw, bdf, VENDOR, 2) == Ok(0x1af4)
            && pci_config_read(hw, bdf, DEVICE, 2) == Ok(0x1042)
    })
}

/// The first virtio capability's BAR and offset, and how much of BAR 4 the virtio
/// capabilities cover (rounded up to whole pages).
fn virtio_regions(hw: Handle, bdf: u16) -> Option<((u32, u32), u64)> {
    let status = pci_config_read(hw, bdf, STATUS, 2).ok()?;
    if status & HAS_CAPABILITIES == 0 {
        return None;
    }
    let mut at = pci_config_read(hw, bdf, CAPABILITIES, 1).ok()? & 0xFC;
    let mut first = None;
    let mut end = 0u64;
    // A capability list has at most 48 entries in 256 bytes; bounded either way.
    for _ in 0..48 {
        if at == 0 {
            break;
        }
        let cap = at as u8;
        let id = pci_config_read(hw, bdf, cap, 1).ok()?;
        let next = pci_config_read(hw, bdf, cap + 1, 1).ok()?;
        if id == CAP_VENDOR {
            // struct virtio_pci_cap: cfg_type at 3, bar at 4, offset at 8, length at 12.
            let cfg_type = pci_config_read(hw, bdf, cap + 3, 1).ok()?;
            let bar = pci_config_read(hw, bdf, cap + 4, 1).ok()?;
            let offset = pci_config_read(hw, bdf, cap + 8, 4).ok()?;
            let length = pci_config_read(hw, bdf, cap + 12, 4).ok()?;
            // Type 5 (PCI configuration access) names no region of its own.
            if (1..=4).contains(&cfg_type) {
                first.get_or_insert((bar, offset));
                if bar == 4 {
                    end = end.max(u64::from(offset) + u64::from(length));
                }
            }
        }
        at = next & 0xFC;
    }
    Some((first?, end.next_multiple_of(PAGE)))
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 1;
    };
    let Some(hw) = boot.take("hardware_authority") else {
        return 2;
    };

    // QEMU virt exposes a Red Hat generic PCIe bridge, q35 an Intel bridge.
    let vendor = if cfg!(target_arch = "aarch64") {
        0x1b36
    } else {
        0x8086
    };
    check!(3, pci_config_read(hw, 0, VENDOR, 2) == Ok(vendor));
    let Some(disk) = find_disk(hw) else {
        return 4;
    };
    check!(5, disk == 3 << 3);
    // Offsets past 255, odd widths and misaligned accesses.
    check!(
        6,
        pci_config_read_raw(hw, u64::from(disk), 256, 1) == Error::Invalid as i64
    );
    check!(
        7,
        pci_config_read_raw(hw, u64::from(disk), 0, 3) == Error::Invalid as i64
    );
    check!(
        8,
        pci_config_read_raw(hw, u64::from(disk), 2, 4) == Error::Invalid as i64
    );
    check!(
        9,
        pci_config_read_raw(hw, u64::from(disk), 0, 0) == Error::Invalid as i64
    );
    check!(
        10,
        pci_config_read_raw(hw, 0x1_0000, 0, 2) == Error::Invalid as i64
    );
    check!(
        11,
        pci_config_write_raw(hw, u64::from(disk), COMMAND.into(), 2, 0x1_0000)
            == Error::Invalid as i64
    );
    check!(
        12,
        pci_config_write_raw(hw, u64::from(disk), 1, 2, 0) == Error::Invalid as i64
    );

    // The disk's registers: BAR 4/5, one 64-bit memory BAR.
    let (Ok(low), Ok(high)) = (
        pci_config_read(hw, disk, BAR4, 4),
        pci_config_read(hw, disk, BAR5, 4),
    ) else {
        return 13;
    };
    check!(14, low & 0b111 == 0b100);
    let bar = (u64::from(high) << 32) | u64::from(low & !0xF);
    check!(15, bar != 0 && bar.is_multiple_of(PAGE));
    let Some(((first_bar, first_offset), size)) = virtio_regions(hw, disk) else {
        return 16;
    };
    check!(
        17,
        first_bar == 4 && size > 0 && u64::from(first_offset) < size
    );
    let Ok(regs) = mmio_create(hw, bar, size) else {
        return 18;
    };
    // Turn memory decoding on ourselves, then read the first capability's region.
    let Ok(command) = pci_config_read(hw, disk, COMMAND, 2) else {
        return 19;
    };
    check!(
        20,
        pci_config_write(hw, disk, COMMAND, 2, command | MEMORY_SPACE) == Ok(())
    );
    check!(21, vmo_map(regs, AT, MAP_WRITE) == Ok(AT));
    // SAFETY: `AT .. AT + size` maps the disk's BAR 4, and `first_offset` lies inside it.
    let value = unsafe { core::ptr::read_volatile((AT + u64::from(first_offset)) as *const u32) };
    check!(22, value != 0xFFFF_FFFF);
    check!(23, vmo_unmap(AT) == Ok(()));

    // What a physical object refuses.
    let mut byte = [0u8; 1];
    check!(24, vmo_read(regs, 0, &mut byte) == Err(Error::Invalid));
    check!(25, vmo_write(regs, 0, b"x") == Err(Error::Invalid));
    check!(26, vmo_map(regs, AT, MAP_EXEC) == Err(Error::AccessDenied));
    check!(
        27,
        handle_duplicate(regs, rights::READ) == Err(Error::AccessDenied)
    );
    // One holder per page.
    check!(28, mmio_create(hw, bar, size) == Err(Error::Busy));
    check!(
        29,
        mmio_create(hw, bar + size - PAGE, PAGE) == Err(Error::Busy)
    );
    // RAM, the interrupt controller and a second reserved device range.
    #[cfg(target_arch = "aarch64")]
    let (ram, controller, other, boundary) = (0x4000_0000, 0x0800_0000, 0x0900_0000, 0x3ee0_0000);
    #[cfg(target_arch = "x86_64")]
    let (ram, controller, other, boundary) = (0x10_0000, 0xFEE0_0000, 0xFEC0_0000, 0xFEE0_0000);
    check!(30, mmio_create(hw, ram, PAGE) == Err(Error::AccessDenied));
    check!(
        31,
        mmio_create(hw, controller, PAGE) == Err(Error::AccessDenied)
    );
    check!(32, mmio_create(hw, other, PAGE) == Err(Error::AccessDenied));
    // A range that crosses into a reserved page.
    check!(
        33,
        mmio_create(hw, boundary - PAGE, 2 * PAGE) == Err(Error::AccessDenied)
    );
    // Alignment, size and the 2^52 bound.
    check!(34, mmio_create(hw, bar + 8, PAGE) == Err(Error::Invalid));
    check!(35, mmio_create(hw, bar, 100) == Err(Error::Invalid));
    check!(36, mmio_create(hw, bar, 0) == Err(Error::Invalid));
    check!(
        37,
        mmio_create(hw, (1 << 52) - PAGE, 2 * PAGE) == Err(Error::Invalid)
    );
    check!(
        38,
        mmio_create(hw, u64::MAX - PAGE + 1, PAGE) == Err(Error::Invalid)
    );

    // DMA: one live object per function.
    let Ok(dma) = dma_create(hw, disk) else {
        return 40;
    };
    check!(41, dma_create(hw, disk) == Err(Error::Busy));
    check!(42, dma_create_raw(hw, 0x1_0000) == Error::Invalid as i64);
    let Ok(vmo) = vmo_create(3 * PAGE) else {
        return 43;
    };
    // Too short an `out`, on an object that is not pinned yet (pre-flight F24).
    let mut addrs = [0u64; 3];
    check!(
        44,
        dma_pin(dma, vmo, &mut addrs[..2]) == Err(Error::Invalid)
    );
    check!(45, dma_pin(dma, vmo, &mut addrs) == Ok(3));
    check!(
        46,
        addrs
            .iter()
            .all(|&a| a != 0 && a.is_multiple_of(PAGE) && a < 1 << 52)
    );
    check!(
        47,
        addrs[0] != addrs[1] && addrs[1] != addrs[2] && addrs[0] != addrs[2]
    );
    // Once per DMA object.
    let mut again = [0u64; 3];
    check!(48, dma_pin(dma, vmo, &mut again) == Err(Error::Invalid));
    check!(49, dma_unpin(dma, vmo) == Ok(()));
    check!(50, dma_unpin(dma, vmo) == Err(Error::Invalid));
    // A physical object cannot be pinned.
    check!(51, dma_pin(dma, regs, &mut again) == Err(Error::Invalid));
    // A faulting `out`: nothing is pinned, so the next pin succeeds, with the same pages.
    check!(52, dma_pin_raw(dma, vmo, 0x10, 3) == Error::Fault as i64);
    check!(53, dma_pin(dma, vmo, &mut again) == Ok(3));
    check!(54, again == addrs);
    // Rights: WRITE on the DMA object, READ and WRITE on the memory object.
    let Ok(weak_dma) = handle_duplicate(dma, rights::DUPLICATE | rights::TRANSFER) else {
        return 55;
    };
    let Ok(other) = vmo_create(PAGE) else {
        return 56;
    };
    let mut one = [0u64; 1];
    check!(
        57,
        dma_pin(weak_dma, other, &mut one) == Err(Error::AccessDenied)
    );
    check!(58, dma_unpin(weak_dma, vmo) == Err(Error::AccessDenied));
    let Ok(read_only) = handle_duplicate(other, rights::READ) else {
        return 59;
    };
    check!(
        60,
        dma_pin(dma, read_only, &mut one) == Err(Error::AccessDenied)
    );
    check!(61, dma_pin(dma, log, &mut one) == Err(Error::WrongType));
    check!(62, dma_pin(log, other, &mut one) == Err(Error::WrongType));
    check!(63, dma_unpin(dma, log) == Err(Error::WrongType));
    check!(64, dma_unpin(dma, other) == Err(Error::Invalid));
    check!(65, handle_close(weak_dma).is_ok());
    check!(66, handle_close(read_only).is_ok());
    check!(67, handle_close(other).is_ok());

    // Quarantine: closing the DMA object's last handle turns bus mastering off.
    let Ok(command) = pci_config_read(hw, disk, COMMAND, 2) else {
        return 70;
    };
    check!(
        71,
        pci_config_write(hw, disk, COMMAND, 2, command | BUS_MASTER) == Ok(())
    );
    check!(
        72,
        pci_config_read(hw, disk, COMMAND, 2).is_ok_and(|c| c & BUS_MASTER != 0)
    );
    check!(73, handle_close(dma).is_ok());
    check!(
        74,
        pci_config_read(hw, disk, COMMAND, 2).is_ok_and(|c| c & BUS_MASTER == 0)
    );
    // The function is free again, and so is the memory object (no longer pinned).
    let Ok(dma) = dma_create(hw, disk) else {
        return 75;
    };
    check!(76, dma_pin(dma, vmo, &mut again) == Ok(3));
    check!(77, handle_close(dma).is_ok());
    check!(78, handle_close(vmo).is_ok());

    // Closed, the disk's registers are free again.
    check!(79, handle_close(regs).is_ok());
    let Ok(regs) = mmio_create(hw, bar, size) else {
        return 80;
    };
    check!(81, handle_close(regs).is_ok());

    // The authority without HARDWARE creates nothing; another object is no authority.
    let Ok(weak) = handle_duplicate(hw, HARDWARE_AUTHORITY_RIGHTS & !rights::HARDWARE) else {
        return 90;
    };
    check!(91, mmio_create(weak, bar, size) == Err(Error::AccessDenied));
    check!(
        92,
        pci_config_read(weak, disk, VENDOR, 2) == Err(Error::AccessDenied)
    );
    check!(
        93,
        pci_config_write(weak, disk, COMMAND, 2, 0) == Err(Error::AccessDenied)
    );
    check!(94, dma_create(weak, disk) == Err(Error::AccessDenied));
    check!(95, mmio_create(log, bar, size) == Err(Error::WrongType));
    check!(
        96,
        pci_config_read(log, disk, VENDOR, 2) == Err(Error::WrongType)
    );
    check!(97, dma_create(log, disk) == Err(Error::WrongType));
    check!(98, handle_close(weak).is_ok());
    0
}
