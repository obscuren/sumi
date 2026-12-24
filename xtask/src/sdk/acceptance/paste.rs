//! What is typed right after a paste, in Edit, which is a Kami app. In the first two parts the next
//! press goes before the desktop has answered, so Kami has to hold it back. On x86_64 both failed
//! in a Kami that does not wait; on ARM nobody has tried that. The third part, a paste and Ctrl+W,
//! passed there too. It shows only that the question about the changes comes and stays open.
//!
//! A paste that is lost, or that comes too late, is in the text of the saved file. No step waits for
//! a time, and no wait depends on that text: a wrong one gets as far as the disk and is told.
use super::{boot, boot_checks, find_saved};
use crate::{
    desktop_memory,
    qemu::{self, PixelMatch, PixelSource::Solid, Step, Step::*},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// The text on the desktop clipboard.
const COPIED: &str = "suminine";
/// The user `shelltest`.
const USER: u32 = 1002;
/// For the whole boot, in seconds: about ten times what it needs on a quiet host.
const LIMIT: u64 = 600;
/// For each line or picture, in seconds. On a quiet host each comes in a few.
const STEP: u64 = 60;

struct Part {
    what: &'static str,
    /// In one go, and the last one opens the panel for the name of the file.
    keys: &'static [&'static str],
    file: &'static str,
    text: &'static str,
}

const PARTS: [Part; 3] = [
    Part {
        what: "Super+V, then at once Return and x",
        keys: &["meta_l-v", "ret", "x", "ctrl-s"],
        file: "return.txt",
        text: "suminine\nx",
    },
    Part {
        what: "two quick Super+V, then at once z",
        keys: &["meta_l-v", "meta_l-v", "z", "ctrl-s"],
        file: "twice.txt",
        text: "sumininesumininez",
    },
    Part {
        what: "Super+V, then at once Ctrl+W",
        // The question about the changes takes no Ctrl+Shift+S. Without a question the panel
        // opens. This passes even in a Kami that does not wait, probably because Ctrl is a press of
        // its own and gives the desktop time to answer before the W.
        keys: &["meta_l-v", "ctrl-w", "ctrl-shift-s"],
        file: "close.txt",
        text: "sumininekept",
    },
];

/// Waits until one of these pixels has this colour. All are on parts of a window that are there
/// whatever text it has, apart from [`COPIED`] itself.
fn pixel(capture: &Path, rgb: u32, to: (usize, usize), or: Option<(usize, usize)>) -> Step<'_> {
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
/// The title of the terminal, as of a window with the focus.
fn terminal(capture: &Path) -> Step<'_> {
    pixel(capture, 0x4a4a47, (600, 96), None)
}
/// The ring around Edit's text, which has the focus.
fn text(capture: &Path) -> Step<'_> {
    pixel(capture, 0x5e5e5a, (600, 204), None)
}
/// The row with the name of the file, where the text was.
fn name(capture: &Path) -> Step<'_> {
    pixel(capture, 0xc9c8c3, (600, 233), None)
}
/// The ring around Cancel, right of the question about the changes. Or the one around the name of the
/// file.
fn question(capture: &Path) -> Step<'_> {
    pixel(capture, 0x5e5e5a, (456, 146), Some((400, 235)))
}

fn steps<'a>(shots: &'a Shots, saves: &'a [String]) -> Vec<Step<'a>> {
    let shot = &shots.now;
    let mut steps = boot_checks(desktop_memory::selected(), crate::gpu::enabled());
    steps.extend([
        Part("a text on the desktop clipboard"),
        Await { tag: "windowd", text: "desk ready 1280x800" },
        Await { tag: "dispd", text: "protected form Entry" },
        Type("shelltest\n"),
        Secret(qemu::Protected("sumi-test-password\n")),
        Expect { tag: "logind", text: "desktop session 1 verified" },
        Await { tag: "windowd", text: "launcher shortcuts registered" },
        // While the launcher looks for programs, it drops the shortcut of the terminal without a
        // word. It is on screen when it is done.
        Monitor("sendkey meta_l-spc"),
        Expect { tag: "windowd", text: "size=500x320 serial=1" },
        Monitor("sendkey esc"),
        Monitor("sendkey meta_l-ret"),
        terminal(shot),
        // On a red ground, so that a pixel tells when it is there.
        Type("app install /sys/share/test/Edit.app && printf '\\033[2J\\033[H\\033[41m"),
        Type(COPIED),
        Type("\\033[0m\\n'\n"),
        pixel(shot, 0xe17f6c, (110, 118), None),
    ]);
    steps.extend((0..12).map(|_| Monitor("mouse_move -110 -110")));
    steps.extend([
        Monitor("mouse_move 110 110"),
        Monitor("mouse_move 0 12"),
        Monitor("mouse_button 1"),
        Monitor("mouse_move 56 0"),
        Monitor("mouse_button 0"),
        Monitor("sendkey meta_l-c"),
    ]);
    for (i, part) in PARTS.iter().enumerate() {
        steps.extend([
            Part(part.what),
            terminal(shot),
            Type("app run Edit\n"),
            Expect {
                tag: "windowd",
                text: "size=800x600 serial=1",
            },
            text(shot),
            Batch(part.keys),
        ]);
        if part.file == "close.txt" {
            // Nothing has answered: Return does, with Cancel. Else it is a new line in the text.
            steps.extend([
                question(&shots.question),
                Type("\n"),
                // Or still the panel, if there was no question.
                pixel(shot, 0x5e5e5a, (600, 204), Some((400, 235))),
                Type("kept"),
                Batch(&["ctrl-shift-s"]),
            ]);
        }
        steps.extend([
            name(shot),
            Type(&saves[i]),
            // Edit closes after it has saved.
            Monitor("sendkey meta_l-esc"),
            Monitor("sendkey c"),
            Expect {
                tag: "windowd",
                text: "retired launch",
            },
        ]);
    }
    limited(steps)
}

