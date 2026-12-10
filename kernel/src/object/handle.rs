//! The per-process handle table.
//!
//! A table is a vector of slots, each with a generation. A handle value carries the slot and
//! the generation it was issued at (see [`Handle`]); a lookup checks both, so a value that was
//! closed (or whose object moved elsewhere) names nothing, even after its slot is reused.
//! Freeing a slot bumps its generation; a slot whose generation would pass
//! [`Handle::GENERATION_MAX`] (2^47 - 1) is retired and never used again, so no stale value can
//! become valid again. That is a backstop: at a million closes a second, one slot takes over
//! four years to get there. Slots are never removed, so the table never exceeds
//! [`HANDLE_TABLE_MAX`] slots, retired ones included.
//!
//! The slot vector grows in steps (doubling, from 4 slots), each allocated for the process's
//! job in a charging scope (`mm::heap::charging`) of the new capacity's block
//! (`heap::array_headroom`): `NoMemory`, and no growth, if that does not fit.

use alloc::sync::Arc;
use alloc::vec::Vec;

use sumi_abi::{Error, HANDLE_TABLE_MAX, Handle, rights};

use super::Object;
use super::job::Job;
use crate::mm::heap;

/// End of the free list.
const NONE: u32 = u32::MAX;

enum State {
    /// Unused; holds the next free slot.
    Free {
        next: u32,
    },
    Used {
        object: Object,
        rights: u32,
    },
    /// Its generation ran out; never reused.
    Retired,
}

struct Slot {
    /// The generation a handle must carry to name this slot's current (or next) object; at
    /// most [`Handle::GENERATION_MAX`].
    generation: u64,
    state: State,
}

pub struct HandleTable {
    slots: Vec<Slot>,
    /// Head of the free list (a slot index), or `NONE`.
    free: u32,
    /// The job `slots` is allocated for.
    job: Arc<Job>,
}

impl HandleTable {
    /// An empty table whose growth is allocated for `job`.
    pub fn new(job: &Arc<Job>) -> Self {
        HandleTable {
            slots: Vec::new(),
            free: NONE,
            job: job.clone(),
        }
    }

    /// A table charged to `job` holding `initial`, in order: the first entry is `Handle(1)`,
    /// the second `Handle(2)`, and so on. The objects move into the table, never copied, so a
    /// channel end keeps its single holder. `NoMemory` if they do not fit (the objects are
    /// dropped then).
    #[cfg(feature = "ktest")]
    pub fn with_initial(
        job: &Arc<Job>,
        initial: impl IntoIterator<Item = (Object, u32)>,
    ) -> Result<HandleTable, Error> {
        let mut table = HandleTable::new(job);
        for (object, rights) in initial {
            table.insert(object, rights)?;
        }
        Ok(table)
    }

    /// Adds `object` with `rights`; returns its handle. A fresh table hands out `Handle(1)`,
    /// `Handle(2)`, ... in order. `NoMemory` once [`HANDLE_TABLE_MAX`] slots are in use or
    /// retired, or if the table cannot grow.
    pub fn insert(&mut self, object: Object, rights: u32) -> Result<Handle, Error> {
        let used = State::Used { object, rights };
        let index = if self.free != NONE {
            let index = self.free;
            let slot = &mut self.slots[index as usize];
            let State::Free { next } = slot.state else {
                unreachable!("the free list holds only free slots");
            };
            self.free = next;
            slot.state = used;
            index
        } else {
            if self.slots.len() >= HANDLE_TABLE_MAX {
                return Err(Error::NoMemory);
            }
            self.reserve_one()?;
            self.slots.push(Slot {
                generation: 0,
                state: used,
            });
            (self.slots.len() - 1) as u32
        };
        let generation = self.slots[index as usize].generation;
        // `index < HANDLE_TABLE_MAX` and `generation <= GENERATION_MAX` by construction.
        Ok(Handle::new(index, generation).expect("a slot's own handle is encodable"))
    }

