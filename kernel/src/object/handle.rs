//! The per-process handle table.
//!
//! A table is a vector of slots, each with a generation. A handle value carries the slot and
//! the generation it was issued at (see [`Handle`]); a lookup checks both, so a value that was
//! closed (or whose object moved elsewhere) names nothing, even after its slot is reused.
//! Freeing a slot bumps its generation; a slot whose generation would pass
//! [`Handle::GENERATION_MAX`] is retired and never used again, so no stale value can become
//! valid again. Slots are never removed, so the table never exceeds [`HANDLE_TABLE_MAX`]
//! slots, retired ones included.

use alloc::vec::Vec;

use sumi_abi::{Error, HANDLE_TABLE_MAX, Handle, rights};

use super::Object;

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
    /// The generation a handle must carry to name this slot's current (or next) object.
    generation: u32,
    state: State,
}

pub struct HandleTable {
    slots: Vec<Slot>,
    /// Head of the free list (a slot index), or `NONE`.
    free: u32,
}

impl HandleTable {
    pub const fn new() -> Self {
        HandleTable {
            slots: Vec::new(),
            free: NONE,
        }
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
            self.slots.try_reserve(1).map_err(|_| Error::NoMemory)?;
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

    /// Test hook: sets the generation of the slot `h` names (and so invalidates `h`).
    #[cfg(feature = "ktest")]
    fn set_generation(&mut self, slot: u32, generation: u32) {
        self.slots[slot as usize].generation = generation;
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;

    const W: u32 = rights::WRITE | rights::DUPLICATE;

    ktest!(handles_start_at_one, {
        let mut t = HandleTable::new();
        assert_eq!(t.insert(Object::DebugLog, W), Ok(Handle(1)));
        assert_eq!(t.insert(Object::DebugLog, W), Ok(Handle(2)));
        assert_eq!(t.get(Handle(0), 0).err(), Some(Error::BadHandle));
        assert_eq!(t.get(Handle(3), 0).err(), Some(Error::BadHandle));
    });

    ktest!(get_checks_rights, {
        let mut t = HandleTable::new();
        let h = t.insert(Object::DebugLog, rights::WRITE).unwrap();
        assert!(t.get(h, rights::WRITE).is_ok());
        assert_eq!(
            t.get(h, rights::WRITE | rights::READ).err(),
            Some(Error::AccessDenied)
        );
        assert_eq!(t.duplicate(h, rights::WRITE), Err(Error::AccessDenied));
    });

    ktest!(duplicate_never_adds_rights, {
        let mut t = HandleTable::new();
        let h = t.insert(Object::DebugLog, W).unwrap();
        assert_eq!(
            t.duplicate(h, rights::WRITE | rights::INSPECT),
            Err(Error::AccessDenied)
        );
        let d = t.duplicate(h, rights::WRITE).unwrap();
        assert_eq!(t.get(d, 0).unwrap().1, rights::WRITE);
    });

    ktest!(slot_is_reused_with_a_new_generation, {
        let mut t = HandleTable::new();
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
        let mut t = HandleTable::new();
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
        let mut t = HandleTable::new();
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

    ktest!(table_is_bounded_without_a_panic, {
        let mut t = HandleTable::new();
        for _ in 0..HANDLE_TABLE_MAX {
            t.insert(Object::DebugLog, W).unwrap();
        }
        assert_eq!(t.insert(Object::DebugLog, W), Err(Error::NoMemory));
        assert_eq!(t.duplicate(Handle(1), W), Err(Error::NoMemory));
        t.remove(Handle(7)).unwrap();
        assert!(t.insert(Object::DebugLog, W).is_ok());
    });
}
