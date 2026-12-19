//! Limine boot protocol requests and typed accessors for their responses.
//!
//! The `limine` crate (0.6.x) needs nightly (`#![feature(ptr_metadata)]`) and 0.5.x lacks the
//! TSC request and base revision 6, so the few structures we need are declared here directly,
//! following the Limine protocol specification.
//!
//! # The boot snapshot, and the release
//!
//! Limine puts its responses (and the strings, lists and records they point at) in
//! bootloader-reclaimable memory, which the kernel gives to the frame allocator once boot is
//! done (`mm::boot_memory`). So [`init`], early on the bootstrap core and before anything
//! reads a response, copies everything read after boot into kernel statics: the HHDM offset,
//! the memory map, the command line, the modules (their paths; their bytes are
//! executable-and-modules memory, never reclaimed), the TSC frequency, the RSDP's address, the
//! processors and (aarch64) the firmware time. Every accessor reads that copy. [`release`]
//! marks the point after which no response may be read: a read after it panics (a late reader
//! would otherwise read memory that may hold anything by then). The framebuffer and the device
//! tree are read once, at boot, before it.

use core::cell::UnsafeCell;
use core::ffi::{CStr, c_char};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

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

/// Limine memory map entry (the kernel's copy of one, see [`memory_map`]).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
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

impl Framebuffer {
    /// Whether the framebuffer keeps the surface contract the kernel's console and a display
    /// manager draw by: each row fits in the stride (`width ≤ pitch / 4`); each channel's shift
    /// is 0, 8, 16 or 24 and the three differ (so each is a whole byte of its own); and the
    /// screen is wider than the boot log's padding on both sides, and taller than it above and
    /// below. A framebuffer that breaks it is no framebuffer to the kernel.
    pub fn validate(&self) -> bool {
        let shifts = [
            self.red_mask_shift,
            self.green_mask_shift,
            self.blue_mask_shift,
        ];
        self.width <= self.pitch / 4
            && shifts.iter().all(|s| [0, 8, 16, 24].contains(s))
            && shifts[0] != shifts[1]
            && shifts[1] != shifts[2]
            && shifts[0] != shifts[2]
            && 2 * (sumi_style::BOOT_LOG_PADDING_X_PX as u64) < self.width
            && 2 * (sumi_style::BOOT_LOG_PADDING_Y_PX as u64) < self.height
    }

    #[cfg(feature = "ktest")]
    pub fn for_test(address: u64, width: u64, height: u64, pitch: u64, shifts: [u8; 3]) -> Self {
        Self::rgb(address, width, height, pitch, shifts)
    }

    /// A packed 32-bit display with one byte per colour channel.
    #[cfg(any(feature = "ktest", target_arch = "aarch64"))]
    pub fn rgb(address: u64, width: u64, height: u64, pitch: u64, shifts: [u8; 3]) -> Self {
        Framebuffer {
            address: address as *mut u8,
            width,
            height,
            pitch,
            bpp: 32,
            memory_model: 1,
            red_mask_size: 8,
            red_mask_shift: shifts[0],
            green_mask_size: 8,
            green_mask_shift: shifts[1],
            blue_mask_size: 8,
            blue_mask_shift: shifts[2],
            _unused: [0; 7],
            edid_size: 0,
            edid: core::ptr::null(),
        }
    }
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

/// Set by [`release`]: from then on no response may be read (see the module docs).
static RELEASED: AtomicBool = AtomicBool::new(false);

/// The panic message of a response read after [`release`].
pub const READ_AFTER_RELEASE: &str =
    "boot: a Limine response was read after boot memory was released";

impl<R> Request<R> {
    const fn new(id: [u64; 2]) -> Self {
        Self {
            magic: COMMON_MAGIC,
            id,
            revision: 0,
            response: UnsafeCell::new(core::ptr::null()),
        }
    }

