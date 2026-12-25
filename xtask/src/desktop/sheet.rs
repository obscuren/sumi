//! The sheet over other windows, under a real bar. The fixture compares the
//! places itself and reports them. The pictures show what the person sees.
use super::*;
/// `COLOUR` in user-std/windowtest/src/sheet.rs.
const SHEET: [u8; 3] = [59, 91, 140];
const MARK: [u8; 3] = [255, 239, 191];
/// Of the open sheet for its picture.
const HEIGHT: usize = 240;
/// The bar, and the upper edge of a button in it that is up or pressed.
const FACE: [u8; 3] = [201, 200, 195];
const PRESSED: [u8; 3] = [189, 188, 183];
const UP: [u8; 3] = [228, 227, 222];
const DOWN: [u8; 3] = [140, 139, 134];
/// More buttons than there are windows.
const BUTTONS: usize = 4;
const NAMES: [&str; 6] = [
    "sheet-full",
    "sheet-full-window",
    "sheet-full-gone",
    "sheet-two",
    "sheet-two-window",
    "sheet-two-gone",
];

pub(super) fn paths(dir: &Path) -> [PathBuf; 6] {
    NAMES.map(|n| dir.join(format!("{n}.ppm")))
}
/// How many buttons the bar has in this picture, and which one is pressed. Only
/// as a window has the sheet one, the last. Else the window in front, which is
/// the last too, stays pressed, also while the sheet has the keys. Before the
/// last picture the controller has ended the window that never reads.
fn buttons(index: usize) -> (usize, usize) {
    let count = [1, 2, 1, 2, 3, 1][index];
    (count, count - 1)
}
/// A place in button `i` that no text covers, from the left of the bar. Up to
/// four buttons are as wide on every screen of the walk.
fn button(i: usize) -> usize {
    187 + 224 * i
}
pub(super) fn steps<'a>(s: &mut Vec<qemu::Step<'a>>, paths: &'a [PathBuf; 6], large: bool) {
    let app = |text| Expect {
        tag: "windowtest",
        text,
    };
    let desk = |text| Expect {
        tag: "windowd",
        text,
    };
    // The bar is another program and can be later than the windows. So the picture
    // is taken again until it has the right buttons, and then what is above it.
    let bar = if large { 1200 - 30 } else { 800 - 30 };
    let see = |index: usize, to, rgb| {
        let (count, pressed) = buttons(index);
        [
            ((button(pressed), bar + 5), PRESSED),
            ((button(count), bar + 4), FACE),
            (to, rgb),
        ]
        .into_iter()
        .flat_map(move |(to, rgb)| {
            let shot = Screendump {
                capture: &paths[index],
                wait_for: Some(qemu::PixelMatch {
                    reference: qemu::PixelSource::Solid(rgb),
                    from: (0, 0),
                    to,
                    alternate: None,
                    size: (1, 1),
                }),
            };
            [Within(4), shot]
        })
    };
    // The memory of the fixture is for two windows. So one is maximised first,
    // and then one is snapped, with one behind it that never reads.
    for (round, moved) in [
        "sheet moved 10 times over 1 windows, places as before",
        "sheet moved 10 times over 2 windows, places as before",
    ]
    .into_iter()
    .enumerate()
    {
        let shot = 3 * round;
        s.push(Pause(250));
        if round == 0 {
            s.extend([
                Monitor("sendkey f5"),
                desk("client frame 1 pid"),
                Monitor("sendkey meta_l-up"),
                desk(if large {
                    "size=1912x1138 serial="
                } else {
                    "size=1272x738 serial="
                }),
            ]);
        } else {
            s.extend([
                Monitor("sendkey t"),
                app("wedged reader mapped"),
                Monitor("sendkey f5"),
                desk("client frame 1 pid"),
                Monitor("sendkey meta_l-left"),
                desk(if large {
                    "size=952x1138 serial="
                } else {
                    "size=632x738 serial="
                }),
            ]);
        }
        s.extend([
            Monitor("sendkey insert"),
            app("sheet closed, picture taken unseen"),
            app(moved),
            app("sheet open for its picture"),
        ]);
        s.extend(see(shot, (60, 80), SHEET));
        s.extend([Monitor("sendkey spc"), app("sheet is a window")]);
        // Below the sheet as it was, and in the window.
        s.extend(see(shot + 1, (300, 300), SHEET));
        s.extend([
            Monitor("sendkey spc"),
            app("sheet ended while open"),
            app("success=true frames=0 kernel_bytes=0"),
        ]);
        if round == 1 {
            // The controller ends the one that never reads next, while the
            // window in front may draw. So this line has to be waited for first.
            s.push(app("success=false frames=0 kernel_bytes=0"));
        }
        s.extend(see(shot + 2, (60, 80), MARK));
        s.extend([
            // The window in front has the keys again, and draws as fast as ever.
            Monitor("sendkey a"),
            Within(4),
            desk("client frame "),
            Monitor("sendkey f4"),
            app("success=true frames=0 kernel_bytes=0"),
        ]);
    }
    s.push(Pause(250));
}
pub(super) fn check(paths: &[PathBuf; 6], size: image::Resolution) -> Result<(), String> {
    for (i, path) in paths.iter().enumerate() {
        let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        picture(&bytes, size, i).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}
/// `index` is that of `NAMES`: with the open sheet, with the sheet as a window
/// and without it, and the same again beside a window that never reads. That one
/// has ended before the last picture.
fn picture(bytes: &[u8], size: image::Resolution, index: usize) -> Result<(), String> {
    let (count, pressed) = buttons(index);
    let mut bar = vec![];
    for i in 0..BUTTONS {
        let (edge, inside) = match i {
            _ if i == pressed => (DOWN, PRESSED),
            _ if i < count => (UP, FACE),
            _ => (FACE, FACE),
        };
        bar.extend([(button(i), 4, edge), (button(i), 5, inside)]);
    }
    check_bar_with(bytes, size, &bar)?;
    let (w, _, pixels) = qemu::ppm(bytes)?;
    let at = |x: usize, y: usize| &pixels[3 * (x + y * w)..][..3];
    // From one edge of the screen to the other, and not a line more.
    let edges = [0, w / 2, w - 1].map(|x| [(x, 0), (x, HEIGHT - 1)]);
    let whole = edges.iter().flatten().all(|&(x, y)| at(x, y) == SHEET);
    let below = [0, w / 2, w - 1].iter().any(|&x| at(x, HEIGHT) == SHEET);
    match index % 3 {
        0 if !whole || below => Err("the open sheet is not where it should be".into()),
        1 if at(w / 2, 0) == SHEET || at(300, 300) != SHEET => Err("the sheet is no window".into()),
        2 if at(60, 80) != MARK || pixels.as_chunks::<3>().0.contains(&SHEET) => {
            Err("the sheet left something behind".into())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const W: usize = 1280;
    const H: usize = 800;
    const SIZE: image::Resolution = (W as u32, H as u32);
    /// A screen with a bar that has these buttons, `true` for a pressed one, and
    /// with these rectangles in it.
    fn screen(buttons: &[bool], rects: &[([usize; 4], [u8; 3])]) -> Vec<u8> {
        let mut p = vec![[143, 142, 137]; W * H];
        p[(H - 30) * W..].fill(FACE);
        for (x, y, rgb) in [(26, 21, [184, 67, 46]), (81, 7, [38, 38, 36])] {
            p[(H - 30 + y) * W + x] = rgb;
        }
        for (i, &pressed) in buttons.iter().enumerate() {
            let (edge, inside) = if pressed { (DOWN, PRESSED) } else { (UP, FACE) };
            for (y, rgb) in [(4, edge), (5, inside)] {
                p[(H - 30 + y) * W + 184 + 224 * i..][..220].fill(rgb);
            }
        }
        for &([x, y, w, h], rgb) in rects {
            for row in p.chunks_mut(W).skip(y).take(h) {
                row[x..x + w].fill(rgb);
            }
        }
        let mut out = format!("P6\n{W} {H}\n255\n").into_bytes();
        out.extend(p.concat());
        out
    }
    /// The six pictures as they should be.
    fn all() -> [Vec<u8>; 6] {
        let open = ([0, 0, W, 240], SHEET);
        let window = ([100, 108, 480, 300], SHEET);
        let gone = ([40, 64, 80, 80], MARK);
        [
            screen(&[true], &[open]),
            screen(&[false, true], &[window]),
            screen(&[true], &[gone]),
            screen(&[false, true], &[open]),
            screen(&[false, false, true], &[window]),
            screen(&[true], &[gone]),
        ]
    }
    /// Else the walk would wait for ever.
    fn waits_are_met(paths: &[PathBuf; 6], large: bool, all: &[Vec<u8>; 6]) {
        let mut s = vec![];
        steps(&mut s, paths, large);
        let mut waits = [0; 6];
        for step in s {
            let Screendump { capture, wait_for } = step else {
                continue;
            };
            let i = paths.iter().position(|p| p == capture).unwrap();
            let m = wait_for.unwrap();
            let (w, _, p) = qemu::ppm(&all[i]).unwrap();
            let seen = &p[3 * (m.to.0 + m.to.1 * w)..][..3];
            let qemu::PixelSource::Solid(want) = m.reference else {
                panic!()
            };
            assert_eq!(seen, want, "{i} {:?}", m.to);
            waits[i] += 1;
        }
        assert_eq!(waits, [3; 6]);
    }
    #[test]
    fn the_walk_waits_for_what_is_there() {
        waits_are_met(&paths(Path::new("")), false, &all());
    }
    /// The controller ends the one that never reads as soon as the sheet is
    /// gone. A step between the two would drop that line.
    #[test]
    fn the_two_ends_are_waited_for_in_a_row() {
        let paths = paths(Path::new(""));
        let mut s = vec![];
        steps(&mut s, &paths, false);
        let text = |i: usize| match s[i] {
            Expect { text, .. } => text,
            _ => "",
        };
        let ends: Vec<_> = (0..s.len())
            .filter(|&i| text(i).starts_with("success=false"))
            .collect();
        assert_eq!(ends.len(), 1);
        assert!(text(ends[0] - 1).starts_with("success=true"));
        assert_eq!(text(ends[0] - 2), "sheet ended while open");
    }
    #[test]
    fn the_pictures_of_the_sheet_are_told_apart() {
        for (i, bytes) in all().iter().enumerate() {
            for index in 0..6 {
                let good = picture(bytes, SIZE, index).is_ok();
                // Without the sheet one window is left both times.
                let same = i == index || [i, index] == [2, 5] || [i, index] == [5, 2];
                assert_eq!(good, same, "{i} {index}");
            }
        }
        // One line too many or too few, not as wide, and over the bar.
        for r in [
            [0, 0, W, 241],
            [0, 0, W, 239],
            [0, 0, W - 1, 240],
            [0, 0, W, H],
        ] {
            let bytes = screen(&[true], &[(r, SHEET)]);
            assert!(picture(&bytes, SIZE, 0).is_err(), "{r:?}");
        }
        let line = [([40, 64, 80, 80], MARK), ([900, 239, 3, 1], SHEET)];
        assert!(picture(&screen(&[true], &line), SIZE, 2).is_err());
    }
    /// The rest of each picture is right.
    #[test]
    fn a_wrong_button_is_seen() {
        let rects = [
            ([0, 0, W, 240], SHEET),
            ([100, 108, 480, 300], SHEET),
            ([40, 64, 80, 80], MARK),
        ];
        let rows: [&[bool]; 9] = [
            &[],
            &[true],
            &[false],
            &[true, false],
            &[false, true],
            &[true, true],
            &[false, false, true],
            &[false, true, false],
            &[false, false, true, false],
        ];
        // The one row that is right in each picture.
        for (index, right) in [1, 4, 1, 4, 6, 1].into_iter().enumerate() {
            for (i, row) in rows.iter().enumerate() {
                let seen = picture(&screen(row, &[rects[index % 3]]), SIZE, index);
                assert_eq!(seen.is_ok(), i == right, "{index} {row:?} {seen:?}");
            }
        }
    }
}
