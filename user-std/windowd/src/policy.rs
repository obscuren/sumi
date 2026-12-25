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
/// Neither a window nor `Room::shrink` makes a frame lower than this.
const LOWEST: u32 = 132;
/// What windows do not get of the screen. The bottom belongs to the bar. The
/// top is lent for a time: windows in it are shown smaller, and a window's own
/// place stays that of the full desktop. All bounds are those of the frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Room {
    pub output: (u32, u32),
    pub top: u32,
    pub bottom: u32,
}
impl Room {
    /// The desktop never gets lower than this for room at the top.
    pub const DESKTOP: u32 = 205;
    /// As much of `wish` as the desktop can spare.
    pub fn new(output: (u32, u32), wish: u32, bottom: u32) -> Self {
        let spare = output
            .1
            .saturating_sub(bottom)
            .saturating_sub(Self::DESKTOP);
        Self {
            output,
            top: wish.min(spare),
            bottom,
        }
    }
    /// The top and the lower edge, if there is room at the top.
    fn edges(self) -> Option<(i64, i64)> {
        let end = self.output.1.saturating_sub(self.bottom);
        (self.top != 0 && self.top < end).then_some((self.top.into(), end.into()))
    }
    /// A normal window as it is shown in this room.
    pub fn shrink(self, full: Bounds) -> Bounds {
        let Some((top, end)) = self.edges() else {
            return full;
        };
        let left = end - top;
        let least = full.h.min(LOWEST);
        let h = divide(i64::from(full.h) * left, end)
            .max(least.into())
            .min(left);
        let y = top + divide(i64::from(full.y) * left, end);
        Bounds {
            y: y.min(end - h).max(top) as i32,
            h: h as u32,
            ..full
        }
    }
    /// The place in the full desktop of a window that was shown as `shown`
    /// for `full`, and that the person left at `now`. What they did not touch
    /// keeps its number.
    pub fn grow(self, full: Bounds, shown: Bounds, now: Bounds) -> Bounds {
        let Some((top, end)) = self.edges() else {
            return now;
        };
        let edges = |b: Bounds| (i64::from(b.y), i64::from(b.y) + i64::from(b.h));
        let ((up, low), (from_up, from_low), (to_up, to_low)) =
            (edges(now), edges(shown), edges(full));
        let (y, h) = if now.h == shown.h {
            // The lowest place stays the lowest, whatever the two heights are.
            let lowest = (end - i64::from(shown.h), end - i64::from(full.h));
            (
                along(up, [(top, 0), (from_up, to_up), lowest]),
                full.h.into(),
            )
        } else {
            let edge = |at, from, to| along(at, [(top, 0), (from, to), (end, end)]);
            let (mut a, mut b) = (edge(up, from_up, to_up), edge(low, from_low, to_low));
            let least = i64::from(now.h.min(LOWEST));
            if b - a < least {
                if low == from_low {
                    a = b - least;
                } else {
                    b = a + least;
                }
            }
            (a, b - a)
        };
        let h = h.min(end);
        Bounds {
            y: y.clamp(0, end - h) as i32,
            h: h as u32,
            ..now
        }
    }
}
/// To the nearest whole number. `by` is above 0.
fn divide(n: i64, by: i64) -> i64 {
    (2 * n + by).div_euclid(2 * by)
}
/// Straight lines through three points, each `(from, to)`, in the order of `from`.
fn along(at: i64, [first, middle, last]: [(i64, i64); 3]) -> i64 {
    if at == middle.0 {
        return middle.1;
    }
    let (a, b, end) = if at < middle.0 {
        (first, middle, first)
    } else {
        (middle, last, last)
    };
    if a.0 >= b.0 {
        return end.1;
    }
    a.1 + divide((at - a.0) * (b.1 - a.1), b.0 - a.0)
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