    /// The bootloader's response, if it gave one. Panics after [`release`]: the response then
    /// lies in memory the frame allocator may have handed out.
    fn response(&self) -> Option<&'static R> {
        assert!(!RELEASED.load(Ordering::Acquire), "{}", READ_AFTER_RELEASE);
        // SAFETY: the bootloader either leaves null or points at a response in
        // bootloader-reclaimable memory, which stays untouched until `release` (checked above;
        // the caller copies what it needs before then, so the `'static` is only that long).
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

/// `limine_rsdp_response`: where the firmware's ACPI RSDP is.
#[repr(C)]
struct RsdpResponse {
    revision: u64,
    /// The RSDP's address: an HHDM (virtual) address in base revision 4 and later, physical in
    /// base revision 3 only (Limine's `PROTOCOL.md`, "RSDP Feature"; pre-flight F29).
    address: u64,
}

/// `limine_uuid`.
#[repr(C)]
struct Uuid {
    _a: u32,
    _b: u16,
    _c: u16,
    _d: [u8; 8],
}

/// `limine_file`: a file the bootloader loaded (here: a module). Lives in
/// bootloader-reclaimable memory: [`init`] copies what the kernel needs of it.
#[repr(C)]
struct File {
    _revision: u64,
    /// Where the file is: an HHDM address, at least 4 KiB aligned. Its pages hold nothing else.
    address: u64,
    size: u64,
    /// Its path in the volume, with a leading `/`.
    path: *const c_char,
    _string: *const c_char,
    _media_type: u32,
    _unused: u32,
    _tftp_ip: u32,
    _tftp_port: u32,
    _partition_index: u32,
    _mbr_disk_id: u32,
    _gpt_disk_uuid: Uuid,
    _gpt_part_uuid: Uuid,
    _part_uuid: Uuid,
}

/// `limine_module_response`: the modules of the boot entry (`module_path:` in `limine.conf`).
#[repr(C)]
struct ModuleResponse {
    revision: u64,
    count: u64,
    modules: *const *const File,
}

#[repr(C)]
struct TscResponse {
    revision: u64,
    frequency: u64,
}

/// One processor, as the MP response describes it (`limine_mp_info`). Lives in
/// bootloader-reclaimable memory, which an AP the kernel never started keeps polling: the
/// kernel reaches it only through its [`Cpu`], before [`release`], and returns that memory
/// only once every AP is accounted for (`mm::boot_memory`).
#[repr(C)]
pub struct MpInfo {
    /// The ACPI processor UID.
    _processor_id: u32,
    /// Its local APIC id.
    #[cfg(target_arch = "x86_64")]
    pub lapic_id: u32,
    #[cfg(target_arch = "aarch64")]
    _reserved1: u32,
    #[cfg(target_arch = "aarch64")]
    pub mpidr: u64,
    _reserved: u64,
    /// Where the processor jumps once this is written (it polls the field).
    goto_address: AtomicU64,
    /// Free for the kernel; the processor finds it in its `MpInfo`.
    extra_argument: AtomicU64,
}

/// The offset of [`MpInfo`]'s `extra_argument`, for the AP entry's assembly.
pub const MP_INFO_EXTRA_ARGUMENT: usize = core::mem::offset_of!(MpInfo, extra_argument);

impl MpInfo {
    /// Starts the processor at `entry`, with `arg` in its `extra_argument`: it enters `entry`
    /// with RDI pointing at this `MpInfo`, on a small bootloader stack, in the bootloader's
    /// GDT and page tables, with interrupts disabled.
    ///
    /// # Safety
    ///
    /// Called at most once per processor (never for the bootstrap processor); `entry` must be
    /// able to start from that state.
    pub unsafe fn start(&self, entry: unsafe extern "C" fn(*const MpInfo) -> !, arg: u64) {
        self.extra_argument.store(arg, Ordering::Relaxed);
        // Release: the processor reads `extra_argument` (and whatever the caller prepared for
        // it) only after it saw this write.
        self.goto_address
            .store(entry as *const () as u64, Ordering::Release);
    }
}

#[repr(C)]
struct MpResponse {
    revision: u64,
    #[cfg(target_arch = "x86_64")]
    flags: u32,
    #[cfg(target_arch = "x86_64")]
    bsp_lapic_id: u32,
    #[cfg(target_arch = "aarch64")]
    flags: u64,
    #[cfg(target_arch = "aarch64")]
    bsp_mpidr: u64,
    cpu_count: u64,
    cpus: *const &'static MpInfo,
}

/// The MP request (`limine_mp_request`): unlike the others it ends in a flags word.
#[repr(C)]
struct MpRequest {
    request: Request<MpResponse>,
    /// Bit 0 would ask for x2APIC mode; Sumi drives the local APIC in xAPIC mode.
    flags: u64,
}

/// One processor the bootloader found: the kernel's copy of its id, and where its
/// [`MpInfo`] is, to start it.
#[derive(Clone, Copy)]
pub struct Cpu {
    /// Its local APIC id.
    #[cfg(target_arch = "x86_64")]
    pub lapic_id: u32,
    /// Its MPIDR.
    #[cfg(target_arch = "aarch64")]
    pub mpidr: u64,
    info: *const MpInfo,
}

// SAFETY: `info` is only dereferenced through `Cpu::start`, whose callers start each processor
// once from the bootstrap core; the rest is plain data.
unsafe impl Sync for Cpu {}

impl Cpu {
    const EMPTY: Cpu = Cpu {
        #[cfg(target_arch = "x86_64")]
        lapic_id: 0,
        #[cfg(target_arch = "aarch64")]
        mpidr: 0,
        info: core::ptr::null(),
    };

