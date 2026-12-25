#![cfg_attr(not(feature = "std"), no_std)]
//! One shared surface transport for Rust and the C runtime.
extern crate alloc;
pub mod hold;
pub mod strip;
#[cfg(target_os = "sumi")]
mod transport;
#[cfg(target_os = "sumi")]
pub use transport::{Event, Frame, Window};

#[cfg(any(test, target_os = "sumi"))]
fn decode_welcome(
    reply: &[u8],
    alpha: bool,
    ordered: bool,
) -> Result<sumi_proto::window::Welcome, sumi_proto::Status> {
    use sumi_proto::window::*;
    let welcome = Welcome::decode(reply)?;
    if ordered
        && welcome.features & (FEATURE_INPUT | FEATURE_ORDERED) != (FEATURE_INPUT | FEATURE_ORDERED)
        || alpha && welcome.features & FEATURE_ALPHA == 0
    {
        return Err(sumi_proto::UNSUPPORTED);
    }
    Ok(welcome)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseState {
    Free,
    Submitted(u64),
}
impl LeaseState {
    pub fn release(&mut self, commit: u64) -> Result<(), sumi_proto::Status> {
        if *self != Self::Submitted(commit) {
            return Err(sumi_proto::BAD_MESSAGE);
        }
        *self = Self::Free;
        Ok(())
    }
}

/// The kernel's `NoMemory` as a status. On the host this crate knows no kernel errors, so
/// transport.rs checks the number when it is built for Sumi.
#[cfg(any(test, target_os = "sumi"))]
const NO_MEMORY: sumi_proto::Status = -6;

/// Whether a refusal passes without anybody saying so: the program's job has no memory, or
/// windowd has none or is busy. So the window asks again after a while. `UNAVAILABLE` is not
/// one of these: windowd sends `Configure` or `Redraw` when it can go on.
#[cfg(any(test, target_os = "sumi"))]
fn passes(status: sumi_proto::Status) -> bool {
    matches!(status, sumi_proto::BUSY | sumi_proto::NO_SPACE | NO_MEMORY)
}

/// What a refused request for a picture buffer means for the window.
#[cfg(any(test, target_os = "sumi"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refused {
    /// Draw with the buffer there is. A second one only saves waiting.
    Spare,
    /// Another size is on its way, and only the last one counts.
    Resized,
    /// Not now. Ask again in a while.
    Later,
    /// The connection cannot be used any more.
    Broken,
}

/// `live`: the connection still answers. `current`: no newer size came during the request.
/// `spare`: a free buffer of the right size is left.
#[cfg(any(test, target_os = "sumi"))]
fn refused(status: sumi_proto::Status, live: bool, current: bool, spare: bool) -> Refused {
    use sumi_proto::{BAD_MESSAGE, UNAVAILABLE};
    match status {
        _ if !live => Refused::Broken,
        UNAVAILABLE => Refused::Resized,
        BAD_MESSAGE if !current => Refused::Resized,
        s if !passes(s) => Refused::Broken,
        _ if !current => Refused::Resized,
        _ if spare => Refused::Spare,
        _ => Refused::Later,
    }
}

