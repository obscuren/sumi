//! The framebuffer object (design spec §6.2 point 3, invariant B12): how a display manager
//! claims the screen, and how the kernel takes it back.
//!
//! When the bootloader gave the kernel a usable framebuffer (`klog` keeps it, B8), there is one
//! static [`Framebuffer`]. Init gets it in its bootstrap (`framebuffer`, with
//! `FRAMEBUFFER_RIGHTS`) and passes it only to direct children granted `framebuffer` (the
//! display manager). With `WRITE` on it, `framebuffer_claim` claims the screen
//! ([`Framebuffer::claim`], an explicit call rather than a claim on first map: a second display
//! manager is refused at one call that can fail, `Busy`, and mapping stays a plain memory-object
//! operation). The claim makes a memory object over the framebuffer's pages (`memory`'s
//! framebuffer kind: no frames, never executable or pinned, mapped with the memory type of the
//! kernel's own mapping) and hands the screen over (`klog::hand_over_screen`): the kernel draws
//! no more log lines on it, though they still go to serial and the log ring, and its own
//! mapping stays (B8).
//!
//! At most one claim lives at a time ([`Framebuffer::claimed`]). It ends when the claimed object
//! dies: its last handle closed and its last mapping gone, so a mapping still live in another
//! thread of a dead display manager does not hand the screen back early (Review Focus 2). Its
//! [`Claim`] goes with it, and that ends the claim ([`release`]): the kernel takes the screen
//! back (`klog::take_screen_back`: a fresh console over its own mapping, and the warning that the
//! display manager ended), and only then is the claim free for the next display manager, so the
//! kernel never draws over one. The claim is a value, made once by a claim that won the screen
//! and moved into the object, so it ends exactly once on every path: when the object dies, or,
//! if the object was never made (no room in the job) or was dropped by its charging scope (an
//! overrun), when the claim is dropped with it.
//!
//! Taking the screen back paints the whole screen, which is the screen's size of work, so it
//! runs only with interrupts on (L7), and [`release`] asserts it. Every path that can drop the
//! claimed object's last reference has them on: the object has no `DUPLICATE` or `TRANSFER`,
//! so only its process's handle table, its process's address space and the claim call itself
//! ever hold it, and a process is torn down only with interrupts on (`Process::release` and
//! `drop` assert it).

use alloc::sync::Arc;
#[cfg(feature = "ktest")]
use core::sync::atomic::AtomicU64;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::arch::interrupts;
use crate::arch::vm::{PhysAddr, VirtAddr};
use sumi_abi::{Error, FramebufferInfo};

#[cfg(target_arch = "x86_64")]
use crate::boot;
use crate::klog::{self, kwarn};
use crate::mm::vmm::{self, CacheType};
use crate::object::job::Job;
use crate::object::memory::MemoryObject;

const PAGE_SIZE: u64 = 4096;

/// The framebuffer: its pages, their memory type in the kernel's own mapping, the screen's
/// geometry and pixel format, and whether a claim of it lives.
pub struct Framebuffer {
    /// Its first page (the framebuffer starts on a page boundary).
    base: PhysAddr,
    /// Its pages: `info.size` bytes rounded up.
    pages: u64,
    /// The memory type of the kernel's mapping of every one of its pages.
    cache: CacheType,
    info: FramebufferInfo,
    /// Set by a claim that made its object, cleared once that object died and the kernel took
    /// the screen back ([`release`]).
    claimed: AtomicBool,
}

impl core::fmt::Debug for Framebuffer {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        f.debug_struct("Framebuffer")
            .field("width", &self.info.width)
            .field("height", &self.info.height)
            .finish_non_exhaustive()
    }
}

/// The framebuffer, made on first use (once the kernel address space exists).
static FRAMEBUFFER: spin::Once<Option<Framebuffer>> = spin::Once::new();

/// The framebuffer object, if the kernel kept a usable framebuffer (`klog`, B8); `None`
/// otherwise, and then init's bootstrap has no `framebuffer`.
pub fn framebuffer() -> Option<&'static Framebuffer> {
    FRAMEBUFFER.call_once(make).as_ref()
}

