//! A person types and clicks without a plan on the desktop and on console 1, while devices,
//! covers and the two programs do what they like. The model knows what was pressed, and
//! checks every event that arrives.
use super::screens::{Screens, inputs};
use super::*;
use crate::state::Phase;
use std::collections::{BTreeMap, BTreeSet};
use sumi_proto::screen::login::{CAP, Kind, Message};
use sumi_proto::window::watch::{CAPTURE, Watch};

const LETTERS: std::ops::Range<u32> = 4..10;

#[derive(Debug)]
struct Press {
    code: u16,
    /// The screen in front as it was pressed, if nothing was over it.
    seen: Option<u8>,
    /// The screen it is for, if it is no key of `dispd`'s own.
    meant: Option<u8>,
    /// The screen in front, if a box over it did not take the key.
    behind: Option<u8>,
    /// The modifiers down that `dispd` was told of.
    mods: u16,
    told: bool,
    /// `dispd` was told of it. For half a second before, its screen was in front with nothing
    /// over it, nothing was pressed or repeated and no letter that hung was let go. And no
    /// other key is down that `dispd` was told of. Letters that hang do not count.
    paused: bool,
}
impl Press {
    /// Whether the line of screen `n` can lack it.
    fn typed_for(&self, n: u8) -> bool {
        self.meant == Some(n) || self.behind == Some(n)
    }
}

/// What is over the screen in front.
#[derive(Clone, Copy, PartialEq)]
struct Front {
    screen: u8,
    prompt: Option<u64>,
    review: bool,
    form: Option<Phase>,
    /// The letters typed in it.
    typed: usize,
}
impl Front {
    fn of(s: &State) -> Self {
        let screen = s.front();
        let form = s.greeter();
        Self {
            screen,
            prompt: s.prompt_id(),
            review: s.reviewing(),
            form: form.as_ref().map(|f| f.phase),
            typed: s.shown_box(screen).map_or(0, |b| b.typed) + form.map_or(0, |f| f.dots),
        }
    }
    /// A form goes on as the same one while `logind` answers.
    fn same(&self, other: &Self) -> bool {
        self.screen == other.screen
            && self.prompt == other.prompt
            && self.review == other.review
            && self.form.is_some() == other.form.is_some()
    }
    /// The form only says what it waits for.
    fn deaf(&self) -> bool {
        matches!(
            self.form,
            Some(Phase::Locking | Phase::Checking | Phase::Linking)
        )
    }
}

/// What the program of one screen has.
#[derive(Default)]
struct End {
    last: Option<u64>,
    told: BTreeSet<(u16, u16)>,
    arrived: BTreeSet<u64>,
    gaps: usize,
}

struct Walk {
    s: State,
    wire: Wire,
    screens: Screens,
    seed: u32,
    now: u64,

    // The keyboard: what is down, and what its decoder in the driver believes.
    down: BTreeSet<u16>,
    decoder: BTreeSet<u16>,
    alive: bool,
    /// The driver's queue is full: events are gone, and a reset will say so.
    dropping: bool,
    /// The key pressed last repeats, next at this time.
    repeats: Option<(u16, u64)>,
    /// Down since before a loss, so `dispd` cannot know of it.
    unknown: BTreeSet<u16>,
    /// When each key was pressed, or last told as a press.
    since: BTreeMap<u16, u64>,

    // The mouse, the same way.
    buttons: BTreeSet<u16>,
    mouse_decoder: BTreeSet<u16>,
    mouse_alive: bool,

    /// Every press of a key.
    presses: BTreeMap<u64, Press>,
    /// The last press or repeat, or the time when a letter that hung was let go, if `dispd`
    /// knew of it.
    active: u64,
    /// The screen in front if nothing is over it, and since when.
    seen: (Option<u8>, u64),
    /// The box in front, since when, and whether the person can have read it: a key came after
    /// half a second in which it was there and none was typed.
    covering: (Front, u64, bool),
    /// The form in front as it was last painted.
    painted: Option<Phase>,
    /// A modifier that waited, or a key that the driver did not tell, when something covered
    /// its screen. That gap has no pause.
    excused: BTreeSet<u64>,
    /// What was in front of a screen, or its program, went away by itself at this time.
    vanished: BTreeMap<u64, u8>,

