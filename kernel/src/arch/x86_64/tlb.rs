//! TLB shootdown: before a frame or a virtual range is reused, every core that may still hold a
//! translation of it drops that translation.
//!
//! # Who may hold a translation
//!
//! - **User pages:** only the cores that have the address space loaded, its set of active
//!   cores (`vmm::switch_to` keeps it: a core joins before it loads the address space and
//!   leaves after it has loaded another). Sumi uses no PCIDs and maps no user page global, so a
//!   core that has left holds none.
//! - **Kernel pages:** any core (the kernel half is shared): [`all_cores`].
//!
//! # A shootdown
//!
//! [`shootdown`] runs after the page tables have changed. It flushes the range on the running
//! core if that core is in the mask, then posts the range to every other core of the mask and
//! sends it [`VECTOR_SHOOTDOWN`], then waits until each has acknowledged. A target flushes the
//! range page by page (`invlpg`), or its whole TLB past [`SHOOTDOWN_FULL_FLUSH_PAGES`] pages.
//! Only once `shootdown` has returned may the caller reuse the frames or the range.
//!
//! **Mailboxes.** Each core has one, holding one request at a time. An initiator claims a
//! target's mailbox, writes the range and the address of its acknowledgement mask (a local of
//! its `shootdown` call), then sends the IPI, all with interrupts off (so it is never
//! preempted while it holds a mailbox it has not posted to). The target's handler copies the
//! request out, frees the mailbox, flushes, and only then clears its bit in the initiator's
//! mask. So a second initiator aimed at the same core waits for the mailbox, and no request is
//! overwritten; and every request has its own IPI, sent after it was posted, so none is lost
//! when two IPIs of the vector merge (one that finds the mailbox empty does nothing).
//!
//! # Why it cannot deadlock
//!
//! A core acknowledges in its interrupt handler, which takes no lock and waits for nothing. So
//! an acknowledgement is held up only while the target has interrupts off, and every stretch
//! with interrupts off ends: it waits only for `IrqSpinLock`s (whose holders have interrupts
//! off too, and do not wait for this), or for a switching core's hand-off. What would break this
//! is waiting for acknowledgements with interrupts off, so [`shootdown`] asserts that interrupts
//! are on, while it claims mailboxes and while it waits. With interrupts on:
//! - it holds no `IrqSpinLock` (every holder has interrupts off), so a target is never stuck
//!   spinning for a lock the initiator holds. The kernel address space's lock is one:
//!   `kstack::free` unmaps under it, releases it, then shoots down.
//! - it serves the shootdowns aimed at its own core while it waits. Two cores shooting down to
//!   each other at once each acknowledge the other's request in their handler.
//!
//! **Waiting under a sleeping lock.** A shootdown is waited for with interrupts on and no
//! spinning lock held: no `IrqSpinLock` (asserted, through the interrupt flag) and no other
//! spin lock (the kernel has none). It may be waited for under a sleeping lock
//! (`sync::Mutex`): `vmo_unmap` holds the process's address-space lock while
//! `AddressSpace::unmap_object` shoots down, since the address space must not change between
//! the unmap and its shootdown. That cannot hold anyone up past the wait: a thread that wants
//! the lock meanwhile blocks (it does not spin), so its core runs something else and takes the
//! shootdown IPI as any core does; the wait ends, and the holder releases the lock.

use core::ops::Range;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};

use x86_64::VirtAddr;
use x86_64::instructions::{interrupts, tlb};
use x86_64::registers::control::{Cr4, Cr4Flags};

use super::apic;
use super::percpu::{self, MAX_CPUS};
use super::trap::TrapFrame;
use crate::sync::IrqOff;
use crate::time;

/// "Flush the range in your mailbox."
pub const VECTOR_SHOOTDOWN: u8 = 0xF1;
/// Past this many pages, a core flushes its whole TLB rather than page by page.
pub const SHOOTDOWN_FULL_FLUSH_PAGES: u64 = 32;
/// How long [`shootdown`] waits for a mailbox, and for the acknowledgements, before it panics.
const SHOOTDOWN_TIMEOUT_NS: u64 = 10_000_000_000;

