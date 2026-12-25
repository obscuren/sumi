//! What is typed right after a paste, and right after a window was detached.
//!
//! **With an empty clipboard** the paste brings nothing, and a Return that comes at once would act on
//! a line or a form without the text. The terminal leaves out all that is pressed within half a
//! second after the refusal. Edit, which is a Kami app, leaves out the Return and takes the letter.
//!
//! **With a text**, in Edit, the next press goes before the desktop has answered, so Kami has to hold
//! it back. On x86_64 "Return and x" and "two quick" failed in a Kami that does not wait; on ARM nobody
//! has tried that. A paste and Ctrl+W passed there too. It shows only that the question about the
//! changes comes and stays open.
//!
//! A paste that is lost, or that comes too late, is in the text of the saved file. No wait depends
//! on that text: a wrong one gets as far as the disk and is told.
//!
//! **After Detach** the terminal behind has the focus, and no picture has shown it yet. What is typed
//! then waits for that picture.
use super::{
    boot, boot_checks, find_saved,
    look::{self, INK, RED, front, limited, name, pixel, text},
};
use crate::{
    desktop::login::LOOK,
    desktop_memory,
    qemu::{self, Step, Step::*},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// The text on the desktop clipboard.
const COPIED: &str = "suminine";
/// The user `shelltest`.
const USER: u32 = 1002;
/// For the whole boot, in seconds: many times what it needs on a quiet host.
const LIMIT: u64 = 600;

const SCREEN: (usize, usize) = (1280, 800);
/// The paper of a terminal.
const PAPER: u32 = 0x323332;
/// The window of Edit is there.
const EDIT: Step<'static> = Expect {
    tag: "windowd",
    text: "size=800x600 serial=1",
};

struct Part {
    what: &'static str,
    /// In one go. The last one opens the panel for the name of the file, but not in `NOTHING`.
    keys: &'static [&'static str],
    file: &'static str,
    text: &'static str,
}

