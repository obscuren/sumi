//! Dense Sumi CPU indices are independent of MPIDR affinity. The boot CPU
//! assigns one index per successful Limine handoff. TPIDR_EL0 remains user TLS.
use crate::sched::{CoreSched, RunQueue, Thread, TimerQueue};
use crate::sync::IrqSpinLock;
use core::sync::atomic::AtomicPtr;
use core::{
    arch::asm,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

pub const MAX_CPUS: usize = 64;
pub struct PerCpu {
    id: u32,
    current: AtomicPtr<Thread>,
    stack_top: AtomicU64,
    run_queue: IrqSpinLock<RunQueue>,
    timer_queue: IrqSpinLock<TimerQueue>,
    sched: CoreSched,
    affinity: AtomicU64,
    online: AtomicBool,
    ticks: AtomicU64,
}

impl PerCpu {
    const fn new(id: u32) -> Self {
        Self {
            id,
            current: AtomicPtr::new(core::ptr::null_mut()),
            stack_top: AtomicU64::new(0),
            run_queue: IrqSpinLock::new(RunQueue::new()),
            timer_queue: IrqSpinLock::new(TimerQueue::new(id)),
            sched: CoreSched::new(),
            affinity: AtomicU64::new(0),
            online: AtomicBool::new(false),
            ticks: AtomicU64::new(0),
        }
    }

    pub fn index(&self) -> u32 {
        self.id
    }

    // Local scheduling state changes only with local IRQs masked.
    pub fn current_thread(&self) -> *const Thread {
        self.current.load(Ordering::Relaxed)
    }
    pub fn set_current_thread(&self, t: *const Thread) {
        self.current.store(t.cast_mut(), Ordering::Relaxed);
    }
    pub fn set_kernel_stack(&self, top: u64) {
        self.stack_top.store(top, Ordering::Relaxed);
    }
    pub fn run_queue(&self) -> &IrqSpinLock<RunQueue> {
        &self.run_queue
    }
    pub fn timer_queue(&self) -> &IrqSpinLock<TimerQueue> {
        &self.timer_queue
    }
    pub fn core_sched(&self) -> &CoreSched {
        &self.sched
    }
}

static CPUS: [PerCpu; MAX_CPUS] = {
    let mut cpus = [const { PerCpu::new(0) }; MAX_CPUS];
    let mut i = 0;
    while i < MAX_CPUS {
        // The empty template owns no resources. Forget it so the array
        // initializer never has to run RunQueue's destructor in const eval.
        core::mem::forget(core::mem::replace(&mut cpus[i], PerCpu::new(i as u32)));
        i += 1;
    }
    cpus
};

pub fn try_current() -> Option<&'static PerCpu> {
    get(index())
}

pub fn for_each(f: impl FnMut(&'static PerCpu)) {
    (0..super::smp::cores()).filter_map(get).for_each(f);
}

pub fn init(index: usize) {
    let cpu = &CPUS[index];
    // SAFETY: this register is private to the executing core at EL1.
    unsafe {
        asm!("msr tpidr_el1, {}",in(reg)index);
    }
    // Publish the hardware routing address before making this core visible.
    cpu.affinity
        .store(super::smp::affinity(), Ordering::Relaxed);
    assert!(!cpu.online.swap(true, Ordering::AcqRel));
}

pub fn index() -> u32 {
    let index: usize;
    unsafe {
        asm!("mrs {},tpidr_el1",out(reg)index);
    }
    index as u32
}

pub fn current() -> &'static PerCpu {
    &CPUS[index() as usize]
}

pub fn get(index: u32) -> Option<&'static PerCpu> {
    CPUS.get(index as usize)
        .filter(|c| c.online.load(Ordering::Acquire))
}

impl PerCpu {
    pub fn affinity(&self) -> u64 {
        self.affinity.load(Ordering::Relaxed)
    }
    pub fn count_tick(&self) {
        self.ticks.fetch_add(1, Ordering::Relaxed);
    }
    pub fn ticks(&self) -> u64 {
        self.ticks.load(Ordering::Relaxed)
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;
    ktest!(bootstrap_core_is_core_0, {
        let mp = crate::boot::mp().expect("Limine MP");
        assert_eq!(get(0).unwrap().affinity(), mp.bsp_mpidr & 0xff00_ffffff);
    });

    fn local(index: usize) -> usize {
        assert_eq!(current().index() as usize, index);
        assert!(core::ptr::eq(current(), get(index as u32).unwrap()));
        assert_eq!(current().affinity(), super::super::smp::affinity());
        index
    }

    ktest!(tpidr_selects_this_cpu, {
        for i in 0..super::super::smp::cores() {
            assert_eq!(super::super::smp::call_on(i, local, i as usize), i as usize);
        }
    });
}
