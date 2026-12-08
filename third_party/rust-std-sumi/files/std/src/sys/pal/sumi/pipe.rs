//! Anonymous pipes: not yet (plan 7b Task 6 makes them streams), so `std`'s unsupported
//! implementation, so that the dispatch arm is already in place (included, as in `fs.rs`).

include!("../../pipe/unsupported.rs");