const PAGE_SIZE: u64 = 4096;

/// A core's shootdown mailbox: one request at a time (see the module docs).
struct Mailbox {
    /// Claimed by an initiator; freed by the target once it has copied the request out.
    busy: AtomicBool,
    /// The first page of the range.
    start: AtomicU64,
    /// The range's length in pages.
    pages: AtomicU64,
    /// The initiator's acknowledgement mask; set last, so non-null means "posted". The target
    /// takes it (null again) and clears its own bit in it once it has flushed.
    ack: AtomicPtr<AtomicU64>,
}

static MAILBOXES: [Mailbox; MAX_CPUS] = [const {
    Mailbox {
        busy: AtomicBool::new(false),
        start: AtomicU64::new(0),
        pages: AtomicU64::new(0),
        ack: AtomicPtr::new(ptr::null_mut()),
    }
}; MAX_CPUS];

/// Requests each core has served (ktest builds).
#[cfg(feature = "ktest")]
static SERVED: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
/// The start address [`WATCHED`] counts requests for (ktest builds; `u64::MAX`: none).
#[cfg(feature = "ktest")]
static WATCH: AtomicU64 = AtomicU64::new(u64::MAX);
/// Requests starting at [`WATCH`] each core has acknowledged (ktest builds).
#[cfg(feature = "ktest")]
static WATCHED: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];

/// Every core that has come up, as a mask: the targets of a kernel unmap.
pub fn all_cores() -> u64 {
    let mut mask = 0;
    percpu::for_each(|cpu| mask |= 1 << cpu.index());
    mask
}

/// Nanoseconds since `begin` (0 if the clock reads earlier: the thread may have moved to a core
/// whose clock is slightly behind).
fn since(begin: u64) -> u64 {
    time::nanos_since_boot().saturating_sub(begin)
}

/// The pages of `range`: its first page, and how many pages it touches.
fn pages_of(range: &Range<VirtAddr>) -> (u64, u64) {
    let start = range.start.align_down(PAGE_SIZE).as_u64();
    let end = range.end.as_u64();
    if end <= start {
        return (start, 0);
    }
    (start, (end - start).div_ceil(PAGE_SIZE))
}

/// Drops the running core's translations of `pages` pages from `start`: page by page, or all
/// of them past [`SHOOTDOWN_FULL_FLUSH_PAGES`]. Interrupts off (the CR4 toggle must not be
/// interrupted halfway).
fn flush_local(start: u64, pages: u64) {
    if pages > SHOOTDOWN_FULL_FLUSH_PAGES {
        let cr4 = Cr4::read();
        if cr4.contains(Cr4Flags::PAGE_GLOBAL) {
            // Turning global pages off and on drops every translation, global ones included
            // (the bootloader's kernel mappings may be global).
            // SAFETY: only the PGE bit changes, and back; nothing depends on it in between.
            unsafe {
                Cr4::write(cr4 - Cr4Flags::PAGE_GLOBAL);
                Cr4::write(cr4);
            }
        } else {
            tlb::flush_all();
        }
    } else {
        for i in 0..pages {
            tlb::flush(VirtAddr::new(start + i * PAGE_SIZE));
        }
    }
}

