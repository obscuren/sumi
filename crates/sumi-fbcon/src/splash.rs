//! Shared early boot and display service painting. No heap, timing,
//! font loading or readback from the framebuffer.
use super::Surface;
use sumi_style::{BEVEL_LIGHT, DESK, DESK_TEXT, FACE, INK, OUTLINE, Rgb, SEAL};

pub fn graphical(cmdline: &str) -> bool {
    let mut modes = cmdline
        .split_ascii_whitespace()
        .filter_map(|s| s.strip_prefix("sumi.boot="));
    modes.next() == Some("graphical") && modes.next().is_none()
}
impl Surface<'_> {
    fn boot_valid(&self) -> bool {
        self.width >= 240
            && self.height >= 400
            && self.stride >= self.width
            && self.height <= self.pixels.len() / self.stride
    }
    fn rect(&mut self, x: usize, y: usize, w: usize, h: usize, c: Rgb) {
        let color = self.format.encode(c);
        for row in self.pixels.chunks_exact_mut(self.stride).skip(y).take(h) {
            row[x..x + w].fill(color);
        }
    }
    fn mask(&mut self, y: usize, w: usize, data: &[u8], ink: Rgb) {
        let start = (self.width - w) / 2;
        for (row, alpha) in self
            .pixels
            .chunks_exact_mut(self.stride)
            .skip(y)
            .zip(data.chunks_exact(w))
        {
            for (p, a) in row[start..start + w].iter_mut().zip(alpha) {
                let a = u32::from(*a);
                let mix = |fg: u8, bg: u8| {
                    ((u32::from(fg) * a + u32::from(bg) * (255 - a) + 127) / 255) as u8
                };
                *p = self.format.encode(Rgb(
                    mix(ink.0, DESK.0),
                    mix(ink.1, DESK.1),
                    mix(ink.2, DESK.2),
                ));
            }
        }
    }
    pub fn logo(&mut self) {
        if !self.boot_valid() {
            return;
        }
        let top = self.height / 2 - 170;
        self.mask(top, 110, sumi_font::ENSO, Rgb(42, 42, 40));
        self.rect((self.width - 110) / 2 + 91, top + 92, 8, 8, SEAL);
    }
    pub fn splash(&mut self, done: u16, total: u16) -> bool {
        if !self.boot_valid() {
            return false;
        }
        self.rect(0, 0, self.width, self.height, DESK);
        self.logo();
        let top = self.height / 2 - 170;
        self.mask(top + 133, 128, sumi_font::WORD, INK);
        self.mask(self.height - 46, 170, sumi_font::HINT, DESK_TEXT);
        let x = (self.width - 220) / 2;
        let y = top + 188;
        self.rect(x, y, 220, 8, BEVEL_LIGHT);
        self.rect(x, y, 219, 7, OUTLINE);
        self.rect(x + 1, y + 1, 218, 6, FACE);
        if total != 0 {
            self.rect(
                x + 1,
                y + 1,
                218 * usize::from(done.min(total)) / usize::from(total),
                6,
                INK,
            );
        }
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::PixelFormat;
    #[test]
    fn only_a_single_explicit_option_enables_the_splash() {
        assert!(graphical("foo sumi.boot=graphical"));
        for bad in [
            "",
            "sumi.boot=log",
            "sumi.boot=graphical sumi.boot=log",
            "sumi.boot=graphical2",
            "x=sumi.boot=graphical",
        ] {
            assert!(!graphical(bad));
        }
    }
    #[test]
    fn progress_is_clamped_and_stride_padding_survives() {
        let mut pixels = std::vec![0xffffffff;401*400];
        let mut s = Surface {
            pixels: &mut pixels,
            width: 400,
            height: 400,
            stride: 401,
            format: PixelFormat {
                red_shift: 16,
                green_shift: 8,
                blue_shift: 0,
            },
        };
        for (done, total, n) in [(0, 0, 0), (1, 2, 109), (9, 2, 218)] {
            assert!(s.splash(done, total));
            assert_eq!(
                s.pixels[219 * 401 + 91..219 * 401 + 309]
                    .iter()
                    .filter(|p| **p == s.format.encode(INK))
                    .count(),
                n
            );
            assert!(
                s.pixels
                    .as_chunks::<401>()
                    .0
                    .iter()
                    .all(|row| row[400] == 0xffffffff)
            );
        }
        s.width = 239;
        assert!(!s.splash(1, 2));
    }
}
