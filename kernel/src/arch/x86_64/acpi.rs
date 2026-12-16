//! ACPI at boot: finds the MADT through the RSDP Limine reports (`sumi-acpi` parses it), maps
//! the I/O APICs it lists (`ioapic`), and keeps how the ISA lines are wired; finds the FADT's
//! reset register, for restarting (`reset`); and reads what powering off through S5 needs
//! (the FADT's PM1 control blocks and the DSDT's `\_S5`), reserving those ports for the
//! kernel ([`power_off`], shutdown spec §7.3).
//!
//! The kernel parses nothing else of ACPI (of the DSDT only what `sumi_acpi::find_s5` scans).
//! Table bytes are read through the HHDM where it maps them, and through a fresh uncached
//! mapping (`vmm::map_mmio`) where it does not: Limine's HHDM maps only usable,
//! bootloader-reclaimable, executable-and-modules and framebuffer memory, and the tables
//! usually lie in ACPI memory.

use core::ops::Range;

use sumi_acpi::AddressSpace;
use x86_64::instructions::port::Port;
use x86_64::{PhysAddr, VirtAddr};

use super::{ioapic, percpu};
use crate::klog::{kok, kwarn};
use crate::mm::vmm;
use crate::object::ioport;
use crate::{boot, time};

/// The FADT's reset register, ready to be written with no lock and no mapping to make: a port,
/// or a byte the kernel mapped uncached at boot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetRegister {
    Io { port: u16, value: u8 },
    Memory { address: VirtAddr, value: u8 },
}

/// Set by [`init`] if the FADT has a usable reset register; never changed after.
static RESET: spin::Once<ResetRegister> = spin::Once::new();

/// The FADT's reset register, if there is one (for `reset::restart`; takes no lock).
pub fn reset_register() -> Option<ResetRegister> {
    RESET.get().copied()
}

/// What powering off through ACPI S5 needs, read at boot: the FADT's PM1 control blocks, SMI
/// command port and `ACPI_ENABLE` value, and the DSDT's `\_S5` sleep types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SleepState {
    pub pm1a_cnt: u16,
    pub pm1b_cnt: Option<u16>,
    /// 0 if the machine has no SMI command port (it is in ACPI mode already).
    pub smi_cmd: u16,
    pub acpi_enable: u8,
    /// `(SLP_TYPa, SLP_TYPb)` of `\_S5`.
    pub s5: (u8, u8),
}

/// Set by [`init`] if the FADT and the DSDT give everything S5 needs; never changed after.
static SLEEP: spin::Once<SleepState> = spin::Once::new();

/// What powering off needs, if the firmware gave it all (for [`power_off`]; takes no lock).
pub fn sleep_state() -> Option<SleepState> {
    SLEEP.get().copied()
}

/// Bits of a PM1 control register: `SCI_EN` (the chipset is in ACPI mode), `SLP_TYP` (three
/// bits from bit 10) and `SLP_EN` (enter the sleep state `SLP_TYP` names).
const SCI_EN: u16 = 1;
const SLP_TYP_SHIFT: u16 = 10;
const SLP_TYP_MASK: u16 = 7 << SLP_TYP_SHIFT;
const SLP_EN: u16 = 1 << 13;
/// How long [`power_off`] waits for the chipset to enter ACPI mode, and then for the machine to
/// turn off.
const POWER_WAIT_NS: u64 = 1_000_000_000;
/// The least one turn of a loop that reads an I/O port takes, and of a bare spin.
const PORT_SPIN_NS_MIN: u64 = 50;
const SPIN_NS_MIN: u64 = 4;

