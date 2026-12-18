//! Management operations and their approval actions. Tags are wire
//! values: append new operations, never renumber old ones.
use super::{BAD_MESSAGE, Status};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Op {
    Usage,
    Volumes,
    Points,
    Info,
    Save,
    Drop,
    Quota,
    Create,
    Limit,
    Reserve,
    Remove,
    Clean,
    Trim,
    Purge,
    /// Administrator pool summary after approval, as a `Row::Report`.
    /// Ordinary users read the redacted pool state with `Health`. File
    /// evidence uses the open file's INTEGRITY request instead. Named so
    /// that `use Op::*` cannot shadow `Status`. Its verb stays `status`.
    PoolStatus,
    /// Start a read-only check with value zero, then poll with the
    /// returned token as the value. The check advances only while its
    /// client stays attached and keeps polling. An abandoned check
    /// expires. A check never repairs.
    Check,
    /// Apply a `Control` to the pool scrub.
    Scrub,
    /// Change the named volume's future copy count to one or two.
    /// Service volumes are refused.
    Copies,
    /// Apply a `Control` to the named volume's conversion. Service
    /// volumes are refused.
    Protect,
    /// Read the named volume's coverage and conversion preview. Service
    /// volumes are refused.
    Protection,
    /// Public, redacted pool state as a `Row::Health`, on any stamped
    /// personal connection. Never prepared or approved by privd.
    Health,
}
impl Op {
    /// Approved Stage 6 pool maintenance under `kura.maintenance`.
    pub fn maintenance(self) -> bool {
        matches!(
            self,
            Self::PoolStatus
                | Self::Check
                | Self::Scrub
                | Self::Copies
                | Self::Protect
                | Self::Protection
        )
    }
    /// Answered without approval and never a privd target.
    pub fn public(self) -> bool {
        self == Self::Health
    }
    /// Stage 6 operations carry a version byte after the tag.
    pub(super) fn versioned(self) -> bool {
        self.maintenance() || self.public()
    }
    pub fn action(self) -> &'static str {
        if self.maintenance() {
            return "kura.maintenance";
        }
        match self {
            Self::Usage | Self::Volumes => "kura.usage",
            Self::Save | Self::Drop | Self::Points | Self::Info => "kura.snap",
            Self::Quota => "kura.quota",
            Self::Clean | Self::Trim => "kura.clean",
            Self::Purge => "kura.purge",
            // No privd action exists. `from_target` and `Prepare` refuse it.
            Self::Health => "kura.health",
            _ => "kura.volume",
        }
    }
    pub fn changes(self) -> bool {
        !matches!(
            self,
            Self::Usage
                | Self::Volumes
                | Self::Points
                | Self::Info
                | Self::PoolStatus
                | Self::Check
                | Self::Protection
                | Self::Health
        )
    }
    pub(super) fn verb(self) -> &'static str {
        match self {
            Self::Usage => "usage",
            Self::Volumes => "volumes",
            Self::Points => "list",
            Self::Info => "info",
            Self::Save => "save",
            Self::Drop => "drop",
            Self::Quota => "quota",
            Self::Create => "create",
            Self::Limit => "limit",
            Self::Reserve => "reserve",
            Self::Remove => "remove",
            Self::Clean => "clean",
            Self::Trim => "trim",
            Self::Purge => "purge",
            Self::PoolStatus => "status",
            Self::Check => "check",
            Self::Scrub => "scrub",
            Self::Copies => "copies",
            Self::Protect => "protect",
            Self::Protection => "protection",
            Self::Health => "health",
        }
    }
}
pub(super) const OPS: [Op; 21] = [
    Op::Usage,
    Op::Volumes,
    Op::Points,
    Op::Info,
    Op::Save,
    Op::Drop,
    Op::Quota,
    Op::Create,
    Op::Limit,
    Op::Reserve,
    Op::Remove,
    Op::Clean,
    Op::Trim,
    Op::Purge,
    Op::PoolStatus,
    Op::Check,
    Op::Scrub,
    Op::Copies,
    Op::Protect,
    Op::Protection,
    Op::Health,
];

/// Value of a scrub or protection conversion request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u64)]
pub enum Control {
    Start = 1,
    Pause = 2,
    Resume = 3,
    Cancel = 4,
}
impl Control {
    pub(super) fn verb(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Cancel => "cancel",
        }
    }
}
impl TryFrom<u64> for Control {
    type Error = Status;
    fn try_from(value: u64) -> Result<Self, Status> {
        match value {
            1 => Ok(Self::Start),
            2 => Ok(Self::Pause),
            3 => Ok(Self::Resume),
            4 => Ok(Self::Cancel),
            _ => Err(BAD_MESSAGE),
        }
    }
}
