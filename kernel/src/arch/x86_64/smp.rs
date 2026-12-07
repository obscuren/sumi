//! The other cores: starting them, inter-processor interrupts (IPIs), running a function on
//! another core, and stopping every core when the kernel panics.
//!
//! # Start-up
//!
//! The bootloader parks every application processor (AP) and lists them in its MP response.
//! [`start_aps`] starts them one at a time at [`ap_entry`], each on a fresh guarded kernel
//! stack. Each start is an attempt with its own slot in the start-up records (`AP_STACKS`,
//! `AP_STATES`, ...), and offers the AP the next free core index: core indices stay dense
//! (core 0 is the bootstrap core, the APs that come up are 1, 2, ... with no gap), because an
//! AP that fails gives its index to the next one. An AP that reports in late still finds its
//! own slot, sees that core 0 gave up on it, and parks before it touches anything shared (it
//! never registers, so its index cannot collide with the AP that took it over). The entry sets
//! `EFER.NXE` (the kernel's page tables use the NX bit), loads the kernel's page tables and
//! switches to that stack; then [`ap_main`] sets the core up in this order:
//! 1. `cpu::init_core`: its GDT, TSS and guarded IST stacks, the shared IDT, CR4, its `PerCpu`
//!    and the `syscall` MSRs. A core whose SMAP support differs from core 0's is left out.
//! 2. `sched::init_ap`: its idle thread becomes its running thread, so a timer tick finds one.
//! 3. `apic::init_ap`: its local APIC and timer, with the bootstrap core's calibration.
//! 4. The clock check: its `time::nanos_since_boot()` must not read behind the time core 0
//!    started it at (the TSC is assumed synchronised; a core behind is logged).
//! 5. It reports in and registers its `PerCpu` (`percpu::register`), then `sched::run_ap`
//!    makes its deferred-work thread and switches to its idle thread, which enables
//!    interrupts.
//!
//! Core 0 waits up to [`AP_START_TIMEOUT_NS`] for each to report in; one that does not is
//! logged (by APIC id) as failed and stays out for good, even if it reports in later (it then
//! parks itself). Once `MAX_CPUS` cores are up, or after [`MAX_AP_STARTS`] attempts, the rest
//! are left parked in the bootloader. Each AP's boot stack is abandoned once it switches to its
//! idle thread (or parks), and never freed.
//!
//! # IPIs
//!
//! Each kind has its own vector; the handlers run with interrupts off and take no sleeping lock:
//! - [`VECTOR_RESCHEDULE`]: look at the run queue now (`sched::reschedule_interrupt`): a thread
//!   that outranks the running one was queued here, or a thread running here was killed.
//! - [`tlb::VECTOR_SHOOTDOWN`]: flush the range in this core's shootdown mailbox (`tlb`).
//! - [`VECTOR_CALL`]: run the function [`call_on`] posted in this core's mailbox.
//! - [`VECTOR_HALT`]: stop for good.
//!
//! # Stopping every core
//!
//! A panic first stops every other core that came up ([`stop_other_cores`]), so that nothing
//! else runs on a broken kernel and the panic report comes out whole. A core spinning with
//! interrupts off (in an interrupt handler, or holding an `IrqSpinLock`) never takes a
//! fixed-vector interrupt, so the stop is a non-maskable interrupt: the NMI handler halts the
//! core once [`HALTING`] is set ([`halt_if_stopping`]). An AP still starting gets no NMI (it
//! is not registered): it checks [`HALTING`] itself when it starts and right after it
//! registers, and counts as running while it is in between ([`AP_UNREGISTERED`]). A halted
//! core stays where it was,
//! holding whatever locks it held: the panic path takes none it could wait for (serial output
//! is lock-free; the log lock is taken over once every other core confirmed it halted, and
//! the framebuffer is skipped if its lock is held and a core did not confirm).

use core::arch::naked_asm;
use core::fmt;
use core::sync::atomic::{
    AtomicBool, AtomicPtr, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering, fence,
};

use x86_64::instructions::{hlt, interrupts};

use super::percpu::{self, MAX_CPUS};
use super::trap::TrapFrame;
use super::{apic, cpu, idt, tlb};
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
/// The most APs core 0 tries to start (successful or not): the size of the start-up records.
pub const MAX_AP_STARTS: usize = 2 * MAX_CPUS;

/// Nanoseconds since `begin` (a `time::nanos_since_boot()` reading), 0 if the clock reads
/// earlier: the thread may have moved to a core whose clock is slightly behind.
fn since(begin: u64) -> u64 {
    time::nanos_since_boot().saturating_sub(begin)
}

