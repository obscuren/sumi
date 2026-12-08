//! Pixel copies for the display manager (`dispd`, plan 7c; spec §6.4, §9.4): a rectangle from
//! a screen's pixel buffer to the framebuffer, a picture scaled by whole numbers (each pixel a
//! block), the same through a 256-colour palette, and the CRC-32 of an area for test logs.
//!
//! Every function takes 32 bpp pixels as `u32` slices with a stride in pixels (a row of the
//! image starts every `stride` pixels; only its first pixels belong to the image). The
//! functions do no clipping: an area that does not fit is the caller's error and panics before
//! anything is written. Clip first with [`Rect::clip`].
//!
//! `no_std`, no allocation. Rows are copied with `copy_from_slice` and `copy_within` (the
//! compiler's `memcpy` and `memmove`), so the copies are as fast as the target's.
#![no_std]

#[cfg(test)]
extern crate std;

#[cfg(test)]
mod tests;

/// Channel positions within a 32 bpp pixel (8 bits per channel), as the framebuffer reports
/// them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub red_shift: u8,
    pub green_shift: u8,
    pub blue_shift: u8,
}

impl Format {
    /// The pixel of the colour (`r`, `g`, `b`) in this format.
    pub const fn pixel(self, r: u8, g: u8, b: u8) -> u32 {
        (r as u32) << self.red_shift
            | (g as u32) << self.green_shift
            | (b as u32) << self.blue_shift
    }
}

/// An area of an image: `w` × `h` pixels from column `x`, row `y`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    /// The part of this rect inside a `w` × `h` image (from (0, 0)): cut at the right and
    /// bottom edges. `None` if nothing is left (the rect is empty, or starts at or past an
    /// edge).
    pub fn clip(self, w: u32, h: u32) -> Option<Rect> {
        if self.w == 0 || self.h == 0 || self.x >= w || self.y >= h {
            return None;
        }
        Some(Rect {
            x: self.x,
            y: self.y,
            w: self.w.min(w - self.x),
            h: self.h.min(h - self.y),
        })
    }
}

/// Whether an area of `w` × `h` pixels (both at least 1) from column `x`, row `y` lies in an
/// image of `len` pixels in rows of `stride`: each of its rows within a row of the image, its
/// last row within `len`.
fn fits(len: usize, stride: usize, x: usize, y: usize, w: usize, h: usize) -> bool {
    let Some(right) = x.checked_add(w).filter(|&right| right <= stride) else {
        return false;
    };
    y.checked_add(h - 1)
        .and_then(|last| last.checked_mul(stride))
        .and_then(|start| start.checked_add(right))
        .is_some_and(|end| end <= len)
}

/// Copies the area `rect` of `src` (rows of `src_stride` pixels) to `dst` (rows of
/// `dst_stride`) with its top left at (`dst_x`, `dst_y`), row by row.
///
/// Panics, writing nothing, if the area does not lie in `src` or its copy in `dst` (rows
/// included: an area must not run past its row's stride).
pub fn copy_rect(
    dst: &mut [u32],
    dst_stride: usize,
    src: &[u32],
    src_stride: usize,
    rect: Rect,
    dst_x: u32,
    dst_y: u32,
) {
    let (w, h) = (rect.w as usize, rect.h as usize);
    if w == 0 || h == 0 {
        return;
    }
    let (sx, sy) = (rect.x as usize, rect.y as usize);
    let (dx, dy) = (dst_x as usize, dst_y as usize);
    assert!(
        fits(src.len(), src_stride, sx, sy, w, h) && fits(dst.len(), dst_stride, dx, dy, w, h),
        "copy_rect: {rect:?} at ({dst_x}, {dst_y}) does not fit"
    );
    for row in 0..h {
        let s = (sy + row) * src_stride + sx;
        let d = (dy + row) * dst_stride + dx;
        dst[d..d + w].copy_from_slice(&src[s..s + w]);
    }
}