/// Drops every translation of `range` on the cores of `mask`, the running one included, and
/// returns once each has. Call it after changing the page tables, and reuse the frames or the
/// range only after it returns. Must be called with interrupts on, and so holding no
/// `IrqSpinLock` (see the module docs): asserted. Panics if a core does not acknowledge within
/// [`SHOOTDOWN_TIMEOUT_NS`]. Cores of `mask` that are not up are skipped (they run nothing).
pub fn shootdown(mask: u64, range: Range<VirtAddr>) {
    assert!(
        interrupts::are_enabled(),
        "tlb: shootdown with interrupts off (or an IrqSpinLock held)"
    );
    let (start, pages) = pages_of(&range);
    if pages == 0 {
        return;
    }
    // The cores yet to acknowledge, by bit. It lives until every bit is clear (below).
    let pending = AtomicU64::new(0);
    let others = {
        // "The running core" holds only while the thread cannot move.
        let _irq = IrqOff::new();
        let me = percpu::index();
        if mask & 1 << me != 0 {
            flush_local(start, pages);
        }
        mask & !(1 << me)
    };
    // The thread may move from here on, even onto a target: it then sends that IPI to its own
    // core, and serves it while it waits (with interrupts on).
    for target in (0..MAX_CPUS as u32).filter(|&c| others & 1 << c != 0) {
        if let Some(cpu) = percpu::get(target) {
            post(target, cpu.apic_id(), start, pages, &pending);
        }
    }
    let begin = time::nanos_since_boot();
    // Acquire: pairs with each target's Release, after its flush.
    while pending.load(Ordering::Acquire) != 0 {
        assert!(
            since(begin) < SHOOTDOWN_TIMEOUT_NS,
            "tlb: cores {} did not acknowledge a shootdown within {} s",
            super::smp::display_cores(pending.load(Ordering::Relaxed)),
            SHOOTDOWN_TIMEOUT_NS / 1_000_000_000
        );
        core::hint::spin_loop();
    }
}

/// Posts the range to core `target` (APIC id `apic_id`), with `pending` to acknowledge in, and
/// sends it the IPI. Waits while another initiator's request is in its mailbox, with
/// interrupts on between attempts (so it serves the shootdowns aimed at its own core).
///
/// Each attempt runs with interrupts off, and a successful one posts and sends before it turns
/// them back on: the thread cannot be preempted while it holds the mailbox, so the mailbox is
/// only ever held by a posted request, which the target frees in its handler. (Were the
/// initiator preempted between claiming and sending, a higher-priority thread on its core
/// spinning for the same mailbox would keep it from ever running again.)
fn post(target: u32, apic_id: u32, start: u64, pages: u64, pending: &AtomicU64) {
    let mailbox = &MAILBOXES[target as usize];
    let begin = time::nanos_since_boot();
    loop {
        {
            let _irq = IrqOff::new();
            // Acquire: pairs with the handler's Release when it freed the mailbox, so its
            // reads of the previous request happen before the writes below.
            if mailbox
                .busy
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                mailbox.start.store(start, Ordering::Relaxed);
                mailbox.pages.store(pages, Ordering::Relaxed);
                // The bit is set before the request is posted, so the target's clear comes
                // after it.
                pending.fetch_or(1 << target, Ordering::Relaxed);
                // Release: the handler (Acquire) sees the range and the bit. The IPI is sent
                // after this store (the APIC register write is an uncached store, which x86
                // does not reorder with older stores), so the handler finds the request posted.
                mailbox
                    .ack
                    .store(ptr::from_ref(pending).cast_mut(), Ordering::Release);
                apic::send_ipi(apic_id, VECTOR_SHOOTDOWN);
                return;
            }
        }
        assert!(
            since(begin) < SHOOTDOWN_TIMEOUT_NS,
            "tlb: core {target}'s shootdown mailbox stayed busy for {} s",
            SHOOTDOWN_TIMEOUT_NS / 1_000_000_000
        );
        core::hint::spin_loop();
    }
}

/// The [`VECTOR_SHOOTDOWN`] handler (interrupts off): serves the request in this core's
/// mailbox, if any.
pub fn shootdown_interrupt(_frame: &mut TrapFrame) {
    let me = percpu::index();
    let mailbox = &MAILBOXES[me as usize];
    // Acquire: pairs with the initiator's Release, so the range is its.
    let ack = mailbox.ack.swap(ptr::null_mut(), Ordering::Acquire);
    if !ack.is_null() {
        let start = mailbox.start.load(Ordering::Relaxed);
        let pages = mailbox.pages.load(Ordering::Relaxed);
        // Release: the reads above happen before the next initiator's writes.
        mailbox.busy.store(false, Ordering::Release);
        flush_local(start, pages);
        #[cfg(feature = "ktest")]
        {
            SERVED[me as usize].fetch_add(1, Ordering::Relaxed);
            if start == WATCH.load(Ordering::Relaxed) {
                WATCHED[me as usize].fetch_add(1, Ordering::Relaxed);
            }
        }
        // SAFETY: the initiator's `shootdown` waits until its mask is 0, so the mask (a local
        // of that call) is alive until this clears the last bit; like an `Arc` count's
        // decrement, nothing touches it after that one operation.
        let ack = unsafe { &*ack };
        // Release: the flush (serializing) and the counts above come before the initiator,
        // seeing the bit clear (Acquire), reuses anything.
        ack.fetch_and(!(1 << me), Ordering::Release);
    }
    apic::eoi();
}

