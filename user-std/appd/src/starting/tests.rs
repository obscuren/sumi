use super::*;
use crate::{
    MAX_RUNNING, Outcome, Owner, Profile, Refusal, Session, Ticket,
    reads::FRONT_NS,
    termination::Decision::{Abort, Commit},
};
use std::collections::BTreeMap;
use sumi_proto::{
    ACCESS_DENIED, NOT_FOUND, Stamp,
    app::{Event, Instance, Intent, Packet, termination::Reason},
};

const S: u64 = 1_000_000_000;
const HOUR: u64 = 3600 * S;

/// The loop of `appd`, and `windowd` with the screen.
struct Desk {
    broker: Session<()>,
    now: u64,
    on: bool,
    /// How long the desktop was on the screen, and since when each program counts.
    shown: u64,
    from: BTreeMap<Instance, u64>,
    refuses: Option<Status>,
    asked: usize,
    /// `windowd` is there and answers nothing. So long the loop has waited for it.
    hangs: bool,
    waited: u64,
    /// For whom `windowd` writes `no answer in time`.
    told: Vec<Instance>,
    ended: Vec<(Instance, u64)>,
}
fn desk() -> Desk {
    Desk {
        broker: Session::new(1, 7).unwrap(),
        now: S,
        on: true,
        shown: 0,
        from: BTreeMap::new(),
        refuses: None,
        asked: 0,
        hangs: false,
        waited: 0,
        told: Vec::new(),
        ended: Vec::new(),
    }
}
fn stamp(i: Instance) -> Stamp {
    Stamp {
        uid: 7,
        app: i.serial + 30,
        pid: i.serial + 100,
        ..Default::default()
    }
}
impl Desk {
    fn ask(&mut self, intent: Intent) -> Result<Ticket, Refusal> {
        let profile = Profile {
            installation: [1; 32],
            multiple: true,
            document: true,
            background: false,
        };
        let until = self.now + STARTUP;
        let t = self
            .broker
            .submit(profile, None, intent, self.now, until, ())
            .map_err(|(why, _)| why)?;
        self.from.insert(t.instance, self.shown);
        Ok(t)
    }
    fn start(&mut self) -> Ticket {
        self.ask(Intent::Launch).unwrap()
    }
    fn step(&mut self) {
        let (now, on, shown) = (self.now, self.on, self.shown);
        let mut left = FRONT_NS;
        let mut wait = || {
            self.waited += std::mem::take(&mut left);
            from_error(Error::TimedOut)
        };
        let ended = self.broker.expire(now, |i| {
            self.asked += 1;
            if self.hangs {
                return Err(wait());
            }
            self.refuses.map_or(
                Ok(Shown {
                    time_ns: shown - self.from[&i],
                    now: on,
                }),
                Err,
            )
        });
        for i in ended {
            self.broker.tell(now, || {
                if self.hangs {
                    return Err(wait());
                }
                self.told.push(i);
                Ok(())
            });
            self.ended.push((i, now));
        }
        for i in self.broker.abandoned_starts().collect::<Vec<_>>() {
            self.broker.retire(i);
            self.ended.push((i, now));
        }
    }
    /// Sleeps as the loop does, until something is due.
    fn pass(&mut self, time: u64) {
        let end = self.now + time;
        loop {
            self.step();
            let next = self.broker.deadline().unwrap_or(u64::MAX);
            assert!(next > self.now, "the loop never sleeps");
            let next = next.min(end);
            if self.on {
                self.shown += next - self.now
            }
            self.now = next;
            if next == end {
                return self.step();
            }
        }
    }
    fn lock(&mut self, locked: bool) {
        self.on = !locked;
        assert!(self.broker.lock(locked).is_empty());
    }
    fn ready(&mut self, i: Instance) -> Result<(), Refusal> {
        if self.broker.live[&i].owner.is_none() {
            self.broker.bind(i, Owner::from(&stamp(i))).unwrap();
        }
        let p = Packet {
            instance: i,
            request: 0,
            event: Event::Ready(Intent::ALL),
        };
        self.broker.receive(i, &stamp(i), p, self.now)
    }
    fn runs(&self, i: Instance) -> bool {
        self.broker.running().any(|(id, _, ready)| id == i && ready)
    }
}

