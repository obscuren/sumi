//! Exercise Limine's AP handoff before installing the scheduler.
use super::percpu;
use crate::boot::{Mp, MpInfo};
use core::{
    arch::asm,
    sync::atomic::{AtomicU64, Ordering},
};

// Hardware readiness and scheduler registration are distinct. Processors
// may receive bring-up SGIs before they have a runnable idle thread.
static REGISTERED: AtomicU64 = AtomicU64::new(1);
static START: AtomicU64 = AtomicU64::new(0);

pub fn cores() -> u32 {
    REGISTERED.load(Ordering::Acquire) as u32
}
pub fn request_reschedule(cpu: &percpu::PerCpu) {
    super::gic::reschedule(cpu)
}

pub fn start_schedulers() {
    let count = READY.load(Ordering::Acquire);
    for id in 1..=count {
        START.store(id, Ordering::Release);
        unsafe { asm!("dsb ishst", "sev") };
        let mut deadline = crate::time::SpinDeadline::after(3_000_000_000, 1);
        while REGISTERED.load(Ordering::Acquire) <= id {
            assert!(!deadline.passed(), "scheduler timeout on AP {id}");
            core::hint::spin_loop();
        }
    }
}

static READY: AtomicU64 = AtomicU64::new(0);
const AFFINITY: u64 = 0xff00_ffffff;

pub(super) fn affinity() -> u64 {
    let v: u64;
    // SAFETY: MPIDR_EL1 is readable by the kernel on virt.
    unsafe {
        asm!("mrs {}, mpidr_el1",out(reg)v,options(nostack,nomem));
    }
    v & AFFINITY
}

unsafe extern "C" fn secondary(info: *const MpInfo) -> ! {
    // SAFETY: Limine passes the original record in x0 and keeps its stack live.
    let record = unsafe { &*info };
    if record.mpidr & AFFINITY == affinity() {
        percpu::init(READY.load(Ordering::Acquire) as usize + 1);
        // SAFETY: the boot CPU publishes tables before releasing this AP.
        unsafe {
            super::interrupts::disable();
            super::paging::activate();
            super::user::install_vectors();
            super::gic::init_local(affinity(), super::clock::frequency().0);
        }
        super::interrupts::enable();
        READY.fetch_add(1, Ordering::Release);
        let id = u64::from(percpu::index());
        while START.load(Ordering::Acquire) < id {
            unsafe { asm!("wfe") };
        }
        super::interrupts::disable();
        crate::sched::init_ap();
        super::gic::start_periodic();
        REGISTERED.store(id + 1, Ordering::Release);
        crate::sched::run_ap();
    }
    loop {
        unsafe {
            asm!("wfe");
        }
    }
}

/// # Safety
/// Called once on the BSP before reclaiming any Limine memory.
pub unsafe fn start(mp: &Mp) {
    assert_eq!(affinity(), mp.bsp_mpidr & AFFINITY);
    assert!(mp.cpus.len() <= percpu::MAX_CPUS);
    let mut started = 0;
    #[cfg(feature = "ktest")]
    let mut skipped = 0;
    for (i, cpu) in mp.cpus.iter().enumerate() {
        assert!(
            !mp.cpus[..i]
                .iter()
                .any(|c| c.mpidr & AFFINITY == cpu.mpidr & AFFINITY)
        );
        if cpu.mpidr == mp.bsp_mpidr {
            continue;
        }
        let mut deadline = crate::time::SpinDeadline::after(3_000_000_000, 1);
        // Exercise both an unstarted AP and one declining before it claims
        // a per-CPU slot. Only successfully started CPUs consume an index.
        #[cfg(feature = "ktest")]
        if failing() && skipped < 2 {
            skipped += 1;
            if skipped == 2 {
                unsafe {
                    cpu.start(decline, 0);
                    asm!("dsb ishst", "sev");
                }
                while !DECLINED.load(Ordering::Acquire) {
                    assert!(!deadline.passed(), "AP did not decline");
                    core::hint::spin_loop();
                }
            }
            continue;
        }
        // SAFETY: every non-BSP record is unique and started once.
        unsafe {
            cpu.start(secondary, 0);
            asm!("dsb ishst", "sev");
        }
        started += 1;
        while READY.load(Ordering::Acquire) != started {
            assert!(!deadline.passed(), "AP {i} timed out");
            core::hint::spin_loop();
        }
    }
}

#[cfg(feature = "ktest")]
use core::fmt;
#[cfg(feature = "ktest")]
include!("../core_set.rs");

#[cfg(feature = "ktest")]
static DECLINED: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "ktest")]
fn failing() -> bool {
    crate::boot::cmdline()
        .split_ascii_whitespace()
        .any(|arg| arg == "sumi.test_ap_fail")
}
#[cfg(feature = "ktest")]
unsafe extern "C" fn decline(_: *const MpInfo) -> ! {
    interrupts::disable();
    DECLINED.store(true, Ordering::Release);
    super::power::halt()
}

use super::{interrupts, percpu::MAX_CPUS};
use crate::{sync::IrqOff, time};
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize};
const CALL_TIMEOUT_NS: u64 = 10_000_000_000;
fn since(begin: u64) -> u64 {
    time::nanos_since_boot().saturating_sub(begin)
}
fn send_call(cpu: &percpu::PerCpu) {
    super::gic::send_call(cpu)
}
include!("../calls.rs");

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;
    use crate::object::channel::{self, Message};
    use crate::object::handle::HandleTable;
    use crate::object::job::Job;
    use crate::sched::{self, ExitStatus};
    use crate::user::identity::Identity;
    use crate::user::{TEST_EXIT_ZERO_ELF, process};
    use alloc::sync::Arc;
    use sumi_abi::{JobLimits, MSG_MAX_BYTES, MSG_MAX_HANDLES};
    include!("../call_tests.rs");
    include!("../smp_tests.rs");

    ktest!(all_cores_up, {
        assert_eq!(cores(), 4);
        let mut ids = [u64::MAX; 4];
        percpu::for_each(|cpu| {
            assert!(!ids.contains(&cpu.affinity()));
            ids[cpu.index() as usize] = cpu.affinity();
        });
        assert!(!ids.contains(&u64::MAX));
        assert_eq!(ids[0], crate::boot::mp().unwrap().bsp_mpidr & AFFINITY);
    });

    ktest!(core_indices_stay_dense, {
        assert_eq!(cores(), if failing() { 2 } else { 4 });
        assert_eq!(DECLINED.load(Ordering::Acquire), failing());
        for i in 0..cores() {
            let cpu = percpu::get(i).unwrap();
            assert_eq!(i, cpu.index());
            assert_eq!(call_on(i, |_| percpu::index() as usize, 0), i as usize);
        }
        assert!(percpu::get(cores()).is_none());
    });

    ktest!(reschedule_ipi_reaches_every_other_core, {
        assert_eq!(cores(), 4);
        let count = |i: usize| sched::RESCHEDULE_IPIS[i].load(Ordering::Acquire);
        let (me, before) = interrupts::without_interrupts(|| {
            let before: [u64; 4] = core::array::from_fn(count);
            let me = percpu::index();
            percpu::for_each(|cpu| {
                if cpu.index() != me {
                    request_reschedule(cpu)
                }
            });
            (me as usize, before)
        });
        let mut limit = time::SpinDeadline::after(5_000_000_000, 1);
        for (i, &n) in before.iter().enumerate() {
            if i == me {
                continue;
            }
            while count(i) == n {
                assert!(!limit.passed(), "no reschedule interrupt on core {i}");
                core::hint::spin_loop();
            }
        }
        assert_eq!(count(me), before[me]);
    });
}
