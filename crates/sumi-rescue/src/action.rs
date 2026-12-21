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
    /// Ask for the recorded evidence with a current administrator's password.
    Inspect,
    /// Run the public read-only scan. Only progress and a verdict are public.
    Check,
    /// Repair what a check found.
    Repair,
    /// Browse the pool read-only under `/pool`.
    Browse,
    /// Recover files to another disk (export, 6K).
    Export,
    /// Review keeping or discarding a trial that is already on disk.
    Trial,
    /// Review a retained root. Rewinding also requires typed confirmation.
    Rewind,
    /// Stage a separate one-shot trial from trusted media, preserving user data.
    Reinstall,
    /// Create the first administrator of a fresh installation (6M).
    Provision,
    /// The recovery shell, with the same gates as the menu.
    Shell,
    /// Look for disks again and report device state.
    Rescan,
    /// Ask storage to verify a new whole disk and the matching medium.
    InstallBlank,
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
    /// No write confirmation. A protected read still requires authentication.
    None,
    /// An explanation and an affirmative console confirmation.
    Affirm,
    /// A typed action and target identifier, such as `ERASE 7C42-A891`.
    Typed,
}

/// Show before browsing or starting a shell (K-R4). A default `0700` home
/// blocks even a public file below it. An owner may have changed that mode,
/// so the notice promises privacy only for paths that remain private.
/// The service checks public access as well as the console's own rights,
/// even if an imported file happens to name the recovery uid or gid.
pub const CONSOLE_ACCESS: &str = "Anyone at this console can read, without a password, only files open to everyone. Private homes, private files and service data cannot be read here.";

impl Action {
    /// Every action, in menu order: by group, then as the contract lists them.
    pub const ALL: [Action; 17] = [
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
        Action::InstallBlank,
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
            | Action::InstallBlank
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
            Action::Trial => "Keep or discard a trial",
            Action::Rewind => "Rewind the pool",
            Action::Reinstall => "Reinstall Sumi",
            Action::Provision => "Create the first administrator",
            Action::Shell => "Recovery shell",
            Action::Rescan => "Look for disks again",
            Action::InstallBlank => "Install Sumi on a blank disk",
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
                | Action::InstallBlank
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
            Action::InstallBlank => Some("INSTALL"),
            Action::Format => Some("FORMAT"),
            Action::EraseInstall => Some("ERASE"),
            _ => None,
        }
    }
}
