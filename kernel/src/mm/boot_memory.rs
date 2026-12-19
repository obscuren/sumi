//! Returning the bootloader's memory once boot is done (invariant M16).
//!
//! Limine marks the memory it used for itself as bootloader-reclaimable (memory-map kind 5):
//! its responses, the bootstrap core's first stack, each AP's start-up stack and code, and its
//! page tables. The frame allocator spans that memory from the start but withholds it
//! (`pmm::init`), and [`reclaim`] hands it over once nothing uses it any more, keeping only the
//! frames that still hold live translation tables (the kernel runs on Limine's tables: its
//! own top level on x86 holds copies of Limine's entries, and aarch64's TTBR1 root is
//! Limine's). The steps, on the bootstrap core, once every processor is started and before
//! the tests or `init` run:
//!
//! 1. The bootstrap core runs on a kernel stack (checked).
//! 2. Every processor the bootloader listed is accounted for: on x86 every AP came up (it then
//!    left Limine's stack, code and tables a few instructions after it started); on aarch64
//!    every AP came up and confirmed it runs on its kernel idle stack (`smp::left_boot_stack`).
//!    If one is not (it timed out, was left out, declined, was never started, or is one more
//!    than the kernel starts), it may still run or poll boot memory: nothing is returned, and
//!    the boot logs `pmm  boot memory kept: ...`.
//! 3. `boot::release`: from now on reading a Limine response panics (the kernel reads its own
//!    copy of them, `boot::init`). Done in either case, so the rule does not depend on the
//!    machine.
//! 4. The keep set: every frame of a translation table reachable from the kernel's roots (x86:
//!    the kernel's top-level table, all 512 entries, down to the last level, not into huge
//!    pages; aarch64: each core's TTBR1 root and the running core's TTBR0) that lies in
//!    bootloader-reclaimable memory, and any such frame under the framebuffer the kernel
//!    draws on (none is expected; kept rather than risked). A table outside memory the HHDM
//!    maps stops the walk: nothing is returned then either.
//! 5. `pmm::release_boot_memory` hands every other whole kind-5 frame to the allocator, and the
//!    boot logs `pmm  N MiB of boot memory returned, M KiB kept for page tables`.
//!
//! The root job is made after this (`Job::init_root`), so its frame cap counts the returned
//! frames.

use alloc::vec::Vec;

use crate::boot::{self, memmap};
use crate::klog::{kok, kwarn};
use crate::mm::pmm;

/// What [`reclaim`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Every whole kind-5 frame was returned (`freed`), but the `kept` ones.
    Released { freed: usize, kept: usize },
    /// Nothing was returned: `accounted` of the `listed` processors were accounted for.
    ProcessorsUnaccounted { accounted: usize, listed: usize },
    /// Nothing was returned: the walk met a translation table at `table`, outside memory the
    /// HHDM maps, so it could not see every table.
    TableOutsideRam { table: u64 },
}

static OUTCOME: spin::Once<Outcome> = spin::Once::new();
/// The kind-5 frames [`reclaim`] kept, sorted: page tables, then (if any) framebuffer pages.
static KEPT: spin::Once<Kept> = spin::Once::new();

/// Read by the ktests only.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))]
struct Kept {
    tables: Vec<u64>,
    framebuffer: Vec<u64>,
}

/// Whether `phys` lies in a memory-map entry of `kind` (the whole frame).
fn in_kind(phys: u64, kind: u64) -> bool {
    boot::memory_map().iter().any(|e| {
        e.kind == kind
            && e.base <= phys
            && phys
                .checked_add(sumi_pmm::FRAME_SIZE)
                .is_some_and(|end| end <= e.base.saturating_add(e.length))
    })
}

/// Whether the HHDM maps the table frame at `phys` (usable, bootloader-reclaimable or
/// executable-and-modules memory: where the bootloader and the kernel put page tables).
fn readable_table(phys: u64) -> bool {
    [
        memmap::USABLE,
        memmap::BOOTLOADER_RECLAIMABLE,
        memmap::EXECUTABLE_AND_MODULES,
    ]
    .into_iter()
    .any(|kind| in_kind(phys, kind))
}

