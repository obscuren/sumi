//! `kura system` (KuraFS stage 6L-3): `list` the sealed systems, `try
//! SYSTEM` to arm it for the next start that consumes trials (the next
//! boot's first writable `kurafsd` start, 6L-2b), `keep` the trial that
//! start consumed as the default, or
//! `discard` an armed or started trial. Owner ruling Q12 covers `keep`;
//! `list`, `try` and `discard` are 6L-3's own rulings, not yet seen by the
//! owner (ruling 13 in the plan's "Rulings the owner has not yet seen
//! (6L-3)"). Each
//! takes one privd approval under `kura.maintenance` for the exact request
//! (`maintenance::run`), and each ends with the systems as they now stand.
//! Nothing detects that a trial started well: keeping it is the operator's
//! explicit choice. Only a system made for this one can be tried or kept
//! (KuraFS 6L-3b, owner ruling 2026-12-19): the list says why any other
//! system is refused, and a refused `try` or `keep` says to look there. A
//! system whose manifest cannot be read is damaged, not made for another
//! system (`DAMAGED`, clean-up wave A): the list and the refusal say that a
//! repair may clear it.
use sumi_proto::kura::{Op, Request, system_name};

/// A system as the command line names it: `sys`, `system/HEX`, or a staged
/// system's uuid alone (32 hex digits, either case, read as
/// `system/<lowercase hex>`).
fn system(word: &str) -> Option<String> {
    let name = if word.len() == 32 && word.bytes().all(|b| b.is_ascii_hexdigit()) {
        format!("system/{}", word.to_ascii_lowercase())
    } else {
        word.to_string()
    };
    system_name(&name).then_some(name)
}

/// `system list`, `system try SYSTEM`, `system keep`, `system discard`.
pub(super) fn parse(args: &[String]) -> Option<Request> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let (op, volume) = match words.as_slice() {
        ["list"] => (Op::Systems, String::new()),
        ["try", name] => (Op::SystemTry, system(name)?),
        ["keep"] => (Op::SystemKeep, String::new()),
        ["discard"] => (Op::SystemDiscard, String::new()),
        _ => return None,
    };
    let mut q = Request::new(op);
    q.volume = volume;
    // The wire grammar now; the revision and nonce are bound when it runs.
    let placeholder = u64::from(op.changes());
    Request {
        revision: placeholder,
        nonce: placeholder,
        ..q.clone()
    }
    .validate()
    .ok()?;
    Some(q)
}

#[cfg(any(test, target_os = "sumi"))]
use sumi_proto::{
    BUSY, DAMAGED, EXISTS, INCOMPATIBLE, NOT_EMPTY, NOT_FOUND, UNSUPPORTED, from_error,
    kura::{SystemCheck, SystemRow, SystemTrial},
};

/// Why the compatibility check refuses a system, for the list (6L-3b), or
/// `None` when it does not. An unreadable manifest is damage, which
/// [`lines`] words apart from a system made for another.
#[cfg(any(test, target_os = "sumi"))]
fn refused_because(check: SystemCheck) -> Option<&'static str> {
    Some(match check {
        SystemCheck::NotChecked | SystemCheck::Compatible => return None,
        SystemCheck::NoManifest => "it has no system manifest (sealed before KuraFS 6L-3b)",
        SystemCheck::Unreadable => {
            "its system manifest cannot be read, a sign of damage that a repair may clear"
        }
        SystemCheck::Malformed => "its system manifest is not one this system understands",
        SystemCheck::Arch => "it was built for another architecture",
        SystemCheck::Format => "it was built for another pool format",
        SystemCheck::UnknownFeatures => "it uses pool features this system cannot read",
        SystemCheck::Data => "the stored accounts or service data may be incompatible",
        SystemCheck::MissingFeatures => "it cannot read features this pool carries",
    })
}