#[test]
fn a_program_that_hangs_ends_after_8_seconds() {
    assert_eq!(STARTUP, 8 * S);
    let mut d = desk();
    let t = d.start();
    // Its window place came a little after the request.
    d.from.insert(t.instance, 5_000_000);
    d.pass(HOUR);
    assert_eq!(d.ended, [(t.instance, 9 * S + 5_000_000)]);
    assert_eq!(d.broker.take(t.id), Some(Outcome::Expired));
    assert_eq!(d.asked, 2);
}

#[test]
fn a_program_that_was_starting_at_the_lock_comes_after_it() {
    for away in [9 * S, 12 * HOUR] {
        let mut d = desk();
        let t = d.start();
        d.pass(3 * S);
        d.lock(true);
        assert_eq!(d.broker.take(t.id), Some(Outcome::Cancelled));
        d.pass(away);
        d.lock(false);
        d.pass(S);
        assert_eq!(d.ended, []);
        d.ready(t.instance).unwrap();
        assert!(d.runs(t.instance));
        d.pass(HOUR);
        assert_eq!(d.ended, []);
    }
}

/// Nothing tells `appd` of the switch. The request has its answer in time, and the program goes on.
#[test]
fn a_program_behind_a_text_console_comes_after_it() {
    let mut d = desk();
    let t = d.start();
    d.pass(3 * S);
    d.on = false;
    d.pass(5 * S);
    assert_eq!(d.broker.take(t.id), Some(Outcome::Expired));
    d.pass(HOUR);
    d.on = true;
    d.pass(S);
    d.ready(t.instance).unwrap();
    assert!(d.runs(t.instance));
    assert_eq!(d.ended, []);
}

/// It can say that it is ready at any time, also just when it is being asked about.
#[test]
fn ready_counts_behind_the_lock_and_until_the_program_is_ended() {
    let mut d = desk();
    let t = d.start();
    d.lock(true);
    d.pass(HOUR);
    d.now = d.broker.deadline().unwrap() + 1;
    d.ready(t.instance).unwrap();
    d.pass(HOUR);
    assert_eq!(d.ended, []);
    // Once ended, it is too late.
    let t = {
        d.lock(false);
        d.start()
    };
    d.pass(9 * S);
    assert_eq!(d.ended.len(), 1);
    let p = Packet {
        instance: t.instance,
        request: 0,
        event: Event::Ready(0),
    };
    let late = d.broker.receive(t.instance, &stamp(t.instance), p, d.now);
    assert_eq!(late, Err(Refusal::Stale));
}

#[test]
fn a_program_that_hangs_behind_the_lock_ends_after_it() {
    for before in [0, S, 8 * S - 1] {
        let mut d = desk();
        let t = d.start();
        d.pass(before);
        d.lock(true);
        d.pass(12 * HOUR);
        assert_eq!(d.ended, []);
        // No more than one question in 8 seconds, however little time was left.
        assert!(d.asked as u64 <= 12 * HOUR / STARTUP + 1, "{}", d.asked);
        let back = d.now;
        d.lock(false);
        d.pass(HOUR);
        let [(i, at)] = d.ended[..] else { panic!() };
        assert_eq!(i, t.instance);
        assert!(at - back >= STARTUP - before && at - back <= 2 * STARTUP);
        assert_eq!(d.broker.deadline(), None);
    }
}

/// The screen comes and goes at random.
#[test]
fn it_has_its_8_seconds_and_no_limit_gets_shorter() {
    let mut seed = 7u64;
    let mut random = |n: u64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    for _ in 0..500 {
        let mut d = desk();
        d.on = random(2) == 0;
        let t = d.start();
        let mut limit = 0;
        while d.ended.is_empty() {
            let r = &d.broker.live[&t.instance];
            assert!(r.start_by >= limit && r.start_by >= r.first);
            limit = r.start_by;
            assert!(d.shown <= 2 * STARTUP);
            d.pass(random(5 * S) + 1);
            if random(2) == 0 {
                let locked = d.on;
                if random(2) == 0 {
                    d.lock(locked)
                } else {
                    d.on = !d.on
                }
            }
        }
        assert!(d.shown >= STARTUP, "{}", d.shown);
    }
}

