//! `kura system` (KuraFS stage 6L-3): the sealed systems a pool keeps and
//! the one-shot trial, under `kura.maintenance`. Owner ruling Q12 covers
//! keep; list, try and discard are 6L-3's own rulings, not yet seen by the
//! owner (ruling 13 in the plan's "Rulings the owner has not yet seen
//! (6L-3)"). Four
//! operations ([`Op::Systems`](super::Op::Systems), `SystemTry`, `SystemKeep`,
//! `SystemDiscard`) each take one privd approval for the exact request, and
//! each answers one [`Row::Systems`](super::Row::Systems): the systems as they
//! stand after it, at most [`SYSTEMS_MAX`] of them, with the count of the
//! rest. The three changes write only the installation record, which is no
//! commit, so their page's revision is the revision they were approved at.
//!
//! The row is strict: at most one default and one trial, never the same
//! system; distinct nonzero uuids; a name only of volume components, or
//! empty (a pointer the record keeps that names no live volume, or a volume
//! whose name the row cannot carry, [`row_carries`]: the pool allows `.` and
//! `..` components, a request does not); a count of the rest only when the
//! row is full. A flag byte other than those defined is
//! [`BAD_MESSAGE`](super::BAD_MESSAGE).
use super::{BAD_MESSAGE, Id, Reader, Status, String, Vec, Writer, component, id};

/// The most systems one answer lists. The default and the trial come first.
pub const SYSTEMS_MAX: usize = 8;
/// The longest volume name a row carries, as a request's volume.
const NAME_MAX: usize = 64;

/// How the record names a system as its trial.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SystemTrial {
    None,
    /// Armed for the next start.
    Armed,
    /// Consumed by a start: it can be kept or discarded.
    Consumed,
}

/// One system: its volume name, uuid and what the record says of it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SystemRow {
    /// The live volume's name; empty when the record's pointer names no
    /// live volume, or when [`row_carries`] refuses the name.
    pub name: String,
    pub uuid: Id,
    /// The record's default system.
    pub default: bool,
    pub trial: SystemTrial,
    /// One committed, attached sealed volume: it can be served or tried.
    pub usable: bool,
}

const DEFAULT: u8 = 1;
const ARMED: u8 = 2;
const CONSUMED: u8 = 4;
const USABLE: u8 = 8;

/// Whether a row carries the volume name `name`: at most 64 bytes of
/// request components (no `.` or `..`). A sender sends any other name empty,
/// so a list never fails on a name the pool allows.
pub fn row_carries(name: &str) -> bool {
    name.len() <= NAME_MAX && name.split('/').all(component)
}

/// The name `kura system try` takes: the first system, `sys`, or a staged
/// one, `system/` and 32 lowercase hex digits of its uuid (K-L2, "Names").
pub fn system_name(name: &str) -> bool {
    name == "sys"
        || name.strip_prefix("system/").is_some_and(|hex| {
            hex.len() == 32 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
}

fn valid(systems: &[SystemRow], more: u32) -> Result<(), Status> {
    let selected = |f: fn(&SystemRow) -> bool| systems.iter().filter(|s| f(s)).count();
    if systems.len() > SYSTEMS_MAX
        || more != 0 && systems.len() != SYSTEMS_MAX
        || selected(|s| s.default) > 1
        || selected(|s| s.trial != SystemTrial::None) > 1
    {
        return Err(BAD_MESSAGE);
    }
    for (i, s) in systems.iter().enumerate() {
        if s.uuid == [0; 16]
            || s.default && s.trial != SystemTrial::None
            || !s.name.is_empty() && !row_carries(&s.name)
            || systems[..i].iter().any(|t| t.uuid == s.uuid)
        {
            return Err(BAD_MESSAGE);
        }
    }
    Ok(())
}

pub(super) fn write(w: &mut Writer<'_>, systems: &[SystemRow], more: u32) -> Result<(), Status> {
    valid(systems, more)?;
    w.u8(u8::try_from(systems.len()).map_err(|_| BAD_MESSAGE)?)?;
    w.u32(more)?;
    for s in systems {
        w.str8(&s.name, NAME_MAX)?;
        w.bytes(&s.uuid)?;
        let trial = match s.trial {
            SystemTrial::None => 0,
            SystemTrial::Armed => ARMED,
            SystemTrial::Consumed => CONSUMED,
        };
        let default = if s.default { DEFAULT } else { 0 };
        let usable = if s.usable { USABLE } else { 0 };
        w.u8(default | trial | usable)?;
    }
    Ok(())
}

pub(super) fn read(r: &mut Reader<'_>) -> Result<(Vec<SystemRow>, u32), Status> {
    let count = usize::from(r.u8()?);
    let more = r.u32()?;
    if count > SYSTEMS_MAX {
        return Err(BAD_MESSAGE);
    }
    let mut systems = Vec::with_capacity(count);
    for _ in 0..count {
        let name = r.str8(NAME_MAX)?.into();
        let uuid = id(r)?;
        let flags = r.u8()?;
        let trial = match flags & (ARMED | CONSUMED) {
            0 => SystemTrial::None,
            ARMED => SystemTrial::Armed,
            CONSUMED => SystemTrial::Consumed,
            _ => return Err(BAD_MESSAGE),
        };
        if flags & !(DEFAULT | ARMED | CONSUMED | USABLE) != 0 {
            return Err(BAD_MESSAGE);
        }
        systems.push(SystemRow {
            name,
            uuid,
            default: flags & DEFAULT != 0,
            trial,
            usable: flags & USABLE != 0,
        });
    }
    valid(&systems, more)?;
    Ok((systems, more))
}