    /// Makes sure the next [`insert`](Self::insert) in this hold of the table cannot fail:
    /// there is a free slot, or the table is below [`HANDLE_TABLE_MAX`] slots and has room
    /// for one more (grown by a step now, in the job's charging scope, if it is full).
    /// `NoMemory` exactly where `insert` would give it. For a call that takes its new
    /// handle's slot before a step it cannot undo (`vmo_freeze`).
    pub fn make_room(&mut self) -> Result<(), Error> {
        if self.free != NONE {
            return Ok(());
        }
        if self.slots.len() >= HANDLE_TABLE_MAX {
            return Err(Error::NoMemory);
        }
        self.reserve_one()
    }

    /// Makes room for one more slot, growing the vector by a step (in the job's charging
    /// scope) if it is full. Only called below [`HANDLE_TABLE_MAX`] slots.
    fn reserve_one(&mut self) -> Result<(), Error> {
        let capacity = self.slots.capacity();
        if self.slots.len() < capacity {
            return Ok(());
        }
        let add = capacity.max(4).min(HANDLE_TABLE_MAX - capacity);
        let slots = &mut self.slots;
        heap::charging(
            &self.job,
            heap::array_headroom::<Slot>(capacity + add),
            || slots.try_reserve_exact(add),
        )?
        .map_err(|_| Error::NoMemory)
    }

    /// The used slot `h` names, if its generation is current.
    fn slot(&self, h: Handle) -> Result<&Slot, Error> {
        let slot = self
            .slots
            .get(h.slot().ok_or(Error::BadHandle)? as usize)
            .ok_or(Error::BadHandle)?;
        match slot.state {
            State::Used { .. } if slot.generation == h.generation() => Ok(slot),
            _ => Err(Error::BadHandle),
        }
    }

    /// The object of `h` and its rights, if `h` holds all of `required`: `BadHandle` for a
    /// value that is zero, unknown, closed or stale; `AccessDenied` if a right is missing.
    pub fn get(&self, h: Handle, required: u32) -> Result<(Object, u32), Error> {
        let State::Used { object, rights } = &self.slot(h)?.state else {
            unreachable!("`slot` returns used slots");
        };
        if rights & required != required {
            return Err(Error::AccessDenied);
        }
        Ok((object.clone(), *rights))
    }

    /// Whether `h` names an object (its slot is in use at `h`'s generation). A handle value
    /// is never reissued, so while this holds, `h` names the object it was issued for.
    pub fn names(&self, h: Handle) -> bool {
        self.slot(h).is_ok()
    }

    /// Whether `h` names a channel end.
    pub fn names_channel(&self, h: Handle) -> bool {
        matches!(
            self.slot(h),
            Ok(Slot {
                state: State::Used {
                    object: Object::Channel(_),
                    ..
                },
                ..
            })
        )
    }

    /// Calls `f` with every handle in the table and its object.
    pub fn for_each(&self, mut f: impl FnMut(Handle, &Object)) {
        for (index, slot) in self.slots.iter().enumerate() {
            if let State::Used { object, .. } = &slot.state {
                let h = Handle::new(index as u32, slot.generation)
                    .expect("a slot's own handle is encodable");
                f(h, object);
            }
        }
    }

    /// Closes `h`; returns what it held.
    pub fn remove(&mut self, h: Handle) -> Result<(Object, u32), Error> {
        self.slot(h)?;
        let index = h.slot().ok_or(Error::BadHandle)?;
        let slot = &mut self.slots[index as usize];
        let next_generation = slot.generation + 1;
        let (state, free) = if next_generation > Handle::GENERATION_MAX {
            (State::Retired, self.free)
        } else {
            slot.generation = next_generation;
            (State::Free { next: self.free }, index)
        };
        self.free = free;
        match core::mem::replace(&mut slot.state, state) {
            State::Used { object, rights } => Ok((object, rights)),
            _ => unreachable!("`slot` returns used slots"),
        }
    }