    /// Starts the processor (see [`MpInfo::start`]). Panics after [`release`]: its `MpInfo`
    /// then lies in memory the frame allocator may have handed out.
    ///
    /// # Safety
    ///
    /// As [`MpInfo::start`].
    pub unsafe fn start(&self, entry: unsafe extern "C" fn(*const MpInfo) -> !, arg: u64) {
        assert!(!RELEASED.load(Ordering::Acquire), "{}", READ_AFTER_RELEASE);
        // SAFETY: `info` came from the MP response, whose records stay untouched until
        // `release` (checked above); the rest is the caller's contract.
        unsafe { (*self.info).start(entry, arg) }
    }
}

/// The most processors the snapshot keeps; any further ones are counted in [`Mp::reported`]
/// only (never started, so the kernel keeps boot memory, see `mm::boot_memory`).
const MAX_MP_CPUS: usize = 256;

/// The processors the bootloader found (the kernel's copy).
pub struct Mp {
    /// The bootstrap processor's local APIC id.
    #[cfg(target_arch = "x86_64")]
    pub bsp_lapic_id: u32,
    #[cfg(target_arch = "aarch64")]
    pub bsp_mpidr: u64,
    /// Every processor, the bootstrap processor included (at most the first 256).
    pub cpus: &'static [Cpu],
    /// How many processors the bootloader listed, kept or not.
    pub reported: usize,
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
#[cfg(target_arch = "x86_64")]
static TSC_FREQUENCY: Request<TscResponse> = Request::new([0x10f2ee1d87d195e4, 0xf747a2b78f6ddb31]);

#[used]
#[unsafe(link_section = ".requests")]
static RSDP: Request<RsdpResponse> = Request::new([0xc5e77b6b397e7b43, 0x27637845accdcf3c]);

/// The module request, at revision 0 (no internal modules): the response lists the modules
/// `limine.conf` names.
#[used]
#[unsafe(link_section = ".requests")]
static MODULES: Request<ModuleResponse> = Request::new([0x3e7e279702be32af, 0xca1c4f3bd1280cee]);

#[used]
#[unsafe(link_section = ".requests")]
static MP: MpRequest = MpRequest {
    request: Request::new([0x95a67b819a1b857e, 0xa0b61b723b6a73e0]),
    flags: 0,
};

#[used]
#[unsafe(link_section = ".requests_end_marker")]
static REQUESTS_END: [u64; 2] = [0xadc0e0531bb10d03, 0x9572709f31764c62];

/// The HHDM offset, once read ([`hhdm_offset`]); 0 before.
static HHDM_OFFSET: AtomicU64 = AtomicU64::new(0);

/// Offset of the higher-half direct map, as reported by the bootloader (read once, then kept).
pub fn hhdm_offset() -> u64 {
    match HHDM_OFFSET.load(Ordering::Relaxed) {
        0 => read_hhdm(),
        offset => offset,
    }
}

#[cold]
fn read_hhdm() -> u64 {
    let offset = HHDM
        .response()
        .expect("Limine HHDM response missing")
        .offset;
    HHDM_OFFSET.store(offset, Ordering::Relaxed);
    offset
}

/// First framebuffer handed over by the bootloader, if any. Read once, at boot (`klog` keeps
/// its own copy); panics after [`release`].
pub fn framebuffer() -> Option<&'static Framebuffer> {
    let r = FRAMEBUFFER.response()?;
    if r.count == 0 {
        return None;
    }
    // SAFETY: the response holds `count` valid framebuffer pointers.
    unsafe { (*r.framebuffers).as_ref() }
}

/// The most memory-map entries the snapshot holds; a longer map fails the boot.
const MAX_MEMMAP: usize = 256;
/// The longest command line the snapshot holds, in bytes; a longer one fails the boot.
const CMDLINE_MAX: usize = 4096;
/// The most modules the snapshot holds; more fail the boot.
const MAX_MODULES: usize = 16;
/// The longest module path the snapshot holds, in bytes; a longer one fails the boot.
const MODULE_PATH_MAX: usize = 256;

/// A module, as the snapshot keeps it.
#[derive(Clone, Copy)]
struct ModuleRecord {
    path: [u8; MODULE_PATH_MAX],
    /// The path's length; 0 for an absent or non-UTF-8 path.
    path_len: usize,
    /// Its HHDM address.
    address: u64,
    size: u64,
}

impl ModuleRecord {
    const EMPTY: ModuleRecord = ModuleRecord {
        path: [0; MODULE_PATH_MAX],
        path_len: 0,
        address: 0,
        size: 0,
    };
}

/// What the kernel reads of the responses after boot ([`init`]).
struct Snapshot {
    memmap: [Entry; MAX_MEMMAP],
    memmap_len: usize,
    cmdline: [u8; CMDLINE_MAX],
    /// The command line's length; 0 for none or a non-UTF-8 one.
    cmdline_len: usize,
    modules: [ModuleRecord; MAX_MODULES],
    modules_len: usize,
    #[cfg(target_arch = "x86_64")]
    tsc_frequency: Option<u64>,
    /// The RSDP's address as Limine reported it (0: none).
    rsdp: u64,
    cpus: [Cpu; MAX_MP_CPUS],
    mp: Option<Mp>,
    #[cfg(target_arch = "aarch64")]
    firmware_time: Option<i64>,
}

/// The snapshot: written once by [`init`] on the bootstrap core before anything reads it,
/// read-only from then on.
struct SnapshotCell(UnsafeCell<Snapshot>);

// SAFETY: written only by `init`, once, before `TAKEN` is published (Release); read only after
// `TAKEN` is seen (Acquire), and never written again.
unsafe impl Sync for SnapshotCell {}

static SNAPSHOT: SnapshotCell = SnapshotCell(UnsafeCell::new(Snapshot {
    memmap: [Entry {
        base: 0,
        length: 0,
        kind: 0,
    }; MAX_MEMMAP],
    memmap_len: 0,
    cmdline: [0; CMDLINE_MAX],
    cmdline_len: 0,
    modules: [ModuleRecord::EMPTY; MAX_MODULES],
    modules_len: 0,
    #[cfg(target_arch = "x86_64")]
    tsc_frequency: None,
    rsdp: 0,
    cpus: [Cpu::EMPTY; MAX_MP_CPUS],
    mp: None,
    #[cfg(target_arch = "aarch64")]
    firmware_time: None,
}));

/// Set once [`init`] has filled the snapshot.
static TAKEN: AtomicBool = AtomicBool::new(false);

fn snapshot() -> &'static Snapshot {
    assert!(
        TAKEN.load(Ordering::Acquire),
        "boot: the boot snapshot was read before boot::init"
    );
    // SAFETY: see `SnapshotCell`.
    unsafe { &*SNAPSHOT.0.get() }
}

/// Copies what the kernel reads of Limine's responses after boot into the kernel's own
/// statics (see the module docs). Runs early on the bootstrap core, before anything reads a
/// response or allocates; call once. Panics if a response does not fit (more than 256
/// memory-map entries, a command line over 4096 bytes, more than 16 modules or a module path
/// over 256 bytes): the boot fails loudly rather than lose part of it.
pub fn init() {
    assert!(!TAKEN.load(Ordering::Acquire), "boot::init called twice");
    hhdm_offset();
    // SAFETY: the bootstrap core alone runs, and nothing reads the snapshot before `TAKEN`.
    let snap = unsafe { &mut *SNAPSHOT.0.get() };

    let map = MEMMAP.response().expect("Limine memmap response missing");
    let count = map.count as usize;
    assert!(
        count <= MAX_MEMMAP,
        "boot: the memory map has {count} entries, more than the {MAX_MEMMAP} the kernel keeps"
    );
    for i in 0..count {
        // SAFETY: the response holds `count` valid entry pointers.
        let e = unsafe { &**map.entries.add(i) };
        snap.memmap[i] = Entry {
            base: e.base,
            length: e.length,
            kind: e.kind,
        };
    }
    snap.memmap_len = count;

    if let Some(r) = CMDLINE.response()
        && !r.cmdline.is_null()
    {
        // SAFETY: Limine provides a NUL-terminated string.
        let bytes = unsafe { CStr::from_ptr(r.cmdline) }.to_bytes();
        assert!(
            bytes.len() <= CMDLINE_MAX,
            "boot: the kernel command line is {} bytes, more than the {CMDLINE_MAX} the kernel keeps",
            bytes.len()
        );
        if core::str::from_utf8(bytes).is_ok() {
            snap.cmdline[..bytes.len()].copy_from_slice(bytes);
            snap.cmdline_len = bytes.len();
        }
    }

    if let Some(r) = MODULES.response()
        && !r.modules.is_null()
    {
        let count = r.count as usize;
        assert!(
            count <= MAX_MODULES,
            "boot: the bootloader loaded {count} modules, more than the {MAX_MODULES} the kernel keeps"
        );
        let hhdm = hhdm_offset();
        for i in 0..count {
            // SAFETY: the response holds `count` valid file pointers.
            let file = unsafe { &**r.modules.add(i) };
            let record = &mut snap.modules[i];
            if !file.path.is_null() {
                // SAFETY: Limine provides a NUL-terminated path.
                let path = unsafe { CStr::from_ptr(file.path) }.to_bytes();
                assert!(
                    path.len() <= MODULE_PATH_MAX,
                    "boot: a module path is {} bytes, more than the {MODULE_PATH_MAX} the kernel keeps",
                    path.len()
                );
                if core::str::from_utf8(path).is_ok() {
                    record.path[..path.len()].copy_from_slice(path);
                    record.path_len = path.len();
                }
            }
            // An HHDM address in every base revision; one below the HHDM is taken as physical.
            record.address = if file.address >= hhdm {
                file.address
            } else {
                file.address + hhdm
            };
            record.size = file.size;
        }
        snap.modules_len = count;
    }

    #[cfg(target_arch = "x86_64")]
    {
        snap.tsc_frequency = TSC_FREQUENCY.response().map(|r| r.frequency);
    }
    snap.rsdp = RSDP.response().map_or(0, |r| r.address);

    if let Some(r) = MP.request.response() {
        let reported = r.cpu_count as usize;
        let kept = reported.min(MAX_MP_CPUS);
        for i in 0..kept {
            // SAFETY: the response holds `cpu_count` valid `MpInfo` pointers.
            let info: &MpInfo = unsafe { *r.cpus.add(i) };
            snap.cpus[i] = Cpu {
                #[cfg(target_arch = "x86_64")]
                lapic_id: info.lapic_id,
                #[cfg(target_arch = "aarch64")]
                mpidr: info.mpidr,
                info,
            };
        }
        // SAFETY: the array is in a static, written only here, before `TAKEN`.
        let cpus = unsafe { core::slice::from_raw_parts(snap.cpus.as_ptr(), kept) };
        snap.mp = Some(Mp {
            #[cfg(target_arch = "x86_64")]
            bsp_lapic_id: r.bsp_lapic_id,
            #[cfg(target_arch = "aarch64")]
            bsp_mpidr: r.bsp_mpidr,
            cpus,
            reported,
        });
    }

    #[cfg(target_arch = "aarch64")]
    {
        snap.firmware_time = DATE.response().map(|r| r.timestamp).filter(|&t| t > 0);
    }
    TAKEN.store(true, Ordering::Release);
}

/// Marks boot done for the responses: from now on reading one panics ([`READ_AFTER_RELEASE`]).
/// Called by `mm::boot_memory` before it returns bootloader-reclaimable memory to the frame
/// allocator, and also when it keeps that memory (so the rule does not depend on the machine).
pub fn release() {
    assert!(
        TAKEN.load(Ordering::Acquire),
        "boot::release before boot::init"
    );
    RELEASED.store(true, Ordering::Release);
}

/// Whether [`release`] has run.
#[cfg(feature = "ktest")]
pub fn released() -> bool {
    RELEASED.load(Ordering::Acquire)
}

/// Reads the HHDM response, as a late reader would (ktest builds: after [`release`] it panics).
#[cfg(feature = "ktest")]
pub fn read_a_response_for_test() {
    let _ = HHDM.response();
}

/// The physical memory map (the kernel's copy).
pub fn memory_map() -> &'static [Entry] {
    let snap = snapshot();
    &snap.memmap[..snap.memmap_len]
}

