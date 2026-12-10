//! Loads an ELF executable into a fresh user address space (`user::process` starts it).
//!
//! **Where the image goes** (invariant M9). A position-independent file (`ET_DYN`: everything
//! Sumi builds) is placed at a random page-aligned base in the image zone
//! (`sumi_abi::layout::random_start(IMAGE_BASE, r)`, about 28 bits from the kernel's
//! generator): each segment, and the entry point, is the file's address plus that base. The
//! kernel changes no byte of it: the program's own start code applies its relocations
//! (`sumi_elf::reloc`, invariant P6). A fixed-address file (`ET_EXEC`) goes where it says,
//! which must be below every random zone (`EXEC_END`) and above the first page
//! (`EXEC_START`: address 0 is mapped in no program). A file with an interpreter, or one
//! asking for a stack over the most, was refused by `sumi_elf` already.
//!
//! Every segment page gets a freshly allocated, zeroed frame into which the file bytes are
//! copied (so neither alignment of the file offsets nor `memsz > filesz` needs special casing),
//! mapped user-accessible, writable only if the segment is, and no-execute unless it is
//! executable.
//!
//! **The main stack** (invariant M10) is a fill-on-touch memory object (`object::memory`,
//! invariant M8) of `sumi_elf::main_stack_size` bytes: 8 MiB, or what the file's
//! `PT_GNU_STACK` header asks for, at least 64 KiB and at most 256 MiB. It is mapped
//! writable, never executable, ending at a random top in the stack zone
//! (`layout::stack_top`), and nothing is mapped in the page below it: the guard page. No page
//! of it exists, or is charged, until the program touches it; a touch the job has no room
//! for kills the program with a line naming a stack page (`user::fault`). The object has no
//! handle: its mapping holds it, so it lives exactly as long as the address space (or until
//! the program unmaps it).
//!
//! The image is read from its source ([`ElfSource`]: a byte slice for the boot modules and the
//! kernel tests, the memory object `spawn` names) where it is needed, never copied whole: the
//! ELF header first, then the headers it names (at most `sumi_elf::HEADERS_MAX`, 64 KiB, into
//! a buffer charged to the job the image is loaded for and freed before `load` returns), then
//! each page's file bytes straight into that page's new frame. The headers are parsed against
//! the source's length read once (`sumi_elf::parse_headers`), so every later read lies inside
//! it; a read the source refuses anyway fails the load ([`LoadError::Unreadable`]).

use alloc::sync::Arc;
use alloc::vec::Vec;

use sumi_abi::layout;
use sumi_elf::{EHDR_SIZE, ElfError, ElfImage, ElfKind, Segment};
use x86_64::structures::paging::PageTableFlags;
use x86_64::{PhysAddr, VirtAddr};

use crate::boot;
use crate::mm::heap;
use crate::mm::vmm::{AddressSpace, MapError};
use crate::object::job::Job;
use crate::object::memory::MemoryObject;
use crate::random;

const PAGE_SIZE: u64 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadError {
    /// The image is not a valid executable for Sumi. A fixed-address file with a segment
    /// beginning below `layout::EXEC_START` or ending above `layout::EXEC_END`, and a
    /// position-independent one spanning more than `layout::IMAGE_SPAN_MAX`, are reported as
    /// `SegmentNotUser`.
    Elf(ElfError),
    /// Physical memory or kernel heap ran out, or the job's limits were reached.
    OutOfMemory,
    /// The source refused a read inside the length it gave ([`ElfSource::read`]): a memory
    /// object the kernel does not copy (a physical one, or the framebuffer's).
    Unreadable,
}

/// Where an image is loaded from: `len` bytes, read a range at a time.
pub trait ElfSource {
    /// The image's length in bytes, read once per load: every read the loader makes lies
    /// inside it.
    fn len(&self) -> u64;

    /// Fills `dst` with the image's bytes from `offset`. `Unreadable` if the source cannot give
    /// them, a range past its end included; it never reads outside itself.
    fn read(&self, offset: u64, dst: &mut [u8]) -> Result<(), LoadError>;
}

/// A boot module or a kernel test's image, in kernel memory.
impl ElfSource for [u8] {
    fn len(&self) -> u64 {
        <[u8]>::len(self) as u64
    }

    fn read(&self, offset: u64, dst: &mut [u8]) -> Result<(), LoadError> {
        let start = usize::try_from(offset).map_err(|_| LoadError::Unreadable)?;
        let src = start
            .checked_add(dst.len())
            .and_then(|end| self.get(start..end))
            .ok_or(LoadError::Unreadable)?;
        dst.copy_from_slice(src);
        Ok(())
    }
}

/// The image `spawn` names. A memory object never changes size, so a range inside the length
/// the loader read once stays inside it; `MemoryObject::read` checks the range anyway
/// (`Invalid` past the end, and for a physical object, which the kernel does not copy).
/// Another holder writing it meanwhile changes only the bytes the child gets.
impl ElfSource for MemoryObject {
    fn len(&self) -> u64 {
        self.size()
    }

    fn read(&self, offset: u64, dst: &mut [u8]) -> Result<(), LoadError> {
        MemoryObject::read(self, offset, dst).map_err(|_| LoadError::Unreadable)
    }
}

/// A program loaded by [`load`], not started.
pub struct Loaded {
    /// Its address space: the image's segments and the main stack's mapping.
    pub space: AddressSpace,
    /// Where it starts running: the file's entry point, plus `base`.
    pub entry: u64,
    /// The base the image was loaded at: random for a position-independent file, 0 for a
    /// fixed-address one. `entry` has it added already; the tests read it.
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))]
    pub base: u64,
    /// Where the main stack ends: the first thread's stack pointer. Page aligned.
    pub stack_top: u64,
}