/// The framebuffer object for the framebuffer `klog` kept, if any. `None` too (with a warning)
/// if it does not start on a page boundary, or if the kernel's own mapping of its pages does
/// not give them all one memory type: no display manager could then share that mapping's type.
fn make() -> Option<Framebuffer> {
    let kept = klog::kept_framebuffer()?;
    if !kept.phys.is_multiple_of(PAGE_SIZE) {
        kwarn!(tag: "fb", "framebuffer at {:#x} is not page aligned; no display manager can claim it", kept.phys);
        return None;
    }
    let pages = kept.size.div_ceil(PAGE_SIZE);
    #[cfg(target_arch = "aarch64")]
    let regions = core::iter::once(crate::arch::display::linear_region());
    #[cfg(target_arch = "x86_64")]
    let regions = boot::memory_map()
        .iter()
        .filter(|e| e.kind == boot::memmap::FRAMEBUFFER)
        .map(|e| (e.base, e.length));
    if !whole_pages_inside(kept.phys, pages, regions) {
        kwarn!(tag: "fb", "the framebuffer's last page reaches past the firmware's framebuffer memory; no display manager can claim it");
        return None;
    }
    let page = |i: u64| VirtAddr::new(kept.address as u64 + i * PAGE_SIZE);
    let cache = vmm::kernel_cache_type(page(0))?;
    if (1..pages).any(|i| vmm::kernel_cache_type(page(i)) != Some(cache)) {
        kwarn!(tag: "fb", "the kernel maps the framebuffer with mixed memory types; no display manager can claim it");
        return None;
    }
    Some(Framebuffer {
        base: PhysAddr::new(kept.phys),
        pages,
        cache,
        info: FramebufferInfo {
            width: u32::try_from(kept.width).ok()?,
            height: u32::try_from(kept.height).ok()?,
            stride: u32::try_from(kept.stride).ok()?,
            red_shift: kept.format.red_shift,
            green_shift: kept.format.green_shift,
            blue_shift: kept.format.blue_shift,
            reserved: 0,
            size: kept.size,
        },
        claimed: AtomicBool::new(false),
    })
}

/// Whether the `pages` whole pages from `base` lie inside one of `regions` (each a base and a
/// length): the framebuffer memory the firmware reports (Limine's memory map, type
/// `FRAMEBUFFER`). A claim maps whole pages, so when the screen's bytes end inside a page, the
/// rest of that page must be framebuffer memory too, never RAM or another device's registers.
fn whole_pages_inside(
    base: u64,
    pages: u64,
    mut regions: impl Iterator<Item = (u64, u64)>,
) -> bool {
    let Some(end) = pages
        .checked_mul(PAGE_SIZE)
        .and_then(|len| base.checked_add(len))
    else {
        return false;
    };
    regions.any(|(start, len)| start <= base && start.checked_add(len).is_some_and(|e| end <= e))
}

/// The claim of the screen: made only by [`Framebuffer::claim`] once it won the screen, and
/// moved into the claimed memory object (`memory`'s framebuffer kind). Dropping it ends the
/// claim ([`release`]), so the claim ends exactly once, whichever way the object goes (see the
/// module docs).
pub struct Claim(&'static Framebuffer);

impl Drop for Claim {
    fn drop(&mut self) {
        release(self.0);
    }
}

impl Framebuffer {
    /// Claims the screen for `job`'s process: a memory object over the framebuffer's pages, its
    /// record charged to `job`, and the screen's description. The kernel stops drawing on the
    /// screen (`klog::hand_over_screen`) until the object dies ([`release`]). `Busy` while an
    /// earlier claim's object lives (or the kernel is still taking the screen back from it);
    /// `NoMemory` if `job` has no room, and then nothing is claimed.
    pub fn claim(
        &'static self,
        job: &Arc<Job>,
    ) -> Result<(Arc<MemoryObject>, FramebufferInfo), Error> {
        // Acquire pairs with `release`'s Release store: the last take-back is done before a
        // new claim hands the screen over again.
        if self
            .claimed
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return Err(Error::Busy);
        }
        // On an error the claim has already ended: dropped unused, or with an object its
        // charging scope dropped. Nothing here gives it back a second time.
        let object =
            MemoryObject::create_framebuffer(job, self.base, self.pages, self.cache, Claim(self))?;
        klog::hand_over_screen();
        Ok((object, self.info))
    }

    /// Whether a claim lives (or the kernel is still taking the screen back from one).
    #[cfg(feature = "ktest")]
    pub fn is_claimed(&self) -> bool {
        self.claimed.load(Ordering::SeqCst)
    }

    /// The screen's description, as a claim returns it.
    #[cfg(feature = "ktest")]
    pub fn info(&self) -> FramebufferInfo {
        self.info
    }
}