/// Counts requests for `addr` from now on (ktest builds): [`watched`].
#[cfg(feature = "ktest")]
pub fn watch(addr: VirtAddr) {
    WATCH.store(addr.as_u64(), Ordering::SeqCst);
}

/// Stops counting requests for the watched address (ktest builds).
#[cfg(feature = "ktest")]
pub fn unwatch() {
    WATCH.store(u64::MAX, Ordering::SeqCst);
}

/// Requests for the watched address `core` has acknowledged (ktest builds).
#[cfg(feature = "ktest")]
pub fn watched(core: u32) -> u64 {
    WATCHED[core as usize].load(Ordering::SeqCst)
}

/// Requests `core` has served (ktest builds).
#[cfg(feature = "ktest")]
pub fn served(core: u32) -> u64 {
    SERVED[core as usize].load(Ordering::SeqCst)
}

#[cfg(feature = "ktest")]
mod tests {
    use core::ops::Range;
    use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

    use sumi_abi::JobLimits;
    use x86_64::structures::paging::PageTableFlags;
    use x86_64::{PhysAddr, VirtAddr};

    use super::*;
    use crate::arch::x86_64::smp;
    use crate::boot;
    use crate::ktest::ktest;
    use crate::mm::pmm;
    use crate::mm::vmm::{self, Access, AddressSpace};
    use crate::object::handle::HandleTable;
    use crate::object::job::Job;
    use crate::object::memory::MemoryObject;
    use crate::sched::{self, ExitStatus, ThreadId, ThreadState};
    use crate::time;
    use crate::user::identity::Identity;
    use crate::user::process::Process;

    /// A kernel page no other code maps (the `vmm` tests use the start of this region).
    const TEST_PAGE: u64 = 0xFFFF_C000_0010_0000;

    /// The running core and another one. Only "the running core" at the time of the call:
    /// each test that relies on staying there checks that it did, or keeps the other cores busy
    /// so that nothing moves it (`sched::occupy_other_cores`).
    fn me_and_other() -> (u32, u32) {
        assert_eq!(smp::cores(), 4, "QEMU runs -smp 4");
        let me = sched::this_core();
        (me, if me == 1 { 2 } else { 1 })
    }

    fn since(begin: u64) -> u64 {
        time::nanos_since_boot().saturating_sub(begin)
    }

    /// Fills the frame at `frame` with `byte`, through the HHDM.
    fn fill(frame: PhysAddr, byte: u8) {
        // SAFETY: the test allocated the frame and nothing else uses it; the HHDM maps it.
        unsafe {
            core::ptr::write_bytes(
                (boot::hhdm_offset() + frame.as_u64()) as *mut u8,
                byte,
                PAGE_SIZE as usize,
            )
        };
    }

    /// Reads the byte at `addr` (for `smp::call_on`).
    fn read_byte(addr: usize) -> usize {
        // SAFETY: the test keeps a page mapped at `addr` while it calls this.
        usize::from(unsafe { (addr as *const u8).read_volatile() })
    }

