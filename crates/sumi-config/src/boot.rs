//! Select a first stage from the trusted boot module (KuraFS 7B, D21).
//!
//! The recovery request replaces the ordinary first-stage file. A missing
//! request on a damaged recovery image therefore leaves no ordinary graph
//! to run. An old `init` that knows only `services.conf` also starts nothing.
//! Never read this choice from the installed system or a service request.

use super::{Config, DISK_HOLDER, RESCUE_LOGIN, Rescue, parse, rescue_stage};
use alloc::{format, string::String};

/// How the boot module asks `init` to enter the system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    /// Ask about Shift when supported, then follow the ordinary boot decision.
    Ordinary,
    /// Start recovery before any normal storage service or keyboard query.
    ExplicitRecovery,
}

/// A checked first stage and its optional replacement services. For explicit
/// recovery the replacement stage is mandatory and the first stage has
/// already been stripped of the nodes it replaces, including the writer.
pub struct Boot<'a> {
    /// Which first-stage name the image supplied.
    pub entry: Entry,
    /// The nodes available to the first-stage supervisor.
    pub first: Config,
    /// The original first-stage text for validating an ordinary second stage.
    pub text: &'a str,
    /// Replacement services checked against the first stage.
    pub rescue: Option<Config>,
}

/// Check the files from [`super::BOOT_CONFIG`], [`super::RECOVERY_CONFIG`] and
/// [`super::RESCUE_CONFIG`] before starting any configured child. Pass `None`
/// only for a missing entry. Presence alone makes the two first stages
/// mutually exclusive, even if one of them does not parse.
///
/// On ordinary images an absent rescue configuration is allowed (test
/// images), and an invalid one is logged via `warn` as before. On an explicit
/// launch any of those errors must stop startup, including a partial rescue
/// graph that would leave the operator without a console.
pub fn load<'a>(
    normal: Option<&'a [u8]>,
    recovery: Option<&'a [u8]>,
    rescue: Option<&[u8]>,
    warn: impl FnOnce(&str),
) -> Result<Boot<'a>, String> {
    let (entry, name, bytes) = match (normal, recovery) {
        (Some(_), Some(_)) => return Err("both services.conf and recovery-v1.conf present".into()),
        (None, None) => return Err("services.conf: missing".into()),
        (Some(bytes), None) => (Entry::Ordinary, "services.conf", bytes),
        (None, Some(bytes)) => (Entry::ExplicitRecovery, "recovery-v1.conf", bytes),
    };
    let text = core::str::from_utf8(bytes).map_err(|_| format!("{name}: not UTF-8"))?;
    let mut first = parse(text).map_err(|e| format!("{name}:{e}"))?;
    first.check("/").map_err(|e| format!("{name}:{e}"))?;
    let checked = rescue.map(|data| {
        let stage = core::str::from_utf8(data).map_err(|_| "rescue.conf: not UTF-8")?;
        rescue_stage(text, stage).map_err(|e| format!("rescue.conf:{e}"))
    });
    let rescue = match (entry, checked) {
        (Entry::ExplicitRecovery, None) => return Err("rescue.conf: missing".into()),
        (Entry::ExplicitRecovery, Some(stage)) => {
            let stage = stage?;
            require_console(&stage)?;
            // Drop every replacement before building the supervisor's restart
            // lists. Even an accidental start of the held group now has no writer.
            first.nodes.retain(|node| !stage.held(&node.name));
            Some(stage.rescue)
        }
        (Entry::Ordinary, Some(Ok(stage))) => Some(stage.rescue),
        (Entry::Ordinary, Some(Err(error))) => {
            warn(&error);
            None
        }
        (Entry::Ordinary, None) => None,
    };
    Ok(Boot {
        entry,
        first,
        text,
        rescue,
    })
}

/// The general stage checker also admits storage-only test graphs. The
/// explicit profile must run the checked rescue argument on the real storage
/// program, and bring all the parts of the independent console. Bind each
/// role to its boot program so a misnamed section cannot divert its handles.
fn require_console(stage: &Rescue) -> Result<(), String> {
    for (name, program) in [
        (DISK_HOLDER, "/boot/bin/kurafsd"),
        ("ramfsd", "/boot/bin/ramfsd"),
        (RESCUE_LOGIN, "/boot/bin/rescued"),
        ("console1", "/boot/bin/consoled"),
    ] {
        let expected = stage
            .rescue
            .nodes
            .iter()
            .any(|node| node.name == name && node.program.as_deref() == Some(program));
        if !expected {
            return Err(format!("rescue.conf: expected {name} running {program}"));
        }
    }
    Ok(())
}
