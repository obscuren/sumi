//! FPU, SSE and AVX state of user threads (spec §8.4).
//!
//! The kernel is built soft-float and never touches the x87, SSE or AVX registers, so only
//! user threads have such state. It is switched **eagerly**: the scheduler saves a user
//! thread's registers into its [`Area`] whenever it switches away from it and restores them
//! whenever it switches to one (`context::UserContext`, from `sched::switch_to`), with
//! XSAVE/XRSTOR, or FXSAVE/FXRSTOR on a CPU without XSAVE. There is no lazy switching through
//! CR0.TS (LazyFP), and no per-core cache of whose state a core holds: a thread saved on one
//! core may be restored on another, so the state lives in the thread alone.
//!
//! [`init_core`] runs on every core (from `cpu::init_core`). Core 0 decides the enabled state
//! components (XCR0: x87, SSE and AVX, as far as CPUID leaf 0xD reports them; AVX-512 stays
//! off) and so the size of every [`Area`]; every other core enables exactly the same set and
//! asserts that its size agrees, since a thread's saved image moves between cores.
//!
//! A new thread starts from the default state: the x87 unit as `FNINIT` leaves it (control word
//! 0x037F, every register empty), MXCSR 0x1F80 (every exception masked, round to nearest) and
//! every XMM/YMM register zero. [`Area::new`] builds that image in memory, so it never depends
//! on what the creating core's registers hold.
//!
//! #MF and #XM can only come from ring 3 (the kernel executes no FPU instruction that raises
//! them): they kill the faulting thread through the ordinary user-fault path (`trap`), and since
//! the state is per thread, an exception one thread left pending cannot reach another.

use alloc::alloc::{Layout, alloc_zeroed, dealloc};
use core::arch::asm;
use core::arch::x86_64::{__cpuid, __cpuid_count};
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use x86_64::registers::control::{Cr0, Cr0Flags, Cr4, Cr4Flags};
use x86_64::registers::xcontrol::{XCr0, XCr0Flags};

use crate::klog::kok;

/// The alignment XSAVE requires of its area (FXSAVE needs 16).
pub const AREA_ALIGN: usize = 64;

/// The size of the legacy FXSAVE image, and of an [`Area`] without XSAVE.
const FXSAVE_SIZE: usize = 512;

/// The state components the kernel enables, if the CPU supports them: x87, SSE and AVX.
const WANTED: XCr0Flags = XCr0Flags::X87.union(XCr0Flags::SSE).union(XCr0Flags::AVX);

/// The x87 control word after `FNINIT`: every exception masked, 64-bit precision, round to
/// nearest.
const DEFAULT_FCW: u16 = 0x037F;
/// MXCSR at reset: every SIMD exception masked, round to nearest, no flags.
const DEFAULT_MXCSR: u32 = 0x1F80;

/// Byte offsets in the legacy (FXSAVE) region (Intel SDM Vol. 1, Table 10-2).
const FCW_OFFSET: usize = 0;
const MXCSR_OFFSET: usize = 24;

/// The XCR0 core 0 chose (0: no XSAVE, FXSAVE is used), set once by core 0's [`init_core`]
/// before any other core starts or any user thread exists; read-only afterwards. Relaxed: the
/// other cores are started (and threads created) after it is written, through hand-offs that
/// order it.
static XCR0: AtomicU64 = AtomicU64::new(0);
/// The size of every [`Area`] (0 until core 0 has run [`init_core`]). As for [`XCR0`].
static AREA_SIZE: AtomicUsize = AtomicUsize::new(0);