    ktest!(shootdown_reaches_other_core, {
        let (_, other) = me_and_other();
        let v = VirtAddr::new(TEST_PAGE);
        let x = pmm::alloc_frame().expect("a frame");
        let y = pmm::alloc_frame().expect("a frame");
        fill(x, 0xAA);
        fill(y, 0xBB);
        let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE | PageTableFlags::NO_EXECUTE;
        vmm::kernel().lock().map(v, x, flags).expect("map");
        // The other core reads V: its TLB now maps V to X.
        assert_eq!(smp::call_on(other, read_byte, v.as_u64() as usize), 0xAA);
        assert_eq!(vmm::remap_kernel_page(v, y), x);
        assert_eq!(
            smp::call_on(other, read_byte, v.as_u64() as usize),
            0xBB,
            "core {other} read the old frame through a stale TLB entry"
        );
        let back = vmm::kernel().lock().unmap(v);
        assert_eq!(back, Ok(y));
        shootdown(all_cores(), v..v + PAGE_SIZE);
        pmm::free_frame(x);
        pmm::free_frame(y);
    });

    /// Shootdowns each side of [`crossed_shootdowns`] sends.
    const ROUNDS: u32 = 200;
    /// The core the remote side aims at.
    static PEER: AtomicU32 = AtomicU32::new(0);
    /// Both sides start together.
    static GO: AtomicBool = AtomicBool::new(false);
    /// The core the remote side ran on when it started and when it finished.
    static REMOTE_ON: [AtomicU32; 2] = [const { AtomicU32::new(u32::MAX) }; 2];
    /// When each side's loop started and finished: `[local, remote]`, each `[start, end]`.
    static LOOPS: [[AtomicU64; 2]; 2] = [const { [const { AtomicU64::new(0) }; 2] }; 2];

    /// The range of round `i` from `base`: one page, or (every other round) more than
    /// [`SHOOTDOWN_FULL_FLUSH_PAGES`], which targets flush whole. Nothing is mapped there.
    fn round_range(base: u64, i: u32) -> Range<VirtAddr> {
        let pages = if i.is_multiple_of(2) {
            1
        } else {
            2 * SHOOTDOWN_FULL_FLUSH_PAGES
        };
        VirtAddr::new(base)..VirtAddr::new(base + pages * PAGE_SIZE)
    }

    /// The remote side: [`ROUNDS`] shootdowns aimed at `PEER`, recording its core and the
    /// times its loop started and finished.
    fn remote_rounds() {
        REMOTE_ON[0].store(sched::this_core(), Ordering::SeqCst);
        let peer = PEER.load(Ordering::SeqCst);
        let begin = time::nanos_since_boot();
        while !GO.load(Ordering::SeqCst) {
            assert!(since(begin) < 10_000_000_000, "crossed: never started");
            core::hint::spin_loop();
        }
        LOOPS[1][0].store(time::nanos_since_boot(), Ordering::SeqCst);
        for i in 0..ROUNDS {
            shootdown(1 << peer, round_range(TEST_PAGE + 0x10_0000, i));
        }
        LOOPS[1][1].store(time::nanos_since_boot(), Ordering::SeqCst);
        REMOTE_ON[1].store(sched::this_core(), Ordering::SeqCst);
    }

