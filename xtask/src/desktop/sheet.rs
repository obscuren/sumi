//! The sheet over other windows, under a real bar. The fixture compares the
//! places itself and reports them. The pictures show what the person sees.
use super::*;
/// `COLOUR` in user-std/windowtest/src/sheet.rs.
const SHEET: [u8; 3] = [59, 91, 140];
const MARK: [u8; 3] = [255, 239, 191];
/// The letters come with Super+Space, before the sheet can have drawn. An F that
/// reaches the window in front makes it ask for the whole screen.
const PRESS: &[&str] = &["meta_l-spc", "e", "f", "g"];
const LETTERS: &[&str] = &["e", "f", "g"];
const LEAK: &str = "app requested fullscreen transition";
/// Of the open sheet for its picture.
const HEIGHT: usize = 240;
/// The bar, and the upper edge of a button in it that is up or pressed.
const FACE: [u8; 3] = [201, 200, 195];
const PRESSED: [u8; 3] = [189, 188, 183];
const UP: [u8; 3] = [228, 227, 222];
const DOWN: [u8; 3] = [140, 139, 134];
/// More buttons than there are windows.
const BUTTONS: usize = 4;
/// What is on the screen above the bar.
#[derive(Clone, Copy, Debug, PartialEq)]
enum View {
    Open,
    AsWindow,
    Gone,
}
struct Picture {
    name: &'static str,
    view: View,
    /// How many buttons the bar has, and which one is pressed.
    buttons: usize,
    pressed: Option<usize>,
}
const fn picture(
    name: &'static str,
    view: View,
    buttons: usize,
    pressed: Option<usize>,
) -> Picture {
    Picture {
        name,
        view,
        buttons,
        pressed,
    }
}
/// Only as a window has the sheet a button, the last. The window in front, which
/// is the last too, stays pressed while the sheet has the keys. If a sheet that
/// came by Super+Space ends while it is open, nobody has them until Escape, and no
/// button is pressed. Before the last picture the controller has ended the window
/// that never reads.
const PICTURES: [Picture; 7] = [
    picture("sheet-full", View::Open, 1, Some(0)),
    picture("sheet-full-window", View::AsWindow, 2, Some(1)),
    picture("sheet-full-nobody", View::Gone, 1, None),
    picture("sheet-full-gone", View::Gone, 1, Some(0)),
    picture("sheet-two", View::Open, 2, Some(1)),
    picture("sheet-two-window", View::AsWindow, 3, Some(2)),
    picture("sheet-two-gone", View::Gone, 1, Some(0)),
];
const NOBODY: usize = 2;
/// Of each round: open, as a window, and gone with the keys in the window behind.
const ROUNDS: [[usize; 3]; 2] = [[0, 1, 3], [4, 5, 6]];

