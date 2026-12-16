//! Per-CPU data, reached through the GS segment base.
//!
//! Each core owns one heap-allocated, never-freed [`PerCpu`]; `IA32_GS_BASE` points at it and
//! its first field points at itself, so `mov reg, gs:[0]` yields its address. Cores are
//! numbered densely from 0 (the bootstrap core), separately from their APIC ids; [`get`] and
//! [`for_each`] reach the cores that came up.
//!
//! The syscall entry runs `swapgs` and addresses fields by fixed offset (`gs:[8]`, `gs:[16]`);
//! the `const` asserts below pin them. The trap path and the first entry into ring 3 swap the
//! GS base too (see `trap.rs`). The kernel never reloads the GS selector (that would reset the
//! base).
//!
//! # References
//!
//! A thread can move to another core whenever it is switched out. So no code keeps a
//! `&PerCpu` (or a core index) as "the current core" across a point where it may be switched
//! out: [`current`] is called again after it, or the code runs with interrupts disabled. Even
//! reading one field of the current core takes interrupts off around [`current`] and the read,
//! or the thread could move between the two and read another core's field.

use alloc::boxed::Box;
use core::mem::offset_of;
use core::ptr;
use core::sync::atomic::{AtomicPtr, AtomicU64, Ordering};

use x86_64::VirtAddr;
use x86_64::registers::model_specific::GsBase;

use super::gdt::CoreTables;
use crate::sched::{CoreSched, RunQueue, Thread, TimerQueue};
use crate::sync::IrqSpinLock;

/// The most cores the kernel brings up; a set of cores fits one `u64` mask. Cores beyond it are
/// left parked.
pub const MAX_CPUS: usize = 64;

#[repr(C)]
pub struct PerCpu {
    /// This structure's own address (`gs:[0]`).
    self_ptr: *const PerCpu,
    /// Top of the running thread's kernel stack (`gs:[8]`): the syscall entry switches to it.
    kernel_rsp: AtomicU64,
    /// The syscall entry parks the user stack pointer here (`gs:[16]`).
    #[allow(dead_code)] // only touched by the syscall entry's assembly
    user_rsp_scratch: AtomicU64,
    /// Dense core number, 0 for the bootstrap core.
    index: u32,
    /// The core's local APIC id.
    apic_id: u32,
    /// Whether CR4.SMAP is set on this core (user memory is only reachable between `stac` and
    /// `clac`).
    smap: bool,
    /// This core's GDT and TSS.
    tables: &'static CoreTables,
    /// Timer interrupts this core has taken. Relaxed: a counter, read without ordering against
    /// other data.
    ticks: AtomicU64,
    /// The thread running on this core: the contents of its `Arc<Thread>`, which its own
    /// reference (`SchedState::own`) keeps alive while it runs. Written only by this core, with
    /// interrupts disabled (the scheduler).
    current: AtomicPtr<Thread>,
    /// This core's ready threads.
    run_queue: IrqSpinLock<RunQueue>,
    /// The threads that blocked on this core with a deadline (see `sched::timer`).
    timer_queue: IrqSpinLock<TimerQueue>,
    /// This core's own scheduling state (its idle thread, the time slice, the switch hand-off).
    sched: CoreSched,
}

/// `gs:` offset of the running thread's kernel stack top (used by the syscall entry).
pub const KERNEL_RSP_OFFSET: usize = 8;
/// `gs:` offset of the syscall entry's user stack pointer scratch slot.
pub const USER_RSP_SCRATCH_OFFSET: usize = 16;

// Fixed by the syscall entry's `gs:[..]` operands. The atomics have the in-memory
// representation of `u64`.
const _: () = assert!(offset_of!(PerCpu, self_ptr) == 0);
const _: () = assert!(offset_of!(PerCpu, kernel_rsp) == KERNEL_RSP_OFFSET);
const _: () = assert!(offset_of!(PerCpu, user_rsp_scratch) == USER_RSP_SCRATCH_OFFSET);

impl PerCpu {
    /// The core's dense number (0 for the bootstrap core).
    pub fn index(&self) -> u32 {
        self.index
    }

    /// The core's local APIC id.
    pub fn apic_id(&self) -> u32 {
        self.apic_id
    }

    /// Whether SMAP is on for this core.
    pub fn smap(&self) -> bool {
        self.smap
    }

    /// This core's GDT and TSS.
    pub fn tables(&self) -> &'static CoreTables {
        self.tables
    }

    /// Timer interrupts this core has taken.
    pub fn ticks(&self) -> u64 {
        self.ticks.load(Ordering::Relaxed)
    }

    /// Counts a timer interrupt (this core's timer handler only).
    pub fn count_tick(&self) {
        self.ticks.fetch_add(1, Ordering::Relaxed);
    }

    /// Records the top of the running thread's kernel stack (the scheduler, on every switch).
    pub fn set_kernel_stack(&self, top: u64) {
        super::gdt::set_kernel_stack(top);
        self.kernel_rsp.store(top, Ordering::Relaxed);
    }

    /// The thread running on this core (null before the scheduler starts). Relaxed: only this
    /// core writes it, with interrupts off.
    pub fn current_thread(&self) -> *const Thread {
        self.current.load(Ordering::Relaxed)
    }

    /// Records the thread now running on this core (the scheduler, interrupts disabled).
    pub fn set_current_thread(&self, t: *const Thread) {
        self.current.store(t.cast_mut(), Ordering::Relaxed);
    }

    /// This core's ready threads.
    pub fn run_queue(&self) -> &IrqSpinLock<RunQueue> {
        &self.run_queue
    }

    /// The threads that blocked on this core with a deadline. Any core may take the lock: a
    /// thread woken early removes its node from the queue it blocked into, wherever it runs.
    pub fn timer_queue(&self) -> &IrqSpinLock<TimerQueue> {
        &self.timer_queue
    }

    /// This core's own scheduling state.
    pub fn core_sched(&self) -> &CoreSched {
        &self.sched
    }
}