/// Whether `cmdline` turns system integrity protection off: it holds the word `sumi.sip=off`.
/// Read once, at boot (see `object::authority`).
pub fn sip_off(cmdline: &str) -> bool {
    cmdline.split_whitespace().any(|w| w == "sumi.sip=off")
}

/// The kernel command line from `limine.conf` (empty if absent or not UTF-8).
pub fn cmdline() -> &'static str {
    let snap = snapshot();
    core::str::from_utf8(&snap.cmdline[..snap.cmdline_len]).unwrap_or("")
}

/// The physical address of the ACPI RSDP, if the bootloader found one. Limine reports it as
/// an HHDM address in base revision 6 (which the kernel asks for); a value below the HHDM is
/// taken as physical, as base revision 3 gave it.
pub fn rsdp_phys() -> Option<u64> {
    let address = snapshot().rsdp;
    if address == 0 {
        return None;
    }
    Some(address.checked_sub(hhdm_offset()).unwrap_or(address))
}

/// A module the bootloader loaded.
pub struct Module {
    /// Its path in the boot volume, with a leading `/` (`/boot/sumi.initrd`).
    pub path: &'static str,
    /// Its contents. Its pages hold nothing else, lie in memory the kernel never allocates
    /// or hands out (executable-and-modules), and are never written, but for the zeroed tail
    /// of a module that is not whole pages (`MemoryObject::over_module`); xtask pads both
    /// modules to whole pages, so none is.
    pub bytes: &'static [u8],
}