/// The clipboard is empty.
const NOTHING: Part = Part {
    what: "Super+V with an empty clipboard, then at once Return and x",
    keys: &["meta_l-v", "ret", "x"],
    file: "nothing.txt",
    text: "x",
};
const PARTS: [Part; 4] = [
    NOTHING,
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

/// One every 50 ms.
const RETURNS: &str = "\n\n\n\n\n\n\n\n\n\n\n\n\n\n";
/// The caret behind the `x` of `NOTHING`, in the first line. Or in the second, if the Return counted.
fn letter(capture: &Path) -> Step<'_> {
    pixel(capture, INK, (178, 215), Some((178, 236)))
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
        Part("the sign-in"),
        Await { tag: "windowd", text: "desk ready 1280x800" },
        Await { tag: "dispd", text: "protected form Entry" },
        Type("shelltest\n"),
        Secret(qemu::Protected("sumi-test-password\n")),
        Expect { tag: "logind", text: "desktop session 1 verified" },
        Await { tag: "windowd", text: "launcher shortcuts registered" },
    ]);
    steps.extend(look::terminal(shot, false));
    steps.extend([
        Part("a paste of nothing in the terminal, then at once Return and x"),
        front(shot, 0),
        // The last letter comes later. If the Return ran the line, or the `x` is in it, the line is
        // broken and no window opens. This is all one line, as nothing is typed while a command runs.
        Type("cp -r /sys/share/test/Edit.app applications/ && open -a Edi"),
        // The desktop refuses the paste only after these three, and a terminal always left out what
        // came before that. So Returns follow until past the slowest refusal. Suzuri's test
        // `a_row_of_returns_behind_a_lost_paste_runs_nothing` has these very keys.
        Batch(NOTHING.keys),
        Type(RETURNS),
        Pause(LOOK),
        Type("t\n"),
        EDIT,
        Part(NOTHING.what),
        text(shot),
        Batch(NOTHING.keys),
        letter(shot),
        Pause(LOOK),
        Monitor("sendkey ctrl-s"),
        name(shot),
        Type(&saves[0]),
    ]);
    steps.extend(look::close(shot, SCREEN));
    steps.extend([
        Part("a second terminal over all of the first one, and Detach"),
        front(shot, 0),
    ]);
    steps.extend(look::terminal(shot, false));
    steps.extend([
        front(shot, 1),
        Monitor("sendkey meta_l-up"),
        // Its paper, where the desktop was.
        pixel(shot, PAPER, (1260, 600), None),
    ]);
    steps.extend(look::detach(shot, SCREEN));
    steps.extend([
        // Typed at once, on purpose: without the first letters it is no command, and nothing gets
        // red. So wait for no more than the line in the log, as `detach` does. windowd drops a letter
        // that was pressed before the window went, so they cannot go in one batch with the X. It writes
        // the line a moment before keys begin to wait, in the same turn, and a letter from here takes
        // longer than that. If the terminal is on screen before the first letter comes, this passes in a
        // windowd that keeps no keys too, so only a failure tells something. The red ground also tells
        // later when the text is there.
        Part("what is typed right after Detach"),
        Type("printf '\\033[2J\\033[H\\033[41m"),
        Type(COPIED),
        Type("\\033[0m\\n'\n"),
        pixel(shot, RED, (110, 118), None),
        Part("a text on the desktop clipboard"),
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
    for (part, save) in PARTS.iter().zip(saves).skip(1) {
        steps.extend([
            Part(part.what),
            front(shot, 0),
            Type("open -a Edit\n"),
            EDIT,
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
        steps.extend([name(shot), Type(save)]);
        // Edit closes after it has saved.
        steps.extend(look::close(shot, SCREEN));
    }
    limited(steps)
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
    judge(ran, &saved).map_err(|e| {
        format!(
            "typing right after a paste or Detach: {e}\n{}",
            super::pictures(&disk)
        )
    })?;
    fs::remove_file(&disk).map_err(|e| e.to_string())
}

/// Every part that went wrong, each with its text, and then what ended the boot too early. That
/// names its part itself, so a text that is not there yet is not told.
fn judge(
    ran: Result<(), String>,
    saved: &[Result<Option<String>, String>; PARTS.len()],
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
    saved[2] = Ok(Some("z".into()));
    let told = judge(Ok(()), &saved).unwrap_err();
    assert_eq!(
        told,
        "two quick Super+V, then at once z: the text was \"z\" and not \"sumininesumininez\""
    );
    saved[3] = Ok(None);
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
    let waits = look::count_waits(&steps(&shots, &saves));
    assert!(waits > 15, "{waits}");
}

/// Something on the clipboard would hide a paste that is refused wrongly. And a wait after Detach
/// would hide keys that are lost before the terminal is on screen.
#[test]
fn nothing_is_copied_too_early_and_nothing_waits_after_detach() {
    let shots = Shots {
        now: "now".into(),
        question: "question".into(),
    };
    let saves = PARTS.map(|part| format!("{}\n", part.file));
    let steps = steps(&shots, &saves);
    let copied = steps
        .iter()
        .position(|step| matches!(step, Monitor("sendkey meta_l-c")));
    let pastes: Vec<_> = (0..steps.len())
        .filter(|&i| matches!(steps[i], Batch(keys) if keys == NOTHING.keys))
        .collect();
    assert_eq!(pastes.len(), 2);
    assert!(pastes[1] < copied.unwrap());
    let detach = steps
        .iter()
        .position(|step| matches!(step, Type("x")))
        .unwrap();
    let after = &steps[detach + 1..detach + 5];
    assert!(
        matches!(after, [Within(_), Expect { .. }, Part(_), Type(_)]),
        "{after:?}"
    );
}

/// The desktop can take 330 ms to refuse a paste, and the clock of the guest can run at half speed.
#[test]
fn a_key_that_has_to_count_comes_late_enough_after_a_lost_paste() {
    const { assert!(LOOK >= 2 * (330 + 500)) }
    let shots = Shots {
        now: "now".into(),
        question: "question".into(),
    };
    let saves = PARTS.map(|part| format!("{}\n", part.file));
    let steps = steps(&shots, &saves);
    let mut pastes = steps
        .split(|step| matches!(step, Batch(keys) if *keys == NOTHING.keys))
        .skip(1);
    let terminal = &pastes.next().unwrap()[..3];
    assert!(
        matches!(terminal, [Type(RETURNS), Pause(LOOK), Type("t\n")]),
        "{terminal:?}"
    );
    let row = u128::try_from(RETURNS.len()).unwrap() * qemu::TYPE_GAP.as_millis();
    assert!(row > 2 * 330);
    let edit = pastes.next().unwrap();
    let save = edit
        .iter()
        .position(|step| matches!(step, Monitor("sendkey ctrl-s")))
        .unwrap();
    assert!(matches!(edit[save - 1], Pause(LOOK)));
}

#[test]
fn the_parts_paste_what_was_copied() {
    for part in &PARTS[1..] {
        let pastes = part.keys.iter().filter(|&&key| key == "meta_l-v").count();
        assert!(
            part.text.starts_with(&COPIED.repeat(pastes)),
            "{}",
            part.what
        );
        assert_eq!(part.text.matches(COPIED).count(), pastes, "{}", part.what);
    }
}