/// The number of cores that came up (1 until [`start_aps`] has run).
static CORES: AtomicU32 = AtomicU32::new(1);

/// The kernel's PML4, which an AP loads first. Written by core 0 before it starts any AP.
static AP_CR3: AtomicU64 = AtomicU64::new(0);
// The start-up records, by slot (one per start attempt; the AP finds its slot in its
// `MpInfo`'s `extra_argument`). Written by core 0 before it starts the AP of that slot.

/// The AP's boot stack top.
static AP_STACKS: [AtomicU64; MAX_AP_STARTS] = [const { AtomicU64::new(0) }; MAX_AP_STARTS];
/// The core index offered to the AP (it becomes that core if it comes up in time).
static AP_INDICES: [AtomicU32; MAX_AP_STARTS] = [const { AtomicU32::new(0) }; MAX_AP_STARTS];
/// `time::nanos_since_boot()` on core 0 when it started the AP.
static AP_STARTED_AT: [AtomicU64; MAX_AP_STARTS] = [const { AtomicU64::new(0) }; MAX_AP_STARTS];
/// The AP's start-up state (see the constants below).
static AP_STATES: [AtomicU8; MAX_AP_STARTS] = [const { AtomicU8::new(NOT_STARTED) }; MAX_AP_STARTS];
/// The AP's local APIC id.
static AP_APIC_IDS: [AtomicU32; MAX_AP_STARTS] = [const { AtomicU32::new(0) }; MAX_AP_STARTS];
/// Whether the AP runs kernel code without being registered: from the start of `ap_main` until
/// it parks or is about to register. Set and cleared by the AP itself, whatever core 0 thinks
/// of it (a core given up on may still be in a log line). No NMI reaches such a core (a panic
/// finds the cores it stops among the registered ones), and it may log (`cpu::init_core`,
/// `ap_main`): [`stop_other_cores`] counts it as running until it clears this.
static AP_UNREGISTERED: [AtomicBool; MAX_AP_STARTS] =
    [const { AtomicBool::new(false) }; MAX_AP_STARTS];

const NOT_STARTED: u8 = 0;
/// Core 0 started it and waits for it.
const STARTING: u8 = 1;
/// As [`STARTING`], but it is to leave itself out (ktest builds, [`TEST_FAIL_STARTS`]).
const TEST_LEAVE_OUT: u8 = 6;
/// It reported in in time, and is registering.
const JOINING: u8 = 2;
/// It is registered: it runs threads.
const UP: u8 = 3;
/// It did not report in in time: core 0 gave up on it, and it stays out.
const FAILED: u8 = 4;
/// It left itself out (its SMAP support differs from core 0's).
const LEFT_OUT: u8 = 5;

/// The kernel command-line word (ktest builds) that makes core 0 panic while the first AP
/// starts, in one of two ways: `=hold`, while the AP, not yet registered, holds the log lock;
/// `=late`, while the AP, about to register, waits for the panic before it does.
#[cfg(feature = "ktest")]
pub const TEST_AP_PANIC: &str = "sumi.test_ap_panic";
/// The panic message of `sumi.test_ap_panic=hold`.
#[cfg(feature = "ktest")]
const TEST_AP_PANIC_HOLD: &str = "smp: panic while a starting core holds the log lock";
/// The panic message of `sumi.test_ap_panic=late`.
#[cfg(feature = "ktest")]
const TEST_AP_PANIC_LATE: &str = "smp: panic while a starting core waits to register";
/// The boot's [`TEST_AP_PANIC`] mode: 0 (none), [`TEST_HOLD`] or [`TEST_LATE`]. Written by
/// core 0 before it starts any AP (ordered by the start).
#[cfg(feature = "ktest")]
static TEST_AP_PANIC_MODE: AtomicU8 = AtomicU8::new(0);
#[cfg(feature = "ktest")]
const TEST_HOLD: u8 = 1;
#[cfg(feature = "ktest")]
const TEST_LATE: u8 = 2;
/// Set by the first AP once it is where its [`TEST_AP_PANIC`] mode wants the panic.
#[cfg(feature = "ktest")]
static TEST_AP_READY: AtomicBool = AtomicBool::new(false);
/// Set by [`stop_other_cores`] once it has chosen the cores it stops (ktest builds): a core
/// that registers after this is not among them.
#[cfg(feature = "ktest")]
static STOP_SET_TAKEN: AtomicBool = AtomicBool::new(false);

/// The number of cores that came up, the bootstrap core included.
pub fn cores() -> u32 {
    CORES.load(Ordering::Acquire)
}

/// A set of core indices, displayed as `1 2 3`.
#[derive(Clone, Copy)]
struct CoreSet(u64);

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

