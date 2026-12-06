//! The other cores: starting them, inter-processor interrupts (IPIs), running a function on
//! another core, and stopping every core when the kernel panics.
//!
//! # Start-up
//!
//! The bootloader parks every application processor (AP) and lists them in its MP response.
//! [`start_aps`] numbers them densely from 1 (core 0 is the bootstrap core) and starts them
//! one at a time at [`ap_entry`], each on a fresh guarded kernel stack. The entry sets
//! `EFER.NXE` (the kernel's page tables use the NX bit), loads the kernel's page tables and
//! switches to that stack; then [`ap_main`] sets the core up in this order:
//! 1. `cpu::init_core`: its GDT, TSS and guarded IST stacks, the shared IDT, CR4, its `PerCpu`
//!    and the `syscall` MSRs. A core whose SMAP support differs from core 0's is left out.
//! 2. `sched::init_ap`: its idle thread becomes its running thread, so a timer tick finds one.
//! 3. `apic::init_ap`: its local APIC and timer, with the bootstrap core's calibration.
//! 4. The clock check: its `time::nanos_since_boot()` must not read behind the time core 0
//!    started it at (the TSC is assumed synchronised; a core behind is logged).
//! 5. It reports in and registers its `PerCpu` (`percpu::register`), then `sched::run_ap`
//!    switches to its idle thread, which enables interrupts.
//!
//! Core 0 waits up to [`AP_START_TIMEOUT_NS`] for each to report in; one that does not is
//! logged as failed and stays out for good, even if it reports in later (it then parks
//! itself). Cores beyond `MAX_CPUS` are left parked in the bootloader. Each AP's boot stack is
//! abandoned once it switches to its idle thread, and never freed.
//!
//! # IPIs
//!
//! Each kind has its own vector; the handlers run with interrupts off and take no sleeping lock:
//! - [`VECTOR_RESCHEDULE`]: look at the run queue now (`sched::reschedule_interrupt`).
//! - [`VECTOR_CALL`]: run the function [`call_on`] posted in this core's mailbox.
//! - [`VECTOR_HALT`]: stop for good.
//!
//! # Stopping every core
//!
//! A panic first stops every other core that came up ([`stop_other_cores`]), so that nothing
//! else runs on a broken kernel and the panic report comes out whole. A core spinning with
//! interrupts off (in an interrupt handler, or holding an `IrqSpinLock`) never takes a
//! fixed-vector interrupt, so the stop is a non-maskable interrupt: the NMI handler halts the
//! core once [`HALTING`] is set ([`halt_if_stopping`]). A halted core stays where it was,
//! holding whatever locks it held: the panic path takes none it could wait for (serial output
//! is lock-free; the framebuffer is skipped if its lock is held).

use core::arch::naked_asm;
use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use x86_64::instructions::{hlt, interrupts};

use super::percpu::{self, MAX_CPUS};
use super::trap::TrapFrame;
use super::{apic, cpu, idt};
use crate::boot::{self, MpInfo};
use crate::klog::{kok, kwarn};
use crate::mm::{kstack, vmm};
use crate::sched;
use crate::sync::IrqOff;
use crate::time;

/// "Look at your run queue now."
pub const VECTOR_RESCHEDULE: u8 = 0xF0;
/// "Run the function in your mailbox" ([`call_on`]).
pub const VECTOR_CALL: u8 = 0xF2;
/// "Stop for good."
pub const VECTOR_HALT: u8 = 0xF3;

/// How long core 0 waits for each AP to report in.
pub const AP_START_TIMEOUT_NS: u64 = 5_000_000_000;
/// How long [`call_on`] waits for the target core to run the function before it panics.
const CALL_TIMEOUT_NS: u64 = 10_000_000_000;
/// How long a panic waits for the other cores to stop before it reports anyway.
const HALT_TIMEOUT_NS: u64 = 1_000_000_000;

