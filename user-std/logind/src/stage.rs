//! The desktop session's stage. A shutdown asks the applications of an open or a locked
//! session; a session it does not end goes back to the state it was in.
use sumi_proto::screen::login::Kind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Idle,
    Checking,
    Probe,
    Recheck,
    Starting,
    Locking,
    Linking,
    Unlocking,
    Delay,
    Open,
    Locked,
    Ending,
}

/// What `init`'s question whether the desktop may stop gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// Nobody is logged in: yes, at once.
    Approve,
    /// The session's applications vote first.
    Ask,
    /// A login, a lock or a logout is under way.
    Refuse,
}

/// What a message that crossed with a session's vote gets: `dispd` had not heard of the
/// vote yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Crossing {
    /// Nothing is left to withdraw.
    Ignore,
    /// No unlock during the vote.
    Refuse,
    /// The same, and it is told again that the vote waits for a decision: what it was told
    /// before carries an older serial, which it drops.
    Remind,
    /// An open session's lock, logout or console link: it is told of the vote again, for the
    /// same reason, and whether that waits for a decision.
    Restate { undecided: bool },
}

/// What Lock or Log out from the desktop's own menu gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chosen {
    /// `dispd` is told.
    Forward,
    /// The session is on its way there already.
    Ignore,
}

impl Stage {
    /// `session`: whether the session there is, if any, is locked.
    pub fn stop(self, session: Option<bool>) -> Stop {
        match (self, session) {
            (Stage::Idle, None) => Stop::Approve,
            (Stage::Open, Some(false)) | (Stage::Locked, Some(true)) => Stop::Ask,
            _ => Stop::Refuse,
        }
    }
    /// Whether `kind` crossed with the vote of a session (locked or not), `undecided` or not.
    pub fn crossing(self, session: Option<bool>, kind: Kind, undecided: bool) -> Option<Crossing> {
        if self != Stage::Ending {
            return None;
        }
        match (session?, kind) {
            (true, Kind::Cancel) => Some(Crossing::Ignore),
            (true, Kind::Verify) if undecided => Some(Crossing::Remind),
            (true, Kind::Verify) => Some(Crossing::Refuse),
            (false, Kind::Lock | Kind::Logout | Kind::Link) => {
                Some(Crossing::Restate { undecided })
            }
            _ => None,
        }
    }
    /// A menu choice in this stage; none if there is no menu to choose from. `appd` sends
    /// one before it has heard of a vote, a lock or a link that began meanwhile.
    pub fn chosen(self, kind: Kind) -> Option<Chosen> {
        match (self, kind) {
            (Stage::Open, Kind::RequestLock | Kind::RequestLogout)
            | (Stage::Ending | Stage::Linking, Kind::RequestLock) => Some(Chosen::Forward),
            (Stage::Ending | Stage::Linking, Kind::RequestLogout)
            | (Stage::Locking, Kind::RequestLock | Kind::RequestLogout) => Some(Chosen::Ignore),
            _ => None,
        }
    }
    /// The stage of a session (locked or not) whose end was cancelled.
    pub fn resumed(locked: bool) -> Self {
        if locked { Stage::Locked } else { Stage::Open }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUSY: [Stage; 9] = [
        Stage::Checking,
        Stage::Probe,
        Stage::Recheck,
        Stage::Starting,
        Stage::Locking,
        Stage::Linking,
        Stage::Unlocking,
        Stage::Delay,
        Stage::Ending,
    ];

    #[test]
    fn a_shutdown_asks_a_locked_session_as_it_does_an_open_one() {
        assert_eq!(Stage::Idle.stop(None), Stop::Approve);
        assert_eq!(Stage::Open.stop(Some(false)), Stop::Ask);
        assert_eq!(Stage::Locked.stop(Some(true)), Stop::Ask);
    }

    #[test]
    fn a_shutdown_never_interrupts_a_login_a_lock_or_a_logout() {
        for stage in BUSY {
            for session in [None, Some(false), Some(true)] {
                assert_eq!(stage.stop(session), Stop::Refuse, "{stage:?} {session:?}");
            }
        }
        // A stage that disagrees with its session is never approved.
        for (stage, session) in [
            (Stage::Idle, Some(false)),
            (Stage::Idle, Some(true)),
            (Stage::Open, None),
            (Stage::Open, Some(true)),
            (Stage::Locked, None),
            (Stage::Locked, Some(false)),
        ] {
            assert_eq!(stage.stop(session), Stop::Refuse, "{stage:?} {session:?}");
        }
    }

    #[test]
    fn an_unlock_that_crosses_a_vote_is_refused_and_never_costs_the_session() {
        let vote = |kind, undecided| Stage::Ending.crossing(Some(true), kind, undecided);
        assert_eq!(vote(Kind::Verify, false), Some(Crossing::Refuse));
        assert_eq!(vote(Kind::Verify, true), Some(Crossing::Remind));
        for undecided in [false, true] {
            assert_eq!(vote(Kind::Cancel, undecided), Some(Crossing::Ignore));
            assert_eq!(vote(Kind::Logout, undecided), None);
        }
        // Nothing crosses outside a locked session's vote.
        for kind in [Kind::Verify, Kind::Cancel] {
            assert_eq!(Stage::Ending.crossing(Some(false), kind, true), None);
            assert_eq!(Stage::Locked.crossing(Some(true), kind, true), None);
            assert_eq!(Stage::Checking.crossing(Some(true), kind, false), None);
        }
    }

    #[test]
    fn a_lock_a_logout_or_a_link_that_crosses_a_vote_never_costs_the_session() {
        for kind in [Kind::Lock, Kind::Logout, Kind::Link] {
            for undecided in [false, true] {
                let vote = |stage: Stage, locked| stage.crossing(Some(locked), kind, undecided);
                assert_eq!(
                    vote(Stage::Ending, false),
                    Some(Crossing::Restate { undecided }),
                    "{kind:?}"
                );
                // An open session with no vote carries them out, and a lock screen sends none.
                assert_eq!(vote(Stage::Open, false), None, "{kind:?}");
                assert_eq!(vote(Stage::Ending, true), None, "{kind:?}");
            }
        }
    }

    #[test]
    fn a_menu_choice_that_crosses_a_change_never_costs_the_session() {
        use Chosen::*;
        for (stage, lock, logout) in [
            (Stage::Open, Forward, Forward),
            // The lock is kept for the end of the vote or the link.
            (Stage::Ending, Forward, Ignore),
            (Stage::Linking, Forward, Ignore),
            // It is being locked already.
            (Stage::Locking, Ignore, Ignore),
        ] {
            assert_eq!(stage.chosen(Kind::RequestLock), Some(lock), "{stage:?}");
            assert_eq!(stage.chosen(Kind::RequestLogout), Some(logout), "{stage:?}");
            assert_eq!(stage.chosen(Kind::Ready), None);
        }
        // Before a desktop is open, and behind the lock screen, there is no menu.
        for stage in [
            Stage::Idle,
            Stage::Checking,
            Stage::Probe,
            Stage::Recheck,
            Stage::Starting,
            Stage::Unlocking,
            Stage::Delay,
            Stage::Locked,
        ] {
            for kind in [Kind::RequestLock, Kind::RequestLogout] {
                assert_eq!(stage.chosen(kind), None, "{stage:?} {kind:?}");
            }
        }
    }

    #[test]
    fn a_cancelled_shutdown_never_unlocks_the_session() {
        assert_eq!(Stage::resumed(true), Stage::Locked);
        assert_eq!(Stage::resumed(false), Stage::Open);
    }
}