    /// A new handle to the object of `h` with `new_rights`. `h` needs `DUPLICATE`, and
    /// `new_rights` must be a subset of its rights (`AccessDenied` otherwise), so rights
    /// never grow.
    pub fn duplicate(&mut self, h: Handle, new_rights: u32) -> Result<Handle, Error> {
        let (object, have) = self.get(h, rights::DUPLICATE)?;
        if new_rights & !have != 0 {
            return Err(Error::AccessDenied);
        }
        self.insert(object, new_rights)
    }

    /// Test hook (ktest builds only; rights never grow otherwise): adds `extra` to the rights
    /// of `h`, if `pick` accepts its object. `BadHandle` if `h` names nothing, `WrongType` if
    /// `pick` refuses the object.
    #[cfg(feature = "ktest")]
    pub fn grant(
        &mut self,
        h: Handle,
        extra: u32,
        pick: impl FnOnce(&Object) -> bool,
    ) -> Result<(), Error> {
        self.slot(h)?;
        let index = h.slot().ok_or(Error::BadHandle)?;
        let State::Used { object, rights } = &mut self.slots[index as usize].state else {
            unreachable!("`slot` returns used slots");
        };
        if !pick(object) {
            return Err(Error::WrongType);
        }
        *rights |= extra;
        Ok(())
    }