/// The modules the bootloader loaded, in `limine.conf` order (none if it gave no response).
/// A module whose path is not UTF-8 is listed with an empty path.
pub fn modules() -> impl Iterator<Item = Module> {
    let snap = snapshot();
    snap.modules[..snap.modules_len].iter().map(|m| {
        let path = core::str::from_utf8(&m.path[..m.path_len]).unwrap_or("");
        // SAFETY: Limine loaded `size` bytes at `address`, mapped through the HHDM (as
        // executable-and-modules memory, never reclaimed) for the whole kernel lifetime;
        // nothing writes them (`MemoryObject::over_module` zeroes only the rest of a last page,
        // past them).
        let bytes = unsafe { core::slice::from_raw_parts(m.address as *const u8, m.size as usize) };
        Module { path, bytes }
    })
}

/// TSC frequency in Hz, if the bootloader could determine it.
#[cfg(target_arch = "x86_64")]
pub fn tsc_frequency() -> Option<u64> {
    snapshot().tsc_frequency
}

/// The processors the bootloader found, if it answered the MP request.
pub fn mp() -> Option<&'static Mp> {
    snapshot().mp.as_ref()
}

#[cfg(target_arch = "aarch64")]
#[repr(C)]
struct DtbResponse {
    revision: u64,
    address: *const u8,
}

