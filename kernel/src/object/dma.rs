//! DMA objects (`dma_create`, `dma_pin`, `dma_unpin`, spec §6.7): what lets a PCI function's
//! device read and write memory objects, and what stops it.
//!
//! Sumi never moves a memory object's frames, so a driver needs two things to hand a device
//! memory: the physical address of each page, and the guarantee that the frames are not freed
//! while the device may still write to them. A [`Dma`] is that guarantee for one PCI function:
//! each memory object pinned to it ([`Dma::pin`]) stays alive, with its frames, until it is
//! unpinned or the DMA object dies, and cannot be mapped executable meanwhile (`memory`'s
//! W^X rule). At most one live DMA object exists per function ([`OWNED`], `Busy`): one owner
//! decides when its pins may go.
//!
//! # Quarantine
//!
//! When a DMA object dies (its last handle closed), it first clears Bus Master Enable in the
//! function's PCI command register (one read-modify-write under the PCI lock,
//! `pci::config_update`, so no concurrent write is undone), which stops every DMA of the
//! device, and reads the
//! register back so the write has reached the device; only then does it release its pins.
//! So a driver that dies with I/O in flight can never have its device write into frames that
//! were freed and reused (Review Focus 3). The device manager keeps a handle of its own to
//! each DMA object and gives the driver a duplicate, so a driver's death alone releases
//! nothing (spec §6.7).
//!
//! # Locks and teardown
//!
//! A DMA object's list of pins is an `IrqSpinLock` that nests a memory object's uses lock (a
//! leaf): pinning checks and counts the pin there, as one step with the check that the object
//! is not pinned here already. [`OWNED`] and the PCI configuration lock (`pci`) are leaves,
//! never held with the list. A pin's last reference to its memory object is never dropped
//! under the list's lock: an unpin takes the pin out under it and drops it after. A DMA
//! object's own teardown (a PCI access, then the memory objects it releases) runs where its
//! last reference goes, which is never in interrupt context (no interrupt path holds a DMA
//! object) and never under a spinning lock (a DMA object is among the objects whose last
//! reference is dropped only with no spinning lock held, as every handle's object is).

use alloc::collections::LinkedList;
use alloc::sync::Arc;
#[cfg(feature = "ktest")]
use alloc::vec::Vec;
use core::fmt;

use sumi_abi::Error;

use super::job::{Job, entry_headroom};
use super::memory::{MemoryObject, Pinned};
use crate::arch::pci;
use crate::mm::heap;
use crate::sync::IrqSpinLock;

/// The headroom of a [`Dma`]: itself in its `Arc` (`mm::heap::charging`).
pub const DMA_HEADROOM: u64 = heap::arc_headroom::<Dma>();

/// The headroom of one pin: its entry in the list (a node of its own, freed with the pin).
pub const PIN_HEADROOM: u64 = entry_headroom::<Pin>();

/// How many PCI functions there are: every `bdf` up to 0xFFFF.
const FUNCTIONS: usize = 0x1_0000;

/// One bit per PCI function: a live [`Dma`] exists for it. A leaf lock.
static OWNED: IrqSpinLock<[u64; FUNCTIONS / 64]> = IrqSpinLock::new([0; FUNCTIONS / 64]);

/// The DMA object of one PCI function (see the module docs).
pub struct Dma {
    /// The function, `bus << 8 | device << 3 | function`.
    bdf: u16,
    /// The memory objects pinned to it, in no order.
    pins: IrqSpinLock<LinkedList<Pin>>,
}

/// A memory object pinned to a [`Dma`]; its record is allocated for the job of the process
/// that pinned it ([`PIN_HEADROOM`]).
struct Pin {
    pinned: Pinned,
}

impl fmt::Debug for Dma {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("Dma")
            .field("bdf", &self.bdf)
            .finish_non_exhaustive()
    }
}

/// The word of [`OWNED`] and the bit in it for `bdf`.
fn owned_bit(bdf: u16) -> (usize, u64) {
    (usize::from(bdf) / 64, 1 << (bdf % 64))
}