/// Every core's [`PerCpu`], by index; null until the core came up.
static CPUS: [AtomicPtr<PerCpu>; MAX_CPUS] =
    [const { AtomicPtr::new(core::ptr::null_mut()) }; MAX_CPUS];

/// Allocates the running core's [`PerCpu`] as core `index` and points `IA32_GS_BASE` at it.
/// Call once per core, after the heap is initialised, after the core's tables are loaded
/// (loading them resets the GS base) and before anything calls [`current`]. Other cores find it
/// (through [`get`] and [`for_each`]) only once [`register`] has run.
pub fn init(index: u32, apic_id: u32, smap: bool, tables: &'static CoreTables) {
    assert!(
        (index as usize) < MAX_CPUS,
        "percpu: core index {index} out of range"
    );
    assert!(
        GsBase::read().is_null(),
        "percpu::init: GS base already set on core {index}"
    );
    let cpu: &'static mut PerCpu = Box::leak(Box::new(PerCpu {
        self_ptr: core::ptr::null(),
        kernel_rsp: AtomicU64::new(0),
        user_rsp_scratch: AtomicU64::new(0),
        index,
        apic_id,
        smap,
        tables,
        ticks: AtomicU64::new(0),
        current: AtomicPtr::new(core::ptr::null_mut()),
        run_queue: IrqSpinLock::new(RunQueue::new()),
        timer_queue: IrqSpinLock::new(TimerQueue::new(index)),
        sched: CoreSched::new(),
    }));
    cpu.self_ptr = cpu;
    let ptr: *mut PerCpu = cpu;
    GsBase::write(VirtAddr::from_ptr(ptr));
}

/// Makes the running core's [`PerCpu`] (set up by [`init`]) known to every core, as core
/// `current().index()`: the core has come up. Call once per core.
pub fn register() {
    let cpu = current();
    let index = cpu.index;
    // Release: whoever finds the pointer through `get`/`for_each` (Acquire) sees the fields.
    let registered = CPUS[index as usize].compare_exchange(
        core::ptr::null_mut(),
        ptr::from_ref(cpu).cast_mut(),
        Ordering::Release,
        Ordering::Relaxed,
    );
    assert!(registered.is_ok(), "percpu: core {index} registered twice");
}

/// This core's [`PerCpu`]. Must not be called before [`init`] ran on this core (GS base 0 →
/// page fault).
pub fn current() -> &'static PerCpu {
    let p: *const PerCpu;
    // SAFETY: after `init`, GS base points at a live `PerCpu` whose first field holds its own
    // address; the load has no other effects.
    unsafe {
        core::arch::asm!("mov {}, gs:[0]", out(reg) p, options(nostack, preserves_flags, readonly))
    };
    // SAFETY: `p` came from `Box::leak` in `init`: valid and never freed. Fields that other code
    // (the syscall entry) writes are atomics, so a shared reference is sound.
    let cpu = unsafe { &*p };
    debug_assert!(core::ptr::eq(cpu.self_ptr, p));
    cpu
}

/// This core's [`PerCpu`] if the GS base points at one, else `None`: before [`init`], and with
/// the user GS base (a lower-half address) active. For paths that can run in either state,
/// such as fatal exception reports.
pub fn try_current() -> Option<&'static PerCpu> {
    // Kernel-half addresses have bit 63 set; the user GS base never does.
    if GsBase::read().as_u64() >> 63 == 0 {
        return None;
    }
    Some(current())
}

/// The running core's index. The thread may move to another core as soon as it can be
/// switched out, so the result is only "this core" while interrupts are disabled.
pub fn index() -> u32 {
    current().index()
}

/// Core `index`'s [`PerCpu`], if that core came up (registered).
pub fn get(index: u32) -> Option<&'static PerCpu> {
    let p = CPUS.get(index as usize)?.load(Ordering::Acquire);
    // SAFETY: non-null pointers in `CPUS` come from `Box::leak` in `init`: valid, never freed.
    (!p.is_null()).then(|| unsafe { &*p })
}

/// Calls `f` for every core that came up (registered), in index order.
pub fn for_each(f: impl FnMut(&'static PerCpu)) {
    (0..MAX_CPUS as u32).filter_map(get).for_each(f);
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;

    ktest!(gs_base_points_at_percpu, {
        let cpu = current();
        assert_eq!(GsBase::read().as_ptr::<PerCpu>(), cpu as *const PerCpu);
        assert!(core::ptr::eq(cpu.self_ptr, cpu));
    });

    ktest!(bootstrap_core_is_core_0, {
        // Core 0 is the processor the bootloader started the kernel on.
        let core0 = get(0).expect("core 0 is up");
        if let Some(mp) = crate::boot::mp() {
            assert_eq!(core0.apic_id(), mp.bsp_lapic_id);
        }
        // Whichever core this thread runs on, its `PerCpu` is the registered one, and knows
        // the core's APIC id.
        x86_64::instructions::interrupts::without_interrupts(|| {
            let cpu = current();
            assert!(core::ptr::eq(get(index()).expect("this core is up"), cpu));
            assert_eq!(cpu.apic_id(), crate::arch::x86_64::cpu::cpuid_apic_id());
        });
        let mut seen = 0u64;
        for_each(|cpu| {
            assert_eq!(
                seen & (1 << cpu.index()),
                0,
                "core {} listed twice",
                cpu.index()
            );
            seen |= 1 << cpu.index();
        });
        assert_eq!(seen & 1, 1, "core 0 is not listed");
    });
}