#[cfg(target_arch = "x86_64")]
mod arch {
    /// The physical address bits of a table entry.
    pub const ADDRESS: u64 = 0x000f_ffff_ffff_f000;

    /// Whether `raw`, an entry of a table at `level` (0: the top), points at a next-level
    /// table: present, and (below the top, where bit 7 is reserved) not a huge page.
    pub fn points_at_table(raw: u64, level: usize) -> bool {
        raw & 1 != 0 && (level == 0 || raw & (1 << 7) == 0)
    }

    /// The roots every core translates with: the kernel's top-level table (every AP loads it
    /// first thing, `smp::ap_entry`; user address spaces share its upper half by value), and
    /// the running core's CR3 (the same, on a kernel thread).
    pub fn roots(mut root: impl FnMut(u64)) {
        root(crate::mm::vmm::kernel_pml4().as_u64());
        root(crate::arch::vm::current().start_address().as_u64());
    }
}

#[cfg(target_arch = "aarch64")]
mod arch {
    /// The physical address bits of a table descriptor (48-bit, 4 KiB granule).
    pub const ADDRESS: u64 = 0x0000_ffff_ffff_f000;

    /// Whether `raw`, a descriptor of a table at `level` 0 to 2, points at a next-level table
    /// (valid, type "table"; a block has bit 1 clear).
    pub fn points_at_table(raw: u64, _level: usize) -> bool {
        raw & 3 == 3
    }

    /// The roots: the bootstrap core's TTBR1 (Limine's root, which the kernel adds its own
    /// subtrees to), each AP's TTBR1 as it found it (`smp::secondary`), and the running core's
    /// TTBR0 (the kernel's empty one, on a kernel thread).
    pub fn roots(mut root: impl FnMut(u64)) {
        root(crate::arch::vm::kernel().start_address().as_u64());
        crate::arch::smp::boot_ttbr1s(&mut root);
        root(crate::arch::vm::current().start_address().as_u64());
    }
}

/// Calls `table` with every translation-table frame reachable from `root` (the root included):
/// four levels, the last level's entries not followed, nor any huge page or block. `Err` with
/// the first table that lies outside memory the HHDM maps (it is not read).
fn walk(root: u64, level: usize, table: &mut impl FnMut(u64)) -> Result<(), u64> {
    if !readable_table(root) {
        return Err(root);
    }
    table(root);
    if level == 3 {
        return Ok(());
    }
    let entries = (boot::hhdm_offset() + root) as *const u64;
    for i in 0..512 {
        // SAFETY: `root` is a whole frame of memory the HHDM maps (checked above); a page table
        // is 512 entries. Another core may change an entry meanwhile (the kernel adds tables,
        // never takes away one in kind-5 memory: such a frame is not managed, so freeing it
        // would panic), so each is read once, whole.
        let raw = unsafe { entries.add(i).read_volatile() };
        if arch::points_at_table(raw, level) {
            walk(raw & arch::ADDRESS, level + 1, table)?;
        }
    }
    Ok(())
}

/// The kind-5 frames of every live translation table, sorted, without repeats.
fn table_frames() -> Result<Vec<u64>, u64> {
    let mut roots = Vec::new();
    arch::roots(|r| roots.push(r));
    let mut frames = Vec::new();
    for root in roots {
        walk(root, 0, &mut |frame| {
            if in_kind(frame, memmap::BOOTLOADER_RECLAIMABLE) {
                frames.push(frame);
            }
        })?;
    }
    frames.sort_unstable();
    frames.dedup();
    Ok(frames)
}