    /// Test hook: sets the generation of the slot `h` names (and so invalidates `h`).
    #[cfg(feature = "ktest")]
    fn set_generation(&mut self, slot: u32, generation: u64) {
        self.slots[slot as usize].generation = generation;
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use sumi_abi::{JobLimits, KERNEL_BYTES_PER_HANDLE_MAX};

    use crate::object::job::{ChargeKind, KERNEL_BYTES_MIN};

    use super::*;
    use crate::ktest::ktest;

    const W: u32 = rights::WRITE | rights::DUPLICATE;

    /// A table charged to the root job.
    fn table() -> HandleTable {
        HandleTable::new(&Job::root())
    }

    ktest!(handles_start_at_one, {
        let mut t = table();
        assert_eq!(t.insert(Object::DebugLog, W), Ok(Handle(1)));
        assert_eq!(t.insert(Object::DebugLog, W), Ok(Handle(2)));
        assert_eq!(t.get(Handle(0), 0).err(), Some(Error::BadHandle));
        assert_eq!(t.get(Handle(3), 0).err(), Some(Error::BadHandle));
    });

    ktest!(get_checks_rights, {
        let mut t = table();
        let h = t.insert(Object::DebugLog, rights::WRITE).unwrap();
        assert!(t.get(h, rights::WRITE).is_ok());
        assert_eq!(
            t.get(h, rights::WRITE | rights::READ).err(),
            Some(Error::AccessDenied)
        );
        assert_eq!(t.duplicate(h, rights::WRITE), Err(Error::AccessDenied));
    });

    ktest!(duplicate_never_adds_rights, {
        let mut t = table();
        let h = t.insert(Object::DebugLog, W).unwrap();
        assert_eq!(
            t.duplicate(h, rights::WRITE | rights::INSPECT),
            Err(Error::AccessDenied)
        );
        let d = t.duplicate(h, rights::WRITE).unwrap();
        assert_eq!(t.get(d, 0).unwrap().1, rights::WRITE);
    });

    ktest!(slot_is_reused_with_a_new_generation, {
        let mut t = table();
        let a = t.insert(Object::DebugLog, W).unwrap();
        t.remove(a).unwrap();
        let b = t.insert(Object::DebugLog, W).unwrap();
        assert_eq!(a.slot(), b.slot());
        assert_ne!(a, b);
        assert_eq!(t.get(a, 0).err(), Some(Error::BadHandle));
        assert_eq!(t.remove(a).err(), Some(Error::BadHandle));
        assert!(t.get(b, W).is_ok());
    });

    ktest!(slot_4095_generations_stay_distinct, {
        // Slot 4095 is where `slot + 1` reaches the first bit above the slot field.
        let mut t = table();
        let mut last = Handle(0);
        for _ in 0..HANDLE_TABLE_MAX {
            last = t.insert(Object::DebugLog, W).unwrap();
        }
        assert_eq!(last.slot(), Some(4095));
        assert_eq!(t.insert(Object::DebugLog, W), Err(Error::NoMemory));
        t.remove(last).unwrap();
        let again = t.insert(Object::DebugLog, W).unwrap();
        assert_eq!(again.slot(), Some(4095));
        assert_eq!((last.generation(), again.generation()), (0, 1));
        assert_ne!(last, again);
        assert_eq!(t.get(last, 0).err(), Some(Error::BadHandle));
        assert!(t.get(again, 0).is_ok());
        // Generation 0's value is not generation 1's, for any slot.
        assert_ne!(Handle::new(4095, 0), Handle::new(4095, 1));
    });

    ktest!(slot_is_retired_when_its_generation_runs_out, {
        let mut t = table();
        let first = t.insert(Object::DebugLog, W).unwrap();
        assert_eq!(first, Handle(1));
        t.set_generation(0, Handle::GENERATION_MAX);
        let last = Handle::new(0, Handle::GENERATION_MAX).unwrap();
        assert_eq!(t.get(first, 0).err(), Some(Error::BadHandle));
        assert!(t.get(last, 0).is_ok());
        // Closing it would wrap the generation: the slot is retired, not reused.
        t.remove(last).unwrap();
        let next = t.insert(Object::DebugLog, W).unwrap();
        assert_eq!(next, Handle(2));
        assert_eq!(t.get(last, 0).err(), Some(Error::BadHandle));
        assert_eq!(t.get(first, 0).err(), Some(Error::BadHandle));
        // The wrapped generation 0 of the retired slot never becomes valid again.
        assert_eq!(t.get(Handle(1), 0).err(), Some(Error::BadHandle));
        // Retired slots still count against the table size.
        let mut free = 0;
        while t.insert(Object::DebugLog, W).is_ok() {
            free += 1;
        }
        assert_eq!(free, HANDLE_TABLE_MAX - 2);
    });

    ktest!(generation_passes_19_bits, {
        // Under the 32-bit layout a slot was retired here; now its generation goes on.
        let mut t = table();
        let first = t.insert(Object::DebugLog, W).unwrap();
        t.set_generation(0, 1 << 19);
        let h = Handle::new(0, 1 << 19).unwrap();
        assert_eq!(t.get(first, 0).err(), Some(Error::BadHandle));
        assert!(matches!(t.get(h, W), Ok((Object::DebugLog, W))));
        t.remove(h).unwrap();
        let next = t.insert(Object::DebugLog, W).unwrap();
        assert_eq!((next.slot(), next.generation()), (Some(0), (1 << 19) + 1));
        assert_eq!(t.get(h, 0).err(), Some(Error::BadHandle));
        assert!(t.get(next, W).is_ok());
    });

    ktest!(high_generation_values_survive_the_result_path, {
        // Review Focus 1: the largest generation a slot reaches gives a value that comes back
        // from a system call as itself, never as an error, and names the object when passed
        // back in.
        use crate::user::syscalls::{handle_arg, result_to_rax};
        let mut t = table();
        t.insert(Object::DebugLog, W).unwrap();
        t.remove(Handle(1)).unwrap();
        t.set_generation(0, Handle::GENERATION_MAX);
        let h = t.insert(Object::DebugLog, W).unwrap();
        assert_eq!(
            (h.slot(), h.generation()),
            (Some(0), Handle::GENERATION_MAX)
        );
        assert_eq!(h.0 >> 63, 0);
        let rax = result_to_rax(Ok(h.0));
        assert_eq!(rax, h.0 as i64);
        assert!(rax > 0);
        assert_eq!(handle_arg(rax as u64), Ok(h));
        assert!(t.get(handle_arg(rax as u64).unwrap(), W).is_ok());
        // A value with bit 63 set is taken as an argument and names nothing.
        assert_eq!(
            t.get(handle_arg(h.0 | 1 << 63).unwrap(), 0).err(),
            Some(Error::BadHandle)
        );
        // Closing it would pass the largest generation: the slot is retired.
        t.remove(h).unwrap();
        assert_eq!(t.insert(Object::DebugLog, W), Ok(Handle(2)));
        assert_eq!(t.get(h, 0).err(), Some(Error::BadHandle));
    });

    ktest!(table_is_bounded_without_a_panic, {
        let mut t = table();
        for _ in 0..HANDLE_TABLE_MAX {
            t.insert(Object::DebugLog, W).unwrap();
        }
        assert_eq!(t.insert(Object::DebugLog, W), Err(Error::NoMemory));
        assert_eq!(t.duplicate(Handle(1), W), Err(Error::NoMemory));
        t.remove(Handle(7)).unwrap();
        assert!(t.insert(Object::DebugLog, W).is_ok());
    });

    ktest!(per_handle_bound_holds, {
        // What one handle `nsd` holds may cost its job at most, in what its objects take of
        // their pages (`heap::block_size`: a job's pages of a class never pass its peak use of
        // the class in these bytes by more than a page, which `sumi-ns`'s fixed 1 MiB covers):
        // its table slot (its share of the table's block, at any capacity the table steps
        // through), an observation through it, and its half of a channel (`sumi-ns` sizes
        // `nsd`'s reserve from it).
        let slot = (2..=HANDLE_TABLE_MAX.ilog2())
            .map(|k| {
                let layout = core::alloc::Layout::array::<Slot>(1 << k).expect("a layout");
                heap::block_size(layout).div_ceil(1 << k)
            })
            .max()
            .unwrap_or(0);
        let cost =
            slot + crate::object::wait::OBSERVER_BLOCK + crate::object::channel::CHANNEL_BLOCKS / 2;
        crate::klog::kinfo!(
            tag: "handle",
            "one handle costs at most {cost} of {KERNEL_BYTES_PER_HANDLE_MAX} kernel bytes"
        );
        assert!(
            cost <= KERNEL_BYTES_PER_HANDLE_MAX,
            "{cost} > {KERNEL_BYTES_PER_HANDLE_MAX}"
        );
    });

    ktest!(table_growth_is_charged, {
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).unwrap();
        let mut t = HandleTable::new(&job);
        assert_eq!(job.usage().kernel_bytes, 0);
        t.insert(Object::DebugLog, W).unwrap();
        let one = job.usage().kernel_bytes;
        assert!(one > 0);
        for _ in 0..100 {
            t.insert(Object::DebugLog, W).unwrap();
        }
        // Charged the pages (or block) the grown vector takes, exactly.
        assert!(job.usage().kernel_bytes >= one);
        assert_eq!(job.usage().kernel_bytes, heap::held(&job));
        drop(t);
        assert_eq!(job.usage().kernel_bytes, 0);
        // A job with no room (its cap filled): the table cannot grow, and nothing more stays
        // charged.
        let tight = Job::new_child(
            &Job::root(),
            JobLimits {
                kernel_bytes: KERNEL_BYTES_MIN,
                ..JobLimits::UNLIMITED
            },
            false,
        )
        .unwrap();
        let fill = Job::charge(&tight, ChargeKind::KernelBytes, KERNEL_BYTES_MIN).unwrap();
        let mut t = HandleTable::new(&tight);
        assert_eq!(t.insert(Object::DebugLog, W), Err(Error::NoMemory));
        assert_eq!(
            HandleTable::with_initial(&tight, [(Object::DebugLog, W)]).err(),
            Some(Error::NoMemory)
        );
        drop(fill);
        assert_eq!(tight.usage().kernel_bytes, 0);
    });
}
