//! Recover selected files to the second disk, from the foreground menu only.
//!
//! The single tree connection owns inspection, admission, selection, the
//! frozen plan and the worker. On any failure drop it. Never repeat a
//! request whose answer could have been lost. The server independently
//! checks the digest and live media on admission, and the token, owner
//! and plan before copying. The short disk name is for display only.
//!
//! The two confirmations are independent. Admission may already finish
//! cleanup on a Kura destination. A private FAT32 copy additionally
//! needs an explicit acknowledgement on the plan screen. Neither that
//! acknowledgement nor a previous proof can start the copy.

use std::time::Duration;

use sumi_accounts::Zeroizing;

pub use crate::dialogue::Console;
use crate::dialogue::{Error, Flow, Input, input, rows, screen};
use sumi_proto::kura::rescue::{
    CandidateView, EXPORT_ASK_MAX, EXPORT_MAX, ExportAccess, ExportAnswer as Answer,
    ExportAsk as Ask, ExportFormat, PlanView, target_parts,
};
use sumi_proto::{BAD_MESSAGE, CANCELLED, Header, OK, Status};

mod screens;
use screens::{choose_source, disk_consent, field, options, review};

/// The guest adapter uses the same dedicated connection from Inspect
/// until drop. With an owner it must collect a fresh hidden password and
/// attach only the private proof receiver. A failure closes the connection.
pub trait Connection {
    /// Return the response length and leave the assigned txid in the request.
    fn send(
        &mut self,
        request: &mut [u8],
        reply: &mut [u8],
        owner: Option<&str>,
    ) -> Result<usize, Status>;
}

const POLL: Duration = Duration::from_millis(100);

/// A finished result is displayed by the menu after dropping the tree.
/// Do not imply that a cancelled or interrupted export left no changes.
pub fn run<C: Connection>(
    ui: &mut impl Console,
    open: impl FnOnce(Option<&str>) -> Result<C, Status>,
) -> Vec<String> {
    match session(ui, open) {
        Ok(text) | Err(Error::Message(text)) => {
            // The result page scrolls by stored line. Split even a
            // single very long path into independently reachable lines.
            let width = ui.size().map_or(79, |(w, _)| w.saturating_sub(1).max(1));
            rows(&text, width)
        }
        Err(Error::Cancelled) => {
            vec!["Cancelled. Earlier work on the destination may remain.".into()]
        }
        Err(Error::Uncertain) => vec![
            "The copy result is unknown. The destination may contain incomplete files.".into(),
            "Check the disk before trying again.".into(),
        ],
    }
}

fn ask(tree: &mut impl Connection, q: &Ask, owner: Option<&str>) -> Flow<Answer> {
    // A plan and its answer can include an account or private paths.
    // The password itself never enters either message.
    let mut request = Zeroizing::new([0; EXPORT_ASK_MAX]);
    let n = q.encode(&mut request[..])?;
    let mut reply = Zeroizing::new(vec![0; EXPORT_MAX]);
    let got = tree.send(&mut request[..n], &mut reply[..], owner);
    let len = match got {
        Err(sumi_proto::UNAVAILABLE | BAD_MESSAGE) if matches!(q, Ask::Run { .. }) => {
            return Err(Error::Uncertain);
        }
        Err(s) if owner.is_some() && s != CANCELLED => {
            return Err(Error::Message("Private files remain locked.".into()));
        }
        other => other?,
    };
    let bytes = reply.get(..len).ok_or(BAD_MESSAGE)?;
    let sent = Header::decode(&request[..n])?;
    let received = Header::decode(bytes)?;
    if sent.txid == 0 || received != sent.reply(received.status) {
        return Err(BAD_MESSAGE.into());
    }
    if received.status != OK {
        return Err(received.status.into());
    }
    match Answer::decode(bytes)? {
        Answer::NoDisk => Err(Error::Message("No second disk was found.".into())),
        Answer::Refused { text, .. } => Err(Error::Message(text)),
        a => Ok(a),
    }
}

