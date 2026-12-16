//! All public coordinates are logical. Only the seat adapter uses unsigned
//! pixel offsets. A validated output fits the largest negotiable backing.
use sumi_proto::{BAD_MESSAGE, Status, window::*};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}
impl Bounds {
    fn overlap(self, b: Self) -> u64 {
        fn span(x: i32, w: u32, y: i32, h: u32) -> u64 {
            let (x, y) = (i64::from(x), i64::from(y));
            ((x + i64::from(w)).min(y + i64::from(h)) - x.max(y)).max(0) as u64
        }
        span(self.x, self.w, b.x, b.w) * span(self.y, self.h, b.y, b.h)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Output {
    pub id: u64,
    pub bounds: Bounds,
    pub scale: u8,
    /// Left, top, right, bottom.
    pub insets: [u32; 4],
}
impl Output {
    pub fn pixels(self) -> (u32, u32) {
        (
            self.bounds.w.saturating_mul(self.scale.into()),
            self.bounds.h.saturating_mul(self.scale.into()),
        )
    }
    fn valid(self) -> bool {
        let b = self.bounds;
        let [l, t, r, d] = self.insets;
        let (w, h) = self.pixels();
        self.id != 0
            && matches!(self.scale, 1 | 2)
            && w <= MAX_WIDTH
            && h <= MAX_HEIGHT
            && b.x.checked_add_unsigned(b.w).is_some()
            && b.y.checked_add_unsigned(b.h).is_some()
            && b.w.saturating_sub(l).saturating_sub(r) >= 168
            && b.h.saturating_sub(t).saturating_sub(d) >= 132
    }
    pub fn place(self, normal: Bounds, state: u8) -> Bounds {
        let b = self.bounds;
        if !self.valid() || state == FULLSCREEN {
            return b;
        }
        let [l, t, r, d] = self.insets;
        let mut a = Bounds {
            x: b.x + l as i32,
            y: b.y + t as i32,
            w: b.w - l - r,
            h: b.h - t - d,
        };
        match state {
            MAXIMIZED => a,
            SNAP_LEFT | SNAP_RIGHT if a.w >= 336 => {
                let half = a.w / 2;
                if state == SNAP_LEFT {
                    a.w = half;
                } else {
                    a.x += half as i32;
                    a.w -= half;
                }
                a
            }
            _ => {
                let w = normal.w.clamp(168, a.w);
                let h = normal.h.clamp(132, a.h);
                Bounds {
                    x: normal.x.clamp(a.x, a.x + (a.w - w) as i32),
                    y: normal.y.clamp(a.y, a.y + (a.h - h) as i32),
                    w,
                    h,
                }
            }
        }
    }
}
#[derive(Debug)]
pub struct Layout<'a> {
    primary: u64,
    outputs: &'a [Output],
}
impl<'a> Layout<'a> {
    pub fn new(primary: u64, outputs: &'a [Output]) -> Result<Self, Status> {
        if outputs.len() > 16 || !outputs.iter().any(|o| o.id == primary) {
            return Err(BAD_MESSAGE);
        }
        for (i, o) in outputs.iter().enumerate() {
            if !o.valid()
                || outputs[..i]
                    .iter()
                    .any(|p| p.id == o.id || p.bounds.overlap(o.bounds) > 0)
            {
                return Err(BAD_MESSAGE);
            }
        }
        Ok(Self { primary, outputs })
    }
    pub fn choose(&self, b: Bounds, previous: u64) -> Output {
        *self
            .outputs
            .iter()
            .max_by_key(|o| {
                let area = o.bounds.overlap(b);
                (
                    area,
                    area != 0 && o.id == previous,
                    o.id == self.primary,
                    std::cmp::Reverse(o.id),
                )
            })
            .unwrap()
    }
}
#[cfg(test)]
mod tests;
