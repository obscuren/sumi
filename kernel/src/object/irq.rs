//! Interrupt objects (`irq_create`, `irq_ack`): a device interrupt turned into `SIG_SIGNALED`.
//!
//! An [`Irq`] owns one device vector (`arch::vectors`) and, for an ISA line, the GSI
//! that line is wired to (`acpi::isa`), routed to that vector in the I/O APIC (`ioapic`), to
//! core 0. A message-signalled interrupt (MSI) owns only its vector; a device raises it by
//! writing [`Irq::msi_info`]'s message.
//!
//! # Delivery
//!
//! Every device vector has the one generic handler [`device_interrupt`], registered at boot
//! ([`init`]). It looks the vector up in [`TABLE`], which holds each owner only weakly (a
//! `Weak<Irq>`, pre-flight F21), and, still holding the table's lock, upgrades it and fires it
//! ([`Irq::fire`]); a vector with no live owner is counted as spurious. Then it sends the local
//! APIC its EOI in both cases.
//!
//! `fire` (interrupt context) does constant work: it masks a level-triggered line, counts the
//! interrupt, asserts `SIG_SIGNALED`, and marks the object pending; if it was not pending yet,
//! it lists it on its core's pending list and kicks that core's deferred-work thread
//! (`sched::deferred::queue_irq`). The thread later takes it off the list and delivers it
//! ([`Irq::deliver`], thread context, interrupts on): it clears the pending flag, then wakes the
//! waiters and posts the observations. [`Irq::ack`] clears the signal, takes the count and
//! unmasks a level-triggered line. Interrupts that arrive while the signal is asserted are
//! counted, not queued: they coalesce, and an object is listed at most once however many
//! arrive before it is delivered. The order of those steps loses nothing:
//! - `fire` counts before it asserts and `ack` clears before it takes the count (all
//!   `SeqCst`). So an interrupt whose assert came before an ack's clear is in that ack's
//!   count, and one whose assert came after it leaves the signal asserted for the next.
//! - `fire` masks before it asserts and `ack` unmasks after it clears, so a level-triggered
//!   line is never left masked with the signal clear: the last mask is followed by an assert
//!   that only a later ack (which unmasks) can clear.
//! - `fire` asserts before it marks the object pending, and `deliver` clears the mark before it
//!   wakes and notifies: so an interrupt that found the object pending (and did not list it)
//!   asserted before that clear, and the wake and notify after it see its signal; one that
//!   came after the clear lists the object again.
//!
//! **No interrupt drops an interrupt object.** The handler holds the `Arc` it upgraded, and the
//! object's last handle may close meanwhile on another core: that `Arc` must never be the last
//! one dropped in interrupt context (`Drop` asserts interrupts are on). If the object was not
//! pending, the `Arc` moves into the pending list, and the deferred-work thread drops it. If it
//! was, the handler drops its `Arc` while still holding the table's lock, and it is not the
//! last: the pending flag changes only under the table's lock (set by `fire`, cleared by
//! `deliver`), and while it is set the list, or the deferred-work thread that took the object
//! off it and has not cleared it yet, holds another `Arc`.
//!
//! # Stale posts
//!
//! `deliver` notifies after the signal was asserted, with no lock held. An `ack` and a fresh
//! `wait_async` (on another core) can fall in between: the notify would then find the new
//! observation armed and post a signal the interrupt no longer asserts (spec §5.3: `data[1]`
//! is what the object asserted *when posted*). So the notify checks the signal again under the
//! observer list's lock (`notify_unlocked_if`): an observation linked after the ack was linked
//! under that lock after the ack's clear, so a notify that finds it sees the clear and posts
//! nothing. The interrupt is not lost: if it came after the ack, its own assert stands, and
//! the observation posted at once (link, then check) or a later delivery posts it.
//!
//! # Locks
//!
//! The side chain "irq table → I/O APIC → vector pool" (pre-flight F47): creating and dropping
//! an `Irq` take them in that order. The handler holds the table's lock while it fires, and
//! under it the I/O APIC's (masking) and its core's pending list, then the deferred-work
//! thread's waiter list, a thread's own lock and a run queue (the kick): it never drops a last
//! reference there (see "Delivery"). `deliver` takes the table's lock alone, then the waiter
//! list, the observer list and ports' queues from nothing held. An `Irq` is in the list of
//! objects whose last reference is never dropped under a spinning lock or in interrupt context:
//! its `Drop` takes the table's lock, and asserts interrupts are on.