/// The kernel command-line word that makes [`start_aps`] fail its first two starts (ktest
/// builds): core 0 gives up on the first AP before it even starts it (as if it had timed out),
/// and the second leaves itself out (as if its SMAP support differed). The next APs take the
/// indices from 1 on.
#[cfg(feature = "ktest")]
pub const TEST_FAIL_STARTS: &str = "sumi.test_ap_fail";

/// Whether this boot fails the first two starts on purpose ([`TEST_FAIL_STARTS`]).
fn failing_starts() -> bool {
    #[cfg(feature = "ktest")]
    return boot::cmdline()
        .split_whitespace()
        .any(|w| w == TEST_FAIL_STARTS);
    #[cfg(not(feature = "ktest"))]
    false
}

/// Starts every other core the bootloader found (see the module docs) and installs the IPI
/// handlers. Call once, on core 0, after the scheduler is running there and before the first
/// user process.
pub fn start_aps() {
    idt::register(VECTOR_RESCHEDULE, reschedule_interrupt);
    idt::register(VECTOR_CALL, call_interrupt);
    idt::register(VECTOR_HALT, halt_interrupt);
    idt::register(tlb::VECTOR_SHOOTDOWN, tlb::shootdown_interrupt);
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
    #[cfg(feature = "ktest")]
    {
        let mode = boot::cmdline()
            .split_whitespace()
            .find_map(|w| w.strip_prefix(TEST_AP_PANIC)?.strip_prefix('='));
        let mode = match mode {
            Some("hold") => TEST_HOLD,
            Some("late") => TEST_LATE,
            _ => 0,
        };
        // Relaxed: ordered before the first AP's start (its Release store).
        TEST_AP_PANIC_MODE.store(mode, Ordering::Relaxed);
    }
    let fail_on_purpose = failing_starts();
    let mut numbering = Numbering::new();
    for info in mp.cpus.iter().filter(|i| i.lapic_id != mp.bsp_lapic_id) {
        let Some((slot, index)) = numbering.next_start() else {
            numbering.park();
            continue;
        };
        let up = start(slot, index, info, fail_on_purpose && slot < 2);
        numbering.started(up);
    }
    let up = numbering.up();
    // Release: whoever reads the count (Acquire) finds those cores registered.
    CORES.store(1 + up.0.count_ones(), Ordering::Release);
    if up.0 != 0 {
        kok!(tag: "cpu", "cores {up} up");
    } else if numbering.failed == 0 {
        kok!(tag: "cpu", "no other cores");
    }
    if numbering.failed != 0 {
        kwarn!(tag: "cpu", "{} cores did not come up", numbering.failed);
    }
    if numbering.parked != 0 {
        kwarn!(tag: "cpu", "{} cores left parked", numbering.parked);
    }
}

/// How [`start_aps`] numbers the APs: each start gets the next slot, and offers the next free
/// core index, which only a start that succeeds uses up. So the cores that come up are
/// numbered 1, 2, ... without a gap, whichever starts fail.
struct Numbering {
    /// Start attempts so far (the next slot).
    starts: usize,
    /// Cores up, core 0 included (the next index).
    cores: u32,
    failed: usize,
    parked: usize,
}

impl Numbering {
    fn new() -> Numbering {
        Numbering {
            starts: 0,
            cores: 1,
            failed: 0,
            parked: 0,
        }
    }

    /// The slot and core index of the next start, or `None` if `MAX_CPUS` cores are up or
    /// every slot is used: the AP stays parked.
    fn next_start(&self) -> Option<(usize, u32)> {
        ((self.cores as usize) < MAX_CPUS && self.starts < MAX_AP_STARTS)
            .then_some((self.starts, self.cores))
    }

    /// Records the outcome of the start [`Numbering::next_start`] gave.
    fn started(&mut self, up: bool) {
        self.starts += 1;
        if up {
            self.cores += 1;
        } else {
            self.failed += 1;
        }
    }

    /// Records an AP left parked.
    fn park(&mut self) {
        self.parked += 1;
    }

    /// The APs' indices that came up: 1 up to the number of cores, without a gap.
    fn up(&self) -> CoreSet {
        // `cores` is 1 to `MAX_CPUS` (64): the low `cores` bits, but core 0's.
        CoreSet(u64::MAX >> (64 - self.cores) & !1)
    }
}

