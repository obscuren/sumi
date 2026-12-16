//! Static thread-local storage (the target's `has-thread-local`), x86_64 variant II: a
//! thread's block holds the program's TLS template (`.tdata` copied, `.tbss` zeroed) and ends
//! at the thread pointer, which is the thread's FS base and points at the thread control
//! block: one word holding its own address (`fs:0`, which compiled code reads). Thread-locals
//! are reached at negative offsets from it (local-exec: the program is its own and only
//! module, so the linker fixes every offset from the thread pointer, position-independent or
//! not; the target asks for it, `"tls-model": "local-exec"`).
//!
//! The template is the program's `PT_TLS` program header, read from the program's own headers
//! in memory (`__ehdr_start`, where the kernel put the image), as musl's static start does: the
//! program is position-independent (phase 7.5b Task 3), so its addresses are the header's plus
//! the load bias. Areas (block and control block) are memory objects mapped in the port's own
//! zone, `sumi_abi::layout::STD_THREADS` up to `STD_THREADS_END`, from a random page in its
//! first 1 TiB (`random_start`, picked at the first mapping: invariant M9), each followed by
//! an unmapped guard page. The main thread's area is mapped alone ([`init_main`]); a new
//! thread's sits above its stack, in one fill-on-touch memory object ([`ThreadArea`]), which is
//! unmapped once the thread has ended (joined, or reaped after it was detached: `thread.rs`).
//! An unmapped range goes on a free list and is mapped again by the next request of its size
//! before the zone grows (plan 7b Task 5 fix round, I2: the kernel keeps page tables after an
//! unmap, so fresh addresses would cost new ones forever). The zone therefore only ever holds
//! the ranges of the most areas alive at once.
//!
//! Lock order: the free list's lock is taken under the detached-thread list's (`thread.rs`)
//! and takes the heap's (a `Vec` that grows); none of them is taken under it.

use sumi_sys::{Error, MAP_WRITE};

use crate::cell::{Cell, UnsafeCell};
use crate::ptr;
use crate::sync::atomic::{AtomicU64, Ordering};
use crate::sys::pal::handle::OwnedHandle;
use crate::sys::sync::Mutex;

/// Where the port maps thread-local areas and thread stacks: the zone `sumi_abi::layout` gives
/// `std`'s threads, above `sumi-rt`'s and below the main stack's; nothing else maps there.
const REGION: u64 = sumi_abi::layout::STD_THREADS;
/// The end of the zone.
const REGION_END: u64 = sumi_abi::layout::STD_THREADS_END;
const PAGE: u64 = 4096;

/// Where the next mapping in the zone goes once no free range fits; 0 until the first mapping
/// picks the zone's random start ([`next_fresh`]).
static NEXT: AtomicU64 = AtomicU64::new(0);

/// Ranges of the zone that were mapped and are not now: `(bytes, address)`, each followed
/// by its guard page. One list for every size (most threads have the default size); a request
/// takes a range of exactly its size.
static FREE: Locked<Vec<(u64, u64)>> = Locked::new(Vec::new());

/// A value behind `sys::sync::Mutex`, a futex lock that touches no thread-local, so it may be
/// taken before a thread's FS base is set (the main thread's [`init_main`]).
pub(crate) struct Locked<T> {
    lock: Mutex,
    value: UnsafeCell<T>,
}

// SAFETY: the value is reached only through `with`, under the lock, so by one thread at a time
// on any core: the lock's Acquire pairs with the Release of its last unlock, so each holder
// sees what the last one wrote. `T: Send`, as it moves between threads that way.
unsafe impl<T: Send> Sync for Locked<T> {}

impl<T> Locked<T> {
    pub(crate) const fn new(value: T) -> Locked<T> {
        Locked {
            lock: Mutex::new(),
            value: UnsafeCell::new(value),
        }
    }