/// Enables the FPU, SSE and (with XSAVE) AVX for the running core: CR0.MP and CR0.NE set
/// (native #MF reporting), CR0.EM and CR0.TS clear; CR4.OSFXSR, CR4.OSXMMEXCPT (unmasked SIMD
/// exceptions raise #XM, not #UD) and, if the CPU has XSAVE, CR4.OSXSAVE; then XCR0. Core 0
/// (`index` 0) decides XCR0 and the [`area_size`]; every other core must match it (asserted).
/// Part of `cpu::init_core`, with interrupts disabled.
pub fn init_core(index: u32) {
    let leaf1 = __cpuid(1);
    // EDX bit 24 FXSR, bit 25 SSE (both architectural on x86_64); ECX bit 26 XSAVE.
    assert!(
        leaf1.edx & (1 << 24) != 0 && leaf1.edx & (1 << 25) != 0,
        "fpu: the CPU lacks FXSAVE or SSE"
    );
    let xsave = leaf1.ecx & (1 << 26) != 0;
    // SAFETY: the kernel is soft-float and uses no FPU instruction, so the x87/SSE settings
    // change nothing for it; they only take effect for user threads, whose state is switched
    // eagerly (no CR0.TS trap is expected).
    unsafe {
        Cr0::update(|f| {
            f.insert(Cr0Flags::MONITOR_COPROCESSOR | Cr0Flags::NUMERIC_ERROR);
            f.remove(Cr0Flags::EMULATE_COPROCESSOR | Cr0Flags::TASK_SWITCHED);
        });
        let mut cr4 = Cr4Flags::OSFXSR | Cr4Flags::OSXMMEXCPT_ENABLE;
        if xsave {
            cr4 |= Cr4Flags::OSXSAVE;
        }
        Cr4::update(|f| f.insert(cr4));
    }
    let (xcr0, size) = if xsave {
        // Leaf 0xD, sub-leaf 0: EDX:EAX the components XCR0 may enable.
        let leaf = __cpuid_count(0xD, 0);
        let supported =
            XCr0Flags::from_bits_truncate(u64::from(leaf.eax) | u64::from(leaf.edx) << 32);
        let xcr0 = if index == 0 {
            WANTED & supported
        } else {
            XCr0Flags::from_bits_truncate(XCR0.load(Ordering::Relaxed))
        };
        assert!(
            supported.contains(xcr0) && xcr0.contains(XCr0Flags::X87 | XCr0Flags::SSE),
            "fpu: core {index} cannot enable XCR0 {:#x} (supports {:#x})",
            xcr0.bits(),
            supported.bits()
        );
        // SAFETY: CR4.OSXSAVE is set above; `xcr0` holds only supported components, x87 and
        // SSE among them, and AVX only with SSE (what `XCr0::write` checks).
        unsafe { XCr0::write(xcr0) };
        // EBX now: the size of an XSAVE area for the components XCR0 enables.
        (xcr0.bits(), __cpuid_count(0xD, 0).ebx as usize)
    } else {
        (0, FXSAVE_SIZE)
    };
    if index == 0 {
        // x87, SSE and AVX take 832 bytes: a thread's area is one heap block of at most a page,
        // which a fragmented heap still has (the heap's slab pages).
        assert!(size <= 4096, "fpu: a {size}-byte save area is above a page");
        XCR0.store(xcr0, Ordering::Relaxed);
        AREA_SIZE.store(size, Ordering::Relaxed);
        if xsave {
            kok!(tag: "cpu", "FPU: XSAVE, XCR0 {xcr0:#x}, {size}-byte areas");
        } else {
            kok!(tag: "cpu", "FPU: FXSAVE (no XSAVE), {size}-byte areas");
        }
    } else {
        // A thread's image moves between cores: every core must use the same format.
        assert_eq!(
            (xcr0, size),
            (XCR0.load(Ordering::Relaxed), area_size()),
            "fpu: core {index} disagrees with core 0 on XCR0 or the area size"
        );
    }
}

/// The size in bytes of every [`Area`]: from CPUID leaf 0xD for the enabled components, or 512
/// without XSAVE. Known once core 0 has run [`init_core`].
pub fn area_size() -> usize {
    let size = AREA_SIZE.load(Ordering::Relaxed);
    assert!(size != 0, "fpu: area size asked before fpu::init_core");
    size
}

/// Whether XSAVE/XRSTOR are used (otherwise FXSAVE/FXRSTOR).
fn uses_xsave() -> bool {
    XCR0.load(Ordering::Relaxed) != 0
}

/// The saved FPU/SSE/AVX registers of one user thread: a heap buffer of [`area_size`] bytes,
/// aligned to [`AREA_ALIGN`], in the XSAVE (standard form) or FXSAVE format.
pub struct Area {
    ptr: NonNull<u8>,
}

// SAFETY: an `Area` owns its buffer outright (like a `Box<[u8]>`); nothing else points into it.
unsafe impl Send for Area {}
// SAFETY: as for `Send`; shared references only read it (`restore`).
unsafe impl Sync for Area {}

