//! Modern virtio over PCI (design spec §13.1, §13.5): finding the configuration structures
//! ([`pci::Caps`]), the split virtqueue ([`queue::SplitQueue`]) and the device reset
//! ([`reset`]), for `fudebako` and the `virtio-blk` driver.
//!
//! Pure logic: no clock, no system calls, no allocation. Configuration space is untrusted and
//! read through a caller's function; the queue's page and the common configuration registers
//! are reached through the caller's memory and the [`CommonCfg`] trait.
#![no_std]

#[cfg(test)]
extern crate std;

pub mod pci;
pub mod queue;

/// Why a virtio operation failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VirtioError {
    /// The function has no capability list (status bit 4 clear, or a null pointer).
    NoCapabilities,
    /// The capability list is malformed: a pointer into the header or a loop.
    BadCapabilityList,
    /// A virtio or MSI-X capability is too short for its kind, runs past configuration space,
    /// or names an impossible BAR.
    BadCapability,
    /// The common, notify, ISR or device configuration, or MSI-X, was not found.
    MissingCapability,
    /// The device did not finish resetting by the deadline.
    TimedOut,
}

/// The offset of `device_status` (8 bits) in the common configuration structure.
pub const DEVICE_STATUS: usize = 0x14;

/// The virtio common configuration registers that this crate uses, as the caller reaches them
/// (a fake on the host; a mapped `Mmio` region in a driver).
pub trait CommonCfg {
    /// Reads `device_status`.
    fn device_status(&self) -> u8;
    /// Writes `device_status`.
    fn set_device_status(&self, status: u8);
}

/// Resets the device: writes 0 to `device_status`, then reads it back until it is 0 (virtio
/// 1.x §4.1.4.3.2).
///
/// `now` is the caller's clock in nanoseconds and `deadline_ns` an absolute time on it; a
/// device still not reset when `now() >= deadline_ns` gives [`VirtioError::TimedOut`]. The
/// status is read at least once after the write, so a deadline already past still succeeds
/// with a device that resets at once. The loop ends once `now` reaches the deadline, so `now`
/// must advance.
pub fn reset(
    common: &impl CommonCfg,
    now: impl Fn() -> u64,
    deadline_ns: u64,
) -> Result<(), VirtioError> {
    common.set_device_status(0);
    loop {
        if common.device_status() == 0 {
            return Ok(());
        }
        if now() >= deadline_ns {
            return Err(VirtioError::TimedOut);
        }
        core::hint::spin_loop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    /// A device whose status clears on the `clears_after`th read after a write of 0 (never if
    /// `None`), on a clock that moves 1 ms per reading.
    struct Fake {
        status: Cell<u8>,
        writes: Cell<u32>,
        reads: Cell<u32>,
        clears_after: Option<u32>,
        clock: Cell<u64>,
    }

    impl Fake {
        fn new(clears_after: Option<u32>) -> Self {
            Fake {
                status: Cell::new(0x0F),
                writes: Cell::new(0),
                reads: Cell::new(0),
                clears_after,
                clock: Cell::new(1_000_000_000),
            }
        }

        fn now(&self) -> u64 {
            let t = self.clock.get();
            self.clock.set(t + 1_000_000);
            t
        }
    }

    impl CommonCfg for Fake {
        fn device_status(&self) -> u8 {
            self.reads.set(self.reads.get() + 1);
            let due = self.clears_after.is_some_and(|n| self.reads.get() >= n);
            if self.writes.get() > 0 && due {
                self.status.set(0);
            }
            self.status.get()
        }

        fn set_device_status(&self, status: u8) {
            self.writes.set(self.writes.get() + 1);
            // A real device takes time: the write starts the reset, the status stays.
            assert_eq!(status, 0, "reset writes only 0");
        }
    }

    const MS: u64 = 1_000_000;

    #[test]
    fn reset_of_a_device_that_clears_at_once() {
        let dev = Fake::new(Some(1));
        let deadline = dev.clock.get() + 100 * MS;
        assert_eq!(reset(&dev, || dev.now(), deadline), Ok(()));
        assert_eq!((dev.writes.get(), dev.reads.get()), (1, 1));
        assert_eq!(dev.status.get(), 0);
    }

    #[test]
    fn reset_waits_for_a_slow_device() {
        let dev = Fake::new(Some(30));
        let deadline = dev.clock.get() + 100 * MS;
        assert_eq!(reset(&dev, || dev.now(), deadline), Ok(()));
        assert_eq!((dev.writes.get(), dev.reads.get()), (1, 30));
    }

    #[test]
    fn reset_times_out_on_a_device_that_never_clears() {
        let dev = Fake::new(None);
        let start = dev.clock.get();
        let deadline = start + 100 * MS;
        assert_eq!(
            reset(&dev, || dev.now(), deadline),
            Err(VirtioError::TimedOut)
        );
        assert_eq!(dev.writes.get(), 1);
        // Bounded by the deadline: about one read per millisecond of the fake clock.
        assert!(dev.reads.get() <= 102, "{} reads", dev.reads.get());
        assert!(dev.clock.get() >= deadline);
    }

    #[test]
    fn reset_reads_once_even_past_the_deadline() {
        let dev = Fake::new(Some(1));
        assert_eq!(reset(&dev, || dev.now(), 0), Ok(()));
        let dev = Fake::new(None);
        assert_eq!(reset(&dev, || dev.now(), 0), Err(VirtioError::TimedOut));
        assert_eq!((dev.writes.get(), dev.reads.get()), (1, 1));
    }
}
