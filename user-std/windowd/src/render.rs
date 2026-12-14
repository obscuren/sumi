//! Reconstruct each dirty span from the scene. The cursor is always last.
use sumi_proto::{screen::Rect, window::AttachedDesktop};
use sumi_style::{DESK, INK, PAPER, Rgb};

// Hotspot at (0,0). Paper outline, ink fill, inverted while pressed.
const ARROW: [&[u8]; 21] = [
    b"o",
    b"oo",
    b"o#o",
    b"o##o",
    b"o###o",
    b"o####o",
    b"o#####o",
    b"o######o",
    b"o#######o",
    b"o########o",
    b"o#########o",
    b"o##########o",
    b"o###########o",
    b"o#######oooooo",
    b"o###oo##o",
    b"o##o o###o",
    b"o#o   o##o",
    b"oo    o###o",
    b"o      o##o",
    b"       ooo",
    b"        o",
];

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Scene {
    pub x: u32,
    pub y: u32,
    pub buttons: u8,
    #[cfg(feature = "desktop-tests")]
    pub marker: u8,
    #[cfg(feature = "desktop-tests")]
    pub tile: Option<Rect>,
}

#[cfg(feature = "desktop-tests")]
pub(super) const MARKER: Rect = Rect {
    x: 24,
    y: 24,
    w: 32,
    h: 32,
};

impl Scene {
    pub fn center(l: &AttachedDesktop) -> Self {
        Self {
            x: l.width / 2,
            y: l.height / 2,
            ..Default::default()
        }
    }
    pub fn cursor(self) -> Rect {
        Rect {
            x: self.x,
            y: self.y,
            w: 14,
            h: ARROW.len() as u32,
        }
    }
    pub fn draw(
        self,
        l: &AttachedDesktop,
        pixels: &mut [u32],
        r: Rect,
        #[cfg(feature = "desktop-tests")] fixture: &[u32],
    ) {
        let fmt = sumi_blit::Format {
            red_shift: l.red_shift,
            green_shift: l.green_shift,
            blue_shift: l.blue_shift,
        };
        let pack = |c: Rgb| fmt.pixel(c.0, c.1, c.2);
        let (ink, paper) = if self.buttons == 0 {
            (pack(INK), pack(PAPER))
        } else {
            (pack(PAPER), pack(INK))
        };
        let cursor = self.cursor();
        for y in r.y..r.y + r.h {
            let at = (y * l.stride) as usize;
            let row = &mut pixels[at..at + l.width as usize];
            row[r.x as usize..(r.x + r.w) as usize].fill(pack(DESK));
            // No client protocol in this milestone. The disposable image can
            // place one fully opaque surface underneath the pointer.
            #[cfg(feature = "desktop-tests")]
            {
                if self.marker != 0
                    && let Some(span) = span(r, MARKER, y)
                {
                    let fill = if self.marker == 1 {
                        sumi_style::STATUS_OK
                    } else {
                        sumi_style::STATUS_WARN
                    };
                    row[span].fill(pack(fill));
                }
                if let Some(tile) = self.tile
                    && let Some(span) = span(r, tile, y)
                {
                    let start = ((y - tile.y) * tile.w) as usize + span.start - tile.x as usize;
                    row[span.clone()].copy_from_slice(&fixture[start..start + span.len()]);
                }
            }
            if let Some(span) = span(r, cursor, y) {
                let mask = ARROW[(y - self.y) as usize];
                for x in span {
                    match mask.get(x - self.x as usize) {
                        Some(b'o') => row[x] = paper,
                        Some(b'#') => row[x] = ink,
                        _ => {}
                    }
                }
            }
        }
    }
}

fn span(damage: Rect, layer: Rect, y: u32) -> Option<std::ops::Range<usize>> {
    if y < layer.y || y >= layer.y + layer.h {
        return None;
    }
    let x = damage.x.max(layer.x);
    let end = (damage.x + damage.w).min(layer.x + layer.w);
    (x < end).then_some(x as usize..end as usize)
}
