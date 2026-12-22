//! The recovery menu: every action stays visible, enabled or disabled with a plain reason, and
//! the keyboard moves through all of them (contract, "Menu and confirmation").

use alloc::vec::Vec;

use crate::access::Access;
use crate::action::{Action, Confirmation};
use crate::cause::Cause;

/// The reason shown on an action this version lacks (provisioning,
/// format, erase, repair). Owner ruling (Q3 default, 2026-12-19).
pub const NOT_IN_THIS_VERSION: &str = "Not available in this version.";

/// Only the local control console can retire a mount and ask for fresh
/// admission afterwards. Authorization itself belongs to storage.
pub const LOCAL_ONLY: &str = "Use the recovery console with the disk rescan option.";

/// The reason shown on provisioning anywhere but a fresh installation: a missing account
/// database on an existing system is never a first boot, and a new installation makes its
/// first administrator at its normal writable start, never in rescue (KuraFS 6M-3b-2: the
/// rescue stage reads no fresh flag, so this is what it shows on a new installation booted
/// read-only too, and it must be true there).
const ONLY_FRESH: &str =
    "A new installation makes its first administrator at a normal writable start.";

/// Reinstall preserves an existing installation. A separately proven
/// fresh installation has its own setup flow.
const ONLY_ESTABLISHED: &str = "Reinstall requires an existing installation with an administrator.";

/// Whether the installation is an explicitly initialized fresh one, read from its separately
/// validated fresh-install state (contract, "Provisioning and interruption"), not from the
/// cause: with Shift held on a fresh installation the cause is [`Cause::Asked`]. A missing
/// account database on an existing system is [`Install::Established`], never a first boot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Install {
    Fresh,
    Established,
}

/// A key the menu understands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Enter,
    Escape,
}

/// What a key did, for the menu program to apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// The focus moved: redraw. A disabled item shows its reason.
    Moved,
    /// Nothing to do: Escape in the top menu has nowhere to go back to.
    Stay,
    /// Enter on a disabled action: show why, run nothing.
    Disabled(&'static str),
    /// Begin the action. Inspect must still authenticate the request.
    Run(Action),
    /// Ask for this action's confirmation first ([`Action::confirmation`], built with
    /// [`Confirm`](crate::Confirm)). Export asks separately for the disk
    /// and the plan. Source changes require an authenticated proposal
    /// and a separate proof for execution. Only `kurafsd` can consume the
    /// saved proposal and revalidate the complete target.
    Confirm(Action),
    /// Request the protected list of earlier states. A selected preview
    /// needs its own authentication. Keep the reason the rewind cannot
    /// run visible. Neither request confirms a write (K-R5).
    Preview(&'static str),
}

/// One line of the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Item {
    pub action: Action,
    /// Why the action cannot run now, or `None` when it can.
    pub reason: Option<&'static str>,
}

impl Item {
    pub fn enabled(&self) -> bool {
        self.reason.is_none()
    }
}

/// The menu for one rescue: its items in group order and the focus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Menu {
    cause: Cause,
    access: Access,
    items: Vec<Item>,
    focus: usize,
}

impl Menu {
    /// The menu for `cause` with `access` ([`Access::of`] the storage report) on an `install`.
    /// A cause that stops the disk ([`Cause::stops`]) is held to [`Access::Stopped`] whatever
    /// `access` says. Start on Browse or, without a readable pool, Shell.
    pub fn new(cause: Cause, access: Access, install: Install) -> Menu {
        let access = held(cause, access);
        let items: Vec<Item> = Action::ALL
            .iter()
            .map(|&action| Item {
                action,
                reason: gate(action, cause, access, install),
            })
            .collect();
        // Keep Enter on a public notice. Starting a scan or a password
        // prompt requires deliberately moving away from the default.
        let focus = items
            .iter()
            .position(|i| i.enabled() && matches!(i.action, Action::Browse | Action::Shell))
            .expect("the recovery shell is always available");
        Menu {
            cause,
            access,
            items,
            focus,
        }
    }

    /// Enable init's three control operations. The same console can
    /// request changes on an admitted pool because it can rescan after
    /// storage consumes the mount. This never grants write authority.
    pub fn with_control(mut self) -> Self {
        for item in &mut self.items {
            match item.action {
                Action::Rescan | Action::Restart | Action::ShutDown => item.reason = None,
                // Lift only the control-channel restriction. A safety
                // reason from gate(), including setup, still applies.
                Action::Trial | Action::Rewind | Action::Reinstall | Action::InstallBlank
                    if item.reason == Some(LOCAL_ONLY) =>
                {
                    item.reason = None;
                }
                _ => {}
            }
        }
        self
    }

