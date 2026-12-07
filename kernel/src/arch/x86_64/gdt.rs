//! Global descriptor tables and task state segments, one of each per core ([`CoreTables`]).
//!
//! The bootstrap core starts on static boot tables ([`init_boot`]), which early-boot exceptions
//! need; `cpu::init_core` replaces them with the core's own, heap-allocated tables, whose IST
//! stacks are guarded kernel stacks. Every core's GDT has the same layout
//! (selector = index * 8 | RPL):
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

use alloc::boxed::Box;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

use x86_64::VirtAddr;
use x86_64::instructions::segmentation::{CS, DS, ES, FS, GS, SS, Segment};
use x86_64::instructions::tables::load_tss;
use x86_64::registers::segmentation::SegmentSelector;
use x86_64::structures::gdt::{Descriptor, GlobalDescriptorTable};
use x86_64::structures::tss::TaskStateSegment;

use super::percpu;
use crate::mm::kstack;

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

/// One core's GDT and TSS. Each core has its own: the TSS holds the core's `rsp0` and IST
/// stacks, and `ltr` marks the TSS descriptor busy in the GDT it is loaded from.
///
/// The fields are only written through raw pointers (the TSS is packed, and the CPU writes the
/// GDT's busy bit), never through references.
pub struct CoreTables {
    gdt: UnsafeCell<GlobalDescriptorTable>,
    tss: UnsafeCell<TaskStateSegment>,
}

// SAFETY: a core's tables are written only by that core: `fill` before they are loaded, then
// `set_rsp0` (an 8-byte store) on the core that runs on them. `rsp0` is read only on the
// owning core too (by the CPU, and by `rsp0()` in tests with interrupts off), so its write and
// reads never race. The IST slots are not written after `fill`, so `ist_top` may read them from
// anywhere. The only Rust reference into the cells is the `&'static GlobalDescriptorTable` that
// `load` forms for `lgdt`, after `fill` and while no code writes the GDT (only the CPU sets
// the TSS descriptor's busy bit, through `ltr`).
unsafe impl Sync for CoreTables {}

impl CoreTables {
    const fn empty() -> Self {
        CoreTables {
            gdt: UnsafeCell::new(GlobalDescriptorTable::new()),
            tss: UnsafeCell::new(TaskStateSegment::new()),
        }
    }

