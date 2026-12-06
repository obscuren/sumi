//! Global descriptor table and task state segment.
//!
//! Layout (selector = index * 8 | RPL):
//!
//! | index | selector | descriptor             |
//! |-------|----------|------------------------|
//! | 0     | 0x00     | null                   |
//! | 1     | 0x08     | kernel code (64-bit)   |
//! | 2     | 0x10     | kernel data            |
//! | 3     | 0x1b     | user data (DPL 3)      |
//! | 4     | 0x23     | user code (DPL 3)      |
//! | 5–6   | 0x28     | TSS (16-byte system descriptor) |
//!
//! The order of entries 1–4 is fixed by `syscall`/`sysret`: `syscall` loads CS = STAR[47:32]
//! and SS = STAR[47:32] + 8 (kernel code, kernel data); 64-bit `sysret` loads
//! CS = STAR[63:48] + 16 and SS = STAR[63:48] + 8 (user code, user data), so user data must sit
//! directly below user code.

use core::cell::UnsafeCell;

use x86_64::VirtAddr;
use x86_64::instructions::segmentation::{CS, DS, ES, FS, GS, SS, Segment};
use x86_64::instructions::tables::load_tss;
use x86_64::registers::segmentation::SegmentSelector;
use x86_64::structures::gdt::{Descriptor, GlobalDescriptorTable};
use x86_64::structures::tss::TaskStateSegment;

pub const KERNEL_CS: SegmentSelector = SegmentSelector(0x08);
pub const KERNEL_DS: SegmentSelector = SegmentSelector(0x10);
pub const USER_DS: SegmentSelector = SegmentSelector(0x18 | 3);
pub const USER_CS: SegmentSelector = SegmentSelector(0x20 | 3);
pub const TSS_SEL: SegmentSelector = SegmentSelector(0x28);

/// Hardware IST number used by the double-fault gate. The IDT gate's 3-bit IST field holds this
/// value (1..=7; 0 means "no stack switch"), and the CPU then loads RSP from
/// `TSS.interrupt_stack_table[DOUBLE_FAULT_IST - 1]`. (The `x86_64` crate's
/// `EntryOptions::set_stack_index` takes the zero-based index, i.e. 0 for IST1; we write the
/// gate ourselves in `idt.rs` and so use the hardware number.)
pub const DOUBLE_FAULT_IST: u8 = 1;
/// Hardware IST number of the NMI gate. An NMI can arrive anywhere, including in the syscall
/// entry before it has left the user stack, so it always switches to a known-good stack.
pub const NMI_IST: u8 = 2;
/// Hardware IST number of the machine-check gate (same reasoning as [`NMI_IST`]).
pub const MACHINE_CHECK_IST: u8 = 3;

const DOUBLE_FAULT_STACK_SIZE: usize = 16 * 1024;

/// A stack the CPU switches to, written only by hardware pushes and the code running on it.
#[repr(C, align(16))]
struct Stack(UnsafeCell<[u8; DOUBLE_FAULT_STACK_SIZE]>);

// SAFETY: the stack's memory is only ever accessed by the CPU running the double-fault handler
// on it; Rust code never forms references into it.
unsafe impl Sync for Stack {}

/// Double-fault stack (IST1). A static array until the kernel has an allocator; it lives in
/// `.bss` (writable) because of the `UnsafeCell`.
static DOUBLE_FAULT_STACK: Stack = Stack(UnsafeCell::new([0; DOUBLE_FAULT_STACK_SIZE]));

struct Tss(UnsafeCell<TaskStateSegment>);

// SAFETY: only the bootstrap CPU runs (SMP is phase 5). `init` writes the TSS once before it is
// loaded; afterwards only `set_kernel_stack` writes `rsp0`, a single 8-byte store that the CPU
// reads only on a privilege-level change.
unsafe impl Sync for Tss {}

static TSS: Tss = Tss(UnsafeCell::new(TaskStateSegment::new()));

/// The GDT is built at runtime (the TSS descriptor embeds the TSS address) and kept in a
/// writable static: `ltr` sets the busy bit in the TSS descriptor.
static GDT: spin::Once<GlobalDescriptorTable> = spin::Once::new();

