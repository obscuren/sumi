//! The split virtqueue (virtio 1.x §2.6), its three parts in one page:
//!
//! - the descriptor table at offset 0: `size` entries of `{ addr: u64, len: u32, flags: u16,
//!   next: u16 }`;
//! - the available ring right after it: `{ flags: u16, idx: u16, ring: [u16; size],
//!   used_event: u16 }`;
//! - the used ring after that, 4-aligned: `{ flags: u16, idx: u16, ring: [{ id: u32, len: u32
//!   }; size], avail_event: u16 }`.
//!
//! The device reads the first two and writes the third, by DMA, while the driver runs; every
//! access to the page is volatile. The free list and each chain's length are kept outside the
//! page, so nothing the device writes can make the driver index out of bounds or lose a
//! descriptor: a used entry naming anything but the head of a chain in flight is skipped.
//! Notification suppression and event indices are not used (all flags stay 0).

use core::marker::PhantomData;
use core::sync::atomic::{Ordering, fence};

/// The page the queue lives in.
pub const PAGE: usize = 4096;
/// The largest queue that fits one page (26 × 128 + 14 bytes ≤ 4096; 256 does not).
pub const MAX_SIZE: u16 = 128;

/// Descriptor flags: the chain continues at `next`; the device writes this buffer.
const NEXT: u16 = 1;
const WRITE: u16 = 2;

/// The size of a descriptor, and of a used ring element.
const DESC_LEN: usize = 16;
const USED_ELEM_LEN: usize = 8;

/// One buffer of a chain: `len` bytes at physical address `addr`, which the device reads
/// (`write: false`) or writes (`write: true`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Buf {
    pub addr: u64,
    pub len: u32,
    pub write: bool,
}

/// A device returned an invalid head or advanced past the entire ring.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidUsed;

pub type Used = (u16, u32);

/// A split virtqueue over one page of memory that the device reaches at `phys`.
///
/// Its lifetime is the page's borrow: the page must stay mapped (and pinned) while the device
/// can use the queue, which is the driver's to ensure (reset the device before letting go).
pub struct SplitQueue<'a> {
    /// The page, through which every access goes (volatile).
    page: *mut u8,
    phys: u64,
    /// A power of two, 1..=MAX_SIZE.
    size: u16,
    /// The available ring's and the used ring's offsets in the page.
    avail: usize,
    used: usize,
    /// The free list's first descriptor and its length.
    free_head: u16,
    num_free: u16,
    /// A free descriptor's successor in the free list, or a chained descriptor's successor in
    /// its chain. Every value is below `size`.
    next: [u16; MAX_SIZE as usize],
    /// For the head of a chain in flight, the chain's length; 0 for every other descriptor.
    chain_len: [u16; MAX_SIZE as usize],
    /// The available index the next `publish` writes.
    avail_idx: u16,
    /// The used index up to which entries have been taken.
    last_used: u16,
    _mem: PhantomData<&'a mut [u8; PAGE]>,
}