    /// Allocates and leaks a core's tables, with a fresh guarded kernel stack for each of the
    /// #DF, NMI and #MC gates (IST1–3). Needs the heap and `kstack`; panics without memory (a
    /// core cannot run without its tables). The stacks are never freed.
    pub fn alloc() -> &'static CoreTables {
        let tables: &'static CoreTables = Box::leak(Box::new(CoreTables::empty()));
        let stacks = [DOUBLE_FAULT_IST, NMI_IST, MACHINE_CHECK_IST].map(|ist| {
            let stack = kstack::alloc().expect("gdt: no memory for an IST stack");
            (ist, stack.top())
        });
        tables.fill(&stacks);
        tables
    }

    /// Writes `ist_tops` (hardware IST number, stack top) into the TSS and builds the GDT around
    /// it. Must run before [`load`](Self::load), once.
    fn fill(&'static self, ist_tops: &[(u8, VirtAddr)]) {
        for &(ist, top) in ist_tops {
            self.set_ist(ist, top);
        }
        let mut gdt = GlobalDescriptorTable::new();
        let kcs = gdt.append(Descriptor::kernel_code_segment());
        let kds = gdt.append(Descriptor::kernel_data_segment());
        let uds = gdt.append(Descriptor::user_data_segment());
        let ucs = gdt.append(Descriptor::user_code_segment());
        // SAFETY: the TSS lives in `self`, which is `'static`, so the descriptor's base stays
        // valid for as long as the GDT can be loaded; only its address is taken here.
        let tss = gdt.append(unsafe { Descriptor::tss_segment_unchecked(self.tss.get()) });
        assert_eq!(
            [kcs, kds, uds, ucs, tss],
            [KERNEL_CS, KERNEL_DS, USER_DS, USER_CS, TSS_SEL]
        );
        // SAFETY: the tables are not loaded yet, so neither the CPU nor any other code accesses
        // the GDT meanwhile.
        unsafe { self.gdt.get().write(gdt) };
    }

    /// Loads this GDT and TSS on the running core and reloads every segment register. Resets
    /// the FS and GS bases (reloading FS and GS does), so it runs before the core's `PerCpu`
    /// is set up and before any thread's FS base is loaded.
    ///
    /// DS, ES, FS and GS get the null selector, not `KERNEL_DS`. An `iretq` to ring 3 nulls
    /// every data segment register whose descriptor's DPL is below 3, and Intel CPUs clear
    /// the segment base when they do so (AMD keeps it). With `KERNEL_DS` there, a core's first
    /// `iretq` to ring 3 would zero the FS base of whatever user thread it returns to, a
    /// thread stolen from another core with its FS base already set included. A null selector
    /// is valid in 64-bit mode at any CPL, so that `iretq` changes nothing.
    fn load(&'static self) {
        // SAFETY: `self` is `'static` and filled; nothing writes the GDT but the CPU from here on.
        let gdt: &'static GlobalDescriptorTable = unsafe { &*self.gdt.get() };
        gdt.load();
        // SAFETY: the GDT just loaded contains a 64-bit kernel code segment at KERNEL_CS, a
        // kernel data segment at KERNEL_DS and an available TSS at TSS_SEL (each core's tables
        // are loaded once, so its TSS descriptor is not yet busy). `CS::set_reg` reloads CS with
        // a far return. DS/ES/FS/GS are ignored for addressing in 64-bit mode except for the
        // FS/GS bases, which nothing relies on yet (the per-CPU GS base and threads' FS bases
        // are set afterwards); the null selector is valid for them in 64-bit mode.
        unsafe {
            CS::set_reg(KERNEL_CS);
            SS::set_reg(KERNEL_DS);
            DS::set_reg(SegmentSelector(0));
            ES::set_reg(SegmentSelector(0));
            FS::set_reg(SegmentSelector(0));
            GS::set_reg(SegmentSelector(0));
            load_tss(TSS_SEL);
        }
    }

    /// Writes `top` into the TSS slot of hardware IST number `ist` (1..=7).
    fn set_ist(&self, ist: u8, top: VirtAddr) {
        assert!((1..=7).contains(&ist));
        // SAFETY: only `fill` calls this, before the tables are loaded (see `impl Sync`); the
        // IST array of the packed TSS is unaligned, hence `write_unaligned` through a raw
        // pointer.
        unsafe {
            let slots = (&raw mut (*self.tss.get()).interrupt_stack_table).cast::<VirtAddr>();
            slots.add(usize::from(ist) - 1).write_unaligned(top);
        }
    }

    /// The stack top in the TSS slot of hardware IST number `ist` (1..=7).
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
    pub fn ist_top(&self, ist: u8) -> VirtAddr {
        assert!((1..=7).contains(&ist));
        // SAFETY: as in `set_ist`, but a read; the slots are not written after `fill`.
        unsafe {
            (&raw const (*self.tss.get()).interrupt_stack_table)
                .cast::<VirtAddr>()
                .add(usize::from(ist) - 1)
                .read_unaligned()
        }
    }

    /// `TSS.rsp0`: the stack the CPU switches to on an interrupt or exception from ring 3.
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
    pub fn rsp0(&self) -> u64 {
        // SAFETY: reads the packed field without forming a reference (see `impl Sync`).
        unsafe {
            (&raw const (*self.tss.get()).privilege_stack_table)
                .cast::<VirtAddr>()
                .read_unaligned()
                .as_u64()
        }
    }

    fn set_rsp0(&self, top: u64) {
        // SAFETY: called only on the core these tables belong to (see `impl Sync`); the field
        // is unaligned (packed TSS), hence `write_unaligned` through a raw pointer.
        unsafe {
            let rsp0 = (&raw mut (*self.tss.get()).privilege_stack_table).cast::<VirtAddr>();
            rsp0.write_unaligned(VirtAddr::new(top));
        }
    }

    /// The GDT's address (what `sgdt` reports while it is loaded).
    #[cfg(feature = "ktest")]
    pub fn gdt_address(&self) -> u64 {
        self.gdt.get() as u64
    }
}

/// The bootstrap core's tables from `init_boot` until `cpu::init_core` replaces them. A static,
/// because they are needed before there is a heap: exceptions in early boot go through the IDT,
/// whose gates name `KERNEL_CS` and IST1–3.
static BOOT_TABLES: CoreTables = CoreTables::empty();

const BOOT_DOUBLE_FAULT_STACK_SIZE: usize = 16 * 1024;

/// A stack the CPU switches to, written only by hardware pushes and the code running on it.
#[repr(C, align(16))]
struct Stack(UnsafeCell<[u8; BOOT_DOUBLE_FAULT_STACK_SIZE]>);

// SAFETY: the stack's memory is only ever accessed by the CPU running the double-fault handler
// on it during early boot, on the bootstrap core; Rust code never forms references into it.
unsafe impl Sync for Stack {}

/// The #DF stack (IST1) of the boot tables. It has no guard page; it is used only until the
/// bootstrap core's own tables, with guarded stacks, are loaded.
static BOOT_DOUBLE_FAULT_STACK: Stack = Stack(UnsafeCell::new([0; BOOT_DOUBLE_FAULT_STACK_SIZE]));