/// Starts the AP the bootloader describes in `info`, from start-up slot `slot`, as core
/// `index`, and waits for it to come up. Returns whether it did. With `fail` (a ktest boot
/// with [`TEST_FAIL_STARTS`]), slot 0 is given up on before it starts and slot 1 leaves itself
/// out.
fn start(slot: usize, index: u32, info: &'static MpInfo, fail: bool) -> bool {
    let apic_id = info.lapic_id;
    let Some(stack) = kstack::alloc() else {
        kwarn!(tag: "cpu", "APIC id {apic_id}: no memory for a boot stack");
        return false;
    };
    // The AP runs on it until it switches to its idle thread, and a late AP may still start on
    // it: it is never freed (`KernelStack` has no destructor; dropping it leaks the stack).
    AP_STACKS[slot].store(stack.top().as_u64(), Ordering::Relaxed);
    AP_INDICES[slot].store(index, Ordering::Relaxed);
    AP_APIC_IDS[slot].store(apic_id, Ordering::Relaxed);
    // On purpose: as if it had timed out before it reported in.
    let given_up = fail && slot == 0;
    AP_STATES[slot].store(
        match (given_up, fail && slot == 1) {
            (true, _) => FAILED,
            (_, true) => TEST_LEAVE_OUT,
            _ => STARTING,
        },
        Ordering::Relaxed,
    );
    AP_STARTED_AT[slot].store(time::nanos_since_boot(), Ordering::Relaxed);
    // SAFETY: `ap_entry` starts from the bootloader's AP state (see its docs); each AP is
    // started once, as the loop in `start_aps` visits it once. The stores above are ordered
    // before the start (its Release store).
    unsafe { info.start(ap_entry, slot as u64) };
    let begin = time::nanos_since_boot();
    loop {
        #[cfg(feature = "ktest")]
        if slot == 0 {
            match TEST_AP_PANIC_MODE.load(Ordering::Relaxed) {
                0 => {}
                mode => {
                    if TEST_AP_READY.load(Ordering::SeqCst) {
                        panic!(
                            "{}",
                            if mode == TEST_HOLD {
                                TEST_AP_PANIC_HOLD
                            } else {
                                TEST_AP_PANIC_LATE
                            }
                        );
                    }
                    assert!(
                        since(begin) < 60_000_000_000,
                        "smp: the test AP never got ready"
                    );
                    core::hint::spin_loop();
                    continue;
                }
            }
        }
        // Acquire: pairs with the AP's Release stores, so its `PerCpu` is registered once UP.
        match AP_STATES[slot].load(Ordering::Acquire) {
            UP => return true,
            LEFT_OUT => {
                kwarn!(tag: "cpu", "APIC id {apic_id}: left out");
                return false;
            }
            FAILED => {
                kwarn!(tag: "cpu", "APIC id {apic_id}: given up on (test)");
                return false;
            }
            STARTING | TEST_LEAVE_OUT if since(begin) >= AP_START_TIMEOUT_NS => {
                // It may report in at this very moment: whoever moves it on first wins.
                let state = AP_STATES[slot].load(Ordering::Acquire);
                if (state == STARTING || state == TEST_LEAVE_OUT)
                    && AP_STATES[slot]
                        .compare_exchange(state, FAILED, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                {
                    kwarn!(
                        tag: "cpu",
                        "APIC id {apic_id}: did not report in within {} s",
                        AP_START_TIMEOUT_NS / 1_000_000_000
                    );
                    return false;
                }
            }
            // STARTING, or JOINING: it reported in and is a few instructions from UP.
            _ => core::hint::spin_loop(),
        }
    }
}

/// Where an AP starts: RDI points at its `MpInfo`, whose `extra_argument` is its slot;
/// it runs on a small bootloader stack, in the bootloader's GDT and page tables, interrupts
/// off. Sets `EFER.NXE` (the kernel's page tables use bit 63, reserved without it), loads the
/// kernel's PML4 (which maps everything the bootloader's did, and the kernel's own windows),
/// switches to the boot stack core 0 allocated for it and calls `ap_main(info, slot)` (with the
/// direction flag clear, as the Rust ABI requires).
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
        "cld",
        "call {main}",
        "ud2",
        nxe = const 1 << 11,
        cr3 = sym AP_CR3,
        extra = const boot::MP_INFO_EXTRA_ARGUMENT,
        stacks = sym AP_STACKS,
        main = sym ap_main,
    )
}