impl Dma {
    /// The DMA object of function `bdf`, allocated for `job`: `Invalid` if `bdf` passes 0xFFFF,
    /// `NoMemory` if `job` has no room, `Busy` while a live one exists for the function.
    pub fn create(job: &Arc<Job>, bdf: u64) -> Result<Arc<Dma>, Error> {
        let bdf = u16::try_from(bdf).map_err(|_| Error::Invalid)?;
        heap::charging(job, DMA_HEADROOM, || {
            {
                let mut owned = OWNED.lock();
                let (word, bit) = owned_bit(bdf);
                if owned[word] & bit != 0 {
                    return Err(Error::Busy);
                }
                owned[word] |= bit;
            }
            // Its `Drop` frees the function again.
            Ok(Arc::new(Dma {
                bdf,
                pins: IrqSpinLock::new(LinkedList::new()),
            }))
        })?
    }

    /// Whether `object` is pinned here.
    pub fn is_pinned(&self, object: &Arc<MemoryObject>) -> bool {
        self.pins
            .lock()
            .iter()
            .any(|pin| Arc::ptr_eq(pin.pinned.object(), object))
    }

    /// Pins `object` here, its record allocated for `job`: `NoMemory` if `job` has no room;
    /// `Invalid` if it is pinned here already, is physical, or has an executable mapping
    /// anywhere (see `memory`). The pin and its list node are made first, with no lock held, so
    /// that allocating can fail (`NoMemory`) and nothing is allocated under the list's lock;
    /// the check that the object is not pinned here and the linking are one step under it. A
    /// pin found to be a second one is dropped, after the lock.
    pub fn pin(&self, object: &Arc<MemoryObject>, job: &Arc<Job>) -> Result<(), Error> {
        let pinned = object.pin()?;
        // Declared before the guard, so that on an error it is dropped after the lock.
        let mut one = heap::charging(job, PIN_HEADROOM, || {
            let mut one = LinkedList::new();
            one.push_back(Pin { pinned });
            one
        })?;
        let mut pins = self.pins.lock();
        if pins
            .iter()
            .any(|pin| Arc::ptr_eq(pin.pinned.object(), object))
        {
            return Err(Error::Invalid);
        }
        pins.append(&mut one);
        Ok(())
    }

    /// Releases the pin of `object`: `Invalid` if it is not pinned here. The pin (possibly the
    /// object's last reference) is dropped after the list's lock is released.
    pub fn unpin(&self, object: &Arc<MemoryObject>) -> Result<(), Error> {
        let pin = {
            let mut pins = self.pins.lock();
            let i = pins
                .iter()
                .position(|pin| Arc::ptr_eq(pin.pinned.object(), object))
                .ok_or(Error::Invalid)?;
            let mut tail = pins.split_off(i);
            let pin = tail.pop_front();
            pins.append(&mut tail);
            pin
        };
        drop(pin);
        Ok(())
    }

    /// How many memory objects are pinned here (ktest builds).
    #[cfg(feature = "ktest")]
    pub fn pin_count(&self) -> usize {
        self.pins.lock().len()
    }
}

impl Drop for Dma {
    /// The quarantine (see the module docs): Bus Master Enable off, then the pins released,
    /// then the function free for a new DMA object.
    fn drop(&mut self) {
        let bdf = u64::from(self.bdf);
        // One step: a concurrent `pci_config_write` to the register is not undone.
        pci::config_update(bdf, pci::COMMAND, 2, |command| {
            command & !pci::COMMAND_BUS_MASTER
        })
        .expect("dma: a function's command");
        // A configuration write is not posted, but read it back anyway: once the read returns,
        // the device has taken the write.
        let _ = pci::config_read(bdf, pci::COMMAND, 2);
        #[cfg(feature = "ktest")]
        tests::record(Event::BusMasterOff);
        drop(core::mem::take(self.pins.get_mut()));
        #[cfg(feature = "ktest")]
        tests::record(Event::PinsReleased);
        let (word, bit) = owned_bit(self.bdf);
        OWNED.lock()[word] &= !bit;
    }
}

/// A step of a DMA object's teardown, recorded in [`ORDER_LOG`] (ktest builds).
#[cfg(feature = "ktest")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Bus Master Enable was cleared in the function's command register.
    BusMasterOff,
    /// Every pin was released (memory objects whose last reference they were are gone).
    PinsReleased,
}

