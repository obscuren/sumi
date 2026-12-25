//! The strip on which Suzuri says that nothing was pasted.
use super::*;

/// The content of the first terminal on an empty desktop: its place and its size.
const CONTENT: (usize, usize, usize, usize) = (100, 108, 720, 440);
/// What Suzuri leaves free around its text, and the size of a letter.
const MARGIN: usize = 8;
const LETTER: (usize, usize) = (8, 19);
const SAYS: &str = "Nothing was pasted.";
/// `SEAL`, `PAPER` and `TERM_BG` in `sumi-style`.
const MARK: [u8; 3] = [184, 67, 46];
const PAPER: [u8; 3] = [216, 215, 210];
const TERMINAL: [u8; 3] = [50, 51, 50];

/// Its rows on the screen: the last line of text, and what is free below that.
fn rows() -> std::ops::Range<usize> {
    let (_, y, _, h) = CONTENT;
    let lines = (h - 2 * MARGIN) / LETTER.1;
    y + MARGIN + (lines - 1) * LETTER.1..y + h
}
/// Waits for this colour in the lowest corner. The mark is there as long as the strip is.
fn corner<'a>(color: [u8; 3]) -> qemu::PixelMatch<'a> {
    qemu::PixelMatch {
        reference: qemu::PixelSource::Solid(color),
        from: (0, 0),
        to: (CONTENT.0, rows().end - 1),
        alternate: None,
        size: (1, 1),
    }
}
pub(super) fn is_there<'a>() -> qemu::PixelMatch<'a> {
    corner(MARK)
}
pub(super) fn is_gone<'a>() -> qemu::PixelMatch<'a> {
    corner(TERMINAL)
}

/// The strip is at the lower edge of the terminal, from side to side, and has ink where its letters
/// are and nowhere else. This reads no letters: "Nothing was copied." would pass as well.
pub(super) fn check(picture: &[u8], screen: (usize, usize)) -> Result<(), String> {
    let (w, h, pixels) = qemu::ppm(picture)?;
    if (w, h) != screen {
        return Err("the size of the picture".into());
    }
    let at = |x: usize, y: usize| &pixels[3 * (y * w + x)..][..3];
    let (left, _, width, _) = CONTENT;
    let (sides, rows) = (left..left + width, rows());
    if !sides.clone().all(|x| at(x, rows.start - 1) == TERMINAL) {
        return Err("it is higher than its line".into());
    }
    let mark = left..left + MARGIN / 2;
    if !rows.clone().all(|y| mark.clone().all(|x| at(x, y) == MARK)) {
        return Err("no mark at its left".into());
    }
    let text = (left + MARGIN, rows.start + (rows.len() - LETTER.1) / 2);
    let mut inked = [false; CONTENT.2 / LETTER.0];
    for y in rows {
        for x in mark.end..sides.end {
            if at(x, y) == PAPER {
                continue;
            }
            if x < text.0 || !(text.1..text.1 + LETTER.1).contains(&y) {
                return Err(format!("something beside its text, at {x}, {y}"));
            }
            inked[(x - text.0) / LETTER.0] = true
        }
    }
    let letters = SAYS
        .chars()
        .map(|c| c != ' ')
        .chain(std::iter::repeat(false));
    if !inked.into_iter().eq(letters.take(inked.len())) {
        return Err(format!("not the words {SAYS:?}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: (usize, usize) = (1280, 800);
    /// The desktop with a terminal. `says`: the words on the strip, whose rows begin at `y`.
    fn picture((w, h): (usize, usize), says: Option<&str>, y: usize) -> Vec<u8> {
        let mut pixels = vec![[143u8, 142, 137]; w * h];
        let mut fill = |x: usize, y: usize, width: usize, height: usize, color| {
            for row in pixels.chunks_mut(w).skip(y).take(height) {
                row[x..x + width].fill(color)
            }
        };
        fill(100, 108, 720, 440, TERMINAL);
        // The prompt.
        fill(108, 119, 152, 10, [143, 168, 196]);
        if let Some(says) = says {
            fill(100, y, 720, 33, PAPER);
            fill(100, y, 4, 33, MARK);
            for (i, _) in says.char_indices().filter(|(_, c)| *c != ' ') {
                fill(109 + 8 * i, y + 11, 6, 11, [38, 38, 36])
            }
        }
        let mut picture = format!("P6\n{w} {h}\n255\n").into_bytes();
        picture.extend(pixels.into_iter().flatten());
        picture
    }
    fn waits(wait: qemu::PixelMatch, picture: &[u8]) -> bool {
        wait.matches(&[], picture).unwrap()
    }

    #[test]
    fn the_strip_is_seen_only_if_it_says_its_words_at_the_lower_edge() {
        for screen in [SCREEN, (1920, 1200)] {
            let there = picture(screen, Some(SAYS), 515);
            assert_eq!(check(&there, screen), Ok(()));
            assert!(waits(is_there(), &there) && !waits(is_gone(), &there));
            let gone = picture(screen, None, 0);
            assert!(check(&gone, screen).is_err());
            assert!(waits(is_gone(), &gone) && !waits(is_there(), &gone));
        }
        for (says, y) in [
            ("", 515),
            ("Something was pasted.", 515),
            ("Nothing was pasted", 515),
            ("Nothing was pasted. What", 515),
            (SAYS, 108),
            (SAYS, 514),
            (SAYS, 516),
        ] {
            assert!(
                check(&picture(SCREEN, Some(says), y), SCREEN).is_err(),
                "{says:?} {y}"
            )
        }
        // One wrong point: above it, in the mark, before the text, over it and at the right.
        for (x, y, color) in [
            (400, 514, PAPER),
            (103, 547, PAPER),
            (105, 530, TERMINAL),
            (118, 518, TERMINAL),
            (819, 547, TERMINAL),
        ] {
            let mut there = picture(SCREEN, Some(SAYS), 515);
            let at = there.len() - 3 * (SCREEN.0 * SCREEN.1 - (y * SCREEN.0 + x));
            there[at..at + 3].copy_from_slice(&color);
            assert!(check(&there, SCREEN).is_err(), "{x} {y}")
        }
        assert!(check(&picture(SCREEN, Some(SAYS), 515), (1920, 1200)).is_err())
    }
}
