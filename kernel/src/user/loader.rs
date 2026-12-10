//! Loads an ELF executable into a fresh user address space (`user::process` starts it), and
//! with it, for a program whose file names one, its run-time linker.
//!
//! **Where the image goes** (invariant M9). A position-independent file (`ET_DYN`: everything
//! Sumi builds) is placed at a random page-aligned base in the image zone
//! (`sumi_abi::layout::random_start(IMAGE_BASE, r)`, about 28 bits from the kernel's
//! generator): each segment, and the entry point, is the file's address plus that base. The
//! kernel changes no byte of it: the program's own start code applies its relocations
//! (`sumi_elf::reloc`, invariant P6). A fixed-address file (`ET_EXEC`) goes where it says,
//! which must be below every random zone (`EXEC_END`) and above the first page
//! (`EXEC_START`: address 0 is mapped in no program). A file asking for a stack over the
//! most was refused by `sumi_elf` already.
//!
//! **The run-time linker** (phase 7.7; invariant B15). A file that names an interpreter (a
//! `PT_INTERP` header) is loaded together with a second file, its run-time linker, which
//! whoever starts the program hands in: the kernel never reads the name in the header and
//! resolves no path. The linker passes every check the program does, must be
//! position-independent and name no linker itself, and goes to a random base of its own in
//! a zone of its own (`random_start(INTERP_BASE, r)`, a third random number), so the two
//! never meet. The first thread then starts at **the linker's** entry point, with the
//! address of the program's ELF header in memory in `rsi` and the program's entry point in
//! `rdx` ([`Loaded::linked`]): the linker reads the program's headers there, relocates the
//! program and itself, and jumps to the program. The kernel builds no auxiliary vector.
//! Three refusals have a message of their own (`process::prepare` logs them): a file that
//! names a linker and is given none, a linker that is not such a file, and a program whose
//! headers lie in no loaded segment (the linker could not read them). A second file given
//! with a program that names no linker is not read. The main stack's size is the
//! program's; what the linker's file asks for is ignored.
//!
//! **Copied or shared** (invariants M6 and J13). A segment is *copied* unless it can be
//! shared: every page of it gets a freshly allocated, zeroed frame, charged to the job the
//! program is loaded for, into which the file bytes are copied (so neither alignment of the
//! file offsets nor `memsz > filesz` needs special casing). A segment is *shared* (its
//! pages are the file's own, mapped in place, nothing copied and nothing charged but the
//! page tables and one mapping record) when all of this holds:
//!
//! - the source says its pages may be mapped ([`ElfSource::shared`]: a memory object whose
//!   handle `spawn` found with `EXECUTE` and `MAP`, so a file of the system image; never a
//!   byte slice, never an object given without those rights);
//! - the segment is not writable;
//! - it has as many bytes in memory as in the file (`memsz == filesz`: nothing of it is
//!   zero-filled, so no page of it would have to show zeroes where the file has bytes);
//! - its file offset and its address are congruent modulo the page size (so each of its
//!   pages is one page of the file).
//!
//! Failing any of them it is copied, as is any segment the object will not let be mapped
//! right now (an executable mapping while the object is mapped writable somewhere, which
//! only a test build's objects can be). A shared segment's first and last page show the
//! file's neighbouring bytes, as on Linux. Its mapping record is the loader's
//! (`AddressSpace::map_loaded`): to the program its pages are pages it was loaded with, as
//! the copied ones are, so no call unmaps or replaces them, and they are read-only or
//! executable and never writable (`vm_protect` has nothing to take). The record holds the
//! object, so the file's pages live as long as any process runs them.
//!
//! Either way a page is mapped user-accessible, writable only if the segment is, and
//! no-execute unless it is executable.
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
//! An image is read from its source ([`ElfSource`]: a byte slice for the boot modules and the
//! kernel tests, the memory object `spawn` names) where it is needed, never copied whole: the
//! ELF header first, then the headers it names (at most `sumi_elf::HEADERS_MAX`, 64 KiB, into
//! a buffer charged to the job the image is loaded for and freed before the next file's is
//! read), then each copied page's file bytes straight into that page's new frame. The headers
//! are parsed against the source's length read once (`sumi_elf::parse_headers`), so every
//! later read lies inside it; a read the source refuses anyway fails the load
//! ([`LoadError::Unreadable`]).

use alloc::sync::Arc;
use alloc::vec::Vec;

use sumi_abi::{Error, layout};
use sumi_elf::{EHDR_SIZE, ElfError, ElfImage, ElfKind, Segment};
use x86_64::structures::paging::PageTableFlags;
use x86_64::{PhysAddr, VirtAddr};

use crate::boot;
use crate::mm::heap;
use crate::mm::vmm::{Access, AddressSpace, MapError};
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

    /// The memory object that holds the image from its first byte, if the loader may map
    /// the image's read-only and executable segments straight from its pages instead of
    /// copying them (see the module docs, "Copied or shared"). `None`, the default: every
    /// segment is copied.
    fn shared(&self) -> Option<&Arc<MemoryObject>> {
        None
    }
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

/// A source by reference is a source (so that a test hands a byte slice in as a run-time
/// linker's file).
#[cfg(feature = "ktest")]
impl<T: ElfSource + ?Sized> ElfSource for &T {
    fn len(&self) -> u64 {
        (**self).len()
    }

    fn read(&self, offset: u64, dst: &mut [u8]) -> Result<(), LoadError> {
        (**self).read(offset, dst)
    }

    fn shared(&self) -> Option<&Arc<MemoryObject>> {
        (**self).shared()
    }
}

/// The image `spawn` names through a handle: read as any memory object is, and, if
/// `share` (the handle holds `EXECUTE` and `MAP`: a file of the system image, a slice of it,
/// or in a test build an object the test gave the right on), its pages may be mapped into
/// the program in place of a copy. Only pages that are frames of RAM, all there for the
/// object's whole life, are: never a fill-on-touch object's.
pub struct Image<'a> {
    pub object: &'a Arc<MemoryObject>,
    pub share: bool,
}

impl ElfSource for Image<'_> {
    fn len(&self) -> u64 {
        self.object.size()
    }

    fn read(&self, offset: u64, dst: &mut [u8]) -> Result<(), LoadError> {
        ElfSource::read(&**self.object, offset, dst)
    }

    fn shared(&self) -> Option<&Arc<MemoryObject>> {
        Some(self.object).filter(|object| self.share && object.has_all_frames())
    }
}

/// A program loaded by [`load`], not started.
pub struct Loaded {
    /// Its address space: the image's segments, its run-time linker's if it has one, and
    /// the main stack's mapping.
    pub space: AddressSpace,
    /// Where it starts running: the entry point of its run-time linker, plus the linker's
    /// base, if its file names one; else the file's own entry point, plus `base`.
    pub entry: u64,
    /// What the first thread finds in `rsi` and `rdx`. With a run-time linker: the address
    /// of the program's ELF header in memory (`base` plus the address of the segment that
    /// holds the file from its first byte) and the program's entry point (plus `base`).
    /// Without one: zeros.
    pub linked: [u64; 2],
    /// The base the image was loaded at: random for a position-independent file, 0 for a
    /// fixed-address one. The tests read it.
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))]
    pub base: u64,
    /// The base its run-time linker was loaded at, if it has one. The tests read it.
    #[cfg_attr(not(feature = "ktest"), allow(dead_code))]
    pub linker_base: Option<u64>,
    /// Where the main stack ends: the first thread's stack pointer. Page aligned.
    pub stack_top: u64,
}