/// How many claims have ended since boot (ktest builds).
#[cfg(feature = "ktest")]
static RELEASES: AtomicU64 = AtomicU64::new(0);

/// How many claims of the screen have ended since boot (ktest builds): one per claim that
/// won the screen, whichever way it ended.
#[cfg(feature = "ktest")]
pub fn releases() -> u64 {
    RELEASES.load(Ordering::SeqCst)
}

/// Ends `fb`'s claim ([`Claim`]'s `Drop`): the kernel takes the screen back if it was handed
/// over, then the claim is free. Taking it back paints the whole screen, so interrupts must be
/// on (L7): asserted, which every path that ends a claim meets (see the module docs). Called
/// with no spinning lock held (no memory object's last reference is dropped under one).
fn release(fb: &Framebuffer) {
    assert!(
        interrupts::are_enabled(),
        "framebuffer: the screen taken back with interrupts off"
    );
    klog::take_screen_back();
    #[cfg(feature = "ktest")]
    RELEASES.fetch_add(1, Ordering::SeqCst);
    // Release: the take-back above is done before a new claim can see the claim free.
    fb.claimed.store(false, Ordering::Release);
}

#[cfg(feature = "ktest")]
mod tests {
    use sumi_abi::JobLimits;

    use super::*;
    use crate::ktest::ktest;
    use crate::mm::vmm::{Access, AddressSpace, MapError};

    /// The kernel's warning when it takes the screen back, as `klog::capture` shows it.
    const TAKEN_BACK: &str = "fb display manager ended; the kernel draws the log again";