/// The AP's set-up, on its boot stack, from start-up slot `slot` (see the module docs). Never
/// returns.
extern "C" fn ap_main(info: *const MpInfo, slot: u64) -> ! {
    // SAFETY: the bootloader passes this AP's own `MpInfo`, which lives for good.
    let apic_id = unsafe { (*info).lapic_id };
    let slot = slot as usize;
    // Until it registers, no panic can stop this core with an NMI: it says it runs instead, and
    // a panic counts it as running until it parks or is about to register. SeqCst store, then
    // a fence, then the load: against the panic's store of HALTING, fence, then its loads of
    // this flag (`stop_other_cores`), either the panic sees the flag, or this core sees
    // HALTING and parks before it logs anything.
    AP_UNREGISTERED[slot].store(true, Ordering::SeqCst);
    fence(Ordering::SeqCst);
    if HALTING.load(Ordering::SeqCst) {
        leave(slot);
    }
    #[cfg(feature = "ktest")]
    if slot == 0 && TEST_AP_PANIC_MODE.load(Ordering::Relaxed) == TEST_HOLD {
        // As if the panic came while this core logged before registering (the clock warning
        // below, or the SMAP one in `cpu::init_core`); it never lets go.
        crate::klog::hold_lock_for_test();
        TEST_AP_READY.store(true, Ordering::SeqCst);
        loop {
            core::hint::spin_loop();
        }
    }
    // Core 0 stored these before it started this AP (ordered by `MpInfo::start`).
    let index = AP_INDICES[slot].load(Ordering::Relaxed);
    let state = &AP_STATES[slot];
    // Late (core 0 gave up on it, and may have offered its index to another AP): it parks
    // before it sets anything up. (Checked again when it reports in.)
    let first = state.load(Ordering::Acquire);
    if first != STARTING && first != TEST_LEAVE_OUT {
        leave(slot);
    }
    if !cpu::init_core(index, apic_id) || first == TEST_LEAVE_OUT {
        // Release: pairs with core 0's Acquire load (nothing to publish but the state).
        let _ = state.compare_exchange(first, LEFT_OUT, Ordering::Release, Ordering::Relaxed);
        leave(slot);
    }
    if state.load(Ordering::Acquire) != STARTING {
        // Core 0 gave up meanwhile: nothing shared is set up yet (its `PerCpu` is not
        // registered).
        leave(slot);
    }
    sched::init_ap();
    apic::init_ap();
    let now = time::nanos_since_boot();
    let started_at = AP_STARTED_AT[slot].load(Ordering::Relaxed);
    if now < started_at {
        kwarn!(
            tag: "cpu",
            "core {index}: its clock reads {now} ns, before the {started_at} ns core 0 \
             started it at"
        );
    }
    if state
        .compare_exchange(STARTING, JOINING, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        // Core 0 gave up waiting for it: it stays out.
        leave(slot);
    }
    // Release: a panic that sees the flag clear (Acquire) sees everything this core did
    // unregistered as done, its log lines included. From here to the check after
    // `register` it takes no lock.
    AP_UNREGISTERED[slot].store(false, Ordering::Release);
    #[cfg(feature = "ktest")]
    if slot == 0 && TEST_AP_PANIC_MODE.load(Ordering::Relaxed) == TEST_LATE {
        // Registers only once a panic has chosen the cores it stops: too late to be among them.
        TEST_AP_READY.store(true, Ordering::SeqCst);
        while !STOP_SET_TAKEN.load(Ordering::SeqCst) {
            core::hint::spin_loop();
        }
    }
    percpu::register();
    // A panic may have chosen the cores it stops before this core registered, and then sends
    // it no NMI. The fences order the registration before the load of HALTING here, and the
    // panic's store of HALTING before its walk of the registered cores: either the panic
    // finds this core (and stops it), or this core sees HALTING and stops itself.
    fence(Ordering::SeqCst);
    if HALTING.load(Ordering::SeqCst) {
        halt_here();
    }
    // Release: core 0 (Acquire) finds this core registered once it sees UP.
    state.store(UP, Ordering::Release);
    sched::run_ap()
}