    epoch: u64,
    ends: BTreeMap<u8, End>,
    vanishes: usize,
    dropped: usize,
}

impl Walk {
    fn new(seed: u32) -> Self {
        let s = signed_in();
        let epoch = epoch(&s);
        let covering = (Front::of(&s), 0, false);
        Self {
            s,
            wire: Wire::default(),
            screens: Screens::default(),
            seed,
            now: 10_000,
            down: BTreeSet::new(),
            decoder: BTreeSet::new(),
            alive: true,
            dropping: false,
            repeats: None,
            unknown: BTreeSet::new(),
            since: BTreeMap::new(),
            buttons: BTreeSet::new(),
            mouse_decoder: BTreeSet::new(),
            mouse_alive: true,
            presses: BTreeMap::new(),
            active: 0,
            seen: (Some(DESKTOP), 0),
            covering,
            painted: None,
            excused: BTreeSet::new(),
            vanished: BTreeMap::new(),
            epoch,
            ends: [1, DESKTOP].map(|n| (n, End::default())).into(),
            vanishes: 0,
            dropped: 0,
        }
    }
    fn next(&mut self, n: u32) -> u32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        self.seed % n
    }
    /// The screen that what is typed now is for.
    fn hears(&self) -> Option<u8> {
        let n = self.s.front();
        let open = match n {
            DESKTOP => self.s.desktop_state().unwrap().enabled,
            _ => !self.s.boxed(n),
        };
        open.then_some(n)
    }
    /// Time goes on, at least a millisecond, so that a time names one event.
    fn rest(&mut self, ms: u64) {
        self.look();
        let end = self.now + ms.max(1);
        while let Some((code, at)) = self.repeats
            && at < end
        {
            self.now = at;
            self.repeats = Some((code, at + 100));
            if self.alive && !self.decoder.contains(&code) {
                self.strike(code);
            } else {
                if !self.hangs(code) {
                    self.active = at;
                }
                self.make(code);
            }
        }
        self.now = end;
    }
    /// Which screen the person sees. Called before the time goes on.
    fn look(&mut self) {
        let seen = self.hears();
        if self.seen.0 != seen {
            self.seen = (seen, self.now);
        }
        let front = Front::of(&self.s);
        if !self.covering.0.same(&front) {
            self.covering = (front, self.now, false);
        }
        self.painted = self.painted.filter(|_| self.painted == front.form);
    }
    /// A letter that has been down for ten seconds is held by nobody.
    fn hangs(&self, code: u16) -> bool {
        let letter = LETTERS.contains(&u32::from(code));
        letter && self.now - self.since[&code] >= 10_000
    }
    /// The keyboard says that `code` is down.
    fn make(&mut self, code: u16) {
        if !self.alive {
            return;
        }
        let value = if self.decoder.insert(code) { 1 } else { 2 };
        if !self.dropping {
            if value == 1 {
                self.unknown.remove(&code);
            }
            event(&mut self.s, self.now, input::KEY, code, value);
        }
    }
    fn press(&mut self, code: u16) {
        self.rest(1);
        if !self.down.insert(code) {
            return;
        }
        self.repeats = Some((code, self.now + 400));
        self.strike(code);
    }
    /// A key goes down, or its repeat is the first that a new decoder hears of it.
    fn strike(&mut self, code: u16) {
        let meant = self.hears();
        let since = self.active.max(self.seen.1);
        let quiet = self.now - since >= 500;
        // Here nobody says since when a prompt or a review can be seen, so it is seen at once.
        let form = self.covering.0.form.is_some();
        let shown = if form { self.covering.1 } else { 0 };
        if self.now - self.active.max(shown) >= 500 {
            self.covering.2 = true;
        }
        self.active = self.now;
        self.since.insert(code, self.now);
        let told = self.alive && !self.dropping;
        if !told {
            self.unknown.insert(code);
        }
        let watching = self.s.watch().is_some();
        let before = Front::of(&self.s);
        self.make(code);
        // Whatever it did there, the box took it, and then takes the next ones too.
        self.covering.2 |= Front::of(&self.s) != before;
        let deaf = before.deaf() || before.form != self.painted;
        let took = self.covering.2 && !deaf || Front::of(&self.s) != before;
        let mut held = crate::keys::Modifiers::default();
        let known: Vec<u16> = self.down.difference(&self.unknown).copied().collect();
        for &code in &known {
            held.update(code, 1);
        }
        let chord = held.bits() & (mods::CTRL | mods::ALT);
        let own = crate::keys::own_key(code, held.bits(), false).is_some()
            || meant == Some(DESKTOP)
                && held.bits() == mods::CTRL | mods::ALT
                && [LOCK, LINK].contains(&code)
            || watching && code == usage::ESCAPE && chord == mods::CTRL | mods::ALT;
        let press = Press {
            code,
            seen: meant,
            meant: meant.filter(|_| !own),
            behind: (meant.is_none() && !took && !own && code < usage::LEFT_CTRL)
                .then_some(before.screen),
            mods: held.bits(),
            told,
            paused: told && quiet && known.iter().all(|&k| k == code || self.hangs(k)),
        };
        self.presses.insert(self.now * MS, press);
    }
    fn release(&mut self, code: u16) {
        self.rest(1);
        if !self.down.remove(&code) {
            return;
        }
        // `dispd` knew of it.
        if !self.unknown.contains(&code) && self.hangs(code) {
            self.active = self.now;
        }
        self.unknown.remove(&code);
        if self.repeats.is_some_and(|(c, _)| c == code) {
            self.repeats = None;
        }
        if self.alive && self.decoder.remove(&code) && !self.dropping {
            event(&mut self.s, self.now, input::KEY, code, 0);
        }
    }
    fn release_all(&mut self) {
        for code in self.down.clone() {
            self.release(code);
        }
    }
    /// A packet of the mouse holds a movement and all buttons.
    fn mouse(&mut self) {
        self.rest(1);
        if !self.mouse_alive {
            return;
        }
        let by = self.next(21) as i32 - 10;
        event(&mut self.s, self.now, input::REL, 0, by);
        for button in 1..=3 {
            let down = self.buttons.contains(&button);
            if down != self.mouse_decoder.contains(&button) {
                if down {
                    self.mouse_decoder.insert(button);
                } else {
                    self.mouse_decoder.remove(&button);
                }
                event(&mut self.s, self.now, input::BUTTON, button, down.into());
            }
        }
    }
    fn keyboard_dies(&mut self) {
        self.alive = false;
        self.dropping = false;
        self.unknown = self.down.clone();
        self.device(|s, now| s.device_closed(false, now));
    }
    /// A device is lost or comes back. That ends a review and the form for a link.
    fn device(&mut self, does: impl FnOnce(&mut State, u64)) {
        let covered = |s: &State| s.reviewing() || s.front() == DESKTOP && s.protected();
        let before = covered(&self.s);
        does(&mut self.s, self.now * MS);
        if before && !covered(&self.s) {
            self.vanish();
        }
    }
    /// What the person typed for is not there any more, and they did not close it.
    fn vanish(&mut self) {
        self.look();
        self.vanished.insert(self.now * MS, self.s.front());
        // The next key has a time of its own.
        self.now += 1;
    }
    fn keyboard_returns(&mut self) {
        self.alive = true;
        self.decoder.clear();
        self.device(|s, now| s.device_opened(false, now));
    }
    /// The driver's queue has room again.
    fn reset_comes(&mut self) {
        self.dropping = false;
        self.unknown = self.down.clone();
        let reset = input::DeviceMessage::Reset(input::InputReset { generation: 1 });
        self.device(|s, now| {
            s.clock(now);
            s.device_message(reset, false)
        });
    }
    /// Something other than a loss takes what waits.
    fn cover(&mut self, by: impl FnOnce(&mut State)) {
        self.excuse_modifiers();
        if self.dropping || !self.alive {
            let untold = self.presses.iter().filter(|(_, press)| !press.told);
            self.excused.extend(untold.map(|(at, _)| *at));
        }
        by(&mut self.s);
    }
    /// The modifiers that wait can go without a pause: alone they type nothing.
    fn excuse_modifiers(&mut self) {
        let mut waiting = self.waiting();
        waiting.retain(|at| self.presses[at].code >= usage::LEFT_CTRL);
        self.excused.extend(waiting);
    }
    /// The presses that `dispd` keeps for the two programs.
    fn waiting(&mut self) -> Vec<u64> {
        let mut waiting = self.screens.waiting(&mut self.s, 101);
        let desktop = self.s.desktop.input.iter();
        let presses = desktop.filter(|e| e.kind == input::KEY && e.value == 1);
        waiting.extend(presses.map(|e| e.time_ns));
        waiting
    }
    /// The prompts and the review go, and nobody closed them.
    fn withdraw(&mut self) {
        let front = self.s.front();
        let covered = self.s.boxed(front) || self.s.reviewing();
        self.s.clock(self.now * MS);
        for n in [1, DESKTOP] {
            self.s.prompt_gone(u64::from(n));
            self.s.prompt_gone(u64::from(n) + 10);
        }
        self.s.cancel_review();
        if covered {
            self.vanish();
        }
    }
    /// The person asks for the lock or the form for a link, or a program locks.
    fn form_comes(&mut self) {
        let by = self.next(3) as usize;
        if by == 0 {
            self.cover(|s| logind(s, Kind::RequestLock));
            return;
        }
        self.release_all();
        self.press(usage::LEFT_CTRL);
        self.press(usage::LEFT_ALT);
        self.excuse_modifiers();
        self.press([LOCK, LINK][by - 1]);
        let front = Front::of(&self.s);
        if front.form.is_some() {
            // They wait for it, and for nothing else.
            self.covering = (front, self.now, true);
        }
        self.release_all();
    }
    /// The form is on the screen.
    fn paint(&mut self) {
        let Some(phase) = Front::of(&self.s).form else {
            return;
        };
        self.s.login_drawn();
        if self.s.login_displayed(phase, self.now * MS) {
            self.painted = Some(phase);
        }
    }
    /// `logind` answers what it was asked.
    fn answer(&mut self) {
        // What was behind the form is on the screen again now.
        self.s.clock(self.now * MS);
        let _ = self.s.login_message(&mut [0; CAP]);
        match Front::of(&self.s).form {
            Some(Phase::Locking) => logind(&mut self.s, Kind::Locked),
            Some(Phase::Checking) => logind(&mut self.s, Kind::Accepted),
            Some(Phase::Linking) => logind(&mut self.s, Kind::Linked),
            _ => {}
        }
        let _ = self.s.login_message(&mut [0; CAP]);
    }
    /// The person does what the form asks for: a password, or no console.
    fn fill_in(&mut self) {
        let keys: &[u16] = match Front::of(&self.s).form {
            Some(Phase::Link) if self.next(2) == 0 => &[0x27],
            Some(Phase::Link | Phase::LinkFailed) => &[usage::ESCAPE],
            Some(_) => &[LETTERS.start as u16, usage::ENTER],
            None => &[],
        };
        for &code in keys {
            self.press(code);
            self.release(code);
        }
    }
    fn uncover(&mut self) {
        self.withdraw();
        self.go(DESKTOP);
    }
    fn go(&mut self, n: u8) {
        let now = self.now * MS;
        self.cover(|s| s.switch(n, now));
    }
    /// The program of screen `n` ends, and a new one takes its place.
    fn replace(&mut self, n: u8) {
        let front = self.s.front();
        self.s.clock(self.now * MS);
        self.screens.act(&mut self.s);
        if n == DESKTOP {
            self.s.retire_desktop();
            self.s.register_desktop().unwrap();
            self.epoch = 0;
            // The new one comes to the front only by a key.
            self.vanished.retain(|_, screen| *screen != DESKTOP);
        } else {
            self.s.detach(101).unwrap();
            self.screens.act(&mut self.s);
            self.screens.gone(101);
            assert_eq!(self.s.attach(101, 1, ticket(1)), OK);
        }
        if front == n {
            self.vanish();
        }
        let mine = self.presses.iter().filter(|(_, p)| p.typed_for(n));
        self.excused.extend(mine.map(|(at, _)| *at));
        self.ends.get_mut(&n).unwrap().told.clear();
    }
    fn step(&mut self) {
        match self.next(100) {
            0..40 => {
                let code = LETTERS.start + self.next(LETTERS.len() as u32);
                self.press(code as u16);
                if self.next(8) != 0 {
                    self.release(code as u16);
                }
            }
            40..46 => {
                let keys = [usage::LEFT_SHIFT, usage::LEFT_CTRL, usage::LEFT_ALT];
                let code = keys[self.next(3) as usize];
                self.press(code);
            }
            46..54 => self.release_all(),
            54..60 => self.mouse(),
            60..64 => {
                let button = 1 + self.next(3) as u16;
                if !self.buttons.remove(&button) {
                    self.buttons.insert(button);
                }
                self.mouse();
            }
            64 if self.alive => self.keyboard_dies(),
            65..69 if !self.alive => self.keyboard_returns(),
            69 if self.alive => self.dropping = true,
            70..73 if self.dropping => {
                self.reset_comes();
            }
            73 if self.mouse_alive => {
                self.mouse_alive = false;
                self.device(|s, now| s.device_closed(true, now));
            }
            74..77 if !self.mouse_alive => {
                self.mouse_alive = true;
                self.mouse_decoder.clear();
                self.device(|s, now| s.device_opened(true, now));
            }
            77 => {
                self.go(1);
                // Its program can be behind for as long as the person is there.
                if self.next(2) == 0 {
                    self.screens.act(&mut self.s);
                    self.screens.stall(101);
                }
            }
            78 if self.hears().is_some() => {
                let id = u64::from(self.s.front());
                let two = self.next(3) == 0;
                self.cover(|s| {
                    s.prompt(id, &[0; 16], asked());
                    if two {
                        s.prompt(id + 10, &[0; 16], asked());
                    }
                });
            }
            79 => self.cover(|s| {
                let _ = s.review(snow(), (9, 18));
            }),
            80 => {
                // By its keys, if `dispd` knows of them.
                self.release_all();
                self.press(usage::LEFT_CTRL);
                self.press(usage::LEFT_ALT);
                self.excuse_modifiers();
                let to = [usage::F1, usage::F6][self.next(2) as usize];
                self.press(to);
                self.release_all();
            }
            81 => self.uncover(),
            82 => self.withdraw(),
            83..85 => {
                // The person closes what is there, or types this for what is not.
                if let Some(view) = self.s.review_view() {
                    view.arm(1);
                }
                if self.s.watch().is_some() {
                    // Escape can end that.
                    self.excuse_modifiers();
                }
                let code = [usage::ESCAPE, usage::ENTER][self.next(2) as usize];
                self.press(code);
                self.release(code);
            }
            85 => match self.next(6) {
                0 => self.replace(DESKTOP),
                1 => self.replace(1),
                2 | 3 if self.hears() == Some(DESKTOP) => {
                    let watch = Watch {
                        operation: CAPTURE,
                        generation: 2,
                        owner: 7,
                        target: 8,
                    };
                    self.s.begin_watch(55, watch);
                    if self.next(2) == 0 {
                        // The person ends it by its keys, and types on.
                        self.release_all();
                        self.press(usage::LEFT_CTRL);
                        self.press(usage::LEFT_ALT);
                        self.excuse_modifiers();
                        self.press(usage::ESCAPE);
                        self.release_all();
                        self.press(LETTERS.start as u16);
                        self.release(LETTERS.start as u16);
                    }
                }
                _ => {
                    self.excuse_modifiers();
                    self.s.clock(self.now * MS);
                    self.s.stop_owner(55);
                }
            },
            86 if self.next(4) == 0 => {
                // The wheel alone fills the room.
                if self.s.front() == 1 {
                    self.screens.stall(101);
                }
                for _ in 0..=ROOM {
                    self.rest(1);
                    if self.mouse_alive {
                        event(&mut self.s, self.now, input::REL, 2, 1);
                    }
                }
            }
            86 if self.mouse_alive => {
                // A letter is down until it counts as hanging, and something is lost meanwhile.
                self.press(LETTERS.start as u16);
                self.rest(2000);
                self.mouse_alive = false;
                self.device(|s, now| s.device_closed(true, now));
                self.rest(9000);
                self.release(LETTERS.start as u16);
            }
            87..90 => {
                self.wire.room = usize::MAX;
                self.flush();
                self.wire.room = 0;
                self.read();
            }
            90 => self.settle(),
            91 if self.hears() == Some(DESKTOP) => self.form_comes(),
            91 | 92 => self.fill_in(),
            93 | 94 => self.answer(),
            _ => {
                let rests = [30, 100, 300, 480, 499, 500, 520, 900, 1900, 2500];
                let ms = rests[self.next(10) as usize];
                self.rest(ms);
            }
        }
        let pause = self.next(60);
        self.rest(pause.into());
        if self.next(3) == 0 {
            self.wire.room = self.next(3) as usize;
        }
        if self.next(2) == 0 {
            self.paint();
        }
        self.flush();
    }
    /// After a rest with nothing held and everything well, the first key counts.
    fn settle(&mut self) {
        self.withdraw();
        let front = [1, DESKTOP][self.next(2) as usize];
        self.go(front);
        self.release_all();
        if self.dropping {
            self.reset_comes();
        }
        if !self.alive {
            self.keyboard_returns();
        }
        for _ in 0..8 {
            self.paint();
            self.rest(600);
            self.fill_in();
            self.answer();
        }
        assert_eq!(self.hears(), Some(front));
        self.wire.room = usize::MAX;
        self.flush();
        self.read();
        self.rest(2100);
        for code in LETTERS {
            self.press(code as u16);
            let at = self.now * MS;
            self.release(code as u16);
            self.flush();
            self.read();
            assert!(
                self.ends[&front].arrived.contains(&at),
                "a key after a long rest is gone"
            );
        }
        self.wire.room = 0;
    }
    fn flush(&mut self) {
        self.screens.act(&mut self.s);
        let _ = self.wire.flush(&mut self.s);
        for got in std::mem::take(&mut self.wire.got) {
            match got {
                Got::State(state) => {
                    assert!(state.epoch > self.epoch);
                    self.epoch = state.epoch;
                    self.ends.get_mut(&DESKTOP).unwrap().told.clear();
                }
                Got::Input(batch) => {
                    assert_eq!(batch.epoch, self.epoch);
                    for e in batch.input.events {
                        self.check(DESKTOP, e)
                    }
                }
            }
        }
    }
    /// Console 1 reads what is there.
    fn read(&mut self) {
        for e in inputs(&self.screens.drain(&mut self.s, 101)) {
            self.check(1, e)
        }
    }
    fn check(&mut self, n: u8, e: ScreenInput) {
        let end = self.ends.get_mut(&n).unwrap();
        let control = (e.kind, e.code);
        match (e.kind, e.value) {
            (input::REL, _) => return,
            // A console is not told that a button is up when it leaves the front.
            (input::BUTTON, _) if n == 1 => return,
            (_, 1) => assert!(end.told.insert(control), "pressed twice: {e:?}"),
            (_, 2) => assert!(end.told.contains(&control), "a repeat alone: {e:?}"),
            // A console gets the release of a press that was thrown away too.
            _ => assert!(
                end.told.remove(&control) || n == 1,
                "a release alone: {e:?}"
            ),
        }
        if (e.kind, e.value) != (input::KEY, 1) {
            return;
        }
        let Some(press) = self.presses.get(&e.time_ns) else {
            panic!("a repeat came as a press: {e:?}")
        };
        assert!(end.last.is_none_or(|last| last <= e.time_ns));
        assert!(
            press.meant == Some(n) && press.code == e.code,
            "{press:?} {e:?}"
        );
        assert_eq!(e.mods, press.mods, "{press:?} {e:?}");
        let since = end.arrived.last().map_or(0, |last| last + 1);
        let gone = self
            .presses
            .range(since..e.time_ns)
            .rfind(|(at, press)| press.typed_for(n) && !self.excused.contains(at));
        if let Some((gone, press)) = gone {
            end.gaps += 1;
            self.dropped += usize::from(press.behind.is_some());
            let mut later = self.presses.range(gone + 1..=e.time_ns);
            let paused = later.any(|p| p.1.paused && p.1.seen == Some(n));
            assert!(paused, "{e:?} after a gap at {gone}: {press:?}");
        }
        let mut vanished = self.vanished.range(since..e.time_ns);
        if let Some((gone, _)) = vanished.rfind(|v| *v.1 == n) {
            self.vanishes += 1;
            let mut later = self.presses.range(gone + 500 * MS..=e.time_ns);
            let paused = later.any(|p| p.1.paused && p.1.seen == Some(n));
            assert!(paused, "{e:?} after {gone}");
        }
        end.arrived.insert(e.time_ns);
        end.last = Some(e.time_ns);
    }
}

