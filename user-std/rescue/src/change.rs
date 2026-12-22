//! One local trial decision, preserving reinstall or whole-pool rewind.
//!
//! Storage owns the target, complete preview and one-use authority. This
//! menu receives only a review ticket and the text the operator must see.
//! Review and Apply each require a new administrator proof on the same
//! connection. Dropping that connection abandons the proposal. In
//! particular, copying files cannot resume a previous confirmation.

use sumi_proto::kura::rescue::{
    ACTION_MAX, ActionAsk as Ask, ActionReply as Reply, Change, RootRef,
};
use sumi_proto::{BAD_MESSAGE, Header, OK, Status};
use sumi_rescue::Confirm;

use crate::dialogue::{Console, Error, Flow, Input, input, page, rows, screen};
use crate::{Update, link};

/// A rewind comes from the authenticated list, with its full slot
/// digest. For a trial the operator still needs to choose an action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    Trial,
    /// Storage must verify the media, pool and room before offering
    /// the operation. This choice never permits formatting a disk.
    Reinstall,
    Rewind(RootRef),
}

/// One tree connection spans both proofs and is dropped on every exit.
pub trait Connection {
    /// Prompt for fresh administrator credentials. Set the transaction
    /// ID only after proof collection, immediately before submission.
    /// On success return the reply length, with no transferred handles.
    fn prove(&mut self, request: &mut [u8], reply: &mut [u8]) -> Result<usize, Status>;
}

/// Run on the foreground thread. On export, drop the proposal first
/// and go straight to the regular second-disk dialogue. Either way
/// the result goes to the menu, never back to the previous selection.
pub fn run<T: Console, C: Connection>(
    ui: &mut T,
    selection: Selection,
    open: impl FnOnce() -> Result<C, Status>,
    export: impl FnOnce(&mut T) -> Vec<String>,
) -> Update {
    let result = session(ui, selection, open);
    // Escape controls and keep each long line reachable by scrolling.
    let width = ui.size().map_or(79, |(w, _)| w.saturating_sub(1).max(1));
    match result {
        Ok(Outcome::Export) => {
            let mut lines = export(ui);
            lines.push("Rewind cancelled. Select the earlier state again for a new review.".into());
            Update::Done(lines)
        }
        Ok(Outcome::Submitted(text)) => Update::Retired(rows(&text, width)),
        Err(Error::Message(text)) => Update::Done(rows(&text, width)),
        Err(Error::Cancelled) => Update::Done(vec!["Cancelled. No change submitted.".into()]),
        Err(Error::Uncertain) => Update::Retired(vec![
            "The result is unknown. The disk may have changed.".into(),
            "Look for disks again and check the result before continuing.".into(),
        ]),
    }
}

enum Outcome {
    Export,
    Submitted(String),
}

fn session<C: Connection>(
    ui: &mut impl Console,
    selection: Selection,
    open: impl FnOnce() -> Result<C, Status>,
) -> Flow<Outcome> {
    let change = match selection {
        Selection::Trial => match choose(
            ui,
            "Keep or discard a trial\n\nChoose an option to review with an administrator password.\nNo change is made during review.",
            &["Review Keep", "Review Discard"],
            false,
        )? {
            1 => Change::Keep,
            _ => Change::Discard,
        },
        Selection::Reinstall => {
            choose(
                ui,
                "Reinstall Sumi and keep your files\n\n\
                 Use a second disk with installation media from this same build.\n\
                 Sumi will check the media before changing anything.\n\n\
                 Install a separate system and try it once on the next normal boot.\n\
                 Keep accounts, files, applications and snapshots.\n\
                 The previous default stays selected until you choose Keep.\n\n\
                 Review requires an administrator password. No change is made yet.",
                &["Review reinstall"],
                false,
            )?;
            Change::Reinstall
        }
        Selection::Rewind(root) => Change::Rewind(root),
    };
    let mut tree = open()?;
    let (ticket, text, phrase) = match ask(&mut tree, Ask::Review(change))? {
        Reply::Review {
            ticket,
            text,
            phrase,
        } => (ticket, text, phrase),
        Reply::Refused(text) => return Err(Error::Message(text)),
        _ => return Err(BAD_MESSAGE.into()),
    };

    let typed = match change {
        Change::Rewind(root) if Confirm::is_rewind_phrase(&phrase) => {
            let body = format!("Review rewind to commit {}\n\n{text}", root.commit);
            if choose(
                ui,
                &body,
                &[
                    "Copy current files to another disk",
                    "Continue without copying",
                ],
                true,
            )? == 1
            {
                return Ok(Outcome::Export);
            }
            confirm_rewind(ui, root, &phrase)?
        }
        Change::Keep | Change::Discard | Change::Reinstall if phrase.is_empty() => {
            let verb = match change {
                Change::Keep => "Keep",
                Change::Discard => "Discard",
                Change::Reinstall => "Reinstall Sumi",
                Change::Rewind(_) => unreachable!(),
            };
            let body = format!("Review {verb}\n\n{text}");
            choose(ui, &body, &[verb], true)?;
            String::new()
        }
        // Never substitute an affirmative answer for a rewind phrase
        // or accept a phrase for a different operation.
        _ => return Err(BAD_MESSAGE.into()),
    };

    let text = match ask(&mut tree, Ask::Apply { ticket, typed })? {
        Reply::Verified(text) => text,
        Reply::Refused(text) => format!("Refused.\n{text}"),
        Reply::Uncertain(text) => format!("The result is unknown.\n{text}"),
        Reply::Review { .. } => return Err(Error::Uncertain),
    };
    Ok(Outcome::Submitted(text))
}

