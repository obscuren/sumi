//! Confirmation bound to a target (contract, "Menu and confirmation"). An action that writes
//! asks first: repair, restore (export), reinstall, a trial start and provisioning take an
//! explanation and an affirmative answer; format and erase take the action and the target's
//! identifier typed exactly, for example `ERASE 7C42-A891`; a rewind takes the code of the
//! engine's preview typed exactly, `REWIND XXXX-XXXX` ([`Confirm::rewind`], 6L-4 ruling 5).
//! Either kind is for one device, pool and media generation; a replug or a changed disk makes it
//! stale. Cancel is the default: an empty answer or Escape does nothing.

use alloc::format;
use alloc::string::String;

use crate::action::{Action, Confirmation};

/// What a confirmation is bound to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    /// The device's identity: the id its driver reports, not a partition-table GUID (a blank
    /// disk has none). The caller fills it; it must name the device, never be all zeros.
    pub device: [u8; 16],
    /// The pool's identity (its GUID), or `None` when no pool is known on the disk.
    pub pool: Option<[u8; 16]>,
    /// The media generation, which changes when the device is replugged or replaced.
    pub generation: u64,
}

const HEX: &[u8; 16] = b"0123456789ABCDEF";

fn hex(out: &mut String, bytes: &[u8]) {
    for b in bytes {
        out.push(HEX[usize::from(b >> 4)] as char);
        out.push(HEX[usize::from(b & 0xf)] as char);
    }
}

impl Target {
    /// What a destructive action destroys, as it is named on screen: the pool when there is
    /// one, else the disk itself.
    fn subject(&self) -> (&'static str, &[u8; 16]) {
        match &self.pool {
            Some(pool) => ("pool", pool),
            None => ("disk", &self.device),
        }
    }

    /// The short identifier typed in a confirmation: the first four bytes of the pool's id, or
    /// of the device's when there is no pool, in uppercase hexadecimal, as `7C42-A891`. Two
    /// targets can share it; the check compares the whole target, and [`Target::full_id`]
    /// tells them apart on screen.
    pub fn short_id(&self) -> String {
        let (_, id) = self.subject();
        let mut s = String::with_capacity(9);
        hex(&mut s, &id[..2]);
        s.push('-');
        hex(&mut s, &id[2..4]);
        s
    }

    /// The whole identity of what is named, as `pool 7C42A891-0000-…` or `disk 3B9E0C11-…`,
    /// to disambiguate a short-id collision.
    pub fn full_id(&self) -> String {
        let (kind, id) = self.subject();
        let mut s = String::with_capacity(41);
        s.push_str(kind);
        s.push(' ');
        for (i, part) in [0..4, 4..6, 6..8, 8..10, 10..16].into_iter().enumerate() {
            if i > 0 {
                s.push('-');
            }
            hex(&mut s, &id[part]);
        }
        s
    }
}

/// An answer to a confirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer<'a> {
    /// The line typed, without its line end. Enter on an empty line is `Typed("")`.
    Typed(&'a str),
    /// The affirmative answer of an affirm prompt (its "Yes" chosen). Never enough for a typed
    /// confirmation.
    Yes,
    Escape,
}

/// Why a confirmation did not confirm. Nothing ran in any case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Escape.
    Cancelled,
    /// An empty answer: the default, cancel.
    Empty,
    /// The target changed since the prompt was shown: another device, pool or generation.
    Stale,
    /// The right words in the wrong case.
    Case,
    /// Anything else.
    Wrong,
}

impl Refusal {
    /// A short plain explanation for the console.
    pub fn explain(self) -> &'static str {
        match self {
            Refusal::Cancelled | Refusal::Empty => "Cancelled. Nothing was changed.",
            Refusal::Stale => {
                "The disk changed since this was shown. Nothing was changed. Look again first."
            }
            Refusal::Case => "Type it exactly as shown, in capitals. Nothing was changed.",
            Refusal::Wrong => "That does not match. Nothing was changed.",
        }
    }
}

