//! `std::fs`: not yet (plan 7b Task 6 brings files through the namespace), so `std`'s
//! unsupported implementation, so that the dispatch arm is already in place. It is included,
//! not mounted as a module of this one: its fields are `pub(super)` to `sys::fs`.

include!("../../fs/unsupported.rs");