/// Gives each step that waits its own limit.
fn limited(steps: Vec<Step<'_>>) -> Vec<Step<'_>> {
    let waits = |step: &Step<'_>| matches!(step, Expect { .. } | Screendump { .. });
    steps
        .into_iter()
        .flat_map(|step| {
            waits(&step)
                .then_some(Within(STEP))
                .into_iter()
                .chain([step])
        })
        .collect()
}

struct Shots {
    now: PathBuf,
    question: PathBuf,
}

/// Runs on a copy of `files.disk`, so that nothing of it is left for the boots after it.
pub(super) fn check(root: &Path, files: &qemu::Files) -> Result<(), String> {
    let dir = root.join(files.esp.parent().unwrap());
    let whole = root.join(&files.disk);
    let files = qemu::Files {
        guest: files.guest,
        cpu: files.cpu,
        esp: files.esp.clone(),
        vars: files.vars.clone(),
        disk: files.disk.with_file_name("paste.img"),
    };
    let disk = root.join(&files.disk);
    fs::copy(whole, &disk).map_err(|e| format!("copying the disk: {e}"))?;
    let shots = Shots {
        now: dir.join("paste.ppm"),
        question: dir.join("paste-question.ppm"),
    };
    let saves = PARTS.map(|part| format!("{}\n", part.file));
    let ran = boot(
        root,
        &files,
        &steps(&shots, &saves),
        LIMIT,
        &[("logind", "desktop session 1 ended")],
    );
    let saved = PARTS.map(|part| {
        let bytes = find_saved(&disk, USER, part.file.as_bytes())?.map(|(_, bytes)| bytes);
        Ok(bytes.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
    });
    judge(ran, &saved).map_err(|e| format!("typing right after a paste: {e}"))?;
    fs::remove_file(&disk).map_err(|e| e.to_string())
}

/// Every part that went wrong, each with its text, and then what ended the boot too early. That
/// names its part itself, so a text that is not there yet is not told.
fn judge(
    ran: Result<(), String>,
    saved: &[Result<Option<String>, String>; 3],
) -> Result<(), String> {
    let mut wrong: Vec<String> = PARTS
        .iter()
        .zip(saved)
        .filter_map(|(part, saved)| {
            let found = match saved {
                Ok(Some(text)) if text == part.text => return None,
                Ok(Some(text)) => format!("the text was {text:?}"),
                Ok(None) if ran.is_err() => return None,
                Ok(None) => "no text was saved".into(),
                Err(e) => format!("the text cannot be read ({e})"),
            };
            Some(format!("{}: {found} and not {:?}", part.what, part.text))
        })
        .collect();
    wrong.extend(ran.err());
    if wrong.is_empty() {
        return Ok(());
    }
    Err(wrong.join("\n"))
}

#[test]
fn a_wrong_text_is_told_with_its_part() {
    let right = || PARTS.map(|part| Ok(Some(part.text.to_owned())));
    assert_eq!(judge(Ok(()), &right()), Ok(()));
    let mut saved = right();
    saved[1] = Ok(Some("z".into()));
    let told = judge(Ok(()), &saved).unwrap_err();
    assert_eq!(
        told,
        "two quick Super+V, then at once z: the text was \"z\" and not \"sumininesumininez\""
    );
    saved[2] = Ok(None);
    let told = judge(Err("timed out".into()), &saved).unwrap_err();
    assert!(told.starts_with("two quick"), "{told}");
    assert!(
        told.ends_with("\ntimed out") && !told.contains("no text"),
        "{told}"
    );
    let told = judge(Ok(()), &saved).unwrap_err();
    assert!(
        told.contains("\nSuper+V, then at once Ctrl+W: no text was saved"),
        "{told}"
    );
    // A boot that stops after the last text is wrong too.
    assert_eq!(
        judge(Err("timed out".into()), &right()),
        Err("timed out".into())
    );
}

#[test]
fn each_wait_has_a_limit() {
    let shots = Shots {
        now: "now".into(),
        question: "question".into(),
    };
    let saves = PARTS.map(|part| format!("{}\n", part.file));
    let steps = steps(&shots, &saves);
    let mut waits = 0;
    for (i, step) in steps.iter().enumerate() {
        if matches!(step, Expect { .. } | Screendump { .. }) {
            assert_eq!(steps[i - 1], Within(STEP), "{step:?}");
            waits += 1;
        }
    }
    assert!(waits > 15, "{waits}");
}

#[test]
fn the_parts_paste_what_was_copied() {
    for part in PARTS {
        let pastes = part.keys.iter().filter(|&&key| key == "meta_l-v").count();
        assert!(
            part.text.starts_with(&COPIED.repeat(pastes)),
            "{}",
            part.what
        );
        assert_eq!(part.text.matches(COPIED).count(), pastes, "{}", part.what);
    }
}
