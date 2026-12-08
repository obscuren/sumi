//! The copy-cost measurement (spec §6.4, plan 7a Task 1), run by the kernel test `blit_cost`
//! in a boot of its own at 1920×1200: what `dispd` will pay to put a screen on the
//! framebuffer, under TCG, with `sumi-blit` built for ring 3 (`x86_64-unknown-none`: soft
//! float, no SSE).
//!
//! Bootstrap: `debug_log`; `fb`, a memory object over the framebuffer (`READ | WRITE | MAP`);
//! `info`, a channel end holding one message: the screen's width, height and stride (pixels
//! per row), three little-endian `u32`s.
//!
//! Each case runs [`RUNS`] times; the median goes on one line, in ms with one decimal:
//! `blit_cost  frame 1920x1170 N ms; line 1920x17 N ms; scroll N ms; x6 320x200 N ms; x6
//! indexed N ms`.
//! - `frame`: the whole area above the 30-pixel status row (1920×1170) from a console's pixel
//!   buffer (the 9 MiB source object) to the framebuffer: a screen switch.
//! - `line`: one text line, a 1920×17 band (14 px JetBrains Mono), the area's last.
//! - `scroll`: a full-screen terminal scroll, the whole area again, from a buffer kept as a
//!   ring of rows (as a console scrolls without moving its own pixels): its rows from one text
//!   line down go to the top, its first line below them.
//! - `x6`: a 320×200 picture scaled ×6 (`scale_blit`) to fill 1920×1200, centred (a borrowed
//!   screen hides the status row, spec §9.4).
//! - `x6 indexed`: the same through a 256-colour palette (`scale_blit_indexed`), as Doom draws.
//!
//! Every case is checked once its runs are done: the CRC-32 of the framebuffer area against
//! the source area's (`frame`, `line`, `scroll`), or against the CRC of the same scaling done
//! once into the source object (the two ×6 cases; pre-flight ruling F16).
//!
//! Exit codes: 0 every copy matched; 1 a copy's CRC did not match (the case is logged); 2 a
//! bootstrap handle missing; 3 no `info` message, or a malformed one; 4 the screen is smaller
//! than 1920×1200 or its stride narrower than its width; 5 a memory object could not be made or
//! mapped.
#![no_std]
#![no_main]

use core::fmt;

use sumi_blit::{Rect, copy_rect, crc32, scale_blit, scale_blit_indexed};
use sumi_rt::{
    Handle, MAP_WRITE, MsgInfo, bootstrap, channel_read_blocking, clock_get, debug_format,
    vm::map_anywhere, vmo_create,
};

/// The screen's width, and the area above the status row (spec §6.3): 1920×1170.
const WIDTH: u32 = 1920;
const AREA_HEIGHT: u32 = 1170;
/// The whole screen's height, which a borrowed screen fills.
const SCREEN_HEIGHT: u32 = 1200;
/// One text line: 17 pixels (14 px JetBrains Mono).
const LINE_HEIGHT: u32 = 17;
/// The borrowed picture (Doom's) and its scale on this screen.
const PICTURE_WIDTH: u32 = 320;
const PICTURE_HEIGHT: u32 = 200;
const SCALE: u32 = 6;

/// The console's pixel buffer: 9 MiB, more than the area (and than the whole screen, for the
/// ×6 cases' reference copies).
const SOURCE_BYTES: u64 = 9 << 20;
/// The pictures: 320×200 pixels, then 320×200 palette indices.
const PICTURE_PIXELS: usize = (PICTURE_WIDTH * PICTURE_HEIGHT) as usize;
const PICTURE_BYTES: u64 = (PICTURE_PIXELS * 4 + PICTURE_PIXELS) as u64;

/// How often each case runs; the median is logged.
const RUNS: usize = 5;

/// A length of time in nanoseconds, shown in milliseconds with one decimal.
struct Ms(u64);

impl fmt::Display for Ms {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let tenths = self.0.saturating_add(50_000) / 100_000;
        write!(f, "{}.{}", tenths / 10, tenths % 10)
    }
}

/// The median time of [`RUNS`] runs of `copy`.
fn median(mut copy: impl FnMut()) -> Ms {
    let mut times = [0u64; RUNS];
    for time in &mut times {
        let start = clock_get();
        copy();
        *time = clock_get().saturating_sub(start);
    }
    times.sort_unstable();
    Ms(times[RUNS / 2])
}

/// The screen's width, height and stride from the `info` message.
fn screen_info(info: Handle) -> Option<(u32, u32, u32)> {
    let mut bytes = [0u8; 12];
    let mut msg = MsgInfo::default();
    channel_read_blocking(info, &mut bytes, &mut [], &mut msg).ok()?;
    if msg.bytes != 12 {
        return None;
    }
    let word = |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
    Some((word(0), word(4), word(8)))
}

/// Maps a fresh memory object of `bytes` writable; its address.
fn fresh(bytes: u64) -> Option<u64> {
    let vmo = vmo_create(bytes).ok()?;
    map_anywhere(vmo, bytes, MAP_WRITE).ok()
}