pub(super) fn paths(dir: &Path) -> [PathBuf; 7] {
    PICTURES.map(|p| dir.join(format!("{}.ppm", p.name)))
}
/// A place in button `i` that no text covers, from the left of the bar. Up to
/// four buttons are as wide on every screen of the walk.
fn button(i: usize) -> usize {
    187 + 224 * i
}
pub(super) fn steps<'a>(s: &mut Vec<qemu::Step<'a>>, paths: &'a [PathBuf; 7], large: bool) {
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
    let see = |index: usize| {
        let p = &PICTURES[index];
        // The bar has no line as bright as the edge of a button that is up.
        let last = match p.pressed {
            Some(i) => ((button(i), bar + 5), PRESSED),
            None => ((button(p.buttons - 1), bar + 4), UP),
        };
        let above = match p.view {
            View::Open => ((60, 80), SHEET),
            // Below the sheet as it was, and in the window.
            View::AsWindow => ((300, 300), SHEET),
            View::Gone => ((60, 80), MARK),
        };
        [last, ((button(p.buttons), bar + 4), FACE), above]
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
        let [open, window, gone] = ROUNDS[round];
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
        s.extend(see(open));
        s.extend([Monitor("sendkey spc"), app("sheet is a window")]);
        s.extend(see(window));
        s.extend([
            Forbid {
                tag: "windowtest",
                text: LEAK,
            },
            Monitor("sendkey spc"),
            app("sheet has the key"),
            Batch(PRESS),
            app("sheet got every letter"),
            app("sheet closed by the lock"),
            app("sheet ended while open"),
            app("success=true frames=0 kernel_bytes=0"),
        ]);
        if round == 1 {
            // The controller ends the one that never reads next, while the
            // window in front may draw. So this line has to be waited for first.
            s.push(app("success=false frames=0 kernel_bytes=0"));
        }
        if round == 0 {
            s.extend(hangs());
            // The person pressed Super+Space, and nobody chose the window behind.
            s.extend(see(NOBODY));
            s.push(Monitor("sendkey esc"));
        }
        s.push(Allow {
            tag: "windowtest",
            text: LEAK,
        });
        s.extend(see(gone));
        s.extend([
            // The window in front has the keys, and draws as fast as ever.
            Monitor("sendkey a"),
            Within(4),
            desk("client frame "),
            Monitor("sendkey f4"),
            app("success=true frames=0 kernel_bytes=0"),
        ]);
    }
    s.push(Pause(250));
}
/// One that hangs loses its place, and the next one gets the press.
fn hangs() -> [qemu::Step<'static>; 14] {
    let app = |text| Expect {
        tag: "windowtest",
        text,
    };
    [
        Monitor("sendkey delete"),
        app("hung sheet has the key"),
        Batch(PRESS),
        NotWithin(2),
        Expect {
            tag: "windowd",
            text: "sheet drew nothing for 3 s",
        },
        app("hung sheet lost its place"),
        app("success=false frames=0 kernel_bytes=0"),
        // Within ten seconds, or the press is over.
        Monitor("sendkey pgup"),
        app("sheet shows the owed press"),
        app("sheet still open after its time"),
        Batch(LETTERS),
        app("sheet ended while open"),
        app("success=true frames=0 kernel_bytes=0"),
        Pause(250),
    ]
}
pub(super) fn check(paths: &[PathBuf; 7], size: image::Resolution) -> Result<(), String> {
    for (i, path) in paths.iter().enumerate() {
        let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        is_right(&bytes, size, &PICTURES[i]).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}
fn is_right(bytes: &[u8], size: image::Resolution, want: &Picture) -> Result<(), String> {
    let mut bar = vec![];
    for i in 0..BUTTONS {
        let (edge, inside) = match i {
            _ if Some(i) == want.pressed => (DOWN, PRESSED),
            _ if i < want.buttons => (UP, FACE),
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
    match want.view {
        View::Open if !whole || below => Err("the open sheet is not where it should be".into()),
        View::AsWindow if at(w / 2, 0) == SHEET || at(300, 300) != SHEET => {
            Err("the sheet is no window".into())
        }
        View::Gone if at(60, 80) != MARK || pixels.as_chunks::<3>().0.contains(&SHEET) => {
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
    /// The pictures as they should be.
    fn all() -> [Vec<u8>; 7] {
        let open = ([0, 0, W, 240], SHEET);
        let window = ([100, 108, 480, 300], SHEET);
        let gone = ([40, 64, 80, 80], MARK);
        [
            screen(&[true], &[open]),
            screen(&[false, true], &[window]),
            screen(&[false], &[gone]),
            screen(&[true], &[gone]),
            screen(&[false, true], &[open]),
            screen(&[false, false, true], &[window]),
            screen(&[true], &[gone]),
        ]
    }
    /// Else the walk would wait for ever.
    fn waits_are_met(paths: &[PathBuf; 7], large: bool, all: &[Vec<u8>; 7]) {
        let mut s = vec![];
        steps(&mut s, paths, large);
        let mut waits = [0; 7];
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
        assert_eq!(waits, [3; 7]);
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
        // The first is the one that hangs.
        assert_eq!(ends.len(), 2);
        assert_eq!(text(ends[0] - 1), "hung sheet lost its place");
        assert!(text(ends[1] - 1).starts_with("success=true"));
        assert_eq!(text(ends[1] - 2), "sheet ended while open");
    }
    /// The walk types letters that another step gives a meaning, so no round may
    /// leave the ban on them open.
    #[test]
    fn a_leaked_letter_fails_the_walk_only_here() {
        let paths = paths(Path::new(""));
        let mut s = vec![];
        steps(&mut s, &paths, true);
        let mut banned = false;
        let mut presses = 0;
        let mut escaped = false;
        for step in &s {
            match step {
                Forbid { text, .. } if *text == LEAK => banned = true,
                Allow { text, .. } if *text == LEAK => banned = false,
                Batch(keys) => {
                    assert!(banned, "{keys:?}");
                    presses += usize::from(*keys == PRESS);
                }
                // Until then nobody has the keys.
                Monitor("sendkey esc") => {
                    assert!(banned && !escaped);
                    escaped = true;
                }
                _ => (),
            }
        }
        assert!(!banned && escaped);
        assert_eq!(presses, 3);
    }
    /// Each step in words.
    fn words(steps: &[qemu::Step]) -> Vec<String> {
        let word = |s: &qemu::Step| match s {
            Expect { tag, text } => format!("{tag}: {text}"),
            Monitor(command) => command.to_string(),
            Batch(keys) => format!("at once {}", keys.join(" ")),
            NotWithin(s) => format!("not within {s}"),
            Screendump { capture, .. } => format!("see {}", capture.display()),
            _ => String::new(),
        };
        steps.iter().map(word).collect()
    }
    #[test]
    fn the_walk_goes_by_the_lock_and_a_sheet_that_hangs() {
        let hung = [
            "sendkey delete",
            "windowtest: hung sheet has the key",
            "at once meta_l-spc e f g",
            "not within 2",
            "windowd: sheet drew nothing for 3 s",
            "windowtest: hung sheet lost its place",
            "windowtest: success=false frames=0 kernel_bytes=0",
            "sendkey pgup",
            "windowtest: sheet shows the owed press",
            "windowtest: sheet still open after its time",
            "at once e f g",
            "windowtest: sheet ended while open",
            "windowtest: success=true frames=0 kernel_bytes=0",
            "",
        ];
        assert_eq!(words(&hangs()), hung);
        let key = [
            "sendkey spc",
            "windowtest: sheet has the key",
            "at once meta_l-spc e f g",
            "windowtest: sheet got every letter",
            "windowtest: sheet closed by the lock",
            "windowtest: sheet ended while open",
            "windowtest: success=true frames=0 kernel_bytes=0",
        ];
        for large in [false, true] {
            let paths = paths(Path::new(""));
            let mut s = vec![];
            steps(&mut s, &paths, large);
            let all = words(&s);
            assert_eq!(all.windows(key.len()).filter(|w| *w == key).count(), 2);
            assert_eq!(all.windows(hung.len()).filter(|w| *w == hung).count(), 1);
            // Its last program ends with the sheet open. So Escape comes next.
            let i = all.windows(hung.len()).position(|w| *w == hung).unwrap();
            let mut after = all[i + hung.len()..].to_vec();
            after.retain(|w| !w.is_empty());
            after.dedup();
            let next = [
                "see sheet-full-nobody.ppm",
                "sendkey esc",
                "see sheet-full-gone.ppm",
            ];
            assert_eq!(after[..3], next);
        }
    }
    /// After the program that got the owed press nobody has the keys, and Escape
    /// gives them back. The sheet of the other round was opened by its own program,
    /// after the lock, so the window behind has them at once.
    /// `whose_the_keys_are_when_its_program_ends` in `windowd` says the same.
    #[test]
    fn the_walk_sees_whose_the_keys_are_at_each_end() {
        let rounds = [
            &[
                "sheet-full-nobody.ppm",
                "sendkey esc",
                "sheet-full-gone.ppm",
            ][..],
            &["sheet-two-gone.ppm"],
        ];
        for large in [false, true] {
            let paths = paths(Path::new(""));
            let mut s = vec![];
            steps(&mut s, &paths, large);
            let mut all = words(&s);
            all.retain(|w| !w.is_empty());
            // Three waits make one picture.
            all.dedup();
            let ends: Vec<_> = (0..all.len()).filter(|&i| all[i] == "sendkey a").collect();
            assert_eq!(ends.len(), 2);
            for (end, round) in ends.into_iter().zip(rounds) {
                let before = &all[end - round.len() - 1..end];
                assert!(before[0].starts_with("windowtest: success="), "{before:?}");
                for (step, want) in before[1..].iter().zip(round) {
                    assert_eq!(step.trim_start_matches("see "), *want);
                }
                let after = [
                    "windowd: client frame ",
                    "sendkey f4",
                    "windowtest: success=true frames=0 kernel_bytes=0",
                ];
                assert_eq!(all[end + 1..][..3], after);
            }
        }
    }
    /// What `again` says is true only if it did it. No host test runs it.
    #[test]
    fn the_guest_does_what_it_says() {
        let sheet = include_str!("../../../user-std/windowtest/src/sheet.rs");
        let desk = include_str!("../../../user-std/windowd/src/spaces/sheet.rs");
        let number = |text: &str, name: &str| -> u64 {
            let (_, value) = text.split_once(&format!("const {name}: u64 = ")).unwrap();
            let value = value.split_once(';').unwrap().0;
            value.replace('_', "").parse().unwrap()
        };
        // Else a program that is taken for hung would pass.
        assert!(number(sheet, "STAYS") > number(desk, "DRAW_NS"));
        let (_, again) = sheet.split_once("pub fn again(").unwrap();
        let again = again.split_once("\n}").unwrap().0;
        let mut rest = again;
        for step in [
            "let closed = s.close_unseen()?;",
            "s.take_key()?;",
            "s.opened(closed)?;",
            "report(\"sheet shows the owed press\")?;",
            "s.stay(STAYS)?;",
            "return Err(BAD_MESSAGE);",
            "report(\"sheet still open after its time\")?;",
            "s.letters()?;",
            "s.w.destroy()?;",
            "report(\"sheet ended while open\")",
        ] {
            let found = rest.split_once(&format!("\n    {step}"));
            let found = found.or_else(|| rest.split_once(&format!("\n        {step}")));
            rest = found.unwrap_or_else(|| panic!("{step}")).1;
        }
    }
    /// A line that no program writes would let the walk wait for ever, or let a
    /// letter through.
    #[test]
    fn the_guest_writes_what_the_walk_reads() {
        let controller = include_str!("../../../user-std/windowtest/src/controller.rs");
        let sheet = include_str!("../../../user-std/windowtest/src/sheet.rs");
        let app = include_str!("../../../user-std/windowtest/src/application.rs");
        let desk = include_str!("../../../user-std/windowd/src/program.rs");
        let hub = include_str!("../../../user-std/windowd/src/program/hub.rs");
        assert!(app.contains(&format!("report(h, {LEAK:?})?;")));
        for step in hangs() {
            let Expect { tag, text } = step else { continue };
            let from = match text.split(' ').next() {
                _ if tag == "windowd" => desk,
                Some("hung") => controller,
                Some("sheet") => sheet,
                _ => continue,
            };
            assert!(from.contains(&format!("{text:?})")), "{text}");
        }
        // The keys of the two programs, and the letters that both sides know.
        assert!(hub.contains("(0x4c, SHEET_HANGS),") && hub.contains("(0x4b, SHEET_AGAIN),"));
        assert!(sheet.contains("const LETTERS: [u16; 3] = [8, 9, 10];"));
        assert!(LETTERS == ["e", "f", "g"] && PRESS[0] == "meta_l-spc" && PRESS[1..] == *LETTERS);
    }
    #[test]
    fn the_pictures_of_the_sheet_are_told_apart() {
        for (i, bytes) in all().iter().enumerate() {
            for (index, want) in PICTURES.iter().enumerate() {
                let good = is_right(bytes, SIZE, want).is_ok();
                // Without the sheet one window is left both times.
                let same = i == index || [i, index] == [3, 6] || [i, index] == [6, 3];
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
            assert!(is_right(&bytes, SIZE, &PICTURES[0]).is_err(), "{r:?}");
        }
        let line = [([40, 64, 80, 80], MARK), ([900, 239, 3, 1], SHEET)];
        assert!(is_right(&screen(&[true], &line), SIZE, &PICTURES[3]).is_err());
    }
    /// The rest of each picture is right.
    #[test]
    fn a_wrong_button_is_seen() {
        let rect = |view| match view {
            View::Open => ([0, 0, W, 240], SHEET),
            View::AsWindow => ([100, 108, 480, 300], SHEET),
            View::Gone => ([40, 64, 80, 80], MARK),
        };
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
        for (want, right) in PICTURES.iter().zip([1, 4, 2, 1, 4, 6, 1]) {
            for (i, row) in rows.iter().enumerate() {
                let seen = is_right(&screen(row, &[rect(want.view)]), SIZE, want);
                assert_eq!(seen.is_ok(), i == right, "{} {row:?} {seen:?}", want.name);
            }
        }
    }
}