fn session<C: Connection>(
    ui: &mut impl Console,
    open: impl FnOnce(Option<&str>) -> Result<C, Status>,
) -> Flow<String> {
    let private = choose_source(ui)?;
    let (owner, public, path) = if private {
        let owner = field(ui, "Your account name (hidden)", true)?;
        if !sumi_accounts::files::valid_name(&owner) {
            return Err(Error::Message("Enter a valid account name.".into()));
        }
        let path = field(ui, "Path in your home (empty for your entire home)", false)?;
        (owner, None, path)
    } else {
        let folder = field(ui, "Public folder, for example /pool/etc", false)?;
        if folder
            .strip_prefix("/pool/")
            .and_then(target_parts)
            .is_none_or(|v| v.is_empty())
        {
            return Err(Error::Message("Choose a folder below /pool.".into()));
        }
        (String::new(), Some(folder), String::new())
    };
    let target = field(
        ui,
        "Folder on the second disk (empty for the top folder)",
        false,
    )?;
    if target_parts(&target).is_none() || target_parts(&path).is_none() {
        return Err(Error::Message(
            "Use relative paths without empty parts, . or ..".into(),
        ));
    }
    let options = options(ui)?;
    let mut select = Ask::Select {
        owner: owner.clone(),
        path: path.clone(),
        target: target.clone(),
        best_effort: options.best,
        skip_collisions: options.skip,
        fresh: options.fresh,
    };
    // Validate the entire choice before even asking to admit the disk.
    // Backspace or a long path must never silently select a prefix.
    if select
        .encode(&mut Zeroizing::new([0; EXPORT_ASK_MAX])[..])
        .is_err()
    {
        return Err(Error::Message(
            "The selection is invalid or too long.".into(),
        ));
    }
    let mut tree = open(public.as_deref())?;
    let Answer::Candidate(disk) = ask(&mut tree, &Ask::Inspect, None)? else {
        return Err(BAD_MESSAGE.into());
    };
    let check = disk.access == ExportAccess::Check;
    if check {
        // A check only looks at a previous attempt. It can never create one.
        if let Ask::Select { fresh, .. } = &mut select {
            *fresh = false;
        }
    }
    disk_consent(ui, &disk)?;
    let admit = Ask::Admit {
        digest: disk.digest,
        access: disk.access,
    };
    if ask(&mut tree, &admit, None)? != Answer::Admitted {
        return Err(BAD_MESSAGE.into());
    }

    let owner = private.then_some(owner.as_str());
    screen(
        ui,
        "Checking the selection and earlier copies. Escape cancels.",
        "",
        None,
    )?;
    let Answer::Review { token, plan } = ask(&mut tree, &select, owner)? else {
        // In particular a legacy Planned response has no authority to run.
        return Err(BAD_MESSAGE.into());
    };
    if check {
        // The service reports kept and failed verifications. There is
        // no copy decision to offer, even if a token was returned.
        return Ok(plan.text);
    }
    if plan.damaged {
        return Ok(format!(
            "Destination damaged. No copy started.\n{}",
            plan.text
        ));
    }
    if token == [0; 16] || plan.unprotected != (disk.format == ExportFormat::Fat32) {
        return Err(BAD_MESSAGE.into());
    }
    let source = match public {
        Some(dir) => dir,
        None if path.is_empty() => "Your entire home".into(),
        None => format!("In your home: {path}"),
    };
    let privacy = private && disk.format == ExportFormat::Fat32;
    review(ui, &disk, &plan, &source, &target, privacy)?;
    // The operator has now confirmed the exact plan. A lost answer after
    // this point cannot distinguish an interrupted copy from a lost reply.
    let answer = ask(&mut tree, &Ask::Run { token, privacy }, owner);
    let progress = match answer {
        Ok(a) => a,
        Err(Error::Message(m)) => {
            return Err(Error::Message(format!(
                "{m}\nCopy not confirmed. Check the destination."
            )));
        }
        Err(_) => return Err(Error::Uncertain),
    };
    follow(ui, &mut tree, token, progress).map_err(|_| Error::Uncertain)
}

/// Escape during copying sends Cancel once. Keep the connection alive
/// while the worker settles staged work. Only a terminal report can say
/// what reached disk. A lost terminal or failed poll drops the connection.
fn follow(
    ui: &mut impl Console,
    tree: &mut impl Connection,
    token: [u8; 16],
    mut answer: Answer,
) -> Flow<String> {
    let mut cancelling = false;
    let mut previous = String::new();
    // Bound each poll, not the number of files or duration of a copy.
    loop {
        let Answer::Progress { done, text } = answer else {
            return Err(BAD_MESSAGE.into());
        };
        if done {
            return Ok(text);
        }
        if text != previous || cancelling {
            let note = if cancelling {
                "Stopping safely..."
            } else {
                "Escape stops copying."
            };
            screen(ui, &text, note, Some(0))?;
            previous = text;
        }
        let stop = matches!(ui.byte(POLL)?, Some(3 | 4 | 27));
        let next = if stop && !cancelling {
            cancelling = true;
            Ask::Cancel { token }
        } else {
            Ask::Poll { token }
        };
        answer = ask(tree, &next, None)?;
    }
}

#[cfg(test)]
mod tests;