/// No automatic retry. A prompt cancelled before submission is harmless.
/// A matched bare denial ends before dispatch. Other errors after sending
/// Apply could mean a reply was lost after the final flush. Require a
/// rescan in that case.
fn ask(tree: &mut impl Connection, q: Ask) -> Flow<Reply> {
    let mut request = [0; sumi_proto::kura::MAX];
    let n = q.encode(&mut request)?;
    let mut reply = vec![0; ACTION_MAX];
    let got = tree.prove(&mut request[..n], &mut reply);
    let sent = Header::decode(&request[..n])?;
    let result = got.and_then(|len| {
        let bytes = reply.get(..len).ok_or(BAD_MESSAGE)?;
        if sent.txid == 0 || Header::decode(bytes)? != sent.reply(OK) {
            return Err(BAD_MESSAGE);
        }
        Reply::decode(bytes)
    });
    match result {
        Err(sumi_proto::ACCESS_DENIED) => Err(Error::Message("Access remains locked.".into())),
        Err(_) if sent.txid != 0 && matches!(q, Ask::Apply { .. }) => Err(Error::Uncertain),
        Err(sumi_proto::CANCELLED) => Err(Error::Cancelled),
        Err(BAD_MESSAGE) => Err(Error::Message(link::failed(BAD_MESSAGE))),
        Err(_) => Err(Error::Message("Access remains locked.".into())),
        Ok(reply) => Ok(reply),
    }
}

/// Cancel is always the first row. Keep the options in view, allowing
/// only the review to scroll. A page advance exposes the next rows
/// without skipping any, and moving through the review clears consent.
fn choose(ui: &mut impl Console, body: &str, choices: &[&str], review: bool) -> Flow<usize> {
    let note = review.then_some("Enter the same administrator's password again to make a change.");
    choose_with_notice(ui, body, choices, note)
}

/// A notice marks a complete, scrollable review. Blank installation
/// requires typing the target instead of an administrator password.
pub(crate) fn choose_with_notice(
    ui: &mut impl Console,
    body: &str,
    choices: &[&str],
    notice: Option<&str>,
) -> Flow<usize> {
    let review = notice.is_some();
    let mut focus = 0;
    let mut top = 0;
    loop {
        let mut footer = String::new();
        if let Some(note) = notice {
            footer.push_str("\nRead to the end before confirming. J and K scroll.\n");
            footer.push_str(note);
        }
        for (i, label) in std::iter::once("Cancel")
            .chain(choices.iter().copied())
            .enumerate()
        {
            let marker = if i == focus { '>' } else { ' ' };
            footer.push_str(&format!("\n{marker} {label}"));
        }
        footer.push_str("\nUp and Down move. Enter chooses. Escape cancels.");
        let (last, room) = page(ui, body, &footer, review.then_some(top), review)?;
        match input(ui)? {
            Input::Enter if focus == 0 => return Err(Error::Cancelled),
            // The last choice always means proceed. Copying is safe
            // earlier because that branch first drops this proposal.
            Input::Enter if focus == choices.len() && top < last => {
                return Err(Error::Message(
                    "Review incomplete. No change submitted. Use Space to see all pages.".into(),
                ));
            }
            Input::Enter => return Ok(focus),
            Input::Down => focus = (focus + 1) % (choices.len() + 1),
            Input::Up => focus = (focus + choices.len()) % (choices.len() + 1),
            Input::Byte(key @ (b' ' | b'j' | b'J' | b'k' | b'K')) if review => {
                top = match key {
                    b' ' => (top + room).min(last),
                    b'k' | b'K' => top.saturating_sub(1),
                    _ => (top + 1).min(last),
                };
                focus = 0;
            }
            _ => {}
        }
    }
}

/// Never trim, case-fold, truncate or reconstruct the operator's line.
/// Storage compares the actual typed bytes again against its own preview.
fn confirm_rewind(ui: &mut impl Console, root: RootRef, phrase: &str) -> Flow<String> {
    let question = format!(
        "Rewind the entire pool to commit {}?\nAll later changes for every user will be lost. This cannot be undone.",
        root.commit
    );
    type_confirmation(ui, &question, phrase)
}

/// Only a complete, exact line can be submitted. A resize that hides
/// the question, cancellation or an extra byte aborts the operation.
pub(crate) fn type_confirmation(
    ui: &mut impl Console,
    question: &str,
    phrase: &str,
) -> Flow<String> {
    let mut typed = String::new();
    loop {
        screen(
            ui,
            &format!("{question}\n\nType exactly\n{phrase}\n\n> {typed}_"),
            "\nEnter continues. An empty line or Escape cancels.",
            None,
        )?;
        match input(ui)? {
            Input::Enter if typed == phrase => return Ok(typed),
            Input::Enter if !typed.is_empty() => {
                return Err(Error::Message(
                    "The phrase did not match. No change submitted.".into(),
                ));
            }
            Input::Byte(8 | 127) => {
                typed.pop();
            }
            Input::Byte(b @ b' '..=b'~') if typed.len() < phrase.len() => typed.push(b as char),
            _ => return Err(Error::Cancelled),
        }
    }
}

#[cfg(test)]
mod tests;