    /// Runs `f` on the value, under the lock.
    pub(crate) fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        struct Unlock<'a>(&'a Mutex);
        impl Drop for Unlock<'_> {
            fn drop(&mut self) {
                // SAFETY: this thread locked it in `with`.
                unsafe { self.0.unlock() };
            }
        }
        self.lock.lock();
        let _unlock = Unlock(&self.lock);
        // SAFETY: the lock is held, so this is the only reference.
        f(unsafe { &mut *self.value.get() })
    }
}

// SAFETY: the linker defines `__ehdr_start` at the program's ELF header, the first byte of its
// first `PT_LOAD` segment (`user-std.ld` maps the headers: `SIZEOF_HEADERS`); only its address
// is taken, and the headers it starts are read.
unsafe extern "C" {
    static __ehdr_start: u8;
}

/// `PT_PHDR`, `PT_LOAD` and `PT_TLS`.
const PT_PHDR: u32 = 6;
const PT_LOAD: u32 = 1;
const PT_TLS: u32 = 7;

/// The program's TLS template.
#[derive(Clone, Copy)]
pub struct Template {
    /// The initialised bytes (`.tdata`).
    data: *const u8,
    data_len: usize,
    /// The whole template, `.tbss` included.
    size: usize,
    /// A power of two, at least 8 (the control block's).
    align: usize,
}

/// One program header's fields that [`Template::get`] reads.
struct Phdr {
    kind: u32,
    offset: u64,
    vaddr: u64,
    filesz: u64,
    memsz: u64,
    align: u64,
}

impl Template {
    /// The program's template, from its `PT_TLS` header (none: an empty template). The load
    /// bias is where the program headers are less their `PT_PHDR`'s address, or, without one,
    /// where the ELF header is less the address of the `PT_LOAD` that starts at the file's
    /// first byte (the linker puts no other there).
    pub fn get() -> Template {
        let ehdr = (&raw const __ehdr_start).addr();
        // Reads a field of `len` bytes (at most 8) at `at`, little-endian.
        let read = |at: usize, len: usize| -> u64 {
            let mut bytes = [0u8; 8];
            // SAFETY: the ELF header (64 bytes) and the program headers it names are in the
            // image's first segment, mapped readable for the process's life; their fields are
            // read unaligned, as bytes.
            unsafe {
                ptr::copy_nonoverlapping(
                    ptr::with_exposed_provenance::<u8>(at),
                    bytes.as_mut_ptr(),
                    len,
                )
            };
            u64::from_le_bytes(bytes)
        };
        let phoff = read(ehdr + 32, 8) as usize;
        let phentsize = read(ehdr + 54, 2) as usize;
        let phnum = read(ehdr + 56, 2) as usize;
        let phdrs = ehdr + phoff;
        let phdr = |i: usize| {
            let at = phdrs + i * phentsize;
            Phdr {
                kind: read(at, 4) as u32,
                offset: read(at + 8, 8),
                vaddr: read(at + 16, 8),
                filesz: read(at + 32, 8),
                memsz: read(at + 40, 8),
                align: read(at + 48, 8),
            }
        };
        let headers = || (0..phnum).map(phdr);
        let bias = headers()
            .find(|h| h.kind == PT_PHDR)
            .map(|h| (phdrs as u64).wrapping_sub(h.vaddr))
            .or_else(|| {
                headers()
                    .find(|h| h.kind == PT_LOAD && h.offset == 0)
                    .map(|h| (ehdr as u64).wrapping_sub(h.vaddr))
            })
            .unwrap_or(ehdr as u64);
        match headers().find(|h| h.kind == PT_TLS) {
            Some(tls) => Template {
                data: ptr::with_exposed_provenance(bias.wrapping_add(tls.vaddr) as usize),
                data_len: tls.filesz as usize,
                size: tls.memsz as usize,
                align: (tls.align as usize).max(8).next_power_of_two(),
            },
            None => Template {
                data: ptr::null(),
                data_len: 0,
                size: 0,
                align: 8,
            },
        }
    }