const LOCK: u16 = 0x0f;
const LINK: u16 = 0x0a;

/// A user is at work on the desktop.
fn signed_in() -> State {
    let mut s = attached(false);
    s.require_login();
    s.register_desktop().unwrap();
    logind(&mut s, Kind::Ready);
    s.switch(DESKTOP, 0);
    s.login_painted();
    line(&mut s, 1000, [4, usage::ENTER, 5, usage::ENTER]);
    s.login_message(&mut [0; CAP]).unwrap();
    logind(&mut s, Kind::Accepted);
    assert!(!s.protected());
    s.sent_state();
    s.take();
    s
}
/// `logind` says `kind`, in answer to whatever it was asked last.
fn logind(s: &mut State, kind: Kind) {
    let mut serials = 0..10_000;
    assert!(serials.any(|serial| {
        let mut message = Message::signal(kind, serial);
        if kind == Kind::Accepted {
            message.name = "a";
            message.ticket = [9; 16];
        }
        s.login_reply(message).unwrap()
    }));
}

#[test]
fn no_walk_finds_a_key_behind_a_gap_without_a_pause() {
    let (mut gaps, mut arrived) = ([0; 2], [0; 2]);
    let (mut vanishes, mut dropped) = (0, 0);
    for seed in 1..=300 {
        let mut walk = Walk::new(0x9e37_79b1_u32.wrapping_mul(seed));
        for _ in 0..400 {
            walk.step();
        }
        walk.settle();
        for (i, n) in [1, DESKTOP].iter().enumerate() {
            gaps[i] += walk.ends[n].gaps;
            arrived[i] += walk.ends[n].arrived.len();
        }
        vanishes += walk.vanishes;
        dropped += walk.dropped;
    }
    // The walk goes where it should.
    assert!(gaps.iter().all(|&n| n > 300), "{gaps:?} gaps");
    assert!(arrived.iter().all(|&n| n > 5_000), "{arrived:?} presses");
    assert!(vanishes > 300, "{vanishes} things went by themselves");
    assert!(dropped > 150, "{dropped} keys that a box did not take");
}