/// Builds the address space for the image `elf` holds (segments and main stack: see the
/// module docs), charged to `job`, without starting anything. On error nothing is left
/// allocated or charged.
pub fn load<S: ElfSource + ?Sized>(job: &Arc<Job>, elf: &S) -> Result<Loaded, LoadError> {
    let image = read_headers(job, elf)?;
    // `parse` guarantees vaddr + memsz <= USER_TOP for every segment, so no sum overflows.
    let span = image.segments.iter().map(|s| s.vaddr + s.memsz).max();
    let span = span.unwrap_or(0);
    let limit = match image.kind {
        ElfKind::Exec => layout::EXEC_END,
        ElfKind::Dyn => layout::IMAGE_SPAN_MAX,
    };
    if span > limit {
        return Err(LoadError::Elf(ElfError::SegmentNotUser));
    }
    // A fixed-address file names its own addresses: none in the first page, so that address 0
    // is mapped in no program and a null pointer faults (a position-independent file lies at
    // its base, far above).
    let low = image.segments.iter().map(|s| s.vaddr).min().unwrap_or(0);
    if matches!(image.kind, ElfKind::Exec) && !image.segments.is_empty() && low < layout::EXEC_START
    {
        return Err(LoadError::Elf(ElfError::SegmentNotUser));
    }
    let (r_image, r_stack) = random_pair();
    let base = match image.kind {
        ElfKind::Exec => 0,
        // The highest base plus the largest span ends below the heap's zone
        // (`zones_do_not_overlap`).
        ElfKind::Dyn => layout::random_start(layout::IMAGE_BASE, r_image),
    };
    let stack_size = sumi_elf::main_stack_size(&image);
    let stack_top = layout::stack_top(r_stack);
    // Dropping `space` on an early return frees whatever was mapped so far.
    let mut space = AddressSpace::new_user(job).ok_or(LoadError::OutOfMemory)?;
    for seg in &image.segments {
        load_segment(&mut space, elf, seg, base)?;
    }
    // The main stack: no page yet, each charged to `job` when the program first touches it.
    // The size is whole pages from `STACK_MIN` to `STACK_MAX`, so the object can be made, and
    // the lowest top leaves room for the largest stack and the guard page below it inside
    // the stack zone, which no image reaches.
    let stack = MemoryObject::create_on_touch(job, stack_size).map_err(|e| match e {
        sumi_abi::Error::NoMemory => LoadError::OutOfMemory,
        e => panic!("loader: a main stack of {stack_size:#x} bytes: {e:?}"),
    })?;
    space
        .map_main_stack(VirtAddr::new(stack_top - stack_size), &stack)
        .map_err(|e| match e {
            MapError::OutOfFrames | MapError::OutOfMemory => LoadError::OutOfMemory,
            // The calling thread was killed: its spawn fails, as any call of it does now.
            MapError::Killed => LoadError::OutOfMemory,
            e => panic!("loader: mapping the main stack below {stack_top:#x} failed: {e:?}"),
        })?;
    Ok(Loaded {
        space,
        entry: base + image.entry,
        base,
        stack_top,
    })
}

/// Two random numbers from the kernel's generator: one for the image's base, one for the
/// main stack's top. The bytes are wiped once read: where a program lies is its secret.
fn random_pair() -> (u64, u64) {
    let mut bytes = [0u8; 16];
    random::fill(&mut bytes);
    let (a, b) = bytes.split_at(8);
    let pair = (
        u64::from_le_bytes(a.try_into().expect("8 bytes")),
        u64::from_le_bytes(b.try_into().expect("8 bytes")),
    );
    random::wipe(&mut bytes);
    pair
}

/// Reads and checks the headers of the image `elf` holds: its ELF header, then as many bytes
/// as that says the headers take (`sumi_elf::headers_len`, at most `HEADERS_MAX`), into a
/// buffer charged to `job` and freed on return.
fn read_headers<S: ElfSource + ?Sized>(job: &Arc<Job>, elf: &S) -> Result<ElfImage, LoadError> {
    let file_len = elf.len();
    let too_short = LoadError::Elf(ElfError::TooShort);
    if file_len < EHDR_SIZE as u64 {
        return Err(too_short);
    }
    let mut ehdr = [0u8; EHDR_SIZE];
    elf.read(0, &mut ehdr)?;
    let need = sumi_elf::headers_len(&ehdr).map_err(LoadError::Elf)?;
    if need as u64 > file_len {
        return Err(too_short);
    }
    let mut head = heap::charging(job, heap::array_headroom::<u8>(need), || {
        let mut head = Vec::new();
        head.try_reserve_exact(need).map(|()| head)
    })
    .map_err(|_| LoadError::OutOfMemory)?
    .map_err(|_| LoadError::OutOfMemory)?;
    // Within the capacity just reserved: allocates nothing.
    head.resize(need, 0);
    elf.read(0, &mut head)?;
    sumi_elf::parse_headers(&head, file_len).map_err(LoadError::Elf)
}

/// Maps every page `seg` touches, `base` above where the file says, reading its file bytes
/// from `elf` into the new frames.
fn load_segment<S: ElfSource + ?Sized>(
    space: &mut AddressSpace,
    elf: &S,
    seg: &Segment,
    base: u64,
) -> Result<(), LoadError> {
    let mut flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
    if seg.writable {
        flags |= PageTableFlags::WRITABLE;
    }
    if !seg.executable {
        flags |= PageTableFlags::NO_EXECUTE;
    }
    // `parse_headers` checked file_offset + filesz <= elf.len(), and `load` that the segment
    // ends inside its zone at this base, so no sum below overflows. The base is page
    // aligned: the segment keeps its place in its pages.
    let vaddr = base + seg.vaddr;
    let file_end = vaddr + seg.filesz;
    let start = vaddr & !(PAGE_SIZE - 1);
    let end = (vaddr + seg.memsz).next_multiple_of(PAGE_SIZE);
    for page in (start..end).step_by(PAGE_SIZE as usize) {
        let frame = map_new(space, page, flags)?;
        // The part of the file-backed range [vaddr, file_end) that lies in this page.
        let (lo, hi) = (page.max(vaddr), (page + PAGE_SIZE).min(file_end));
        if lo < hi {
            let at = (boot::hhdm_offset() + frame.as_u64() + (lo - page)) as *mut u8;
            // SAFETY: the frame was just allocated (zeroed) and mapped into `space`, which is
            // not active anywhere (the process has not started), so nothing else accesses it
            // while this borrow lives; the HHDM maps it. `lo - page + (hi - lo) <= PAGE_SIZE`,
            // so the slice stays inside the frame. The source's own memory (a slice, or a
            // memory object's frames) is never this new frame.
            let dst = unsafe { core::slice::from_raw_parts_mut(at, (hi - lo) as usize) };
            // On error `load` drops `space`, which frees every frame mapped so far.
            elf.read(seg.file_offset + (lo - vaddr), dst)?;
        }
    }
    Ok(())
}