    /// The bytes the block takes before the thread pointer: the template's size rounded up
    /// to its alignment (the offsets the linker gave thread-locals count back from there).
    fn block(&self) -> usize {
        self.size.next_multiple_of(self.align)
    }

    /// The bytes an area needs from a page-aligned start: room to align the thread pointer,
    /// the block and the control block, in whole pages.
    pub fn area_size(&self) -> u64 {
        #[cfg(target_arch="x86_64")]
        let bytes = self.block() + self.align + 8;
        // AAPCS64 variant I places the aligned TLS image after a two-word TCB.
        #[cfg(target_arch="aarch64")]
        let bytes = self.block() + self.align + self.tcb_size();
        (bytes as u64).next_multiple_of(PAGE)
    }

    /// Where the thread pointer of an area at `area` (page-aligned) is.
    fn tp(&self, area: u64) -> u64 {
        #[cfg(target_arch="x86_64")]
        { (area + self.block() as u64).next_multiple_of(self.align as u64) }
        #[cfg(target_arch="aarch64")]
        { area.next_multiple_of(self.align as u64) }
    }

    #[cfg(target_arch="aarch64")]
    fn tcb_size(&self) -> usize {
        16usize.next_multiple_of(self.align)
    }

    fn image_start(&self, tp:u64) -> u64 {
        #[cfg(target_arch="x86_64")]
        { tp - self.block() as u64 }
        #[cfg(target_arch="aarch64")]
        { tp + self.tcb_size() as u64 }
    }

    /// Lays out the area at `area` of the zeroed, fill-on-touch object `vmo`, which will be
    /// mapped at `at` (`area` is its offset there), through the object rather than by touching
    /// it: the initialised bytes and the control block are written with `vmo_write`, so a job
    /// without room for those pages gets `NoMemory` here rather than a kill. Returns the thread
    /// pointer.
    fn write_area(&self, vmo: &OwnedHandle, at: u64, area: u64) -> Result<u64, Error> {
        let tp = self.tp(at + area);
        let block = self.image_start(tp);
        if self.data_len > 0 {
            // SAFETY: the template's initialised bytes are the program's own, read-only for
            // its life (relocated, if they hold addresses, before anything ran).
            let data = unsafe { crate::slice::from_raw_parts(self.data, self.data_len) };
            sumi_sys::vmo_write(vmo.sys(), block - at, data)?;
        }
        #[cfg(target_arch="x86_64")]
        sumi_sys::vmo_write(vmo.sys(), tp - at, &tp.to_le_bytes())?;
        Ok(tp)
    }

    /// Lays out a thread's area at `area` (`area_size` zeroed bytes, page-aligned): copies
    /// the initialised bytes, points the control block at itself; returns the thread pointer.
    ///
    /// # Safety
    /// `area .. area + area_size()` is writable memory nothing else uses.
    pub unsafe fn init_area(&self, area: u64) -> u64 {
        let tp = self.tp(area);
        let block = self.image_start(tp);
        // SAFETY: `block .. tp + 8` lies inside the area (`area_size` counts the alignment
        // padding, the block and the word), which the caller hands over; the template's
        // initialised bytes are the program's own, read-only.
        unsafe {
            let block = ptr::with_exposed_provenance_mut::<u8>(block as usize);
            if self.data_len > 0 {
                ptr::copy_nonoverlapping(self.data, block, self.data_len);
            }
            ptr::write_bytes(block.add(self.data_len), 0, self.block() - self.data_len);
            #[cfg(target_arch="x86_64")]
            ptr::with_exposed_provenance_mut::<u64>(tp as usize).write(tp);
        }
        tp
    }
}

/// Which kind of memory object [`map_in_region`] maps.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Every page taken at once (`vmo_create`): the main thread's area, so a process without
    /// the memory for it stops at its start.
    Committed,
    /// Each page taken as it is first touched or written (`vmo_create_on_touch`): a thread's
    /// stack and area (invariant M10).
    OnTouch,
}

