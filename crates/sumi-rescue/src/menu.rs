//! The recovery menu: every action stays visible, enabled or disabled with a plain reason, and
//! the keyboard moves through all of them (contract, "Menu and confirmation").

use alloc::vec::Vec;

use crate::access::Access;
use crate::action::{Action, Confirmation};
use crate::cause::Cause;

/// The reason shown on an action a later increment builds (export, trial, rewind, reinstall,
/// provisioning, format, erase, repair). Owner ruling (Q3 default, 2026-12-19).
pub const NOT_IN_THIS_VERSION: &str = "Not available in this version.";

/// Whether the recovery console may read what only administrators read online: the
/// administrator's pool report (Inspect health), a check's result (Check for damage) and the
/// rewind list and preview (the pool's identity, commits and root digests, the trial's system,
/// the homes and volumes that change with their counts, the maintenance records that go back,
/// integrity findings among them). **Off, pending the owner** (6J-7): owner ruling 20 of
/// 2026-12-19 lets "no password" expose only what is open to everyone, and the 6I rulings show
/// damage details to administrators alone. The one switch: the menu's gates ([`gate`],
/// [`preview_gate`]), `kurafsd`'s rescue answers (`Fs::inspect_read_only` and the rewind view)
/// and `kura` in rescue all follow it.
pub const ADMIN_READS: bool = false;

/// The reason shown on Inspect and Check while [`ADMIN_READS`] is off.
pub const NO_RECOVERY_READ: &str = "Needs a recovery-read permission that is not built yet.";

/// The reason shown on provisioning anywhere but a fresh installation: a missing account
/// database on an existing system is never a first boot, and a new installation makes its
/// first administrator at its normal writable start, never in rescue (KuraFS 6M-3b-2: the
/// rescue stage reads no fresh flag, so this is what it shows on a new installation booted
/// read-only too, and it must be true there).
const ONLY_FRESH: &str =
    "A new installation makes its first administrator at a normal writable start.";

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
    /// Run this action now: it needs no confirmation ([`Confirmation::None`]).
    Run(Action),
    /// Ask for this action's confirmation first ([`Action::confirmation`], built with
    /// [`Confirm::new`](crate::Confirm::new), or for a rewind with
    /// [`Confirm::rewind`](crate::Confirm::rewind) from the engine's preview); nothing runs
    /// until it confirms. No access enables a writer in 6J-7, so the menu never gets it. When
    /// 6L-5 enables the rewind, it must show the preview first and build the confirmation from
    /// that preview's own code (`RewindToken::confirmation`, beside the target's commit, root
    /// digest and pool), revalidate the target before writing, and have `kurafsd` compare the
    /// token it holds, never trust the menu's.
    Confirm(Action),
    /// Enter on the rewind while it cannot run but the pool can be read (6J-7, invariant
    /// K-R5): show the read-only rewind preview, with `why` the rewind itself cannot run. The
    /// preview writes nothing and confirms nothing. Once 6L-5 enables the rewind, Enter gives
    /// [`Effect::Confirm`] instead, which must still start from this preview.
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
    install: Install,
    items: Vec<Item>,
    focus: usize,
}

impl Menu {
    /// The menu for `cause` with `access` ([`Access::of`] the storage report) on an `install`.
    /// A cause that stops the disk ([`Cause::stops`]) is held to [`Access::Stopped`] whatever
    /// `access` says. The focus starts on the first enabled item.
    pub fn new(cause: Cause, access: Access, install: Install) -> Menu {
        let access = held(cause, access);
        let items: Vec<Item> = Action::ALL
            .iter()
            .map(|&action| Item {
                action,
                reason: gate(action, cause, access, install),
            })
            .collect();
        let focus = items.iter().position(Item::enabled).unwrap_or(0);
        Menu {
            cause,
            access,
            install,
            items,
            focus,
        }
    }

    /// The line of `action`, as the shell asks it.
    pub fn item(&self, action: Action) -> Item {
        Item {
            action,
            reason: gate(action, self.cause, self.access, self.install),
        }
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
    /// disabled one; on a disabled rewind whose pool can be read ([`preview_gate`]) it shows
    /// the preview instead.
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
        // The contract keeps these reachable under every access, so no safety reason applies;
        // none has a route in this version (6J-7): a rescan must re-decide from a new storage
        // report, which only `init` asks for; there is no diagnostic history record yet; and
        // power is `init`'s node, held only by `privd`, which rescue does not start.
        Action::Rescan | Action::History | Action::Restart | Action::ShutDown => later,
        Action::Inspect | Action::Check => access
            .no_read()
            .or((!ADMIN_READS).then_some(NO_RECOVERY_READ)),
        Action::Browse => access.no_read(),
        Action::Export => access.no_read().or(later),
        // The rewind's preview names homes, volumes, commits and integrity findings, so while
        // the administrator's reads are off it says so (6J-7, invariant K-R5).
        Action::Rewind => access
            .no_write()
            .or((!ADMIN_READS).then_some(NO_RECOVERY_READ))
            .or(later),
        Action::Repair | Action::Trial | Action::Reinstall => access.no_write().or(later),
        // Missing accounts on an established system are never a first boot (contract,
        // "Provisioning"), whatever `install` says.
        Action::Provision if install != Install::Fresh || cause == Cause::AccountsMissing => {
            Some(ONLY_FRESH)
        }
        Action::Provision => access.no_write().or(later),
        Action::Format | Action::EraseInstall => access.no_format().or(later),
    }
}

/// Why the read-only rewind preview cannot be shown for `cause` under `access`, or `None`
/// when it can (6J-7, invariant K-R5): it reads the pool and writes nothing, so it needs what
/// browsing needs ([`Access::no_read`]), never a write; and, since it shows the pool's
/// identity, commits, the homes that change and integrity findings, the administrator's reads
/// ([`ADMIN_READS`], else [`NO_RECOVERY_READ`]). The rewind itself stays [`gate`]'s.
pub fn preview_gate(cause: Cause, access: Access) -> Option<&'static str> {
    held(cause, access)
        .no_read()
        .or((!ADMIN_READS).then_some(NO_RECOVERY_READ))
}

#[cfg(test)]
mod tests;