/// The number of cores that came up (1 until [`start_aps`] has run).
static CORES: AtomicU32 = AtomicU32::new(1);

/// The kernel's PML4, which an AP loads first. Written by core 0 before it starts any AP.
static AP_CR3: AtomicU64 = AtomicU64::new(0);
/// Each AP's boot stack top, by core index. Written by core 0 before it starts that AP.
static AP_STACKS: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
/// `time::nanos_since_boot()` on core 0 when it started each AP, by core index.
static AP_STARTED_AT: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
/// Each AP's start-up state, by core index (see the constants below).
static AP_STATES: [AtomicU8; MAX_CPUS] = [const { AtomicU8::new(NOT_STARTED) }; MAX_CPUS];

const NOT_STARTED: u8 = 0;
/// Core 0 started it and waits for it.
const STARTING: u8 = 1;
/// It reported in in time, and is registering.
const JOINING: u8 = 2;
/// It is registered: it runs threads.
const UP: u8 = 3;
/// It did not report in in time: core 0 gave up on it, and it stays out.
const FAILED: u8 = 4;
/// It left itself out (its SMAP support differs from core 0's).
const LEFT_OUT: u8 = 5;

/// The number of cores that came up, the bootstrap core included.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests (and later by placement)
pub fn cores() -> u32 {
    CORES.load(Ordering::Acquire)
}

/// A set of core indices, displayed as `1 2 3`.
#[derive(Clone, Copy)]
struct CoreSet(u64);

impl CoreSet {
    fn insert(&mut self, index: u32) {
        self.0 |= 1 << index;
    }
}

impl fmt::Display for CoreSet {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let mut sep = "";
        for index in (0..MAX_CPUS).filter(|&i| self.0 & (1 << i) != 0) {
            write!(f, "{sep}{index}")?;
            sep = " ";
        }
        Ok(())
    }
}

/// Starts every other core the bootloader found (see the module docs) and installs the IPI
/// handlers. Call once, on core 0, after the scheduler is running there and before the first
/// user process.
pub fn start_aps() {
    idt::register(VECTOR_RESCHEDULE, reschedule_interrupt);
    idt::register(VECTOR_CALL, call_interrupt);
    idt::register(VECTOR_HALT, halt_interrupt);
    let Some(mp) = boot::mp() else {
        kwarn!(tag: "cpu", "no MP response from the bootloader: core 0 runs alone");
        return;
    };
    assert_eq!(
        percpu::get(0).expect("core 0 is up").apic_id(),
        mp.bsp_lapic_id,
        "smp: core 0 is not the bootstrap processor"
    );
    AP_CR3.store(vmm::kernel_pml4().as_u64(), Ordering::Relaxed);
    let (mut up, mut failed, mut parked) = (CoreSet(0), CoreSet(0), 0);
    let mut next = 1;
    for info in mp.cpus.iter().filter(|i| i.lapic_id != mp.bsp_lapic_id) {
        if next as usize >= MAX_CPUS {
            parked += 1;
            continue;
        }
        if start(next, info) {
            up.insert(next);
        } else {
            failed.insert(next);
        }
        next += 1;
    }
    // Release: whoever reads the count (Acquire) finds those cores registered.
    CORES.store(1 + up.0.count_ones(), Ordering::Release);
    if up.0 != 0 {
        kok!(tag: "cpu", "cores {up} up");
    } else if failed.0 == 0 {
        kok!(tag: "cpu", "no other cores");
    }
    if failed.0 != 0 {
        kwarn!(tag: "cpu", "cores {failed} did not come up");
    }
    if parked != 0 {
        kwarn!(tag: "cpu", "{parked} cores beyond {MAX_CPUS} left parked");
    }
}