/// Maps a fresh, zeroed, writable memory object of `bytes` (whole pages) of `kind` in the zone:
/// in a free range of that size if there is one, else past the last; returns its address and
/// what `prepare` returned. `prepare(vmo, at)` fills the object before it is mapped at `at`;
/// its error gives the range back. The page below it and the page above it stay unmapped (the
/// page below the zone's random start, or the guard page after the range before it).
/// `NoMemory` when the job has no room, or the zone is full; `Invalid` for an object larger
/// than the kernel makes.
pub(crate) fn map_in_region<R>(
    bytes: u64,
    kind: Kind,
    prepare: impl FnOnce(&OwnedHandle, u64) -> Result<R, Error>,
) -> Result<(u64, R), Error> {
    // The object first: a size the job cannot hold fails here and takes no addresses from the
    // zone (an absurd `stack_size` must not burn it).
    let vmo = match kind {
        Kind::Committed => sumi_sys::vmo_create(bytes)?,
        Kind::OnTouch => sumi_sys::vmo_create_on_touch(bytes)?,
    };
    let vmo = OwnedHandle::from_raw(vmo.0);
    let reused = FREE.with(|free| {
        let i = free.iter().position(|&(size, _)| size == bytes)?;
        Some(free.swap_remove(i).1)
    });
    let at = match reused {
        Some(at) => at,
        None => next_fresh(bytes).ok_or(Error::NoMemory)?,
    };
    let prepared = match prepare(&vmo, at) {
        Ok(prepared) => prepared,
        Err(e) => {
            free_range(bytes, at);
            return Err(e);
        }
    };
    // The mapping holds the object; the handle closes on return.
    match sumi_sys::vmo_map(vmo.sys(), at, MAP_WRITE) {
        Ok(_) => Ok((at, prepared)),
        Err(e) => {
            // Nothing is mapped there: the range is free for the next request of its size.
            free_range(bytes, at);
            Err(e)
        }
    }
}

/// Takes `bytes` and a guard page past the zone's last range: their address, or `None` if
/// the zone is full. The first call picks the zone's random start.
fn next_fresh(bytes: u64) -> Option<u64> {
    // Relaxed throughout: only the addresses handed out matter, and each is handed out once.
    // `NEXT` only moves while the mapping and its guard page fit, so it never passes the end.
    let mut next = NEXT.load(Ordering::Relaxed);
    if next == 0 {
        // Two first calls at once both pick a start; one wins and the other uses it.
        let start = sumi_abi::layout::random_start(REGION, random_u64());
        next = match NEXT.compare_exchange(0, start, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => start,
            Err(theirs) => theirs,
        };
    }
    loop {
        let end = next
            .checked_add(bytes)?
            .checked_add(PAGE)
            .filter(|&end| end <= REGION_END)?;
        match NEXT.compare_exchange_weak(next, end, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return Some(next),
            Err(now) => next = now,
        }
    }
}

/// 8 random bytes from the kernel's generator, for a zone's start (the heap's too). The call
/// cannot fail on a buffer of the caller's own, already written; were it to, the program
/// aborts (as `sys::random` does) and never goes on with a zone at its base, the same in
/// every such process: randomness does not go in silence. (`rtabort!` does not allocate: the
/// heap may be what asked.)
pub(crate) fn random_u64() -> u64 {
    let mut bytes = [0u8; 8];
    match sumi_sys::random_get(&mut bytes) {
        Ok(()) => u64::from_le_bytes(bytes),
        Err(_) => rtabort!("random_get failed: no start for a zone"),
    }
}

/// Unmaps the object at `at` (`bytes` long, from [`map_in_region`]), whose memory nothing uses
/// any more, and lists its range as free.
pub(crate) fn unmap_in_region(bytes: u64, at: u64) {
    // It fails only for an address with no mapping: then the range is not listed, never to be
    // mapped twice.
    if sumi_sys::vmo_unmap(at).is_ok() {
        free_range(bytes, at);
    }
}

