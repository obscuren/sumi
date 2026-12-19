//! The actions of the recovery menu, in the contract's four groups ("Menu and confirmation").

/// A group of the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Storage,
    System,
    Advanced,
    Power,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Group::Storage => "Storage",
            Group::System => "System",
            Group::Advanced => "Advanced",
            Group::Power => "Power",
        }
    }
}

/// One action of the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Inspect health: the recorded evidence, no scan, no write.
    Inspect,
    /// Check for damage: the read-only scan of `kura check`; never repairs.
    Check,
    /// Repair what a check found.
    Repair,
    /// Browse the pool read-only under `/pool`.
    Browse,
    /// Recover files to another disk (export, 6K).
    Export,
    /// Start an earlier system once (trial, 6L).
    Trial,
    /// Rewind the pool (6L).
    Rewind,
    /// Reinstall Sumi from trusted media (6M).
    Reinstall,
    /// Create the first administrator of a fresh installation (6M).
    Provision,
    /// The recovery shell, with the same gates as the menu.
    Shell,
    /// Look for disks again and report device state.
    Rescan,
    /// Format a disk (6M).
    Format,
    /// Erase the disk and install Sumi (6M).
    EraseInstall,
    /// Diagnostic history kept by the boot module; never opens the pool.
    History,
    Restart,
    ShutDown,
}

/// What an action needs before it runs (contract, "Menu and confirmation"). Whether an action
/// writes is [`Action::writes`]; every action that writes needs `Affirm` or `Typed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Confirmation {
    /// No confirmation: the action runs when chosen.
    None,
    /// An explanation and an affirmative console confirmation.
    Affirm,
    /// A typed action and target identifier, such as `ERASE 7C42-A891`.
    Typed,
}

/// What anyone at the physical console can read, said before browsing (contract, "Entry and
/// trust"), as it is served today (KuraFS 6J-6): the console's programs run as root (uid 0,
/// the system account `init`'s children run as), and the rescue storage service applies each
/// file's owner and mode as for anyone else, with no special uid. So root's home folder
/// (`home/root`, root's own) and every file root owns or everyone may read can be read; other
/// people's home folders (each `0700`, its owner's) and their private files cannot, and
/// service storage is not served at all. The contract's passwordless read of every safely
/// readable volume, private files and service storage included, needs a narrow recovery-read
/// capability (never a gate on uid 0); this text changes with it.
pub const CONSOLE_ACCESS: &str = "Anyone at this console can read, without a password, what root (the system account) may read on the disk: root's home folder, root's own files and files open to everyone. Other people's home folders, their private files and service data cannot be read here yet.";

impl Action {
    /// Every action, in menu order: by group, then as the contract lists them.
    pub const ALL: [Action; 16] = [
        Action::Inspect,
        Action::Check,
        Action::Repair,
        Action::Browse,
        Action::Export,
        Action::Trial,
        Action::Rewind,
        Action::Reinstall,
        Action::Provision,
        Action::Shell,
        Action::Rescan,
        Action::Format,
        Action::EraseInstall,
        Action::History,
        Action::Restart,
        Action::ShutDown,
    ];

    pub fn group(self) -> Group {
        match self {
            Action::Inspect | Action::Check | Action::Repair | Action::Browse | Action::Export => {
                Group::Storage
            }
            Action::Trial | Action::Rewind | Action::Reinstall | Action::Provision => Group::System,
            Action::Shell
            | Action::Rescan
            | Action::Format
            | Action::EraseInstall
            | Action::History => Group::Advanced,
            Action::Restart | Action::ShutDown => Group::Power,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Action::Inspect => "Inspect health",
            Action::Check => "Check for damage",
            Action::Repair => "Repair damage",
            Action::Browse => "Browse files",
            Action::Export => "Recover files to another disk",
            Action::Trial => "Start an earlier system once",
            Action::Rewind => "Rewind the pool",
            Action::Reinstall => "Reinstall Sumi",
            Action::Provision => "Create the first administrator",
            Action::Shell => "Recovery shell",
            Action::Rescan => "Look for disks again",
            Action::Format => "Format a disk",
            Action::EraseInstall => "Erase and install",
            Action::History => "Diagnostic history",
            Action::Restart => "Restart",
            Action::ShutDown => "Shut down",
        }
    }

    /// The confirmation the action needs: typed exactly for rewind, format and erase (the
    /// actions with a typed verb), affirmative for the other actions that write, none otherwise.
    pub fn confirmation(self) -> Confirmation {
        if self.verb().is_some() {
            Confirmation::Typed
        } else if self.writes() {
            Confirmation::Affirm
        } else {
            Confirmation::None
        }
    }

    /// Whether the action writes anything: to the pool, the disk, a destination disk or the
    /// boot selection. The shell itself does not; its commands pass the same gates.
    pub fn writes(self) -> bool {
        matches!(
            self,
            Action::Repair
                | Action::Export
                | Action::Trial
                | Action::Rewind
                | Action::Reinstall
                | Action::Provision
                | Action::Format
                | Action::EraseInstall
        )
    }

    /// What the console says before the action runs: the physical console's access before
    /// browsing or the shell.
    pub fn notice(self) -> Option<&'static str> {
        match self {
            Action::Browse | Action::Shell => Some(CONSOLE_ACCESS),
            _ => None,
        }
    }

    /// The word typed to confirm: rewind, format and erase take a typed confirmation.
    pub(crate) fn verb(self) -> Option<&'static str> {
        match self {
            Action::Rewind => Some("REWIND"),
            Action::Format => Some("FORMAT"),
            Action::EraseInstall => Some("ERASE"),
            _ => None,
        }
    }
}
