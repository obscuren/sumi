//! Build-time rasterised JetBrains Mono atlas (alpha coverage, one cell per glyph).
#![no_std]

#[cfg(test)]
extern crate std;

include!(concat!(env!("OUT_DIR"), "/glyphs.rs"));

/// Coverage masks shared by early boot and the trusted display service.
pub static ENSO: &[u8; 110 * 110] = include_bytes!(concat!(env!("OUT_DIR"), "/enso.mask"));
pub static WORD: &[u8; 128 * 32] = include_bytes!(concat!(env!("OUT_DIR"), "/word.mask"));
pub static HINT: &[u8; 170 * 20] = include_bytes!(concat!(env!("OUT_DIR"), "/hint.mask"));

/// Number of printable ASCII glyphs (U+0020..=U+007E) at the start of the atlas.
const ASCII_COUNT: usize = 0x7F - 0x20;

/// Alpha bitmap (`CELL_W * CELL_H`, row-major) for `c`. Covers U+0020..=U+007E, the characters
/// in [`EXTRA`] and U+FFFD; anything else yields the U+FFFD glyph.
pub fn glyph(c: char) -> &'static [u8] {
    let i = match c {
        ' '..='~' => c as usize - 0x20,
        _ => EXTRA
            .iter()
            .position(|&e| e == c)
            .map_or(GLYPH_COUNT - 1, |p| ASCII_COUNT + p),
    };
    &ATLAS[i * CELL_W * CELL_H..(i + 1) * CELL_W * CELL_H]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enso_has_a_brush_and_a_clear_centre() {
        let ink = ENSO.iter().filter(|&&c| c >= 128).count();
        assert!((1000..4200).contains(&ink), "{ink}");
        assert_eq!(ENSO[55 * 110 + 55], 0);
    }

    #[test]
    fn space_is_blank() {
        assert!(glyph(' ').iter().all(|&b| b == 0));
    }

    #[test]
    fn letters_have_ink() {
        assert!(glyph('A').iter().any(|&b| b > 128));
    }

    #[test]
    fn every_glyph_has_cell_size() {
        for c in (0x20u32..=0x7E)
            .filter_map(char::from_u32)
            .chain(EXTRA)
            .chain(['\u{FFFD}'])
        {
            assert_eq!(glyph(c).len(), CELL_W * CELL_H, "{c:?}");
        }
    }

    #[test]
    fn extra_glyphs_have_their_own_ink() {
        assert_eq!(GLYPH_COUNT, ASCII_COUNT + EXTRA.len() + 1);
        for c in ['\u{25A0}', '\u{B7}', '\u{D7}'] {
            assert!(EXTRA.contains(&c), "{c:?}");
            assert_ne!(glyph(c), glyph('\u{FFFD}'), "{c:?}");
            assert!(glyph(c).iter().any(|&b| b > 128), "{c:?}");
        }
        // The seal square is solid: far more ink than the dot.
        let ink = |c| glyph(c).iter().filter(|&&b| b > 128).count();
        assert!(ink('\u{25A0}') > 4 * ink('\u{B7}'));
    }

    #[test]
    fn unknown_falls_back() {
        assert_eq!(glyph('é'), glyph('\u{FFFD}'));
    }

    #[test]
    fn descender_below_baseline() {
        // Strong ink only: round glyphs like 'a' overshoot the baseline by a faint sub-pixel row.
        let bottom = |c| {
            let g = glyph(c);
            g[CELL_W * (CELL_H * 3 / 4)..].iter().any(|&b| b > 128)
        };
        assert!(bottom('g'));
        assert!(!bottom('a'));
    }
}
