//! What surrounds `dispd`'s dialogs, the admin box and the consent sheet (phase 9.11 K1,
//! decision 3, invariants A7 and D7j): a red rim around the whole output while one is up,
//! and on F6 the desktop's frame from their first paint there behind it.
//!
//! The backdrop is a frozen copy ([`Frozen`], phase 9.11 K1d) that `dispd` takes once, into
//! its own memory, from the seat's slot it last presented ([`crate::seat::Presentation::shown`])
//! at the first F6 paint of a dialog, never from a frame the compositor sends while the
//! dialog is up: compositor input and presentation stay blocked until it closes. Every later
//! repaint of the whole protected screen (the next box, the GPU blanked the private image, a
//! returned head) paints that copy again and never reads the compositor's slots; it is let go
//! when the last dialog closes. With no frame presented, or no copy to be had, it is the desk.
use std::ops::Range;

use sumi_blit::Format;
use sumi_style::{DESK, SEAL};

use crate::seat::STRIP_BYTES;

/// How wide the rim is.
pub const RIM_PX: u32 = 4;

/// Draws the rim in the theme's seal red along the four edges of the `width` × `height`
/// output at the top left of `fb` (rows of `stride` pixels), only on the rows in `rows`.
/// Nothing inside the rim is touched.
pub fn rim(
    fb: &mut [u32],
    stride: usize,
    format: Format,
    width: u32,
    height: u32,
    rows: Range<u32>,
) {
    let width = width.min(stride as u32);
    let height = height.min((fb.len() / stride.max(1)) as u32);
    if width < 2 * RIM_PX || height < 2 * RIM_PX {
        return;
    }
    let seal = format.pixel(SEAL.0, SEAL.1, SEAL.2);
    let side = RIM_PX as usize;
    for y in rows.start..rows.end.min(height) {
        let row = &mut fb[y as usize * stride..y as usize * stride + width as usize];
        if y < RIM_PX || y >= height - RIM_PX {
            row.fill(seal);
        } else {
            row[..side].fill(seal);
            let w = row.len();
            row[w - side..].fill(seal);
        }
    }
}

/// The rows of the output that `dispd`'s status row and the screen area under a dialog take
/// (phase 9.11 K1e, invariant D8): by default the row is the band under the screen area, at
/// the bottom; with `dialog_row = top` in `console.conf` and one of `dispd`'s dialogs holding
/// F6 in front, it is the band at the top and the dialog's area is the rest, below it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bands {
    /// The status row's rows, the full width.
    pub row: Range<u32>,
    /// The rows the dialog is centred in, clear of the row.
    pub area: Range<u32>,
}

/// Whether `dispd`'s status row goes at the top of the output now (phase 9.11 K1e): the
/// setting says `top` (`dialog_row = top`) and one of `dispd`'s dialogs, an admin box or the
/// consent sheet, holds F6 in front. Never on a console, and never while the greeter or the
/// lock screen's form is up.
pub fn row_on_top(top: bool, state: &crate::state::State) -> bool {
    top && state.front() == crate::state::DESKTOP && state.rimmed() && state.form().is_none()
}

/// The [`Bands`] of an output `full_height` rows high whose screen area is `height` rows:
/// `top` when the setting is `top` and a dialog holds F6 in front (only then).
pub fn bands(top: bool, height: u32, full_height: u32) -> Bands {
    let band = full_height.saturating_sub(height);
    if top {
        Bands {
            row: 0..band,
            area: band..full_height,
        }
    } else {
        Bands {
            row: height..full_height,
            area: 0..height,
        }
    }
}

/// The backdrop of `dispd`'s dialogs on F6 (phase 9.11 K1d, invariants A7 and D7j): one
/// copy, in `dispd`'s own memory, of the desktop's frame on screen at the first F6 paint of a
/// dialog, taken once ([`Frozen::take`]) and painted by every later repaint while a dialog stays
/// up ([`Frozen::paint`]: the next box, the GPU's blank, a returned head, the sheet's
/// redraw), so nothing the compositor draws into its slots afterwards is ever shown. It is
/// let go ([`Frozen::release`], its memory freed) when the last dialog on F6 closes.
#[derive(Default)]
pub struct Frozen {
    /// The frame's pixels, rows of `size.0`, in the framebuffer's pixel format.
    pixels: Vec<u32>,
    /// The frame's size; `None` when there was none to take.
    size: Option<(u32, u32)>,
    taken: bool,
}

/// What [`Frozen::take`] found.
#[derive(Debug, PartialEq, Eq)]
pub enum Taken<E> {
    /// The frame is copied.
    Frame,
    /// There was no frame (none presented yet): the backdrop is the desk colour.
    NoFrame,
    /// Its memory could not be had: the desk colour.
    NoMemory,
    /// A read failed: the desk colour.
    Failed(E),
}

impl Frozen {
    /// Whether the copy was taken (with a frame or not) since the last [`Frozen::release`].
    pub fn taken(&self) -> bool {
        self.taken
    }

