//! Only complete candidates may replace the retained image. Source bytes
//! are never referenced through a process-shared Rust slice.
use sumi_blit::Format;
use sumi_proto::{BAD_MESSAGE, NO_SPACE, Status, screen::Rect};
const STRIP_PIXELS: usize = 16 * 1024;
pub struct Candidate {
    pixels: Vec<u32>,
    offset: usize,
    pub(crate) alpha: bool,
}
impl Candidate {
    pub fn new(r: Rect) -> Result<Self, Status> {
        Self::with_alpha(r, false)
    }
    pub fn with_alpha(r: Rect, alpha: bool) -> Result<Self, Status> {
        if !(1..=sumi_proto::window::MAX_WIDTH).contains(&r.w)
            || !(1..=sumi_proto::window::MAX_HEIGHT).contains(&r.h)
        {
            return Err(BAD_MESSAGE);
        }
        let len = (r.w * r.h) as usize;
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(len).map_err(|_| NO_SPACE)?;
        pixels.resize(len, 0);
        Ok(Self {
            pixels,
            offset: 0,
            alpha,
        })
    }
    pub fn step(
        &mut self,
        fmt: Format,
        read: impl FnOnce(u64, &mut [u8]) -> Result<(), Status>,
    ) -> Result<bool, Status> {
        let end = (self.offset + STRIP_PIXELS).min(self.pixels.len());
        let strip = &mut self.pixels[self.offset..end];
        if strip.is_empty() {
            return Err(BAD_MESSAGE);
        }
        // SAFETY: the initialized u32 slice is exclusively borrowed, with
        // no padding or invalid bit patterns. The closure cannot retain it.
        let bytes = unsafe {
            std::slice::from_raw_parts_mut(
                strip.as_mut_ptr().cast::<u8>(),
                std::mem::size_of_val(strip),
            )
        };
        read((self.offset * 4) as u64, bytes)?;
        if !self.alpha {
            for pixel in strip {
                let [b, g, r, _] = pixel.to_le_bytes();
                *pixel = fmt.pixel(r, g, b);
            }
        }
        self.offset = end;
        Ok(end == self.pixels.len())
    }
    pub fn finish(self) -> Result<Vec<u32>, Status> {
        if self.offset != self.pixels.len() {
            return Err(BAD_MESSAGE);
        }
        Ok(self.pixels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rect() -> Rect {
        Rect {
            x: 0,
            y: 0,
            w: 257,
            h: 100,
        }
    }
    const F: Format = Format {
        red_shift: 0,
        green_shift: 24,
        blue_shift: 8,
    };
    #[test]
    fn only_alpha_candidates_retain_the_fourth_byte() {
        let r = Rect {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
        };
        for alpha in [false, true] {
            let mut c = Candidate::with_alpha(r, alpha).unwrap();
            assert!(
                c.step(F, |_, b| {
                    b.copy_from_slice(&[0x03, 0x04, 0x05, 0x80]);
                    Ok(())
                })
                .unwrap()
            );
            assert_eq!(
                c.finish().unwrap(),
                [if alpha { 0x80050403 } else { F.pixel(5, 4, 3) }]
            );
        }
    }
    #[test]
    fn failed_later_read_never_publishes_a_prefix() {
        let mut c = Candidate::new(rect()).unwrap();
        assert_eq!(
            c.step(F, |off, b| {
                assert_eq!(off, 0);
                b.fill(77);
                Ok(())
            }),
            Ok(false)
        );
        assert_eq!(
            c.step(F, |off, b| {
                assert_eq!(off, 65536);
                b.fill(99);
                Err(NO_SPACE)
            }),
            Err(NO_SPACE)
        );
        assert_eq!(c.finish(), Err(BAD_MESSAGE));
    }
    #[test]
    fn conversion_ignores_x_and_does_not_alias_the_source() {
        let mut src = [0x12, 0x34, 0x56, 0xff].repeat(257 * 100);
        let mut c = Candidate::new(rect()).unwrap();
        let mut total = 0;
        while !c
            .step(F, |off, b| {
                let at = off as usize;
                b.copy_from_slice(&src[at..at + b.len()]);
                total += b.len();
                Ok(())
            })
            .unwrap()
        {}
        assert_eq!(total, src.len());
        let pixels = c.finish().unwrap();
        src.fill(0);
        assert!(pixels.iter().all(|p| *p == 0x34001256));
    }
    #[test]
    fn refuse_unbounded_geometry_before_allocating() {
        for w in [0, 1921, u32::MAX] {
            assert!(Candidate::new(Rect { w, ..rect() }).is_err());
        }
    }
}
