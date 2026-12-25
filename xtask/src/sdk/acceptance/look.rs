//! What the screen shows when a window takes keys. Keys go nowhere while no picture has shown the
//! window that has the focus, and a busy host needs longer for a picture than any fixed pause. So
//! the checks look at one pixel before they type.
//!
//! The first terminal is at (100, 108), and each window that opens after it is 32 pixels further
//! right and down, on every size of the screen.
use crate::{
    desktop::launcher_listed,
    qemu::{
        PixelMatch,
        PixelSource::Solid,
        Step::{self, *},
    },
};
use std::path::Path;

/// For each line or picture, in seconds. On a quiet host each comes in a few.
const STEP: u64 = 60;

/// Kami's and Suzuri's colours.
pub(super) const FACE: u32 = 0xc9c8c3;
pub(super) const INK: u32 = 0x262624;
/// A row that is chosen, and the title of the window with the focus.
pub(super) const DARK: u32 = 0x4a4a47;
/// The title of any other window.
pub(super) const QUIET: u32 = 0xb3b2ad;
/// The ring around the element with the focus.
pub(super) const RING: u32 = 0x5e5e5a;
/// The heading of the menu of a window.
const HEADING: u32 = 0xbdbcb7;
/// A letter of a terminal, and red behind one.
pub(super) const LETTER: u32 = 0xd3d2cd;
pub(super) const RED: u32 = 0xe17f6c;
/// The same red where the cell is selected: Suzuri turns all its colours round.
pub(super) const SELECTED: u32 = RED ^ 0xffffff;

/// Waits until this pixel has this colour. `or` is a second place where it may be instead.
pub(super) fn pixel(
    capture: &Path,
    rgb: u32,
    to: (usize, usize),
    or: Option<(usize, usize)>,
) -> Step<'_> {
    let [_, r, g, b] = rgb.to_be_bytes();
    Screendump {
        capture,
        wait_for: Some(PixelMatch {
            reference: Solid([r, g, b]),
            from: (0, 0),
            to,
            alternate: or,
            size: (1, 1),
        }),
    }
}
/// A point of the title of window `n`, counted from 0. It is right of the text and left of the
/// buttons, also in the narrowest window, and no later window covers it.
fn title(n: usize) -> (usize, usize) {
    (400 + 32 * n, 96 + 32 * n)
}
/// Window `n` is on screen and has the focus.
pub(super) fn front(capture: &Path, n: usize) -> Step<'_> {
    pixel(capture, DARK, title(n), None)
}
/// Window `n` is on screen, and another one has the focus.
pub(super) fn behind(capture: &Path, n: usize) -> Step<'_> {
    pixel(capture, QUIET, title(n), None)
}
/// Edit's text has the focus: the ring around it. Edit is window 1 here, as in the next one.
pub(super) fn text(capture: &Path) -> Step<'_> {
    pixel(capture, RING, (600, 204), None)
}
/// Edit asks for the name of a file, or for the file to open: a row where the text was.
pub(super) fn name(capture: &Path) -> Step<'_> {
    pixel(capture, FACE, (600, 233), None)
}
/// The first row of the launcher is chosen. Before the launcher has its list it has no rows, and
/// Return only closes it. For the screen of 1280x800.
pub(super) fn row(capture: &Path) -> Step<'_> {
    pixel(capture, DARK, (600, 204), None)
}
/// The launcher shows all of this word: its caret is behind the last letter, and each is 10 wide. For
/// the screen of 1280x800.
pub(super) fn searched<'a>(capture: &'a Path, word: &str) -> Step<'a> {
    pixel(capture, INK, (421 + 10 * word.len(), 166), None)
}
/// Closes the window in front with the menu of its frame. No line tells of the menu, and a key that
/// comes before it would go into the window.
///
/// The menu is 202x184 and in the middle above the panel, which is 30 high. The point is beside its
/// heading. For a window at a side of the screen the menu has one row more.
pub(super) fn close(capture: &Path, size: (usize, usize)) -> [Step<'_>; 5] {
    menu(capture, size, Monitor("sendkey c"))
}
/// Takes the window in front away from its program, as `close` closes it.
pub(super) fn detach(capture: &Path, size: (usize, usize)) -> [Step<'_>; 5] {
    menu(capture, size, Type("x"))
}
fn menu<'a>(capture: &'a Path, (width, height): (usize, usize), key: Step<'a>) -> [Step<'a>; 5] {
    let menu = ((width - 202) / 2 + 120, (height - 30 - 184) / 2 + 4);
    [
        Monitor("sendkey meta_l-esc"),
        pixel(capture, HEADING, menu, None),
        key,
        Expect {
            tag: "windowd",
            text: "retired launch",
        },
        COUNTS,
    ]
}
/// A window of another program came or went.
pub(super) const COUNTS: Step<'static> = Pause(crate::desktop::login::REST);
/// The desktop is back after a form or a review of dispd, or after a console. windowd writes this
/// line for the first picture after it got the screen again, and drops all keys before that.
pub(super) const BACK: Step<'static> = Expect {
    tag: "windowd",
    text: "desk presented",
};
/// Opens a terminal. While the launcher looks for programs, it drops this shortcut without a word.
/// It shows its window before that, so wait for its list.
pub(super) fn terminal(capture: &Path, large: bool) -> [Step<'_>; 7] {
    // The pause after the list is for letters.
    let [open, within, window, within_list, list, _] = launcher_listed(capture, large);
    [
        open,
        within,
        window,
        within_list,
        list,
        Monitor("sendkey esc"),
        Monitor("sendkey meta_l-ret"),
    ]
}

