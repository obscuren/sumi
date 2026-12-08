//! `std::env::args`: from the start-up message (`startup.rs`).

pub use super::common::Args;
use crate::sys::pal::startup;

pub fn args() -> Args {
    Args::new(startup::args())
}
