//! I/O port objects (`ioport_create`, `ioport_read`, `ioport_write`): a range of x86 I/O ports
//! a driver may read and write, and nobody else.
//!
//! At most one live object holds a port ([`CLAIMED`], `Busy`); the ports the kernel owns are
//! refused whoever asks (`AccessDenied`). Every range check is done in `u64`, never in `u16`:
//! kernel builds have no overflow checks, and a range that wrapped past 0xFFFF would slip
//! past the reserved list (pre-flight F22).

use alloc::sync::Arc;
use core::fmt;
use core::ops::Range;

use sumi_abi::Error;
use x86_64::instructions::port::Port;

use super::job::{Charge, ChargeKind, Job};
use crate::sync::IrqSpinLock;

/// What an [`IoPorts`] is charged: itself in its `Arc`.
pub const IOPORTS_BYTES: u64 = (size_of::<IoPorts>() + 2 * size_of::<usize>()) as u64;

/// How many I/O ports there are.
const PORTS: u64 = 0x1_0000;

/// The ports the kernel owns (half-open ranges): the PICs, the PIT, QEMU's debug-exit device,
/// COM1 and PCI configuration (reached only through the kernel).
const RESERVED: [Range<u64>; 6] = [
    0x20..0x22,
    0xA0..0xA2,
    0x40..0x44,
    0xF4..0xF8,
    0x3F8..0x400,
    0xCF8..0xD00,
];

/// One bit per port: held by a live [`IoPorts`]. A leaf lock (never taken in interrupt
/// context, but an `IrqSpinLock` like every short kernel lock), held for a word-at-a-time
/// pass over a range ([`words`]).
static CLAIMED: IrqSpinLock<[u64; (PORTS / 64) as usize]> =
    IrqSpinLock::new([0; (PORTS / 64) as usize]);

/// The ports `base .. base + count`, held for the object's lifetime.
pub struct IoPorts {
    base: u16,
    count: u16,
    /// [`IOPORTS_BYTES`], to the job of the process that created it.
    _charge: Charge,
}

impl fmt::Debug for IoPorts {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.debug_struct("IoPorts")
            .field("base", &self.base)
            .field("count", &self.count)
            .finish_non_exhaustive()
    }
}

impl IoPorts {
    /// The ports `base .. base + count`, charged to `job`: `Invalid` if `count` is 0 or the
    /// range passes 0xFFFF, `AccessDenied` if it overlaps a port the kernel owns, `Busy` if it
    /// overlaps a live object's, `NoMemory` if `job` has no room.
    pub fn new(job: &Arc<Job>, base: u64, count: u64) -> Result<Arc<IoPorts>, Error> {
        if count == 0 || base >= PORTS || count > PORTS - base {
            return Err(Error::Invalid);
        }
        let range = base..base + count;
        if RESERVED
            .iter()
            .any(|r| r.start < range.end && range.start < r.end)
        {
            return Err(Error::AccessDenied);
        }
        let charge = Job::charge(job, ChargeKind::KernelBytes, IOPORTS_BYTES)?;
        {
            let mut claimed = CLAIMED.lock();
            if words(&range).any(|(w, mask)| claimed[w] & mask != 0) {
                return Err(Error::Busy);
            }
            for (w, mask) in words(&range) {
                claimed[w] |= mask;
            }
        }
        // Checked above: both fit 16 bits (`count` ≤ 0x10000 - `base`, and a count of 0x10000
        // would have covered a reserved port).
        Ok(Arc::new(IoPorts {
            base: base as u16,
            count: count as u16,
            _charge: charge,
        }))
    }

    /// Whether `port .. port + width` (width 1, 2 or 4) lies inside the range; `Invalid` if
    /// not, or for another width.
    fn check(&self, port: u64, width: u64) -> Result<u16, Error> {
        if !matches!(width, 1 | 2 | 4) {
            return Err(Error::Invalid);
        }
        let base = u64::from(self.base);
        let end = base + u64::from(self.count);
        if port < base || port.checked_add(width).is_none_or(|e| e > end) {
            return Err(Error::Invalid);
        }
        // Inside the range, so below 0x10000.
        Ok(port as u16)
    }

    /// Reads `width` bytes (1, 2 or 4) from `port`.
    pub fn read(&self, port: u64, width: u64) -> Result<u32, Error> {
        let port = self.check(port, width)?;
        // SAFETY: the port lies in this object's range, which no other object holds and which
        // overlaps no port the kernel owns: reading it affects only the device its holder
        // drives.
        Ok(unsafe {
            match width {
                1 => u32::from(Port::<u8>::new(port).read()),
                2 => u32::from(Port::<u16>::new(port).read()),
                _ => Port::<u32>::new(port).read(),
            }
        })
    }

