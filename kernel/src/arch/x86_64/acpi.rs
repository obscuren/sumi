//! ACPI at boot: finds the MADT through the RSDP Limine reports (`sumi-acpi` parses it), maps
//! the I/O APICs it lists (`ioapic`), and keeps how the ISA lines are wired.
//!
//! The kernel parses nothing else of ACPI. Table bytes are read through the HHDM where it maps
//! them, and through a fresh uncached mapping (`vmm::map_mmio`) where it does not: Limine's
//! HHDM maps only usable, bootloader-reclaimable, executable-and-modules and framebuffer
//! memory, and the tables usually lie in ACPI memory.

use x86_64::{PhysAddr, VirtAddr};

use super::{ioapic, percpu};
use crate::boot;
use crate::klog::{kok, kwarn};
use crate::mm::vmm;

/// How an ISA interrupt line is wired.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IsaRoute {
    pub gsi: u32,
    pub active_low: bool,
    pub level: bool,
}

/// The ISA lines, 0–15: GSI = line, active high, edge, unless the MADT overrides it.
static ISA: spin::Once<[IsaRoute; 16]> = spin::Once::new();

/// How ISA line `line` (< 16) is wired.
pub fn isa(line: u8) -> IsaRoute {
    ISA.get().expect("acpi: used before init")[usize::from(line & 15)]
}

/// The `len` bytes at physical `phys`, for the parser: through the HHDM if it maps every page
/// of them, else through a new uncached mapping. `None` for an address no physical address can
/// be (a corrupt table) or a length past `sumi_acpi::MAX_TABLE_LEN`.
fn bytes(phys: u64, len: usize) -> Option<&'static [u8]> {
    if len == 0 || len > sumi_acpi::MAX_TABLE_LEN {
        return None;
    }
    let end = phys.checked_add(len as u64)?;
    let start = PhysAddr::try_new(phys).ok()?;
    PhysAddr::try_new(end).ok()?;
    let hhdm = boot::hhdm_offset();
    let mapped = {
        let kernel = vmm::kernel().lock();
        (start.align_down(4096u64).as_u64()..end)
            .step_by(4096)
            .all(|page| {
                kernel
                    .translate(VirtAddr::new(hhdm + page))
                    .is_some_and(|(p, _)| p.as_u64() == page)
            })
    };
    let virt = if mapped {
        VirtAddr::new(hhdm + phys)
    } else {
        vmm::map_mmio(start, len)
    };
    // SAFETY: `virt` maps the `len` bytes at `phys` (checked above, or mapped just now), which
    // are firmware tables nothing writes, and stay mapped for good.
    Some(unsafe { core::slice::from_raw_parts(virt.as_ptr(), len) })
}

/// Reads the MADT, sets up every I/O APIC it lists (all lines masked, interrupts going to core
/// 0) and records the ISA overrides; logs each I/O APIC. Call once at boot, after the heap and
/// `apic::init`. A machine without an RSDP or a MADT is a boot failure (panics).
pub fn init() {
    let rsdp_phys = boot::rsdp_phys().expect("acpi: the bootloader found no RSDP");
    // 36 bytes: the ACPI 2.0 RSDP; an ACPI 1.0 one is 20, and the parser reads only those then.
    let rsdp = bytes(rsdp_phys, 36).expect("acpi: the RSDP is not addressable");
    let madt =
        sumi_acpi::find_madt(rsdp, bytes).unwrap_or_else(|e| panic!("acpi: no usable MADT: {e:?}"));
    let destination = percpu::get(0).expect("core 0").apic_id();
    let mut found = 0;
    for io in madt.ioapics() {
        match ioapic::add(io.id, u64::from(io.address), io.gsi_base, destination) {
            Ok(info) => {
                // `add` checked that the last GSI fits.
                let last = info.gsi_base + (info.lines - 1);
                kok!(
                    tag: "acpi",
                    "ioapic {} at {:#x}, gsi {}-{}",
                    info.id,
                    info.address,
                    info.gsi_base,
                    last
                );
                found += 1;
            }
            Err(info) => kwarn!(
                tag: "acpi",
                "ioapic {} at {:#x}: gsi base {} with {} lines passes the last GSI; ignored",
                info.id,
                info.address,
                info.gsi_base,
                info.lines
            ),
        }
    }
    assert!(found > 0, "acpi: the MADT lists no I/O APIC");
    let mut isa: [IsaRoute; 16] = core::array::from_fn(|line| IsaRoute {
        gsi: line as u32,
        active_low: false,
        level: false,
    });
    for o in madt.overrides() {
        if let Some(route) = isa.get_mut(usize::from(o.isa_irq)) {
            *route = IsaRoute {
                gsi: o.gsi,
                active_low: o.active_low,
                level: o.level,
            };
        }
    }
    ISA.call_once(|| isa);
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::vec::Vec;

    use super::*;
    use crate::ktest::ktest;

    ktest!(madt_found, {
        let mut found = Vec::new();
        ioapic::each(|info| found.push(info));
        assert_eq!(found.len(), 1, "QEMU q35 has one I/O APIC");
        assert_eq!(found[0].address, 0xFEC0_0000);
        assert_eq!((found[0].gsi_base, found[0].lines), (0, 24));
        // q35's override: the PIT's IRQ 0 is GSI 2.
        assert_eq!(
            isa(0),
            IsaRoute {
                gsi: 2,
                active_low: false,
                level: false
            }
        );
        // Lines without an override keep the ISA defaults.
        assert_eq!(
            isa(1),
            IsaRoute {
                gsi: 1,
                active_low: false,
                level: false
            }
        );
    });
}