    // Review Focus 3: two cores shooting down to each other at once do not deadlock. Each waits
    // with interrupts on, so it serves the other's request while it waits for its own.
    ktest!(crossed_shootdowns, {
        // Kept busy at the kernel level, the other cores never go idle to steal this thread,
        // and no thread outranks it here, so it stays on its core (the remote side shares its
        // core with an occupier, taking turns at the same level, and stays there likewise).
        let occupied = sched::occupy_other_cores();
        let (me, other) = me_and_other();
        assert_eq!(me, occupied.core());
        PEER.store(me, Ordering::SeqCst);
        GO.store(false, Ordering::SeqCst);
        for x in LOOPS.iter().flatten() {
            x.store(0, Ordering::SeqCst);
        }
        for on in &REMOTE_ON {
            on.store(u32::MAX, Ordering::SeqCst);
        }
        let before = (served(me), served(other));
        // Queued on, and run by, the other core.
        let id = sched::spawn_kernel_on(other, remote_rounds, "crossed").expect("a thread");
        let begin = time::nanos_since_boot();
        // Spinning, so this core stays busy: the remote side runs there, not here.
        while REMOTE_ON[0].load(Ordering::SeqCst) == u32::MAX {
            assert!(since(begin) < 10_000_000_000, "the remote side never ran");
            core::hint::spin_loop();
        }
        GO.store(true, Ordering::SeqCst);
        LOOPS[0][0].store(time::nanos_since_boot(), Ordering::SeqCst);
        for i in 0..ROUNDS {
            shootdown(1 << other, round_range(TEST_PAGE, i));
        }
        LOOPS[0][1].store(time::nanos_since_boot(), Ordering::SeqCst);
        let me_after = sched::this_core();
        // Spinning until the remote side is done: were this core idle (this thread asleep), it
        // could steal the remote side while it waits its turn with the occupier there.
        while REMOTE_ON[1].load(Ordering::SeqCst) == u32::MAX {
            assert!(
                since(begin) < 10_000_000_000,
                "crossed shootdowns did not finish within 10 s"
            );
            core::hint::spin_loop();
        }
        assert_eq!(
            sched::join_within(id, 10_000_000_000),
            ExitStatus::Exited(0),
            "crossed shootdowns did not finish within 10 s"
        );
        assert!(since(begin) < 10_000_000_000, "took longer than 10 s");
        // Crossed: each side on its own core throughout, and the two loops overlapped in time.
        let remote = REMOTE_ON.each_ref().map(|on| on.load(Ordering::SeqCst));
        assert_eq!((me_after, remote), (me, [other, other]), "the sides moved");
        let [[l0, l1], [r0, r1]] = LOOPS
            .each_ref()
            .map(|l| l.each_ref().map(|x| x.load(Ordering::SeqCst)));
        assert!(
            l0.max(r0) < l1.min(r1),
            "the loops did not overlap: local {l0}..{l1}, remote {r0}..{r1}"
        );
        // Each core served at least the other's rounds (kernel-stack frees meanwhile add more).
        let (mine, theirs) = (served(me) - before.0, served(other) - before.1);
        drop(occupied);
        assert!(mine >= u64::from(ROUNDS), "core {me} served only {mine}");
        assert!(
            theirs >= u64::from(ROUNDS),
            "core {other} served only {theirs}"
        );
    });

    /// The contenders of [`contended_shootdowns`] start together.
    static CONTEND_GO: AtomicBool = AtomicBool::new(false);
    /// The cores the contenders ran on, by bit: when each started, and when each finished.
    static CONTEND_ON: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

    /// A contender: on the core it was spawned on, [`ROUNDS`] shootdowns aimed at every other
    /// core, the test thread's core (which every contender aims at) included.
    fn contend() {
        let me = sched::this_core();
        CONTEND_ON[0].fetch_or(1 << me, Ordering::SeqCst);
        let begin = time::nanos_since_boot();
        while !CONTEND_GO.load(Ordering::SeqCst) {
            assert!(since(begin) < 10_000_000_000, "contended: never started");
            core::hint::spin_loop();
        }
        let base = TEST_PAGE + 0x20_0000 + u64::from(me) * 0x10_0000;
        for i in 0..ROUNDS {
            shootdown(all_cores() & !(1 << me), round_range(base, i));
        }
        CONTEND_ON[1].fetch_or(1 << sched::this_core(), Ordering::SeqCst);
    }