/// Each DMA object's teardown steps, in order (ktest builds).
#[cfg(feature = "ktest")]
pub static ORDER_LOG: IrqSpinLock<Vec<Event>> = IrqSpinLock::new(Vec::new());

#[cfg(feature = "ktest")]
pub(crate) mod tests {
    use alloc::sync::Weak;
    use core::sync::atomic::{AtomicU32, Ordering};

    use sumi_abi::{DMA_RIGHTS, Handle, JobLimits, rights};

    use crate::arch::vm::PhysAddr;
    use super::*;
    use crate::ktest::ktest;
    use crate::mm::pmm;
    use crate::object::Object;
    use crate::object::memory::VMO_RIGHTS;
    use crate::object::wait::tests::{job, process};
    use crate::user::syscalls::hw::dma_pin_in;

    /// QEMU's virtio disk, which xtask always puts at 00:03.0.
    pub(crate) const DISK: u64 = 3 << 3;
    /// A function that is not there (bus 15, device 31): writes to it go nowhere.
    pub(crate) const ABSENT: u64 = 0x0FF8;

    /// Called with each teardown step, after it is logged (ktest builds); a plain function, so
    /// what it checks lives in statics.
    static ON_EVENT: IrqSpinLock<Option<fn(Event)>> = IrqSpinLock::new(None);

    /// Logs `event` in [`ORDER_LOG`] and calls the hook in [`ON_EVENT`], if any, with no lock
    /// held.
    pub(super) fn record(event: Event) {
        ORDER_LOG.lock().push(event);
        let hook = *ON_EVENT.lock();
        if let Some(hook) = hook {
            hook(event);
        }
    }

    /// The disk's command register.
    fn command() -> u32 {
        pci::config_read(DISK, pci::COMMAND, 2).expect("the command register")
    }

    /// Sets the disk's Bus Master Enable.
    fn bus_master_on() {
        let on = command() | pci::COMMAND_BUS_MASTER;
        pci::config_write(DISK, pci::COMMAND, 2, u64::from(on)).expect("the command register");
        assert_ne!(command() & pci::COMMAND_BUS_MASTER, 0, "bus mastering on");
    }

    /// The frames of the object [`check_quarantine`] watches, and the object, weakly.
    static WATCHED: IrqSpinLock<Option<(Vec<PhysAddr>, Weak<MemoryObject>)>> =
        IrqSpinLock::new(None);
    /// What [`check_quarantine`] found, one bit per fact.
    static FOUND: AtomicU32 = AtomicU32::new(0);
    const FRAMES_ALLOCATED_AT_OFF: u32 = 1;
    const ALIVE_AT_OFF: u32 = 2;
    const BUS_MASTER_CLEAR_AT_OFF: u32 = 4;
    const GONE_AT_RELEASED: u32 = 8;
    const ALL_FOUND: u32 = 15;

    /// The hook of `dma_quarantine_order`: when bus mastering goes off, the watched object is
    /// alive and every frame of it allocated (pre-flight F25: read at that moment, not after
    /// the close, when another core may have taken a freed frame); when the pins are released,
    /// the object is gone (its drop, which frees its frames, ran inside that step).
    fn check_quarantine(event: Event) {
        let watched = WATCHED.lock();
        let Some((frames, object)) = watched.as_ref() else {
            return;
        };
        let mut found = 0;
        match event {
            Event::BusMasterOff => {
                if frames.iter().all(|&f| pmm::is_allocated(f)) {
                    found |= FRAMES_ALLOCATED_AT_OFF;
                }
                if object.strong_count() > 0 {
                    found |= ALIVE_AT_OFF;
                }
                if command() & pci::COMMAND_BUS_MASTER == 0 {
                    found |= BUS_MASTER_CLEAR_AT_OFF;
                }
            }
            Event::PinsReleased => {
                if object.strong_count() == 0 {
                    found |= GONE_AT_RELEASED;
                }
            }
        }
        FOUND.fetch_or(found, Ordering::SeqCst);
    }

    /// Puts `object` with `rights` into the table of `p`; returns its handle there.
    fn hold(p: &crate::user::process::Process, object: Object, rights: u32) -> Handle {
        p.handles
            .lock()
            .insert(object, rights)
            .expect("room for a handle")
    }

