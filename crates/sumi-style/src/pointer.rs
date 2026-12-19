//! Native scale pointer masks shared by composition and scanout.
//! The top left pixel is the hotspot for both shapes.
pub const WIDTH: u32 = 14;
pub const HEIGHT: u32 = 21;

/// Ink, paper or transparent. The caller supplies the current theme and
/// swaps the two colours for button feedback.
pub fn sample(picking: bool, x: u8, y: u8) -> Option<bool> {
    if u32::from(x) >= WIDTH || u32::from(y) >= HEIGHT {
        return None;
    }
    if picking {
        return match x.min(y) {
            0 => Some(true),
            1 => Some(false),
            _ => None,
        };
    }
    match ARROW[y as usize].get(x as usize) {
        Some(b'#') => Some(true),
        Some(b'o') => Some(false),
        _ => None,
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

#[test]
fn outline_and_picking_are_clipped_at_native_extent() {
    assert_eq!(ARROW.len(), HEIGHT as usize);
    assert_eq!(ARROW.iter().map(|r| r.len()).max(), Some(WIDTH as usize));
    assert_eq!(sample(false, 0, 0), Some(false));
    assert_eq!(sample(false, 1, 2), Some(true));
    assert_eq!(sample(false, 4, 15), None);
    for pick in [true, false] {
        assert_eq!(sample(pick, 14, 0), None);
        assert_eq!(sample(pick, 0, 21), None);
    }
    assert_eq!(sample(true, 0, 20), Some(true));
    assert_eq!(sample(true, 13, 1), Some(false));
    assert_eq!(sample(true, 2, 2), None);
}