/// [`load_linked`] with no run-time linker to give: a file that names one does not load.
#[cfg_attr(not(feature = "ktest"), allow(dead_code))] // the tests' short form
pub fn load<S: ElfSource + ?Sized>(job: &Arc<Job>, elf: &S) -> Result<Loaded, LoadError> {
    load_linked(job, elf, None)
}

/// Builds the address space for the image `elf` holds (segments and main stack: see the
/// module docs), charged to `job`, without starting anything. `interp` is the run-time
/// linker's file, loaded with it if `elf` names one (and not read if it names none). On error
/// nothing is left allocated or charged.
pub fn load_linked<S: ElfSource + ?Sized>(
    job: &Arc<Job>,
    elf: &S,
    interp: Option<&dyn ElfSource>,
) -> Result<Loaded, LoadError> {
    let image = read_headers(job, elf)?;
    let limit = match image.kind {
        ElfKind::Exec => layout::EXEC_END,
        ElfKind::Dyn => layout::IMAGE_SPAN_MAX,
    };
    if span(&image) > limit {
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
    // The run-time linker of a file that names one: its headers, and where in the program
    // (as the file counts addresses) the program's own headers are.
    let linker = match (image.interp, interp) {
        (false, _) => None,
        (true, None) => return Err(LoadError::Elf(ElfError::NeedsInterpreter)),
        (true, Some(source)) => {
            let not_plain = LoadError::Elf(ElfError::LinkerNotPlain);
            // Whatever makes its file no program makes it no linker: one message for all.
            let linker = read_headers(job, source).map_err(|e| match e {
                LoadError::Elf(_) => not_plain,
                e => e,
            })?;
            if linker.kind != ElfKind::Dyn
                || linker.interp
                || span(&linker) > layout::INTERP_SPAN_MAX
            {
                return Err(not_plain);
            }
            let headers = image
                .headers_vaddr
                .ok_or(LoadError::Elf(ElfError::HeadersNotLoaded))?;
            Some((source, linker, headers))
        }
    };
    let [r_image, r_stack, r_linker] = random_numbers();
    let base = match image.kind {
        ElfKind::Exec => 0,
        // The highest base plus the largest span ends below the linker's zone
        // (`zones_do_not_overlap`).
        ElfKind::Dyn => layout::random_start(layout::IMAGE_BASE, r_image),
    };
    // The program's own, whatever its linker's file asks for.
    let stack_size = sumi_elf::main_stack_size(&image);
    let stack_top = layout::stack_top(r_stack);
    // Dropping `space` on an early return frees whatever was mapped so far.
    let mut space = AddressSpace::new_user(job).ok_or(LoadError::OutOfMemory)?;
    for seg in &image.segments {
        load_segment(&mut space, elf, seg, base)?;
    }
    let (entry, linked, linker_base) = match linker {
        None => (base + image.entry, [0, 0], None),
        Some((source, linker, headers)) => {
            // In a zone of its own: the highest base plus the largest span ends below the
            // heap's zone, and no image reaches up to it (`zones_do_not_overlap`).
            let linker_base = layout::random_start(layout::INTERP_BASE, r_linker);
            for seg in &linker.segments {
                load_segment(&mut space, source, seg, linker_base)?;
            }
            (
                linker_base + linker.entry,
                [base + headers, base + image.entry],
                Some(linker_base),
            )
        }
    };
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
        entry,
        linked,
        base,
        linker_base,
        stack_top,
    })
}

/// How much address space `image` spans from address 0 (its load base, for a
/// position-independent file) to the end of its last segment.
fn span(image: &ElfImage) -> u64 {
    // `parse_headers` guarantees vaddr + memsz <= USER_TOP for every segment, so no sum
    // overflows.
    let end = image.segments.iter().map(|s| s.vaddr + s.memsz).max();
    end.unwrap_or(0)
}