/// Loads the GDT and TSS, reloads all segment registers. Call once, early, on the bootstrap CPU.
pub fn init() {
    // A second `ltr` on the now-busy TSS would #GP.
    assert!(!GDT.is_completed(), "gdt::init called twice");
    let gdt = GDT.call_once(|| {
        let stack_top = DOUBLE_FAULT_STACK.0.get() as u64 + DOUBLE_FAULT_STACK_SIZE as u64;
        set_ist(DOUBLE_FAULT_IST, VirtAddr::new(stack_top));

        let mut gdt = GlobalDescriptorTable::new();
        let kcs = gdt.append(Descriptor::kernel_code_segment());
        let kds = gdt.append(Descriptor::kernel_data_segment());
        let uds = gdt.append(Descriptor::user_data_segment());
        let ucs = gdt.append(Descriptor::user_code_segment());
        // SAFETY: TSS is a static, so the reference is valid forever; `tss_segment` only reads
        // its address. Later writes go through the `UnsafeCell` raw pointer, never this reference.
        let tss = gdt.append(Descriptor::tss_segment(unsafe { &*TSS.0.get() }));
        assert_eq!(
            [kcs, kds, uds, ucs, tss],
            [KERNEL_CS, KERNEL_DS, USER_DS, USER_CS, TSS_SEL]
        );
        gdt
    });
    gdt.load();

    // SAFETY: the GDT just loaded contains a 64-bit kernel code segment at KERNEL_CS, a kernel
    // data segment at KERNEL_DS and an available TSS at TSS_SEL. `CS::set_reg` reloads CS with a
    // far return. DS/ES/FS/GS are ignored for addressing in 64-bit mode except for FS/GS bases,
    // which nothing relies on yet (per-CPU GS base is set later via MSR).
    unsafe {
        CS::set_reg(KERNEL_CS);
        SS::set_reg(KERNEL_DS);
        DS::set_reg(KERNEL_DS);
        ES::set_reg(KERNEL_DS);
        FS::set_reg(KERNEL_DS);
        GS::set_reg(KERNEL_DS);
        load_tss(TSS_SEL);
    }
}

/// Writes `top` into the TSS slot of hardware IST number `ist` (1..=7).
fn set_ist(ist: u8, top: VirtAddr) {
    assert!((1..=7).contains(&ist));
    // SAFETY: see `impl Sync for Tss`; the IST array of the packed TSS is unaligned, hence
    // `write_unaligned` through a raw pointer.
    unsafe {
        let slots = (&raw mut (*TSS.0.get()).interrupt_stack_table).cast::<VirtAddr>();
        slots.add(usize::from(ist) - 1).write_unaligned(top);
    }
}

/// Gives the NMI and machine-check gates their own guarded stacks (IST2, IST3). Call once, as
/// soon as kernel stacks can be allocated (after the heap); until then those IST slots are 0 and
/// an NMI or #MC escalates to a double fault. The stacks are never freed.
pub fn init_ist_stacks() {
    for ist in [NMI_IST, MACHINE_CHECK_IST] {
        assert!(ist_top(ist).is_null(), "gdt: IST{ist} already set");
        let stack = crate::mm::kstack::alloc().expect("gdt: no memory for an IST stack");
        set_ist(ist, stack.top());
    }
}

/// The stack top in the TSS slot of hardware IST number `ist` (1..=7).
fn ist_top(ist: u8) -> VirtAddr {
    // SAFETY: as in `set_ist`, but a read.
    unsafe {
        (&raw const (*TSS.0.get()).interrupt_stack_table)
            .cast::<VirtAddr>()
            .add(usize::from(ist) - 1)
            .read_unaligned()
    }
}

/// Sets `TSS.rsp0`, the stack the CPU switches to on an interrupt or exception from ring 3.
pub fn set_kernel_stack(top: u64) {
    // SAFETY: see `impl Sync for Tss`; the field is unaligned (packed TSS), hence
    // `write_unaligned` through a raw pointer, never a reference.
    unsafe {
        let rsp0 = (&raw mut (*TSS.0.get()).privilege_stack_table).cast::<VirtAddr>();
        rsp0.write_unaligned(VirtAddr::new(top));
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;

    ktest!(segments_loaded, {
        assert_eq!(CS::get_reg(), KERNEL_CS);
        assert_eq!(SS::get_reg(), KERNEL_DS);
        let tr: u16;
        // SAFETY: `str` only reads the task register.
        unsafe { core::arch::asm!("str {0:x}", out(reg) tr, options(nomem, nostack)) };
        assert_eq!(tr, TSS_SEL.0);
    });

    ktest!(nmi_and_mc_stacks_are_guarded, {
        let k = crate::mm::vmm::kernel();
        let tops = [NMI_IST, MACHINE_CHECK_IST].map(ist_top);
        assert_ne!(tops[0], tops[1]);
        for top in tops {
            assert!(!top.is_null(), "IST stack not set");
            assert!(
                k.lock().translate(top - 8u64).is_some(),
                "stack top unmapped"
            );
            let guard = top - crate::mm::kstack::STACK_SIZE - 1u64;
            assert!(k.lock().translate(guard).is_none(), "guard page mapped");
        }
    });

    ktest!(set_kernel_stack_writes_rsp0, {
        let rsp0 = || {
            // SAFETY: reads the packed field without forming a reference.
            unsafe {
                (&raw const (*TSS.0.get()).privilege_stack_table)
                    .cast::<VirtAddr>()
                    .read_unaligned()
            }
        };
        let old = rsp0();
        set_kernel_stack(0xffff_8000_dead_b000);
        assert_eq!(rsp0().as_u64(), 0xffff_8000_dead_b000);
        set_kernel_stack(old.as_u64());
    });
}