/// Starts the AP the bootloader describes in `info` as core `index` and waits for it to come
/// up. Returns whether it did.
fn start(index: u32, info: &'static MpInfo) -> bool {
    let i = index as usize;
    let Some(stack) = kstack::alloc() else {
        kwarn!(tag: "cpu", "core {index}: no memory for its boot stack");
        return false;
    };
    // The AP runs on it until it switches to its idle thread, and a late AP may still start on
    // it: it is never freed (`KernelStack` has no destructor; dropping it leaks the stack).
    AP_STACKS[i].store(stack.top().as_u64(), Ordering::Relaxed);
    AP_STATES[i].store(STARTING, Ordering::Relaxed);
    AP_STARTED_AT[i].store(time::nanos_since_boot(), Ordering::Relaxed);
    // SAFETY: `ap_entry` starts from the bootloader's AP state (see its docs); each AP is
    // started once, as the loop in `start_aps` visits it once. The stores above are ordered
    // before the start (its Release store).
    unsafe { info.start(ap_entry, u64::from(index)) };
    let begin = time::nanos_since_boot();
    loop {
        // Acquire: pairs with the AP's Release stores, so its `PerCpu` is registered once UP.
        match AP_STATES[i].load(Ordering::Acquire) {
            UP => return true,
            LEFT_OUT => return false,
            STARTING if time::nanos_since_boot() - begin >= AP_START_TIMEOUT_NS => {
                // It may report in at this very moment: whoever moves it on from STARTING wins.
                if AP_STATES[i]
                    .compare_exchange(STARTING, FAILED, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    return false;
                }
            }
            // STARTING, or JOINING: it reported in and is a few instructions from UP.
            _ => core::hint::spin_loop(),
        }
    }
}

/// Where an AP starts: RDI points at its `MpInfo`, whose `extra_argument` is its core index;
/// it runs on a small bootloader stack, in the bootloader's GDT and page tables, interrupts
/// off. Sets `EFER.NXE` (the kernel's page tables use bit 63, reserved without it), loads the
/// kernel's PML4 (which maps everything the bootloader's did, and the kernel's own windows),
/// switches to the boot stack core 0 allocated for it and calls `ap_main(info, index)`.
#[unsafe(naked)]
unsafe extern "C" fn ap_entry(info: *const MpInfo) -> ! {
    naked_asm!(
        "mov ecx, 0xC0000080", // IA32_EFER
        "rdmsr",
        "or eax, {nxe}",
        "wrmsr",
        "mov rax, [rip + {cr3}]",
        "mov cr3, rax",
        "mov rsi, [rdi + {extra}]",
        "lea rax, [rip + {stacks}]",
        // A page-aligned top, so RSP is 16-byte aligned at the call.
        "mov rsp, [rax + rsi * 8]",
        "xor ebp, ebp",
        "call {main}",
        "ud2",
        nxe = const 1 << 11,
        cr3 = sym AP_CR3,
        extra = const boot::MP_INFO_EXTRA_ARGUMENT,
        stacks = sym AP_STACKS,
        main = sym ap_main,
    )
}

/// The AP's set-up, on its boot stack (see the module docs). Never returns.
extern "C" fn ap_main(info: *const MpInfo, index: u64) -> ! {
    // SAFETY: the bootloader passes this AP's own `MpInfo`, which lives for good.
    let apic_id = unsafe { (*info).lapic_id };
    let index = index as u32;
    let i = index as usize;
    if !cpu::init_core(index, apic_id) {
        // Release: pairs with core 0's Acquire load (nothing to publish but the state).
        let _ =
            AP_STATES[i].compare_exchange(STARTING, LEFT_OUT, Ordering::Release, Ordering::Relaxed);
        park();
    }
    sched::init_ap();
    apic::init_ap();
    let now = time::nanos_since_boot();
    let started_at = AP_STARTED_AT[i].load(Ordering::Relaxed);
    if now < started_at {
        kwarn!(
            tag: "cpu",
            "core {index}: its clock reads {now} ns, before the {started_at} ns core 0 started it at"
        );
    }
    if AP_STATES[i]
        .compare_exchange(STARTING, JOINING, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        // Core 0 gave up waiting for it: it stays out.
        park();
    }
    percpu::register();
    // Release: core 0 (Acquire) finds this core registered once it sees UP.
    AP_STATES[i].store(UP, Ordering::Release);
    sched::run_ap()
}