/// While the person is asked for a permission the program does not run yet, and its limit is that of the
/// question. `windowd` knows no such program.
#[test]
fn the_limit_of_a_question_stays_as_long_as_it_was() {
    let until = 122 * S;
    for lock in [false, true] {
        for back in [2 * S, 9 * S, 20 * S, 100 * S] {
            let mut d = desk();
            let t = d.start();
            d.broker.hold(t, until).unwrap();
            d.refuses = Some(NOT_FOUND);
            let limit = |d: &Desk| d.broker.live[&t.instance].start_by;
            let turn = |d: &mut Desk, on: bool| if lock { d.lock(!on) } else { d.on = on };
            d.pass(S);
            turn(&mut d, false);
            assert_eq!(limit(&d), until);
            d.pass(back);
            turn(&mut d, true);
            d.pass(S);
            assert_eq!(limit(&d), until);
            // Then it starts, and has 8 seconds like every other.
            if !lock {
                d.refuses = None;
                d.from.insert(t.instance, d.shown);
                let now = d.now;
                d.broker.hold(t, now + STARTUP).unwrap();
                d.pass(HOUR);
                assert_eq!(d.ended, [(t.instance, now + STARTUP)]);
            } else {
                d.pass(HOUR);
                assert_eq!(d.ended, [(t.instance, until)]);
            }
        }
    }
}

/// `logind` gives the programs 2 seconds. Behind the lock nobody can answer for one that holds a
/// shutdown up longer, so a scheduled shutdown would be called off.
#[test]
fn a_logout_or_a_shutdown_does_not_wait_for_the_screen() {
    for minute in 1..80 {
        let mut d = desk();
        let t = d.start();
        d.pass(3 * S);
        d.lock(true);
        d.pass(minute * 61 * S);
        let asked = d.asked;
        let attempt = d.broker.prepare(Reason::Shutdown).unwrap();
        d.step();
        assert_eq!(d.ended, [(t.instance, d.now)]);
        assert_eq!(d.asked, asked);
        assert_eq!(d.broker.blockers(attempt), Ok(vec![]));
        assert!(d.broker.finish(attempt, Commit).unwrap().is_empty());
    }
    // The person comes back and logs out at once.
    let mut d = desk();
    let t = d.start();
    d.lock(true);
    d.pass(HOUR);
    d.lock(false);
    let attempt = d.broker.prepare(Reason::Logout).unwrap();
    d.step();
    assert_eq!(d.ended, [(t.instance, d.now)]);
    assert_eq!(d.broker.blockers(attempt), Ok(vec![]));
}

/// Its first 8 seconds by the clock it has in any case.
#[test]
fn a_shutdown_waits_for_a_program_that_has_only_just_started() {
    for lock in [false, true] {
        let mut d = desk();
        let t = d.start();
        let limit = d.now + STARTUP;
        d.pass(3 * S);
        if lock {
            d.lock(true)
        }
        let attempt = d.broker.prepare(Reason::Shutdown).unwrap();
        d.pass(5 * S - 1);
        assert_eq!(d.ended, []);
        assert_eq!(d.broker.blockers(attempt), Ok(vec![t.instance]));
        d.pass(1);
        assert_eq!(d.ended, [(t.instance, limit)]);
        assert_eq!(d.broker.blockers(attempt), Ok(vec![]));
    }
}