/// A confirmation of one action on one target, waiting for its answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirm {
    action: Action,
    target: Target,
    /// What must be typed, for a typed confirmation.
    phrase: Option<String>,
}

impl Confirm {
    /// The confirmation of `action` on `target`, or `None` when `action` needs no confirmation
    /// ([`Confirmation::None`]) or requires a separate preview. Rewind
    /// gets its code from [`Confirm::rewind`]. Blank installation binds
    /// a launch serial instead of a GPT device or pool identifier.
    pub fn new(action: Action, target: &Target) -> Option<Confirm> {
        let phrase = match action.confirmation() {
            Confirmation::None => return None,
            Confirmation::Affirm => None,
            Confirmation::Typed if matches!(action, Action::Rewind | Action::InstallBlank) => {
                return None;
            }
            Confirmation::Typed => Some(format!("{} {}", action.verb()?, target.short_id())),
        };
        Some(Confirm {
            action,
            target: *target,
            phrase,
        })
    }

    /// The rewind's confirmation on `target`, typed as `phrase`, the code of the engine's
    /// preview (`sumi_kurafs::RewindToken::confirmation`, 6L-4 ruling 5): `REWIND` and four
    /// bytes in uppercase hexadecimal, `REWIND 1A2B-3C4D`. The code names that preview (pool,
    /// installation record, newest root and target), so a changed pool gives another. `None`
    /// without a pool on `target` or for any other `phrase`: this model never makes the code
    /// up, and the engine still compares its whole binding after the phrase matches.
    pub fn rewind(target: &Target, phrase: &str) -> Option<Confirm> {
        target.pool?;
        Self::is_rewind_phrase(phrase).then(|| Confirm {
            action: Action::Rewind,
            target: *target,
            phrase: Some(phrase.into()),
        })
    }

    /// Validate the shape of the phrase before showing it. The recovery
    /// menu has a ticket only. Storage retains the actual [`Target`] and
    /// checks both that binding and the typed bytes under exclusion.
    pub fn is_rewind_phrase(phrase: &str) -> bool {
        let Some(code) = phrase.strip_prefix("REWIND ").map(str::as_bytes) else {
            return false;
        };
        let hex = |b: &u8| b.is_ascii_digit() || (b'A'..=b'F').contains(b);
        code.len() == 9 && code[4] == b'-' && code[..4].iter().chain(&code[5..]).all(hex)
    }

    pub fn action(&self) -> Action {
        self.action
    }

    /// [`Confirmation::Affirm`] or [`Confirmation::Typed`].
    pub fn kind(&self) -> Confirmation {
        self.action.confirmation()
    }

    pub fn target(&self) -> &Target {
        &self.target
    }

    /// What must be typed, exactly, for a typed confirmation; `None` for an affirm prompt.
    pub fn phrase(&self) -> Option<&str> {
        self.phrase.as_deref()
    }

    /// The confirmed action, or why not. `current` is the target as it is now, revalidated by
    /// the caller just before asking; any difference from the shown target refuses. An affirm
    /// prompt takes only [`Answer::Yes`]. A typed confirmation takes only the line equal to the
    /// phrase: no other case, no extra spaces, and never a plain yes.
    pub fn check(&self, answer: Answer<'_>, current: &Target) -> Result<Action, Refusal> {
        match answer {
            Answer::Escape => return Err(Refusal::Cancelled),
            Answer::Typed("") => return Err(Refusal::Empty),
            _ => {}
        }
        if *current != self.target {
            return Err(Refusal::Stale);
        }
        match (&self.phrase, answer) {
            (None, Answer::Yes) => Ok(self.action),
            (Some(phrase), Answer::Typed(typed)) if typed == phrase => Ok(self.action),
            (Some(phrase), Answer::Typed(typed)) if typed.eq_ignore_ascii_case(phrase) => {
                Err(Refusal::Case)
            }
            _ => Err(Refusal::Wrong),
        }
    }
}

#[cfg(test)]
mod tests;
