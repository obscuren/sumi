//! Per-core start-up: what each core sets up for itself before it can run threads.

use core::arch::x86_64::{__cpuid, __cpuid_count};
use core::sync::atomic::{AtomicU32, Ordering};

use x86_64::instructions::interrupts;

use super::{enable_smep_smap, enable_write_protect, fpu, gdt, idt, percpu, syscall};
use crate::klog::{kok, kwarn};

/// The running core's initial local APIC id (CPUID leaf 1, EBX bits 31..24): its xAPIC id.
pub fn cpuid_apic_id() -> u32 {
    __cpuid(1).ebx >> 24
}

/// The width of a physical address on this machine (MAXPHYADDR), read once at boot by core 0
/// (`init_core`): 0 until then. Relaxed: written once, before any user code runs.
static PHYSICAL_ADDRESS_BITS: AtomicU32 = AtomicU32::new(0);

/// MAXPHYADDR as CPUID reports it (leaf 0x8000_0008, EAX bits 7..0), or 36 if that leaf is
/// absent (the architectural default, Intel SDM vol. 3A §4.1.4).
fn read_physical_address_bits() -> u32 {
    if __cpuid(0x8000_0000).eax >= 0x8000_0008 {
        __cpuid(0x8000_0008).eax & 0xFF
    } else {
        36
    }
}

/// How many bits a physical address has on this machine (MAXPHYADDR, read at boot; 0 before
/// core 0 is set up). A page-table entry that names a frame at or above `1 << bits` has
/// reserved bits set: any access through it faults with RSVD.
pub fn physical_address_bits() -> u32 {
    PHYSICAL_ADDRESS_BITS.load(Ordering::Relaxed)
}

/// How many times [`rdseed64`] and [`rdrand64`] try before they give up: Intel advises 10 for
/// RDRAND, whose failures are transient (Intel's DRNG software guide); RDSEED may fail more often
/// when it is drained, and its callers fall back to RDRAND.
const RANDOM_TRIES: usize = 10;

/// Whether the CPU has RDRAND (CPUID leaf 1, ECX bit 30).
fn has_rdrand() -> bool {
    __cpuid(1).ecx & (1 << 30) != 0
}

/// Whether the CPU has RDSEED (CPUID leaf 7 subleaf 0, EBX bit 18; the leaf exists if leaf 0
/// reports 7 or more).
fn has_rdseed() -> bool {
    __cpuid(0).eax >= 7 && __cpuid_count(7, 0).ebx & (1 << 18) != 0
}

/// A 64-bit value from RDSEED (the CPU's entropy source, for seeding), or `None` if the CPU
/// has no RDSEED or it failed [`RANDOM_TRIES`] times in a row. Constant work: at most that
/// many tries, no lock.
pub fn rdseed64() -> Option<u64> {
    if !has_rdseed() {
        return None;
    }
    (0..RANDOM_TRIES).find_map(|_| {
        let value: u64;
        let ok: u8;
        // SAFETY: CPUID reports RDSEED; it writes only the output register and the flags.
        unsafe {
            core::arch::asm!(
                "rdseed {value}",
                "setc {ok}",
                value = out(reg) value,
                ok = out(reg_byte) ok,
                options(nomem, nostack),
            );
        }
        (ok != 0).then_some(value)
    })
}

/// A 64-bit value from RDRAND (the CPU's generator, reseeded from its entropy source), or
/// `None` if the CPU has no RDRAND or it failed [`RANDOM_TRIES`] times in a row. Constant
/// work: at most that many tries, no lock.
pub fn rdrand64() -> Option<u64> {
    if !has_rdrand() {
        return None;
    }
    (0..RANDOM_TRIES).find_map(|_| {
        let value: u64;
        let ok: u8;
        // SAFETY: CPUID reports RDRAND; it writes only the output register and the flags.
        unsafe {
            core::arch::asm!(
                "rdrand {value}",
                "setc {ok}",
                value = out(reg) value,
                ok = out(reg_byte) ok,
                options(nomem, nostack),
            );
        }
        (ok != 0).then_some(value)
    })
}

/// Whether the kernel runs under QEMU's TCG emulation (ktest builds): CPUID reports a
/// hypervisor (leaf 1, ECX bit 31) whose vendor (leaf 0x4000_0000) is `TCGTCGTCGTCG`. For
/// tests of behaviour TCG does not emulate.
#[cfg(feature = "ktest")]
pub fn under_tcg() -> bool {
    if __cpuid(1).ecx & (1 << 31) == 0 {
        return false;
    }
    let leaf = __cpuid(0x4000_0000);
    let mut vendor = [0u8; 12];
    for (i, word) in [leaf.ebx, leaf.ecx, leaf.edx].into_iter().enumerate() {
        vendor[4 * i..4 * i + 4].copy_from_slice(&word.to_le_bytes());
    }
    &vendor == b"TCGTCGTCGTCG"
}

/// Sets up the running core as core `index`, with local APIC id `apic_id`:
/// 1. its own GDT and TSS, with guarded IST stacks for #DF, NMI and #MC (`gdt::init_core`);
/// 2. the shared IDT;
/// 3. CR0.WP, CR4.SMEP and CR4.SMAP;
/// 4. the FPU, SSE and AVX: CR0 and CR4 bits and XCR0 (`fpu::init_core`; core 0 decides XCR0
///    and the size of a thread's save area, and every other core must agree);
/// 5. its `PerCpu` and GS base (after CR4, so the `PerCpu` records the core's SMAP flag);
/// 6. the `syscall` MSRs.
///
/// Its local APIC timer and idle thread come afterwards. Call once per core, with interrupts
/// disabled, after the heap is up; the bootstrap core is core 0, and is registered here (see
/// `percpu::register`); another core registers once it reports in (`smp`).
///
/// Returns whether the core can run threads: `false` (logged) if its SMAP support differs
/// from core 0's. User copies read the SMAP flag of the core they start on and may move to
/// another core, so every core that runs threads must agree; such a core is left out.
#[must_use]
pub fn init_core(index: u32, apic_id: u32) -> bool {
    assert!(
        !interrupts::are_enabled(),
        "cpu::init_core with interrupts on"
    );
    let tables = gdt::init_core();
    idt::load();
    if index == 0 {
        kok!(tag: "cpu", "#DF, NMI and #MC on guarded IST stacks");
        PHYSICAL_ADDRESS_BITS.store(read_physical_address_bits(), Ordering::Relaxed);
    }
    enable_write_protect();
    let (smep, smap) = enable_smep_smap();
    fpu::init_core(index);
    percpu::init(index, apic_id, smap, tables);
    syscall::init();
    let on = |b: bool| if b { "on" } else { "off (unsupported)" };
    if index == 0 {
        percpu::register();
        if smep && smap {
            kok!(tag: "cpu", "SMEP on, SMAP on");
        } else {
            kwarn!(tag: "cpu", "SMEP {}, SMAP {}", on(smep), on(smap));
        }
    } else if percpu::get(0).is_some_and(|core0| core0.smap() != smap) {
        kwarn!(tag: "cpu", "APIC id {apic_id}: SMAP {}, unlike core 0", on(smap));
        return false;
    }
    true
}