/// When to ask again for what was refused for a reason that passes.
#[cfg(any(test, target_os = "sumi"))]
///
/// A request and a picture have a time each. A request can be refused at every
/// turn of the program's loop, for a shortcut that another program holds, say.
/// With one time for both that would hold the picture back for as long.
#[derive(Default)]
struct Retry {
    picture: Option<u64>,
    request: Option<u64>,
}
#[cfg(any(test, target_os = "sumi"))]
impl Retry {
    /// Four questions a second: soon enough for a person, and next to nothing for windowd.
    const EVERY: u64 = 250_000_000;
    fn later(&mut self, now: u64) {
        self.picture = Some(now.saturating_add(Self::EVERY));
    }
    /// The program may try again before the time is there. That does not put it off.
    fn request_later(&mut self, now: u64) {
        self.request.get_or_insert(now.saturating_add(Self::EVERY));
    }
    /// windowd says that it can go on. The program draws and asks again.
    fn clear(&mut self) {
        *self = Self::default();
    }
    /// The new size may fit where the last one did not.
    fn resized(&mut self) {
        self.picture = None;
    }
    /// Whether to ask for a picture now. Too early is too early, however often the program's
    /// loop turns.
    fn start(&mut self, now: u64) -> bool {
        let ready = self.picture.is_none_or(|at| now >= at);
        if ready {
            self.picture = None;
        }
        ready
    }
    /// The time is there. True once, so that a program that needs no picture is left alone.
    fn due(&mut self, now: u64) -> bool {
        let picture = self.picture.take_if(|at| now >= *at);
        let request = self.request.take_if(|at| now >= *at);
        picture.or(request).is_some()
    }
    /// How long a wait until `deadline` may last.
    fn bound(&self, deadline: u64) -> u64 {
        let times = [self.picture, self.request];
        times.into_iter().flatten().fold(deadline, u64::min)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn v1_fallback_checks_required_features() {
        use sumi_proto::{UNSUPPORTED, header::set_txid, window::*};

        // Pin the original 1.0 client as well as a newer offer to a 1.0 peer.
        for minor in [0, 1] {
            let hello = Hello {
                major: 1,
                minor,
                features: FEATURE_INPUT | FEATURE_FULLSCREEN | (1 << 63),
            };
            let welcome = hello.negotiate(7).unwrap();
            let mut reply = [0; 128];
            let n = welcome.encode(&mut reply).unwrap();
            let reply = &mut reply[..n];
            set_txid(reply, 1).unwrap();
            let basic = decode_welcome(reply, false, false).unwrap();
            assert_eq!((basic.major, basic.minor), (1, 0));
            // Fullscreen needs policy. Input alone cannot provide ordered edits.
            assert_eq!(basic.features, FEATURE_INPUT);
            assert_eq!(decode_welcome(reply, false, true), Err(UNSUPPORTED));
            assert_eq!(decode_welcome(reply, true, false), Err(UNSUPPORTED));
        }
    }

    #[test]
    fn only_the_matching_release_frees_a_buffer() {
        let mut b = LeaseState::Submitted(2);
        assert!(b.release(1).is_err());
        assert_eq!(b, LeaseState::Submitted(2));
        b.release(2).unwrap();
        assert!(b.release(2).is_err());
    }

    #[test]
    fn a_window_outlives_a_shortage_of_memory() {
        use sumi_proto::{BUSY, NO_SPACE};
        for status in [NO_MEMORY, NO_SPACE, BUSY] {
            // The only buffer was given back for the bigger one, so none is left.
            assert_eq!(refused(status, true, true, false), Refused::Later);
            assert_eq!(refused(status, true, true, true), Refused::Spare);
            // The person has changed the size again. The new one may fit at once.
            for spare in [false, true] {
                assert_eq!(refused(status, true, false, spare), Refused::Resized);
            }
        }
    }

    #[test]
    fn a_resize_during_the_request_waits_for_its_configure() {
        use sumi_proto::{BAD_MESSAGE, UNAVAILABLE};
        for spare in [false, true] {
            assert_eq!(refused(BAD_MESSAGE, true, false, spare), Refused::Resized);
            for current in [false, true] {
                assert_eq!(refused(UNAVAILABLE, true, current, spare), Refused::Resized);
            }
        }
    }

    #[test]
    fn a_broken_connection_still_ends_the_window() {
        use sumi_proto::*;
        const PEER_CLOSED: Status = -8;
        for status in [NO_MEMORY, NO_SPACE, BUSY, UNAVAILABLE, BAD_MESSAGE] {
            for (current, spare) in [(false, false), (false, true), (true, false), (true, true)] {
                assert_eq!(refused(status, false, current, spare), Refused::Broken);
            }
        }
        // The last write can fail before a read has seen that windowd is gone.
        for status in [
            BAD_MESSAGE,
            PEER_CLOSED,
            NOT_FOUND,
            UNSUPPORTED,
            ACCESS_DENIED,
        ] {
            assert_eq!(refused(status, true, true, false), Refused::Broken);
            assert_eq!(refused(status, true, true, true), Refused::Broken);
        }
    }

    #[test]
    fn a_retry_wakes_the_program_once_and_never_spins() {
        const FOREVER: u64 = u64::MAX;
        // Often enough for a person who waits, seldom enough for windowd.
        assert!((100_000_000..=500_000_000).contains(&Retry::EVERY));
        let mut r = Retry::default();
        assert!(!r.due(FOREVER));
        assert_eq!(r.bound(FOREVER), FOREVER);
        r.later(1_000);
        let at = 1_000 + Retry::EVERY;
        assert_eq!(r.bound(FOREVER), at);
        // A shorter wait stays as it is, and so does a poll.
        assert_eq!((r.bound(5), r.bound(0)), (5, 0));
        assert!(!r.start(at - 1) && !r.due(at - 1));
        assert!(r.due(at));
        assert!(!r.due(at));
        assert_eq!(r.bound(FOREVER), FOREVER);
        r.later(at);
        r.clear();
        assert!(r.start(at) && !r.due(FOREVER));
    }

    #[test]
    fn a_refused_request_never_holds_a_picture_back() {
        const TURN: u64 = 10_000_000;
        // A shortcut that another program holds is refused at every turn, while
        // somebody types and so has the loop turn often.
        for refused_pictures in [0, 3] {
            let (mut r, mut left, mut drawn, mut last) = (Retry::default(), refused_pictures, 0, 0);
            for now in (0..200).map(|i| i * TURN) {
                r.due(now);
                r.request_later(now);
                if !r.start(now) {
                    continue;
                }
                assert!(now - last <= Retry::EVERY + TURN);
                last = now;
                if left > 0 {
                    left -= 1;
                    r.later(now);
                } else {
                    drawn += 1;
                }
            }
            // Every turn has its picture, but for those that windowd refused.
            assert_eq!(drawn, 200 - refused_pictures * Retry::EVERY / TURN);
        }
    }

    #[test]
    fn a_refused_request_wakes_the_program_in_time() {
        let mut r = Retry::default();
        // Tries in between do not put it off.
        r.request_later(0);
        r.request_later(Retry::EVERY - 1);
        assert_eq!(r.bound(u64::MAX), Retry::EVERY);
        // Neither a picture nor a new size answers a request.
        assert!(r.start(1));
        r.resized();
        assert!(!r.due(Retry::EVERY - 1));
        assert!(r.due(Retry::EVERY) && !r.due(u64::MAX));
        // The earlier of the two times counts, and each wakes once.
        r.later(5);
        r.request_later(0);
        assert_eq!(r.bound(u64::MAX), Retry::EVERY);
        assert!(r.due(Retry::EVERY));
        assert_eq!(r.bound(u64::MAX), Retry::EVERY + 5);
        assert!(r.due(u64::MAX) && !r.due(u64::MAX));
        // windowd says that it can go on. That is for both.
        r.later(5);
        r.request_later(0);
        r.clear();
        assert!(!r.due(u64::MAX));
        // A new size is drawn at once.
        r.later(5);
        r.resized();
        assert!(r.start(5));
    }

    #[test]
    fn a_new_attempt_replaces_the_retry() {
        let mut r = Retry::default();
        assert!(r.start(0));
        r.later(0);
        // Too early, and the retry stays.
        assert!(!r.start(Retry::EVERY - 1));
        assert_eq!(r.bound(u64::MAX), Retry::EVERY);
        // In time. If it succeeds, nobody has to draw again.
        assert!(r.start(Retry::EVERY));
        assert!(!r.due(u64::MAX));
    }

    #[test]
    fn windowd_says_when_an_unavailable_window_can_go_on() {
        assert!(!passes(sumi_proto::UNAVAILABLE));
        for status in [sumi_proto::BUSY, sumi_proto::NO_SPACE, NO_MEMORY] {
            assert!(passes(status));
        }
        for status in [
            sumi_proto::BAD_MESSAGE,
            sumi_proto::NOT_FOUND,
            sumi_proto::OK,
        ] {
            assert!(!passes(status));
        }
    }
}
