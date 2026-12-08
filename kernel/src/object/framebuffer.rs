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
//! `Drop` calls [`release`]: the kernel takes the screen back (`klog::take_screen_back`: a fresh
//! console over its own mapping, and the warning that the display manager ended), and only then
//! is the claim free for the next display manager, so the kernel never draws over one.

use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};

use sumi_abi::{Error, FramebufferInfo};
use x86_64::{PhysAddr, VirtAddr};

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

impl Framebuffer {
    /// Claims the screen for `job`'s process: a memory object over the framebuffer's pages, its
    /// record charged to `job`, and the screen's description. The kernel stops drawing on the
    /// screen (`klog::hand_over_screen`) until the object dies ([`release`]). `Busy` while an
    /// earlier claim's object lives (or the kernel is still taking the screen back from it);
    /// `NoMemory` if `job` has no room, and then nothing is claimed.
    pub fn claim(&self, job: &Arc<Job>) -> Result<(Arc<MemoryObject>, FramebufferInfo), Error> {
        // Acquire pairs with `release`'s Release store: the last take-back is done before a
        // new claim hands the screen over again.
        if self
            .claimed
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return Err(Error::Busy);
        }
        match MemoryObject::create_framebuffer(job, self.base, self.pages, self.cache) {
            Ok(object) => {
                klog::hand_over_screen();
                Ok((object, self.info))
            }
            Err(e) => {
                // No object was made, so no `Drop` will give the claim back.
                self.claimed.store(false, Ordering::Release);
                Err(e)
            }
        }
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

/// Ends the claim whose object is dying (`MemoryObject`'s `Drop`): the kernel takes the screen
/// back, then the claim is free. Called with no spinning lock held (no memory object's last
/// reference is dropped under one).
pub(super) fn release() {
    let fb = framebuffer().expect("framebuffer: a claimed object without a framebuffer");
    klog::take_screen_back();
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
        assert_eq!(job.usage(), JobLimits::default());
    });
}
