//! Exercises the claim of the screen (plan 7a Task 5, invariant B12): `framebuffer_claim`
//! returns a memory object over the framebuffer and the screen's description; a second claim
//! is `Busy`; the object is never read by the kernel, never executable and never passed on; a
//! handle of the wrong type is `WrongType`, one without `WRITE` `AccessDenied`. It maps the
//! object, paints the screen one colour, closes the handle and keeps the mapping for 200 ms,
//! during which the screen stays claimed; once it unmaps, the next claim succeeds (and ends
//! with this process). Exits with 0 if every rule held, otherwise with the number of the first
//! check that failed.
//!
//! Logs `fb_rules  claimed WxH stride S size N` (the kernel's test compares it with the screen
//! it kept) and `fb_rules  painted`. Its bootstrap passes the debug log as `debug_log` and the
//! framebuffer as `framebuffer`.
#![no_std]
#![no_main]

use sumi_rt::supervise::sleep;
use sumi_rt::vm::map_anywhere;
use sumi_rt::{
    Error, FramebufferInfo, Handle, MAP_EXEC, MAP_WRITE, bootstrap, debug_format, debug_write,
    framebuffer_claim, framebuffer_claim_raw, handle_close, handle_duplicate, rights, vmo_map,
    vmo_read, vmo_unmap,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

/// The colour the screen is painted: the terminal background's neighbour, so a person
/// watching sees it.
const COLOUR: [u8; 3] = [0x20, 0x40, 0x80];

/// How long the mapping outlives the handle.
const HOLD_NS: u64 = 200_000_000;

/// A pixel of `rgb` in the screen's format.
fn pixel(info: &FramebufferInfo, rgb: [u8; 3]) -> u32 {
    u32::from(rgb[0]) << info.red_shift
        | u32::from(rgb[1]) << info.green_shift
        | u32::from(rgb[2]) << info.blue_shift
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(fb)) = (boot.take("debug_log"), boot.take("framebuffer")) else {
        return 1;
    };

    // 2–3. The claim: a memory object and the screen's description.
    let Ok((screen, info)) = framebuffer_claim(fb) else {
        return 2;
    };
    let _ = debug_format(
        log,
        format_args!(
            "claimed {}x{} stride {} size {}",
            info.width, info.height, info.stride, info.size
        ),
    );
    check!(
        3,
        info.width > 0
            && info.height > 0
            && info.stride >= info.width
            && info.size == u64::from(info.stride) * u64::from(info.height) * 4
            && info.reserved == 0
    );

    // 4. Only one claim at a time.
    check!(4, framebuffer_claim(fb).err() == Some(Error::Busy));

    // 5–6. The kernel never copies it, and it is never executable.
    let mut word = [0u8; 4];
    check!(5, vmo_read(screen, 0, &mut word) == Err(Error::Invalid));
    check!(
        6,
        vmo_map(screen, 0x7000_0000, MAP_EXEC) == Err(Error::AccessDenied)
    );

    // 7. The claim cannot be passed on.
    check!(
        7,
        handle_duplicate(screen, rights::TRANSFER).err() == Some(Error::AccessDenied)
    );

    // 8. A handle of another type, and one without WRITE (ruling F23).
    check!(8, framebuffer_claim(log).err() == Some(Error::WrongType));
    let Ok(no_write) = handle_duplicate(fb, rights::TRANSFER) else {
        return 9;
    };
    check!(
        10,
        framebuffer_claim(no_write).err() == Some(Error::AccessDenied)
    );
    let _ = handle_close(no_write);

    // 11. An `out` that is not user memory: `Fault`, and nothing is claimed (the claim of
    // check 2 still holds, so a claim that got through would be `Busy`).
    check!(
        11,
        framebuffer_claim_raw(fb, 0xffff_8000_0000_0000) == Error::Fault as i64
    );

    // 12–13. Map it and paint the whole screen.
    let Ok(at) = map_anywhere(screen, info.size, MAP_WRITE) else {
        return 12;
    };
    let pixels = info.stride as usize * info.height as usize;
    // SAFETY: a live writable mapping of `info.size` bytes (`pixels` u32s), page aligned, that
    // nothing else in this process uses.
    let painted = unsafe { core::slice::from_raw_parts_mut(at as *mut u32, pixels) };
    painted.fill(pixel(&info, COLOUR));
    check!(13, painted.iter().all(|&p| p == pixel(&info, COLOUR)));
    let _ = debug_write(log, "painted");

    // 14–15. The handle goes, the mapping stays: the screen stays claimed meanwhile.
    check!(14, handle_close(screen).is_ok());
    sleep(HOLD_NS);
    check!(15, framebuffer_claim(fb).err() == Some(Error::Busy));

    // 16–17. The mapping goes: the object dies, the kernel takes the screen back, and the next
    // claim gets it. That one ends with this process.
    check!(16, vmo_unmap(at).is_ok());
    let again: Result<(Handle, FramebufferInfo), Error> = framebuffer_claim(fb);
    check!(17, again.is_ok_and(|(_, i)| i == info));
    0
}
