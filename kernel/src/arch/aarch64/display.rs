//! QEMU bochs-display. EDK2 on virt can lack a linear GOP framebuffer.
//! Use the PCI display's linear BAR and memory-mapped DISPI registers.
use crate::boot::Framebuffer;

use core::sync::atomic::{AtomicU64, Ordering};
static PIXELS: AtomicU64 = AtomicU64::new(0);
static REGISTERS: AtomicU64 = AtomicU64::new(0);
pub fn reserved(range: &core::ops::Range<u64>) -> bool {
    [
        (PIXELS.load(Ordering::Acquire), 16 << 20),
        (REGISTERS.load(Ordering::Acquire), 4096),
    ]
    .into_iter()
    .any(|(base, len)| base != 0 && range.start < base + len && range.end > base)
}
// This device uses DISPI directly, so a Limine GOP mode cannot select its size.
fn mode() -> (u16, u16) {
    if cfg!(arm_boot_check) {
        (1024, 768)
    } else if crate::boot::cmdline()
        .split_ascii_whitespace()
        .any(|arg| arg == "sumi.display=1920x1200")
    {
        (1920, 1200)
    } else {
        (1280, 800)
    }
}
// Bochs tracks a dirty region of stride * height * 4. HVF protects
// that range at host page granularity (16 KiB on Apple Silicon).
// Set DISPI_VIRT_WIDTH independently of the visible width.
fn stride(width: u16) -> u16 {
    match width {
        1920 => 2048,
        other => other,
    }
}

pub fn linear_region() -> (u64, u64) {
    let (width, height) = mode();
    (
        PIXELS.load(Ordering::Acquire),
        u64::from(stride(width)) * u64::from(height) * 4,
    )
}

pub fn init(ecam: usize) -> Framebuffer {
    let (width, height) = mode();
    // SAFETY: the boot-check machine reserves slot 1 for the display. The ECAM
    // and PCI memory apertures are mapped device-only before calling this.
    unsafe {
        let config = (super::paging::device(ecam) + (1 << 15)) as *mut u32;
        let id = config.read_volatile();
        assert_eq!(id, 0x1111_1234, "display PCI ID {id:x}");
        let pixels = (config.add(4).read_volatile() & !15) as usize;
        let registers = (config.add(6).read_volatile() & !15) as usize;
        assert!(
            (0x10000000..=0x3dc00000).contains(&pixels),
            "BAR0 {pixels:x}"
        );
        assert!(
            (0x10000000..0x3ee00000).contains(&registers),
            "BAR2 {registers:x}"
        );
        let command = config.add(1).cast::<u16>();
        command.write_volatile(command.read_volatile() | 2);
        let dispi = (super::paging::device(registers) + 0x500) as *mut u16;
        assert_eq!(dispi.read_volatile() & 0xfff0, 0xb0c0);
        for (index, value) in [(4, 0), (1, width), (2, height), (3, 32), (4, 0x41)] {
            dispi.add(index).write_volatile(value);
        }
        let pitch = stride(width);
        assert!((u64::from(pitch) * 4 * u64::from(height)).is_multiple_of(16384));
        dispi.add(6).write_volatile(pitch);
        assert_eq!(dispi.add(6).read_volatile(), pitch);
        assert_eq!(dispi.add(1).read_volatile(), width);
        assert_eq!(dispi.add(2).read_volatile(), height);
        assert_eq!(dispi.add(3).read_volatile(), 32);
        PIXELS.store(pixels as u64, Ordering::Release);
        REGISTERS.store(registers as u64, Ordering::Release);
        Framebuffer::rgb(
            super::paging::device(pixels) as u64,
            width.into(),
            height.into(),
            u64::from(pitch) * 4,
            [16, 8, 0],
        )
    }
}
