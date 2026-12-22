//! MANAGE and VERSIONS replies. A page carries one row. Stage 6 rows
//! carry a version byte, appear only on MANAGE and never paginate.
use super::{
    BAD_MESSAGE, Body, Header, Id, MAINTENANCE_VERSION, MANAGE, OK, Reader, Status, String,
    VERSIONS, Vec, Writer, codec, id, system,
};

/// One redacted, single-line maintenance reply fits the management buffer.
pub const REPORT_MAX: usize = 900;

tags!(
    /// Design Q3 pool state, public and redacted. Coverage, scrub age,
    /// active work and findings are administrator details and never
    /// appear here.
    PoolState {
        /// No known outstanding fault. Says nothing about coverage.
        Healthy = 1,
        /// Localized faults. Independent service continues.
        Degraded = 2,
        /// A trustworthy view exists but mutation is unsafe.
        ReadOnly = 3,
        /// No safe view, or maintenance forbids selection.
        Stopped = 4,
        /// No usable device.
        Unavailable = 5,
    }
);
impl PoolState {
    /// The state word shown to users.
    pub fn word(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Degraded => "degraded",
            Self::ReadOnly => "read-only",
            Self::Stopped => "stopped",
            Self::Unavailable => "unavailable",
        }
    }
    /// New writes are refused in this state, so the read-only warning
    /// must be set beside it.
    pub fn refuses_writes(self) -> bool {
        matches!(self, Self::ReadOnly | Self::Stopped | Self::Unavailable)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Row {
    End,
    Volume {
        name: String,
        uuid: Id,
        logical: u64,
        live: u64,
        history: u64,
        automatic: u64,
        charged: u64,
        limit: u64,
        warning: u64,
        reserve: u64,
        jobs: u64,
        total: u64,
        free: u64,
        pending: u64,
        system: u64,
    },
    Point {
        name: String,
        guid: Id,
        number: u64,
        kind: u8,
        cut: u64,
        holds: u32,
        unique: u64,
        removed: bool,
        trace: String,
    },
    Applied {
        id: Id,
        commit: u64,
    },
    Version {
        name: String,
        guid: Id,
        number: u64,
        identity: Id,
        size: u64,
        mtime: u64,
        ctime: u64,
    },
    /// A summary without private paths. Public recovery checks additionally
    /// omit the revision and all counts, identities and details. Only an
    /// ongoing check returns a nonzero poll token. The token grants no
    /// authority, and a check left unpolled expires.
    Report {
        poll: u64,
        text: String,
    },
    /// The public reply to `Op::Health`: the pool state word and the
    /// system-wide read-only warning. No volume, path, file, owner or
    /// count. `read_only` means new writes are refused. It is required
    /// for read-only, stopped and unavailable pools. The page revision
    /// and next cursor are zero, as in the request.
    Health {
        state: PoolState,
        read_only: bool,
    },
    /// The answer to every `kura system` operation (6L-3): the sealed
    /// systems after it, the default and the trial first, at most
    /// `SYSTEMS_MAX`, and how many more there are (`kura::system`). Never
    /// paginates.
    Systems {
        systems: Vec<system::SystemRow>,
        more: u32,
    },
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Page {
    pub revision: u64,
    pub next: u64,
    pub row: Row,
}
fn validate_report(next: u64, text: &str) -> Result<(), Status> {
    if next != 0
        || text.len() > REPORT_MAX
        || text.trim().is_empty()
        || !text.bytes().all(|b| (b' '..=b'~').contains(&b))
    {
        return Err(BAD_MESSAGE);
    }
    Ok(())
}
fn validate_health(
    revision: u64,
    next: u64,
    state: PoolState,
    read_only: bool,
) -> Result<(), Status> {
    if revision != 0 || next != 0 || state.refuses_writes() && !read_only {
        return Err(BAD_MESSAGE);
    }
    Ok(())
}
impl<'a> Body<'a> for Page {
    const ORDINAL: u32 = MANAGE;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u64(self.revision)?;
        w.u64(self.next)?;
        match &self.row {
            Row::End => w.u8(0),
            Row::Volume {
                name,
                uuid,
                logical,
                live,
                history,
                automatic,
                charged,
                limit,
                warning,
                reserve,
                jobs,
                total,
                free,
                pending,
                system,
            } => {
                w.u8(1)?;
                w.str8(name, 64)?;
                w.bytes(uuid)?;
                for n in [
                    logical, live, history, automatic, charged, limit, warning, reserve, jobs,
                    total, free, pending, system,
                ] {
                    w.u64(*n)?;
                }
                Ok(())
            }
            Row::Point {
                name,
                guid,
                number,
                kind,
                cut,
                holds,
                unique,
                removed,
                trace,
            } => {
                w.u8(2)?;
                w.str8(name, 128)?;
                w.bytes(guid)?;
                w.u64(*number)?;
                w.u8(*kind)?;
                w.u64(*cut)?;
                w.u32(*holds)?;
                w.u64(*unique)?;
                w.bool(*removed)?;
                w.str8(trace, 160)
            }
            Row::Applied { id, commit } => {
                w.u8(3)?;
                w.bytes(id)?;
                w.u64(*commit)
            }
            Row::Version {
                name,
                guid,
                number,
                identity,
                size,
                mtime,
                ctime,
            } => {
                w.u8(4)?;
                w.str8(name, 128)?;
                w.bytes(guid)?;
                w.u64(*number)?;
                w.bytes(identity)?;
                w.u64(*size)?;
                w.u64(*mtime)?;
                w.u64(*ctime)
            }
            Row::Report { poll, text } => {
                validate_report(self.next, text)?;
                w.u8(5)?;
                w.u8(MAINTENANCE_VERSION)?;
                w.u64(*poll)?;
                w.str16(text, REPORT_MAX)
            }
            Row::Health { state, read_only } => {
                validate_health(self.revision, self.next, *state, *read_only)?;
                w.u8(6)?;
                w.u8(MAINTENANCE_VERSION)?;
                w.u8(*state as u8)?;
                w.bool(*read_only)
            }
            Row::Systems { systems, more } => {
                if self.next != 0 {
                    return Err(BAD_MESSAGE);
                }
                w.u8(7)?;
                w.u8(MAINTENANCE_VERSION)?;
                system::write(w, systems, *more)
            }
        }
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        if h.status != OK {
            return Err(BAD_MESSAGE);
        }
        let revision = r.u64()?;
        let next = r.u64()?;
        let tag = r.u8()?;
        // Stage 6 rows are MANAGE replies only and carry a version.
        if tag >= 5 && (h.ordinal != MANAGE || r.u8()? != MAINTENANCE_VERSION) {
            return Err(BAD_MESSAGE);
        }
        let row = match tag {
            0 => Row::End,
            1 => Row::Volume {
                name: r.str8(64)?.into(),
                uuid: id(r)?,
                logical: r.u64()?,
                live: r.u64()?,
                history: r.u64()?,
                automatic: r.u64()?,
                charged: r.u64()?,
                limit: r.u64()?,
                warning: r.u64()?,
                reserve: r.u64()?,
                jobs: r.u64()?,
                total: r.u64()?,
                free: r.u64()?,
                pending: r.u64()?,
                system: r.u64()?,
            },
            2 => Row::Point {
                name: r.str8(128)?.into(),
                guid: id(r)?,
                number: r.u64()?,
                kind: r.u8()?,
                cut: r.u64()?,
                holds: r.u32()?,
                unique: r.u64()?,
                removed: r.bool()?,
                trace: r.str8(160)?.into(),
            },
            3 => Row::Applied {
                id: id(r)?,
                commit: r.u64()?,
            },
            4 => Row::Version {
                name: r.str8(128)?.into(),
                guid: id(r)?,
                number: r.u64()?,
                identity: id(r)?,
                size: r.u64()?,
                mtime: r.u64()?,
                ctime: r.u64()?,
            },
            5 => {
                let poll = r.u64()?;
                let text = r.str16(REPORT_MAX)?;
                validate_report(next, text)?;
                Row::Report {
                    poll,
                    text: text.into(),
                }
            }
            6 => {
                let state = PoolState::get(r)?;
                let read_only = r.bool()?;
                validate_health(revision, next, state, read_only)?;
                Row::Health { state, read_only }
            }
            7 => {
                if next != 0 {
                    return Err(BAD_MESSAGE);
                }
                let (systems, more) = system::read(r)?;
                Row::Systems { systems, more }
            }
            _ => return Err(BAD_MESSAGE),
        };
        Ok(Self {
            revision,
            next,
            row,
        })
    }
}
codec!(Page);
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VersionPage(pub Page);
impl<'a> Body<'a> for VersionPage {
    const ORDINAL: u32 = VERSIONS;
    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if matches!(
            self.0.row,
            Row::Report { .. } | Row::Health { .. } | Row::Systems { .. }
        ) {
            return Err(BAD_MESSAGE);
        }
        self.0.write(w)
    }
    fn read(h: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Self(Page::read(h, r)?))
    }
}
codec!(VersionPage);