/// Lists the unmapped range `at .. at + bytes` as free. Without the memory to list it, the
/// range is simply never used again.
fn free_range(bytes: u64, at: u64) {
    FREE.with(|free| {
        if free.try_reserve(1).is_ok() {
            free.push((bytes, at));
        }
    });
}

/// The running thread's stack: its lowest address and its top (the end of its mapping);
/// `(0, 0)` while it is not known. Set once, by the thread itself as it starts
/// ([`set_stack`]), after its FS base.
#[thread_local]
static STACK: Cell<(u64, u64)> = Cell::new((0, 0));

/// Notes the calling thread's stack, `low..top`: the main thread's from the stack pointer
/// the kernel entered the program with, a new thread's from its [`ThreadArea`]. Called once
/// the thread's FS base is set.
pub(crate) fn set_stack(low: u64, top: u64) {
    STACK.set((low, top));
}

/// The calling thread's stack (`std::os::sumi::thread::stack_bounds`): its lowest address
/// and its top, if the thread is the main one or one `std` started.
pub(crate) fn stack() -> Option<(u64, u64)> {
    let (low, top) = STACK.get();
    (top != 0).then_some((low, top))
}

/// The main stack, from the stack pointer `sp` the kernel entered the program with (the
/// stack's top, or within a page below it): it is as large as the program's file asks
/// (`sumi_elf::own_main_stack_size`, from the file's own headers in memory, where the loader
/// read the same). `None` if the headers do not say.
pub(crate) fn main_stack(sp: u64) -> Option<(u64, u64)> {
    // SAFETY: `__ehdr_start` is where the program's file is loaded, its ELF header and
    // program headers mapped readable from there (see the declaration above).
    let size = unsafe { sumi_elf::own_main_stack_size(&raw const __ehdr_start) }?;
    let top = sp.checked_next_multiple_of(PAGE)?;
    Some((top.checked_sub(size)?, top))
}

/// Gives the calling thread, the main one, its thread-local area and points its FS base at
/// the thread pointer.
///
/// # Safety
/// Called once, by the main thread, before anything touches a thread-local.
pub(crate) unsafe fn init_main() -> Result<(), Error> {
    let template = Template::get();
    let (area, ()) = map_in_region(template.area_size(), Kind::Committed, |_, _| Ok(()))?;
    // SAFETY: `area` was just mapped for this alone, `area_size` bytes, committed.
    let tp = unsafe { template.init_area(area) };
    sumi_sys::set_fs_base(tp)
}

/// A new thread's memory: one fill-on-touch memory object in the zone holding its stack, then
/// its thread-local area. The stack grows down towards the unmapped page below the object, so
/// an overflow faults there rather than reaching anything mapped; nothing lies above the area
/// but another unmapped page. Only the area's pages are taken at the start (written through
/// the object); each stack page is taken when the thread first touches it, and a touch its
/// job has no room for kills the program (invariant M8).
pub struct ThreadArea {
    /// Where the object is mapped: the bottom of the stack ([`unmap_in_region`]'s address).
    pub base: u64,
    /// The object's size: the stack and the thread-local area.
    pub bytes: u64,
    /// Initial stack pointer for this target's C calling convention.
    pub stack_top: u64,
    /// The thread pointer its FS base must hold before it touches a thread-local.
    pub tp: u64,
}

impl ThreadArea {
    /// Maps a new thread's stack of `stack` bytes (whole pages; `thread.rs` keeps it within
    /// `STACK_MIN ..= STACK_MAX`) and lays its thread-local area out above it. `NoMemory` when
    /// the job has no room for the area or the zone is full.
    pub(crate) fn map(stack: u64) -> Result<ThreadArea, Error> {
        let template = Template::get();
        let bytes = stack
            .checked_add(template.area_size())
            .ok_or(Error::NoMemory)?;
        let (base, tp) = map_in_region(bytes, Kind::OnTouch, |vmo, at| {
            template.write_area(vmo, at, stack)
        })?;
        Ok(ThreadArea {
            base,
            bytes,
            stack_top: sumi_sys::entry_sp(base+stack),
            tp,
        })
    }
}