/// Stops the running core for good, with interrupts off (a core left out).
fn park() -> ! {
    loop {
        interrupts::disable();
        hlt();
    }
}

fn reschedule_interrupt(_frame: &mut TrapFrame) {
    // EOI first: the scheduler may switch away and not return here for a long time.
    apic::eoi();
    sched::reschedule_interrupt();
}

/// A core's mailbox for [`call_on`]: one call at a time.
struct Mailbox {
    /// Held by the caller from posting a call to collecting its result.
    claimed: AtomicBool,
    /// The posted `fn(usize) -> usize`, as an address; 0 when none is waiting.
    func: AtomicUsize,
    arg: AtomicUsize,
    result: AtomicUsize,
    /// The call has run and `result` holds its result.
    done: AtomicBool,
}

static MAILBOXES: [Mailbox; MAX_CPUS] = [const {
    Mailbox {
        claimed: AtomicBool::new(false),
        func: AtomicUsize::new(0),
        arg: AtomicUsize::new(0),
        result: AtomicUsize::new(0),
        done: AtomicBool::new(false),
    }
}; MAX_CPUS];

/// Runs `f(arg)` on core `cpu`, with interrupts off there (in its [`VECTOR_CALL`] handler),
/// and returns its result. The caller waits with interrupts on, so it still serves calls and
/// IPIs aimed at its own core meanwhile; it runs `f` itself, with interrupts off, if `cpu` is
/// its own core. `f` must be short and must not block. Panics if `cpu` is not up, or does not
/// run `f` within [`CALL_TIMEOUT_NS`].
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests (and later shootdowns)
pub fn call_on(cpu: u32, f: fn(usize) -> usize, arg: usize) -> usize {
    assert!(
        interrupts::are_enabled(),
        "smp::call_on with interrupts off"
    );
    let target = percpu::get(cpu).unwrap_or_else(|| panic!("smp::call_on: core {cpu} is not up"));
    {
        let _irq = IrqOff::new();
        if percpu::index() == cpu {
            return f(arg);
        }
    }
    // The thread may move to `cpu` from here on: the IPI then interrupts its own core, which
    // serves it as soon as the thread waits below with interrupts on.
    let mailbox = &MAILBOXES[cpu as usize];
    // Callers aimed at one core take turns. A caller holding the mailbox may be preempted,
    // so this waits with interrupts on, like a `SpinLock`.
    while mailbox
        .claimed
        .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
    mailbox.arg.store(arg, Ordering::Relaxed);
    mailbox.done.store(false, Ordering::Relaxed);
    // Release: the handler (Acquire on `func`) sees `arg`. The IPI is sent after this store
    // (the APIC register write is an uncached store, which x86 does not reorder with older
    // stores), so the handler finds the call posted.
    mailbox.func.store(f as usize, Ordering::Release);
    apic::send_ipi(target.apic_id(), VECTOR_CALL);
    let begin = time::nanos_since_boot();
    // Acquire: pairs with the handler's Release, so `result` is the call's.
    while !mailbox.done.load(Ordering::Acquire) {
        assert!(
            time::nanos_since_boot() - begin < CALL_TIMEOUT_NS,
            "smp::call_on: core {cpu} did not run the call within {} s",
            CALL_TIMEOUT_NS / 1_000_000_000
        );
        core::hint::spin_loop();
    }
    let result = mailbox.result.load(Ordering::Relaxed);
    mailbox.claimed.store(false, Ordering::Release);
    result
}