#[cfg(target_arch = "aarch64")]
#[used]
#[unsafe(link_section = ".requests")]
static DTB: Request<DtbResponse> = Request::new([0xb40ddb48fb54bac7, 0x545081493f81ffb7]);

/// Limine revision 6 supplies an HHDM pointer in bootloader-reclaimable memory. Taken once, at
/// boot (before [`release`]: the tree is parsed into plain values and its seed scrubbed then).
#[cfg(target_arch = "aarch64")]
pub fn take_device_tree() -> Option<&'static mut [u8]> {
    use core::sync::atomic::{AtomicBool, Ordering};
    static TAKEN: AtomicBool = AtomicBool::new(false);
    if TAKEN.swap(true, Ordering::AcqRel) {
        return None;
    }
    let ptr = DTB.response()?.address;
    let phys = (ptr as u64).checked_sub(hhdm_offset())?;
    let region = memory_map().iter().find(|r| {
        r.kind == memmap::BOOTLOADER_RECLAIMABLE && phys >= r.base && phys - r.base < r.length
    })?;
    let available = region.length - (phys - region.base);
    if available < 40 {
        return None;
    }
    // SAFETY: the first 40 bytes and the checked range both lie in the same Limine region,
    // untouched until `release` (after which the tree is never read). No alignment is assumed.
    let len = unsafe { u32::from_be(ptr.add(4).cast::<u32>().read_unaligned()) } as usize;
    if !(40..=0x200000).contains(&len) || len as u64 > available {
        return None;
    }
    // Exclusively claim this writable bootloader allocation once so that
    // the boot seed can be scrubbed in place.
    Some(unsafe { core::slice::from_raw_parts_mut(ptr.cast_mut(), len) })
}

/// Firmware time at boot, in Unix seconds. EDK2 may keep the PL031 for
/// runtime services. Never map a disabled DT node into a driver.
#[cfg(target_arch = "aarch64")]
#[repr(C)]
struct DateAtBoot {
    revision: u64,
    timestamp: i64,
}
#[cfg(target_arch = "aarch64")]
#[used]
#[unsafe(link_section = ".requests")]
static DATE: Request<DateAtBoot> = Request::new([0x502746e184c088aa, 0xfbc5ec83e6327893]);

#[cfg(target_arch = "aarch64")]
pub fn firmware_time() -> Option<i64> {
    snapshot().firmware_time
}