    ktest!(framebuffer_takeback_waits_for_last_mapping, {
        // Review Focus 2: a display manager dies while a mapping of the framebuffer is still
        // live (in another of its threads, here a test address space). The screen stays
        // claimed until the claimed object dies with that mapping, not when its handle goes.
        let fb = framebuffer().expect("the framebuffer object");
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).expect("a job");
        let releases = super::releases();
        let (object, info) = fb.claim(&job).expect("the screen is free");
        assert!(object.is_framebuffer() && object.is_physical());
        assert_eq!(object.size(), info.size.next_multiple_of(PAGE_SIZE));
        assert!(info.width <= info.stride);
        assert_eq!(
            info.size,
            u64::from(info.stride) * u64::from(info.height) * 4
        );
        assert!(klog::screen_handed_over());
        assert_eq!(fb.claim(&job).err(), Some(Error::Busy));
        // Mapped with the memory type of the kernel's own mapping, page by page; never
        // executable.
        let kept = klog::kept_framebuffer().expect("a kept framebuffer");
        let mut space = AddressSpace::new_user(&job).expect("a PML4 frame");
        let at = VirtAddr::new(0x1000_0000);
        space
            .map_object(at, &object, Access::ReadWrite)
            .expect("mapped");
        for i in [0, object.page_count() / 2, object.page_count() - 1] {
            let page = at + i * PAGE_SIZE;
            let (phys, _) = space.translate(page).expect("mapped");
            assert_eq!(phys.as_u64(), kept.phys + i * PAGE_SIZE);
            let kernel = vmm::kernel_cache_type(VirtAddr::new(kept.address as u64 + i * PAGE_SIZE));
            assert_eq!(space.cache_type(page), kernel, "page {i}");
            assert_eq!(space.cache_type(page), Some(fb.cache));
        }
        let mut other = AddressSpace::new_user(&job).expect("a PML4 frame");
        assert_eq!(
            other.map_object(at, &object, Access::ReadExecute),
            Err(MapError::WriteExecute)
        );
        let mut word = [0u8; 4];
        assert_eq!(object.read(0, &mut word), Err(Error::Invalid));
        assert_eq!(object.pin().err(), Some(Error::Invalid));
        drop(other);
        // The handle goes; the mapping keeps the screen claimed.
        drop(object);
        assert!(fb.is_claimed() && klog::screen_handed_over());
        assert_eq!(fb.claim(&job).err(), Some(Error::Busy));
        // The mapping goes: the object dies, and the kernel takes the screen back.
        let log = klog::capture(|| drop(space));
        assert!(log.lines().any(|l| l == TAKEN_BACK), "captured log:\n{log}");
        assert!(!fb.is_claimed() && !klog::screen_handed_over());
        // And the next claim gets it.
        let (again, _) = fb.claim(&job).expect("free again");
        let log = klog::capture(|| drop(again));
        assert!(log.lines().any(|l| l == TAKEN_BACK), "captured log:\n{log}");
        assert!(!fb.is_claimed());
        // Two claims won the screen; each ended once.
        assert_eq!(super::releases() - releases, 2);
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(framebuffer_claim_without_room_ends_once, {
        // A claim whose object cannot be made (no room in the job) ends its claim exactly
        // once, with the claim value dropped unused, and hands nothing over: the screen is free
        // again at once, and stays the kernel's.
        let fb = framebuffer().expect("the framebuffer object");
        let limits = JobLimits {
            kernel_bytes: crate::object::job::KERNEL_BYTES_MIN,
            ..JobLimits::UNLIMITED
        };
        let job = Job::new_child(&Job::root(), limits, false).expect("a job");
        let room = crate::object::job::KERNEL_BYTES_MIN - job.usage().kernel_bytes;
        job.heap_reserve(room).expect("the job's room");
        let (releases, hand_overs) = (super::releases(), klog::hand_overs());
        assert_eq!(fb.claim(&job).err(), Some(Error::NoMemory));
        assert_eq!(super::releases() - releases, 1);
        assert_eq!(klog::hand_overs(), hand_overs);
        assert!(!fb.is_claimed() && !klog::screen_handed_over());
        job.heap_release(room);
        // The next claim gets the screen, and ends once too.
        let (object, _) = fb.claim(&job).expect("free again");
        let log = klog::capture(|| drop(object));
        assert!(log.lines().any(|l| l == TAKEN_BACK), "captured log:\n{log}");
        assert_eq!(super::releases() - releases, 2);
        assert!(!fb.is_claimed());
    });

    ktest!(should_panic(expected = "framebuffer: the screen taken back with interrupts off") framebuffer_takeback_with_interrupts_off, {
        // L7: taking the screen back paints the whole screen, so a claimed object whose last
        // reference went with interrupts off would be a long stretch with them off. No path
        // does that today; the assert keeps it so.
        let fb = framebuffer().expect("the framebuffer object");
        let (object, _) = fb.claim(&Job::root()).expect("the screen is free");
        interrupts::disable();
        drop(object);
    });

    ktest!(framebuffer_pages_inside_firmware_region, {
        // A claim maps whole pages: the last one must lie inside the firmware's framebuffer
        // memory, or no object is made (M6).
        let mb = 1 << 20;
        let pages = 10;
        let end = mb + pages * PAGE_SIZE;
        assert!(whole_pages_inside(
            mb,
            pages,
            [(mb, pages * PAGE_SIZE)].into_iter()
        ));
        assert!(whole_pages_inside(
            mb,
            pages,
            [(0, 1), (mb - PAGE_SIZE, 2 * end)].into_iter()
        ));
        // The last page reaches a byte past the region.
        assert!(!whole_pages_inside(
            mb,
            pages,
            [(mb, pages * PAGE_SIZE - 1)].into_iter()
        ));
        // The region starts after the framebuffer, or there is none.
        assert!(!whole_pages_inside(
            mb,
            pages,
            [(mb + 1, 2 * end)].into_iter()
        ));
        assert!(!whole_pages_inside(mb, pages, core::iter::empty()));
        // Two regions that only cover it together are not one region.
        assert!(!whole_pages_inside(
            mb,
            pages,
            [(mb, 5 * PAGE_SIZE), (mb + 5 * PAGE_SIZE, 5 * PAGE_SIZE)].into_iter()
        ));
        // Lengths that overflow cover nothing.
        assert!(!whole_pages_inside(
            u64::MAX - PAGE_SIZE,
            2,
            [(0, u64::MAX)].into_iter()
        ));
        assert!(!whole_pages_inside(mb, pages, [(mb, u64::MAX)].into_iter()));
        // The screen this boot kept passes: its pages are framebuffer memory.
        let kept = klog::kept_framebuffer().expect("a kept framebuffer");
        #[cfg(target_arch = "aarch64")]
        let regions = core::iter::once(crate::arch::display::linear_region());
        #[cfg(target_arch = "x86_64")]
        let regions = boot::memory_map()
            .iter()
            .filter(|e| e.kind == boot::memmap::FRAMEBUFFER)
            .map(|e| (e.base, e.length));
        assert!(whole_pages_inside(
            kept.phys,
            kept.size.div_ceil(PAGE_SIZE),
            regions
        ));
    });
}
