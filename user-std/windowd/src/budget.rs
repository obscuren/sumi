//! Admission is deliberately conservative on the disposable 512 MiB image.
//! Charge three kernel-created channels per client. Each peer can fill
//! the direction into the creator, including transferred handle metadata.
//! The reply direction is bounded by the 12-entry outbox and the protocol.
use sumi_proto::{NO_SPACE, Status};
const SEAT: u64 = crate::MAX_PAGES;
const IMAGE: u64 =
    (sumi_proto::window::MAX_WIDTH as u64 * sumi_proto::window::MAX_HEIGHT as u64 * 4)
        .div_ceil(4096);
const AUX: u64 = (480u64 * 300 * 4).div_ceil(4096);
// Service, embedded font data, one parsed title face and at most
// four clipped title planes. The retained image and copy pool are separate.
const SERVICE_PAGES: u64 = 2012;
const SERVICE_KERNEL: u64 = 4 << 20;
const CREATOR_PER_APP: u64 =
    3 * (sumi_abi::CHANNEL_QUEUE_MAX as u64 * sumi_abi::MSG_MAX_BYTES as u64) + (3 << 20);
pub const CLIENTS: usize = 2;
pub struct Limits {
    pub pages: u64,
    pub kernel: u64,
}
impl Limits {
    pub fn desktop() -> Self {
        Self {
            pages: 11576,
            kernel: 34 << 20,
        }
    }
    pub fn admit(&self, live: usize) -> Result<(), Status> {
        if live >= CLIENTS {
            return Err(NO_SPACE);
        }
        let total = live as u64 + 1;
        if SEAT + SERVICE_PAGES + total * (IMAGE + AUX) + IMAGE + 2 * AUX > self.pages
            || SERVICE_KERNEL + total * CREATOR_PER_APP > self.kernel
        {
            return Err(NO_SPACE);
        }
        Ok(())
    }
}

/// Per-client retained roots and children are charged at admission.
/// Candidate buffers share the remaining credits across all endpoints.
/// The last copy releases its credits even on abort, resize or peer death.
#[derive(Clone, Default)]
pub struct Copies(std::rc::Rc<std::cell::Cell<u64>>);
pub struct Credit(Copies, u64);
impl Copies {
    pub fn available(&self, pages: u64) -> bool {
        pages <= IMAGE + 2 * AUX - self.0.get()
    }
    pub fn reserve(&self, pages: u64) -> Result<Credit, Status> {
        if !self.available(pages) {
            return Err(sumi_proto::UNAVAILABLE);
        }
        self.0.set(self.0.get() + pages);
        Ok(Credit(self.clone(), pages))
    }
}
impl Drop for Credit {
    fn drop(&mut self) {
        let used = &self.0.0;
        used.set(used.get() - self.1);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn charge_a_whole_resize_and_channel_capacity_before_bind() {
        let p = Limits::desktop();
        assert_eq!(p.admit(0), Ok(()));
        assert_eq!(p.admit(1), Ok(()));
        assert_eq!(p.admit(2), Err(NO_SPACE));
        assert_eq!(p.admit(usize::MAX), Err(NO_SPACE));
        let short = Limits {
            kernel: CREATOR_PER_APP * 2 + SERVICE_KERNEL - 1,
            ..p
        };
        assert_eq!(short.admit(1), Err(NO_SPACE));
        let short = Limits {
            pages: SEAT + 3 * IMAGE + 4 * AUX + SERVICE_PAGES - 1,
            ..p
        };
        assert_eq!(short.admit(1), Err(NO_SPACE));
    }
    #[test]
    fn two_children_can_progress_while_a_full_root_is_copying() {
        let pool = Copies::default();
        let other = pool.clone();
        let root = pool.reserve(IMAGE).unwrap();
        let a = other.reserve(AUX).unwrap();
        let b = other.reserve(AUX).unwrap();
        assert!(other.reserve(1).is_err());
        drop(root);
        let next = other.reserve(IMAGE).unwrap();
        drop((a, b, next));
        assert!(pool.available(IMAGE + 2 * AUX));
    }
    #[test]
    fn image_constraints_match_the_deployed_fixture() {
        let conf = include_str!("../../../user/testconf/desktop-window.conf");
        let p = Limits::desktop();
        assert!(conf.contains(&format!(
            "kernel_bytes:{}M frames:{} processes:1",
            p.kernel >> 20,
            p.pages
        )));
        const {
            assert!(5 * (IMAGE + AUX) * 4096 < 48 << 20);
            assert!(5 * (IMAGE + AUX) * 4096 * 2 < 128 << 20);
        }
    }
}