use alloc::sync::{Arc, Weak};
use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::arch::interrupts;
use sumi_abi::{Error, MsiInfo, SIG_SIGNALED};

use super::job::Job;
use super::wait::{OBSERVER_LIST_HEADROOM, ObserverList, WaiterList};
#[cfg(target_arch = "aarch64")]
use crate::arch::lines;
use crate::arch::percpu;
#[cfg(target_arch = "x86_64")]
use crate::arch::trap::TrapFrame;
use crate::arch::vectors::{self, DEVICE_VECTORS};
#[cfg(target_arch = "x86_64")]
use crate::arch::{acpi, apic, idt, ioapic as lines};
use crate::mm::heap;
use crate::sched::deferred;
use crate::sync::{IrqSpinGuard, IrqSpinLock};

/// The headroom of an [`Irq`]: itself in its `Arc`, and its observer list.
pub const IRQ_HEADROOM: u64 = heap::arc_headroom::<Irq>() + OBSERVER_LIST_HEADROOM;

/// ISA lines the kernel owns: the PIT, the cascade, COM1.
#[cfg(target_arch = "x86_64")]
const KERNEL_LINES: [u8; 3] = [0, 2, 4];

/// What raises an interrupt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// An I/O APIC input; `level` lines are masked from a fire to the next ack.
    Isa { gsi: u32, level: bool },
    /// A message-signalled interrupt.
    #[cfg(any(target_arch = "x86_64", feature = "ktest"))]
    Msi,
    #[cfg(target_arch = "aarch64")]
    Pci(u16),
}

/// A device interrupt turned into `SIG_SIGNALED` (see the module docs).
pub struct Irq {
    vector: u8,
    source: Source,
    /// Interrupts since the last [`Irq::ack`].
    count: AtomicU32,
    /// `SIG_SIGNALED` is asserted.
    signaled: AtomicBool,
    /// Listed on a core's pending list, or taken off it and not delivered yet: written only
    /// under [`TABLE`]'s lock (see "Delivery").
    pending: AtomicBool,
    waiters: WaiterList,
    /// The observations of the interrupt (`wait_async` for `SIG_SIGNALED`).
    observers: Arc<ObserverList>,
}

impl fmt::Debug for Irq {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Irq")
            .field("vector", &self.vector)
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

/// The hardware resource reserved before publishing a vector.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reservation {
    Line(u32),
    #[cfg(target_arch = "aarch64")]
    Requester(u16),
}

/// A device vector's owner.
struct Slot {
    /// Weak: the table keeps no interrupt alive (pre-flight F21). `Weak::new()` while the owner
    /// is being made.
    irq: Weak<Irq>,
    reservation: Option<Reservation>,
}

/// The owner of each device vector, by its index in the pool. A slot is taken from the moment
/// its vector is allocated until the owner's `Drop`, so a GSI is held until its line is masked.
/// Its lock also guards every object's `pending` flag (see "Delivery").
static TABLE: IrqSpinLock<[Option<Slot>; DEVICE_VECTORS]> =
    IrqSpinLock::new([const { None }; DEVICE_VECTORS]);

/// [`TABLE`], locked.
type Table<'a> = IrqSpinGuard<'a, [Option<Slot>; DEVICE_VECTORS]>;

/// Device interrupts that found no owner.
static SPURIOUS: AtomicU64 = AtomicU64::new(0);

/// Registers [`device_interrupt`] for every device vector. Call once at boot, before any
/// interrupt object is made.
#[cfg(target_arch = "x86_64")]
pub fn init() {
    for vector in vectors::DEVICE_VECTOR_FIRST..=vectors::DEVICE_VECTOR_LAST {
        idt::register(vector, device_interrupt);
    }
}

/// The handler of every device vector: fires its owner, if it has one, then EOI.
#[cfg(target_arch = "x86_64")]
fn device_interrupt(frame: &mut TrapFrame) {
    // The stub pushes the vector it was entered through: a device vector, < 256.
    let vector = frame.vector as u8;
    #[cfg(feature = "ktest")]
    crate::sched::budget::record(crate::sched::budget::Path::Irq, || handle(vector));
    #[cfg(not(feature = "ktest"))]
    handle(vector);
    apic::eoi();
}