#[test]
fn a_shutdown_that_is_called_off_leaves_a_program_its_time_if_it_is_still_there() {
    // Called off before the first 8 seconds were over: as if it had not been.
    let mut d = desk();
    let t = d.start();
    d.lock(true);
    let attempt = d.broker.prepare(Reason::Shutdown).unwrap();
    d.pass(2 * S);
    d.broker.finish(attempt, Abort).unwrap();
    d.pass(HOUR);
    d.lock(false);
    d.pass(S);
    d.ready(t.instance).unwrap();
    assert_eq!(d.ended, []);
    // Later the program is gone, also if something else calls the shutdown off.
    let mut d = desk();
    let t = d.start();
    let other = d.start();
    d.ready(other.instance).unwrap();
    d.lock(true);
    d.pass(HOUR);
    let attempt = d.broker.prepare(Reason::Shutdown).unwrap();
    d.pass(2 * S);
    assert_eq!(d.broker.blockers(attempt), Ok(vec![other.instance]));
    d.broker.finish(attempt, Abort).unwrap();
    assert_eq!(d.ended.len(), 1);
    assert_eq!(d.ended[0].0, t.instance);
    assert!(d.runs(other.instance));
}

/// Nobody can log out from the lock screen, and trying it ends no program.
#[test]
fn a_refused_logout_ends_nothing() {
    let mut d = desk();
    let t = d.start();
    d.lock(true);
    d.pass(HOUR);
    assert_eq!(d.broker.prepare(Reason::Logout), Err(Refusal::Locked));
    d.pass(HOUR);
    d.lock(false);
    d.ready(t.instance).unwrap();
    assert_eq!(d.ended, []);
}

/// The lock closes the question, and the driver then rejects the start. Until that is done, the limit
/// is that of the question.
#[test]
fn a_question_behind_the_lock_holds_a_shutdown_up_no_longer_than_it_is_open() {
    for closes in [false, true] {
        let mut d = desk();
        d.refuses = Some(NOT_FOUND);
        let t = d.start();
        let until = d.now + 121 * S;
        d.broker.hold(t, until).unwrap();
        d.pass(10 * S);
        d.lock(true);
        // An answer that crossed with the lock starts nothing.
        assert_eq!(d.broker.hold(t, d.now + STARTUP), Err(Refusal::Stale));
        let attempt = d.broker.prepare(Reason::Shutdown).unwrap();
        d.step();
        assert_eq!(d.broker.blockers(attempt), Ok(vec![t.instance]));
        if closes {
            d.broker.reject(t.instance, Outcome::Cancelled);
        } else {
            d.pass(HOUR);
            assert_eq!(d.ended, [(t.instance, until)]);
        }
        assert_eq!(d.broker.blockers(attempt), Ok(vec![]));
    }
    // After Allow it has 8 seconds from then on, and the shutdown counts those.
    let mut d = desk();
    let t = d.start();
    d.broker.hold(t, d.now + 121 * S).unwrap();
    d.pass(30 * S);
    d.from.insert(t.instance, d.shown);
    let limit = d.now + STARTUP;
    d.broker.hold(t, limit).unwrap();
    d.lock(true);
    d.pass(3 * S);
    d.broker.prepare(Reason::Shutdown).unwrap();
    d.pass(HOUR);
    assert_eq!(d.ended, [(t.instance, limit)]);
}

#[test]
fn many_programs_that_hang_leave_their_places_after_the_return() {
    let mut d = desk();
    // A command line left behind in a terminal starts them while a text console is in front.
    d.on = false;
    let all: Vec<_> = (0..MAX_RUNNING).map(|_| d.start()).collect();
    assert_eq!(d.ask(Intent::Launch), Err(Refusal::Busy));
    d.pass(HOUR);
    assert!(d.asked as u64 <= MAX_RUNNING as u64 * (HOUR / STARTUP + 1));
    for t in &all {
        assert_eq!(d.broker.take(t.id), Some(Outcome::Expired));
    }
    assert_eq!(d.ask(Intent::Launch), Err(Refusal::Busy));
    d.ready(all[3].instance).unwrap();
    d.on = true;
    d.pass(2 * STARTUP);
    assert_eq!(d.ended.len(), MAX_RUNNING - 1);
    assert!(d.runs(all[3].instance));
    d.start();
}