/// Draws a `src_w` × `src_h` picture scaled by `sx` across and `sy` down into `dst` (rows of
/// `dst_stride` pixels) with its top left at (`dst_x`, `dst_y`): `fill(row, out)` writes the
/// picture's row `row`, scaled across, to `out`; the row's other `sy − 1` copies below it are
/// copied whole.
///
/// Panics, writing nothing, if the scaled picture does not lie in `dst`.
#[allow(clippy::too_many_arguments)] // The shape of the public functions it serves.
fn scale_rows(
    dst: &mut [u32],
    dst_stride: usize,
    src_w: u32,
    src_h: u32,
    sx: u32,
    sy: u32,
    dst_x: u32,
    dst_y: u32,
    mut fill: impl FnMut(usize, &mut [u32]),
) {
    let (src_w, src_h, sx, sy) = (src_w as usize, src_h as usize, sx as usize, sy as usize);
    if src_w == 0 || src_h == 0 || sx == 0 || sy == 0 {
        return;
    }
    let (Some(w), Some(h)) = (src_w.checked_mul(sx), src_h.checked_mul(sy)) else {
        panic!("scale_blit: {src_w}×{src_h} scaled by {sx}×{sy} overflows");
    };
    let (dx, dy) = (dst_x as usize, dst_y as usize);
    assert!(
        fits(dst.len(), dst_stride, dx, dy, w, h),
        "scale_blit: {w}×{h} at ({dst_x}, {dst_y}) does not fit"
    );
    for row in 0..src_h {
        let first = (dy + row * sy) * dst_stride + dx;
        fill(row, &mut dst[first..first + w]);
        for copy in 1..sy {
            dst.copy_within(first..first + w, first + copy * dst_stride);
        }
    }
}

/// Draws the `src_w` × `src_h` picture `src` (packed: rows of `src_w` pixels) scaled by `sx`
/// across and `sy` down, into `dst` (rows of `dst_stride` pixels) with its top left at
/// (`dst_x`, `dst_y`): each source pixel becomes an `sx` × `sy` block. Each source row is
/// expanded once, into the block row's first destination row, which is then copied `sy − 1`
/// times below it (spec §6.4: scaling by duplicating whole rows).
///
/// Panics, writing nothing, if `src` holds fewer than `src_w * src_h` pixels or the scaled
/// picture does not lie in `dst`.
#[allow(clippy::too_many_arguments)] // The interface `dispd` uses (plan 7a Task 1).
pub fn scale_blit(
    dst: &mut [u32],
    dst_stride: usize,
    src: &[u32],
    src_w: u32,
    src_h: u32,
    sx: u32,
    sy: u32,
    dst_x: u32,
    dst_y: u32,
) {
    let w = src_w as usize;
    assert!(
        w.checked_mul(src_h as usize)
            .is_some_and(|n| n <= src.len()),
        "scale_blit: the source holds fewer than {src_w}×{src_h} pixels"
    );
    let scale = sx as usize;
    scale_rows(
        dst,
        dst_stride,
        src_w,
        src_h,
        sx,
        sy,
        dst_x,
        dst_y,
        |row, out| {
            for (block, &pixel) in out.chunks_exact_mut(scale).zip(&src[row * w..][..w]) {
                block.fill(pixel);
            }
        },
    );
}

