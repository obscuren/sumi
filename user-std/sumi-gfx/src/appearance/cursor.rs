//! Named 24-pixel masks. Sample at output scale after scene composition.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cursor {
    Arrow,
    Text,
    Hand,
    Horizontal,
    Vertical,
    DownRight,
    UpRight,
    Move,
    Wait,
    Crosshair,
}
impl Cursor {
    pub const ALL: [Self; 10] = [
        Self::Arrow,
        Self::Text,
        Self::Hand,
        Self::Horizontal,
        Self::Vertical,
        Self::DownRight,
        Self::UpRight,
        Self::Move,
        Self::Wait,
        Self::Crosshair,
    ];
    pub fn hotspot(self) -> (u8, u8) {
        match self {
            Self::Arrow => (0, 0),
            Self::Hand => (8, 2),
            _ => (11, 11),
        }
    }
    /// True for ink, false for paper and None outside the outline.
    pub fn sample(self, x: u8, y: u8) -> Option<bool> {
        if x >= 24 || y >= 24 {
            return None;
        }
        if self == Self::Arrow {
            let row = ARROW.get(y as usize)?;
            return match row.get(x as usize) {
                Some(b'#') => Some(true),
                Some(b'o') => Some(false),
                _ => None,
            };
        }
        let (x, y) = (x as i32 - 11, y as i32 - 11);
        if self.ink(x, y) {
            return Some(true);
        }
        (-1..=1)
            .any(|dx| (-1..=1).any(|dy| self.ink(x + dx, y + dy)))
            .then_some(false)
    }
    fn ink(self, x: i32, y: i32) -> bool {
        let (a, b) = (x.abs(), y.abs());
        let shaft = |a: i32, b: i32| a <= 9 && (b == 0 || a >= 6 && a + b == 9);
        let diagonal = |x: i32, y: i32| {
            x.abs() <= 7
                && y.abs() <= 7
                && (x == y || x * y > 0 && (x.abs() == 7 || y.abs() == 7) && (x - y).abs() <= 4)
        };
        match self {
            Self::Arrow => false,
            Self::Text => b <= 8 && (x == 0 || b == 8 && a <= 3),
            Self::Hand => {
                ((-4..=-2).contains(&x) && (-9..=3).contains(&y))
                    || ((-4..=6).contains(&x) && (-2..=6).contains(&y))
                    || ((-7..=-4).contains(&x) && (y - x - 7).abs() <= 1)
                    || ((-2..=4).contains(&x) && (7..=8).contains(&y))
            }
            Self::Horizontal => shaft(a, b),
            Self::Vertical => shaft(b, a),
            Self::DownRight => diagonal(x, y),
            Self::UpRight => diagonal(-x, y),
            Self::Move => shaft(a, b) || shaft(b, a),
            Self::Wait => {
                b <= 8
                    && (b == 8 && a <= 6
                        || b == a + 1
                        || y >= 4 && a < y - 2
                        || (-6..=-4).contains(&y) && a < b - 1)
            }
            Self::Crosshair => (a == 0 && b <= 9 || b == 0 && a <= 9) && a + b != 2,
        }
    }
}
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