/// `open` tells its caller what became of a file. The time of a request never stands still.
#[test]
fn a_request_has_its_answer_however_long_the_screen_is_away() {
    for intent in [Intent::Documents, Intent::Launch, Intent::Action] {
        for held in [false, true] {
            for lock in [false, true] {
                let mut d = desk();
                let t = d.ask(intent).unwrap();
                let mut until = STARTUP;
                if held {
                    until = 121 * S;
                    d.broker.hold(t, d.now + until).unwrap();
                }
                d.pass(S);
                if lock {
                    d.lock(true)
                } else {
                    d.on = false
                }
                d.pass(until);
                let expected = if lock {
                    Outcome::Cancelled
                } else {
                    Outcome::Expired
                };
                assert_eq!(d.broker.take(t.id), Some(expected));
                // A program that was only started for the request goes with it.
                let gone = d.ended.iter().any(|(i, _)| *i == t.instance);
                assert_eq!(gone, intent != Intent::Launch, "{intent:?} {held} {lock}");
            }
        }
    }
}

#[test]
fn a_slow_windowd_ends_no_program_and_a_lost_one_does() {
    for why in [Error::TimedOut, Error::ShouldWait] {
        let mut d = desk();
        let t = d.start();
        d.refuses = Some(from_error(why));
        d.pass(60 * S);
        assert_eq!(d.ended, []);
        assert!(d.asked < 9);
        d.refuses = None;
        d.pass(STARTUP);
        assert_eq!(d.ended.len(), 1);
        assert_eq!(d.ended[0].0, t.instance);
    }
    // It has no place, or `windowd` has ended its window or is gone.
    for why in [ACCESS_DENIED, NOT_FOUND, from_error(Error::PeerClosed)] {
        let mut d = desk();
        let t = d.start();
        d.refuses = Some(why);
        d.pass(HOUR);
        assert_eq!(d.ended, [(t.instance, 9 * S)]);
    }
}

/// Whatever a program was started for: if it hangs on the open desktop, the log says so.
#[test]
fn a_program_that_hangs_is_named_in_the_log() {
    for intent in [Intent::Launch, Intent::Documents, Intent::Action] {
        let mut d = desk();
        let t = d.ask(intent).unwrap();
        // Its window place came a little after the request.
        d.from.insert(t.instance, 5_000_000);
        d.pass(HOUR);
        assert_eq!(d.told, [t.instance], "{intent:?}");
        assert_eq!(d.ended.len(), 1);
        assert_eq!(d.broker.take(t.id), Some(Outcome::Expired));
    }
    // This one had no time to answer.
    let mut d = desk();
    let t = d.ask(Intent::Documents).unwrap();
    d.pass(3 * S);
    d.lock(true);
    d.pass(HOUR);
    assert_eq!(d.ended.len(), 1);
    assert_eq!(d.broker.take(t.id), Some(Outcome::Cancelled));
    assert_eq!(d.told, []);
    // This one has answered: it is ready. The log-out kept its request from it.
    let mut d = desk();
    let t = d.ask(Intent::Documents).unwrap();
    d.ready(t.instance).unwrap();
    d.broker.prepare(Reason::Logout).unwrap();
    d.pass(HOUR);
    assert_eq!(d.ended.len(), 1);
    assert_eq!(d.told, []);
    // Its first request is over, and another still waits for it.
    let mut d = desk();
    let t = d.ask(Intent::Documents).unwrap();
    d.broker.hold(t, d.now + 20 * S).unwrap();
    let (profile, until) = (d.broker.live[&t.instance].profile, d.now + S);
    let intent = Intent::Documents;
    let other = d
        .broker
        .submit(profile, Some(t.instance), intent, d.now, until, ());
    let other = other.map_err(|(why, _)| why).unwrap();
    d.pass(2 * S);
    assert_eq!(d.broker.take(other.id), Some(Outcome::Expired));
    assert_eq!(d.ended, []);
}

/// All that `appd` does waits for this, so it must stay rare, however many programs start.
#[test]
fn a_windowd_that_hangs_holds_the_loop_up_for_a_sixteenth_of_the_time() {
    for count in [1, 16, MAX_RUNNING] {
        let mut d = desk();
        d.hangs = true;
        let all: Vec<_> = (0..count)
            .map(|_| {
                d.pass(S / 4);
                d.start()
            })
            .collect();
        d.pass(HOUR);
        assert!(
            d.waited <= FRONT_NS * (d.now / STARTUP + 1),
            "{count}: {}",
            d.waited
        );
        assert!(
            d.waited >= FRONT_NS * (HOUR / STARTUP / 2),
            "it is asked again"
        );
        // They go on meanwhile, and one can become ready.
        assert_eq!(d.ended, []);
        d.ready(all[0].instance).unwrap();
        d.hangs = false;
        d.pass(2 * STARTUP);
        assert_eq!(d.ended.len(), count - 1);
        assert!(d.runs(all[0].instance));
        assert_eq!(d.told.len(), count - 1);
    }
}

