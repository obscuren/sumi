//! QEMU virt GICv3. Per-core virtual timer, PPI 27.
use super::{clock::counter, interrupts};
use core::{
    arch::asm,
    sync::atomic::{AtomicU64, Ordering},
};

pub(super) const DIST: usize = 0x0800_0000;
pub(super) const REDIST: usize = 0x080a_0000;
const PING: u64 = 1;
const CALL: u64 = 6;
pub(super) fn send_call(cpu: &super::percpu::PerCpu) {
    send_to(cpu, CALL)
}
const STOP: u64 = 4;
static ENABLED: AtomicU64 = AtomicU64::new(0);
static HALTED: AtomicU64 = AtomicU64::new(0);

/// Stop all other interrupt controllers that finished local setup. Panic
/// reporting must not steal a lock if a core did not acknowledge.
pub fn stop_others() -> bool {
    let Some(cpu) = super::percpu::try_current() else {
        return false;
    };
    let own = 1u64 << cpu.index();
    let ready = ENABLED.load(Ordering::Acquire);
    if ready & own == 0 {
        return false;
    }
    let others = ready & !own;
    if others != 0 {
        broadcast(STOP);
        let mut deadline = crate::time::SpinDeadline::after(200_000_000, 1);
        while HALTED.load(Ordering::Acquire) & others != others {
            if deadline.passed() {
                return false;
            }
            core::hint::spin_loop();
        }
    }
    true
}
const RESCHEDULE: u64 = 3;
static PERIOD: AtomicU64 = AtomicU64::new(0);

pub fn reschedule(cpu: &super::percpu::PerCpu) {
    send_to(cpu, RESCHEDULE)
}

pub fn start_periodic() {
    let period = super::clock::frequency().0 / TIMER_HZ;
    assert_ne!(period, 0);
    PERIOD.store(period, Ordering::Release);
    arm_timer(counter() + period);
}

const ARM_TIMER: u64 = 2;
const TIMER_HZ: u64 = crate::time::TIMER_HZ as u64;
static ACK: AtomicU64 = AtomicU64::new(0);
pub(super) const TIMER: u64 = 27;
#[cfg(arm_boot_check)]
static HOOK_CALLS: AtomicU64 = AtomicU64::new(0);

pub(super) fn read(reg: usize) -> u32 {
    // SAFETY: private callers use aligned GIC register offsets in device memory.
    unsafe { (super::paging::device(reg) as *const u32).read_volatile() }
}
pub(super) fn write(reg: usize, value: u32) {
    unsafe {
        (super::paging::device(reg) as *mut u32).write_volatile(value);
    }
}

fn wait_clear(reg: usize, mask: u32, hz: u64) {
    let start = counter();
    while read(reg) & mask != 0 {
        assert!(
            counter().wrapping_sub(start) < hz,
            "GIC register {reg:x} timeout"
        );
        core::hint::spin_loop();
    }
}

/// # Safety
/// Called once after installing the BSP vectors and Device mappings.
pub unsafe fn init(hz: u64) {
    interrupts::disable();
    // Disable group delivery before setting affinity routing.
    write(DIST, 0);
    wait_clear(DIST, 1 << 31, hz);
    write(DIST, 1 << 4);
    wait_clear(DIST, 1 << 31, hz);
    write(DIST, (1 << 4) | 2);
    wait_clear(DIST, 1 << 31, hz);
    unsafe {
        init_local(super::smp::affinity(), hz);
    }
}

/// # Safety
/// Run once on the current CPU with IRQs masked and valid GIC mappings.
pub unsafe fn init_local(affinity: u64, hz: u64) {
    let redistributor = redistributor_for(affinity);

    write(redistributor + 0x14, read(redistributor + 0x14) & !2);
    wait_clear(redistributor + 0x14, 4, hz);
    let sgi = redistributor + 0x10000;
    let mask = (1 << TIMER)
        | (1 << CALL)
        | (1 << PING)
        | (1 << ARM_TIMER)
        | (1 << RESCHEDULE)
        | (1 << STOP);
    #[cfg(feature = "ktest")]
    let mask = mask | (1 << TEST_IRQ);
    write(sgi + 0x180, mask);
    wait_clear(redistributor, 1 << 3, hz);
    write(sgi + 0x80, read(sgi + 0x80) | mask);
    // Only the stop SGI may interrupt a spin lock. Give every enabled
    // interrupt (including test SGIs) an explicit priority.
    for irq in (0..32u64).filter(|id| mask & (1u32 << id) != 0) {
        let level = if irq == STOP { 0x20 } else { 0x80 };
        let priority = sgi + 0x400 + (irq as usize & !3);
        let shift = (irq % 4) * 8;
        write(
            priority,
            (read(priority) & !(255 << shift)) | (level << shift),
        );
    }
    write(sgi + 0x280, mask);
    write(sgi + 0x100, mask);
    // SAFETY: EL1 non-secure Group 1 delivery, combined EOI/deactivation.
    unsafe {
        asm!("dsb sy","msr ICC_SRE_EL1,{one}","isb",
            "msr ICC_CTLR_EL1,xzr","msr ICC_PMR_EL1,{pmr}",
            "msr ICC_IGRPEN1_EL1,{one}","isb",one=in(reg)1u64,pmr=in(reg)255u64);
    }
    ENABLED.fetch_or(1u64 << super::percpu::index(), Ordering::Release);
}

