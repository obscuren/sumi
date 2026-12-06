//! Limine boot protocol requests and typed accessors for their responses.
//!
//! The `limine` crate (0.6.x) needs nightly (`#![feature(ptr_metadata)]`) and 0.5.x lacks the
//! TSC request and base revision 6, so the few structures we need are declared here directly,
//! following the Limine protocol specification.

use core::cell::UnsafeCell;
use core::ffi::{CStr, c_char};

const COMMON_MAGIC: [u64; 2] = [0xc7b1dd30df4c8b88, 0x0a82e883a194f07b];

/// Memory map entry types (`Entry::kind`).
#[allow(dead_code)]
pub mod memmap {
    pub const USABLE: u64 = 0;
    pub const RESERVED: u64 = 1;
    pub const ACPI_RECLAIMABLE: u64 = 2;
    pub const ACPI_NVS: u64 = 3;
    pub const BAD_MEMORY: u64 = 4;
    pub const BOOTLOADER_RECLAIMABLE: u64 = 5;
    pub const EXECUTABLE_AND_MODULES: u64 = 6;
    pub const FRAMEBUFFER: u64 = 7;
}

/// Limine memory map entry.
#[repr(C)]
pub struct Entry {
    pub base: u64,
    pub length: u64,
    pub kind: u64,
}

/// Limine framebuffer description (revision 0 layout).
#[repr(C)]
#[allow(dead_code)]
pub struct Framebuffer {
    pub address: *mut u8,
    pub width: u64,
    pub height: u64,
    pub pitch: u64,
    pub bpp: u16,
    pub memory_model: u8,
    pub red_mask_size: u8,
    pub red_mask_shift: u8,
    pub green_mask_size: u8,
    pub green_mask_shift: u8,
    pub blue_mask_size: u8,
    pub blue_mask_shift: u8,
    _unused: [u8; 7],
    edid_size: u64,
    edid: *const u8,
}

#[repr(C)]
struct Request<R> {
    magic: [u64; 2],
    id: [u64; 2],
    revision: u64,
    response: UnsafeCell<*const R>,
}

// SAFETY: the response pointer is written once by the bootloader before the kernel starts and
// only read afterwards.
unsafe impl<R> Sync for Request<R> {}

impl<R> Request<R> {
    const fn new(id: [u64; 2]) -> Self {
        Self {
            magic: COMMON_MAGIC,
            id,
            revision: 0,
            response: UnsafeCell::new(core::ptr::null()),
        }
    }

    fn response(&self) -> Option<&'static R> {
        // SAFETY: the bootloader either leaves null or points at a response that lives for the
        // whole kernel lifetime (bootloader-reclaimable memory is not reclaimed).
        unsafe { self.response.get().read_volatile().as_ref() }
    }
}

#[repr(C)]
struct HhdmResponse {
    revision: u64,
    offset: u64,
}

#[repr(C)]
struct FramebufferResponse {
    revision: u64,
    count: u64,
    framebuffers: *const *const Framebuffer,
}

#[repr(C)]
struct MemmapResponse {
    revision: u64,
    count: u64,
    entries: *const *const Entry,
}

#[repr(C)]
struct CmdlineResponse {
    revision: u64,
    cmdline: *const c_char,
}

#[repr(C)]
struct TscResponse {
    revision: u64,
    frequency: u64,
}

/// Base revision tag; the bootloader zeroes the last word when the revision is supported.
#[repr(C)]
pub struct BaseRevision(UnsafeCell<[u64; 3]>);

// SAFETY: only mutated by the bootloader before kernel entry.
unsafe impl Sync for BaseRevision {}

impl BaseRevision {
    const fn new(revision: u64) -> Self {
        Self(UnsafeCell::new([
            0xf9562b2d5c95a6c8,
            0x6a7b384944536bdc,
            revision,
        ]))
    }

    pub fn is_supported(&self) -> bool {
        // SAFETY: reads within the 3-word tag.
        unsafe { (self.0.get() as *const u64).add(2).read_volatile() == 0 }
    }
}

#[used]
#[unsafe(link_section = ".requests_start_marker")]
static REQUESTS_START: [u64; 4] = [
    0xf6b8f4b39de7d1ae,
    0xfab91a6940fcb9cf,
    0x785c6ed015d3e316,
    0x181e920a7852b9d9,
];

#[used]
#[unsafe(link_section = ".requests")]
pub static BASE_REVISION: BaseRevision = BaseRevision::new(6);

#[used]
#[unsafe(link_section = ".requests")]
static HHDM: Request<HhdmResponse> = Request::new([0x48dcf1cb8ad2b852, 0x63984e959a98244b]);

#[used]
#[unsafe(link_section = ".requests")]
static FRAMEBUFFER: Request<FramebufferResponse> =
    Request::new([0x9d5827dcd881dd75, 0xa3148604f6fab11b]);

#[used]
#[unsafe(link_section = ".requests")]
static MEMMAP: Request<MemmapResponse> = Request::new([0x67cf3d9d378a806f, 0xe304acdfc50c3c62]);

#[used]
#[unsafe(link_section = ".requests")]
static CMDLINE: Request<CmdlineResponse> = Request::new([0x4b161536e598651e, 0xb390ad4a2f1f303a]);

#[used]
#[unsafe(link_section = ".requests")]
static TSC_FREQUENCY: Request<TscResponse> = Request::new([0x10f2ee1d87d195e4, 0xf747a2b78f6ddb31]);

#[used]
#[unsafe(link_section = ".requests_end_marker")]
static REQUESTS_END: [u64; 2] = [0xadc0e0531bb10d03, 0x9572709f31764c62];

/// Offset of the higher-half direct map, as reported by the bootloader.
pub fn hhdm_offset() -> u64 {
    HHDM.response()
        .expect("Limine HHDM response missing")
        .offset
}

/// First framebuffer handed over by the bootloader, if any.
pub fn framebuffer() -> Option<&'static Framebuffer> {
    let r = FRAMEBUFFER.response()?;
    if r.count == 0 {
        return None;
    }
    // SAFETY: the response holds `count` valid framebuffer pointers.
    unsafe { (*r.framebuffers).as_ref() }
}

/// The physical memory map.
pub fn memory_map() -> &'static [&'static Entry] {
    let r = MEMMAP.response().expect("Limine memmap response missing");
    // SAFETY: the response holds `count` valid entry pointers; `&Entry` has pointer layout.
    unsafe { core::slice::from_raw_parts(r.entries as *const &Entry, r.count as usize) }
}

/// Whether `cmdline` turns system integrity protection off: it holds the word `sumi.sip=off`.
/// Read once, at boot (see `object::authority`).
pub fn sip_off(cmdline: &str) -> bool {
    cmdline.split_whitespace().any(|w| w == "sumi.sip=off")
}

/// The kernel command line from `limine.conf` (empty if absent).
pub fn cmdline() -> &'static str {
    match CMDLINE.response() {
        // SAFETY: Limine provides a NUL-terminated string.
        Some(r) if !r.cmdline.is_null() => {
            unsafe { CStr::from_ptr(r.cmdline) }.to_str().unwrap_or("")
        }
        _ => "",
    }
}

/// TSC frequency in Hz, if the bootloader could determine it.
pub fn tsc_frequency() -> Option<u64> {
    TSC_FREQUENCY.response().map(|r| r.frequency)
}