/// The same for the line in the log: these programs end at once at a shutdown, and nobody is asked first.
#[test]
fn a_windowd_that_hangs_is_told_of_one_program_only() {
    let mut d = desk();
    for _ in 0..MAX_RUNNING {
        d.pass(S / 4);
        d.start();
    }
    d.hangs = true;
    d.broker.prepare(Reason::Shutdown).unwrap();
    d.pass(STARTUP);
    assert_eq!(d.ended.len(), MAX_RUNNING);
    assert_eq!(FRONT_NS, S / 2);
    assert_eq!(d.waited, FRONT_NS);
    // It answers again, and the next one is named.
    d.broker
        .finish(d.broker.preparing().unwrap(), Abort)
        .unwrap();
    d.hangs = false;
    d.pass(STARTUP);
    let t = d.start();
    d.pass(HOUR);
    assert_eq!(d.told, [t.instance]);
}

/// `driver` and `guest.rs` are only built for Sumi, so this reads their text.
fn words(text: &str) -> String {
    let code = text.lines().map(|line| line.split("//").next().unwrap());
    let words: Vec<_> = code.flat_map(str::split_whitespace).collect();
    words.join(" ")
}
#[test]
fn the_driver_asks_windowd_and_tells_it_who_was_late() {
    let driver = words(include_str!("../driver.rs"));
    let step = "fn step(&mut self) -> Result<(), Error> { \
        let until = deadline_after(FRONT_NS); \
        let children = &self.children; \
        let shown = |i| children.get(&i).map_or(Err(NOT_FOUND), |c| c.shown(until)); \
        let now = clock_get(); \
        for i in self.broker.expire(now, shown) { \
        if let Some(c) = self.children.get(&i) { self.broker.tell(now, || c.late(until)) } \
        self.sheet_hangs(i); self.retire(i); }";
    assert!(driver.contains(step));
    assert_eq!(driver.matches("broker.expire(").count(), 1);
    // What `logind` hears of the programs comes after that.
    let (_, run) = driver.split_once("fn run(&mut self)").unwrap();
    let (before, _) = run.split_once("self.report_progress()?;").unwrap();
    assert!(before.contains("loop { self.step()?;"));
    let guest = words(include_str!("../guest.rs"));
    for function in [
        "pub fn shown(&self, until: u64) -> Result<Shown, sumi_proto::Status> { self._lease \
         .as_ref() .ok_or(sumi_proto::ACCESS_DENIED)? .shown(until) }",
        "pub fn late(&self, until: u64) -> Result<(), sumi_proto::Status> { self._lease \
         .as_ref() .ok_or(sumi_proto::ACCESS_DENIED)? .late(until) }",
    ] {
        assert!(guest.contains(function), "{function}")
    }
    let lease = words(include_str!("../admission.rs"));
    for part in [
        "pub fn shown(&self, until: u64) -> Result<Shown, Status> { \
         let mut req = self.binding.encode(Header::new(starting::SHOWN)); \
         let mut bytes = [0; starting::SIZE]; \
         let info = call( raw(&self.connection), &mut req, &[], &mut bytes, &mut [], until, ) \
         .map_err(from_error)?; \
         if info.stamp != self.server || info.handles != 0 { return Err(ACCESS_DENIED); } \
         starting::decode(&bytes[..info.bytes as usize]) }",
        "pub fn late(&self, until: u64) -> Result<(), Status> { \
         request(raw(&self.connection), starting::LATE, self.binding, until)\
         .map_err(from_error)?; Ok(()) }",
    ] {
        assert!(lease.contains(part), "{part}")
    }
}