impl<'a> SplitQueue<'a> {
    /// Lays out a queue of `size` entries in `mem`, which the device sees at physical address
    /// `phys`, and zeroes the page. `size` is rounded down to a power of two (split queues need
    /// one) and capped at [`MAX_SIZE`], 0 counting as 1; [`size`](Self::size) gives the result,
    /// which the driver writes to `queue_size`.
    ///
    /// # Panics
    ///
    /// If `mem` is not 16-byte aligned (a mapped page always is): the rings need it.
    pub fn new(size: u16, mem: &'a mut [u8; PAGE], phys: u64) -> SplitQueue<'a> {
        assert!(
            mem.as_ptr().addr().is_multiple_of(16),
            "a virtqueue page must be 16-byte aligned"
        );
        let size = size.clamp(1, MAX_SIZE);
        // The largest power of two not above it.
        let size = 1 << (15 - size.leading_zeros());
        mem.fill(0);
        let avail = DESC_LEN * usize::from(size);
        let used = (avail + 6 + 2 * usize::from(size)).next_multiple_of(4);
        let mut next = [0; MAX_SIZE as usize];
        for (d, link) in next.iter_mut().enumerate().take(usize::from(size)) {
            // The last one's link is 0, a valid index never followed (the list is empty then).
            *link = ((d + 1) % usize::from(size)) as u16;
        }
        SplitQueue {
            page: mem.as_mut_ptr(),
            phys,
            size,
            avail,
            used,
            free_head: 0,
            num_free: size,
            next,
            chain_len: [0; MAX_SIZE as usize],
            avail_idx: 0,
            last_used: 0,
            _mem: PhantomData,
        }
    }

    /// Lays the queue out afresh in its own page, as [`new`](Self::new) did with the same size
    /// and physical address: the page zeroed, every descriptor free, both indices 0. For a
    /// driver that reset its device (which forgets the queue) and sets it up again for a new
    /// client: every chain in flight is forgotten, so call it only once the device can no
    /// longer touch the page's old contents (after the reset, before `queue_enable`).
    pub fn reset(&mut self) {
        let size = usize::from(self.size);
        // SAFETY: `page` is the page this queue borrows mutably for 'a (see `new`).
        unsafe { core::ptr::write_bytes(self.page, 0, PAGE) };
        for (d, link) in self.next.iter_mut().enumerate().take(size) {
            *link = ((d + 1) % size) as u16;
        }
        self.chain_len = [0; MAX_SIZE as usize];
        self.free_head = 0;
        self.num_free = self.size;
        self.avail_idx = 0;
        self.last_used = 0;
    }

    /// The number of entries (a power of two, 1..=[`MAX_SIZE`]).
    pub fn size(&self) -> u16 {
        self.size
    }

    /// Writes `chain` into free descriptors, linked in order, and puts its head in the next
    /// slot of the available ring; the device sees it after [`publish`](Self::publish). Returns
    /// the head, which [`take_used`](Self::take_used) reports when the device is done, or `None`
    /// (changing nothing) if the chain is empty or longer than the free descriptors.
    pub fn add(&mut self, chain: &[Buf]) -> Option<u16> {
        let n = chain.len();
        if n == 0 || n > usize::from(self.num_free) {
            return None;
        }
        let head = self.free_head;
        let mut d = head;
        for (i, buf) in chain.iter().enumerate() {
            let last = i + 1 == n;
            let link = self.next[usize::from(d)];
            let flags = if buf.write { WRITE } else { 0 } | if last { 0 } else { NEXT };
            let at = DESC_LEN * usize::from(d);
            self.write(at, buf.addr);
            self.write(at + 8, buf.len);
            self.write(at + 12, flags);
            self.write(at + 14, if last { 0 } else { link });
            if last {
                self.free_head = link;
            } else {
                d = link;
            }
        }
        // n <= num_free <= MAX_SIZE.
        self.num_free -= n as u16;
        self.chain_len[usize::from(head)] = n as u16;
        let slot = usize::from(self.avail_idx & (self.size - 1));
        self.write(self.avail + 4 + 2 * slot, head);
        self.avail_idx = self.avail_idx.wrapping_add(1);
        Some(head)
    }

    /// Makes every chain added so far visible to the device: writes the available index. The
    /// release fence orders the descriptor and ring writes before it (on x86 a compiler
    /// barrier: stores are not reordered with other stores). The driver notifies the device
    /// after this.
    pub fn publish(&mut self) {
        fence(Ordering::Release);
        self.write(self.avail + 2, self.avail_idx);
    }

    /// The next chain the device has finished: its head and the number of bytes the device
    /// wrote into it. Its descriptors go back on the free list. A used entry that does not
    /// name the head of a chain in flight (out of range, not a head, already taken) is skipped;
    /// at most `size` entries are looked at per call, so a device that runs its index far ahead
    /// cannot keep the caller here.
    pub fn take_used(&mut self) -> Option<(u16, u32)> {
        for _ in 0..self.size {
            if let Ok(entry) = self.next_used(false) {
                return entry;
            }
        }
        None
    }

    /// Consume exactly one entry. A driver relying on fences must stop
    /// using the queue on error, before any descriptor head can be reused.
    pub fn take_used_checked(&mut self) -> Result<Option<Used>, InvalidUsed> {
        self.next_used(true)
    }

    fn next_used(&mut self, strict: bool) -> Result<Option<Used>, InvalidUsed> {
        let used_idx: u16 = self.read(self.used + 2);
        if used_idx == self.last_used {
            return Ok(None);
        }
        if strict && used_idx.wrapping_sub(self.last_used) > self.size {
            return Err(InvalidUsed);
        }
        // The entry is read after the index that published it.
        fence(Ordering::Acquire);
        let slot = usize::from(self.last_used & (self.size - 1));
        let id: u32 = self.read(self.used + 4 + USED_ELEM_LEN * slot);
        let len: u32 = self.read(self.used + 8 + USED_ELEM_LEN * slot);
        self.last_used = self.last_used.wrapping_add(1);
        let head = u16::try_from(id).map_err(|_| InvalidUsed)?;
        if head >= self.size || self.chain_len[usize::from(head)] == 0 {
            return Err(InvalidUsed);
        }
        self.free(head);
        Ok(Some((head, len)))
    }

    /// Puts the chain starting at `head` (in flight) back on the free list.
    fn free(&mut self, head: u16) {
        let n = self.chain_len[usize::from(head)];
        self.chain_len[usize::from(head)] = 0;
        let mut tail = head;
        for _ in 1..n {
            tail = self.next[usize::from(tail)];
        }
        self.next[usize::from(tail)] = self.free_head;
        self.free_head = head;
        self.num_free += n;
    }

    /// The descriptor table's physical address (`queue_desc`).
    pub fn desc_phys(&self) -> u64 {
        self.phys
    }

    /// The available ring's physical address (`queue_driver`).
    pub fn avail_phys(&self) -> u64 {
        self.phys.wrapping_add(self.avail as u64)
    }

    /// The used ring's physical address (`queue_device`).
    pub fn used_phys(&self) -> u64 {
        self.phys.wrapping_add(self.used as u64)
    }

    /// Reads the `T` at offset `at` of the page.
    fn read<T: Copy>(&self, at: usize) -> T {
        debug_assert!(at + size_of::<T>() <= PAGE && at.is_multiple_of(size_of::<T>()));
        // SAFETY: `page` is the start of the 16-aligned page this queue borrows for 'a, and
        // every caller passes an offset from the layout: inside the page and a multiple of
        // `T`'s size (descriptors at 16 n, the available ring at an even offset, the used ring
        // at a multiple of 4), so aligned. Volatile because the device writes the page by DMA.
        unsafe { self.page.add(at).cast::<T>().read_volatile() }
    }

    /// Writes `value` at offset `at` of the page.
    fn write<T: Copy>(&mut self, at: usize, value: T) {
        debug_assert!(at + size_of::<T>() <= PAGE && at.is_multiple_of(size_of::<T>()));
        // SAFETY: as in `read`; the page is borrowed mutably for 'a.
        unsafe { self.page.add(at).cast::<T>().write_volatile(value) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::boxed::Box;
    use std::vec::Vec;

    /// A page, aligned as a mapped one is.
    #[repr(C, align(4096))]
    struct Page([u8; 4096]);

    fn page() -> Box<Page> {
        Box::new(Page([0xAA; 4096]))
    }

    const PHYS: u64 = 0x1234_5000;

    /// A device that sees the queue's page at the physical addresses the queue reports, and
    /// works through it as virtio says a device does.
    struct Device {
        last_avail: u16,
        used_idx: u16,
    }

    impl Device {
        fn new() -> Self {
            Device {
                last_avail: 0,
                used_idx: 0,
            }
        }

        fn at(q: &SplitQueue, phys: u64) -> *mut u8 {
            let off = usize::try_from(phys - PHYS).unwrap();
            assert!(off < 4096);
            // SAFETY: inside the queue's page (checked).
            unsafe { q.page.add(off) }
        }

        fn read<T: Copy>(q: &SplitQueue, phys: u64) -> T {
            assert_eq!(phys % size_of::<T>() as u64, 0, "misaligned");
            // SAFETY: inside the page through the queue's own pointer, aligned (the page is),
            // and the test is single-threaded.
            unsafe { Self::at(q, phys).cast::<T>().read_volatile() }
        }

        fn write<T: Copy>(q: &SplitQueue, phys: u64, value: T) {
            assert_eq!(phys % size_of::<T>() as u64, 0, "misaligned");
            // SAFETY: as in `read`.
            unsafe { Self::at(q, phys).cast::<T>().write_volatile(value) }
        }

        /// The next published chain: its head and its buffers.
        fn take_avail(&mut self, q: &SplitQueue) -> Option<(u16, Vec<Buf>)> {
            let n = u64::from(q.size());
            let idx: u16 = Self::read(q, q.avail_phys() + 2);
            if idx == self.last_avail {
                return None;
            }
            let slot = u64::from(self.last_avail) % n;
            self.last_avail = self.last_avail.wrapping_add(1);
            let head: u16 = Self::read(q, q.avail_phys() + 4 + 2 * slot);
            let mut bufs = Vec::new();
            let mut d = head;
            loop {
                assert!(u64::from(d) < n, "descriptor {d} out of range");
                assert!(bufs.len() < q.size().into(), "chain loops");
                let at = q.desc_phys() + 16 * u64::from(d);
                let flags: u16 = Self::read(q, at + 12);
                assert_eq!(flags & !(NEXT | WRITE), 0, "flags {flags:#x}");
                bufs.push(Buf {
                    addr: Self::read(q, at),
                    len: Self::read(q, at + 8),
                    write: flags & WRITE != 0,
                });
                if flags & NEXT == 0 {
                    return Some((head, bufs));
                }
                d = Self::read(q, at + 14);
            }
        }

        /// Puts `(id, len)` in the used ring and publishes it.
        fn complete(&mut self, q: &SplitQueue, id: u32, len: u32) {
            let slot = u64::from(self.used_idx) % u64::from(q.size());
            Self::write(q, q.used_phys() + 4 + 8 * slot, id);
            Self::write(q, q.used_phys() + 8 + 8 * slot, len);
            self.used_idx = self.used_idx.wrapping_add(1);
            Self::write(q, q.used_phys() + 2, self.used_idx);
        }
    }

    fn buf(addr: u64, len: u32, write: bool) -> Buf {
        Buf { addr, len, write }
    }

    #[test]
    fn layout_in_one_page() {
        let mut mem = page();
        let q = SplitQueue::new(64, &mut mem.0, PHYS);
        assert_eq!(q.size(), 64);
        assert_eq!(q.desc_phys(), PHYS);
        assert_eq!(q.avail_phys(), PHYS + 64 * 16);
        // The available ring is 6 + 2 × 64 bytes; the used ring is 4-aligned after it.
        assert_eq!(q.used_phys(), PHYS + 1160);
        // The whole page starts zeroed: no flags, both indices 0.
        assert!((0..4096).all(|i| Device::read::<u8>(&q, PHYS + i) == 0));

        let mut mem = page();
        let q = SplitQueue::new(128, &mut mem.0, PHYS);
        assert_eq!((q.avail_phys() - PHYS, q.used_phys() - PHYS), (2048, 2312));
        // The used ring's end (6 + 8 × 128 bytes) fits the page.
        assert!(q.used_phys() - PHYS + 6 + 8 * 128 <= 4096);
    }

    #[test]
    fn sizes_are_powers_of_two_up_to_128() {
        let cases = [
            (0, 1),
            (1, 1),
            (2, 2),
            (3, 2),
            (64, 64),
            (100, 64),
            (128, 128),
        ];
        for (asked, got) in cases.into_iter().chain([(256, 128), (u16::MAX, 128)]) {
            let mut mem = page();
            assert_eq!(
                SplitQueue::new(asked, &mut mem.0, PHYS).size(),
                got,
                "{asked}"
            );
        }
    }

    #[test]
    fn nothing_is_visible_before_publish() {
        let mut mem = page();
        let mut q = SplitQueue::new(8, &mut mem.0, PHYS);
        let mut dev = Device::new();
        let head = q.add(&[buf(0x1000, 512, false)]).unwrap();
        assert_eq!(dev.take_avail(&q), None);
        q.publish();
        assert_eq!(
            dev.take_avail(&q),
            Some((head, std::vec![buf(0x1000, 512, false)]))
        );
        assert_eq!(q.take_used(), None);
    }

    #[test]
    fn sixty_four_requests_out_of_order_and_reused() {
        let mut mem = page();
        let mut q = SplitQueue::new(64, &mut mem.0, PHYS);
        let mut dev = Device::new();
        for round in 0..3u64 {
            let mut heads = Vec::new();
            for i in 0..64u64 {
                let b = buf((round << 20) | (i << 9), 512, i % 2 == 0);
                heads.push((q.add(&[b]).expect("a free descriptor"), b));
            }
            assert_eq!(q.add(&[buf(0, 1, false)]), None, "the queue is full");
            q.publish();
            let mut seen = Vec::new();
            while let Some((head, bufs)) = dev.take_avail(&q) {
                let &(_, b) = heads.iter().find(|&&(h, _)| h == head).unwrap();
                assert_eq!(bufs, [b]);
                seen.push(head);
            }
            assert_eq!(seen.len(), 64);
            // Complete them out of order: odd positions first, then even ones backwards.
            let order: Vec<u16> = (0..64)
                .filter(|i| i % 2 == 1)
                .chain((0..64).filter(|i| i % 2 == 0).rev())
                .map(|i| seen[i])
                .collect();
            // Taken while the device completes more: they come in completion order.
            let mut taken = 0;
            for (n, &head) in order.iter().enumerate() {
                dev.complete(&q, head.into(), n as u32);
                if n % 3 == 0 {
                    assert_eq!(q.take_used(), Some((order[taken], taken as u32)));
                    taken += 1;
                }
            }
            let rest: Vec<(u16, u32)> = core::iter::from_fn(|| q.take_used()).collect();
            let expected: Vec<(u16, u32)> = order
                .iter()
                .enumerate()
                .skip(taken)
                .map(|(n, &h)| (h, n as u32))
                .collect();
            assert_eq!(rest, expected);
        }
    }

    /// `reset` forgets every chain in flight and starts over as a new queue would: the page
    /// zeroed, the indices 0, every descriptor free, and the device's next look finds nothing.
    #[test]
    fn reset_starts_over_as_new() {
        let mut mem = page();
        let mut q = SplitQueue::new(8, &mut mem.0, PHYS);
        let mut dev = Device::new();
        for i in 0..8u64 {
            q.add(&[buf(i << 12, 64, true)]).expect("a free descriptor");
        }
        q.publish();
        let (head, _) = dev.take_avail(&q).expect("published");
        dev.complete(&q, head.into(), 64);
        assert_eq!(q.add(&[buf(0, 1, false)]), None, "full before the reset");
        q.reset();
        assert_eq!(q.size(), 8);
        assert_eq!(q.take_used(), None, "the old used entry is gone");
        let mut fresh = Device::new();
        assert_eq!(fresh.take_avail(&q), None, "nothing published");
        let mut heads = Vec::new();
        for i in 0..8u64 {
            heads.push(q.add(&[buf(i << 12, 32, false)]).expect("all free again"));
        }
        assert_eq!(heads, (0..8).collect::<Vec<u16>>());
        q.publish();
        for &h in &heads {
            assert_eq!(fresh.take_avail(&q).map(|(head, _)| head), Some(h));
        }
        fresh.complete(&q, 5, 32);
        assert_eq!(q.take_used(), Some((5, 32)));
    }

    #[test]
    fn chains_take_several_descriptors() {
        let mut mem = page();
        let mut q = SplitQueue::new(64, &mut mem.0, PHYS);
        let mut dev = Device::new();
        // virtio-blk's shape: header (read), data (written by the device), status (written).
        let chain = |i: u64| {
            [
                buf(0x8000 + 16 * i, 16, false),
                buf(0x10_0000 + 4096 * i, 4096, true),
                buf(0x9000 + i, 1, true),
            ]
        };
        for round in 0..4 {
            let heads: Vec<u16> = (0..21).map(|i| q.add(&chain(i)).expect("room")).collect();
            assert_eq!(q.add(&chain(99)), None, "1 descriptor left, 3 needed");
            q.publish();
            for (i, &head) in heads.iter().enumerate() {
                assert_eq!(dev.take_avail(&q), Some((head, chain(i as u64).to_vec())));
            }
            for &head in heads.iter().rev() {
                dev.complete(&q, head.into(), 4097);
            }
            for &head in heads.iter().rev() {
                assert_eq!(q.take_used(), Some((head, 4097)), "round {round}");
            }
            assert_eq!(q.take_used(), None);
        }
        // All 64 free again: one chain of 64.
        let long: Vec<Buf> = (0..64).map(|i| buf(i << 12, 4096, true)).collect();
        let head = q.add(&long).unwrap();
        q.publish();
        assert_eq!(dev.take_avail(&q), Some((head, long.clone())));
        dev.complete(&q, head.into(), 0);
        assert_eq!(q.take_used(), Some((head, 0)));
    }

    #[test]
    fn chains_that_cannot_fit_are_refused() {
        let mut mem = page();
        let mut q = SplitQueue::new(4, &mut mem.0, PHYS);
        let mut dev = Device::new();
        assert_eq!(q.add(&[]), None, "an empty chain");
        assert_eq!(q.add(&[buf(0, 1, false); 5]), None, "longer than the queue");
        let a = q.add(&[buf(0, 1, false); 3]).unwrap();
        assert_eq!(q.add(&[buf(0, 1, false); 2]), None);
        let b = q.add(&[buf(0, 1, false)]).unwrap();
        assert_eq!(q.add(&[buf(0, 1, false)]), None);
        q.publish();
        assert_eq!(dev.take_avail(&q).map(|(h, v)| (h, v.len())), Some((a, 3)));
        assert_eq!(dev.take_avail(&q).map(|(h, v)| (h, v.len())), Some((b, 1)));
    }

    #[test]
    fn indices_wrap_past_65535() {
        let mut mem = page();
        let mut q = SplitQueue::new(8, &mut mem.0, PHYS);
        let mut dev = Device::new();
        let mut total = 0u32;
        for i in 0..70_000u32 {
            // 1 to 3 chains at a time, completed in reverse.
            let n = 1 + i % 3;
            let heads: Vec<u16> = (0..n)
                .map(|j| {
                    q.add(&[buf(u64::from(i), j, false), buf(0, 1, true)])
                        .unwrap()
                })
                .collect();
            q.publish();
            for &head in &heads {
                assert_eq!(dev.take_avail(&q).unwrap().0, head);
            }
            for &head in heads.iter().rev() {
                dev.complete(&q, head.into(), i);
            }
            for &head in heads.iter().rev() {
                assert_eq!(q.take_used(), Some((head, i)));
            }
            total += n;
        }
        assert!(total > 65_536 * 2);
        let avail_idx: u16 = Device::read(&q, q.avail_phys() + 2);
        let used_idx: u16 = Device::read(&q, q.used_phys() + 2);
        assert_eq!(avail_idx, total as u16);
        assert_eq!(used_idx, total as u16);
    }

    #[test]
    fn strict_consumer_reports_invalid_chains_and_overruns() {
        let mut mem = page();
        let mut q = SplitQueue::new(4, &mut mem.0, PHYS);
        let mut dev = Device::new();
        let head = q.add(&[buf(0, 4, false)]).unwrap();
        q.publish();
        assert_eq!(q.take_used_checked(), Ok(None));
        dev.complete(&q, head.into(), 0);
        dev.complete(&q, head.into(), 0);
        assert_eq!(q.take_used_checked(), Ok(Some((head, 0))));
        assert_eq!(q.take_used_checked(), Err(InvalidUsed));
        for _ in 0..5 {
            dev.complete(&q, head.into(), 0);
        }
        assert_eq!(q.take_used_checked(), Err(InvalidUsed));
    }

    #[test]
    fn bogus_used_entries_are_skipped() {
        let mut mem = page();
        let mut q = SplitQueue::new(8, &mut mem.0, PHYS);
        let mut dev = Device::new();
        let a = q.add(&[buf(0, 1, false), buf(0, 1, true)]).unwrap();
        let b = q.add(&[buf(0, 1, false)]).unwrap();
        q.publish();
        assert_eq!(dev.take_avail(&q).unwrap().1.len(), 2);
        // Out of range, a descriptor that is not a head, and one never handed out.
        let not_head = (0..8).find(|&d| d != a && d != b).unwrap();
        dev.complete(&q, 1000, 1);
        dev.complete(&q, u32::MAX, 1);
        dev.complete(&q, not_head.into(), 1);
        dev.complete(&q, 5, 1);
        dev.complete(&q, a.into(), 7);
        // Twice.
        dev.complete(&q, a.into(), 8);
        assert_eq!(q.take_used(), Some((a, 7)));
        assert_eq!(q.take_used(), None);
        dev.complete(&q, b.into(), 9);
        assert_eq!(q.take_used(), Some((b, 9)));
        // Nothing leaked: all 8 descriptors are free.
        assert!(q.add(&[buf(0, 1, false); 8]).is_some());
    }

    #[test]
    fn a_used_index_far_ahead_is_bounded() {
        let mut mem = page();
        let mut q = SplitQueue::new(8, &mut mem.0, PHYS);
        let a = q.add(&[buf(0, 1, false)]).unwrap();
        q.publish();
        // The device claims 40 000 completions, all of them zero entries (head 0).
        Device::write(&q, q.used_phys() + 2, 40_000u16);
        let mut taken = 0;
        for _ in 0..10_000 {
            if let Some((head, _)) = q.take_used() {
                assert_eq!(head, a);
                taken += 1;
            }
        }
        // Head 0 completes once; every other entry is refused, `size` at most per call.
        assert_eq!((a, taken), (0, 1));
    }
}