/// Turns the machine off through ACPI S5 (shutdown spec §7.3): if the chipset is not in ACPI
/// mode (`SCI_EN` clear) and the FADT names an SMI command port and an `ACPI_ENABLE` value,
/// writes that value there and waits up to a second for `SCI_EN`; then writes `SLP_TYPa` and
/// `SLP_EN` to PM1a's control register (and `SLP_TYPb`'s to PM1b's, if there is one), keeping
/// its other bits. Returns only if the machine did not turn off within a second, or at once if
/// the firmware gave no S5 state ([`sleep_state`]).
///
/// For `PowerAuthority::power_off` alone, with interrupts off and every other core stopped:
/// it takes no lock, maps nothing and allocates nothing.
pub fn power_off() {
    let Some(state) = sleep_state() else {
        return;
    };
    let mut pm1a = Port::<u16>::new(state.pm1a_cnt);
    // SAFETY: the FADT names these ports as the PM1a control register and the SMI command
    // port; the kernel reserved them at boot (`ioport::reserve_power_ports`), so no driver
    // holds them, and writing `ACPI_ENABLE` to the SMI command port is how ACPI defines
    // switching the chipset to ACPI mode. The other cores are stopped.
    unsafe {
        if pm1a.read() & SCI_EN == 0 && state.smi_cmd != 0 && state.acpi_enable != 0 {
            Port::<u8>::new(state.smi_cmd).write(state.acpi_enable);
            let mut deadline = time::SpinDeadline::after(POWER_WAIT_NS, PORT_SPIN_NS_MIN);
            while pm1a.read() & SCI_EN == 0 && !deadline.passed() {
                core::hint::spin_loop();
            }
        }
    }
    let sleep = |register: u16, typ: u8| {
        (register & !(SLP_TYP_MASK | SLP_EN))
            | (u16::from(typ) << SLP_TYP_SHIFT) & SLP_TYP_MASK
            | SLP_EN
    };
    // SAFETY: as above; writing `SLP_TYP` with `SLP_EN` to the PM1 control registers is what
    // ACPI defines for entering a sleep state, S5 (soft off) here: nothing runs after it that
    // relies on the machine's state.
    unsafe {
        let a = pm1a.read();
        pm1a.write(sleep(a, state.s5.0));
        if let Some(port) = state.pm1b_cnt {
            let mut pm1b = Port::<u16>::new(port);
            let b = pm1b.read();
            pm1b.write(sleep(b, state.s5.1));
        }
    }
    let mut deadline = time::SpinDeadline::after(POWER_WAIT_NS, SPIN_NS_MIN);
    while !deadline.passed() {
        core::hint::spin_loop();
    }
}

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
    let fadt = sumi_acpi::find_fadt(rsdp, bytes);
    if let Err(e) = fadt {
        kwarn!(tag: "acpi", "no usable FADT ({e:?}): a restart cannot use its reset register");
    }
    let fadt = fadt.ok();
    init_reset(fadt.as_ref());
    init_power(fadt.as_ref());
}

/// Finds the FADT's reset register and keeps it for the panic path, mapping a memory-space one
/// now (the panic path maps nothing); logs which it is. Without one, a restart tries the other
/// ways (`reset::restart`).
fn init_reset(fadt: Option<&sumi_acpi::Fadt>) {
    let Some(fadt) = fadt else {
        return;
    };
    let reset = fadt.reset();
    let Some(reg) = reset else {
        kok!(tag: "acpi", "no reset register in the FADT");
        return;
    };
    let kept = match reg.space {
        // `reset` gives an I/O address only if it fits 16 bits.
        AddressSpace::Io => ResetRegister::Io {
            port: reg.address as u16,
            value: reg.value,
        },
        AddressSpace::Memory => match PhysAddr::try_new(reg.address) {
            Ok(phys) => ResetRegister::Memory {
                address: vmm::map_mmio(phys, 1),
                value: reg.value,
            },
            Err(_) => {
                kwarn!(tag: "acpi", "reset register at {:#x} is no physical address", reg.address);
                return;
            }
        },
    };
    RESET.call_once(|| kept);
    let space = match reg.space {
        AddressSpace::Io => "port",
        AddressSpace::Memory => "memory",
    };
    kok!(
        tag: "acpi",
        "reset register: {} {:#x}, value {:#x}",
        space,
        reg.address,
        reg.value
    );
}