    /// Retire the entire mount after submitting one source action. Even
    /// loss of the answer can mean the disk has changed. Drop access to
    /// old views, including the shell and inspections, until a fresh boot
    /// or rescan replaces this menu. Rescan still requires confirmation.
    pub fn retire(&mut self) {
        self.access = Access::Unknown;
        for (i, item) in self.items.iter_mut().enumerate() {
            match item.action {
                Action::Rescan => self.focus = i,
                Action::Restart | Action::ShutDown => {}
                _ => item.reason = Some("Look for disks again before using the pool."),
            }
        }
    }

    /// The line of `action`, as the shell asks it.
    pub fn item(&self, action: Action) -> Item {
        *self
            .items
            .iter()
            .find(|i| i.action == action)
            .expect("all actions")
    }

    pub fn cause(&self) -> Cause {
        self.cause
    }

    /// The access mode the menu applies.
    pub fn access(&self) -> Access {
        self.access
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// The index of the focused item in [`Menu::items`].
    pub fn focus(&self) -> usize {
        self.focus
    }

    pub fn focused(&self) -> Item {
        self.items[self.focus]
    }

    /// Apply one key. Up and down move one item and wrap; disabled items take the focus so
    /// their reason shows. Enter runs or asks to confirm an enabled action and explains a
    /// disabled one. A disabled rewind on a readable pool ([`preview_gate`])
    /// offers the protected list of earlier states.
    pub fn key(&mut self, key: Key) -> Effect {
        let n = self.items.len();
        match key {
            Key::Up => {
                self.focus = (self.focus + n - 1) % n;
                Effect::Moved
            }
            Key::Down => {
                self.focus = (self.focus + 1) % n;
                Effect::Moved
            }
            Key::Escape => Effect::Stay,
            Key::Enter => {
                let item = self.focused();
                match item.reason {
                    Some(why)
                        if item.action == Action::Rewind
                            && preview_gate(self.cause, self.access).is_none() =>
                    {
                        Effect::Preview(why)
                    }
                    Some(why) => Effect::Disabled(why),
                    None if item.action.confirmation() == Confirmation::None => {
                        Effect::Run(item.action)
                    }
                    None => Effect::Confirm(item.action),
                }
            }
        }
    }
}

/// `access`, or [`Access::Stopped`] for a cause that stops the disk.
fn held(cause: Cause, access: Access) -> Access {
    if cause.stops() {
        Access::Stopped
    } else {
        access
    }
}

/// Why `action` cannot run for `cause` under `access` on an `install`, or `None` when it can:
/// the one gate of the menu and the recovery shell. A cause that stops the disk holds `access`
/// to [`Access::Stopped`]. A safety reason wins over [`NOT_IN_THIS_VERSION`], so the reason
/// stays true when the action is built.
pub fn gate(
    action: Action,
    cause: Cause,
    access: Access,
    install: Install,
) -> Option<&'static str> {
    let access = held(cause, access);
    let later = Some(NOT_IN_THIS_VERSION);
    match action {
        Action::Shell => None,
        // History has no record yet. The local menu can add the other
        // routes only with a private return channel (Menu::with_control).
        Action::Rescan | Action::History | Action::Restart | Action::ShutDown => later,
        // This allows the operator to ask. Only Inspect needs a password.
        Action::Inspect | Action::Check | Action::Browse => access.no_read(),
        // Admission and plan confirmation protect writes to the
        // destination. The source stays read-only even on success.
        Action::Export => access.no_read(),
        Action::Reinstall if install == Install::Fresh || cause == Cause::FreshInstall => {
            access.no_write().or(Some(ONLY_ESTABLISHED))
        }
        Action::Trial | Action::Rewind | Action::Reinstall => {
            access.no_write().or(Some(LOCAL_ONLY))
        }
        Action::Repair => access.no_write().or(later),
        // Missing accounts on an established system are never a first boot (contract,
        // "Provisioning"), whatever `install` says.
        Action::Provision if install != Install::Fresh || cause == Cause::AccountsMissing => {
            Some(ONLY_FRESH)
        }
        Action::Provision => access.no_write().or(later),
        // This permits requesting a review only. NoPool also covers
        // non-Kura layouts. The service additionally requires NoGpt,
        // a launch identifier and a full zero read on both connections.
        Action::InstallBlank
            if access == Access::NoPool && matches!(cause, Cause::Asked | Cause::Blank) =>
        {
            Some(LOCAL_ONLY)
        }
        Action::InstallBlank => {
            Some("Requires an empty primary disk and matching installation media.")
        }
        Action::Format | Action::EraseInstall => access.no_format().or(later),
    }
}

/// Why the operator cannot request a rewind list or preview (K-R5).
/// Each read still requires a current administrator's password. The
/// rewind itself needs a separate proposal on the control console.
pub fn preview_gate(cause: Cause, access: Access) -> Option<&'static str> {
    held(cause, access).no_read()
}

#[cfg(test)]
mod tests;