/// One line per system, then how many were not shown.
#[cfg(any(test, target_os = "sumi"))]
pub(super) fn lines(systems: &[SystemRow], more: u32) -> Vec<String> {
    if systems.is_empty() {
        return vec!["No sealed systems.".into()];
    }
    let mut out: Vec<String> = systems
        .iter()
        .map(|s| {
            let mut what: Vec<String> = Vec::new();
            if s.default {
                what.push("default".into());
            }
            let refused = refused_because(s.check);
            match s.trial {
                SystemTrial::None => {}
                SystemTrial::Armed => {
                    what.push("trial, armed for the next start that consumes trials".into())
                }
                SystemTrial::Consumed if refused.is_some() => {
                    what.push("trial, started: discard it".into())
                }
                SystemTrial::Consumed => what.push("trial, started: keep or discard it".into()),
            }
            if !s.usable {
                what.push("not usable".into());
            }
            if what.is_empty() {
                what.push("retained".into());
            }
            if let Some(why) = refused {
                // A started trial can no longer be tried, only kept or discarded.
                let cannot = if s.trial == SystemTrial::Consumed {
                    "cannot be kept"
                } else {
                    "cannot be tried"
                };
                let what_it_is = if s.check == SystemCheck::Unreadable {
                    "damaged"
                } else {
                    "not made for this system"
                };
                what.push(format!("{what_it_is}, {cannot}: {why}"));
            }
            // An empty name is a pointer of the record that names no live volume, or a
            // volume whose name the row cannot carry (6L-3 ruling 12). Only the default and
            // the trial are pointers, and a usable row has a volume, so any other empty name
            // is one not shown; for an unusable pointer the row cannot tell the two apart.
            let pointer = s.default || s.trial != SystemTrial::None;
            let name = match (s.name.is_empty(), s.usable || !pointer) {
                (false, _) => &s.name,
                (true, true) => "(name not shown)",
                (true, false) => "(no volume, or name not shown)",
            };
            format!(
                "{name:<39}  {:032x}  {}",
                u128::from_be_bytes(s.uuid),
                what.join("; ")
            )
        })
        .collect();
    if more != 0 {
        out.push(format!("and {more} more not shown"));
    }
    out
}

/// The line for a completed change.
#[cfg(any(test, target_os = "sumi"))]
pub(super) fn done(q: &Request) -> String {
    match q.op {
        Op::SystemTry => format!(
            "Done: {} is armed to start once, at the next boot; the default stays. After that boot, run kura system keep to make it the default, or kura system discard.",
            q.volume
        ),
        Op::SystemKeep => "Done: the started trial is now the default system.".into(),
        _ => "Done: the trial is discarded; the default system stays.".into(),
    }
}

/// A plain line for a refused `kura system` request, if the status alone
/// would not say it. `after_box`: the approval was shown.
#[cfg(any(test, target_os = "sumi"))]
pub(super) fn explain(q: &Request, status: sumi_proto::Status, after_box: bool) -> Option<String> {
    let name = &q.volume;
    Some(match (q.op, status) {
        (_, BUSY) if after_box && q.op.changes() => {
            "The systems changed after the approval, so nothing was changed. Run kura system list and try again.".into()
        }
        (_, UNSUPPORTED) => {
            "The pool keeps no installation record or names no default system, so no trial can be chosen on it; only a recreated pool has both.".into()
        }
        (Op::SystemTry, NOT_FOUND) => {
            format!("There is no system {name}. kura system list shows them.")
        }
        (Op::SystemTry, EXISTS) => format!("{name} is already the default system."),
        (Op::SystemTry, NOT_EMPTY) => {
            "A trial is already armed for the next start. Run kura system discard first.".into()
        }
        (Op::SystemTry, DAMAGED) => format!(
            "{name} cannot be tried: it is not one committed, attached sealed volume, or its system manifest cannot be read (kura system list says which). A repair may clear damage."
        ),
        (Op::SystemTry, INCOMPATIBLE) => format!(
            "{name} was not made for this system, so it cannot be tried. kura system list says why."
        ),
        (Op::SystemKeep, NOT_FOUND) => {
            "There is no started trial to keep: a trial is kept after the start that tried it. An armed trial can be dropped with kura system discard.".into()
        }
        (Op::SystemKeep, DAMAGED) => {
            "The started trial cannot become the default: it is not one committed, attached sealed volume, or its system manifest cannot be read (kura system list says which). kura system discard drops it.".into()
        }
        (Op::SystemKeep, INCOMPATIBLE) => {
            "The started trial was not made for this system, so it cannot become the default. kura system list says why; kura system discard drops it.".into()
        }
        (Op::SystemDiscard, NOT_FOUND) => "There is no trial to discard.".into(),
        (_, s) if s == from_error(sumi_abi::Error::AccessDenied) => {
            "Not allowed: this needs an administrator's approval (kura.maintenance), and it was not given, or the pool is read-only.".into()
        }
        _ => return None,
    })
}

#[cfg(test)]
#[path = "system/tests.rs"]
mod tests;
