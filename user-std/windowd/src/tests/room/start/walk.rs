//! Thousands of random evenings. The rule: a key typed after Super+Space never
//! reaches a window that the person has not chosen after it. What a choice is,
//! this says for itself, by what the person and the programs do.
use super::*;

/// One number out of many, the same in each run.
pub(super) struct Dice(pub(super) u32);
impl Dice {
    pub(super) fn roll(&mut self, n: u32) -> u32 {
        // Xorshift: `random` in the other tests has short cycles in its low bits.
        let x = &mut self.0;
        *x ^= *x << 13;
        *x ^= *x >> 17;
        *x ^= *x << 5;
        (*x >> 4) % n
    }
}
struct Walk {
    s: Stage,
    dice: Dice,
    /// `windowd` forgets each loss at once. The pause after one would hide a key
    /// that goes to the wrong window. The other half of the walks has the pause.
    forgets: bool,
    /// Super+Space was the last choice, and when.
    pressed: bool,
    since: u64,
    /// The newest picture before it. A later one is on the screen: it shows.
    older: u64,
    shown: bool,
    /// Nobody had the key, or the sheet ended in the wait. Until then the press
    /// is for whoever binds it.
    owed: u64,
    /// Without a sheet: when the window in front has the keys again.
    until: u64,
    /// Who had the keys before the press, and whether there was any window.
    before: (Option<u64>, bool),
    /// What the sheet had drawn before it had the key.
    first: u64,
    /// The switcher was told to choose, since the press.
    accepted: bool,
    /// Answers that it owes. An older one can be refused before the last.
    answers: u32,
    accepted_at: u64,
    /// The bar was clicked, and nothing typed since.
    bar: bool,
    /// Presses that must reach no window but the sheet, by their time.
    barred: std::collections::BTreeSet<u64>,
    /// How much of `got` was looked at.
    seen: usize,
    down: std::collections::BTreeSet<(u64, u16)>,
    newest: BTreeMap<u64, u64>,
    next: u64,
    locked: bool,
    enabled: bool,
    log: Vec<String>,
    /// How often a letter that waited reached the sheet, and one was barred.
    waited: usize,
    /// How often the hand opened the sheet while the launcher was open, or the
    /// switcher had still to answer.
    hands: usize,
}
impl Walk {
    fn new(seed: u32) -> Self {
        let mut w = World::empty();
        w.open(1, frame(101, 387, 703, 481));
        w.open(2, frame(603, 501, 333, 149));
        w.open(3, frame(777, 400, 801, 550));
        let mut s = Stage::of(w);
        s.w.d.set_motion(!seed.is_multiple_of(3));
        s.w.d.lease(false);
        s.bind_switcher();
        let mut walk = Self {
            s,
            dice: Dice(seed.wrapping_mul(0x9e37_79b9) | 1),
            forgets: seed.is_multiple_of(2),
            pressed: false,
            since: 0,
            older: 0,
            shown: false,
            owed: 0,
            until: 0,
            before: (None, false),
            first: 0,
            accepted: false,
            answers: 0,
            accepted_at: 0,
            bar: false,
            barred: Default::default(),
            seen: 0,
            down: Default::default(),
            newest: Default::default(),
            next: 20,
            locked: false,
            enabled: true,
            log: vec![],
            waited: 0,
            hands: 0,
        };
        if walk.dice.roll(4) != 0 {
            walk.begin();
        }
        walk
    }
    fn owner(&self) -> bool {
        self.s.w.copies.contains_key(&ID)
    }
    fn begin(&mut self) {
        self.s.w.owner();
        self.s.w.d.lease(true);
        self.locked = false;
        self.s.asked = false;
        self.s.draws = self.dice.roll(3) != 0;
        let position = [CLOSED, WINDOW][self.dice.roll(2) as usize];
        if self.s.w.try_go(position, 60).is_err() {
            return self.end();
        }
        if self.dice.roll(3) != 0 {
            // A new window, or a closed sheet. The first takes the keys.
            self.s.draw();
        }
        self.first = self.s.commit;
        if self.dice.roll(4) != 0 {
            // Refused if the launcher has the key.
            let _ = self.s.bind();
        }
    }
    fn end(&mut self) {
        self.s.end();
        self.locked = false;
    }
    fn open(&self) -> bool {
        self.s.w.d.spaces.open_sheet().is_some()
    }
    fn waits(&self) -> bool {
        self.pressed && !self.shown
    }
    fn chose(&mut self) {
        self.pressed = false;
    }
    /// A press that brings no sheet is over after a while.
    fn expire(&mut self, now: u64) {
        if self.older == u64::MAX && self.enabled && now >= self.until {
            self.chose();
        }
    }
    /// The sheet has closed, and the person chose nothing since the press. That
    /// is no choice either: the keys are where they were before it.
    fn closed(&mut self) {
        self.chose();
        let d = &self.s.w.d;
        match self.before {
            (Some(id), _) if id != ID && d.on_desktop(id) => {
                let has = d.keys().map(|id| d.spaces.root(id));
                assert_eq!(has, Some(d.spaces.root(id)), "gives back");
            }
            (None, true) => assert_eq!(d.keys(), None, "gives nobody the keys"),
            _ => {}
        }
    }
    /// The sheet is drawn and in front, whoever has the keys.
    fn covered_by_sheet(&self) -> bool {
        self.open() && self.s.w.d.on_desktop(ID)
    }
    /// And it came by the press.
    fn covered_by_press(&self) -> bool {
        self.covered_by_sheet() && self.older != u64::MAX
    }
    fn window(&mut self) -> u64 {
        let all: Vec<u64> = self.s.w.copies.keys().copied().collect();
        let all: Vec<u64> = all.into_iter().filter(|id| *id != ID).collect();
        if all.is_empty() {
            return 1;
        }
        all[self.dice.roll(all.len() as u32) as usize]
    }
    fn press(&mut self, code: u16, value: i32, mods: u16) {
        // The event has the next millisecond.
        let at = self.s.now + MS;
        self.expire(at);
        if value == 1 {
            self.bar &= !self.enabled;
            if self.pressed && !self.accepted {
                self.barred.insert(at);
            }
        }
        self.s.event(KEY, code, value, mods);
    }
    /// A request that leaves the keys where they are can lose the release of one
    /// that is down, with a sheet or without. That is older than the sheet, and
    /// not looked at here.
    fn lift(&mut self) {
        if self.s.w.d.controls.hold.is_none() {
            for code in self.s.fingers.clone() {
                self.s.event(KEY, code, 0, 0);
            }
        }
    }
    fn super_space(&mut self) {
        let by = self.s.w.d.controls.starter();
        let ours = by.is_none() || by == self.s.w.d.spaces.sheet_id();
        let open = by.is_some() && self.open() && !self.locked;
        if !self.enabled {
            return self.press(SPACE, 1, mods::SUPER);
        }
        let closes = ours && self.space(open, self.s.now + MS);
        self.press(SPACE, 1, mods::SUPER);
        self.press(SPACE, 0, mods::SUPER);
        if closes {
            self.closed();
        }
    }
    /// What a press at this time means, if it is not for the launcher. True: it
    /// closes the sheet, and nothing was chosen since it opened.
    fn space(&mut self, open: bool, at: u64) -> bool {
        let closes = open && self.pressed;
        self.pressed = !open;
        self.since = at;
        self.accepted = false;
        self.older = self.s.commit;
        self.shown = false;
        self.owed = 0;
        if self.s.w.d.controls.starter().is_none() || self.locked {
            self.older = u64::MAX;
            self.owed = at + 10 * S;
            self.until = self.owed;
        }
        closes
    }
    /// Someone who types fast, or a `windowd` that comes late: letters, the key
    /// and Escape in one message.
    fn burst(&mut self) {
        let by = self.s.w.d.controls.starter();
        let ours = by.is_none() || by == self.s.w.d.spaces.sheet_id();
        let mut open = by.is_some() && !self.locked && self.open();
        // As a window it comes forward, and the key never closes it.
        let window = self.s.w.d.spaces.sheet_position() == Some(WINDOW);
        let opens = by.is_some() && !self.locked && !window;
        // Whether what had the keys before the press can have them again.
        let here = |id: &u64| self.s.w.d.on_desktop(*id);
        let others = || {
            self.s
                .w
                .copies
                .keys()
                .filter(|id| ![ID, PANEL_ID].contains(id))
        };
        let back = match self.before {
            (Some(id), _) => here(&id),
            _ => others().any(here),
        };
        // The key was pressed in this message, and closed or undone by it.
        let (mut here, mut closed) = (false, false);
        let mut events: Vec<(u16, u16, i32, u16)> = vec![];
        for _ in 0..2 + self.dice.roll(5) {
            let at = self.s.now + MS * (events.len() as u64 + 1);
            let code = 4 + self.dice.roll(26) as u16;
            let last = events.iter().rev().find(|e| e.1 == code);
            let down = last.map_or(self.s.fingers.contains(&code), |e| e.2 == 1);
            let mut key = |code, mods| {
                events.extend([(KEY, code, 1, mods), (KEY, code, 0, mods)]);
            };
            match self.dice.roll(4) {
                0 | 1 if ours && self.enabled => {
                    if closed && !(back && !window) {
                        // The keys went to another window than before the last
                        // press, and this one starts from there.
                        self.before = (Some(ID), false);
                    }
                    closed = self.space(open, at);
                    open = opens && !open;
                    here = true;
                    key(SPACE, mods::SUPER);
                }
                2 if here && self.pressed => {
                    self.chose();
                    (open, closed) = (false, true);
                    key(ESCAPE, 0);
                }
                _ if down => events.push((KEY, code, 0, 0)),
                _ => {
                    if self.pressed && !self.accepted {
                        self.barred.insert(at);
                    }
                    key(code, 0);
                    if self.dice.roll(4) == 0 {
                        events.pop();
                    }
                }
            }
        }
        self.bar &= !self.enabled || events.iter().all(|e| e.2 == 0);
        self.log.push(format!("{events:?} "));
        self.s.events(&events);
        if closed {
            self.closed();
        }
    }
    /// The switcher, and the choice in it.
    fn switch(&mut self) {
        let told = self.s.told.len();
        self.press(TAB, 1, mods::SUPER);
        self.press(TAB, 0, mods::SUPER);
        self.press(0xe3, 0, 0);
        if self.s.told[told..].iter().any(|t| t.1 == ACCEPT) {
            self.accepted = true;
            self.answers += 1;
            self.accepted_at = self.s.now - MS;
        }
    }
    /// Whether a press on `on` is for nobody: it took the edge, or that is the sheet
    /// on its way out.
    fn unheard(&self, on: Option<u64>) -> bool {
        self.s.w.d.pulling() || on == Some(ID) && self.s.at() == CLOSED
    }
    /// The person takes the edge of a closed sheet's desktop, does something else with
    /// the keys, drags it down, types, and lets go of it or drags it back. Only the
    /// first line of the sheet is a choice, the same as the key, and so is the end.
    fn pull(&mut self) {
        self.s.point(1900, 2);
        let on = self.s.over(1900, 2);
        let commit = self.s.commit;
        self.s.button(true);
        if !self.s.w.d.pulling() {
            // The empty desk, a window, or the open sheet above its edge.
            if self.enabled && !self.unheard(on) {
                self.accepted = false;
                if on != Some(ID) || self.older == u64::MAX {
                    self.chose();
                }
            }
            return self.s.button(false);
        }
        for _ in 0..self.dice.roll(3) {
            match self.dice.roll(5) {
                0 | 1 => {
                    let code = 4 + self.dice.roll(26) as u16;
                    if !self.s.fingers.contains(&code) {
                        self.press(code, 1, 0);
                        self.press(code, 0, 0);
                    }
                }
                2 => self.super_space(),
                3 if self.s.w.d.choosing(LAUNCHER) => self.s.launcher_shows(),
                _ => self.switch(),
            }
            self.log.push("in the hand ".into());
            self.follow(commit);
            self.look();
        }
        // The key can have opened the sheet, and then the hand has nothing any more.
        let drags = self.s.w.d.pulling() && !self.open();
        if self.dice.roll(6) != 0 && drags {
            self.hands += usize::from(self.accepted || self.s.w.d.choosing(LAUNCHER));
            if self.s.w.d.controls.hold.is_none() {
                let window = self.s.w.d.front().is_some();
                self.before = (self.s.w.d.keys(), window);
            }
            self.accepted = false;
            self.older = self.s.commit;
            self.s.pull(60 + self.dice.roll(400) as i32);
            assert!(!self.s.w.d.choosing(LAUNCHER), "the launcher closes");
            assert!(self.open() && self.s.w.d.pulling());
            self.pressed = true;
            self.since = self.s.now - MS;
            self.shown = false;
            self.owed = 0;
            for _ in 0..self.dice.roll(3) {
                let code = 4 + self.dice.roll(26) as u16;
                if !self.s.fingers.contains(&code) {
                    self.press(code, 1, 0);
                    self.press(code, 0, 0);
                }
            }
        }
        if self.s.w.d.pulling() && self.dice.roll(4) == 0 {
            self.switch();
        }
        let back = self.s.w.d.pulling() && self.dice.roll(3) == 0;
        let shuts = back && self.open();
        if back {
            self.s.pull(-900);
        }
        self.s.button(false);
        if shuts {
            self.accepted = false;
            assert!(!self.open());
            if self.pressed {
                self.closed();
            }
        }
    }
    fn click(&mut self) {
        let (x, y) = if self.dice.roll(4) == 0 {
            (900, 1065)
        } else {
            (self.dice.roll(1920), self.dice.roll(1080))
        };
        let on = self.s.over(x, y);
        self.log.push(format!("on {on:?} at {x} {y} "));
        self.s.w.d.scene.as_mut().unwrap().x = x;
        self.s.w.d.scene.as_mut().unwrap().y = y;
        self.s.event(BUTTON, 1, 1, 0);
        if self.enabled && !self.unheard(on) {
            // Whoever clicks does not wait for the switcher any more.
            self.accepted = false;
            let bar = on.is_none() && y >= 1050 && self.s.w.d.on_desktop(PANEL_ID);
            if bar || on == Some(PANEL_ID) {
                self.bar = self.pressed;
            } else if on.is_none_or(|id| self.s.w.d.spaces.root(id) != ID) || self.older == u64::MAX
            {
                self.chose();
            }
        }
        self.s.event(BUTTON, 1, 0, 0);
    }
    /// After each step. `commit` was the newest picture before it.
    fn follow(&mut self, commit: u64) {
        self.locked &= self.owner();
        if !self.pressed {
            return;
        }
        if self.older != u64::MAX && !self.owner() {
            self.older = u64::MAX;
            self.until = self.s.ended + 10 * S;
            self.owed = if self.shown { 0 } else { self.until };
            self.shown = false;
        }
        let d = &self.s.w.d;
        let sheet = d.spaces.sheet_id().is_some() && d.controls.starter() == d.spaces.sheet_id();
        if self.older == u64::MAX && sheet && self.enabled && !self.locked && self.s.now < self.owed
        {
            self.older = commit.max(self.first);
            self.owed = 0;
        }
        self.expire(self.s.now);
    }
    fn step(&mut self) {
        if self.forgets {
            self.s.w.d.forget_loss();
        }
        let commit = self.s.commit;
        // A shortcut that changes nothing is no choice for `windowd`.
        if !self.pressed && self.s.w.d.controls.hold.is_none() {
            let d = &self.s.w.d;
            // A sheet in front can go by a press, and hides what is behind it.
            let window = d.front().is_some_and(|id| d.spaces.root(id) != ID);
            self.before = (d.keys(), window);
        }
        let what = self.dice.roll(32);
        self.log.push(format!("{what} at {}", self.s.now / MS));
        match what {
            0..=5 => {
                let code = 4 + self.dice.roll(26) as u16;
                // One that is still down goes up, which can be much later.
                let down = self.s.fingers.contains(&code);
                if !down {
                    self.press(code, 1, 0);
                }
                if down || self.dice.roll(4) != 0 {
                    self.press(code, 0, 0);
                }
            }
            6..=8 => self.super_space(),
            9 => {
                // Undoes the press while nothing shows.
                let menu = self.s.w.d.menu_open();
                let chooser = self.s.w.d.chooser_deadline() != u64::MAX;
                let answer = self.accepted && self.s.now + MS <= self.accepted_at + 2 * S;
                let undone = self.enabled && self.waits() && !menu && !chooser && !answer;
                if undone {
                    self.chose();
                }
                self.press(ESCAPE, 1, 0);
                self.press(ESCAPE, 0, 0);
                if undone {
                    self.closed();
                }
            }
            10 => {
                self.press(ENTER, 1, 0);
                self.press(ENTER, 0, 0);
            }
            11 => {
                if self.enabled && self.s.w.d.controls.starter().is_some() && self.dice.roll(3) == 0
                {
                    let menu = self.s.w.d.menu_open();
                    let told = self.s.told.len();
                    self.press(ENTER, 1, mods::SUPER);
                    self.press(ENTER, 0, mods::SUPER);
                    if !menu && self.s.told[told..].iter().any(|t| t.1 == TERMINAL) {
                        self.chose();
                    }
                }
            }
            12 | 13 => self.click(),
            14 => self.switch(),
            15 => {
                let to = self.window();
                let done = self.s.activate(SWITCHER, to).is_ok();
                self.answers = self.answers.saturating_sub(1);
                if done && self.accepted {
                    self.chose();
                }
                self.accepted &= !done && self.answers > 0;
            }
            16 => {
                let to = self.window();
                let done = self.s.activate(PANEL_ID, to).is_ok();
                if done && self.bar {
                    self.chose();
                }
                self.bar &= !done;
            }
            17 => {
                // A program, or one that is started again.
                self.lift();
                let to = self.window();
                if self.dice.roll(2) == 0 {
                    let _ = self.s.activate(9999, to);
                } else if self.s.w.d.reopen_bound(&self.s.w.l, 7, to).is_ok() && self.bar {
                    self.chose();
                    self.bar = false;
                }
                self.s.turn();
            }
            18 => {
                if self.enabled && !self.s.w.d.menu_open() {
                    self.accepted = false;
                    if !self.covered_by_press() {
                        self.chose();
                    }
                }
                let key = 0x1e + self.dice.roll(3) as u16;
                self.press(key, 1, mods::SUPER);
                self.press(key, 0, mods::SUPER);
            }
            19 => {
                if self.s.w.copies.len() < 6 && self.enabled {
                    let id = self.next;
                    self.next += 1;
                    self.s.w.open(id, frame(400, 300, 300, 300));
                    self.s.turn();
                }
            }
            20 => {
                let id = self.window();
                if self.s.w.copies.len() > 3 && id != 1 {
                    self.s.w.d.retire_surface(id, self.s.now);
                    self.s.w.copies.remove(&id);
                    self.s.turn();
                }
            }
            21 => {
                let id = self.window();
                if let Ok(g) = self
                    .s
                    .w
                    .d
                    .request_fullscreen(&self.s.w.l, id, self.dice.0 & 64 == 0)
                {
                    self.s.w.tell(id, g);
                }
                self.s.turn();
            }
            22 => {
                let id = self.window();
                let how = [FULLSCREEN, NORMAL, MINIMIZED][self.dice.roll(3) as usize];
                self.lift();
                let _ = self.s.w.try_ask(Manage {
                    generation: 7,
                    operation: SET_STATE,
                    value: how,
                    target: id,
                    x: 0,
                    y: 0,
                    w: 0,
                    h: 0,
                });
                self.s.turn();
            }
            23 => {
                self.enabled = !self.enabled;
                self.s.seat(self.enabled);
                // No key waits for the switcher any more.
                self.accepted_at = 0;
                if !self.enabled && (self.locked || !self.owner()) {
                    self.chose();
                }
            }
            24 => {
                if self.owner() {
                    self.locked = !self.locked;
                    if self.locked {
                        self.chose();
                    }
                    self.s.lock(self.locked);
                }
            }
            25 => {
                if !self.owner() {
                    self.begin();
                } else if self.dice.roll(2) == 0 {
                    self.end();
                    if !self.enabled {
                        self.chose();
                    }
                } else {
                    let _ = self.s.bind();
                }
                self.s.turn();
            }
            26 => {
                let position = 1 + self.dice.roll(4);
                let open = self.open();
                if self.owner() && self.s.w.try_go(position, 200).is_ok() {
                    let shown = self.shown;
                    // One that nobody's press brought ends no press by going.
                    let ours = self.older != u64::MAX;
                    let closed = position == CLOSED && open && ours && !self.open();
                    if closed && self.pressed && self.s.at() == CLOSED {
                        self.closed();
                    }
                    if position == WINDOW && open && shown {
                        self.chose();
                    }
                }
                self.s.turn();
            }
            27 => match self.dice.roll(4) {
                0 => _ = self.s.bind_launcher(),
                1 => self.s.w.d.unregister_controls(LAUNCHER),
                2 if self.s.w.d.choosing(LAUNCHER) => self.s.launcher_shows(),
                _ => {
                    let sheet = self.s.w.d.controls.starter() == self.s.w.d.spaces.sheet_id();
                    let open = self.open() && self.older != u64::MAX;
                    let asked = self.s.w.d.request_start(&self.s.w.l, self.s.now);
                    self.accepted &= asked.is_err();
                    self.bar &= asked.is_err() || !sheet;
                    if asked.is_ok() && sheet && self.owner() && !(open && self.pressed) {
                        self.pressed = true;
                        self.since = self.s.now;
                        self.accepted = false;
                        self.older = self.s.commit;
                        self.shown = false;
                        self.owed = 0;
                    }
                    self.s.turn();
                }
            },
            28 => {
                // Mostly both do what they should.
                if self.dice.roll(2) == 0 {
                    self.s.draws = self.dice.roll(3) != 0;
                } else {
                    self.s.shows = self.dice.roll(3) != 0;
                }
                self.s.turn();
            }
            29 => self.burst(),
            30 => self.pull(),
            _ => {
                let ms = [40, 700, 1990, 3100, 10_100][self.dice.roll(5) as usize];
                self.s.wait(ms);
            }
        }
        let d = &self.s.w.d;
        self.log.push(format!(
            "-> keys {:?} sheet {:?} hold {} starter {:?}, pressed {} shown {} answer {} after {} of {}\n",
            d.keys(),
            d.spaces.sheet_position(),
            d.controls.hold.is_some(),
            d.controls.starter(),
            self.pressed,
            self.shown,
            self.accepted,
            self.older,
            self.s.commit,
        ));
        self.follow(commit);
        self.look();
    }
    fn look(&mut self) {
        if self.s.told.last().is_some_and(|t| *t == (LAUNCHER, BEGIN)) {
            self.s.told.clear();
            self.pressed = false;
        }
        for (id, k) in self.s.got[self.seen..].iter() {
            // The end of a press that the window saw does not wait with others.
            if k.value == 1 {
                let newest = self.newest.entry(*id).or_default();
                assert!(k.at >= *newest, "in order");
                *newest = k.at;
            }
            let sheet = *id == ID;
            if k.value == 1 {
                self.down.insert((*id, k.code));
                assert!(sheet || !self.barred.contains(&k.at), "{k:?} reached {id}");
                self.waited += usize::from(sheet && self.barred.contains(&k.at));
            } else if k.value == 0 {
                assert!(self.down.remove(&(*id, k.code)), "a release alone");
            }
            if sheet && self.pressed && k.at > self.since && k.value == 1 {
                let fresh = self.s.w.d.presented.is_some_and(|p| {
                    let mut all = p.layers.iter().map(|l| l.image);
                    all.any(|i| i.surface == ID && i.commit > self.older)
                });
                assert!(fresh, "an old picture");
            }
        }
        self.seen = self.s.got.len();
        // The keys of a picture that shows come a turn after it.
        let on = self.s.w.d.presented.is_some_and(|p| {
            let mut all = p.layers.iter().map(|l| l.image);
            // In the first moment of a slide there is no line of it yet.
            p.layers.visible(ID) && all.any(|i| i.surface == ID && i.commit > self.older)
        });
        if self.pressed && self.owner() && on && !self.shown {
            self.s.turn();
            self.shown = true;
            if self.s.w.d.controls.hold.is_none() && self.s.at() == WINDOW {
                self.pressed = false;
            }
            return self.look();
        }
        let d = &self.s.w.d;
        // What is down in nobody is not for the next one either.
        assert!(d.keys().is_some() || d.held == [0; 4], "held by nobody");
        // Only a sheet that is drawn and open takes room.
        assert!(d.top() == 0 || self.covered_by_sheet());
        // Never the keys for a window in the background, or a closed sheet.
        assert!(d.keys() != Some(ID) || d.sheet_at(ID).is_some_and(|a| a.0 != CLOSED));
        let k = d.keys();
        if self.pressed && self.enabled && !d.menu_open() && !d.choosing(LAUNCHER) {
            assert!(
                k.is_none_or(|id| d.spaces.root(id) == ID),
                "{k:?} has the keys"
            );
        }
    }
}