/// The kind-5 frames under the framebuffer the kernel draws on (none expected), sorted.
fn framebuffer_frames() -> Vec<u64> {
    let Some(fb) = crate::klog::kept_framebuffer() else {
        return Vec::new();
    };
    let first = fb.phys & !(sumi_pmm::FRAME_SIZE - 1);
    let end = fb.phys.saturating_add(fb.size);
    (first..end)
        .step_by(sumi_pmm::FRAME_SIZE as usize)
        .filter(|&f| in_kind(f, memmap::BOOTLOADER_RECLAIMABLE))
        .collect()
}

/// Whether the running code's stack lies in bootloader-reclaimable memory (through the HHDM,
/// where Limine's stacks are).
fn on_boot_stack() -> bool {
    let marker = 0u8;
    let sp = core::ptr::addr_of!(marker) as u64;
    let hhdm = boot::hhdm_offset();
    boot::memory_map().iter().any(|e| {
        e.kind == memmap::BOOTLOADER_RECLAIMABLE
            && hhdm + e.base <= sp
            && sp < (hhdm + e.base).saturating_add(e.length)
    })
}

/// Returns the bootloader's memory to the frame allocator (see the module docs), or keeps it
/// all if a processor is unaccounted for. Call once, on the bootstrap core, in the first kernel
/// thread, after every processor was started and before the root job, the tests or `init`.
pub fn reclaim() -> Outcome {
    assert!(OUTCOME.get().is_none(), "boot_memory::reclaim called twice");
    assert!(
        !on_boot_stack(),
        "boot_memory: the bootstrap core still runs on the bootloader's stack"
    );
    let accounted = crate::arch::smp::boot_cores_accounted();
    boot::release();
    let outcome = match accounted
        .map_err(|(accounted, listed)| Outcome::ProcessorsUnaccounted { accounted, listed })
    {
        Err(o) => o,
        Ok(()) => match table_frames() {
            Err(table) => Outcome::TableOutsideRam { table },
            Ok(tables) => {
                let framebuffer = framebuffer_frames();
                let keep = |f: u64| {
                    tables.binary_search(&f).is_ok() || framebuffer.binary_search(&f).is_ok()
                };
                let (freed, kept) = pmm::release_boot_memory(keep);
                if !framebuffer.is_empty() {
                    kwarn!(
                        tag: "pmm",
                        "{} KiB of boot memory kept under the framebuffer",
                        framebuffer.len() * 4
                    );
                }
                KEPT.call_once(|| Kept {
                    tables,
                    framebuffer,
                });
                Outcome::Released { freed, kept }
            }
        },
    };
    match outcome {
        Outcome::Released { freed, kept } => kok!(
            tag: "pmm",
            "{} MiB of boot memory returned, {} KiB kept for page tables",
            (freed as u64 * sumi_pmm::FRAME_SIZE) >> 20,
            kept * 4
        ),
        Outcome::ProcessorsUnaccounted { accounted, listed } => kwarn!(
            tag: "pmm",
            "boot memory kept: {accounted} of {listed} processors accounted for (one may still run boot code)"
        ),
        Outcome::TableOutsideRam { table } => kwarn!(
            tag: "pmm",
            "boot memory kept: a page table at {table:#x} lies outside mapped RAM"
        ),
    }
    OUTCOME.call_once(|| outcome);
    outcome
}

/// What [`reclaim`] did (ktest builds; `None` before it ran).
#[cfg(feature = "ktest")]
pub fn outcome() -> Option<Outcome> {
    OUTCOME.get().copied()
}