/// Reads what powering off needs (shutdown spec §7.3) and keeps it for [`power_off`]: the
/// FADT's PM1 control blocks, SMI command port and `ACPI_ENABLE`, and the DSDT's `\_S5` sleep
/// types; logs `acpi  power off: pm1a port {p:#x}, s5 type {a}`, or `acpi  no S5 sleep type:
/// power off will halt` if any of it is missing. Then makes the ports ACPI names for powering
/// off and restarting the kernel's (`ioport::reserve_power_ports`, invariant O1): PM1a and
/// PM1b control (2 ports each), SMI command (1) and an I/O-space reset register (1). Runs
/// before any user process.
fn init_power(fadt: Option<&sumi_acpi::Fadt>) {
    let control = fadt.and_then(|f| f.sleep_control());
    let mut ports: [Range<u64>; ioport::POWER_RANGES_MAX] = core::array::from_fn(|_| 0..0);
    let mut n = 0;
    let mut reserve = |port: u16, count: u64| {
        if port != 0 {
            let start = u64::from(port);
            ports[n] = start..(start + count).min(0x1_0000);
            n += 1;
        }
    };
    if let Some(c) = control {
        reserve(c.pm1a_cnt, 2);
        if let Some(b) = c.pm1b_cnt {
            reserve(b, 2);
        }
        reserve(c.smi_cmd, 1);
    }
    if let Some(ResetRegister::Io { port, .. }) = reset_register() {
        reserve(port, 1);
    }
    ioport::reserve_power_ports(&ports[..n]);
    let found = control.and_then(|c| Some((c, dsdt_s5(c.dsdt)?)));
    let Some((c, s5)) = found else {
        kwarn!(tag: "acpi", "no S5 sleep type: power off will halt");
        return;
    };
    SLEEP.call_once(|| SleepState {
        pm1a_cnt: c.pm1a_cnt,
        pm1b_cnt: c.pm1b_cnt,
        smi_cmd: c.smi_cmd,
        acpi_enable: c.acpi_enable,
        s5,
    });
    kok!(
        tag: "acpi",
        "power off: pm1a port {:#x}, s5 type {}",
        c.pm1a_cnt,
        s5.0
    );
}

/// The `\_S5` sleep types in the DSDT at physical `dsdt` (`sumi_acpi::find_s5`): `None` for
/// address 0 (the FADT names none), a table that cannot be read or is not a DSDT, or no
/// `\_S5`. Reads the header first for the table's length, capped at
/// `sumi_acpi::MAX_TABLE_LEN`.
fn dsdt_s5(dsdt: u64) -> Option<(u8, u8)> {
    const HEADER_LEN: usize = 36;
    if dsdt == 0 {
        return None;
    }
    let header = bytes(dsdt, HEADER_LEN)?;
    if &header[..4] != b"DSDT" {
        return None;
    }
    let len = u32::from_le_bytes(header[4..8].try_into().ok()?) as usize;
    if len < HEADER_LEN {
        return None;
    }
    sumi_acpi::find_s5(bytes(dsdt, len.min(sumi_acpi::MAX_TABLE_LEN))?)
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::vec::Vec;

    use super::*;
    use crate::ktest::ktest;

    ktest!(fadt_reset_register_kept, {
        // QEMU q35's FADT: the reset register is port 0xCF9 with the value 0xF (a full reset,
        // CPU included).
        assert_eq!(
            reset_register(),
            Some(ResetRegister::Io {
                port: 0xCF9,
                value: 0x0F
            })
        );
    });

    ktest!(acpi_s5_found, {
        // QEMU q35's FADT and DSDT: PM1a_CNT at port 0x604 (the ICH9's PM base 0x600 + 4),
        // no PM1b, and `\_S5` with sleep type 0.
        let state = sleep_state().expect("q35 gives the S5 sleep state");
        assert_eq!(state.pm1a_cnt, 0x604);
        assert_eq!(state.pm1b_cnt, None);
        // The ICH9's APM control port.
        assert_eq!(state.smi_cmd, 0xB2);
        assert_eq!(state.s5, (0, 0));
    });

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