/// Parks an AP that has not registered (a core left out, given up on, or starting while a
/// panic stops the cores), clearing its [`AP_UNREGISTERED`] flag first: it runs nothing more.
fn leave(slot: usize) -> ! {
    // Release: as where `ap_main` clears it before registering.
    AP_UNREGISTERED[slot].store(false, Ordering::Release);
    park()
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

/// A core's mailbox for [`call_on`]: one call at a time, from its posting until the target's
/// handler has taken it (the result goes to the caller's own [`Reply`]).
struct Mailbox {
    /// Claimed by a caller, with interrupts off until it has posted and sent the IPI; freed by
    /// the target's handler once it has taken the call.
    busy: AtomicBool,
    /// The posted `fn(usize) -> usize`, as an address.
    func: AtomicUsize,
    arg: AtomicUsize,
    /// The caller's [`Reply`]; set last, so non-null means "posted". The handler takes it.
    reply: AtomicPtr<Reply>,
}

/// Where a call's result goes: a local of the [`call_on`] that waits for it.
struct Reply {
    result: AtomicUsize,
    /// The call has run and `result` holds its result.
    done: AtomicBool,
}

static MAILBOXES: [Mailbox; MAX_CPUS] = [const {
    Mailbox {
        busy: AtomicBool::new(false),
        func: AtomicUsize::new(0),
        arg: AtomicUsize::new(0),
        reply: AtomicPtr::new(core::ptr::null_mut()),
    }
}; MAX_CPUS];

/// Runs `f(arg)` on core `cpu`, with interrupts off there (in its [`VECTOR_CALL`] handler),
/// and returns its result. The caller waits with interrupts on, so it still serves calls and
/// IPIs aimed at its own core meanwhile; it runs `f` itself, with interrupts off, if `cpu` is
/// its own core. `f` must be short and must not block. Panics if `cpu` is not up, or does not
/// run `f` within [`CALL_TIMEOUT_NS`].
///
/// A caller holds `cpu`'s mailbox only with interrupts off, from claiming it to sending the
/// IPI; the target frees it when its handler takes the call. So no preempted caller can keep
/// the mailbox from a higher-priority thread on its core that spins for it.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests (and later shootdowns)
pub fn call_on(cpu: u32, f: fn(usize) -> usize, arg: usize) -> usize {
    assert!(
        interrupts::are_enabled(),
        "smp::call_on with interrupts off"
    );
    let target = percpu::get(cpu).unwrap_or_else(|| panic!("smp::call_on: core {cpu} is not up"));
    let mailbox = &MAILBOXES[cpu as usize];
    // Alive until `done` is seen set below, which is the handler's last touch of it.
    let reply = Reply {
        result: AtomicUsize::new(0),
        done: AtomicBool::new(false),
    };
    let begin = time::nanos_since_boot();
    loop {
        {
            let _irq = IrqOff::new();
            if percpu::index() == cpu {
                return f(arg);
            }
            // Acquire: pairs with the handler's Release when it freed the mailbox, so its
            // reads of the previous call happen before the writes below.
            if mailbox
                .busy
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                mailbox.func.store(f as usize, Ordering::Relaxed);
                mailbox.arg.store(arg, Ordering::Relaxed);
                // Release: the handler (Acquire) sees `func` and `arg`. The IPI is sent after
                // this store (the APIC register write is an uncached store, which x86 does not
                // reorder with older stores), so the handler finds the call posted.
                mailbox
                    .reply
                    .store(core::ptr::from_ref(&reply).cast_mut(), Ordering::Release);
                apic::send_ipi(target.apic_id(), VECTOR_CALL);
                break;
            }
        }
        // Another caller's call is in the mailbox: wait (interrupts on) for its handler.
        assert!(
            since(begin) < CALL_TIMEOUT_NS,
            "smp::call_on: core {cpu}'s mailbox stayed busy for {} s",
            CALL_TIMEOUT_NS / 1_000_000_000
        );
        core::hint::spin_loop();
    }
    // The thread may move to `cpu` from here on: the IPI then interrupts its own core, which
    // serves it as soon as the thread waits below with interrupts on.
    let begin = time::nanos_since_boot();
    // Acquire: pairs with the handler's Release, so `result` is the call's.
    while !reply.done.load(Ordering::Acquire) {
        assert!(
            since(begin) < CALL_TIMEOUT_NS,
            "smp::call_on: core {cpu} did not run the call within {} s",
            CALL_TIMEOUT_NS / 1_000_000_000
        );
        core::hint::spin_loop();
    }
    reply.result.load(Ordering::Relaxed)
}