pub extern "C" fn handle() {
    let irq: u64;
    unsafe {
        asm!("mrs {},ICC_IAR1_EL1",out(reg)irq);
    }
    if (1020..=1023).contains(&irq) {
        return;
    }
    #[cfg(feature = "ktest")]
    if irq == TEST_IRQ {
        let v = TEST_VECTOR[super::percpu::index() as usize].swap(0, Ordering::Acquire);
        crate::sched::budget::record(crate::sched::budget::Path::Irq, || {
            crate::object::irq::fire_for_test(v)
        });
        unsafe { asm!("msr ICC_EOIR1_EL1,{}", "isb",in(reg)irq) };
        return;
    }
    if irq == STOP {
        unsafe { asm!("msr ICC_EOIR1_EL1,{}", "isb",in(reg)irq) };
        HALTED.fetch_or(1u64 << super::percpu::index(), Ordering::Release);
        super::power::halt()
    }
    if irq == RESCHEDULE {
        unsafe { asm!("msr ICC_EOIR1_EL1,{}", "isb",in(reg)irq) };
        crate::sched::reschedule_interrupt();
        return;
    }
    if irq == ARM_TIMER {
        let hz = super::clock::frequency().0;
        arm_timer(counter() + hz / TIMER_HZ);
        unsafe { asm!("msr ICC_EOIR1_EL1,{}", "isb",in(reg)irq) };
        return;
    }
    if irq == CALL {
        super::smp::take_call();
        unsafe { asm!("msr ICC_EOIR1_EL1,{}", "isb",in(reg)irq) };
        return;
    }
    if irq == PING {
        unsafe {
            asm!("msr ICC_EOIR1_EL1,{}", "isb",in(reg)irq);
        }
        ACK.fetch_or(1 << super::percpu::index(), Ordering::Release);
        return;
    }
    if irq >= 8192 {
        crate::object::irq::handle_lpi(irq as u32);
        unsafe { asm!("dsb sy","msr ICC_EOIR1_EL1,{}", "isb",in(reg)irq) };
        return;
    }
    if super::lines::covers(irq as u32) {
        super::lines::deliver(irq as u32);
        unsafe { asm!("dsb sy","msr ICC_EOIR1_EL1,{}", "isb",in(reg)irq) };
        return;
    }
    assert_eq!(irq, TIMER, "unexpected GIC interrupt");
    // Disarm the level source before EOI so it cannot retrigger.
    unsafe {
        asm!("msr cntv_ctl_el0,xzr","isb","msr ICC_EOIR1_EL1,{}",in(reg)irq);
    }
    // Re-arm before the hook, which can switch away from this thread.
    let period = PERIOD.load(Ordering::Acquire);
    if period != 0 {
        arm_timer(counter() + period);
    }
    crate::time::count_tick();
    crate::time::run_tick_hook();
}

fn arm_timer(deadline: u64) {
    // SAFETY: local EL1 virtual timer with its PPI configured on this CPU.
    unsafe { asm!("msr cntv_cval_el0,{}","msr cntv_ctl_el0,{}","isb",in(reg)deadline,in(reg)1u64) };
}

fn broadcast(irq: u64) {
    // IRM=1 routes the Group 1 SGI to all other processing elements.
    // Publish prior stores before sending the interrupt.
    unsafe { asm!("dsb ishst","msr ICC_SGI1R_EL1,{}","isb",in(reg)(1u64<<40)|(irq<<24)) };
}

