//! What windowd says in the log about a program that leaves or gets no
//! memory. A program must not be able to fill the log, so each line comes
//! once for a launch at most.
use std::{cell::Cell, rc::Rc};
use sumi_abi::Error;

/// Why a launch lost its place. Only what windowd saw: the exit status of the
/// process belongs to whoever started it. `closing`: the program gave its
/// window back. `in_time`: it said hello, or still can.
pub fn reason(e: Error, closing: bool, in_time: bool) -> &'static str {
    match e {
        _ if closing => "closed its window",
        _ if !in_time => "said no hello in time",
        Error::PeerClosed => "connection closed",
        // Its channel is full, or was for too long.
        Error::ShouldWait | Error::TimedOut => "read no messages",
        Error::AccessDenied => "message of another process",
        Error::NoMemory => "no memory for its messages",
        _ => "bad message",
    }
}

/// What the log already has about this launch. Every window of the launch
/// shares it: a program can open and close menus as often as it likes, and ask
/// with a quota that never suffices.
#[derive(Default)]
pub struct Said(Rc<Lines>);
#[derive(Default)]
struct Lines {
    shortage: Cell<bool>,
    away: Cell<bool>,
}
impl Said {
    /// For another window of the same launch.
    pub fn child(&self) -> Self {
        Self(self.0.clone())
    }
    /// `refused`: there was no memory. `drawable`: the window has a buffer of
    /// its size and can do without another.
    pub fn shortage(&self, refused: bool, drawable: bool) -> bool {
        refused && !drawable && !self.0.shortage.replace(true)
    }
    /// `refused`: a picture came while the seat is away. `shown`: the person
    /// has seen the window before, so nobody asks where it is.
    pub fn away(&self, refused: bool, shown: bool) -> bool {
        refused && !shown && !self.0.away.replace(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_window_given_back_is_not_a_lost_connection() {
        // Both end the client with the same error.
        assert_eq!(reason(Error::PeerClosed, true, true), "closed its window");
        assert_eq!(reason(Error::PeerClosed, false, true), "connection closed");
        assert_eq!(
            reason(Error::PeerClosed, false, false),
            "said no hello in time"
        );
    }
    #[test]
    fn every_other_end_has_its_own_words() {
        for (e, words) in [
            (Error::PeerClosed, "connection closed"),
            (Error::ShouldWait, "read no messages"),
            (Error::TimedOut, "read no messages"),
            (Error::AccessDenied, "message of another process"),
            (Error::NoMemory, "no memory for its messages"),
            (Error::Invalid, "bad message"),
        ] {
            assert_eq!(reason(e, false, true), words);
        }
    }
    #[test]
    fn a_shortage_is_said_once_for_each_launch() {
        // Two menus, one after the other.
        let root = Said::default();
        let said = (0..2)
            .filter(|_| root.child().shortage(true, false))
            .count();
        assert_eq!(said, 1);
        // Then the window itself, and a menu after it.
        assert!(!root.shortage(true, false) && !root.child().shortage(true, false));
        let root = Said::default();
        assert!(root.shortage(true, false));
        assert!(!root.child().shortage(true, false));
        // Another launch has its own.
        assert!(Said::default().shortage(true, false));
    }
    #[test]
    fn only_a_window_without_a_picture_is_short_of_memory() {
        let s = Said::default();
        assert!(!s.shortage(false, false) && !s.shortage(true, true));
        // Neither has used up the one line.
        assert!(s.shortage(true, false));
    }
    #[test]
    fn a_first_picture_that_waits_is_said_once_for_each_launch() {
        let s = Said::default();
        assert!(!s.away(false, false) && !s.away(true, true));
        // A shortage has a line of its own.
        assert!(s.shortage(true, false));
        assert!(s.child().away(true, false));
        assert!(!s.away(true, false) && !s.child().away(true, false));
        assert!(Said::default().away(true, false));
    }
}
