//! The sheet over other windows, under a real bar. The fixture compares the
//! places itself and reports them. The pictures show what the person sees.
use super::*;
/// `COLOUR` in user-std/windowtest/src/sheet.rs.
const SHEET: [u8; 3] = [59, 91, 140];
/// The lowest line of it, and its handle. `windowd` draws them, and a shadow.
const LINE: [u8; 3] = [94, 94, 90];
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
/// came by Super+Space ends while it is open, nobody has them for ten seconds or until
/// Escape, and no button is pressed. Before the last picture the controller has ended the window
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
        ]);
        if round == 1 {
            slides(s);
        }
        s.push(app("sheet open for its picture"));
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
            s.extend([Pause(login::REST), Monitor("sendkey esc")]);
        }
        s.push(Allow {
            tag: "windowtest",
            text: LEAK,
        });
        s.extend(see(gone));
        s.extend([
            // The window in front has the keys after a pause (D7e), and draws as fast as ever.
            Pause(login::REST),
            Monitor("sendkey a"),
            Within(4),
            desk("client frame "),
            Monitor("sendkey f4"),
            app("success=true frames=0 kernel_bytes=0"),
        ]);
    }
    s.push(Pause(250));
}
/// `windowd` slides ten times and writes the time of each frame. No time fails the
/// walk. Then the mouse takes the edge to each position. A letter goes to the sheet
/// while the desktop slides, and one in the middle of a drag. All this is with the two
/// windows that the memory of the fixture allows, on the large screen too.
fn slides(s: &mut Vec<qemu::Step<'_>>) {
    let app = |text| Expect {
        tag: "windowtest",
        text,
    };
    let desk = |text| Expect {
        tag: "windowd",
        text,
    };
    s.extend([
        app("sheet waits for motion"),
        Monitor("sendkey pgdn"),
        desk("motion on"),
    ]);
    s.extend((0..10).map(|_| desk(SLID_TEXT)));
    s.push(app("sheet slid 10 times"));
    // Into the corner of the largest screen, and then beside the snapped window,
    // where the empty desktop begins at the top.
    s.extend(std::iter::repeat_n("mouse_move -110 -110", 18).map(Monitor));
    s.extend(std::iter::repeat_n("mouse_move 110 0", 9).map(Monitor));
    // The sheet is 240 high, and the pointer takes it by its handle.
    s.extend([
        Monitor("mouse_move 0 110"),
        Monitor("mouse_move 0 110"),
        Monitor("mouse_move 0 12"),
        Monitor("mouse_button 1"),
        Monitor("mouse_move 0 -110"),
        Monitor("mouse_move 0 -110"),
        Monitor("mouse_button 0"),
        app("sheet was dragged shut"),
        // Of the window from before an F would be seen.
        Forbid {
            tag: "windowtest",
            text: LEAK,
        },
        Batch(SLIDE_PRESS),
        desk(SLID_TEXT),
        app("sheet got the letter of a slide"),
        Monitor("sendkey meta_l-spc"),
        app("sheet was closed by its key"),
        // The pointer is at 12, in the strip of the empty desktop.
        Monitor("mouse_button 1"),
        Monitor("mouse_move 0 90"),
        Monitor("sendkey f"),
        Monitor("mouse_button 0"),
        app("sheet was dragged to its runner"),
        Allow {
            tag: "windowtest",
            text: LEAK,
        },
        // From 102 to the handle of a sheet that is 60 high.
        Monitor("mouse_move 0 -50"),
        Monitor("mouse_button 1"),
        Monitor("mouse_move 0 110"),
        Monitor("mouse_move 0 110"),
        Monitor("mouse_button 0"),
        app("sheet was dragged to a conversation"),
        // A drag needs no motion.
        Monitor("sendkey pgdn"),
        desk("motion off"),
        Monitor("mouse_button 1"),
        Monitor("mouse_move 0 -110"),
        Monitor("mouse_move 0 -110"),
        Monitor("mouse_move 0 -110"),
        Monitor("mouse_button 0"),
        app("sheet was dragged everywhere, places as before"),
    ]);
}
const SLID_TEXT: &str = "slide of ";
/// The F comes a moment after the key, and the slide takes 0.3 s.
const SLIDE_PRESS: &[&str] = &["meta_l-spc", "f"];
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
    // From one edge of the screen to the other, and not a line more or less. The shadow
    // begins 9 lines above the lowest, and the two lines of the handle are in the middle.
    let sides = [0, w / 2, w - 1];
    let handle = [9, 6].iter().all(|up| at(w / 2, HEIGHT - up) == LINE);
    let whole = handle
        && sides.iter().all(|&x| {
            at(x, 0) == SHEET && at(x, HEIGHT - 10) == SHEET && at(x, HEIGHT - 1) == LINE
        });
    // The border of a window has the colour of the sheet's line, and can begin right
    // below it. The next line of a window is bright, but for its own sides. Those are one
    // point wide, so the point beside them counts too.
    let bright = |x: usize| (x - 1..=x + 1).any(|x| at(x, HEIGHT + 1) == UP);
    let below = sides.iter().any(|&x| at(x, HEIGHT) == SHEET)
        || [w / 4, w / 2, 3 * w / 4]
            .iter()
            .any(|&x| at(x, HEIGHT) == LINE && !bright(x));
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
    type Rects = Vec<([usize; 4], [u8; 3])>;
    /// The open sheet with its lowest line, the shadow above that and its handle.
    fn open(w: usize, h: usize) -> Rects {
        vec![
            ([0, 0, w, h], SHEET),
            ([0, h - 9, w, 8], [53, 82, 127]),
            ([0, h - 1, w, 1], LINE),
            ([W / 2 - 27, h - 9, 54, 1], LINE),
            ([W / 2 - 27, h - 6, 54, 1], LINE),
        ]
    }
    /// The frame of a window from here to the bar.
    fn window(x: usize, w: usize, y: usize) -> Rects {
        vec![
            ([x, y, w, H - 30 - y], LINE),
            ([x + 1, y + 1, w - 2, H - 32 - y], UP),
            ([x + 2, y + 2, w - 4, H - 34 - y], FACE),
        ]
    }
    /// The pictures as they should be.
    fn all() -> [Vec<u8>; 7] {
        let open = open(W, 240);
        let window = ([100, 108, 480, 300], SHEET);
        let gone = ([40, 64, 80, 80], MARK);
        [
            screen(&[true], &open),
            screen(&[false, true], &[window]),
            screen(&[false], &[gone]),
            screen(&[true], &[gone]),
            screen(&[false, true], &open),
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
    /// The value of this constant, which another crate has for itself.
    fn number(text: &str, name: &str) -> u64 {
        let (_, value) = text.split_once(&format!("const {name}: ")).unwrap();
        let value = value.split_once(" = ").unwrap().1;
        let value = value.split_once(';').unwrap().0;
        value.replace('_', "").parse().unwrap()
    }
    /// What `again` says is true only if it did it. No host test runs it.
    #[test]
    fn the_guest_does_what_it_says() {
        let sheet = include_str!("../../../user-std/windowtest/src/sheet.rs");
        let desk = include_str!("../../../user-std/windowd/src/spaces/sheet.rs");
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
    /// The mouse takes the edge where `windowd` has it, on both screens.
    #[test]
    fn the_mouse_goes_where_the_edge_is() {
        let slide = include_str!("../../../user-std/windowd/src/slide.rs");
        let sheet = include_str!("../../../user-std/windowtest/src/sheet.rs");
        let of = |text, name| number(text, name) as i32;
        let (strip, talk) = (of(slide, "STRIP"), of(slide, "TALK"));
        let (low, high) = (of(sheet, "LOW"), of(sheet, "HIGH"));
        let least = sumi_proto::window::desktop::sheet::LEAST as i32;
        for (w, most) in [(1280, 800 - 30 - 205), (1920, 1200 - 30 - 205)] {
            let mut s = vec![];
            slides(&mut s);
            let (mut x, mut y) = (w - 1, 700);
            // The edge, and how far it is below the pointer while that has it.
            let (mut edge, mut held) = (high, None);
            let mut let_go = vec![];
            let mut slid = 0u64;
            // Where the edge is at each F, and whether the mouse has it.
            let mut typed = vec![];
            for step in &s {
                match step {
                    Batch(keys) => {
                        assert_eq!(*keys, ["meta_l-spc", "f"]);
                        typed.push((edge, held));
                    }
                    Monitor("sendkey f") => typed.push((edge, held)),
                    Expect { text, .. } if *text == SLID_TEXT => slid += 1,
                    Monitor("mouse_button 1") => {
                        let takes = if edge == 0 {
                            0..strip
                        } else {
                            edge - strip..edge
                        };
                        assert!(takes.contains(&y) && x > w / 2 + 24, "{x} {y} {edge}");
                        held = Some(edge - y);
                    }
                    Monitor("mouse_button 0") => {
                        held = None;
                        edge = match edge {
                            e if e < least => 0,
                            e if e < talk => low,
                            e => e,
                        };
                        let_go.push(edge);
                    }
                    Monitor(m) if m.starts_with("mouse_move ") => {
                        let by: Vec<i32> = m[11..].split(' ').map(|n| n.parse().unwrap()).collect();
                        assert!(by.iter().all(|n| n.abs() <= 127));
                        x = (x + by[0]).clamp(0, w - 1);
                        y = (y + by[1]).clamp(0, 1199);
                        if let Some(below) = held {
                            edge = (y + below).clamp(0, most);
                        }
                    }
                    _ => (),
                }
            }
            // To each position once. The one with the letter is a slide more.
            assert!(let_go[2] >= talk && let_go[2] != high);
            assert_eq!(let_go, [0, low, let_go[2], 0]);
            assert_eq!(slid, number(sheet, "ROUNDS") + 1);
            // The second one while the sheet is open and in the hand.
            assert_eq!(typed.len(), 2);
            assert_eq!(typed[0], (0, None));
            assert!(typed[1].0 >= least && typed[1].1.is_some());
        }
    }
    /// Each line that the walk waits for comes from the two programs, and motion is
    /// off for everything else.
    #[test]
    fn the_slides_are_the_only_motion_of_the_walk() {
        let sheet = include_str!("../../../user-std/windowtest/src/sheet.rs");
        let hub = include_str!("../../../user-std/windowd/src/program/hub.rs");
        let slide = include_str!("../../../user-std/windowd/src/slide.rs");
        let conf = include_str!("../../../user/testconf/desktop-window.conf");
        assert!(conf.contains("args = --frame-timings --no-motion\n"));
        let mut s = vec![];
        slides(&mut s);
        let mut switched = 0;
        for step in &s {
            match *step {
                Expect {
                    tag: "windowtest",
                    text,
                } => {
                    assert!(sheet.contains(&format!("report({text:?})?;")), "{text}");
                }
                Expect { text, .. } if text == SLID_TEXT => {
                    assert!(slide.contains(&format!("\"{SLID_TEXT}{{}} frames")));
                }
                Expect { text, .. } => assert!(hub.contains(&format!("{text:?}")), "{text}"),
                Monitor("sendkey pgdn") => switched += 1,
                _ => (),
            }
        }
        assert!(hub.contains("press(0x4e)") && switched == 2);
        // Its key counts only for a sheet that was seen, and a slide has to end first.
        let calls = ["s.seen()?;", "report(\"sheet waits for motion\")?;"].map(|call| {
            assert_eq!(sheet.matches(call).count(), 1, "{call}");
            sheet.find(call).unwrap()
        });
        assert!(calls[0] < calls[1]);
        assert!(number(sheet, "SLIDE") > number(slide, "TIME_NS"));
        let mut all = vec![];
        let paths = paths(Path::new(""));
        steps(&mut all, &paths, true);
        let keys = words(&all);
        assert_eq!(keys.iter().filter(|w| *w == "sendkey pgdn").count(), 2);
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
        for (w, h) in [(W, 241), (W, 239), (W - 1, 240), (W, H)] {
            let bytes = screen(&[true], &open(w, h));
            assert!(is_right(&bytes, SIZE, &PICTURES[0]).is_err(), "{w}x{h}");
        }
        // Without the line, without the handle or half of it, and with a line too many.
        let all = open(W, 240);
        let more = [&all[..], &[([0, 240, W, 1], LINE)]].concat();
        for rects in [&all[..2], &all[..3], &all[..4], &more] {
            let bytes = screen(&[true], rects);
            assert!(is_right(&bytes, SIZE, &PICTURES[0]).is_err(), "{rects:?}");
        }
        let line = [([40, 64, 80, 80], MARK), ([900, 239, 3, 1], SHEET)];
        assert!(is_right(&screen(&[true], &line), SIZE, &PICTURES[3]).is_err());
    }
    /// The border of a window has the colour of the sheet's lowest line. So the check has
    /// to tell the two apart, and it still sees a sheet that is one line too high or too low.
    #[test]
    fn a_window_right_below_the_sheet_is_no_part_of_it() {
        let seen = |under: &[Rects], h: usize| {
            let rects = [&under.concat()[..], &open(W, h)].concat();
            is_right(&screen(&[true], &rects), SIZE, &PICTURES[0]).is_ok()
        };
        // Maximised, snapped to each side, and with a side at each point that is looked at.
        let all = [
            (0, W),
            (0, W / 2),
            (W / 2, W / 2),
            (W / 4, 600),
            (0, W / 4 + 1),
            (0, W / 2 + 1),
            (3 * W / 4, W / 4),
            (0, 3 * W / 4 + 1),
        ];
        for (x, w) in all {
            let window = |y| window(x, w, y);
            assert!(seen(&[window(240)], 240), "{x} {w}");
            for h in [230, 237, 238, 239, 241, 242, 243, 250] {
                // The windows have made room for this height, or for the right one.
                assert!(!seen(&[window(h)], h), "{x} {w} {h}");
                assert!(!seen(&[window(240)], h), "{x} {w} {h}");
            }
            // A line that is there twice.
            let twice = vec![([0, 240, W, 1], LINE)];
            assert!(!seen(&[window(241), twice], 240), "{x} {w}");
        }
        assert!(seen(&[], 240));
    }
    /// The rest of each picture is right.
    #[test]
    fn a_wrong_button_is_seen() {
        let rects = |view| match view {
            View::Open => open(W, 240),
            View::AsWindow => vec![([100, 108, 480, 300], SHEET)],
            View::Gone => vec![([40, 64, 80, 80], MARK)],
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
                let seen = is_right(&screen(row, &rects(want.view)), SIZE, want);
                assert_eq!(seen.is_ok(), i == right, "{} {row:?} {seen:?}", want.name);
            }
        }
    }
}