/// A pixel of the test pattern for index `i`: neighbours differ, and the top byte is 0.
fn pattern(i: usize, seed: u32) -> u32 {
    (i as u32).wrapping_mul(0x9E37_79B9).wrapping_add(seed) & 0x00ff_ffff
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(fb), Some(info)) =
        (boot.take("debug_log"), boot.take("fb"), boot.take("info"))
    else {
        return 2;
    };
    let Some((width, height, stride)) = screen_info(info) else {
        return 3;
    };
    if width < WIDTH || height < SCREEN_HEIGHT || stride < width {
        let _ = debug_format(
            log,
            format_args!("the screen is {width}x{height} (stride {stride}); needs 1920x1200"),
        );
        return 4;
    }
    let screen_pixels = stride as usize * height as usize;
    let (Ok(screen_at), Some(source_at), Some(pictures_at)) = (
        map_anywhere(fb, screen_pixels as u64 * 4, MAP_WRITE),
        fresh(SOURCE_BYTES),
        fresh(PICTURE_BYTES),
    ) else {
        return 5;
    };
    // SAFETY: each range is a live writable mapping of its own memory object, of at least
    // this many bytes, page aligned, and nothing else in this process uses it.
    let (screen, source, picture, indexed) = unsafe {
        (
            core::slice::from_raw_parts_mut(screen_at as *mut u32, screen_pixels),
            core::slice::from_raw_parts_mut(source_at as *mut u32, SOURCE_BYTES as usize / 4),
            core::slice::from_raw_parts_mut(pictures_at as *mut u32, PICTURE_PIXELS),
            core::slice::from_raw_parts_mut(
                (pictures_at as *mut u8).add(PICTURE_PIXELS * 4),
                PICTURE_PIXELS,
            ),
        )
    };
    for (i, p) in source.iter_mut().enumerate() {
        *p = pattern(i, 0x0012_3456);
    }
    for (i, p) in picture.iter_mut().enumerate() {
        *p = pattern(i, 0x00ab_cdef);
    }
    for (i, b) in indexed.iter_mut().enumerate() {
        *b = (i % 251) as u8;
    }
    let palette: [u32; 256] = core::array::from_fn(|i| pattern(i, 0x0042_4242) | 0x0080_0000);
    let stride = stride as usize;
    let w = WIDTH as usize;

    // The CRC of the framebuffer area `on_screen` against that of the source area `from`; the
    // case is logged if they differ.
    let mut matched = true;
    let mut check = |case: &str, screen: &[u32], on_screen: Rect, from: &[u32], from_rect: Rect| {
        let (got, want) = (crc32(screen, stride, on_screen), crc32(from, w, from_rect));
        if got != want {
            let _ = debug_format(
                log,
                format_args!("{case}: CRC {got:08x} on screen, {want:08x} expected"),
            );
            matched = false;
        }
    };
    let area = Rect {
        x: 0,
        y: 0,
        w: WIDTH,
        h: AREA_HEIGHT,
    };

    // A screen switch: the whole area.
    let frame = median(|| copy_rect(screen, stride, source, w, area, 0, 0));
    check("frame", screen, area, source, area);

    // One text line, the area's last; the band is cleared first, so a copy that did nothing
    // shows.
    let line = Rect {
        y: AREA_HEIGHT - LINE_HEIGHT,
        h: LINE_HEIGHT,
        ..area
    };
    for row in screen
        .chunks_exact_mut(stride)
        .skip(line.y as usize)
        .take(line.h as usize)
    {
        row[..w].fill(0);
    }
    let line_ms = median(|| copy_rect(screen, stride, source, w, line, 0, line.y));
    check("line", screen, line, source, line);

    // A scroll by one line: the whole area, from a ring of rows starting one line down.
    let below = Rect {
        y: LINE_HEIGHT,
        h: AREA_HEIGHT - LINE_HEIGHT,
        ..area
    };
    let first = Rect {
        h: LINE_HEIGHT,
        ..area
    };
    let scroll = median(|| {
        copy_rect(screen, stride, source, w, below, 0, 0);
        copy_rect(screen, stride, source, w, first, 0, below.h);
    });
    check("scroll", screen, Rect { y: 0, ..below }, source, below);
    check(
        "scroll",
        screen,
        Rect {
            y: below.h,
            ..first
        },
        source,
        first,
    );

    // A borrowed screen: 320×200 scaled ×6, centred, then the same through the palette. The
    // reference scalings go to the source object (the console cases are done with it).
    let (dx, dy) = (
        (width - PICTURE_WIDTH * SCALE) / 2,
        (height - PICTURE_HEIGHT * SCALE) / 2,
    );
    let whole = Rect {
        x: dx,
        y: dy,
        w: PICTURE_WIDTH * SCALE,
        h: PICTURE_HEIGHT * SCALE,
    };
    let reference = Rect {
        x: 0,
        y: 0,
        ..whole
    };
    let (pw, ph) = (PICTURE_WIDTH, PICTURE_HEIGHT);
    let x6 = median(|| scale_blit(screen, stride, picture, pw, ph, SCALE, SCALE, dx, dy));
    scale_blit(source, w, picture, pw, ph, SCALE, SCALE, 0, 0);
    check("x6", screen, whole, source, reference);
    let x6_indexed = median(|| {
        scale_blit_indexed(
            screen, stride, indexed, &palette, pw, ph, SCALE, SCALE, dx, dy,
        )
    });
    scale_blit_indexed(source, w, indexed, &palette, pw, ph, SCALE, SCALE, 0, 0);
    check("x6 indexed", screen, whole, source, reference);

    let _ = debug_format(
        log,
        format_args!(
            "frame 1920x1170 {frame} ms; line 1920x17 {line_ms} ms; scroll {scroll} ms; \
             x6 320x200 {x6} ms; x6 indexed {x6_indexed} ms"
        ),
    );
    if matched { 0 } else { 1 }
}