fn call_interrupt(_frame: &mut TrapFrame) {
    let mailbox = &MAILBOXES[percpu::index() as usize];
    // Acquire: pairs with the caller's Release, so `arg` is the call's.
    let f = mailbox.func.swap(0, Ordering::Acquire);
    if f != 0 {
        // SAFETY: `call_on` stores only `fn(usize) -> usize` pointers, as addresses.
        let f = unsafe { core::mem::transmute::<usize, fn(usize) -> usize>(f) };
        mailbox
            .result
            .store(f(mailbox.arg.load(Ordering::Relaxed)), Ordering::Relaxed);
        // Release: the caller (Acquire) sees `result`.
        mailbox.done.store(true, Ordering::Release);
    }
    apic::eoi();
}

/// Set once a panic stops the other cores: from then on, an NMI halts the core it reaches.
static HALTING: AtomicBool = AtomicBool::new(false);
/// The cores that have halted for good, by index.
static HALTED: AtomicU64 = AtomicU64::new(0);

/// The running core's index, found by its local APIC id rather than the GS base (which may be
/// the user's in the few instructions around a `swapgs`); `None` if it is not registered.
fn running_core() -> Option<u32> {
    let apic_id = cpu::cpuid_apic_id();
    let mut found = None;
    percpu::for_each(|cpu| {
        if cpu.apic_id() == apic_id {
            found = Some(cpu.index());
        }
    });
    found
}

/// Halts the running core for good: interrupts off, `hlt` forever (an NMI wakes it only to
/// halt again). Records it as halted for [`stop_other_cores`].
pub fn halt_here() -> ! {
    interrupts::disable();
    if let Some(index) = running_core() {
        HALTED.fetch_or(1 << index, Ordering::SeqCst);
    }
    park()
}

/// Called first by the NMI handler: halts the core if a panic is stopping every core.
pub fn halt_if_stopping() {
    if HALTING.load(Ordering::SeqCst) {
        halt_here();
    }
}

fn halt_interrupt(_frame: &mut TrapFrame) {
    halt_here()
}

/// Stops every other core that came up: sends each an NMI, which halts it (see the module
/// docs), and waits (at most [`HALT_TIMEOUT_NS`]) until they have all halted. For the panic
/// handler (interrupts off). Returns `(stopped, running)`: the cores that halted, and those
/// still running when the wait ended.
pub fn stop_other_cores() -> (u64, u64) {
    HALTING.store(true, Ordering::SeqCst);
    let me = cpu::cpuid_apic_id();
    let mut others = 0u64;
    percpu::for_each(|cpu| {
        if cpu.apic_id() != me {
            others |= 1 << cpu.index();
            apic::send_nmi(cpu.apic_id());
        }
    });
    let begin = time::nanos_since_boot();
    while HALTED.load(Ordering::SeqCst) & others != others
        && time::nanos_since_boot() - begin < HALT_TIMEOUT_NS
    {
        core::hint::spin_loop();
    }
    let halted = HALTED.load(Ordering::SeqCst) & others;
    (halted, others & !halted)
}