fn call_interrupt(_frame: &mut TrapFrame) {
    let mailbox = &MAILBOXES[percpu::index() as usize];
    // Acquire: pairs with the caller's Release, so `func` and `arg` are the call's.
    let reply = mailbox.reply.swap(core::ptr::null_mut(), Ordering::Acquire);
    if !reply.is_null() {
        let f = mailbox.func.load(Ordering::Relaxed);
        let arg = mailbox.arg.load(Ordering::Relaxed);
        // Release: the reads above happen before the next caller's writes.
        mailbox.busy.store(false, Ordering::Release);
        // SAFETY: `call_on` stores only `fn(usize) -> usize` pointers, as addresses.
        let f = unsafe { core::mem::transmute::<usize, fn(usize) -> usize>(f) };
        let result = f(arg);
        // SAFETY: the caller waits until `done` is set, so its `Reply` is alive until the
        // store below, the last touch of it here.
        let reply = unsafe { &*reply };
        reply.result.store(result, Ordering::Relaxed);
        // Release: the caller (Acquire) sees `result`.
        reply.done.store(true, Ordering::Release);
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

/// Stops every other core: sends each registered one an NMI, which halts it (see the module
/// docs), and waits (at most [`HALT_TIMEOUT_NS`]) until they have all halted and no AP runs
/// unregistered ([`AP_UNREGISTERED`]; such a core parks itself once it sees [`HALTING`]). For
/// the panic handler (interrupts off). Returns `(stopped, running)`: the cores that halted,
/// and those still running when the wait ended, unregistered APs included (by the index they
/// were offered). `running == 0` means no other core runs kernel code any more:
///
/// - a registered core is stopped by the NMI or, if it registered after the walk below, by
///   its own check of [`HALTING`] right after registering (`ap_main`);
/// - an unregistered AP either is seen running here, or sees [`HALTING`] and parks before it
///   does anything (`ap_main`'s first check); it clears its flag only when it parks or is
///   about to register, past its last log line.
pub fn stop_other_cores() -> (u64, u64) {
    HALTING.store(true, Ordering::SeqCst);
    // Pairs with the fences in `ap_main`: the store above comes before the loads below of the
    // registered cores and of the unregistered flags.
    fence(Ordering::SeqCst);
    let me = cpu::cpuid_apic_id();
    let mut others = 0u64;
    percpu::for_each(|cpu| {
        if cpu.apic_id() != me {
            others |= 1 << cpu.index();
            apic::send_nmi(cpu.apic_id());
        }
    });
    #[cfg(feature = "ktest")]
    STOP_SET_TAKEN.store(true, Ordering::SeqCst);
    let begin = time::nanos_since_boot();
    loop {
        let halted = HALTED.load(Ordering::SeqCst) & others;
        let unregistered = unregistered_aps(me);
        if halted == others && unregistered == 0 || since(begin) >= HALT_TIMEOUT_NS {
            return (halted, others & !halted | unregistered);
        }
        core::hint::spin_loop();
    }
}

/// The APs other than the one with APIC id `me` that run unregistered, by the core index they
/// were offered.
fn unregistered_aps(me: u32) -> u64 {
    let mut cores = 0;
    for slot in 0..MAX_AP_STARTS {
        // Acquire: pairs with the AP's Release clear, so a clear flag means it is past its
        // last log line. (The index and APIC id were stored before the AP started; the AP set
        // its flag after it read them.)
        if AP_UNREGISTERED[slot].load(Ordering::Acquire)
            && AP_APIC_IDS[slot].load(Ordering::Relaxed) != me
        {
            cores |= 1 << AP_INDICES[slot].load(Ordering::Relaxed);
        }
    }
    cores
}

/// In a `sumi.test_ap_panic=late` boot (ktest builds), called by the panic handler after it
/// reported: waits (at most 10 s) to see what the AP that registered after the stop did, and
/// says so on serial. Otherwise does nothing.
#[cfg(feature = "ktest")]
pub fn test_report_late_core() {
    if TEST_AP_PANIC_MODE.load(Ordering::Relaxed) != TEST_LATE {
        return;
    }
    let index = AP_INDICES[0].load(Ordering::Relaxed);
    let begin = time::nanos_since_boot();
    let outcome = loop {
        if HALTED.load(Ordering::SeqCst) & 1 << index != 0 {
            break "halted itself";
        }
        if AP_STATES[0].load(Ordering::Acquire) == UP {
            break "ran on after the panic";
        }
        if since(begin) >= 10_000_000_000 {
            break "did neither within 10 s";
        }
        core::hint::spin_loop();
    };
    crate::arch::x86_64::serial::serial_println!("smp: the late core {outcome}");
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
        while since(start) < 100_000_000 {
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
                    since(start) < 5_000_000_000,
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
                since(start) < 5_000_000_000,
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

    ktest!(kernel_thread_spawned_on_a_core_runs_there, {
        assert_eq!(cores(), 4);
        RAN_ON.store(u64::MAX, Ordering::SeqCst);
        // Another core than this thread's.
        let target = (sched::this_core() + 1) % cores();
        // Queued on the target core, whose idle loop runs it (an idle core's queue is never
        // stolen from). This thread spins meanwhile, so its own core is not idle either.
        let id = sched::spawn_kernel_on(target, record_core, "recorder").expect("a thread");
        let start = time::nanos_since_boot();
        while RAN_ON.load(Ordering::SeqCst) == u64::MAX {
            assert!(
                since(start) < 10_000_000_000,
                "the thread spawned on core {target} did not run"
            );
            core::hint::spin_loop();
        }
        assert_eq!(
            sched::join_within(id, 10_000_000_000),
            ExitStatus::Exited(0)
        );
        assert_eq!(RAN_ON.load(Ordering::SeqCst), u64::from(target));
    });

    /// Whether this boot fails the first two AP starts on purpose.
    fn failing() -> bool {
        crate::boot::cmdline()
            .split_whitespace()
            .any(|w| w == TEST_FAIL_STARTS)
    }

    // Run in every boot, and in a boot of its own with `sumi.test_ap_fail` (xtask), where the
    // first AP is given up on (it starts late and must stay out) and the second leaves itself
    // out: the third comes up, as core 1.
    ktest!(core_indices_stay_dense, {
        let expected = if failing() { 2 } else { 4 };
        assert_eq!(cores(), expected, "QEMU runs -smp 4");
        let mut apic_ids = [u32::MAX; MAX_CPUS];
        for c in 0..cores() {
            let cpu = percpu::get(c).unwrap_or_else(|| panic!("core {c} is not up"));
            assert_eq!(cpu.index(), c);
            assert!(!apic_ids.contains(&cpu.apic_id()), "APIC id listed twice");
            apic_ids[c as usize] = cpu.apic_id();
            assert_eq!(call_on(c, whoami, 0), c as usize, "call_on({c})");
        }
        for c in cores()..MAX_CPUS as u32 {
            assert!(percpu::get(c).is_none(), "core {c} is up past cores()");
        }
        if failing() {
            let mp = crate::boot::mp().expect("an MP response");
            let aps: alloc::vec::Vec<u32> = mp
                .cpus
                .iter()
                .map(|i| i.lapic_id)
                .filter(|&id| id != mp.bsp_lapic_id)
                .collect();
            let states = |slot: usize| AP_STATES[slot].load(Ordering::SeqCst);
            assert_eq!(aps.len(), 3);
            assert_eq!([states(0), states(1), states(2)], [FAILED, LEFT_OUT, UP]);
            // Index 1 was offered to each in turn; the third took it.
            let indices: [u32; 3] = core::array::from_fn(|s| AP_INDICES[s].load(Ordering::SeqCst));
            assert_eq!(indices, [1, 1, 1]);
            // Neither failed AP is registered; the third is core 1.
            assert!(!apic_ids.contains(&aps[0]) && !apic_ids.contains(&aps[1]));
            assert_eq!(apic_ids[1], aps[2]);
        }
    });

    ktest!(numbering_skips_no_index, {
        let mut n = Numbering::new();
        let mut offered = alloc::vec::Vec::new();
        for up in [false, true, false, false, true, true] {
            let (slot, index) = n.next_start().expect("room");
            offered.push((slot, index));
            n.started(up);
        }
        assert_eq!(
            offered,
            [(0, 1), (1, 1), (2, 2), (3, 2), (4, 2), (5, 3)],
            "(slot, index) of each start"
        );
        assert_eq!(alloc::format!("{}", n.up()), "1 2 3");
        assert_eq!(n.failed, 3);
        // MAX_CPUS cores up: the rest stay parked.
        let mut full = Numbering::new();
        while full.next_start().is_some() {
            full.started(true);
        }
        assert_eq!(full.cores as usize, MAX_CPUS);
        assert_eq!(full.up().0, !1, "cores 1 to 63");
        // Every slot used up by failures: the rest stay parked too.
        let mut failing = Numbering::new();
        while failing.next_start().is_some() {
            failing.started(false);
        }
        assert_eq!(failing.starts, MAX_AP_STARTS);
        assert_eq!(failing.up().0, 0);
    });

    ktest!(smp1_smoke, {
        // Run on its own at -smp 1 (xtask), and with every other test at -smp 4.
        assert_eq!(
            process::run_program(&Job::root(), TEST_EXIT_ZERO_ELF, "exit_zero"),
            ExitStatus::Exited(0)
        );
        // One channel round trip: a ping one way, a pong back.
        let job =
            Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).expect("room for a job");
        let mut table = HandleTable::new(&job);
        let (a, b) = channel::create(&job).expect("room for a channel");
        let send = |from: &Arc<channel::End>, table: &mut HandleTable, bytes: &[u8]| {
            let mut m =
                Message::new(from, Identity::ROOT.stamp(1, 1), bytes.len(), 0).expect("room");
            m.bytes_mut().copy_from_slice(bytes);
            from.write(m, table, &[]).expect("the peer is open");
        };
        let receive = |at: &Arc<channel::End>, table: &mut HandleTable| {
            let got = at
                .read(table, MSG_MAX_BYTES, MSG_MAX_HANDLES)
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
        while since(start) < 5_000_000_000 {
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
                since(start) < 10_000_000_000,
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
