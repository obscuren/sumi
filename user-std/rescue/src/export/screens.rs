//! Keyboard-only dialogue. Both affirmative choices start on Cancel.
//! A confirmation that would hide the choices or their effects fails
//! closed. Only plan details may scroll, leaving warnings on screen.
use super::*;

pub(super) fn choose_source(ui: &mut impl Console) -> Flow<bool> {
    let mut private = false;
    loop {
        let options = if private {
            "  Public folder\n> My files (owner password)"
        } else {
            "> Public folder\n  My files (owner password)"
        };
        screen(
            ui,
            &format!(
                "Recover files to another disk\n\nThe source stays read-only.\n\
             A private copy requires your password for both the plan and the copy.\n\n{options}"
            ),
            "\nUp and Down move. Enter chooses. Escape cancels.",
            None,
        )?;
        match input(ui)? {
            Input::Enter => return Ok(private),
            Input::Up | Input::Down => private = !private,
            _ => {}
        }
    }
}

/// Collect paths exactly. Never normalize a '..', strip whitespace or
/// accept a prefix on overflow. The account field never echoes.
pub(super) fn field(ui: &mut impl Console, title: &str, hidden: bool) -> Flow<String> {
    let mut bytes = Vec::new();
    let mut draw = true;
    loop {
        // No repeated redraws that would reveal how many bytes the
        // operator typed into the hidden account field.
        if draw {
            let field = String::from_utf8_lossy(&bytes);
            screen(
                ui,
                &format!("{title}\n\n> {field}_"),
                "\nEnter continues. Backspace edits. Escape cancels.",
                None,
            )?;
            draw = !hidden;
        }
        match input(ui)? {
            Input::Enter => {
                return String::from_utf8(bytes)
                    .map_err(|_| Error::Message("Invalid text.".into()));
            }
            Input::Byte(8 | 127) => while bytes.pop().is_some_and(|b| b & 0xc0 == 0x80) {},
            Input::Byte(b @ 32..) if bytes.len() < EXPORT_ASK_MAX => bytes.push(b),
            _ => return Err(Error::Cancelled),
        }
    }
}

#[derive(Default)]
pub(super) struct Options {
    pub(super) fresh: bool,
    pub(super) best: bool,
    pub(super) skip: bool,
}

pub(super) fn options(ui: &mut impl Console) -> Flow<Options> {
    let mut choice = Options::default();
    loop {
        let copy = if choice.fresh {
            "Start a fresh copy. Leave earlier files in place."
        } else {
            "Resume only an exact match, verifying earlier files."
        };
        let damage = if choice.best {
            "Save damaged files as .partial with a damage report. Missing bytes become zeros."
        } else {
            "Copy only complete files. Skip damaged files."
        };
        let collisions = if choice.skip { "Skip" } else { "Number" };
        screen(
            ui,
            &format!(
                "Copy options\n\nF   {copy}\nB   {damage}\nS   {collisions} conflicting names.\n\n\
             No existing file will be overwritten."
            ),
            "\nF, B and S change options. Enter checks the disk. Escape cancels.",
            None,
        )?;
        match input(ui)? {
            Input::Enter => return Ok(choice),
            Input::Byte(b'f' | b'F') => choice.fresh = !choice.fresh,
            Input::Byte(b'b' | b'B') => choice.best = !choice.best,
            Input::Byte(b's' | b'S') => choice.skip = !choice.skip,
            _ => {}
        }
    }
}

fn choices(yes: bool, action: &str) -> String {
    let (cancel, accept) = if yes { (" ", ">") } else { (">", " ") };
    format!(
        "\n{cancel} Cancel\n{accept} {action}\n\nUp and Down move. Enter chooses. Escape cancels."
    )
}

/// Only echo the full digest back after the matching disk and any
/// cleanup consequences have been shown. A dirty FAT can only be read.
pub(super) fn disk_consent(ui: &mut impl Console, disk: &CandidateView) -> Flow<()> {
    let (effect, action) = match (disk.access, disk.format) {
        (ExportAccess::Check, _) => (
            "Read-only. Only a matching earlier export can be checked. No files will be copied.",
            "Check earlier copies",
        ),
        (_, ExportFormat::Kura) => (
            "Opening this disk may finish earlier cleanup on it. Cancelling the plan cannot undo that cleanup. Copying needs a second confirmation.",
            "Use this Kura disk",
        ),
        (_, ExportFormat::Fat32) => (
            "FAT32 loses owners and permissions. Anyone with this disk may read the files. Copying needs a second confirmation.",
            "Use this FAT32 disk",
        ),
    };
    let body = format!(
        "1. Check the destination disk\n\n{}\n{}\n{effect}",
        disk.line, disk.note
    );
    let mut yes = false;
    loop {
        screen(ui, &body, &choices(yes, action), None)?;
        match input(ui)? {
            Input::Enter if yes => return Ok(()),
            Input::Enter => return Err(Error::Cancelled),
            Input::Up | Input::Down => yes = !yes,
            _ => {}
        }
    }
}

/// Space acknowledges the loss of privacy only for this one plan.
/// Toggling it resets the final choice. An Enter intended to cancel
/// can never become consent when the warning is acknowledged.
pub(super) fn review(
    ui: &mut impl Console,
    disk: &CandidateView,
    plan: &PlanView,
    source: &str,
    target: &str,
    privacy: bool,
) -> Flow<()> {
    let mut yes = false;
    let mut acknowledged = false;
    let mut top = 0usize;
    let body = format!(
        "2. Review the copy\nFrom {source}\nTo disk {} /{target}\n\n{}",
        disk.alias, plan.text
    );
    loop {
        let mut footer = String::from("\nJ and K scroll through the plan.");
        if plan.bytes > plan.free {
            footer.push_str("\nInsufficient space for all planned files.");
        }
        if disk.format == ExportFormat::Fat32 {
            footer.push_str("\nFAT32 drops owners and permissions. Times use two-second steps.\nMaximum file size is 4 GiB minus one byte.");
        }
        if privacy {
            footer.push_str("\nAnyone with this disk can read these files.");
            let checked = if acknowledged { 'x' } else { ' ' };
            footer.push_str(&format!(
                "\n[{checked}] I accept this risk. Press Space to change."
            ));
        }
        footer.push_str(&choices(
            yes,
            if privacy && !acknowledged {
                "Copy files (locked until you accept)"
            } else {
                "Copy files"
            },
        ));
        let last = screen(ui, &body, &footer, Some(top))?;
        match input(ui)? {
            Input::Enter if yes && (!privacy || acknowledged) => return Ok(()),
            Input::Enter => return Err(Error::Cancelled),
            Input::Up | Input::Down if !privacy || acknowledged => yes = !yes,
            Input::Byte(b' ') if privacy => {
                acknowledged = !acknowledged;
                yes = false;
            }
            Input::Byte(b'j' | b'J') => top = (top + 1).min(last),
            Input::Byte(b'k' | b'K') => top = top.saturating_sub(1),
            _ => {}
        }
    }
}