/// [`scale_blit`] for a picture of palette indices: each source byte becomes a block of
/// `palette[byte]`.
///
/// Panics, writing nothing, if `src` holds fewer than `src_w * src_h` bytes or the scaled
/// picture does not lie in `dst`.
#[allow(clippy::too_many_arguments)] // The interface `dispd` uses (plan 7a Task 1).
pub fn scale_blit_indexed(
    dst: &mut [u32],
    dst_stride: usize,
    src: &[u8],
    palette: &[u32; 256],
    src_w: u32,
    src_h: u32,
    sx: u32,
    sy: u32,
    dst_x: u32,
    dst_y: u32,
) {
    let w = src_w as usize;
    assert!(
        w.checked_mul(src_h as usize)
            .is_some_and(|n| n <= src.len()),
        "scale_blit_indexed: the source holds fewer than {src_w}×{src_h} bytes"
    );
    let scale = sx as usize;
    scale_rows(
        dst,
        dst_stride,
        src_w,
        src_h,
        sx,
        sy,
        dst_x,
        dst_y,
        |row, out| {
            for (block, &index) in out.chunks_exact_mut(scale).zip(&src[row * w..][..w]) {
                block.fill(palette[usize::from(index)]);
            }
        },
    );
}

/// The CRC-32 lookup table (IEEE 802.3, reflected polynomial 0xEDB88320), built at compile
/// time.
const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut bit = 0;
        while bit < 8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0xEDB8_8320
            } else {
                c >> 1
            };
            bit += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

/// The CRC-32 (IEEE, as zlib's `crc32`) of the area `rect` of `pixels` (rows of `stride`
/// pixels): of its pixels' bytes in memory order (little-endian), row after row. 0 for an
/// empty rect.
///
/// Panics if the area does not lie in `pixels`.
pub fn crc32(pixels: &[u32], stride: usize, rect: Rect) -> u32 {
    let (x, y, w, h) = (
        rect.x as usize,
        rect.y as usize,
        rect.w as usize,
        rect.h as usize,
    );
    if w == 0 || h == 0 {
        return 0;
    }
    assert!(
        fits(pixels.len(), stride, x, y, w, h),
        "crc32: {rect:?} does not fit"
    );
    let mut crc = !0u32;
    for row in y..y + h {
        for &pixel in &pixels[row * stride + x..][..w] {
            for byte in pixel.to_le_bytes() {
                crc = CRC_TABLE[((crc ^ u32::from(byte)) & 0xff) as usize] ^ (crc >> 8);
            }
        }
    }
    !crc
}

/// The whole-number scale `(sx, sy)` of a `w` × `h` picture borrowed on a `screen_w` ×
/// `screen_h` screen (spec §9.4; plan 7c Task 4). Square pixels (`aspect_43` false): the
/// largest `s` with `w·s ≤ screen_w` and `h·s ≤ screen_h`, as `(s, s)`. 4:3 (`aspect_43`,
/// the decided general rule: pixel aspect `4h : 3w`, so the picture fills a 4:3 frame): for
/// `sy` from the largest that fits down to 1, `sx = round(sy · 4h / 3w)` (at least 1), the
/// first whose width fits (found in one step, without counting down). `(0, 0)` if the
/// picture fits at no scale (or is empty).
pub fn borrow_scale(w: u32, h: u32, screen_w: u32, screen_h: u32, aspect_43: bool) -> (u32, u32) {
    if w == 0 || h == 0 {
        return (0, 0);
    }
    let fit_x = screen_w / w;
    let fit_y = screen_h / h;
    if !aspect_43 {
        let s = fit_x.min(fit_y);
        return (s, s);
    }
    if fit_x == 0 || fit_y == 0 {
        return (0, 0);
    }
    // `sx = round(sy · 4h / 3w)` fits while `2 · sy · 4h < (2 · fit_x + 1) · 3w`: the tallest
    // `sy` that keeps it so, in one step rather than counting down. In 128 bits nothing
    // overflows (every product is below 2^70).
    let (w, h, fx) = (u128::from(w), u128::from(h), u128::from(fit_x));
    let tallest = ((2 * fx + 1) * 3 * w - 1) / (8 * h);
    let sy = tallest.min(u128::from(fit_y));
    if sy == 0 {
        return (0, 0);
    }
    // Halves round up; never below 1, and at most `fit_x` (a `u32`) by the choice of `sy`.
    let sx = ((8 * sy * h + 3 * w) / (6 * w)).max(1);
    (sx as u32, sy as u32)
}