/// Three random numbers from the kernel's generator: one for the image's base, one for the
/// main stack's top, one for the run-time linker's base (drawn for every load, used only
/// for a program that has a linker). The bytes are wiped once read: where a program lies is
/// its secret.
fn random_numbers() -> [u64; 3] {
    let mut bytes = [0u8; 24];
    random::fill(&mut bytes);
    let mut numbers = [0u64; 3];
    for (n, b) in numbers.iter_mut().zip(bytes.as_chunks::<8>().0) {
        *n = u64::from_le_bytes(*b);
    }
    random::wipe(&mut bytes);
    numbers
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

/// Puts `seg` of the image `elf` holds into `space`, `base` above where the file says:
/// shared from the file's own pages if it can be (see the module docs, "Copied or shared"),
/// else copied.
fn load_segment<S: ElfSource + ?Sized>(
    space: &mut AddressSpace,
    elf: &S,
    seg: &Segment,
    base: u64,
) -> Result<(), LoadError> {
    if let Some(object) = elf.shared()
        && may_share(seg)
        && share_segment(space, object, seg, base)?
    {
        return Ok(());
    }
    copy_segment(space, elf, seg, base)
}

/// Whether `seg` may be mapped from its file's pages (plan 7.7 Review Focus 1): only a
/// segment the program can never write, of which nothing is zero-filled (as many bytes in
/// memory as in the file: a page mapped from the file would show the file's next bytes
/// where the program expects zeroes), and whose bytes lie at the same place within a page
/// in the file as in memory (else no page of the file is a page of the segment).
fn may_share(seg: &Segment) -> bool {
    !seg.writable && seg.filesz == seg.memsz && seg.file_offset % PAGE_SIZE == seg.vaddr % PAGE_SIZE
}

/// Maps every page `seg` touches straight from `object`, which holds the file from its
/// first byte: read-only, or executable if the segment is, never writable, as a record of
/// the loader's (`AddressSpace::map_loaded`). Nothing is copied, and only the record and
/// the page tables are charged, to the job of `space`. `seg` passed [`may_share`], so the
/// page of `object` that holds the segment's first byte is the page of the segment's first
/// address, and so on to its last; the first and the last page show whatever else of the
/// file lies in them.
///
/// `Ok(false)`, and nothing changed, if the object will not be mapped so (an executable
/// mapping of an object that is mapped writable, being written or pinned: the segment is
/// then copied, as from any object that is not shared).
fn share_segment(
    space: &mut AddressSpace,
    object: &Arc<MemoryObject>,
    seg: &Segment,
    base: u64,
) -> Result<bool, LoadError> {
    // As in `copy_segment`: no sum overflows, and the base is page aligned.
    let vaddr = base + seg.vaddr;
    let start = vaddr & !(PAGE_SIZE - 1);
    let end = (vaddr + seg.memsz).next_multiple_of(PAGE_SIZE);
    let access = if seg.executable {
        Access::ReadExecute
    } else {
        Access::Read
    };
    // The range is free (the address space is new, no two segments share a page, and the
    // program and its linker lie in zones of their own) and inside the object (the object
    // is whole pages and `parse_headers` checked the segment's bytes against its length):
    // so `Invalid` is the object's refusal to be mapped executable now.
    match space.map_loaded(
        start,
        object,
        seg.file_offset / PAGE_SIZE,
        (end - start) / PAGE_SIZE,
        access,
    ) {
        Ok(()) => Ok(true),
        Err(Error::Invalid) => Ok(false),
        // No room for the record or a page table; or the calling thread was killed: its
        // spawn fails, as any call of it does now.
        Err(_) => Err(LoadError::OutOfMemory),
    }
}

/// Maps every page `seg` touches, `base` above where the file says, reading its file bytes
/// from `elf` into the new frames.
fn copy_segment<S: ElfSource + ?Sized>(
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
    use crate::user::test_hooks::{image_file, naming_a_linker};
    use crate::user::{
        TEST_BAD_PTR_ELF, TEST_DEEP_MAIN_ELF, TEST_EXIT_ZERO_ELF, TEST_EXIT_ZERO_EXEC_ELF,
        TEST_INTERP_STUB_ELF, TEST_RELRO_WRITE_ELF, TEST_STACK_BIG_ELF, TEST_STACK_SMALL_ELF,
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

    /// `elf` with its run-time linker `interp`, loaded for `job` and not started.
    fn load_with(job: &Arc<Job>, elf: &[u8], interp: &[u8]) -> Result<Loaded, LoadError> {
        load_linked(job, elf, Some(&interp as &dyn ElfSource))
    }

    /// Starts `elf` with its run-time linker `interp` in `job`, with the debug log as its
    /// only bootstrap handle.
    fn spawn_with(
        job: &Arc<Job>,
        elf: &[u8],
        interp: &[u8],
        name: &str,
    ) -> Result<Arc<crate::user::process::Process>, SpawnError> {
        crate::user::process::spawn_linked(
            job,
            elf,
            Some(&interp as &dyn ElfSource),
            name,
            alloc::vec![(
                crate::object::Object::DebugLog,
                crate::object::DEBUG_LOG_RIGHTS
            )],
            b"debug_log\0",
        )
        .map(|(_, process)| process)
    }

    /// Asserts that `elf` (with the run-time linker `interp`, if any) does not start in a
    /// job of its own, as `refused`, which is `Invalid` to the caller; that the log names
    /// the program and says why (`line`); and that nothing is left.
    fn assert_refused(elf: &[u8], interp: Option<&[u8]>, refused: ElfError, line: &str) {
        let job = job_of_frames(1024);
        let mut result = None;
        let log = crate::klog::capture(|| {
            result = Some(match interp {
                Some(interp) => spawn_with(&job, elf, interp, "prog").err(),
                None => spawn_with_log(&job, elf, "prog").err(),
            });
        });
        let refused = SpawnError::Elf(refused);
        assert_eq!(result, Some(Some(refused)));
        assert_eq!(sumi_abi::Error::from(refused), sumi_abi::Error::Invalid);
        assert!(
            log.contains(&alloc::format!("user prog: {line}\n")),
            "captured log:\n{log}"
        );
        assert!(job.pids().is_empty());
        assert_eq!(job.usage(), JobLimits::default());
    }

    const NO_LINKER: &str = "needs a run-time linker, and none was given";
    const NOT_PLAIN: &str =
        "its run-time linker is not a position-independent file without a linker of its own";
    const NO_HEADERS: &str =
        "its headers are not in a loaded segment; a run-time linker could not read them";

    ktest!(missing_linker_refused_with_message, {
        // A file that names a run-time linker does not start when none is given, and the
        // log says why. The file: `exit_zero` with its `PT_PHDR` header turned into
        // `PT_INTERP` (`naming_a_linker`).
        let elf = naming_a_linker(TEST_EXIT_ZERO_ELF);
        assert_refused(&elf, None, ElfError::NeedsInterpreter, NO_LINKER);
        // The file as built names none, starts, and logs no such line; and a second file
        // given with it is not read (it is no ELF file at all).
        let job = job_of_frames(1024);
        let log = crate::klog::capture(|| {
            assert_eq!(
                run_program(&job, TEST_EXIT_ZERO_ELF, "exit_zero"),
                ExitStatus::Exited(0)
            );
            let process =
                spawn_with(&job, TEST_EXIT_ZERO_ELF, b"no linker", "exit_zero").expect("it starts");
            assert_eq!(process.wait_exit(), ExitStatus::Exited(0));
        });
        assert!(!log.contains("run-time linker"), "log:\n{log}");
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(linker_must_be_plain_pie, {
        // The second file must be a program file of the position-independent kind that
        // names no linker itself, spanning at most 1 GiB: anything else is refused with one
        // message, and nothing is left.
        let elf = naming_a_linker(TEST_EXIT_ZERO_ELF);
        let refuse =
            |interp: &[u8]| assert_refused(&elf, Some(interp), ElfError::LinkerNotPlain, NOT_PLAIN);
        // A fixed-address file.
        refuse(TEST_EXIT_ZERO_EXEC_ELF);
        // One that names a linker of its own.
        refuse(&naming_a_linker(TEST_INTERP_STUB_ELF));
        // No ELF file; an ELF header and nothing else; a file cut short.
        refuse(b"#!/sys/bin/fude\n");
        refuse(&TEST_INTERP_STUB_ELF[..64]);
        refuse(&TEST_INTERP_STUB_ELF[..100]);
        // A file the loader would refuse as a program: writable and executable.
        let mut wx = one_segment(3, 0x1000, PAGE_SIZE);
        wx[68..72].copy_from_slice(&7u32.to_le_bytes());
        refuse(&wx);
        // One page over the most a linker may span; the most itself loads (its one segment
        // is the last page of the span).
        refuse(&one_segment(3, layout::INTERP_SPAN_MAX, PAGE_SIZE));
        let job = job_of_frames(1024);
        let widest = one_segment(3, layout::INTERP_SPAN_MAX - PAGE_SIZE, PAGE_SIZE);
        let loaded = load_with(&job, &elf, &widest).expect("it loads");
        let linker_base = loaded.linker_base.expect("a linker");
        assert_eq!(
            loaded.entry,
            linker_base + layout::INTERP_SPAN_MAX - PAGE_SIZE
        );
        assert!(loaded.entry < layout::HEAP_BASE);
        drop(loaded);
        assert_eq!(job.usage(), JobLimits::default());

        // The program's own headers must be in memory for the linker to read: a program
        // whose first segment does not start at the file's first byte is refused (its
        // segment's file offset moved up a page), with or without a good linker... and
        // without one, the missing linker is what the log names.
        let mut hidden = elf.clone();
        let phoff = u64::from_le_bytes(hidden[32..40].try_into().unwrap()) as usize;
        let phnum = usize::from(u16::from_le_bytes(hidden[56..58].try_into().unwrap()));
        let first = (0..phnum)
            .map(|i| phoff + 56 * i)
            .find(|&p| {
                u32::from_le_bytes(hidden[p..p + 4].try_into().unwrap()) == 1
                    && u64::from_le_bytes(hidden[p + 8..p + 16].try_into().unwrap()) == 0
            })
            .expect("a segment from the file's first byte");
        hidden[first + 8..first + 16].copy_from_slice(&PAGE_SIZE.to_le_bytes());
        let image = sumi_elf::parse(&hidden).expect("still a program file");
        assert_eq!(image.headers_vaddr, None);
        assert_refused(
            &hidden,
            Some(TEST_INTERP_STUB_ELF),
            ElfError::HeadersNotLoaded,
            NO_HEADERS,
        );
        assert_refused(&hidden, None, ElfError::NeedsInterpreter, NO_LINKER);
        // A bad linker is named before the program's headers are looked for.
        assert_refused(
            &hidden,
            Some(TEST_EXIT_ZERO_EXEC_ELF),
            ElfError::LinkerNotPlain,
            NOT_PLAIN,
        );
    });

    /// The zone a run-time linker's base lies in.
    fn linker_zone() -> core::ops::Range<u64> {
        layout::INTERP_BASE..layout::INTERP_BASE + RANDOM_PAGES * PAGE_SIZE
    }

    /// The zone a position-independent program's base lies in.
    fn image_zone() -> core::ops::Range<u64> {
        IMAGE_BASE..IMAGE_BASE + RANDOM_PAGES * PAGE_SIZE
    }

    /// Asserts that every page of every segment of `elf` is mapped at `base` in `space`
    /// with its segment's access.
    fn assert_segments(space: &AddressSpace, elf: &[u8], base: u64) {
        let image = sumi_elf::parse(elf).expect("parses");
        for seg in &image.segments {
            let expected = match (seg.executable, seg.writable) {
                (true, _) => USER_RX,
                (false, false) => USER_RO,
                (false, true) => USER_RW,
            };
            let start = base + seg.vaddr;
            for page in (start & !(PAGE_SIZE - 1)..start + seg.memsz).step_by(PAGE_SIZE as usize) {
                assert_eq!(flags(space, page), Some(expected), "page {page:#x}");
            }
        }
    }

    ktest!(linker_gets_header_and_entry, {
        // A program that names a run-time linker is loaded with the linker the starter
        // gave, each at a random base in a zone of its own, and the first thread starts in
        // the linker: with the address of the program's ELF header in `rsi` and the
        // program's entry point in `rdx` (amendment A3: by `load`'s result and by how the
        // run ends, since the stub can log nothing without taking the program's handles).
        let stub = sumi_elf::parse(TEST_INTERP_STUB_ELF).expect("parses");
        assert_eq!((stub.kind, stub.interp), (sumi_elf::ElfKind::Dyn, false));
        let job = job_of_frames(4096);
        for program in [TEST_EXIT_ZERO_ELF, TEST_STACK_SMALL_ELF] {
            let elf = naming_a_linker(program);
            let image = sumi_elf::parse(&elf).expect("parses");
            // What Sumi's linker scripts lay out: the headers in the first segment.
            assert_eq!(image.headers_vaddr, Some(0));
            let mut loaded = load_with(&job, &elf, TEST_INTERP_STUB_ELF).expect("it loads");
            // (a) `load`'s result: where each file is, and the three entry values.
            let linker_base = loaded.linker_base.expect("a linker");
            assert!(image_zone().contains(&loaded.base), "{:#x}", loaded.base);
            assert!(linker_zone().contains(&linker_base), "{linker_base:#x}");
            assert_eq!(linker_base % PAGE_SIZE, 0);
            assert_eq!(loaded.entry, linker_base + stub.entry);
            assert_eq!(
                loaded.linked,
                [loaded.base, loaded.base + image.entry],
                "the program's header and its entry point"
            );
            assert_segments(&loaded.space, &elf, loaded.base);
            assert_segments(&loaded.space, TEST_INTERP_STUB_ELF, linker_base);
            // The header is where `rsi` says, readable from user mode.
            assert_eq!(flags(&loaded.space, loaded.linked[0]), Some(USER_RO));
            assert_eq!(
                &page_bytes(&loaded.space, loaded.linked[0])[..4],
                b"\x7fELF"
            );
            // The main stack is the program's: 8 MiB by default, the 64 KiB `stack_small`
            // asks for; what the linker's file asks for is not read (below).
            let stack = sumi_elf::main_stack_size(&image);
            let top = loaded.stack_top;
            assert_eq!(loaded.space.main_stack(), Some(top - stack..top));
            assert_eq!(loaded.space.fill(VirtAddr::new(top - 8), true), Ok(()));
            drop(loaded);
        }
        assert_eq!(
            sumi_elf::main_stack_size(&sumi_elf::parse(TEST_STACK_SMALL_ELF).unwrap()),
            STACK_MIN
        );
        // A linker whose file asks for a small stack: the program's default stays.
        let elf = naming_a_linker(TEST_EXIT_ZERO_ELF);
        let loaded = load_with(&job, &elf, TEST_STACK_SMALL_ELF).expect("it loads");
        let top = loaded.stack_top;
        assert_eq!(loaded.space.main_stack(), Some(top - STACK_DEFAULT..top));
        drop(loaded);
        assert_eq!(job.usage(), JobLimits::default());

        // (b) The run ends as the program does: the stub found the ELF magic at `rsi` (else
        // 61), `rdx` within the program (62), every other register zero (63) and the stack
        // pointer on a page boundary (64), and jumped to `rdx`. `spawn_rules` without the
        // handles it wants ends with 100, having read its bootstrap message: the linker
        // took nothing of it.
        let run = |elf: &[u8], name: &str| {
            let process = spawn_with(&job, elf, TEST_INTERP_STUB_ELF, name).expect("it starts");
            process.wait_exit()
        };
        assert_eq!(run(&elf, "exit_zero"), ExitStatus::Exited(0));
        let rules = naming_a_linker(crate::user::TEST_SPAWN_RULES_ELF);
        assert_eq!(run(&rules, "spawn_rules"), ExitStatus::Exited(100));
        assert_eq!(
            run_program(&job, crate::user::TEST_SPAWN_RULES_ELF, "spawn_rules"),
            ExitStatus::Exited(100),
            "as without a linker"
        );
        // (c) The linker was entered, not the program, and `rsi` is this program's header:
        // a number stored in the header's last padding byte, which nothing else reads, is
        // what the stub ends with, without running the program.
        let mut marked = elf.clone();
        marked[15] = 77;
        assert_eq!(run(&marked, "exit_zero"), ExitStatus::Exited(77));
        marked[15] = 78;
        assert_eq!(run(&marked, "exit_zero"), ExitStatus::Exited(78));
        // Without the header naming a linker the same file runs as it is: 0.
        let mut plain = TEST_EXIT_ZERO_ELF.to_vec();
        plain[15] = 77;
        assert_eq!(
            run_program(&job, &plain, "exit_zero"),
            ExitStatus::Exited(0)
        );
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(two_bases_differ, {
        // Invariant M9: the program, its run-time linker and the main stack each get a
        // random number of their own. Twenty loads: every base in its zone, no value
        // twice, and the linker does not follow the program at one distance.
        let elf = naming_a_linker(TEST_EXIT_ZERO_ELF);
        let job = job_of_frames(4096);
        let mut seen: Vec<(u64, u64, u64)> = Vec::new();
        for _ in 0..20 {
            let loaded = load_with(&job, &elf, TEST_INTERP_STUB_ELF).expect("it loads");
            let linker_base = loaded.linker_base.expect("a linker");
            assert!(image_zone().contains(&loaded.base), "{:#x}", loaded.base);
            assert!(linker_zone().contains(&linker_base), "{linker_base:#x}");
            assert!(
                seen.iter().all(|&(base, linker, top)| base != loaded.base
                    && linker != linker_base
                    && top != loaded.stack_top),
                "a value came twice: {seen:x?}"
            );
            seen.push((loaded.base, linker_base, loaded.stack_top));
        }
        let distance = |&(base, linker, _): &(u64, u64, u64)| linker - base;
        let first = distance(&seen[0]);
        assert!(seen.iter().filter(|s| distance(s) != first).count() >= 18);
        // Neither stays in one corner of its zone: they differ above the low 2^20 pages.
        let high = |v: u64| v >> 32;
        assert!(seen.iter().any(|s| high(s.0) != high(seen[0].0)));
        assert!(seen.iter().any(|s| high(s.1) != high(seen[0].1)));
        // The linker's number is not the program's or the stack's: the page offsets
        // inside their zones differ.
        assert!(
            seen.iter()
                .any(|s| s.1 - layout::INTERP_BASE != s.0 - IMAGE_BASE)
        );
        // A program without a linker has no linker base, and its entry values are zero.
        let loaded = load(&job, TEST_EXIT_ZERO_ELF).expect("it loads");
        assert_eq!((loaded.linker_base, loaded.linked), (None, [0, 0]));
        drop(loaded);
        // And it runs wherever the two fall.
        for _ in 0..4 {
            let process =
                spawn_with(&job, &elf, TEST_INTERP_STUB_ELF, "exit_zero").expect("it starts");
            assert_eq!(process.wait_exit(), ExitStatus::Exited(0));
        }
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(no_linker_registers_are_zero, {
        // A program without a run-time linker starts with `rsi` and `rdx` zero, like every
        // other register but the stack pointer (which is on a page boundary): the stub, run
        // as a plain program, ends with 70 (71 if any register held something).
        let job = job_of_frames(1024);
        assert_eq!(
            run_program(&job, TEST_INTERP_STUB_ELF, "interp_stub"),
            ExitStatus::Exited(70)
        );
        // The same stub as a linker is entered otherwise (61 to 64 if not), and the program
        // it jumps to ends as it does.
        let elf = naming_a_linker(TEST_EXIT_ZERO_ELF);
        let process = spawn_with(&job, &elf, TEST_INTERP_STUB_ELF, "exit_zero").expect("starts");
        assert_eq!(process.wait_exit(), ExitStatus::Exited(0));
        drop(process);
        assert_eq!(job.usage(), JobLimits::default());
    });

    /// Whether `seg` is one the loader shares when it may (its rule, written again).
    fn shareable(seg: &sumi_elf::Segment) -> bool {
        !seg.writable
            && seg.filesz == seg.memsz
            && seg.file_offset % PAGE_SIZE == seg.vaddr % PAGE_SIZE
    }

    /// The pages `seg` takes at `base`: the addresses of their first bytes.
    fn pages_of(seg: &sumi_elf::Segment, base: u64) -> impl Iterator<Item = u64> {
        let start = base + seg.vaddr;
        (start & !(PAGE_SIZE - 1)..start + seg.memsz).step_by(PAGE_SIZE as usize)
    }

    /// How many page tables below the top one the pages of `elf`'s segments need at
    /// `base`: one for each 2 MiB, 1 GiB and 512 GiB stretch they touch.
    fn tables(elf: &[u8], base: u64) -> u64 {
        let image = sumi_elf::parse(elf).expect("parses");
        let mut count = 0;
        for shift in [21, 30, 39] {
            let mut seen: Vec<u64> = Vec::new();
            for seg in &image.segments {
                for page in pages_of(seg, base) {
                    if !seen.contains(&(page >> shift)) {
                        seen.push(page >> shift);
                    }
                }
            }
            count += seen.len() as u64;
        }
        count
    }

    ktest!(executable_object_is_shared, {
        // Invariants M6 and J13: from an object the loader may share (the starter's handle
        // had `EXECUTE` and `MAP`: a file of the system image), every segment the program
        // cannot write is mapped from the file's own pages. The file here is a slice that
        // starts at page 3 of its parent, as a file in the image does. The same file
        // without the right is copied whole, as before.
        let elf = crate::user::TEST_RANGE_RULES_ELF;
        let image = sumi_elf::parse(elf).expect("parses");
        let holder = job_of_frames(4096);
        let (parent, file) = image_file(&holder, elf, 3);
        assert_eq!(file.slice_of().map(|(_, first, _)| first), Some(3));
        let held = holder.usage();
        let shared_pages: u64 = image
            .segments
            .iter()
            .filter(|s| shareable(s))
            .map(|s| pages_of(s, 0).count() as u64)
            .sum();
        let all_pages: u64 = image
            .segments
            .iter()
            .map(|s| pages_of(s, 0).count() as u64)
            .sum();
        let text_pages: u64 = image
            .segments
            .iter()
            .filter(|s| s.executable)
            .map(|s| pages_of(s, 0).count() as u64)
            .sum();
        let records = image.segments.iter().filter(|s| shareable(s)).count();
        // Code, read-only data and writable data, and the first two are shareable.
        assert!(text_pages >= 1 && shared_pages > text_pages && all_pages > shared_pages);
        assert!(
            image.segments.iter().all(|s| s.writable || shareable(s)),
            "what Sumi's linker scripts lay out"
        );
        let in_parent = |frame: PhysAddr| {
            (0..parent.page_count()).any(|page| parent.frame(page) == frame.align_down(PAGE_SIZE))
        };

        // Copied: no page of the program is a page of the file.
        let job_c = job_of_frames(4096);
        let copied = load_linked(
            &job_c,
            &Image {
                object: &file,
                share: false,
            },
            None,
        )
        .expect("it loads");
        assert_eq!(file.mappings(), 0);
        for seg in &image.segments {
            for page in pages_of(seg, copied.base) {
                let (frame, _) = copied.space.translate(VirtAddr::new(page)).expect("mapped");
                assert!(!in_parent(frame), "page {page:#x} is the file's");
            }
        }
        assert_segments(&copied.space, elf, copied.base);
        let frames_c = job_c.usage().frames;
        let overhead_c = frames_c - all_pages - tables(elf, copied.base);

        // Shared, twice: each shareable page is the file's page, in both programs; each
        // writable page is a frame of the program's own.
        let job_s = job_of_frames(4096);
        let source = Image {
            object: &file,
            share: true,
        };
        let first = load_linked(&job_s, &source, None).expect("it loads");
        let frames_s = job_s.usage().frames;
        let kernel_s = job_s.usage().kernel_bytes;
        let job_t = job_of_frames(4096);
        let second = load_linked(&job_t, &source, None).expect("it loads");
        assert_eq!(file.mappings(), 2 * records);
        assert_eq!((file.writable(), parent.mappings()), (0, 2 * records));
        for seg in &image.segments {
            for (i, page) in pages_of(seg, 0).enumerate() {
                let at = |loaded: &Loaded| {
                    let (frame, _) = loaded
                        .space
                        .translate(VirtAddr::new(loaded.base + page))
                        .expect("mapped");
                    frame
                };
                let (one, two) = (at(&first), at(&second));
                if shareable(seg) {
                    // The file's page with the segment's bytes: page 3 of the parent is
                    // the file's first.
                    let file_page = seg.file_offset / PAGE_SIZE + i as u64;
                    assert_eq!(one, file.frame(file_page), "page {page:#x}");
                    assert_eq!(one, parent.frame(3 + file_page));
                    assert_eq!(one, two, "one frame in both programs");
                } else {
                    assert!(!in_parent(one) && !in_parent(two), "page {page:#x}");
                    assert_ne!(one, two, "a writable page of each program's own");
                }
            }
        }
        // Never writable, executable only where the file says so.
        assert_segments(&first.space, elf, first.base);
        assert_segments(&second.space, elf, second.base);
        // The same bytes as the copy, page for page.
        for seg in &image.segments {
            for page in pages_of(seg, 0) {
                if !shareable(seg) || page + PAGE_SIZE > seg.vaddr + seg.memsz || page < seg.vaddr {
                    // A shared segment's first and last page also show the file's bytes
                    // around it, which a copy leaves zero.
                    continue;
                }
                assert!(
                    page_bytes(&first.space, first.base + page)
                        == page_bytes(&copied.space, copied.base + page),
                    "page {page:#x}"
                );
            }
        }
        // The job pays for the page tables and for what was copied; a shared page costs
        // it no frame (it is the file's owner's: nothing more is charged there either).
        let overhead_s = frames_s - (all_pages - shared_pages) - tables(elf, first.base);
        assert_eq!(
            overhead_s, overhead_c,
            "{frames_s} frames shared, {frames_c} copied, {shared_pages} pages shared"
        );
        assert!(
            frames_s + text_pages <= frames_c + 3,
            "lower by the text's pages, up to three page tables"
        );
        // Its records are the job's kernel memory (which a job holds a page at a time, so
        // two more records seldom show).
        assert!(kernel_s >= job_c.usage().kernel_bytes);
        assert_eq!(holder.usage(), held);
        crate::arch::x86_64::serial::serial_println!(
            "executable_object_is_shared: {all_pages} pages, {shared_pages} shared ({text_pages} \
             of code) in {records} records; {frames_c} frames copied, {frames_s} shared; \
             {} and {kernel_s} kernel bytes",
            job_c.usage().kernel_bytes
        );

        // What holds the file's pages once the starter has closed its handles: the
        // program's mapping records. The frames are there, with the file's bytes, until
        // the last program that runs them is gone.
        let (va, frame) = {
            let seg = image.segments.iter().find(|s| s.executable).expect("code");
            let va = seg.vaddr & !(PAGE_SIZE - 1);
            (va, file.frame(seg.file_offset / PAGE_SIZE))
        };
        let bytes: Vec<u8> = page_bytes(&first.space, first.base + va).to_vec();
        drop((copied, source));
        drop((file, parent));
        assert_eq!(holder.usage().frames, held.frames, "the image lives");
        assert_eq!(
            first
                .space
                .translate(VirtAddr::new(first.base + va))
                .map(|(f, _)| f),
            Some(frame)
        );
        assert!(page_bytes(&first.space, first.base + va) == &bytes[..]);
        drop(first);
        assert_eq!(
            holder.usage().frames,
            held.frames,
            "one program still runs it"
        );
        assert!(page_bytes(&second.space, second.base + va) == &bytes[..]);
        // The last program ends: nothing is left charged to its job, and the image goes,
        // its frames freed by the object alone (the address space freed none of them:
        // the holder's count went down by exactly the image).
        drop(second);
        assert_eq!(job_s.usage(), JobLimits::default());
        assert_eq!(job_t.usage(), JobLimits::default());
        assert_eq!(job_c.usage(), JobLimits::default());
        assert_eq!(holder.usage(), JobLimits::default());
    });

    ktest!(shared_program_runs_and_leaves_nothing, {
        // Two programs at once from one file of an image, each sharing its code: both run
        // to their end, and then nothing is left charged to their jobs, no mapping counts
        // on the file, and no frame is lost or freed twice (the free count is as before).
        let holder = job_of_frames(4096);
        let (parent, file) = image_file(&holder, crate::user::TEST_DEEP_MAIN_ELF, 1);
        let source = Image {
            object: &file,
            share: true,
        };
        let run = || {
            let jobs = [job_of_frames(4096), job_of_frames(4096)];
            let started = jobs.each_ref().map(|job| {
                crate::user::process::spawn_linked(
                    job,
                    &source,
                    None,
                    "deep_main",
                    alloc::vec![],
                    b"",
                )
                .expect("it starts")
                .1
            });
            for process in &started {
                assert_eq!(process.wait_exit(), ExitStatus::Exited(0));
            }
            drop(started);
            for job in &jobs {
                assert!(job.pids().is_empty());
                assert_eq!(job.usage(), JobLimits::default());
            }
            assert_eq!((file.mappings(), parent.mappings()), (0, 0));
        };
        // Warm up (see `user_process_frees_its_memory`).
        run();
        let before = pmm::free_frames();
        let held = holder.usage();
        run();
        assert_eq!(pmm::free_frames(), before);
        assert_eq!(holder.usage(), held);
        // The file's bytes are as they were: no program wrote them.
        let mut bytes = alloc::vec![0u8; crate::user::TEST_DEEP_MAIN_ELF.len()];
        file.read(0, &mut bytes).expect("in range");
        assert!(bytes == crate::user::TEST_DEEP_MAIN_ELF);
    });

    /// A hand-made position-independent file of three pages (every byte `0xaa` but for
    /// what follows), with two segments. The first is the file's first 0x200 bytes at
    /// address 0, executable: the headers, and at 0x100 code that ends the program with
    /// the byte at address 0x2000 plus 256 times the byte at 0x2020. The second is the
    /// one under test, with `flags` (4 read-only, 6 writable), `filesz` bytes from
    /// `offset` in the file and `memsz` bytes in memory at `vaddr`; its first byte in the
    /// file is `0x5a`.
    fn tiny(flags: u32, offset: u64, vaddr: u64, filesz: u64, memsz: u64) -> Vec<u8> {
        let mut b = alloc::vec![0xaau8; 3 * PAGE_SIZE as usize];
        b[..64].fill(0);
        b[0..4].copy_from_slice(b"\x7fELF");
        (b[4], b[5], b[6]) = (2, 1, 1);
        b[16..18].copy_from_slice(&3u16.to_le_bytes());
        b[18..20].copy_from_slice(&62u16.to_le_bytes());
        b[24..32].copy_from_slice(&0x100u64.to_le_bytes());
        b[32..40].copy_from_slice(&64u64.to_le_bytes());
        b[54..56].copy_from_slice(&56u16.to_le_bytes());
        b[56..58].copy_from_slice(&2u16.to_le_bytes());
        let mut header = |at: usize, flags: u32, offset: u64, vaddr: u64, filesz: u64, memsz| {
            b[at..at + 56].fill(0);
            b[at..at + 4].copy_from_slice(&1u32.to_le_bytes());
            b[at + 4..at + 8].copy_from_slice(&flags.to_le_bytes());
            b[at + 8..at + 16].copy_from_slice(&offset.to_le_bytes());
            b[at + 16..at + 24].copy_from_slice(&vaddr.to_le_bytes());
            b[at + 32..at + 40].copy_from_slice(&filesz.to_le_bytes());
            b[at + 40..at + 48].copy_from_slice(&u64::to_le_bytes(memsz));
        };
        header(64, 5, 0, 0, 0x200, 0x200);
        header(120, flags, offset, vaddr, filesz, memsz);
        // lea rsi, [rip + 0x1ef9] (0x2000); movzx edi, byte [rsi]; movzx eax, byte
        // [rsi + 0x20]; shl eax, 8; or edi, eax; mov eax, 2 (exit); syscall; ud2.
        const CODE: [u8; 28] = [
            0x48, 0x8d, 0x35, 0xf9, 0x1e, 0x00, 0x00, 0x0f, 0xb6, 0x3e, 0x0f, 0xb6, 0x46, 0x20,
            0xc1, 0xe0, 0x08, 0x09, 0xc7, 0xb8, 0x02, 0x00, 0x00, 0x00, 0x0f, 0x05, 0x0f, 0x0b,
        ];
        assert_eq!(sumi_abi::SYS_EXIT, 2);
        b[0x100..0x100 + CODE.len()].copy_from_slice(&CODE);
        b[offset as usize] = 0x5a;
        b
    }

    ktest!(share_only_whole_file_pages, {
        // Plan 7.7 Review Focus 1: a segment is mapped from the file's pages only if the
        // program can never write it, nothing of it is zero-filled (`memsz == filesz`) and
        // its bytes lie at the same place within a page in the file as in memory. Any
        // other segment of a shareable file is copied, and reads as it always did: the
        // file's bytes, then zeros. Each file runs, and ends with what it read.
        let holder = job_of_frames(4096);
        let job = job_of_frames(4096);
        // What the test file's second segment is, whether it is shared, the access of its
        // pages, how the run ends, and the page of the file its first page would be.
        struct Case {
            what: &'static str,
            elf: Vec<u8>,
            shared: bool,
            flags: PageTableFlags,
            ends: i64,
        }
        let cases = [
            Case {
                what: "whole file pages",
                elf: tiny(4, 0x1000, 0x2000, 0x20, 0x20),
                shared: true,
                flags: USER_RO,
                // The page shows the file's bytes after the segment's: not zeros.
                ends: 0xaa5a,
            },
            Case {
                what: "zero-filled past its file bytes",
                elf: tiny(4, 0x1000, 0x2000, 0x10, 0x1800),
                shared: false,
                flags: USER_RO,
                ends: 0x5a,
            },
            Case {
                what: "one byte more in memory than in the file",
                elf: tiny(4, 0x1000, 0x2000, 0x20, 0x21),
                shared: false,
                flags: USER_RO,
                ends: 0x5a,
            },
            Case {
                what: "not at its address's place in a file page",
                elf: tiny(4, 0x1800, 0x2000, 0x20, 0x20),
                shared: false,
                flags: USER_RO,
                ends: 0x5a,
            },
            Case {
                what: "writable",
                elf: tiny(6, 0x1000, 0x2000, 0x20, 0x20),
                shared: false,
                flags: USER_RW,
                ends: 0x5a,
            },
        ];
        for case in &cases {
            let what = case.what;
            let (parent, file) = image_file(&holder, &case.elf, 2);
            let source = Image {
                object: &file,
                share: true,
            };
            let image = sumi_elf::parse(&case.elf).expect("a program file");
            let seg = &image.segments[1];
            assert_eq!(shareable(seg), case.shared, "{what}");
            let loaded = load_linked(&job, &source, None).expect("it loads");
            // The first segment is shared in every case: the rule is each segment's own.
            let frame_at = |va: u64| {
                loaded
                    .space
                    .translate(VirtAddr::new(loaded.base + va))
                    .map(|(frame, _)| frame)
            };
            assert_eq!(frame_at(0), Some(file.frame(0)), "{what}");
            assert_eq!(flags(&loaded.space, loaded.base), Some(USER_RX), "{what}");
            for page in pages_of(seg, 0) {
                assert_eq!(
                    flags(&loaded.space, loaded.base + page),
                    Some(case.flags),
                    "{what}: page {page:#x}"
                );
                let frame = frame_at(page).expect("mapped");
                let theirs = (0..parent.page_count()).any(|p| parent.frame(p) == frame);
                assert_eq!(theirs, case.shared, "{what}: page {page:#x}");
            }
            let bytes = page_bytes(&loaded.space, loaded.base + 0x2000);
            assert_eq!(bytes[0], 0x5a, "{what}");
            if case.shared {
                assert_eq!(frame_at(0x2000), Some(file.frame(1)), "{what}");
                assert_eq!(file.mappings(), 2, "{what}");
            } else {
                // The file's bytes, then zeros to the end of the segment's last page.
                let filesz = seg.filesz as usize;
                assert!(bytes[1..filesz].iter().all(|&b| b == 0xaa), "{what}");
                assert!(bytes[filesz..].iter().all(|&b| b == 0), "{what}");
                for page in pages_of(seg, 0).skip(1) {
                    let bytes = page_bytes(&loaded.space, loaded.base + page);
                    assert!(bytes.iter().all(|&b| b == 0), "{what}: page {page:#x}");
                }
                assert_eq!(file.mappings(), 1, "{what}");
            }
            drop(loaded);
            assert_eq!(file.mappings(), 0, "{what}");
            let process =
                crate::user::process::spawn_linked(&job, &source, None, "tiny", alloc::vec![], b"")
                    .expect("it starts")
                    .1;
            assert_eq!(process.wait_exit(), ExitStatus::Exited(case.ends), "{what}");
            drop(process);
            // Copied whole, the shareable one reads zeros where a copy leaves them.
            let process = crate::user::process::spawn_linked(
                &job,
                &Image {
                    object: &file,
                    share: false,
                },
                None,
                "tiny",
                alloc::vec![],
                b"",
            )
            .expect("it starts")
            .1;
            assert_eq!(process.wait_exit(), ExitStatus::Exited(0x5a), "{what}");
            drop(process);
            assert_eq!(job.usage(), JobLimits::default(), "{what}");
        }
        // A shareable segment that begins and ends inside pages, over two of them: each of
        // its pages is the file page with its bytes.
        let elf = tiny(4, 0x1800, 0x2800, 0x1000, 0x1000);
        let (_parent, file) = image_file(&holder, &elf, 2);
        let source = Image {
            object: &file,
            share: true,
        };
        let loaded = load_linked(&job, &source, None).expect("it loads");
        for (va, page) in [(0x2000, 1), (0x3000, 2)] {
            let frame = loaded.space.translate(VirtAddr::new(loaded.base + va));
            assert_eq!(frame.map(|(f, _)| f), Some(file.frame(page)));
            assert_eq!(flags(&loaded.space, loaded.base + va), Some(USER_RO));
        }
        assert_eq!(page_bytes(&loaded.space, loaded.base + 0x2000)[0x800], 0x5a);
        drop(loaded);
        // An object that is filled when touched is never shared, whatever its handle
        // allowed: its pages come and go. It is read, and copied.
        let on_touch = MemoryObject::create_on_touch(&holder, 3 * PAGE_SIZE).expect("room");
        on_touch.write(0, &elf).expect("in range");
        let loaded = load_linked(
            &job,
            &Image {
                object: &on_touch,
                share: true,
            },
            None,
        )
        .expect("it loads");
        assert_eq!(on_touch.mappings(), 0);
        assert_eq!(page_bytes(&loaded.space, loaded.base + 0x2000)[0x800], 0x5a);
        drop(loaded);
        assert_eq!(job.usage(), JobLimits::default());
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

    /// The sweep of `out_of_memory_is_reported`, for loads into `job` that `attempt` makes:
    /// every free frame taken, then one given back before each attempt until one loads. At
    /// every attempt that fails, nothing it did stays: the free frames are exactly those
    /// given back, no object of `files` counts a mapping, and `job`'s frames and kernel bytes
    /// are what they were before. The attempt that loads is shown to `loaded`, which checks
    /// it, and dropped, and leaves the same. Returns the frames the load took, every one of
    /// them charged to `job` while it was loaded.
    fn sweep(
        job: &Arc<Job>,
        files: &[&Arc<MemoryObject>],
        attempt: impl Fn() -> Result<Loaded, LoadError>,
        loaded: impl Fn(&Loaded),
    ) -> u64 {
        let before = job.usage();
        let mut head = take_all_frames();
        assert_eq!(pmm::free_frames(), 0);
        let mut given = 0;
        let mut taken = None;
        while taken.is_none() {
            head = give_back(head);
            given += 1;
            match attempt() {
                Err(LoadError::OutOfMemory) => {}
                Ok(load) => {
                    taken = Some(job.usage().frames - before.frames);
                    loaded(&load);
                    drop(load);
                }
                Err(e) => panic!("unexpected {e:?} with {given} frames"),
            }
            for (i, file) in files.iter().enumerate() {
                assert_eq!(file.mappings(), 0, "file {i}, with {given} frames");
            }
            assert_eq!(pmm::free_frames(), given, "with {given} frames");
            assert_eq!(job.usage(), before, "with {given} frames");
            assert!(given < 1000, "the load never ends");
        }
        while head != u64::MAX {
            head = give_back(head);
        }
        let given = given as u64;
        assert_eq!(
            taken,
            Some(given),
            "frames charged to the job, of {given} taken"
        );
        given
    }

    /// How many records the loader makes for `elf`'s segments when it may share them.
    fn records(elf: &[u8]) -> usize {
        let image = sumi_elf::parse(elf).expect("parses");
        image.segments.iter().filter(|s| shareable(s)).count()
    }

    /// The pages of `elf`'s segments the loader maps from the file when it may share them.
    fn shared_pages(elf: &[u8]) -> u64 {
        let image = sumi_elf::parse(elf).expect("parses");
        let pages = image.segments.iter().filter(|s| shareable(s));
        pages.map(|s| pages_of(s, 0).count() as u64).sum()
    }

    ktest!(shared_load_out_of_memory_sweep, {
        // Invariants M6, M13 and J13 on the loader's failure path: `out_of_memory_is_reported`
        // over a load from a file of an image that the loader shares (a slice, handed in with
        // `EXECUTE` and `MAP`). However far the load got (the address space, the shared
        // records, the copied pages, the page tables, the main stack), a load that runs out of
        // frames leaves no record counted on the file, no frame taken and nothing charged.
        let elf = TEST_EXIT_ZERO_ELF;
        let holder = job_of_frames(4096);
        let (parent, file) = image_file(&holder, elf, 1);
        let held = holder.usage();
        assert!(records(elf) >= 1, "nothing of the file is shared");
        let job = job_of_frames(4096);
        let shared = Image {
            object: &file,
            share: true,
        };
        let given = sweep(
            &job,
            &[&file, &parent],
            || load_linked(&job, &shared, None),
            |loaded| {
                assert_eq!(file.mappings(), records(elf));
                assert_segments(&loaded.space, elf, loaded.base);
            },
        );
        // The same file copied: the sweep needs exactly the shared pages more.
        let copied = Image {
            object: &file,
            share: false,
        };
        let all = sweep(
            &job,
            &[&file],
            || load_linked(&job, &copied, None),
            |_| assert_eq!(file.mappings(), 0),
        );
        crate::arch::x86_64::serial::serial_println!(
            "shared_load_out_of_memory_sweep: {given} frames shared ({} records), {all} copied",
            records(elf)
        );
        assert_eq!(all - given, shared_pages(elf));
        assert_eq!(holder.usage(), held);
        drop((file, parent));
        assert_eq!(holder.usage(), JobLimits::default());
        assert_eq!(job.usage(), JobLimits::default());
    });

    ktest!(linked_load_out_of_memory_sweep, {
        // The same over a program that names a run-time linker, loaded with its linker, both
        // files of an image shared: a load that runs out of frames anywhere in either file,
        // the linker's after the program's shared records are made included, leaves nothing.
        let elf = naming_a_linker(TEST_EXIT_ZERO_ELF);
        let holder = job_of_frames(4096);
        let (program_parent, program) = image_file(&holder, &elf, 1);
        let (linker_parent, linker) = image_file(&holder, TEST_INTERP_STUB_ELF, 2);
        let held = holder.usage();
        assert!(records(&elf) >= 1 && records(TEST_INTERP_STUB_ELF) >= 1);
        let job = job_of_frames(4096);
        let (program_source, linker_source) = (
            Image {
                object: &program,
                share: true,
            },
            Image {
                object: &linker,
                share: true,
            },
        );
        // What the program alone takes (the file as built, which names no linker).
        let (plain_parent, plain) = image_file(&holder, TEST_EXIT_ZERO_ELF, 1);
        let alone = {
            let loaded = load_linked(
                &job,
                &Image {
                    object: &plain,
                    share: true,
                },
                None,
            )
            .expect("it loads");
            let frames = job.usage().frames;
            drop(loaded);
            frames
        };
        drop((plain, plain_parent));
        let given = sweep(
            &job,
            &[&program, &linker, &program_parent, &linker_parent],
            || {
                load_linked(
                    &job,
                    &program_source,
                    Some(&linker_source as &dyn ElfSource),
                )
            },
            |loaded| {
                assert_eq!(
                    (program.mappings(), linker.mappings()),
                    (records(&elf), records(TEST_INTERP_STUB_ELF))
                );
                let linker_base = loaded.linker_base.expect("a linker");
                assert_segments(&loaded.space, &elf, loaded.base);
                assert_segments(&loaded.space, TEST_INTERP_STUB_ELF, linker_base);
            },
        );
        crate::arch::x86_64::serial::serial_println!(
            "linked_load_out_of_memory_sweep: {given} frames with the linker, {alone} without"
        );
        // The linker's load takes frames of its own (its page tables, its copied pages), and
        // it is made after the program's segments: so some attempts failed in it, with the
        // program's shared records already made.
        assert!(
            given > alone,
            "{given} frames with the linker, {alone} without"
        );
        assert_eq!(holder.usage(), held);
        drop((program, linker, program_parent, linker_parent));
        assert_eq!(holder.usage(), JobLimits::default());
        assert_eq!(job.usage(), JobLimits::default());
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