/// Loads the boot GDT and TSS (#DF on a static IST1 stack; IST2 and IST3 are 0, so an NMI or
/// #MC this early escalates to a double fault) and reloads all segment registers. Call once,
/// first thing, on the bootstrap core.
pub fn init_boot() {
    static DONE: AtomicBool = AtomicBool::new(false);
    // A second `ltr` on the now-busy TSS would #GP.
    assert!(
        !DONE.swap(true, Ordering::Relaxed),
        "gdt::init_boot called twice"
    );
    let top = BOOT_DOUBLE_FAULT_STACK.0.get() as u64 + BOOT_DOUBLE_FAULT_STACK_SIZE as u64;
    BOOT_TABLES.fill(&[(DOUBLE_FAULT_IST, VirtAddr::new(top))]);
    BOOT_TABLES.load();
}

/// Builds and loads the running core's own [`CoreTables`] (guarded IST stacks for #DF, NMI and
/// #MC), and returns them for its `PerCpu`. Part of `cpu::init_core`: needs the heap, and
/// resets the GS base.
pub fn init_core() -> &'static CoreTables {
    let tables = CoreTables::alloc();
    tables.load();
    tables
}

/// Sets the running core's `TSS.rsp0`, the stack the CPU switches to on an interrupt or
/// exception from ring 3. Call with interrupts disabled (the TSS must be this core's).
pub fn set_kernel_stack(top: u64) {
    debug_assert!(
        !x86_64::instructions::interrupts::are_enabled(),
        "gdt::set_kernel_stack with interrupts on"
    );
    percpu::current().tables().set_rsp0(top);
}

#[cfg(feature = "ktest")]
mod tests {
    use x86_64::instructions::interrupts;
    use x86_64::instructions::tables::sgdt;

    use super::*;
    use crate::arch::x86_64::percpu;
    use crate::ktest::ktest;
    use crate::mm::heap::{HEAP_SIZE, HEAP_START};
    use crate::mm::{kstack, vmm};

    ktest!(segments_loaded, {
        assert_eq!(CS::get_reg(), KERNEL_CS);
        // An interrupt from ring 3 loads a null SS (long mode, on a change of privilege), and
        // a context switch does not save SS: a kernel thread switched in from such an
        // interrupt runs on with it, which is valid at CPL 0. Any other selector is wrong.
        let ss = SS::get_reg();
        assert!(ss == KERNEL_DS || ss == SegmentSelector(0), "SS is {ss:?}");
        // DS, ES, FS and GS are null from the start (see `CoreTables::load`), so an `iretq` to
        // ring 3 never nulls them (which clears the FS base on Intel CPUs).
        let null = SegmentSelector(0);
        assert_eq!(
            [DS::get_reg(), ES::get_reg(), FS::get_reg(), GS::get_reg()],
            [null; 4]
        );
        let tr: u16;
        // SAFETY: `str` only reads the task register.
        unsafe { core::arch::asm!("str {0:x}", out(reg) tr, options(nomem, nostack)) };
        assert_eq!(tr, TSS_SEL.0);
    });

    ktest!(core_tables_are_per_core, {
        // Interrupts off: the thread stays on this core while it looks at the core's tables.
        interrupts::without_interrupts(|| {
            let tables = percpu::current().tables();
            let addr = tables as *const CoreTables as u64;
            assert!(
                (HEAP_START..HEAP_START + HEAP_SIZE).contains(&addr),
                "core tables at {addr:#x} are not on the heap"
            );
            assert_eq!(
                sgdt().base.as_u64(),
                tables.gdt_address(),
                "the loaded GDT is not this core's"
            );
            let old = tables.rsp0();
            set_kernel_stack(0xffff_8000_dead_b000);
            assert_eq!(tables.rsp0(), 0xffff_8000_dead_b000);
            set_kernel_stack(old);
        });
    });

    /// Asserts that `top` is the top of a guarded kernel stack.
    fn assert_guarded(top: VirtAddr) {
        assert!(!top.is_null(), "IST stack not set");
        assert!(
            kstack::in_window(top),
            "IST top {top:?} is not a kernel stack"
        );
        let k = vmm::kernel();
        assert!(
            k.lock().translate(top - 8u64).is_some(),
            "stack top unmapped"
        );
        let guard = top - kstack::STACK_SIZE - 1u64;
        assert!(k.lock().translate(guard).is_none(), "guard page mapped");
    }

    ktest!(double_fault_stack_is_guarded, {
        let top =
            interrupts::without_interrupts(|| percpu::current().tables().ist_top(DOUBLE_FAULT_IST));
        assert_guarded(top);
    });

    ktest!(nmi_and_mc_stacks_are_guarded, {
        let tops = interrupts::without_interrupts(|| {
            let tables = percpu::current().tables();
            [DOUBLE_FAULT_IST, NMI_IST, MACHINE_CHECK_IST].map(|ist| tables.ist_top(ist))
        });
        assert!(tops[0] != tops[1] && tops[1] != tops[2] && tops[0] != tops[2]);
        for top in &tops[1..] {
            assert_guarded(*top);
        }
    });
}
