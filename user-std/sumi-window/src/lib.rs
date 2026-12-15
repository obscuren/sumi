#![cfg_attr(not(feature = "std"), no_std)]
//! One shared surface transport for Rust and the C runtime.
extern crate alloc;
#[cfg(target_os = "sumi")]
mod transport;
#[cfg(target_os = "sumi")]
pub use transport::{Event, Frame, Window};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseState {
    Free,
    Submitted(u64),
}
impl LeaseState {
    pub fn release(&mut self, commit: u64) -> Result<(), sumi_proto::Status> {
        if *self != Self::Submitted(commit) {
            return Err(sumi_proto::BAD_MESSAGE);
        }
        *self = Self::Free;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_matching_release_frees_a_buffer() {
        let mut b = LeaseState::Submitted(2);
        assert!(b.release(1).is_err());
        assert_eq!(b, LeaseState::Submitted(2));
        b.release(2).unwrap();
        assert!(b.release(2).is_err());
    }
}
