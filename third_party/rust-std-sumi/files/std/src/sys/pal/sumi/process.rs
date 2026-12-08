//! `std::process::Command`: not yet (plan 7b Task 6 spawns with the start-up message), so
//! `std`'s unsupported implementation, so that the dispatch arm is already in place (included,
//! as in `fs.rs`: it names `super::env`, the shared `sys::process::env`).

include!("../../process/unsupported.rs");