    /// Writes the low `width` bytes (1, 2 or 4) of `value` to `port`; `Invalid` if `value`
    /// does not fit them.
    pub fn write(&self, port: u64, width: u64, value: u64) -> Result<(), Error> {
        let port = self.check(port, width)?;
        if value >> (8 * width) != 0 {
            return Err(Error::Invalid);
        }
        // SAFETY: as in `read`; the value fits the width, checked above.
        unsafe {
            match width {
                1 => Port::<u8>::new(port).write(value as u8),
                2 => Port::<u16>::new(port).write(value as u16),
                _ => Port::<u32>::new(port).write(value as u32),
            }
        }
        Ok(())
    }
}

impl Drop for IoPorts {
    fn drop(&mut self) {
        let base = u64::from(self.base);
        let range = base..base + u64::from(self.count);
        let mut claimed = CLAIMED.lock();
        for (w, mask) in words(&range) {
            claimed[w] &= !mask;
        }
    }
}

/// The words of [`CLAIMED`] that `range` (non-empty, within the ports) touches, each with the
/// mask of its bits in the range: a whole range is tested or set a word at a time, at most
/// 1025 steps with interrupts off, not one per port.
fn words(range: &Range<u64>) -> impl Iterator<Item = (usize, u64)> {
    let (start, end) = (range.start, range.end);
    (start / 64..end.div_ceil(64)).map(move |w| {
        let lo = start.max(w * 64) - w * 64;
        let hi = end.min(w * 64 + 64) - w * 64;
        // Bits lo..hi of the word, 0 <= lo < hi <= 64.
        let mask = (u64::MAX >> (64 - (hi - lo))) << lo;
        (w as usize, mask)
    })
}

#[cfg(feature = "ktest")]
mod tests {
    use alloc::vec::Vec;

    use sumi_abi::JobLimits;

    use super::*;
    use crate::ktest::ktest;
    use crate::object::wait::tests::job;

    ktest!(ioport_ranges, {
        let job = job();
        // Wrapping ranges are refused before they can reach the reserved list.
        assert_eq!(IoPorts::new(&job, 0xFFFF, 2).err(), Some(Error::Invalid));
        assert_eq!(IoPorts::new(&job, 0x1_03F8, 1).err(), Some(Error::Invalid));
        assert_eq!(
            IoPorts::new(&job, 0x60, u64::MAX).err(),
            Some(Error::Invalid)
        );
        assert_eq!(
            IoPorts::new(&job, 0, PORTS).err(),
            Some(Error::AccessDenied)
        );
        assert_eq!(
            IoPorts::new(&job, 0xCFF, 1).err(),
            Some(Error::AccessDenied)
        );
        assert_eq!(IoPorts::new(&job, 0xD00, 1).map(|_| ()), Ok(()));
        let top = IoPorts::new(&job, 0xFFFC, 4).expect("the last ports");
        assert_eq!(top.check(0xFFFC, 4), Ok(0xFFFC));
        assert_eq!(top.check(0xFFFE, 4), Err(Error::Invalid));
        assert_eq!(top.check(u64::MAX, 1), Err(Error::Invalid));
        assert_eq!(top.write(0xFFFC, 1, 0x100), Err(Error::Invalid));
        assert_eq!(IoPorts::new(&job, 0xFFFF, 1).err(), Some(Error::Busy));
        drop(top);
        assert_eq!(IoPorts::new(&job, 0xFFFF, 1).map(|_| ()), Ok(()));
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(ioport_claims_by_word, {
        // The masks: within a word, across words, whole words, the last port.
        let masks = |start: u64, end: u64| words(&(start..end)).collect::<Vec<_>>();
        assert_eq!(masks(0x60, 0x61), [(1, 1 << 32)]);
        assert_eq!(masks(0x3E, 0x42), [(0, 0b11 << 62), (1, 0b11)]);
        assert_eq!(masks(0x40, 0xC0), [(1, u64::MAX), (2, u64::MAX)]);
        assert_eq!(masks(0xFFFF, 0x1_0000), [(1023, 1 << 63)]);
        assert_eq!(masks(0, 64), [(0, u64::MAX)]);
        // A wide range claims every port in it, and frees them all again.
        let job = job();
        let wide = IoPorts::new(&job, 0x1000, 0xF000).expect("free ports");
        for (base, count) in [(0x1000, 1), (0x8001, 1), (0xFFFF, 1), (0xFF0, 0x20)] {
            assert_eq!(IoPorts::new(&job, base, count).err(), Some(Error::Busy));
        }
        let below = IoPorts::new(&job, 0xFC0, 0x40).expect("just below");
        drop((wide, below));
        let again = IoPorts::new(&job, 0xD00, 0xF300).expect("all free again");
        drop(again);
        assert_eq!(job.usage(), JobLimits::default());
    });
}
