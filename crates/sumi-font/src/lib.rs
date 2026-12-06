//! Build-time rasterised JetBrains Mono atlas (alpha coverage, one cell per glyph).
#![no_std]

#[cfg(test)]
extern crate std;

include!(concat!(env!("OUT_DIR"), "/glyphs.rs"));

/// Alpha bitmap (`CELL_W * CELL_H`, row-major) for `c`. Covers U+0020..=U+007E and U+FFFD;
/// anything else yields the U+FFFD glyph.
pub fn glyph(c: char) -> &'static [u8] {
    let i = match c {
        ' '..='~' => c as usize - 0x20,
        _ => GLYPH_COUNT - 1,
    };
    &ATLAS[i * CELL_W * CELL_H..(i + 1) * CELL_W * CELL_H]
}

#[cfg(test)]
mod tests {
    use super::*;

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
            .chain(['\u{FFFD}'])
        {
            assert_eq!(glyph(c).len(), CELL_W * CELL_H, "{c:?}");
        }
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