    /// Takes the copy, once until [`Frozen::release`]: the `size` image whose rows of
    /// `size.0` pixels `read(offset, bytes)` copies (the seat slot `dispd` last presented),
    /// read straight into this copy's memory in strips of at most [`STRIP_BYTES`]. The
    /// memory is reserved fallibly, so a full heap gives the desk colour, never an abort.
    /// After a failure the copy holds no frame; a later call before a release reads nothing.
    pub fn take<E>(
        &mut self,
        size: Option<(u32, u32)>,
        mut read: impl FnMut(u64, &mut [u8]) -> Result<(), E>,
    ) -> Taken<E> {
        if self.taken {
            return if self.size.is_some() {
                Taken::Frame
            } else {
                Taken::NoFrame
            };
        }
        self.taken = true;
        self.size = None;
        let Some((w, h)) = size.filter(|&(w, h)| w > 0 && h > 0) else {
            self.pixels = Vec::new();
            return Taken::NoFrame;
        };
        let n = (w as usize)
            .checked_mul(h as usize)
            .filter(|n| n.checked_mul(4).is_some());
        self.pixels.clear();
        let Some(n) = n.filter(|&n| self.pixels.try_reserve_exact(n).is_ok()) else {
            self.pixels = Vec::new();
            return Taken::NoMemory;
        };
        self.pixels.resize(n, 0);
        // SAFETY: exactly `n` initialized words, exclusively borrowed until the reads return;
        // every bit pattern is a valid `u32`.
        let bytes =
            unsafe { std::slice::from_raw_parts_mut(self.pixels.as_mut_ptr().cast::<u8>(), n * 4) };
        for (i, strip) in bytes.chunks_mut(STRIP_BYTES).enumerate() {
            if let Err(e) = read((i * STRIP_BYTES) as u64, strip) {
                self.pixels = Vec::new();
                return Taken::Failed(e);
            }
        }
        self.size = Some((w, h));
        Taken::Frame
    }

    /// Paints the copy over the `width` × `height` output in `fb` (rows of `stride` pixels).
    /// What the copy does not cover, or all of it when it holds no frame, is the desk colour.
    /// Whether a frame was painted.
    pub fn paint(
        &self,
        fb: &mut [u32],
        stride: usize,
        format: Format,
        (width, height): (u32, u32),
    ) -> bool {
        let width = width.min(stride as u32) as usize;
        let height = (height as usize).min(fb.len() / stride.max(1));
        let desk = format.pixel(DESK.0, DESK.1, DESK.2);
        let (sw, rows) = match self.size {
            Some((sw, sh)) => (sw as usize, (sh as usize).min(height)),
            None => (0, 0),
        };
        let cols = sw.min(width);
        for (y, row) in fb.chunks_mut(stride).take(height).enumerate() {
            if y < rows {
                row[..cols].copy_from_slice(&self.pixels[y * sw..y * sw + cols]);
                row[cols..width].fill(desk);
            } else {
                row[..width].fill(desk);
            }
        }
        self.size.is_some()
    }