/// Checks what [`reclaim`] did against how the APs started (ktest builds; each architecture's
/// `core_indices_stay_dense`, which the failed-AP boot runs alone): with `failing` (the first
/// two of QEMU's three APs fail, `sumi.test_ap_fail`) nothing was returned and the boot memory
/// is still withheld; otherwise it was returned.
#[cfg(feature = "ktest")]
pub fn assert_reclaim_follows_ap_starts(failing: bool) {
    assert!(boot::released());
    let outcome = outcome().expect("reclaim ran");
    if failing {
        let Outcome::ProcessorsUnaccounted { accounted, listed } = outcome else {
            panic!("an AP failed, yet boot memory was returned: {outcome:?}");
        };
        assert_eq!((accounted, listed), (2, 4), "QEMU runs -smp 4");
        assert!(KEPT.get().is_none());
        for e in boot::memory_map() {
            if e.kind == memmap::BOOTLOADER_RECLAIMABLE && e.length >= 2 * sumi_pmm::FRAME_SIZE {
                let frame = e.base.next_multiple_of(sumi_pmm::FRAME_SIZE);
                assert!(
                    !pmm::is_managed(frame),
                    "boot frame {frame:#x} was returned"
                );
            }
        }
    } else {
        assert!(matches!(outcome, Outcome::Released { .. }), "{outcome:?}");
    }
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;

    /// Whether this boot fails AP starts on purpose (`sumi.test_ap_fail`).
    fn failing() -> bool {
        boot::cmdline()
            .split_whitespace()
            .any(|w| w == "sumi.test_ap_fail")
    }

    /// Every whole kind-5 frame.
    fn boot_frames() -> impl Iterator<Item = u64> {
        boot::memory_map()
            .iter()
            .filter(|e| e.kind == memmap::BOOTLOADER_RECLAIMABLE)
            .flat_map(|e| {
                let first = e.base.next_multiple_of(4096).max(4096);
                let end = e.base.saturating_add(e.length) & !4095;
                (first..end).step_by(4096)
            })
    }

    ktest!(boot_memory_returned_but_live_tables, {
        // QEMU's boots start every AP (but the failed-AP boot, `reclaim_skipped_...`).
        if failing() {
            return;
        }
        assert!(boot::released());
        let Some(Outcome::Released { freed, kept }) = outcome() else {
            panic!("boot memory was not returned: {:?}", outcome());
        };
        let record = KEPT.get().expect("the kept frames are recorded");
        assert!(record.framebuffer.is_empty(), "framebuffer in boot memory");
        assert_eq!(kept, record.tables.len());
        // Limine's tables map the kernel at least: some are kept.
        assert!(kept > 0);
        let mut total = 0;
        for frame in boot_frames() {
            total += 1;
            let is_kept = record.tables.binary_search(&frame).is_ok();
            // A returned frame is managed (free, or handed out since); a kept one never is.
            assert_ne!(pmm::is_managed(frame), is_kept, "boot frame {frame:#x}");
        }
        assert_eq!(total, freed + kept);
        // Kind-5 memory on QEMU is tens of MiB; most of it comes back.
        assert!(freed > kept, "{freed} returned, {kept} kept");
        // Every kept frame is still a table the kernel translates with: kind-5 tables were not
        // taken away since (the walk now may also find kind-5 frames handed out as new tables).
        let now = table_frames().expect("every table is in mapped RAM");
        for frame in &record.tables {
            assert!(
                now.binary_search(frame).is_ok(),
                "{frame:#x} is no table now"
            );
        }
    });

    ktest!(the_bootstrap_core_runs_off_the_boot_stack, {
        assert!(!on_boot_stack());
    });

    ktest!(snapshot_outlives_the_release, {
        assert!(boot::released());
        // Read after the release, all from the kernel's copy.
        assert!(boot::memory_map().iter().any(|e| e.kind == memmap::USABLE));
        assert!(
            boot::memory_map()
                .iter()
                .any(|e| e.kind == memmap::BOOTLOADER_RECLAIMABLE)
        );
        assert!(!boot::cmdline().contains('\0'));
        let mp = boot::mp().expect("an MP response");
        assert_eq!(mp.cpus.len(), mp.reported);
        assert_eq!(mp.reported, 4, "QEMU runs -smp 4");
        let initrd = boot::modules()
            .find(|m| m.path.ends_with("/sumi.initrd"))
            .expect("the ramdisk module");
        assert!(!initrd.bytes.is_empty());
        assert_ne!(boot::hhdm_offset(), 0);
    });

    ktest!(should_panic(expected = "boot: a Limine response was read after boot memory was released") response_read_after_release_panics, {
        assert!(boot::released());
        boot::read_a_response_for_test();
    });
}