/// Maps a new zeroed page (charged to the job of `space`) at `page`; returns its frame.
fn map_new(
    space: &mut AddressSpace,
    page: u64,
    flags: PageTableFlags,
) -> Result<PhysAddr, LoadError> {
    space
        .map_new(VirtAddr::new(page), flags)
        .map_err(|e| match e {
            MapError::OutOfFrames => LoadError::OutOfMemory,
            // `parse` rejects segments sharing a page and segments above USER_TOP, and `load`
            // keeps them inside their zone, so anything else is a loader bug.
            e => panic!("loader: mapping {page:#x} failed: {e:?}"),
        })
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;
    use crate::mm::pmm;
    use crate::sched::ExitStatus;
    use crate::user::process::{SpawnError, run_program, spawn_with_log};
    use crate::user::{
        TEST_BAD_PTR_ELF, TEST_DEEP_MAIN_ELF, TEST_EXIT_ZERO_ELF, TEST_EXIT_ZERO_EXEC_ELF,
        TEST_RELRO_WRITE_ELF, TEST_STACK_BIG_ELF, TEST_STACK_SMALL_ELF,
    };
    use sumi_abi::JobLimits;
    use sumi_abi::layout::{
        EXEC_END, EXEC_START, IMAGE_BASE, IMAGE_SPAN_MAX, RANDOM_PAGES, STACK_DEFAULT, STACK_MAX,
        STACK_MIN, STACK_TOP_MAX, STACK_ZONE,
    };

    ktest!(program_runs_and_exits, {
        assert_eq!(
            run_program(&Job::root(), TEST_EXIT_ZERO_ELF, "exit_zero"),
            ExitStatus::Exited(0)
        );
    });

    ktest!(user_process_frees_its_memory, {
        // Warm up: the first run may allocate page tables for kernel windows (kernel stacks)
        // that stay.
        assert_eq!(
            run_program(&Job::root(), TEST_EXIT_ZERO_ELF, "exit_zero"),
            ExitStatus::Exited(0)
        );
        let before = pmm::free_frames();
        assert_eq!(
            run_program(&Job::root(), TEST_EXIT_ZERO_ELF, "exit_zero"),
            ExitStatus::Exited(0)
        );
        assert_eq!(pmm::free_frames(), before);
    });

    const PRESENT_USER: PageTableFlags =
        PageTableFlags::PRESENT.union(PageTableFlags::USER_ACCESSIBLE);
    const USER_RX: PageTableFlags = PRESENT_USER;
    const USER_RO: PageTableFlags = PRESENT_USER.union(PageTableFlags::NO_EXECUTE);
    const USER_RW: PageTableFlags = USER_RO.union(PageTableFlags::WRITABLE);

    /// The present, user, writable and no-execute bits of the page at `va` in `space`.
    fn flags(space: &AddressSpace, va: u64) -> Option<PageTableFlags> {
        space.translate(VirtAddr::new(va)).map(|(_, f)| f & USER_RW)
    }

    /// Checks `loaded`, made from `elf` and never run (so nothing races the checks): each
    /// segment's pages at its place above the base with the segment's flags, the entry
    /// point, and the main stack (`stack_size` bytes below a top inside the stack zone, no
    /// page of it there, the page below it and the page at its top in no mapping; a page
    /// filled as a touch fills it is user read-write, never executable). Returns which kinds
    /// of segment it saw: (text, read-only data, data).
    fn check_loaded(loaded: &mut Loaded, elf: &[u8], stack_size: u64) -> (bool, bool, bool) {
        let image = sumi_elf::parse(elf).expect("parses");
        assert_eq!(loaded.entry, loaded.base + image.entry);
        assert_eq!(loaded.base % PAGE_SIZE, 0);
        let mut kinds = (false, false, false);
        for seg in &image.segments {
            let expected = match (seg.executable, seg.writable) {
                (true, false) => {
                    kinds.0 = true;
                    USER_RX
                }
                (false, false) => {
                    kinds.1 = true;
                    USER_RO
                }
                (false, true) => {
                    kinds.2 = true;
                    USER_RW
                }
                (true, true) => {
                    panic!("segment at {:#x} is writable and executable", seg.vaddr)
                }
            };
            let start = loaded.base + seg.vaddr;
            let end = start + seg.memsz;
            for page in (start & !(PAGE_SIZE - 1)..end).step_by(PAGE_SIZE as usize) {
                assert_eq!(
                    flags(&loaded.space, page),
                    Some(expected),
                    "segment page {page:#x}"
                );
            }
        }
        // The main stack: its whole range is the mapping's, and no page is there yet.
        let top = loaded.stack_top;
        assert_eq!(top % PAGE_SIZE, 0);
        assert!(top <= STACK_TOP_MAX, "{top:#x}");
        assert!(top - STACK_MAX - PAGE_SIZE >= STACK_ZONE, "{top:#x}");
        let bottom = top - stack_size;
        assert_eq!(loaded.space.main_stack(), Some(bottom..top));
        for page in [bottom, bottom + PAGE_SIZE, top - PAGE_SIZE] {
            let mapping = loaded.space.on_touch_mapping(page).expect("a stack page");
            assert!(mapping.is_main_stack() && mapping.writable());
            assert_eq!(mapping.range(), bottom..top);
            assert_eq!(flags(&loaded.space, page), None, "stack page {page:#x}");
        }
        // The guard page below it, and the page above it: in no mapping, not present.
        for page in [bottom - PAGE_SIZE, top] {
            assert!(loaded.space.on_touch_mapping(page).is_none(), "{page:#x}");
            assert_eq!(flags(&loaded.space, page), None, "{page:#x}");
            assert_eq!(
                loaded.space.fill(VirtAddr::new(page), true),
                Err(crate::mm::vmm::FillError::NotFillable),
                "{page:#x}"
            );
        }
        // A touch puts in one page, writable and never executable.
        assert_eq!(loaded.space.fill(VirtAddr::new(top - 8), true), Ok(()));
        assert_eq!(flags(&loaded.space, top - PAGE_SIZE), Some(USER_RW));
        assert_eq!(flags(&loaded.space, top - 2 * PAGE_SIZE), None);
        kinds
    }

    ktest!(load_maps_with_the_right_flags, {
        // Between them, the two images have text (R-X), rodata (R--) and data/bss (RW-).
        let mut kinds = (false, false, false);
        for elf in [TEST_EXIT_ZERO_ELF, TEST_BAD_PTR_ELF] {
            let mut loaded = load(&Job::root(), elf).expect("loads");
            let seen = check_loaded(&mut loaded, elf, STACK_DEFAULT);
            kinds = (kinds.0 | seen.0, kinds.1 | seen.1, kinds.2 | seen.2);
        }
        assert_eq!(kinds, (true, true, true));
        assert_eq!(STACK_DEFAULT, 8 << 20);
    });

    ktest!(dyn_loads_at_random_bases, {
        // Invariant M9: a position-independent file goes to a random base in the image
        // zone, its main stack to a random top in the stack zone, anew for every load.
        let image = sumi_elf::parse(TEST_EXIT_ZERO_ELF).expect("parses");
        assert_eq!(image.kind, sumi_elf::ElfKind::Dyn);
        let mut first = load(&Job::root(), TEST_EXIT_ZERO_ELF).expect("loads");
        let mut second = load(&Job::root(), TEST_EXIT_ZERO_ELF).expect("loads");
        assert_ne!(first.base, second.base);
        assert_ne!(first.stack_top, second.stack_top);
        for loaded in [&mut first, &mut second] {
            let image_zone = IMAGE_BASE..IMAGE_BASE + RANDOM_PAGES * PAGE_SIZE;
            assert!(image_zone.contains(&loaded.base), "{:#x}", loaded.base);
            check_loaded(loaded, TEST_EXIT_ZERO_ELF, STACK_DEFAULT);
        }
        drop((first, second));
        // Sixteen more: no base and no top twice (2^28 places each), and the bases are not
        // all in one small corner of the zone: they differ above the low 2^20 pages.
        let mut seen: Vec<(u64, u64)> = Vec::new();
        for _ in 0..16 {
            let loaded = load(&Job::root(), TEST_EXIT_ZERO_ELF).expect("loads");
            assert!(
                seen.iter()
                    .all(|&(base, top)| base != loaded.base && top != loaded.stack_top)
            );
            seen.push((loaded.base, loaded.stack_top));
        }
        let high = |v: u64| v >> 32;
        assert!(seen.iter().any(|&(base, _)| high(base) != high(seen[0].0)));
        assert!(seen.iter().any(|&(_, top)| high(top) != high(seen[0].1)));
        // And it runs there: its own start code relocates it (invariant P6).
        for _ in 0..4 {
            assert_eq!(
                run_program(&Job::root(), TEST_EXIT_ZERO_ELF, "exit_zero"),
                ExitStatus::Exited(0)
            );
        }
    });

    ktest!(exec_still_runs, {
        // A fixed-address file goes where it says, below every random zone; its main stack
        // is placed like any program's.
        let image = sumi_elf::parse(TEST_EXIT_ZERO_EXEC_ELF).expect("parses");
        assert_eq!(image.kind, sumi_elf::ElfKind::Exec);
        assert!(image.segments.iter().all(|s| s.vaddr + s.memsz <= EXEC_END));
        let mut loaded = load(&Job::root(), TEST_EXIT_ZERO_EXEC_ELF).expect("loads");
        assert_eq!((loaded.base, loaded.entry), (0, image.entry));
        check_loaded(&mut loaded, TEST_EXIT_ZERO_EXEC_ELF, STACK_DEFAULT);
        let other = load(&Job::root(), TEST_EXIT_ZERO_EXEC_ELF).expect("loads");
        assert_ne!(loaded.stack_top, other.stack_top);
        drop((loaded, other));
        assert_eq!(
            run_program(&Job::root(), TEST_EXIT_ZERO_EXEC_ELF, "exit_zero_exec"),
            ExitStatus::Exited(0)
        );
    });

    /// A file of `e_type` (2 fixed-address, 3 position-independent) with one executable
    /// segment of `memsz` zero bytes at `vaddr`, where it also starts.
    fn one_segment(e_type: u16, vaddr: u64, memsz: u64) -> [u8; 120] {
        let mut b = [0u8; 120];
        b[0..4].copy_from_slice(b"\x7fELF");
        (b[4], b[5], b[6]) = (2, 1, 1);
        b[16..18].copy_from_slice(&e_type.to_le_bytes());
        b[18..20].copy_from_slice(&62u16.to_le_bytes());
        b[24..32].copy_from_slice(&vaddr.to_le_bytes());
        b[32..40].copy_from_slice(&64u64.to_le_bytes());
        b[54..56].copy_from_slice(&56u16.to_le_bytes());
        b[56..58].copy_from_slice(&1u16.to_le_bytes());
        b[64..68].copy_from_slice(&1u32.to_le_bytes());
        b[68..72].copy_from_slice(&5u32.to_le_bytes());
        b[80..88].copy_from_slice(&vaddr.to_le_bytes());
        b[104..112].copy_from_slice(&memsz.to_le_bytes());
        b
    }

    ktest!(images_stay_in_their_zones, {
        // Invariant M9: a fixed-address file must begin at or above `EXEC_START` and end at
        // or below `EXEC_END`, a
        // position-independent one must span at most `IMAGE_SPAN_MAX`; one byte more is
        // refused, and leaves nothing behind.
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).expect("a job");
        let not_user = Some(LoadError::Elf(ElfError::SegmentNotUser));
        let last = EXEC_END - PAGE_SIZE;
        let loaded = load(&job, &one_segment(2, last, PAGE_SIZE)[..]).expect("it loads");
        assert_eq!((loaded.base, loaded.entry), (0, last));
        assert_eq!(flags(&loaded.space, last), Some(USER_RX));
        drop(loaded);
        assert_eq!(
            load(&job, &one_segment(2, last, PAGE_SIZE + 1)[..]).err(),
            not_user
        );
        assert_eq!(
            load(&job, &one_segment(2, EXEC_END, PAGE_SIZE)[..]).err(),
            not_user
        );
        // Nor may it begin in the first page (`EXEC_START`): address 0 is never mapped, so
        // a null pointer faults in every program.
        for vaddr in [0, EXEC_START - 1] {
            assert_eq!(
                load(&job, &one_segment(2, vaddr, PAGE_SIZE)[..]).err(),
                not_user,
                "{vaddr:#x}"
            );
        }
        let loaded = load(&job, &one_segment(2, EXEC_START, PAGE_SIZE)[..]).expect("it loads");
        assert_eq!((loaded.base, loaded.entry), (0, EXEC_START));
        drop(loaded);
        // The old stack's place, and the heap's: no fixed-address file reaches them.
        for vaddr in [0x1000_0000_0000, STACK_ZONE, STACK_TOP_MAX - PAGE_SIZE] {
            assert_eq!(
                load(&job, &one_segment(2, vaddr, PAGE_SIZE)[..]).err(),
                not_user
            );
        }
        let last = IMAGE_SPAN_MAX - PAGE_SIZE;
        let loaded = load(&job, &one_segment(3, last, PAGE_SIZE)[..]).expect("it loads");
        assert!(loaded.base >= IMAGE_BASE);
        assert_eq!(loaded.entry, loaded.base + last);
        assert_eq!(flags(&loaded.space, loaded.base + last), Some(USER_RX));
        // Even at the highest base it would end below the heap's zone.
        assert!(loaded.base + IMAGE_SPAN_MAX <= sumi_abi::layout::HEAP_BASE);
        drop(loaded);
        assert_eq!(
            load(&job, &one_segment(3, last, PAGE_SIZE + 1)[..]).err(),
            not_user
        );
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// A job capped at `frames` frames, otherwise unlimited.
    fn job_of_frames(frames: u64) -> crate::object::job::LiveJob {
        let limits = JobLimits {
            frames,
            ..JobLimits::UNLIMITED
        };
        Job::new_child(&Job::root(), limits, false).expect("a job")
    }

    ktest!(interp_refused_with_message, {
        // A file that names an interpreter does not start, and the log says why. The file:
        // `exit_zero` with its first header that is no segment (`PT_PHDR`; the linker
        // script discards the notes, so it has no `PT_NOTE`) turned into `PT_INTERP`.
        let mut elf = TEST_EXIT_ZERO_ELF.to_vec();
        let phoff = u64::from_le_bytes(elf[32..40].try_into().unwrap()) as usize;
        let phnum = usize::from(u16::from_le_bytes(elf[56..58].try_into().unwrap()));
        let header = (0..phnum)
            .map(|i| phoff + 56 * i)
            .find(|&p| u32::from_le_bytes(elf[p..p + 4].try_into().unwrap()) != 1)
            .expect("a header that is no PT_LOAD");
        elf[header..header + 4].copy_from_slice(&3u32.to_le_bytes());
        assert_eq!(
            sumi_elf::parse(&elf),
            Err(ElfError::NeedsInterpreter),
            "the patched header"
        );
        let job = job_of_frames(1024);
        let mut result = None;
        let log = crate::klog::capture(|| {
            result = Some(spawn_with_log(&job, &elf, "exit_zero").err());
        });
        let refused = SpawnError::Elf(ElfError::NeedsInterpreter);
        assert_eq!(result, Some(Some(refused)));
        assert_eq!(sumi_abi::Error::from(refused), sumi_abi::Error::Invalid);
        assert!(
            log.contains("user exit_zero: needs shared libraries (phase 7.7)\n"),
            "captured log:\n{log}"
        );
        assert!(job.pids().is_empty());
        assert_eq!(job.usage(), JobLimits::default());
        // The file as built starts, and logs no such line.
        let log = crate::klog::capture(|| {
            assert_eq!(
                run_program(&job, TEST_EXIT_ZERO_ELF, "exit_zero"),
                ExitStatus::Exited(0)
            );
        });
        assert!(!log.contains("needs shared libraries"), "log:\n{log}");
    });

    ktest!(bad_relocations_exit_103, {
        // Invariant P6: a program whose relocation tables its start code cannot apply ends
        // with 103 before `main`, relocating nothing. The file: `exit_zero` with the entry
        // size of its packed relocation table (`DT_RELRENT`, 8) changed in its dynamic
        // section, which the kernel does not read: it loads as any file.
        let mut elf = TEST_EXIT_ZERO_ELF.to_vec();
        let u64_at =
            |elf: &[u8], at: usize| u64::from_le_bytes(elf[at..at + 8].try_into().unwrap());
        let phoff = u64_at(&elf, 32) as usize;
        let phnum = usize::from(u16::from_le_bytes(elf[56..58].try_into().unwrap()));
        let dynamic = (0..phnum)
            .map(|i| phoff + 56 * i)
            .find(|&p| u32::from_le_bytes(elf[p..p + 4].try_into().unwrap()) == 2)
            .expect("a PT_DYNAMIC header");
        let (start, len) = (
            u64_at(&elf, dynamic + 8) as usize,
            u64_at(&elf, dynamic + 32) as usize,
        );
        const DT_RELRENT: u64 = 37;
        let entry = (start..start + len)
            .step_by(16)
            .find(|&at| u64_at(&elf, at) == DT_RELRENT)
            .expect("a packed relocation table");
        assert_eq!(u64_at(&elf, entry + 8), 8);
        elf[entry + 8..entry + 16].copy_from_slice(&16u64.to_le_bytes());
        let job = job_of_frames(1024);
        let mut status = None;
        let log = crate::klog::capture(|| {
            status = Some(run_program(&job, &elf, "exit_zero"));
        });
        let code = sumi_elf::reloc::EXIT_BAD_RELOCATION;
        assert_eq!(code, 103);
        assert_eq!(status, Some(ExitStatus::Exited(code)), "log:\n{log}");
        assert!(!log.contains("killed"), "log:\n{log}");
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// The program header of kind `kind` in `elf` (its offset in the file), and the page
    /// after the last page any segment of the file takes (as the file counts addresses).
    fn header_and_image_end(elf: &[u8], kind: u32) -> (usize, u64) {
        let u64_at = |at: usize| u64::from_le_bytes(elf[at..at + 8].try_into().expect("8 bytes"));
        let phoff = u64_at(32) as usize;
        let phnum = usize::from(u16::from_le_bytes(elf[56..58].try_into().unwrap()));
        let headers = || (0..phnum).map(|i| phoff + 56 * i);
        let kind_of = |p: usize| u32::from_le_bytes(elf[p..p + 4].try_into().unwrap());
        let header = headers()
            .find(|&p| kind_of(p) == kind)
            .expect("a header of that kind");
        let end = headers()
            .filter(|&p| kind_of(p) == 1)
            .map(|p| (u64_at(p + 16) + u64_at(p + 40)).next_multiple_of(4096))
            .max()
            .expect("a segment");
        (header, end)
    }

    ktest!(relro_write_is_killed, {
        // Invariant M6: the run a program's linker marked read-only after relocation is
        // read-only once its start code is done (`sumi-rt`: `relro_pages`, `vm_protect`). A
        // write to a constant table of function pointers after start is a page fault.
        const PT_GNU_RELRO: u32 = 0x6474_e552;
        let (relro, _) = header_and_image_end(TEST_RELRO_WRITE_ELF, PT_GNU_RELRO);
        let u64_at =
            |at: usize| u64::from_le_bytes(TEST_RELRO_WRITE_ELF[at..at + 8].try_into().unwrap());
        let job = job_of_frames(1024);
        let mut status = None;
        let log = crate::klog::capture(|| {
            status = Some(run_program(&job, TEST_RELRO_WRITE_ELF, "relro_write"));
        });
        assert_eq!(
            status,
            Some(ExitStatus::Killed { vector: 14 }),
            "log:\n{log}"
        );
        assert!(
            log.contains("user relro_write: killed by #PF page fault at 0x"),
            "captured log:\n{log}"
        );
        assert_eq!(job.usage(), JobLimits::default());
        // The last word of the run, on its last page, is as read-only as the table.
        let mut status = None;
        let log = crate::klog::capture(|| {
            use crate::object::{DEBUG_LOG_RIGHTS, Object};
            let (_, process) = crate::user::process::spawn(
                &job,
                TEST_RELRO_WRITE_ELF,
                "relro_write",
                crate::user::identity::Identity::ROOT,
                alloc::vec![
                    (Object::DebugLog, DEBUG_LOG_RIGHTS),
                    (Object::DebugLog, DEBUG_LOG_RIGHTS)
                ],
                b"debug_log\0last\0",
            )
            .expect("it loads");
            status = Some(process.wait_exit());
        });
        assert_eq!(
            status,
            Some(ExitStatus::Killed { vector: 14 }),
            "log:\n{log}"
        );
        assert!(
            log.contains("user relro_write: killed by #PF page fault at 0x"),
            "captured log:\n{log}"
        );
        assert_eq!(job.usage(), JobLimits::default());
        // The run is whole pages (the linker script; `xtask`'s `check_layout`), so none of
        // it was left writable.
        let (vaddr, memsz) = (u64_at(relro + 16), u64_at(relro + 40));
        assert_eq!(
            (vaddr % 4096, memsz % 4096),
            (0, 0),
            "{vaddr:#x} + {memsz:#x}"
        );
        assert!(memsz >= 4096);
    });

    ktest!(relro_protect_failure_exits_104, {
        // Invariant M6 (pre-flight A9): a program whose start code cannot take write away
        // from its RELRO run ends with 104 before `main`. The file: `exit_zero` with the
        // size of its `PT_GNU_RELRO` header changed to reach one page past the file's last
        // segment. The kernel does not read that header, so the file loads as any file;
        // `vm_protect` meets a page that is not mapped, is `Invalid` and changes nothing.
        const PT_GNU_RELRO: u32 = 0x6474_e552;
        let mut elf = TEST_EXIT_ZERO_ELF.to_vec();
        let (relro, image_end) = header_and_image_end(&elf, PT_GNU_RELRO);
        let vaddr = u64::from_le_bytes(elf[relro + 16..relro + 24].try_into().unwrap());
        assert_eq!(vaddr % 4096, 0);
        let memsz = image_end + 4096 - vaddr;
        elf[relro + 40..relro + 48].copy_from_slice(&memsz.to_le_bytes());
        assert!(
            sumi_elf::parse(&elf).is_ok(),
            "the patched file still loads"
        );
        let job = job_of_frames(1024);
        let mut status = None;
        let log = crate::klog::capture(|| {
            status = Some(run_program(&job, &elf, "exit_zero"));
        });
        let code = sumi_elf::reloc::EXIT_RELRO;
        assert_eq!(code, 104);
        assert_eq!(status, Some(ExitStatus::Exited(code)), "log:\n{log}");
        assert!(!log.contains("killed"), "log:\n{log}");
        assert_eq!(job.usage(), JobLimits::default());
        // The file as built protects its run and exits with 0.
        assert_eq!(
            run_program(&job, TEST_EXIT_ZERO_ELF, "exit_zero"),
            ExitStatus::Exited(0)
        );
    });

    ktest!(stack_big_refused, {
        // Invariant M10: a file asking for a main stack over 256 MiB (`stack_big` is linked
        // with `-z stack-size=314572800`, 300 MiB) does not start: not clamped.
        let asked = 300 << 20;
        let image = sumi_elf::parse(TEST_STACK_BIG_ELF);
        assert_eq!(image, Err(ElfError::StackTooLarge { asked }));
        let job = job_of_frames(1024);
        let mut result = None;
        let log = crate::klog::capture(|| {
            result = Some(spawn_with_log(&job, TEST_STACK_BIG_ELF, "stack_big").err());
        });
        let refused = SpawnError::Elf(ElfError::StackTooLarge { asked });
        assert_eq!(result, Some(Some(refused)));
        assert_eq!(sumi_abi::Error::from(refused), sumi_abi::Error::Invalid);
        assert!(
            log.contains("user stack_big: asks for a 300 MiB stack; the most is 256 MiB\n"),
            "captured log:\n{log}"
        );
        assert!(job.pids().is_empty());
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(stack_small_runs, {
        // Invariant M10: a file asking for less than 64 KiB (`stack_small` is linked with
        // `-z stack-size=16384`) gets 64 KiB, with the guard page below them.
        let image = sumi_elf::parse(TEST_STACK_SMALL_ELF).expect("parses");
        assert_eq!(image.stack_size, Some(16 << 10));
        assert_eq!(
            (sumi_elf::main_stack_size(&image), STACK_MIN),
            (64 << 10, 64 << 10)
        );
        let mut loaded = load(&Job::root(), TEST_STACK_SMALL_ELF).expect("loads");
        check_loaded(&mut loaded, TEST_STACK_SMALL_ELF, 64 << 10);
        drop(loaded);
        // It uses 48 KiB of them and exits with 0.
        let job = job_of_frames(1024);
        let mut status = None;
        let log = crate::klog::capture(|| {
            status = Some(run_program(&job, TEST_STACK_SMALL_ELF, "stack_small"));
        });
        assert_eq!(status, Some(ExitStatus::Exited(0)), "log:\n{log}");
        assert_eq!(job.usage(), JobLimits::default());
        // Asked (by a second bootstrap handle) to use 128 KiB, it runs into the guard page
        // 64 KiB down: an ordinary fault, in a job with room for far more.
        let mut status = None;
        let log = crate::klog::capture(|| {
            use crate::object::{DEBUG_LOG_RIGHTS, Object};
            let (_, process) = crate::user::process::spawn(
                &job,
                TEST_STACK_SMALL_ELF,
                "stack_small",
                crate::user::identity::Identity::ROOT,
                alloc::vec![
                    (Object::DebugLog, DEBUG_LOG_RIGHTS),
                    (Object::DebugLog, DEBUG_LOG_RIGHTS)
                ],
                b"debug_log\0overflow\0",
            )
            .expect("it loads");
            status = Some(process.wait_exit());
        });
        assert_eq!(
            status,
            Some(ExitStatus::Killed { vector: 14 }),
            "log:\n{log}"
        );
        assert!(
            log.contains("user stack_small: killed by #PF page fault at 0x")
                && !log.contains("memory budget"),
            "captured log:\n{log}"
        );
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(main_stack_charged_on_touch, {
        // Invariant M10: the main stack's 8 MiB (2048 frames) are charged a page at a time,
        // as the program touches them. Loaded, a program has paid for none of them; and it
        // runs in a job capped at 128 frames.
        let job = job_of_frames(128);
        let loaded = load(&job, TEST_EXIT_ZERO_ELF).expect("it loads in 128 frames");
        assert_eq!(
            loaded.space.main_stack().map(|s| s.end - s.start),
            Some(8 << 20)
        );
        let image = job.usage().frames;
        assert!(image > 0 && image < 32, "the image took {image} frames");
        drop(loaded);
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(
            run_program(&job, TEST_EXIT_ZERO_ELF, "exit_zero"),
            ExitStatus::Exited(0)
        );
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(deep_main_recursion, {
        // Invariant M10: `deep_main` recurses through 4 MiB of its main stack. In a job with
        // room it returns; in a job capped at 512 frames (2 MiB) the touch that has no
        // frame left kills it, with a line that names a stack page.
        let roomy = job_of_frames(4096);
        let mut status = None;
        let log = crate::klog::capture(|| {
            status = Some(run_program(&roomy, TEST_DEEP_MAIN_ELF, "deep_main"));
        });
        assert_eq!(status, Some(ExitStatus::Exited(0)), "log:\n{log}");
        assert!(!log.contains("killed"), "captured log:\n{log}");
        assert_eq!(roomy.usage(), JobLimits::default());

        let tight = job_of_frames(512);
        let mut status = None;
        let log = crate::klog::capture(|| {
            status = Some(run_program(&tight, TEST_DEEP_MAIN_ELF, "deep_main"));
        });
        assert_eq!(
            status,
            Some(ExitStatus::Killed { vector: 14 }),
            "log:\n{log}"
        );
        assert!(
            log.contains("user deep_main: killed: stack page at 0x")
                && log.contains(" over its job's memory budget\n"),
            "captured log:\n{log}"
        );
        assert_eq!(tight.usage(), JobLimits::default());
    });

    /// Takes every free frame, chaining them through their first quadword (no heap needed).
    /// Returns the head of the chain (`u64::MAX` for none).
    fn take_all_frames() -> u64 {
        let mut head = u64::MAX;
        while let Some(frame) = pmm::alloc_frame() {
            // SAFETY: the frame was just allocated (we own it) and the HHDM maps it.
            unsafe { ((boot::hhdm_offset() + frame.as_u64()) as *mut u64).write(head) };
            head = frame.as_u64();
        }
        head
    }

    /// Frees the first frame of the chain from [`take_all_frames`]; returns the new head.
    fn give_back(head: u64) -> u64 {
        assert_ne!(head, u64::MAX, "no frames left to give back");
        // SAFETY: `head` is a frame of the chain, which we own; the HHDM maps it.
        let next = unsafe { ((boot::hhdm_offset() + head) as *const u64).read() };
        pmm::free_frame(PhysAddr::new(head));
        next
    }

    ktest!(out_of_memory_is_reported, {
        let mut head = take_all_frames();
        assert_eq!(pmm::free_frames(), 0);
        // Not even a PML4.
        assert_eq!(
            spawn_with_log(&Job::root(), TEST_EXIT_ZERO_ELF, "exit_zero").err(),
            Some(SpawnError::OutOfMemory)
        );
        // Each frame more gets the load further; every failed attempt must give back all it
        // took, until there are enough.
        let mut given = 0;
        loop {
            head = give_back(head);
            given += 1;
            match load(&Job::root(), TEST_EXIT_ZERO_ELF) {
                Err(LoadError::OutOfMemory) => assert_eq!(pmm::free_frames(), given),
                Ok(loaded) => {
                    drop(loaded);
                    assert_eq!(pmm::free_frames(), given);
                    break;
                }
                Err(e) => panic!("unexpected {e:?}"),
            }
        }
        // At least the PML4, a page table of each level below it, and a page for each
        // segment. (No stack page: those come as the program touches them.)
        let segments = sumi_elf::parse(TEST_EXIT_ZERO_ELF)
            .expect("parses")
            .segments;
        assert!(
            given >= 4 + segments.len(),
            "loaded with only {given} frames"
        );
        while head != u64::MAX {
            head = give_back(head);
        }
    });

    /// The bytes of the page at `va` in `space` (mapped), through the HHDM.
    fn page_bytes(space: &AddressSpace, va: u64) -> &[u8] {
        let (frame, _) = space.translate(VirtAddr::new(va)).expect("mapped");
        // SAFETY: the frame is mapped in `space`, which never runs, so nothing writes it while
        // `space` (and so this borrow) lives; the HHDM maps it.
        unsafe {
            core::slice::from_raw_parts(
                (boot::hhdm_offset() + frame.as_u64()) as *const u8,
                PAGE_SIZE as usize,
            )
        }
    }

    ktest!(loads_from_a_memory_object_larger_than_the_jobs_heap, {
        // Task 3b: the job may hold the least kernel heap a job can have (64 KiB), and the
        // object holding the image is 1 MiB: nothing copies it whole into the heap. Every
        // page comes out as a load from the same bytes in kernel memory makes it.
        const IMAGE_OBJECT: u64 = 1 << 20;
        let holder = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).expect("a job");
        let vmo = MemoryObject::create(&holder, IMAGE_OBJECT).expect("room for the object");
        vmo.write(0, TEST_EXIT_ZERO_ELF).expect("in range");
        let job = Job::new_child(
            &Job::root(),
            JobLimits {
                kernel_bytes: sumi_abi::JOB_KERNEL_BYTES_MIN,
                ..JobLimits::UNLIMITED
            },
            false,
        )
        .expect("a job");
        assert!(IMAGE_OBJECT >= 4 * job.limits().kernel_bytes);
        let loaded = load(&job, &*vmo).expect("it loads");
        let from_slice = load(&Job::root(), TEST_EXIT_ZERO_ELF).expect("loads");
        // Each at its own base; the kernel changes no byte of an image, so the pages are
        // the same wherever they are.
        assert_eq!(
            loaded.entry - loaded.base,
            from_slice.entry - from_slice.base
        );
        let image = sumi_elf::parse(TEST_EXIT_ZERO_ELF).expect("parses");
        for seg in &image.segments {
            let end = seg.vaddr + seg.memsz;
            for page in (seg.vaddr & !(PAGE_SIZE - 1)..end).step_by(PAGE_SIZE as usize) {
                assert!(
                    page_bytes(&loaded.space, loaded.base + page)
                        == page_bytes(&from_slice.space, from_slice.base + page),
                    "page {page:#x} differs"
                );
            }
        }
        drop((loaded, from_slice));
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// An image in kernel memory whose reads fail from the `fail_at`-th on.
    struct Failing<'a> {
        bytes: &'a [u8],
        reads: core::cell::Cell<usize>,
        fail_at: usize,
    }

    impl ElfSource for Failing<'_> {
        fn len(&self) -> u64 {
            self.bytes.len() as u64
        }

        fn read(&self, offset: u64, dst: &mut [u8]) -> Result<(), LoadError> {
            let n = self.reads.get();
            self.reads.set(n + 1);
            if n >= self.fail_at {
                return Err(LoadError::Unreadable);
            }
            self.bytes.read(offset, dst)
        }
    }

    ktest!(failed_read_leaves_nothing, {
        // Warm up (see `user_process_frees_its_memory`).
        drop(load(&Job::root(), TEST_EXIT_ZERO_ELF).expect("loads"));
        let job = Job::new_child(&Job::root(), JobLimits::UNLIMITED, false).expect("a job");
        let frames = pmm::free_frames();
        // A read failing at each step of the load in turn (the ELF header, the headers, each
        // page's bytes): an error, and nothing left allocated or charged.
        let mut fail_at = 0;
        loop {
            let source = Failing {
                bytes: TEST_EXIT_ZERO_ELF,
                reads: core::cell::Cell::new(0),
                fail_at,
            };
            match load(&job, &source) {
                Err(e) => assert_eq!(e, LoadError::Unreadable, "failing at read {fail_at}"),
                Ok(loaded) => {
                    drop(loaded);
                    break;
                }
            }
            assert_eq!(
                job.usage(),
                JobLimits::default(),
                "failing at read {fail_at}"
            );
            assert_eq!(pmm::free_frames(), frames, "failing at read {fail_at}");
            fail_at += 1;
            assert!(fail_at < 1000, "the load never ends");
        }
        // The ELF header, the headers, and one read per page holding file bytes.
        let pages: u64 = sumi_elf::parse(TEST_EXIT_ZERO_ELF)
            .expect("parses")
            .segments
            .iter()
            .filter(|s| s.filesz > 0)
            .map(|s| (s.vaddr + s.filesz - 1) / PAGE_SIZE - s.vaddr / PAGE_SIZE + 1)
            .sum();
        assert!(pages > 0);
        assert_eq!(fail_at as u64, 2 + pages, "reads a load takes");
        assert_eq!(job.usage(), JobLimits::default());
        assert_eq!(pmm::free_frames(), frames);
    });

    ktest!(slices_refuse_reads_outside_them, {
        let bytes: &[u8] = &[1, 2, 3, 4];
        let mut two = [0u8; 2];
        assert_eq!(bytes.read(2, &mut two), Ok(()));
        assert_eq!(two, [3, 4]);
        assert_eq!(bytes.read(3, &mut two), Err(LoadError::Unreadable));
        assert_eq!(bytes.read(u64::MAX, &mut two), Err(LoadError::Unreadable));
        assert_eq!(bytes.read(4, &mut []), Ok(()));
        assert_eq!(ElfSource::len(bytes), 4);
    });

    ktest!(rejects_invalid_images, {
        let before = pmm::free_frames();
        assert_eq!(
            spawn_with_log(&Job::root(), b"\x7fELF", "bad").err(),
            Some(SpawnError::Elf(ElfError::TooShort))
        );
        assert_eq!(
            spawn_with_log(&Job::root(), &[0u8; 64], "bad").err(),
            Some(SpawnError::Elf(ElfError::BadMagic))
        );
        assert_eq!(pmm::free_frames(), before);
    });
}