    // Three cores at once shoot down to one shared target (the test thread's core) and to each
    // other: initiators take turns at each target's mailbox (claimed by one, freed by the
    // target's handler), and nobody waits for long.
    ktest!(contended_shootdowns, {
        let (me, _) = me_and_other();
        CONTEND_GO.store(false, Ordering::SeqCst);
        for on in &CONTEND_ON {
            on.store(0, Ordering::SeqCst);
        }
        let before: [u64; 4] = core::array::from_fn(|c| served(c as u32));
        let contenders: alloc::vec::Vec<u32> = (0..4).filter(|&c| c != me).collect();
        let wanted = contenders.iter().fold(0u64, |m, &c| m | 1 << c);
        // Each queued on, and run by, its own (idle) core.
        let ids: alloc::vec::Vec<ThreadId> = contenders
            .iter()
            .map(|&c| sched::spawn_kernel_on(c, contend, "contender").expect("a thread"))
            .collect();
        let begin = time::nanos_since_boot();
        // Spinning, so this core stays busy and takes none of them.
        while CONTEND_ON[0].load(Ordering::SeqCst) != wanted {
            assert!(
                since(begin) < 10_000_000_000,
                "the contenders did not all start"
            );
            core::hint::spin_loop();
        }
        assert_eq!(sched::this_core(), me, "the test thread moved");
        CONTEND_GO.store(true, Ordering::SeqCst);
        for &id in &ids {
            // Joined only once exited, so the join does not block (see `crossed_shootdowns`).
            while !matches!(sched::thread_state(id), Some(ThreadState::Exited(_))) {
                assert!(
                    since(begin) < 20_000_000_000,
                    "contended shootdowns did not finish within 20 s"
                );
                sched::sleep(1_000_000);
            }
            assert_eq!(sched::join(id), ExitStatus::Exited(0));
        }
        // Each contender on its own core, other than the shared target, throughout.
        let on = CONTEND_ON.each_ref().map(|o| o.load(Ordering::SeqCst));
        assert_eq!(on, [wanted; 2], "the contenders' cores: {on:?}");
        let got: [u64; 4] = core::array::from_fn(|c| served(c as u32) - before[c]);
        // The shared target served every contender's rounds; each contender the other two's.
        assert!(got[me as usize] >= 3 * u64::from(ROUNDS), "served: {got:?}");
        for &c in &contenders {
            assert!(got[c as usize] >= 2 * u64::from(ROUNDS), "served: {got:?}");
        }
    });

    /// Acknowledgements of requests for the watched address, by core, since `before`.
    fn watched_since(before: &[u64; MAX_CPUS]) -> [u64; MAX_CPUS] {
        core::array::from_fn(|c| watched(c as u32) - before[c])
    }

    ktest!(user_unmap_shoots_down, {
        // The space is marked active on this core and another; the acknowledgements counted are
        // only right if this thread stays on its core, which keeping the others busy ensures:
        // none goes idle to take it, and none runs a lower level (ruling 5).
        let occupied = sched::occupy_other_cores();
        let job =
            Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).expect("room for a job");
        let space = AddressSpace::new_user(&job).expect("a PML4 frame");
        let slot = Process::reserve(&job).expect("room for a process");
        let process = Process::new(
            slot,
            "shootdown",
            Identity::ROOT,
            space,
            HandleTable::new(&job),
        )
        .expect("room for a process");
        let vmo = MemoryObject::create(&job, 0x2000).expect("room for a memory object");
        let at = VirtAddr::new(0x1000_0000);
        process
            .space()
            .map_object(at, &vmo, Access::ReadWrite)
            .expect("map");
        // Active on this core and another (the test hook: no thread of it runs anywhere).
        let (me, other) = me_and_other();
        assert_eq!(me, occupied.core());
        let mask = 1 << me | 1 << other;
        process.space().mark_active(mask);
        watch(at);
        let before: [u64; MAX_CPUS] = core::array::from_fn(|c| watched(c as u32));
        // What `vmo_unmap` does.
        let back = process.space().unmap_object(at).expect("mapped");
        drop(back);
        let acks = watched_since(&before);
        let shown = &acks[..4];
        assert_eq!(acks[other as usize], 1, "core {other}: {shown:?}");
        assert_eq!(acks.iter().sum::<u64>(), 1, "only core {other}: {shown:?}");
        // The teardown (a process released with its space still active, by the hook) shoots
        // down the whole lower half, which starts at 0.
        process
            .space()
            .map_object(at, &vmo, Access::Read)
            .expect("map");
        watch(VirtAddr::zero());
        let before: [u64; MAX_CPUS] = core::array::from_fn(|c| watched(c as u32));
        drop(process);
        let acks = watched_since(&before);
        let shown = &acks[..4];
        assert_eq!(acks[other as usize], 1, "teardown, core {other}: {shown:?}");
        assert_eq!(acks.iter().sum::<u64>(), 1, "teardown: {shown:?}");
        unwatch();
        assert_eq!(sched::this_core(), me, "the test thread moved");
        drop(occupied);
        drop(vmo);
        assert_eq!(job.usage(), JobLimits::default());
    });
}