impl Area {
    /// A new area holding the default state (see the module docs). `None` if the kernel heap
    /// has no room.
    pub fn new() -> Option<Area> {
        // SAFETY: the layout has a non-zero size (`area_size` asserts one).
        let ptr = NonNull::new(unsafe { alloc_zeroed(layout()) })?;
        // Zeroed: XSTATE_BV and XCOMP_BV 0 (every component in its initial state, standard
        // form), the x87 tag word "all empty", and every register 0. Only the two control
        // registers differ: XRSTOR loads MXCSR from the legacy region whenever SSE or AVX is
        // restored, and FXRSTOR loads both from there.
        // SAFETY: both offsets lie in the first 32 bytes of a buffer of at least 512, aligned
        // to 64, so the writes are in bounds and aligned.
        unsafe {
            ptr.add(FCW_OFFSET).cast::<u16>().write(DEFAULT_FCW);
            ptr.add(MXCSR_OFFSET).cast::<u32>().write(DEFAULT_MXCSR);
        }
        Some(Area { ptr })
    }
}

/// Saves the running core's FPU/SSE/AVX registers into `area`. With interrupts disabled, on
/// the core whose registers hold `area`'s thread's state.
pub fn save(area: &mut Area) {
    let p = area.ptr.as_ptr();
    // SAFETY: `p` is valid for `area_size()` bytes, aligned to 64: the size XSAVE needs for the
    // components XCR0 enables (or 512 for FXSAVE). EDX:EAX all ones saves every enabled
    // component.
    unsafe {
        if uses_xsave() {
            asm!(
                "xsave64 [{}]",
                in(reg) p,
                in("eax") u32::MAX,
                in("edx") u32::MAX,
                options(nostack, preserves_flags),
            );
        } else {
            asm!("fxsave64 [{}]", in(reg) p, options(nostack, preserves_flags));
        }
    }
}

/// Loads the running core's FPU/SSE/AVX registers from `area`, every enabled component (one in
/// its initial state in the image is initialised), so nothing of the previous thread's state
/// survives. With interrupts disabled.
pub fn restore(area: &Area) {
    let p = area.ptr.as_ptr();
    // SAFETY: as in `save`. The image is valid for XRSTOR/FXRSTOR: either the default one
    // `Area::new` built (reserved fields zero, MXCSR valid) or one a save of the same format
    // wrote, on a core with the same XCR0 (`init_core` asserts it). The user cannot write it
    // except through its own registers, whose values a save captures only if valid.
    unsafe {
        if uses_xsave() {
            asm!(
                "xrstor64 [{}]",
                in(reg) p,
                in("eax") u32::MAX,
                in("edx") u32::MAX,
                options(nostack, readonly, preserves_flags),
            );
        } else {
            asm!("fxrstor64 [{}]", in(reg) p, options(nostack, readonly, preserves_flags));
        }
    }
}

impl Drop for Area {
    fn drop(&mut self) {
        // SAFETY: allocated by `alloc_zeroed` with the same layout (`area_size` never changes
        // once set).
        unsafe { dealloc(self.ptr.as_ptr(), layout()) };
    }
}

/// The layout of every [`Area`].
pub fn layout() -> Layout {
    Layout::from_size_align(area_size(), AREA_ALIGN).expect("fpu: a valid area layout")
}

#[cfg(feature = "ktest")]
mod tests {
    use super::*;
    use crate::ktest::ktest;

    ktest!(new_area_holds_the_default_state, {
        let area = Area::new().expect("room for an area");
        assert_eq!(area.ptr.as_ptr() as usize % AREA_ALIGN, 0);
        assert!(area_size() >= FXSAVE_SIZE);
        // SAFETY: the area holds `area_size()` initialised bytes.
        let bytes = unsafe { core::slice::from_raw_parts(area.ptr.as_ptr(), area_size()) };
        assert_eq!(u16::from_le_bytes([bytes[0], bytes[1]]), DEFAULT_FCW);
        assert_eq!(
            u32::from_le_bytes(bytes[24..28].try_into().expect("4 bytes")),
            DEFAULT_MXCSR
        );
        // Every XMM register (bytes 160..416) and, with XSAVE, the header's XSTATE_BV and
        // XCOMP_BV (bytes 512..528) are zero.
        assert!(bytes[160..416].iter().all(|&b| b == 0));
        if uses_xsave() {
            assert!(bytes[512..528].iter().all(|&b| b == 0));
        }
    });
}
