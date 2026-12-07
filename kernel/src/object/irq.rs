//! Interrupt objects (`irq_create`, `irq_ack`): a device interrupt turned into `SIG_SIGNALED`.
//!
//! An [`Irq`] owns one device vector (`arch::x86_64::vectors`) and, for an ISA line, the GSI
//! that line is wired to (`acpi::isa`), routed to that vector in the I/O APIC (`ioapic`), to
//! core 0. A message-signalled interrupt (MSI) owns only its vector; a device raises it by
//! writing [`Irq::msi_info`]'s message.
//!
//! # Delivery
//!
//! Every device vector has the one generic handler [`device_interrupt`], registered at boot
//! ([`init`]). It looks the vector up in [`TABLE`], which holds each owner only weakly (a
//! `Weak<Irq>`, pre-flight F21): it copies the `Weak` out, releases the table's lock, upgrades
//! it and calls [`Irq::fire`]; a vector with no live owner is counted as spurious. Then it
//! sends the local APIC its EOI in both cases.
//!
//! `fire` masks a level-triggered line, counts the interrupt, asserts `SIG_SIGNALED`, then
//! wakes the waiters and posts the observations. [`Irq::ack`] clears the signal, takes the
//! count and unmasks a level-triggered line. Interrupts that arrive while the signal is
//! asserted are counted, not queued: they coalesce. The order of those steps loses nothing:
//! - `fire` counts before it asserts and `ack` clears before it takes the count (all
//!   `SeqCst`). So an interrupt whose assert came before an ack's clear is in that ack's
//!   count, and one whose assert came after it leaves the signal asserted for the next.
//! - `fire` masks before it asserts and `ack` unmasks after it clears, so a level-triggered
//!   line is never left masked with the signal clear: the last mask is followed by an assert
//!   that only a later ack (which unmasks) can clear.
//!
//! # Stale posts
//!
//! `fire` notifies after asserting, with no lock held. An `ack` and a fresh `wait_async` (on
//! another core) can fall in between: the fire's notify would then find the new observation
//! armed and post a signal the interrupt no longer asserts (spec §5.3: `data[1]` is what the
//! object asserted *when posted*). So the notify checks the signal again under the observer
//! list's lock (`notify_from_interrupt_if`): an observation linked after the ack was linked
//! under that lock after the ack's clear, so a notify that finds it sees the clear and posts
//! nothing. The interrupt is not lost: if it came after the ack, its own assert stands, and
//! the observation posted at once (link, then check) or the fire's notify posts it.
//!
//! # Interrupt context
//!
//! `fire` runs in interrupt context, on core 0 (or the core of a ktest's self-IPI), so it
//! follows the global rule for posting: it never allocates, blocks or fails, and takes only
//! `IrqSpinLock`s that fit the lock order (the I/O APIC's, a waiter list, an observer list, a
//! port's queue, threads' and run queues' locks), from nothing held. The handler may hold the
//! last reference to the `Irq` (its last handle closed on another core meanwhile), so
//! [`Irq`]'s `Drop` may run there too: it takes only `IrqSpinLock`s (the table, the I/O APIC,
//! the vector pool) and frees heap memory and a job charge, which is safe in interrupt context
//! (pre-flight F4, F21). An `Irq` holds no process, channel end, memory object or thread.
//!
//! # Locks
//!
//! The side chain "irq table → I/O APIC → vector pool" (pre-flight F47): creating and dropping
//! an `Irq` take them in that order. The handler releases the table's lock before it fires, so
//! `fire` (and a `Drop` inside it) take the table's lock from nothing held. An `Irq` is in the
//! list of objects whose last reference is never dropped under a spinning lock.

use alloc::sync::{Arc, Weak};
use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use sumi_abi::{Error, MsiInfo, SIG_SIGNALED};

use super::job::{Charge, ChargeKind, Job};
use super::wait::{OBSERVER_LIST_BYTES, ObserverList, WaiterList};
use crate::arch::x86_64::trap::TrapFrame;
use crate::arch::x86_64::vectors::{self, DEVICE_VECTORS};
use crate::arch::x86_64::{acpi, apic, idt, ioapic, percpu};
use crate::sync::IrqSpinLock;

/// What an [`Irq`] is charged: itself in its `Arc`, and its observer list.
pub const IRQ_BYTES: u64 = (size_of::<Irq>() + 2 * size_of::<usize>()) as u64 + OBSERVER_LIST_BYTES;