    /// Lets the copy go, freeing its memory: the last dialog on F6 closed.
    pub fn release(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XRGB: Format = Format {
        red_shift: 16,
        green_shift: 8,
        blue_shift: 0,
    };

    fn px(c: sumi_style::Rgb) -> u32 {
        XRGB.pixel(c.0, c.1, c.2)
    }

    /// The rim covers exactly the outer `RIM_PX` pixels of the output, on the rows asked
    /// for only, and nothing past the output's width in a wider stride.
    #[test]
    fn the_rim_is_the_outer_edge_only() {
        let (w, h, stride) = (64u32, 40u32, 70usize);
        let mut fb = vec![7u32; stride * h as usize];
        rim(&mut fb, stride, XRGB, w, h, 0..h);
        for y in 0..h {
            for x in 0..stride as u32 {
                let p = fb[y as usize * stride + x as usize];
                let edge =
                    x < w && (x < RIM_PX || x >= w - RIM_PX || y < RIM_PX || y >= h - RIM_PX);
                assert_eq!(p == px(SEAL), edge, "({x}, {y})");
                if !edge {
                    assert_eq!(p, 7, "({x}, {y})");
                }
            }
        }
        // Only the rows asked for: the status row's band, say.
        let mut fb = vec![7u32; stride * h as usize];
        rim(&mut fb, stride, XRGB, w, h, 30..h);
        assert!(fb[..30 * stride].iter().all(|&p| p == 7));
        assert_eq!(fb[30 * stride], px(SEAL));
        assert_eq!(fb[(h as usize - 1) * stride + 20], px(SEAL));
        assert_eq!(fb[30 * stride + 20], 7);
    }

    /// A reader of the slot image `image`, counting its calls.
    fn reader<'a>(
        image: &'a std::cell::RefCell<Vec<u32>>,
        calls: &'a std::cell::Cell<usize>,
    ) -> impl FnMut(u64, &mut [u8]) -> Result<(), ()> + 'a {
        move |off, b| {
            calls.set(calls.get() + 1);
            let image = image.borrow();
            for (i, chunk) in b.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                chunk.copy_from_slice(&image[off as usize / 4 + i].to_ne_bytes());
            }
            Ok(())
        }
    }

    /// Phase 9.11 K1d: the backdrop is the slot's image as it was when the copy was taken,
    /// not black and not what the framebuffer held; taken once, so later repaints paint the
    /// same picture even after the compositor drew into its slot, without reading it again.
    /// Past the image it is the desk colour; released, the next dialog takes a new copy.
    #[test]
    fn the_backdrop_is_frozen_when_the_dialog_goes_up() {
        // Wider than one strip, so the copy is read in several.
        let (w, h, stride) = (300u32, 300u32, 310usize);
        assert!((w * h * 4) as usize > STRIP_BYTES);
        let first: Vec<u32> = (0..(w * h)).map(|i| 0x0100_0000 | i).collect();
        let image = std::cell::RefCell::new(first.clone());
        let calls = std::cell::Cell::new(0);
        let mut frozen = Frozen::default();
        assert!(!frozen.taken());
        assert_eq!(
            frozen.take(Some((w, h)), reader(&image, &calls)),
            Taken::Frame
        );
        assert!(frozen.taken());
        let reads = calls.get();
        assert_eq!(reads, ((w * h * 4) as usize).div_ceil(STRIP_BYTES));
        // The compositor draws into the slot afterwards.
        image.borrow_mut().fill(0x00ff_00ff);
        let check = |frozen: &Frozen| {
            let mut fb = vec![0u32; stride * h as usize];
            assert!(frozen.paint(&mut fb, stride, XRGB, (w, h)));
            for y in 0..h as usize {
                assert_eq!(
                    &fb[y * stride..y * stride + w as usize],
                    &first[y * w as usize..(y + 1) * w as usize]
                );
                assert_eq!(fb[y * stride + w as usize], 0, "past the output: untouched");
            }
        };
        check(&frozen);
        // A later repaint (the next box, the GPU's blank) takes nothing new.
        assert_eq!(
            frozen.take(Some((w, h)), reader(&image, &calls)),
            Taken::Frame
        );
        assert_eq!(calls.get(), reads, "the slot is not read again");
        check(&frozen);
        // The last dialog closed: let go; the next dialog's copy is the slot as it is then.
        frozen.release();
        assert!(!frozen.taken());
        assert_eq!(
            frozen.take(Some((w, h)), reader(&image, &calls)),
            Taken::Frame
        );
        let mut fb = vec![0u32; stride * h as usize];
        assert!(frozen.paint(&mut fb, stride, XRGB, (w, h)));
        assert_eq!(fb[0], 0x00ff_00ff);
    }

    /// A frame smaller than the output leaves the desk around it; no frame, a failed read or
    /// no memory give the desk, never black, and nothing is read again until released.
    #[test]
    fn without_a_frame_the_backdrop_is_the_desk() {
        let (w, h, stride) = (48u32, 30u32, 50usize);
        let mut frozen = Frozen::default();
        let small = |_: u64, b: &mut [u8]| -> Result<(), ()> {
            b.fill(0x11);
            Ok(())
        };
        assert_eq!(frozen.take(Some((20, 10)), small), Taken::Frame);
        let mut fb = vec![0u32; stride * h as usize];
        assert!(frozen.paint(&mut fb, stride, XRGB, (w, h)));
        assert_eq!(fb[0], 0x1111_1111);
        assert_eq!(fb[20], px(DESK));
        assert_eq!(fb[10 * stride], px(DESK));
        let desk = |fb: &[u32]| {
            fb.chunks(stride)
                .all(|r| r[..w as usize].iter().all(|&p| p == px(DESK)))
        };
        for size in [None, Some((0, h))] {
            let mut frozen = Frozen::default();
            let never = |_: u64, _: &mut [u8]| -> Result<(), ()> { panic!("read") };
            assert_eq!(frozen.take(size, never), Taken::NoFrame);
            let mut fb = vec![0u32; stride * h as usize];
            assert!(!frozen.paint(&mut fb, stride, XRGB, (w, h)));
            assert!(desk(&fb));
        }
        let mut frozen = Frozen::default();
        let fail = |_: u64, _: &mut [u8]| -> Result<(), u8> { Err(7) };
        assert_eq!(frozen.take(Some((w, h)), fail), Taken::Failed(7));
        let never = |_: u64, _: &mut [u8]| -> Result<(), u8> { panic!("read again") };
        assert_eq!(frozen.take(Some((w, h)), never), Taken::NoFrame);
        let mut fb = vec![0u32; stride * h as usize];
        assert!(!frozen.paint(&mut fb, stride, XRGB, (w, h)));
        assert!(desk(&fb));
        // More than the address space: refused, not an abort.
        let mut frozen = Frozen::default();
        let never = |_: u64, _: &mut [u8]| -> Result<(), ()> { panic!("read") };
        assert_eq!(
            frozen.take(Some((u32::MAX, u32::MAX)), never),
            Taken::NoMemory
        );
    }
}