/// Displays a set of core indices (a mask), as `1 2 3`.
pub fn display_cores(mask: u64) -> impl fmt::Display {
    CoreSet(mask)
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::sync::Arc;
    use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    use sumi_abi::{JobLimits, MSG_MAX_BYTES, MSG_MAX_HANDLES};
    use x86_64::instructions::interrupts;

    use super::*;
    use crate::arch::x86_64::percpu;
    use crate::klog::kinfo;
    use crate::ktest::ktest;
    use crate::object::channel::{self, Message};
    use crate::object::handle::HandleTable;
    use crate::object::job::Job;
    use crate::sched::{self, ExitStatus};
    use crate::time;
    use crate::user::identity::Identity;
    use crate::user::{TEST_EXIT_ZERO_ELF, process};

    ktest!(all_cores_up, {
        assert_eq!(cores(), 4, "QEMU runs -smp 4");
        let (mut indices, mut apic_ids, mut n) = (0u64, [u32::MAX; 4], 0);
        percpu::for_each(|cpu| {
            let bit = 1u64 << cpu.index();
            assert_eq!(indices & bit, 0, "core {} listed twice", cpu.index());
            indices |= bit;
            assert!(
                !apic_ids.contains(&cpu.apic_id()),
                "APIC id {} listed twice",
                cpu.apic_id()
            );
            apic_ids[n] = cpu.apic_id();
            n += 1;
        });
        assert_eq!(n, 4);
        assert_eq!(indices, 0b1111, "core indices are dense from 0");
    });

    ktest!(core_sets_display_as_lists, {
        assert_eq!(alloc::format!("{}", CoreSet(0b1110)), "1 2 3");
        assert_eq!(alloc::format!("{}", CoreSet(1 << 63 | 1)), "0 63");
        assert_eq!(alloc::format!("{}", CoreSet(0)), "");
    });

    fn whoami(_: usize) -> usize {
        // Runs with interrupts off (in the call handler, or inline under the caller's guard).
        assert!(!interrupts::are_enabled(), "call_on ran with interrupts on");
        percpu::index() as usize
    }

    ktest!(call_on_runs_there, {
        assert_eq!(cores(), 4);
        for c in 0..cores() {
            assert_eq!(call_on(c, whoami, 0), c as usize, "call_on({c})");
        }
        // The argument and result pass through.
        assert_eq!(call_on(1, |x| x * 3, 14), 42);
    });

    fn ticks_here(_: usize) -> usize {
        percpu::current().ticks() as usize
    }

    ktest!(aps_tick, {
        assert_eq!(cores(), 4);
        let before: [usize; 4] = core::array::from_fn(|c| call_on(c as u32, ticks_here, 0));
        let start = time::nanos_since_boot();
        while time::nanos_since_boot() - start < 100_000_000 {
            core::hint::spin_loop();
        }
        for c in 1..4 {
            let n = call_on(c, ticks_here, 0) - before[c as usize];
            assert!(n >= 5, "core {c}: only {n} timer ticks in 100 ms");
        }
    });

    ktest!(reschedule_ipi_reaches_every_other_core, {
        assert_eq!(cores(), 4);
        let count = |c: usize| sched::RESCHEDULE_IPIS[c].load(Ordering::SeqCst);
        let (me, before) = interrupts::without_interrupts(|| {
            let before: [u64; 4] = core::array::from_fn(count);
            // The shorthand leaves out the sending core: this one, while interrupts are off.
            apic::send_ipi_all_but_self(VECTOR_RESCHEDULE);
            (percpu::index() as usize, before)
        });
        let start = time::nanos_since_boot();
        for c in (0..4).filter(|&c| c != me) {
            while count(c) == before[c] {
                assert!(
                    time::nanos_since_boot() - start < 5_000_000_000,
                    "core {c} took no reschedule IPI"
                );
                core::hint::spin_loop();
            }
        }
        assert_eq!(count(me), before[me], "the sending core took the IPI too");
        // A single core, by APIC id.
        let one = percpu::get(2).expect("core 2 is up");
        let before = count(2);
        apic::send_ipi(one.apic_id(), VECTOR_RESCHEDULE);
        while count(2) == before {
            assert!(
                time::nanos_since_boot() - start < 5_000_000_000,
                "core 2 took no reschedule IPI"
            );
            core::hint::spin_loop();
        }
    });

    /// The core [`record_core`] ran on (`u64::MAX` before it ran).
    static RAN_ON: AtomicU64 = AtomicU64::new(u64::MAX);

    fn record_core() {
        RAN_ON.store(
            u64::from(interrupts::without_interrupts(percpu::index)),
            Ordering::SeqCst,
        );
    }

    fn spawn_recorder(_: usize) -> usize {
        sched::spawn_kernel(record_core, "recorder").expect("a thread") as usize
    }

    ktest!(kernel_thread_spawned_on_a_core_runs_there, {
        assert_eq!(cores(), 4);
        RAN_ON.store(u64::MAX, Ordering::SeqCst);
        // Queued on core 1, the core that makes it ready, and run by core 1's idle loop.
        let id = call_on(1, spawn_recorder, 0) as sched::ThreadId;
        // Joined only once it has exited, so the join does not block: a wake-up from core 1
        // would move this thread there.
        let start = time::nanos_since_boot();
        while !matches!(sched::thread_state(id), Some(sched::ThreadState::Exited(_))) {
            assert!(
                time::nanos_since_boot() - start < 10_000_000_000,
                "the thread spawned on core 1 did not finish"
            );
            sched::sleep(1_000_000);
        }
        assert_eq!(sched::join(id), ExitStatus::Exited(0));
        assert_eq!(RAN_ON.load(Ordering::SeqCst), 1);
    });

    ktest!(smp1_smoke, {
        // Run on its own at -smp 1 (xtask), and with every other test at -smp 4.
        assert_eq!(
            process::run_program(&Job::root(), TEST_EXIT_ZERO_ELF, "exit_zero"),
            ExitStatus::Exited(0)
        );
        // One channel round trip: a ping one way, a pong back.
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED).expect("room for a job");
        let mut table = HandleTable::new(&job);
        let (a, b) = channel::create(&job).expect("room for a channel");
        let send = |from: &Arc<channel::End>, table: &mut HandleTable, bytes: &[u8]| {
            let mut m = Message::new(&job, Identity::ROOT.stamp(1), bytes.len(), 0).expect("room");
            m.bytes_mut().copy_from_slice(bytes);
            from.write(m, table, &[]).expect("the peer is open");
        };
        let receive = |at: &Arc<channel::End>, table: &mut HandleTable| {
            let got = at
                .read(table, MSG_MAX_BYTES, MSG_MAX_HANDLES, |_| Ok(()))
                .map_err(|(e, _)| e)
                .expect("a message is queued");
            alloc::vec::Vec::from(got.bytes())
        };
        send(&a, &mut table, b"ping");
        assert_eq!(receive(&b, &mut table), b"ping");
        send(&b, &mut table, b"pong");
        assert_eq!(receive(&a, &mut table), b"pong");
    });

    /// Set by [`spam`] once it runs on core 2.
    static SPAMMING: AtomicBool = AtomicBool::new(false);

    /// Writes log lines (holding the log lock, interrupts off) for up to 5 s, in core 2's call
    /// handler: only an NMI can stop it.
    fn spam(_: usize) -> usize {
        SPAMMING.store(true, Ordering::SeqCst);
        let start = time::nanos_since_boot();
        let mut i = 0usize;
        while time::nanos_since_boot() - start < 5_000_000_000 {
            kinfo!(tag: "spam", "core 2 writes line {i}");
            i += 1;
        }
        i
    }

    fn call_spam() {
        call_on(2, spam, 0);
    }

    // The panic stops every other core before it prints, core 2 included although it spins
    // with interrupts off: the harness fails the test if any core is still running when the
    // panic is reported, and xtask checks that the pass line came out whole.
    ktest!(should_panic(expected = "while core 2 writes") panic_halts_other_cores, {
        assert_eq!(cores(), 4);
        SPAMMING.store(false, Ordering::SeqCst);
        let _spammer = sched::spawn_kernel(call_spam, "call-spam").expect("a thread");
        let start = time::nanos_since_boot();
        while !SPAMMING.load(Ordering::SeqCst) {
            assert!(
                time::nanos_since_boot() - start < 10_000_000_000,
                "core 2 never started writing"
            );
            sched::sleep(1_000_000);
        }
        panic!(
            "core {} panics while core 2 writes",
            interrupts::without_interrupts(percpu::index)
        );
    });
}