    ktest!(dma_quarantine_order, {
        // Review Focus 3: a DMA object closed with a pin and bus mastering on turns bus
        // mastering off before any pinned frame is freed.
        assert_eq!(
            pci::config_read(DISK, 0, 4),
            Ok(0x1042_1af4),
            "the virtio disk at 00:03.0"
        );
        let job = job();
        let p = process(&job);
        let dma = Dma::create(&job, DISK).expect("the disk's function is free");
        let vmo = MemoryObject::create(&job, 4 * 4096).expect("room");
        let frames: Vec<PhysAddr> = (0..vmo.page_count()).map(|i| vmo.frame(i)).collect();
        bus_master_on();
        dma.pin(&vmo, &job).expect("pinned");
        assert_eq!(vmo.pins(), 1);
        // Every other reference to the object goes: the pin alone holds it.
        let weak = Arc::downgrade(&vmo);
        drop(vmo);
        assert_eq!(weak.strong_count(), 1);
        *WATCHED.lock() = Some((frames, weak.clone()));
        FOUND.store(0, Ordering::SeqCst);
        ORDER_LOG.lock().clear();
        *ON_EVENT.lock() = Some(check_quarantine);
        // The DMA object's only reference is its handle: closing it is the close.
        let h = hold(&p, Object::Dma(dma), DMA_RIGHTS);
        p.close_handle(h).expect("the handle is open");
        *ON_EVENT.lock() = None;
        WATCHED.lock().take();
        assert_eq!(
            *ORDER_LOG.lock(),
            [Event::BusMasterOff, Event::PinsReleased]
        );
        assert_eq!(
            FOUND.load(Ordering::SeqCst),
            ALL_FOUND,
            "1: frames allocated, 2: object alive, 4: bus mastering off, at BusMasterOff; \
             8: object gone at PinsReleased"
        );
        assert_eq!(command() & pci::COMMAND_BUS_MASTER, 0);
        assert!(weak.upgrade().is_none());
        // The function is free again.
        drop(Dma::create(&job, DISK).expect("free again"));
        // A block a weak reference still names stays charged to its job: let go of them.
        drop((p, weak));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(dma_survives_one_handle, {
        // With two handles to one DMA object, closing one keeps the pins and bus mastering.
        let job = job();
        let p = process(&job);
        let dma = Dma::create(&job, DISK).expect("the disk's function is free");
        let vmo = MemoryObject::create(&job, 4096).expect("room");
        bus_master_on();
        dma.pin(&vmo, &job).expect("pinned");
        let weak = Arc::downgrade(&vmo);
        drop(vmo);
        let first = hold(&p, Object::Dma(dma.clone()), DMA_RIGHTS);
        let second = hold(&p, Object::Dma(dma.clone()), DMA_RIGHTS);
        let watch = Arc::downgrade(&dma);
        drop(dma);
        ORDER_LOG.lock().clear();
        p.close_handle(first).expect("the handle is open");
        assert!(ORDER_LOG.lock().is_empty(), "torn down with a handle left");
        assert_eq!(watch.upgrade().map(|d| d.pin_count()), Some(1));
        assert_eq!(weak.strong_count(), 1, "the pin still holds the object");
        assert_ne!(command() & pci::COMMAND_BUS_MASTER, 0, "bus mastering kept");
        p.close_handle(second).expect("the handle is open");
        assert_eq!(
            *ORDER_LOG.lock(),
            [Event::BusMasterOff, Event::PinsReleased]
        );
        assert_eq!(command() & pci::COMMAND_BUS_MASTER, 0);
        assert!(watch.upgrade().is_none() && weak.upgrade().is_none());
        // A block a weak reference still names stays charged to its job: let go of them.
        drop((p, watch, weak));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(dma_pin_addresses_match, {
        // The addresses `dma_pin` writes are the object's frames, in order; 600 pages take
        // two steps of the copy.
        const PAGES: u64 = 600;
        let job = job();
        let p = process(&job);
        let dma = Dma::create(&job, ABSENT).expect("free");
        assert_eq!(Dma::create(&job, ABSENT).err(), Some(Error::Busy));
        assert_eq!(Dma::create(&job, 0x1_0000).err(), Some(Error::Invalid));
        let vmo = MemoryObject::create(&job, PAGES * 4096).expect("room");
        let d = hold(&p, Object::Dma(dma.clone()), DMA_RIGHTS);
        let v = hold(&p, Object::Memory(vmo.clone()), VMO_RIGHTS);
        let (d, v) = (d.0, v.0);
        // Too small a `max`: nothing written, nothing pinned.
        let mut calls = 0;
        let r = dma_pin_in(&p, d, v, PAGES - 1, |_, _| {
            calls += 1;
            Ok(())
        });
        assert_eq!((r, calls, vmo.pins()), (Err(Error::Invalid), 0, 0));
        // A write that faults on the second step: nothing pinned (pre-flight F26).
        let mut steps = 0;
        let r = dma_pin_in(&p, d, v, PAGES, |_, _| {
            steps += 1;
            if steps == 2 {
                Err(Error::Fault)
            } else {
                Ok(())
            }
        });
        assert_eq!((r, vmo.pins(), dma.pin_count()), (Err(Error::Fault), 0, 0));
        // The addresses, collected from the steps.
        let mut got = Vec::new();
        let r = dma_pin_in(&p, d, v, PAGES, |offset, bytes| {
            assert_eq!(offset, got.len() as u64 * 8, "steps in order");
            got.extend(
                bytes
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|b| u64::from_le_bytes(*b)),
            );
            Ok(())
        });
        assert_eq!(r, Ok(PAGES));
        let frames: Vec<u64> = (0..PAGES).map(|i| vmo.frame(i).as_u64()).collect();
        assert_eq!(got, frames);
        assert_eq!((vmo.pins(), dma.pin_count()), (1, 1));
        assert!(dma.is_pinned(&vmo));
        // Once per DMA object.
        assert_eq!(
            dma_pin_in(&p, d, v, PAGES, |_, _| Ok(())),
            Err(Error::Invalid)
        );
        // Rights: READ and WRITE on the memory object, WRITE on the DMA object.
        let read_only = hold(&p, Object::Memory(vmo.clone()), rights::READ);
        assert_eq!(
            dma_pin_in(&p, d, read_only.0, PAGES, |_, _| Ok(())),
            Err(Error::AccessDenied)
        );
        let weak_dma = hold(&p, Object::Dma(dma.clone()), rights::DUPLICATE);
        assert_eq!(
            dma_pin_in(&p, weak_dma.0, v, PAGES, |_, _| Ok(())),
            Err(Error::AccessDenied)
        );
        assert_eq!(
            dma_pin_in(&p, v, d, PAGES, |_, _| Ok(())),
            Err(Error::WrongType)
        );
        assert_eq!(dma.unpin(&vmo), Ok(()));
        assert_eq!(dma.unpin(&vmo), Err(Error::Invalid));
        assert_eq!(vmo.pins(), 0);
        drop((dma, vmo, p));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(dma_pin_refuses_fill_on_touch, {
        // `dma_pin` of a fill-on-touch object is `Invalid` before any address is asked of
        // it (its pages are not all there; invariant M8): nothing written, nothing pinned,
        // with no page filled, with some, and with all of them.
        const PAGES: u64 = 4;
        let job = job();
        let p = process(&job);
        let dma = Dma::create(&job, ABSENT).expect("free");
        let vmo = MemoryObject::create_on_touch(&job, PAGES * 4096).expect("room");
        let d = hold(&p, Object::Dma(dma.clone()), DMA_RIGHTS).0;
        // More rights than its handle ever has: the object refuses, not the rights.
        let v = hold(&p, Object::Memory(vmo.clone()), VMO_RIGHTS).0;
        for filled in 0..=PAGES {
            let mut calls = 0;
            let r = dma_pin_in(&p, d, v, PAGES, |_, _| {
                calls += 1;
                Ok(())
            });
            assert_eq!(
                (r, calls, vmo.pins(), dma.pin_count()),
                (Err(Error::Invalid), 0, 0, 0),
                "with {filled} pages filled"
            );
            if filled < PAGES {
                vmo.fill_page(filled).expect("room for a page");
            }
        }
        drop((dma, vmo, p));
        assert_eq!(job.usage(), JobLimits::default());
    });
}