/// ISA lines the kernel owns: the PIT, the cascade, COM1.
const KERNEL_LINES: [u8; 3] = [0, 2, 4];

/// What raises an interrupt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// An I/O APIC input; `level` lines are masked from a fire to the next ack.
    Isa { gsi: u32, level: bool },
    /// A message-signalled interrupt.
    Msi,
}

/// A device interrupt turned into `SIG_SIGNALED` (see the module docs).
pub struct Irq {
    vector: u8,
    source: Source,
    /// Interrupts since the last [`Irq::ack`].
    count: AtomicU32,
    /// `SIG_SIGNALED` is asserted.
    signaled: AtomicBool,
    waiters: WaiterList,
    /// The observations of the interrupt (`wait_async` for `SIG_SIGNALED`).
    observers: Arc<ObserverList>,
    /// [`IRQ_BYTES`], to the job of the process that created it.
    _charge: Charge,
}

impl fmt::Debug for Irq {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Irq")
            .field("vector", &self.vector)
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

/// A device vector's owner.
struct Slot {
    /// Weak: the table keeps no interrupt alive (pre-flight F21). `Weak::new()` while the owner
    /// is being made.
    irq: Weak<Irq>,
    /// The GSI it holds, for an ISA line: one owner per GSI.
    gsi: Option<u32>,
}

/// The owner of each device vector, by its index in the pool. A slot is taken from the moment
/// its vector is allocated until the owner's `Drop`, so a GSI is held until its line is masked.
static TABLE: IrqSpinLock<[Option<Slot>; DEVICE_VECTORS]> =
    IrqSpinLock::new([const { None }; DEVICE_VECTORS]);

/// Device interrupts that found no owner.
static SPURIOUS: AtomicU64 = AtomicU64::new(0);

/// Registers [`device_interrupt`] for every device vector. Call once at boot, before any
/// interrupt object is made.
pub fn init() {
    for vector in vectors::DEVICE_VECTOR_FIRST..=vectors::DEVICE_VECTOR_LAST {
        idt::register(vector, device_interrupt);
    }
}

/// The handler of every device vector: fires its owner, if it has one, then EOI.
fn device_interrupt(frame: &mut TrapFrame) {
    // The stub pushes the vector it was entered through: a device vector, < 256.
    deliver(frame.vector as u8);
    apic::eoi();
}

/// Fires the owner of `vector`, or counts it as spurious. Interrupt context, no lock held.
fn deliver(vector: u8) {
    let weak =
        vectors::index(vector).and_then(|i| TABLE.lock()[i].as_ref().map(|slot| slot.irq.clone()));
    // The table's lock is released: `fire`, and a `Drop` of the last reference, take it.
    match weak.as_ref().and_then(Weak::upgrade) {
        Some(irq) => {
            irq.fire();
            // Possibly the last reference: safe here (see "Interrupt context").
            drop(irq);
        }
        None => {
            SPURIOUS.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Irq {
    /// The interrupt of ISA line `line`, charged to `job`: `Invalid` above 15, `AccessDenied`
    /// for a line the kernel owns, `Busy` while another object holds its GSI, `NoMemory` if
    /// no vector is free or `job` has no room.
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
        Self::create(job, Source::Msi, false)
    }

    fn create(job: &Arc<Job>, source: Source, active_low: bool) -> Result<Arc<Irq>, Error> {
        let gsi = match source {
            Source::Isa { gsi, .. } if !ioapic::covers(gsi) => return Err(Error::Invalid),
            Source::Isa { gsi, .. } => Some(gsi),
            Source::Msi => None,
        };
        let charge = Job::charge(job, ChargeKind::KernelBytes, IRQ_BYTES)?;
        // Reserve the vector (and the GSI) first, under the table's lock.
        let vector = {
            let mut table = TABLE.lock();
            if gsi.is_some() && table.iter().flatten().any(|slot| slot.gsi == gsi) {
                return Err(Error::Busy);
            }
            let vector = vectors::alloc().ok_or(Error::NoMemory)?;
            let i = vectors::index(vector).expect("a device vector");
            table[i] = Some(Slot {
                irq: Weak::new(),
                gsi,
            });
            vector
        };
        let irq = Arc::new(Irq {
            vector,
            source,
            count: AtomicU32::new(0),
            signaled: AtomicBool::new(false),
            waiters: WaiterList::new(),
            observers: ObserverList::new(),
            _charge: charge,
        });
        let routed = {
            let mut table = TABLE.lock();
            let i = vectors::index(vector).expect("a device vector");
            if let Some(slot) = table[i].as_mut() {
                slot.irq = Arc::downgrade(&irq);
            }
            match source {
                Source::Isa { gsi, level } => ioapic::route(gsi, vector, active_low, level),
                Source::Msi => true,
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
    pub fn msi_info(&self) -> MsiInfo {
        let bsp = percpu::get(0).expect("core 0").apic_id();
        MsiInfo {
            address: 0xFEE0_0000 | (u64::from(bsp) << 12),
            data: u32::from(self.vector),
            reserved: 0,
        }
    }

    /// Counts an interrupt and asserts `SIG_SIGNALED` (masking a level-triggered line first),
    /// then wakes the waiters and posts the observations. Interrupt context, no lock held (see
    /// "Delivery" and "Stale posts").
    fn fire(&self) {
        if let Source::Isa { gsi, level: true } = self.source {
            ioapic::mask(gsi);
        }
        self.count.fetch_add(1, Ordering::SeqCst);
        self.signaled.store(true, Ordering::SeqCst);
        #[cfg(feature = "ktest")]
        tests::hold_after_assert();
        self.waiters.wake_all();
        // Unless acknowledged since: checked again under the observer list's lock.
        self.observers
            .notify_from_interrupt_if(SIG_SIGNALED, || self.signaled.load(Ordering::SeqCst));
    }

    /// Clears `SIG_SIGNALED`, unmasks a level-triggered line, and returns how many interrupts
    /// arrived since the last acknowledgement.
    pub fn ack(&self) -> u32 {
        self.signaled.store(false, Ordering::SeqCst);
        let count = self.count.swap(0, Ordering::SeqCst);
        if let Source::Isa { gsi, level: true } = self.source {
            ioapic::unmask(gsi);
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
    /// Masks the line, gives the vector (and the GSI) back. May run in interrupt context (see
    /// "Interrupt context"): only `IrqSpinLock`s, in the order table → I/O APIC → vector pool.
    fn drop(&mut self) {
        let mut table = TABLE.lock();
        if let Source::Isa { gsi, .. } = self.source {
            ioapic::mask(gsi);
        }
        if let Some(i) = vectors::index(self.vector) {
            // The slot's `Weak` names this `Irq`, whose allocation outlives this `Drop`: taking
            // it out frees nothing.
            table[i] = None;
        }
        vectors::free(self.vector);
    }
}

/// Delivers `vector` as its handler does, without the EOI (ktest builds). Call with interrupts
/// off and no lock held, as an interrupt handler runs.
#[cfg(feature = "ktest")]
pub fn fire_for_test(vector: u8) {
    assert!(!x86_64::instructions::interrupts::are_enabled());
    deliver(vector);
}

/// How many device interrupts found no owner (ktest builds).
#[cfg(feature = "ktest")]
pub fn spurious() -> u64 {
    SPURIOUS.load(Ordering::Relaxed)
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::vec::Vec;
    use core::sync::atomic::{AtomicBool, Ordering};

    use sumi_abi::{IRQ_MSI, IRQ_RIGHTS, JobLimits, PACKET_SIGNAL, SIG_EXITED};
    use x86_64::instructions::interrupts;

    use super::*;
    use crate::arch::x86_64::smp;
    use crate::ktest::ktest;
    use crate::object::port::Port;
    use crate::object::wait::tests::{job, process};
    use crate::object::wait::{self, Waitable, deadline_after, observe};
    use crate::object::{DEBUG_LOG_RIGHTS, Object};
    use crate::sched::{self, ExitStatus};
    use crate::time;
    use crate::user::identity::Identity;
    use crate::user::process as user_process;
    use crate::user::syscalls::hw::irq_create_in;
    use crate::user::{TEST_IRQ_RULES_ELF, test_hooks};

    const SECOND: u64 = 1_000_000_000;

    /// Makes the next fire pause between its assert and its wake and notify, until [`RELEASE`]
    /// is set (at most 5 s), with [`IN_WINDOW`] set meanwhile.
    static HOLD: AtomicBool = AtomicBool::new(false);
    static IN_WINDOW: AtomicBool = AtomicBool::new(false);
    static RELEASE: AtomicBool = AtomicBool::new(false);

    pub(super) fn hold_after_assert() {
        if HOLD.swap(false, Ordering::SeqCst) {
            IN_WINDOW.store(true, Ordering::SeqCst);
            let start = time::nanos_since_boot();
            while !RELEASE.swap(false, Ordering::SeqCst)
                && time::nanos_since_boot() - start < 5 * SECOND
            {
                core::hint::spin_loop();
            }
            IN_WINDOW.store(false, Ordering::SeqCst);
        }
    }

    /// Waits (at most 1 s) for `irq` to assert `SIG_SIGNALED`.
    fn signaled_within_a_second(irq: &Arc<Irq>) -> bool {
        wait::wait_one(
            &Waitable::Irq(irq.clone()),
            SIG_SIGNALED,
            deadline_after(SECOND),
        ) == Ok(SIG_SIGNALED)
    }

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
        assert_eq!(job.usage(), JobLimits::default());
        // Every object it made is gone: its lines are masked again.
        assert_eq!(ioapic::is_masked(acpi::isa(1).gsi), Some(true));
        assert_eq!(ioapic::is_masked(acpi::isa(12).gsi), Some(true));
    });

    ktest!(msi_irq_self_ipi, {
        let job = job();
        let free = vectors::free_count();
        let irq = Irq::new_msi(&job).expect("a free vector");
        let vector = irq.vector();
        assert_eq!(vectors::free_count(), free - 1);
        let bsp = percpu::get(0).expect("core 0").apic_id();
        assert_eq!(
            irq.msi_info(),
            MsiInfo {
                address: 0xFEE0_0000 | (u64::from(bsp) << 12),
                data: u32::from(vector),
                reserved: 0
            }
        );
        assert_eq!(irq.signals(), 0);
        apic::send_self_ipi(vector);
        assert!(
            signaled_within_a_second(&irq),
            "the self-IPI did not arrive"
        );
        assert_eq!(irq.ack(), 1);
        assert_eq!(irq.signals(), 0);
        assert_eq!(irq.ack(), 0);
        drop(irq);
        assert_eq!(vectors::free_count(), free, "the vector was not freed");
        // Round-robin: the next one is another vector.
        let next = Irq::new_msi(&job).expect("a free vector");
        assert_ne!(next.vector(), vector);
        drop(next);
        assert_eq!(vectors::free_count(), free);

        // Through the system call: a fault writing `out_msi` drops the new object.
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
            irq_create_in(&p, u64::from(hw.0), IRQ_MSI, 0, 0x40_0000),
            Err(Error::Fault)
        );
        assert_eq!(
            vectors::free_count(),
            free,
            "the faulting create kept its vector"
        );
        assert_eq!(
            irq_create_in(&p, u64::from(hw.0), IRQ_MSI, 0, 0),
            Err(Error::Fault),
            "a null out_msi"
        );
        assert_eq!(vectors::free_count(), free);
        drop(p);
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(level_line_masked_until_ack, {
        // GSI 7 (ISA 7, the parallel port): unused on QEMU q35, and idle low, so a level-
        // triggered, active-high entry never fires by itself.
        const GSI: u32 = 7;
        let irq = Irq::new_level_for_test(GSI).expect("GSI 7 is free");
        assert_eq!(ioapic::is_masked(GSI), Some(false), "routed unmasked");
        interrupts::without_interrupts(|| fire_for_test(irq.vector()));
        assert_eq!(irq.signals(), SIG_SIGNALED);
        assert_eq!(ioapic::is_masked(GSI), Some(true), "a fire masks the line");
        // Still masked while it stays unacknowledged, however many fires.
        interrupts::without_interrupts(|| fire_for_test(irq.vector()));
        assert_eq!(ioapic::is_masked(GSI), Some(true));
        assert_eq!(irq.ack(), 2);
        assert_eq!(irq.signals(), 0);
        assert_eq!(ioapic::is_masked(GSI), Some(false), "ack unmasks the line");
        // One holder per GSI.
        assert_eq!(Irq::new_level_for_test(GSI).err(), Some(Error::Busy));
        drop(irq);
        assert_eq!(ioapic::is_masked(GSI), Some(true), "drop masks the line");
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
            .map(|i| Irq::new_msi(&job).unwrap_or_else(|e| panic!("MSI {i}: {e:?}")))
            .collect();
        assert_eq!(vectors::free_count(), 0);
        assert_eq!(Irq::new_msi(&job).err(), Some(Error::NoMemory));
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
        let irq = Irq::new_msi(&job).expect("a free vector");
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
        drop(irq);
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// The interrupt [`fire_held`] fires.
    static HELD_VECTOR: AtomicU32 = AtomicU32::new(0);

    /// Fires the vector in [`HELD_VECTOR`] as its handler does.
    fn fire_held() {
        let vector = HELD_VECTOR.load(Ordering::SeqCst) as u8;
        interrupts::without_interrupts(|| fire_for_test(vector));
        sched::exit(0)
    }

    ktest!(irq_stale_fire_posts_nothing, {
        // A fire asserts the signal and notifies after; an ack and a new observation in
        // between must not get the old fire's packet: the notify checks the signal again under
        // the observer list's lock.
        let job = job();
        let p = process(&job);
        let port = Port::new(&job).expect("room for a port");
        let irq = Irq::new_msi(&job).expect("a free vector");
        let h = p
            .handles
            .lock()
            .insert(Object::Irq(irq.clone()), IRQ_RIGHTS)
            .expect("room for a handle");
        let object = Object::Irq(irq.clone());
        HELD_VECTOR.store(u32::from(irq.vector()), Ordering::SeqCst);
        RELEASE.store(false, Ordering::SeqCst);
        HOLD.store(true, Ordering::SeqCst);
        // On another core, with interrupts off in the window, as the handler would be.
        let here = interrupts::without_interrupts(percpu::index);
        let there = (here + 1) % smp::cores();
        let id = sched::spawn_kernel_on(there, fire_held, "irq-fire").expect("a thread");
        let start = time::nanos_since_boot();
        while !IN_WINDOW.load(Ordering::SeqCst) {
            assert!(
                time::nanos_since_boot() - start < 5 * SECOND,
                "the fire never reached its window"
            );
            sched::sleep(1_000_000);
        }
        // In the window: asserted, then acknowledged, then observed afresh.
        assert_eq!(irq.signals(), SIG_SIGNALED);
        assert_eq!(irq.ack(), 1);
        observe(&object, &p, h, SIG_SIGNALED, &port, 7, &job).expect("room");
        assert!(
            IN_WINDOW.load(Ordering::SeqCst),
            "the fire left its window early"
        );
        RELEASE.store(true, Ordering::SeqCst);
        assert_eq!(sched::join_within(id, 10 * SECOND), ExitStatus::Exited(0));
        assert!(!IN_WINDOW.load(Ordering::SeqCst));
        assert_eq!(port.len(), 0, "a stale fire posted a packet");
        assert_eq!(irq.signals(), 0);
        // The observation is still armed, and the next interrupt posts it.
        interrupts::without_interrupts(|| fire_for_test(irq.vector()));
        let got = port.wait(Some(0)).expect("the next fire posts");
        assert_eq!((got.key, got.kind), (7, PACKET_SIGNAL));
        assert_eq!(got.data[1], u64::from(SIG_SIGNALED));
        assert_eq!(irq.ack(), 1);
        drop(object);
        p.close_handle(h).expect("the handle is open");
        drop((irq, port, p));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(irq_closed_while_handler_holds_it, {
        // The handler can hold the last reference: the `Drop` then runs in interrupt context,
        // and takes the table's lock the handler has released.
        let job = job();
        let irq = Irq::new_msi(&job).expect("a free vector");
        let vector = irq.vector();
        let weak = Arc::downgrade(&irq);
        let free = vectors::free_count();
        interrupts::without_interrupts(|| {
            // The upgrade the handler makes, then the last other reference goes.
            let held = weak.upgrade().expect("alive");
            drop(irq);
            held.fire();
            drop(held);
        });
        assert!(weak.upgrade().is_none());
        assert_eq!(vectors::free_count(), free + 1);
        // A late interrupt on the vector finds no owner.
        let before = spurious();
        interrupts::without_interrupts(|| fire_for_test(vector));
        assert_eq!(spurious(), before + 1);
        drop(weak);
        assert_eq!(job.usage(), JobLimits::default());
    });
}