fn evenings(seeds: std::ops::Range<u32>, steps: usize) -> (usize, usize) {
    let (mut waited, mut hands) = (0, 0);
    for seed in seeds {
        let walk = std::cell::RefCell::new(Walk::new(seed));
        let run = std::panic::AssertUnwindSafe(|| {
            for _ in 0..steps {
                walk.borrow_mut().step();
            }
            // Whatever happened: who clicks in a window can type in it.
            let mut w = walk.borrow_mut();
            let w = &mut *w;
            w.s.draws = true;
            w.s.shows = true;
            w.s.seat(true);
            if w.locked {
                w.s.lock(false);
            }
            w.s.wait(20_000);
            w.press(ESCAPE, 1, 0);
            w.press(ESCAPE, 0, 0);
            w.s.w.ask(1, ACTIVATE, 0);
            w.s.turn();
            w.s.click_in(1);
            w.s.pause();
            w.s.got.clear();
            w.s.letters(&[A]);
            assert_eq!(w.s.heard(), [(1, A)]);
        });
        if std::panic::catch_unwind(run).is_err() {
            let w = walk.try_borrow_mut();
            let log = w.map_or(vec![], |w| w.log.clone());
            let last = log[log.len().saturating_sub(24)..].concat();
            panic!("seed {seed} after {}:\n{last}", log.len());
        }
        waited += walk.borrow().waited;
        hands += walk.borrow().hands;
    }
    (waited, hands)
}
#[test]
fn no_key_after_super_space_reaches_a_window_that_was_not_chosen() {
    let (waited, hands) = evenings(0..800, 60);
    assert!(waited > 200 && hands > 10, "{waited} {hands}");
}
/// The same for a night: `cargo test -p windowd --lib -- --ignored a_night`.
#[test]
#[ignore = "takes minutes"]
fn a_night_of_random_evenings() {
    evenings(1_000..60_000, 120);
}