/// Fires the owner of `vector`, or counts it as spurious. Interrupt context, no lock held.
pub(crate) fn handle(vector: u8) {
    let table = TABLE.lock();
    handle_locked(vector, table);
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn handle_lpi(lpi: u32) {
    let table = TABLE.lock();
    if let Some(vector) = crate::arch::its::resolve(lpi) {
        handle_locked(vector, table);
    } else {
        SPURIOUS.fetch_add(1, Ordering::Relaxed);
    }
}

fn handle_locked(vector: u8, table: Table<'_>) {
    let owner = vectors::index(vector)
        .and_then(|i| table[i].as_ref())
        .and_then(|slot| slot.irq.upgrade());
    match owner {
        // Under the table's lock: see "Delivery".
        Some(irq) => Irq::fire(irq, &table),
        None => {
            SPURIOUS.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Irq {
    /// The interrupt of ISA line `line`, charged to `job`: `Invalid` above 15, `AccessDenied`
    /// for a line the kernel owns, `Busy` while another object holds its GSI, `NoMemory` if
    /// no vector is free or `job` has no room.
    #[cfg(target_arch = "aarch64")]
    pub fn new_isa(job: &Arc<Job>, line: u8) -> Result<Arc<Irq>, Error> {
        Self::create(
            job,
            Source::Isa {
                gsi: line.into(),
                level: true,
            },
            false,
        )
    }
    #[cfg(target_arch = "x86_64")]
    pub fn new_isa(job: &Arc<Job>, line: u8) -> Result<Arc<Irq>, Error> {
        if line > 15 {
            return Err(Error::Invalid);
        }
        if KERNEL_LINES.contains(&line) {
            return Err(Error::AccessDenied);
        }
        let route = acpi::isa(line);
        Self::create(
            job,
            Source::Isa {
                gsi: route.gsi,
                level: route.level,
            },
            route.active_low,
        )
    }

    /// A message-signalled interrupt, charged to `job`: `NoMemory` if no vector is free or
    /// `job` has no room.
    pub fn new_msi(job: &Arc<Job>) -> Result<Arc<Irq>, Error> {
        #[cfg(target_arch = "aarch64")]
        {
            let _ = job;
            Err(Error::AccessDenied)
        }
        #[cfg(target_arch = "x86_64")]
        Self::create(job, Source::Msi, false)
    }

    #[cfg(target_arch = "aarch64")]
    pub fn new_pci(job: &Arc<Job>, bdf: u16) -> Result<Arc<Irq>, Error> {
        crate::arch::its::validate(bdf)?;
        Self::create(job, Source::Pci(bdf), false)
    }

    // A vector with no device route for testing deferred delivery by self-IPI.
    // The syscall path still rejects MSI on hardware without an ITS.
    #[cfg(feature = "ktest")]
    pub fn test_vector(job: &Arc<Job>) -> Result<Arc<Irq>, Error> {
        Self::create(job, Source::Msi, false)
    }

    fn create(job: &Arc<Job>, source: Source, active_low: bool) -> Result<Arc<Irq>, Error> {
        let reservation = match source {
            Source::Isa { gsi, .. } if !lines::covers(gsi) => return Err(Error::Invalid),
            Source::Isa { gsi, .. } => Some(Reservation::Line(gsi)),
            #[cfg(any(target_arch = "x86_64", feature = "ktest"))]
            Source::Msi => None,
            #[cfg(target_arch = "aarch64")]
            Source::Pci(bdf) => Some(Reservation::Requester(bdf)),
        };
        heap::charging(job, IRQ_HEADROOM, || {
            Self::build(source, reservation, active_low)
        })?
    }

    /// [`Irq::create`]'s object, in its charging scope.
    fn build(
        source: Source,
        reservation: Option<Reservation>,
        active_low: bool,
    ) -> Result<Arc<Irq>, Error> {
        // Reserve the vector and its source first, under the table's lock.
        let vector = {
            let mut table = TABLE.lock();
            if reservation.is_some()
                && table
                    .iter()
                    .flatten()
                    .any(|slot| slot.reservation == reservation)
            {
                return Err(Error::Busy);
            }
            let vector = vectors::alloc().ok_or(Error::NoMemory)?;
            let i = vectors::index(vector).expect("a device vector");
            table[i] = Some(Slot {
                irq: Weak::new(),
                reservation,
            });
            vector
        };
        let irq = Arc::new(Irq {
            vector,
            source,
            count: AtomicU32::new(0),
            signaled: AtomicBool::new(false),
            pending: AtomicBool::new(false),
            waiters: WaiterList::new(),
            observers: ObserverList::new(),
        });
        let routed = {
            let mut table = TABLE.lock();
            let i = vectors::index(vector).expect("a device vector");
            if let Some(slot) = table[i].as_mut() {
                slot.irq = Arc::downgrade(&irq);
            }
            match source {
                Source::Isa { gsi, level } => lines::route(gsi, vector, active_low, level),
                #[cfg(any(target_arch = "x86_64", feature = "ktest"))]
                Source::Msi => true,
                #[cfg(target_arch = "aarch64")]
                Source::Pci(bdf) => {
                    crate::arch::its::route(bdf, vector);
                    true
                }
            }
        };
        if !routed {
            // Not reached (`covers` held), but if it were: `Drop` gives everything back.
            drop(irq);
            return Err(Error::Invalid);
        }
        Ok(irq)
    }

    /// The level-triggered, active-high interrupt of `gsi` (ktest builds), charged to the root
    /// job, whatever ISA line it is: for testing the masking of level-triggered lines.
    #[cfg(feature = "ktest")]
    pub fn new_level_for_test(gsi: u32) -> Result<Arc<Irq>, Error> {
        Self::create(&Job::root(), Source::Isa { gsi, level: true }, false)
    }

    /// Its vector.
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))] // used by ktests
    pub fn vector(&self) -> u8 {
        self.vector
    }

    /// The message a device writes to raise it: to core 0's local APIC (physical destination,
    /// fixed delivery), with its vector (edge).
    #[cfg(target_arch = "aarch64")]
    pub fn msi_info(&self) -> MsiInfo {
        let Source::Pci(bdf) = self.source else {
            unreachable!("no PCI requester")
        };
        crate::arch::its::message(bdf)
    }
    #[cfg(target_arch = "x86_64")]
    pub fn msi_info(&self) -> MsiInfo {
        let bsp = percpu::get(0).expect("core 0").apic_id();
        MsiInfo {
            address: 0xFEE0_0000 | (u64::from(bsp) << 12),
            data: u32::from(self.vector),
            reserved: 0,
        }
    }

    /// Counts an interrupt and asserts `SIG_SIGNALED` (masking a level-triggered line first),
    /// then marks the object pending and, if it was not, lists it on the running core's pending
    /// list and kicks that core's deferred-work thread, which delivers it ([`Irq::deliver`]).
    /// Interrupt context, under the table's lock (`_table`), which guards the pending flag; the
    /// `Arc` the handler upgraded is never the last one dropped here (see "Delivery").
    fn fire(irq: Arc<Irq>, _table: &Table<'_>) {
        #[cfg(feature = "ktest")]
        crate::sched::budget::step();
        if let Source::Isa { gsi, level: true } = irq.source {
            lines::mask(gsi);
        }
        irq.count.fetch_add(1, Ordering::SeqCst);
        irq.signaled.store(true, Ordering::SeqCst);
        if irq.pending.swap(true, Ordering::SeqCst) {
            // Listed already, or taken by a deferred-work thread that has not cleared the flag
            // (it needs this lock to): either holds another `Arc`, so this is not the last.
            drop(irq);
        } else {
            deferred::queue_irq(percpu::index(), irq);
        }
    }

    /// Delivers the interrupts that arrived since the object was listed (the deferred-work
    /// thread, thread context, interrupts on, no lock held): clears the pending flag, then
    /// wakes the waiters and posts the observations, if the signal still stands (see "Stale
    /// posts").
    ///
    /// Only for the holder of the reference popped off a core's pending list (`deferred::work`
    /// and tests that stand in for it): clearing the flag while the object is still listed
    /// would let the next interrupt list it a second time, breaking the pending ring's "never
    /// fills" argument (one entry per object), and the ring's assert would then fire in
    /// interrupt context.
    pub(crate) fn deliver(&self) {
        {
            let _table = TABLE.lock();
            self.pending.store(false, Ordering::SeqCst);
        }
        self.waiters.wake_all();
        // Unless acknowledged since: checked again under the observer list's lock.
        self.observers
            .notify_unlocked_if(SIG_SIGNALED, || self.signaled.load(Ordering::SeqCst));
    }

    /// Clears `SIG_SIGNALED`, unmasks a level-triggered line, and returns how many interrupts
    /// arrived since the last acknowledgement.
    pub fn ack(&self) -> u32 {
        self.signaled.store(false, Ordering::SeqCst);
        let count = self.count.swap(0, Ordering::SeqCst);
        if let Source::Isa { gsi, level: true } = self.source {
            lines::unmask(gsi);
        }
        count
    }

    /// `SIG_SIGNALED` while an interrupt is unacknowledged.
    pub fn signals(&self) -> u32 {
        if self.signaled.load(Ordering::SeqCst) {
            SIG_SIGNALED
        } else {
            0
        }
    }

    /// The threads waiting for its signal.
    pub fn waiters(&self) -> &WaiterList {
        &self.waiters
    }

    /// The observations waiting for its signal.
    pub fn observers(&self) -> &Arc<ObserverList> {
        &self.observers
    }
}

impl Drop for Irq {
    /// Masks the line, gives the vector (and the GSI) back: in the order table → I/O APIC →
    /// vector pool. Never in interrupt context or under a spinning lock (asserted; see
    /// "Delivery").
    fn drop(&mut self) {
        assert!(
            interrupts::are_enabled(),
            "irq: dropped under a spinning lock or in interrupt context"
        );
        let mut table = TABLE.lock();
        match self.source {
            Source::Isa { gsi, .. } => lines::mask(gsi),
            #[cfg(any(target_arch = "x86_64", feature = "ktest"))]
            Source::Msi => {}
            #[cfg(target_arch = "aarch64")]
            Source::Pci(bdf) => crate::arch::its::discard(bdf),
        }
        if let Some(i) = vectors::index(self.vector) {
            // The slot's `Weak` names this `Irq`, whose allocation outlives this `Drop`: taking
            // it out frees nothing.
            table[i] = None;
        }
        vectors::free(self.vector);
    }
}

/// Handles `vector` as its handler does, without the EOI (ktest builds). Call with interrupts
/// off and no lock held, as an interrupt handler runs.
#[cfg(feature = "ktest")]
pub fn fire_for_test(vector: u8) {
    assert!(!interrupts::are_enabled());
    handle(vector);
}

/// How many device interrupts found no owner (ktest builds).
#[cfg(feature = "ktest")]
pub fn spurious() -> u64 {
    SPURIOUS.load(Ordering::Relaxed)
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::vec::Vec;
    use core::sync::atomic::Ordering;

    use crate::arch::interrupts;
    #[cfg(target_arch = "x86_64")]
    use sumi_abi::IRQ_MSI;
    use sumi_abi::{IRQ_RIGHTS, JobLimits, PACKET_SIGNAL, SIG_EXITED};

    use super::*;
    use crate::arch::smp;
    use crate::ktest::ktest;
    use crate::object::port::Port;
    use crate::object::wait::tests::{SEEN_ON, job, process, watch_notifies, watched_notify};
    use crate::object::wait::{self, Waitable, deadline_after, observe};
    use crate::object::{DEBUG_LOG_RIGHTS, Object};
    use crate::sched::deferred::tests::{hold_before_deliver, release, wait_held};
    use crate::sched::{self, ExitStatus};
    use crate::time;
    use crate::user::identity::Identity;
    use crate::user::process as user_process;
    #[cfg(target_arch = "x86_64")]
    use crate::user::syscalls::hw::irq_create_in;
    use crate::user::{TEST_IRQ_RULES_ELF, test_hooks};

    const SECOND: u64 = 1_000_000_000;

    /// Waits (at most 5 s) until `irq` has `refs` strong references: the deferred-work thread
    /// that delivered its interrupts has dropped the one it held.
    fn settle(irq: &Arc<Irq>, refs: usize) {
        let start = time::nanos_since_boot();
        while Arc::strong_count(irq) != refs {
            assert!(
                time::nanos_since_boot() - start < 5 * SECOND,
                "a deferred-work thread kept the interrupt object"
            );
            sched::yield_now();
        }
    }

    /// Fires `vector` as its handler does, on this core, with that core's deferred-work thread
    /// set to stop at its gate once it has taken the object; returns the core.
    fn fire_held_here(vector: u8) -> u32 {
        interrupts::without_interrupts(|| {
            let cpu = percpu::index();
            hold_before_deliver(cpu);
            fire_for_test(vector);
            cpu
        })
    }

    /// Waits (at most 1 s) for `irq` to assert `SIG_SIGNALED`.
    fn signaled_within_a_second(irq: &Arc<Irq>) -> bool {
        wait::wait_one(
            &Waitable::Irq(irq.clone()),
            SIG_SIGNALED,
            deadline_after(SECOND),
        ) == Ok(SIG_SIGNALED)
    }

    #[cfg(target_arch = "aarch64")]
    use crate::arch::gic as apic;
    ktest!(irq_rules_hold, {
        let job = job();
        let (_, program) = user_process::spawn(
            &job,
            TEST_IRQ_RULES_ELF,
            "irq_rules",
            Identity::ROOT,
            alloc::vec![
                (Object::DebugLog, DEBUG_LOG_RIGHTS),
                test_hooks::hardware_authority()
            ],
            b"debug_log\0hardware_authority\0",
        )
        .expect("irq_rules loads");
        let ended = wait::wait_one(
            &Waitable::Process(program.clone()),
            SIG_EXITED,
            deadline_after(120 * SECOND),
        );
        assert_eq!(ended, Ok(SIG_EXITED), "irq_rules did not end in time");
        assert_eq!(
            program.status(),
            Some(ExitStatus::Exited(0)),
            "number of the first irq rule that failed"
        );
        drop(program);
        #[cfg(target_arch = "aarch64")]
        {
            let irq = Irq::new_pci(&job, 0x20).expect("route reclaimed on driver exit");
            let info = irq.msi_info();
            let lpi = 8192 + 1024 + info.data;
            assert_eq!(crate::arch::its::resolve(lpi), Some(irq.vector()));
            drop(irq);
            assert_eq!(crate::arch::its::resolve(lpi), None);
        }
        assert_eq!(job.usage(), JobLimits::default());
        // Every object it made is gone: its lines are masked again.
        #[cfg(target_arch = "aarch64")]
        for line in [35, 36] {
            assert_eq!(lines::is_masked(line), Some(true));
        }
        #[cfg(target_arch = "x86_64")]
        {
            assert_eq!(lines::is_masked(acpi::isa(1).gsi), Some(true));
            assert_eq!(lines::is_masked(acpi::isa(12).gsi), Some(true));
        }
    });

    ktest!(msi_irq_self_ipi, {
        let job = job();
        let free = vectors::free_count();
        let irq = Irq::test_vector(&job).expect("a free vector");
        let vector = irq.vector();
        assert_eq!(vectors::free_count(), free - 1);
        #[cfg(target_arch = "x86_64")]
        {
            let bsp = percpu::get(0).expect("core 0").apic_id();
            assert_eq!(
                irq.msi_info(),
                MsiInfo {
                    address: 0xFEE0_0000 | (u64::from(bsp) << 12),
                    data: u32::from(vector),
                    reserved: 0
                }
            );
        }
        assert_eq!(irq.signals(), 0);
        apic::send_self_ipi(vector);
        assert!(
            signaled_within_a_second(&irq),
            "the self-IPI did not arrive"
        );
        assert_eq!(irq.ack(), 1);
        assert_eq!(irq.signals(), 0);
        assert_eq!(irq.ack(), 0);
        settle(&irq, 1);
        drop(irq);
        assert_eq!(vectors::free_count(), free, "the vector was not freed");
        // Round-robin: the next one is another vector.
        let next = Irq::test_vector(&job).expect("a free vector");
        assert_ne!(next.vector(), vector);
        drop(next);
        assert_eq!(vectors::free_count(), free);

        // Through the system call: a fault writing `out_msi` drops the new object.
        #[cfg(target_arch = "x86_64")]
        {
            let p = process(&job);
            let hw = p
                .handles
                .lock()
                .insert(
                    test_hooks::hardware_authority().0,
                    test_hooks::hardware_authority().1,
                )
                .expect("room for a handle");
            assert_eq!(
                irq_create_in(&p, hw.0, IRQ_MSI, 0, 0x40_0000),
                Err(Error::Fault)
            );
            assert_eq!(
                vectors::free_count(),
                free,
                "the faulting create kept its vector"
            );
            assert_eq!(
                irq_create_in(&p, hw.0, IRQ_MSI, 0, 0),
                Err(Error::Fault),
                "a null out_msi"
            );
            assert_eq!(vectors::free_count(), free);
            drop(p);
        }
        #[cfg(target_arch = "aarch64")]
        assert_eq!(Irq::new_msi(&job).err(), Some(Error::AccessDenied));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(level_line_masked_until_ack, {
        // GSI 7 (ISA 7, the parallel port): unused on QEMU q35, and idle low, so a level-
        // triggered, active-high entry never fires by itself.
        const GSI: u32 = if cfg!(target_arch = "aarch64") { 35 } else { 7 };
        let irq = Irq::new_level_for_test(GSI).expect("GSI 7 is free");
        assert_eq!(lines::is_masked(GSI), Some(false), "routed unmasked");
        interrupts::without_interrupts(|| fire_for_test(irq.vector()));
        assert_eq!(irq.signals(), SIG_SIGNALED);
        assert_eq!(lines::is_masked(GSI), Some(true), "a fire masks the line");
        // Still masked while it stays unacknowledged, however many fires.
        interrupts::without_interrupts(|| fire_for_test(irq.vector()));
        assert_eq!(lines::is_masked(GSI), Some(true));
        assert_eq!(irq.ack(), 2);
        assert_eq!(irq.signals(), 0);
        assert_eq!(lines::is_masked(GSI), Some(false), "ack unmasks the line");
        // One holder per GSI.
        assert_eq!(Irq::new_level_for_test(GSI).err(), Some(Error::Busy));
        settle(&irq, 1);
        drop(irq);
        assert_eq!(lines::is_masked(GSI), Some(true), "drop masks the line");
        let again = Irq::new_level_for_test(GSI).expect("free again");
        drop(again);
    });

    ktest!(vector_pool_exhausts, {
        let job = job();
        assert_eq!(
            vectors::free_count(),
            vectors::DEVICE_VECTORS,
            "a vector is held"
        );
        let held: Vec<Arc<Irq>> = (0..112)
            .map(|i| Irq::test_vector(&job).unwrap_or_else(|e| panic!("MSI {i}: {e:?}")))
            .collect();
        assert_eq!(vectors::free_count(), 0);
        assert_eq!(Irq::test_vector(&job).err(), Some(Error::NoMemory));
        // Each vector once.
        let mut seen = 0u128;
        for irq in &held {
            let i = vectors::index(irq.vector()).expect("a device vector");
            assert_eq!(seen & (1 << i), 0, "vector {:#x} twice", irq.vector());
            seen |= 1 << i;
        }
        drop(held);
        assert_eq!(vectors::free_count(), vectors::DEVICE_VECTORS);
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(unknown_vector_eoi, {
        let job = job();
        let irq = Irq::test_vector(&job).expect("a free vector");
        let class = irq.vector() >> 4;
        // A free vector of a priority class at least the MSI's: left un-EOIed, it would block
        // the MSI's delivery on this core.
        let unknown = (vectors::DEVICE_VECTOR_FIRST..=vectors::DEVICE_VECTOR_LAST)
            .rev()
            .find(|&v| v >> 4 >= class && v != irq.vector() && vectors::is_free(v))
            .expect("a free vector in a class at least the MSI's");
        let before = spurious();
        apic::send_self_ipi(unknown);
        let start = time::nanos_since_boot();
        while spurious() == before {
            assert!(
                time::nanos_since_boot() - start < SECOND,
                "the unknown vector did not arrive"
            );
            core::hint::spin_loop();
        }
        apic::send_self_ipi(irq.vector());
        // Spins on the clock rather than blocking: without that EOI this core would get no
        // timer tick either (a lower class), and a blocked wait would never end.
        let start = time::nanos_since_boot();
        while irq.signals() == 0 {
            assert!(
                time::nanos_since_boot() - start < SECOND,
                "the unknown vector was not EOIed"
            );
            core::hint::spin_loop();
        }
        assert_eq!(irq.ack(), 1);
        settle(&irq, 1);
        drop(irq);
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(irq_stale_fire_posts_nothing, {
        // An interrupt asserts the signal, and its deferred-work thread notifies later; an ack
        // and a new observation in between must not get the old interrupt's packet: the notify
        // checks the signal again under the observer list's lock.
        let job = job();
        let p = process(&job);
        let port = Port::new(&job).expect("room for a port");
        let irq = Irq::test_vector(&job).expect("a free vector");
        let h = p
            .handles
            .lock()
            .insert(Object::Irq(irq.clone()), IRQ_RIGHTS)
            .expect("room for a handle");
        let object = Object::Irq(irq.clone());
        let refs = Arc::strong_count(&irq);
        let cpu = fire_held_here(irq.vector());
        wait_held(cpu);
        // Held between the take and the delivery: asserted, then acknowledged, then observed
        // afresh.
        assert_eq!(irq.signals(), SIG_SIGNALED);
        assert_eq!(irq.ack(), 1);
        observe(&object, &p, h, SIG_SIGNALED, &port, 7, &job).expect("room");
        release(cpu);
        settle(&irq, refs);
        assert_eq!(port.len(), 0, "a stale interrupt posted a packet");
        assert_eq!(irq.signals(), 0);
        // The observation is still armed, and the next interrupt posts it.
        interrupts::without_interrupts(|| fire_for_test(irq.vector()));
        let got = port
            .wait(deadline_after(5 * SECOND))
            .expect("the next interrupt posts");
        assert_eq!((got.key, got.kind), (7, PACKET_SIGNAL));
        assert_eq!(got.data[1], u64::from(SIG_SIGNALED));
        assert_eq!(irq.ack(), 1);
        settle(&irq, refs);
        drop(object);
        p.close_handle(h).expect("the handle is open");
        drop((irq, port, p));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(irq_posts_from_the_deferred_thread, {
        // On a vector it allocates (never the kernel's own): the deferred-work thread posts the
        // observation's packet with interrupts on, and a second interrupt that arrives before
        // it delivers is counted but not listed again.
        let job = job();
        let p = process(&job);
        let port = Port::new(&job).expect("room for a port");
        let irq = Irq::test_vector(&job).expect("a free vector");
        let vector = irq.vector();
        let h = p
            .handles
            .lock()
            .insert(Object::Irq(irq.clone()), IRQ_RIGHTS)
            .expect("room for a handle");
        let object = Object::Irq(irq.clone());
        observe(&object, &p, h, SIG_SIGNALED, &port, 3, &job).expect("room");
        let refs = Arc::strong_count(&irq);
        watch_notifies(irq.observers());
        // A real interrupt (a self-IPI), taken on this core as interrupts come back on.
        let cpu = interrupts::without_interrupts(|| {
            let cpu = percpu::index();
            hold_before_deliver(cpu);
            apic::send_self_ipi(vector);
            cpu
        });
        wait_held(cpu);
        assert_eq!(irq.signals(), SIG_SIGNALED);
        assert_eq!(
            port.len(),
            0,
            "posted before the deferred-work thread delivered"
        );
        // A second interrupt while the first is taken and not yet delivered.
        apic::send_self_ipi(vector);
        let start = time::nanos_since_boot();
        while irq.count.load(Ordering::SeqCst) < 2 {
            assert!(
                time::nanos_since_boot() - start < SECOND,
                "the second self-IPI did not arrive"
            );
            core::hint::spin_loop();
        }
        let listed: usize = (0..smp::cores()).map(deferred::listed).sum();
        assert_eq!(
            listed, 0,
            "an interrupt object pending already was listed again"
        );
        release(cpu);
        let got = port
            .wait(deadline_after(5 * SECOND))
            .expect("the deferred-work thread posts");
        assert_eq!((got.key, got.kind), (3, PACKET_SIGNAL));
        assert_eq!(got.data[1], u64::from(SIG_SIGNALED));
        assert_eq!(watched_notify(), SEEN_ON, "posted with interrupts off");
        assert_eq!(irq.ack(), 2);
        settle(&irq, refs);
        assert_eq!(port.len(), 0, "delivered twice");
        drop(object);
        p.close_handle(h).expect("the handle is open");
        drop((irq, port, p));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(irq_closed_while_pending, {
        // An interrupt arrives, and the last handle closes before the deferred-work thread
        // delivers it: the thread holds the last reference, and the object drops there, with
        // interrupts on (its `Drop` asserts it). The vector is free again.
        let job = job();
        let p = process(&job);
        let irq = Irq::test_vector(&job).expect("a free vector");
        let vector = irq.vector();
        let h = p
            .handles
            .lock()
            .insert(Object::Irq(irq.clone()), IRQ_RIGHTS)
            .expect("room for a handle");
        let weak = Arc::downgrade(&irq);
        drop(irq);
        let free = vectors::free_count();
        let cpu = fire_held_here(vector);
        wait_held(cpu);
        p.close_handle(h).expect("the handle is open");
        assert_eq!(
            weak.strong_count(),
            1,
            "only the deferred-work thread holds it"
        );
        assert_eq!(vectors::free_count(), free, "the vector was freed early");
        release(cpu);
        let start = time::nanos_since_boot();
        while vectors::free_count() == free {
            assert!(
                time::nanos_since_boot() - start < 5 * SECOND,
                "the deferred-work thread never dropped the object"
            );
            sched::yield_now();
        }
        assert!(weak.upgrade().is_none());
        assert_eq!(vectors::free_count(), free + 1);
        // A late interrupt on the vector finds no owner.
        let before = spurious();
        interrupts::without_interrupts(|| fire_for_test(vector));
        assert_eq!(spurious(), before + 1);
        drop((weak, p));
        // The deferred-work thread frees the object's block (charged to the job) last, once
        // its `Drop` has run: it may not have yet (invariant J7's "soon after").
        crate::ktest::settle_usage(&job, JobLimits::default(), 5 * SECOND);
    });
}