/// Whether the steps after this one wait for it. [`Seen`] can come at any time, so it has only the
/// limit of the whole boot.
fn waits(step: &Step<'_>) -> bool {
    matches!(
        step,
        Expect { .. } | ExpectAtLeast { .. } | Await { .. } | Screendump { .. }
    )
}
/// Gives each step that waits a limit, unless it has one. No limit is longer than [`STEP`], so a step
/// that never comes ends the boot long before the limit of the whole does.
pub(in crate::sdk) fn limited(steps: Vec<Step<'_>>) -> Vec<Step<'_>> {
    let mut out: Vec<Step<'_>> = Vec::with_capacity(2 * steps.len());
    for step in steps {
        if let Within(limit) = step {
            assert!(limit <= STEP, "{limit} s for one step");
        }
        if waits(&step) && !matches!(out.last(), Some(Within(_))) {
            out.push(Within(STEP));
        }
        out.push(step);
    }
    out
}

/// All steps that wait have a limit, and none has two. Returns how many wait.
#[cfg(test)]
pub(super) fn count_waits(steps: &[Step<'_>]) -> usize {
    let mut count = 0;
    for (i, step) in steps.iter().enumerate() {
        if waits(step) {
            assert!(matches!(steps[i - 1], Within(1..=STEP)), "{step:?}");
            count += 1;
        }
        if let Within(_) = step {
            assert!(waits(&steps[i + 1]), "{step:?}");
        }
    }
    count
}

#[test]
fn a_step_keeps_its_own_limit() {
    let line = Expect {
        tag: "windowd",
        text: "retired launch",
    };
    let steps = limited(vec![line, Pause(1), Within(5), line, BACK]);
    assert_eq!(
        steps,
        [
            Within(STEP),
            line,
            Pause(1),
            Within(5),
            line,
            Within(STEP),
            BACK
        ]
    );
    assert_eq!(count_waits(&steps), 3);
}

#[test]
fn the_way_to_the_first_terminal_has_limits() {
    let steps = super::signed_in(
        crate::desktop_memory::Memory::EightGiB,
        "now".as_ref(),
        false,
    );
    let steps = limited(steps);
    assert!(count_waits(&steps) > 5);
    let kernel = steps.iter().position(|s| matches!(s, ExpectAtLeast { .. }));
    assert_eq!(steps[kernel.unwrap() - 1], Within(STEP));
}

#[test]
#[should_panic(expected = "61 s for one step")]
fn no_step_has_a_longer_limit() {
    limited(vec![Within(61), BACK]);
}