#[cfg(arm_boot_check)]
pub fn check(hz: u64, cores: usize) {
    assert!(!interrupts::are_enabled());
    let begin = crate::time::nanos_since_boot();
    let expected = u64::MAX >> (64 - cores);
    crate::time::on_tick(|| {
        // Release publishes each core's count before the BSP samples it.
        HOOK_CALLS.fetch_or(1 << super::percpu::index(), Ordering::Release);
    });
    for tick in 1..=3 {
        HOOK_CALLS.store(0, Ordering::Release);
        let start = counter();
        let deadline = start + hz / TIMER_HZ;
        if cores > 1 {
            broadcast(ARM_TIMER);
        }
        arm_timer(deadline);
        interrupts::enable();
        interrupts::without_interrupts(|| {
            interrupts::without_interrupts(|| assert!(!interrupts::are_enabled()));
            assert!(!interrupts::are_enabled());
        });
        assert!(interrupts::are_enabled());
        while HOOK_CALLS.load(Ordering::Acquire) != expected {
            assert!(
                counter().wrapping_sub(start) < hz,
                "virtual timer IRQ timeout"
            );
            core::hint::spin_loop();
        }
        interrupts::disable();
        assert!(counter() >= deadline);
        assert_eq!(crate::time::ticks(), tick);
        for id in 0..cores {
            assert_eq!(super::percpu::get(id as u32).unwrap().ticks(), tick);
        }
    }
    assert!(crate::time::nanos_since_boot() - begin >= 12_000_000);
}

/// Deliver a Group 1 SGI to exactly one PE. QEMU virt with up to four
/// cores needs one 16-bit target list, with no range selector.
fn send_to(cpu: &super::percpu::PerCpu, irq: u64) {
    let affinity = cpu.affinity();
    let aff0 = affinity & 255;
    assert!(aff0 < 16 && irq < 16);
    let list = (1u64 << aff0)
        | ((affinity & 0xff00) << 8)
        | (irq << 24)
        | ((affinity & 0xff0000) << 16)
        | ((affinity & 0xff00000000) << 16);
    // SAFETY: the target has initialized its Group 1 CPU interface.
    unsafe { asm!("dsb ishst","msr ICC_SGI1R_EL1,{}","isb",in(reg)list) };
}

/// Broadcast a software interrupt to every *other* CPU, and require a
/// distinct acknowledgement from every registered core.
#[cfg(arm_boot_check)]
pub fn check_ipi(cores: usize) {
    if cores == 1 {
        return;
    }
    for id in 1..cores {
        let target = super::percpu::get(id as u32).expect("registered AP");
        ACK.store(0, Ordering::Release);
        send_to(target, PING);
        let mut wait = crate::time::SpinDeadline::after(1_000_000_000, 1);
        while ACK.load(Ordering::Acquire) != 1 << id {
            assert!(!wait.passed(), "targeted IPI to CPU {id} failed");
            core::hint::spin_loop();
        }
    }
    let expected = (u64::MAX >> (64 - cores)) & !1;
    for _ in 0..8 {
        ACK.store(0, Ordering::Release);
        broadcast(PING);
        let mut wait = crate::time::SpinDeadline::after(1_000_000_000, 1);
        while ACK.load(Ordering::Acquire) != expected {
            assert!(
                !wait.passed(),
                "IPI timeout: {:x}/{expected:x}",
                ACK.load(Ordering::Relaxed)
            );
            core::hint::spin_loop();
        }
    }
}

#[cfg(feature = "ktest")]
const TEST_IRQ: u64 = 5;
#[cfg(feature = "ktest")]
static TEST_VECTOR: [core::sync::atomic::AtomicU8; 64] =
    [const { core::sync::atomic::AtomicU8::new(0) }; 64];
#[cfg(feature = "ktest")]
pub fn send_self_ipi(vector: u8) {
    let cpu = super::percpu::current();
    TEST_VECTOR[cpu.index() as usize].store(vector, Ordering::Release);
    send_to(cpu, TEST_IRQ);
}

pub(super) fn bsp_redistributor() -> usize {
    redistributor_for(super::smp::affinity())
}
fn redistributor_for(affinity: u64) -> usize {
    // Match affinity, independent of how Limine ordered the CPU records.
    let id = ((affinity >> 8) & 0xff00_0000 | (affinity & 0x00ff_ffff)) as u32;
    let mut redistributor = REDIST;
    loop {
        // GICR_TYPER is a 64-bit register. Read the affinity and flags together.
        let typer =
            unsafe { (super::paging::device(redistributor + 8) as *const u64).read_volatile() };
        if (typer >> 32) as u32 == id {
            break;
        }
        assert_eq!(typer & (1 << 4), 0, "missing redistributor");
        redistributor += if typer & (1 << 1) != 0 {
            0x40000
        } else {
            0x20000
        };
        assert!(redistributor + 0x20000 <= 0x0900_0000);
    }
    redistributor
}
