use super::*;
use Says::{Copied, LeftOut, Pasted};

const PAPER_PIXEL: u32 = XRGB.pixel(PAPER.0, PAPER.1, PAPER.2);
const SEAL_PIXEL: u32 = XRGB.pixel(SEAL.0, SEAL.1, SEAL.2);

#[test]
fn it_has_its_whole_text_or_loses_the_last_sentence() {
    for says in [Pasted, LeftOut, Copied] {
        for cols in 2..=120 {
            for rows in 1..=30 {
                for cursor in [None, Some(0), Some(rows / 2), Some(rows - 1)] {
                    let (lines, top) = lay(says, (cols, rows), cursor);
                    let what = format!("{says:?} {cols} {rows} {cursor:?} {lines:?}");
                    assert!(!lines.is_empty() && lines.len() <= rows, "{what}");
                    assert!(lines.iter().all(|line| line.len() <= cols), "{what}");
                    // 320 pixels have 38 columns and 200 have 10 rows.
                    let text = lines.join(" ");
                    if cols >= 7 && rows >= 10 {
                        assert!(text == says.text() || text == says.first(), "{what}")
                    }
                    if cols >= 30 && rows > 6 {
                        assert_eq!(text, says.text(), "{what}");
                        let place = if top {
                            0..lines.len()
                        } else {
                            rows - lines.len()..rows
                        };
                        assert!(cursor.is_none_or(|row| !place.contains(&row)), "{what}");
                        // It is only at the top if it has to be.
                        assert_eq!(top, cursor == Some(rows - 1), "{what}")
                    }
                }
            }
        }
    }
    assert_eq!(LeftOut.first(), Pasted.text());
    assert_eq!(Pasted.first(), "Nothing was pasted.");
    assert_eq!(Copied.first(), "Nothing was copied.");
}
fn picture(pane: &mut Pane, t: &Terminal, lent: bool) -> Vec<u32> {
    let (w, h) = pane.dimensions();
    let mut dst = vec![7; (w * h) as usize];
    if !lent {
        pane.paint(t, &mut dst).unwrap()
    }
    pane.paint_strip(t, lent, &mut dst).unwrap();
    dst
}
/// The rows of pixels that are other ones.
fn changed(a: &[u32], b: &[u32], w: u32) -> std::ops::Range<usize> {
    let rows = a.chunks(w as usize).zip(b.chunks(w as usize));
    let rows: Vec<_> = rows
        .enumerate()
        .filter_map(|(y, (a, b))| (a != b).then_some(y))
        .collect();
    let range = rows[0]..rows[rows.len() - 1] + 1;
    assert_eq!(rows.len(), range.len());
    range
}
#[test]
fn it_reaches_the_edges_of_the_window_where_no_program_can_write() {
    for (w, h) in [(720, 440), (320, 203), (331, 200)] {
        let (mut pane, mut t) = Pane::new(w, h).unwrap();
        // A program fills all it has with the colours of the strip.
        let Rgb(r, g, b) = PAPER;
        t.feed(format!("\x1b[48;2;{r};{g};{b}m\x1b[2J").as_bytes());
        let without = picture(&mut pane, &t, false);
        for lent in [false, true] {
            pane.say(None, false);
            let without = picture(&mut pane, &t, lent);
            pane.say(Some(LeftOut), false);
            let with = picture(&mut pane, &t, lent);
            let rows = changed(&without, &with, w);
            assert_eq!(rows.end, h as usize, "{w} {h}");
            for row in with.chunks(w as usize).skip(rows.start) {
                assert!(row[..PADDING as usize / 2].iter().all(|p| *p == SEAL_PIXEL));
                assert_eq!(row[w as usize - 1], PAPER_PIXEL)
            }
        }
        // None of these is in the reach of a program.
        let (w, h) = (w as usize, h as usize);
        assert!((0..h).all(|y| without[y * w] != PAPER_PIXEL && without[y * w] != SEAL_PIXEL));
        assert!(without[(h - 1) * w..].iter().all(|p| *p != PAPER_PIXEL));
    }
}
#[test]
fn it_is_not_over_the_cursor() {
    let (mut pane, mut t) = Pane::new(720, 440).unwrap();
    let top = |pane: &mut Pane, t: &Terminal| {
        pane.say(None, false);
        let without = picture(pane, t, false);
        pane.say(Some(Copied), false);
        changed(&without, &picture(pane, t, false), 720).start == 0
    };
    let before = picture(&mut pane, &t, false);
    assert!(!top(&mut pane, &t));
    // It leaves the rest where it was.
    pane.say(None, false);
    assert!(picture(&mut pane, &t, false) == before);
    // A shell mostly writes at the bottom.
    t.feed(&b"\r\n".repeat(100));
    assert!(top(&mut pane, &t));
    // A program that has borrowed the screen shows no cursor.
    pane.say(Some(Copied), false);
    let lent = picture(&mut pane, &t, true);
    assert!(lent[0] == 7 && lent[720 * 439] == SEAL_PIXEL);
    // Nobody types there while the text is scrolled up.
    pane.scroll(&mut t, 50);
    assert!(!top(&mut pane, &t));
    pane.scroll(&mut t, -50);
    assert!(top(&mut pane, &t));
    t.feed(b"\x1b[?25l");
    assert!(!top(&mut pane, &t));
}
#[test]
fn it_is_no_text_of_the_terminal() {
    let (mut pane, mut t) = Pane::new(720, 440).unwrap();
    t.feed(&b"line\r\n".repeat(30));
    t.feed(b"\x1b[H");
    assert!(pane.needs_frame(&mut t));
    picture(&mut pane, &t, false);
    pane.committed();
    assert!(!pane.needs_frame(&mut t));
    pane.say(Some(LeftOut), false);
    // The person selects the last rows under it.
    pane.start(&mut t, (10, 390));
    pane.extend(&mut t, (710, 430), true);
    let before = pane.selected(&t).unwrap();
    assert!(before.starts_with("line") && !before.contains("Nothing"));
    assert!(pane.needs_frame(&mut t));
    let with = picture(&mut pane, &t, false);
    pane.committed();
    // It makes no change that a program or the next picture could notice.
    assert!(t.changes().is_empty() && !pane.needs_frame(&mut t));
    assert_eq!(pane.selected(&t).unwrap(), before);
    // The selection is not drawn over it.
    pane.clear();
    let rows = 440 - PADDING as usize - pane.cell_size().1 as usize..440;
    let plain = picture(&mut pane, &t, false);
    for y in rows {
        assert_eq!(with[y * 720..][..720], plain[y * 720..][..720])
    }
    pane.committed();
    pane.say(Some(LeftOut), false);
    assert!(!pane.needs_frame(&mut t));
    pane.say(None, false);
    assert!(pane.needs_frame(&mut t));
}
