use super::{
    owner::{child, dialog},
    *,
};

/// Evenings on a computer that falls behind: windowd reads keys, answers and
/// pictures late and in any mixture.
#[test]
fn no_line_loses_its_middle_whatever_comes_late() {
    evenings(1..120, 9);
}
/// The same for longer, about five minutes and more on a busy Mac.
#[test]
#[ignore = "takes minutes"]
fn a_night_of_late_keys() {
    evenings(150..3000, 100);
}
/// Each case has to come up more often than `least`.
fn evenings(seeds: std::ops::Range<u32>, least: usize) {
    let mut all = Count::default();
    for seed in seeds {
        let mut e = Evening::new(seed);
        for _ in 0..80 {
            e.step();
        }
        e.judge(seed);
        for (sum, n) in all.iter_mut().zip(e.count) {
            *sum += n;
        }
    }
    println!("{all:?}");
    assert!(all.iter().all(|n| *n > least), "{all:?}");
}
/// Keys that waited for a choice, were lost after one, came without any choice, had to
/// arrive, and were for a window that opened by itself, a dialog, the launcher, for what
/// the person had just started, for what a click in the menu of the bar started, and for a
/// chosen window while nothing but frames came.
type Count = [usize; 10];

/// What the person did, and what became of it.
struct Press {
    time: u64,
    /// The choice before it, if there was one.
    after: Option<usize>,
    /// When windowd read it.
    read: u64,
    given: Option<u64>,
    /// Nothing else was going on, and the person saw this window. Then it has to arrive
    /// there.
    calm: Option<u64>,
    /// It is the first key after a start, and the new window shows.
    fresh: bool,
    /// And a click has started it.
    clicked: bool,
}
#[derive(Clone, Copy, PartialEq)]
enum How {
    Switch,
    /// A click on the bar.
    Bar,
    /// Super+Space.
    Call,
    /// Escape in the launcher or in the menu of the bar, or a click beside that menu.
    Dismiss,
    /// Super+Enter, Enter in the launcher, or Enter or a click in the menu of the bar. What
    /// it starts can show at once, late or never, or after a window of another program.
    Start,
    /// A click on another row of that menu. The bar then brings a window.
    Row,
    /// Super+1, a moment after Super+3 has gone to an empty desktop.
    Desktop,
}
struct Choice {
    how: How,
    time: u64,
    read: bool,
    /// The bar did something after this click.
    acted: bool,
    /// When windowd heard what it is, and the window if there is one.
    answer: Option<(u64, Option<u64>)>,
}
impl Choice {
    fn waits(&self) -> bool {
        matches!(self.how, How::Switch | How::Bar)
    }
}
/// What a frame showed the person: the window in front, and all others in view.
struct View {
    at: u64,
    /// When it was drawn.
    made: u64,
    /// It was on its way, and the window in front was not that any more when it came. The
    /// next frame shows who has the keys.
    old: bool,
    front: Option<u64>,
    all: Vec<u64>,
}
struct Evening {
    d: Desk,
    l: AttachedDesktop,
    dice: u32,
    now: u64,
    presses: Vec<Press>,
    choices: Vec<Choice>,
    views: Vec<View>,
    /// When a client did not take its keys.
    failed: Vec<u64>,
    unread: Vec<SeatInput>,
    /// Something came, went or moved since the last frame.
    stale: bool,
    /// The last time at which a key can have been lost.
    busy: u64,
    side: Option<u64>,
    dialog: Option<u64>,
    next: u64,
    /// The person has called the launcher, and it has not gone since.
    called: bool,
    mapped: bool,
    /// Since a start, if nothing was typed: the window that was in front then.
    base: Option<u64>,
    /// The next window shows, and nothing else has happened.
    fresh: bool,
    /// The bar has its menu open. After a choice in it the menu goes, and the bar brings
    /// this window if there is one.
    menu: bool,
    leaving: Option<Option<u64>>,
    clicked: bool,
    /// A frame that is drawn and not on the screen yet, and since when.
    flight: Option<(SeatDamage, u64)>,
    /// The person has chosen this window, and nothing but frames came since. These keys
    /// were typed for it.
    sure: Option<(u64, Vec<usize>)>,
    count: Count,
}
const MENU: u64 = 13;
const DIALOGS: u64 = 4000;
/// A dialog is of the program of its window.
fn program(id: u64) -> u64 {
    if id >= DIALOGS { OLD } else { id }
}
impl Evening {
    fn new(seed: u32) -> Self {
        let (mut d, l) = desk();
        publish_bar(&mut d, &l);
        bind_launcher(&mut d);
        present(&mut d, &l);
        point(&mut d, 500, l.height - 10);
        Self {
            d,
            l,
            dice: seed.wrapping_mul(0x9e37_79b9) | 1,
            now: T + 1000 * MS,
            presses: vec![],
            choices: vec![],
            views: vec![View {
                at: T,
                made: T,
                old: false,
                front: Some(OLD),
                all: vec![OLD],
            }],
            failed: vec![],
            unread: vec![],
            stale: false,
            busy: 0,
            side: None,
            dialog: None,
            next: SIDE,
            called: false,
            mapped: false,
            base: None,
            fresh: false,
            menu: false,
            leaving: None,
            clicked: false,
            flight: None,
            sure: None,
            count: Count::default(),
        }
    }
    fn roll(&mut self, n: u32) -> u32 {
        let x = &mut self.dice;
        *x ^= *x << 13;
        *x ^= *x >> 17;
        *x ^= *x << 5;
        (*x >> 4) % n
    }
    fn step(&mut self) {
        // Typing, a pause, or a long time.
        let started = self.base.is_some() || self.fresh;
        let menu = self.menu && self.leaving.is_none();
        let long = self.roll(if started { 3 } else { 5 });
        let long = [40, 90, 250, 600, 2500][long as usize] + self.roll(30);
        if self.unread.is_empty() && self.leaving.is_some() && (long > 250 || self.roll(2) == 0) {
            self.menu_goes();
        }
        let now = self.now + u64::from(long) * MS;
        if self.unread.is_empty() {
            self.wake(now);
        }
        let last = std::mem::replace(&mut self.now, now);
        self.d.clock(now);
        self.look_at_the_time();
        // Mostly the person types on after a choice, and it gets its answer.
        let choice = self.choices.last();
        let open = choice.is_some_and(|c| c.waits() && c.answer.is_none());
        let next = if open && self.roll(2) == 0 {
            [0, 7, 8, 18][self.roll(4) as usize]
        } else if menu && self.roll(3) > 0 {
            // Whoever has opened the menu chooses something there.
            if self.stale { 8 } else { 17 }
        } else if self.sure.is_some() && self.roll(3) > 0 {
            [0, 8][self.roll(2) as usize]
        } else if started && self.roll(3) > 0 {
            // The window opens, a frame shows it, and the person types.
            match (self.fresh, self.stale) {
                (true, _) => 0,
                (_, true) => 8,
                _ => 11,
            }
        } else if !self.stale && !self.called && self.roll(4) == 0 {
            17
        } else {
            self.roll(22)
        };
        if !matches!(next, 0..6 | 8..11) {
            self.sure = None;
        }
        match next {
            0..6 => self.press(),
            6 | 7 | 14..22 if self.menu => self.in_menu(),
            // Whoever has the launcher open does something with that.
            17 if self.called => self.launcher(),
            6 if !self.called => {
                let keys = [
                    (SUPER_KEY, 1, SUPER),
                    (TAB, 1, SUPER),
                    (TAB, 0, SUPER),
                    (SUPER_KEY, 0, 0),
                ];
                self.choose(How::Switch, at(1, now, &keys));
            }
            7 | 19 => self.answer(),
            8..11 => {
                // windowd hears of the frame a moment after the person saw it.
                let at = now - u64::from(self.roll(3)) * (now - last) / 3;
                self.frame(at);
            }
            11 => {
                // It opens and closes by itself.
                if let Some(id) = self.side.take() {
                    self.d.remove_surface(id);
                } else {
                    self.next += 1;
                    small(&mut self.d, &self.l, self.next);
                    self.side = Some(self.next);
                }
                self.stale = true;
            }
            12 => {
                if let Some(id) = self.dialog.take() {
                    self.d.remove_surface(id);
                } else {
                    self.next += 1;
                    let id = DIALOGS + self.next;
                    dialog(&mut self.d, &self.l, id, OLD);
                    self.dialog = Some(id);
                }
                self.stale = true;
            }
            13 if self.roll(3) == 0 => {
                self.d.keys_lost();
                self.failed.push(now);
                self.busy = now;
                (self.base, self.fresh) = (None, false);
            }
            14 => self.launcher(),
            15 | 16 => {
                if self.d.choosing(LAUNCHER) && !self.mapped {
                    map_launcher(&mut self.d, &self.l);
                    (self.mapped, self.stale) = (true, true);
                }
            }
            17 => {
                let opens = self.unread.is_empty() && !self.stale && self.roll(3) > 0;
                self.click(How::Bar);
                if opens {
                    self.read();
                    child(&mut self.d, &self.l, MENU, BAR, sumi_proto::window::POPUP);
                    let c = self.choices.last_mut().unwrap();
                    (c.acted, c.answer) = (true, Some((now, Some(MENU))));
                    (self.menu, self.stale) = (true, true);
                }
            }
            18 => self.bar_acts(),
            20 if self.roll(2) == 0 => self.away_and_back(),
            20 | 21 if !self.called => {
                let enter = [(40, 1, SUPER), (40, 0, SUPER)];
                self.start(at(1, now, &enter));
            }
            _ => {}
        }
        // windowd is behind now and then.
        if self.roll(3) > 0 {
            self.read();
        }
        self.turn();
    }
    /// The frame of the empty desktop is still on its way when the person is back.
    fn away_and_back(&mut self) {
        let front = self.views.last().unwrap().front;
        let still = !self.stale && self.flight.is_none() && self.unread.is_empty();
        let Some(id) = front.filter(|_| still && !self.called && !self.menu) else {
            return;
        };
        if self.d.keys() != front || id == LAUNCHER {
            return;
        }
        let go = |now, code| at(1, now, &[(code, 1, SUPER), (code, 0, SUPER)]);
        self.d.seat_input(&self.l, &go(self.now, 0x20));
        self.turn();
        let mut pixels = vec![0; (self.l.stride * self.l.height) as usize];
        let empty = self.d.paint(&self.l, &mut pixels).unwrap();
        self.flight = empty.map(|f| (f, self.now));
        self.now += 10 * MS;
        self.d.clock(self.now);
        self.choose(How::Desktop, go(self.now, 0x1e));
        self.read();
        let back = self.d.keys();
        self.choices.last_mut().unwrap().answer = Some((self.now, back));
        assert_eq!(back, front);
        self.chosen(id);
        (self.busy, self.stale) = (self.now, true);
    }
    fn click(&mut self, how: How) {
        let mut click = batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]);
        let events = &mut click.input.events;
        events.iter_mut().for_each(|e| e.time_ns = self.now);
        self.choose(how, click);
    }
    fn in_menu(&mut self) {
        let front = self.views.last().unwrap().front;
        if self.leaving.is_some() || self.stale || front != Some(MENU) || !self.unread.is_empty() {
            return;
        }
        let layers = self.d.scene.unwrap().layers;
        let row = layers.top().unwrap().image.geometry.content;
        point(&mut self.d, row.x + 5, row.y + 5);
        let mut brings = None;
        match self.roll(6) {
            0..3 => {
                self.start_with(|e| e.click(How::Start));
                self.clicked = self.base.is_some();
            }
            3 => {
                let enter = at(1, self.now, &tap(40));
                self.start(enter);
            }
            4 => {
                brings = Some([OLD, NEW][self.roll(2) as usize]);
                self.click(How::Row);
            }
            _ if self.roll(2) == 0 => {
                point(&mut self.d, 600, 400);
                self.click(How::Dismiss);
            }
            _ => self.choose(How::Dismiss, at(1, self.now, &tap(0x29))),
        }
        self.leaving = Some(brings);
        self.read();
    }
    /// A moment later.
    fn menu_goes(&mut self) {
        let Some(brings) = self.leaving.take() else {
            return;
        };
        self.now += 20 * MS;
        self.d.clock(self.now);
        // The bar can ask before its menu is gone, in the same turn or after it.
        let order = self.roll(3);
        if order > 0 {
            self.d.remove_surface(MENU);
        }
        if order == 1 {
            self.turn();
        }
        if let Some(to) = brings {
            let rights = budget::grants(Component::Panel);
            self.d
                .manage_by(BAR, &self.l, rights, 1, &activate(to), Ok(()))
                .unwrap();
            if let Some(c) = self.choices.last_mut().filter(|c| c.how == How::Row) {
                c.answer = Some((self.now, Some(to)));
                self.chosen(to);
            }
        }
        if order == 0 {
            self.d.remove_surface(MENU);
        }
        self.turn();
        if brings.is_some() || self.base.is_none() {
            self.busy = self.now;
        }
        (self.menu, self.stale) = (false, true);
        point(&mut self.d, 500, self.l.height - 10);
    }
    /// This window is what the person wanted. If no key was lost before, none is now.
    fn chosen(&mut self, to: u64) {
        let choice = self.choices.len().checked_sub(1);
        let last = self.presses.last();
        let easy = last.is_none_or(|p| p.after != choice && self.now >= p.time + PAUSE);
        let easy = easy && self.unread.is_empty() && self.dialog.is_none();
        self.sure = easy.then_some((to, vec![]));
    }
    /// It sleeps until then, but for its own times.
    fn wake(&mut self, until: u64) {
        loop {
            let d = &self.d;
            let due = d.kept_deadline().min(d.dropped_deadline());
            let due = due.min(d.chooser_deadline());
            if due >= until {
                return;
            }
            self.now = due;
            self.d.clock(due);
            self.turn();
        }
    }
    /// The end of a turn of the loop, as in program.rs and hub.rs.
    fn turn(&mut self) {
        let now = self.now;
        if self.d.expire_chooser(now).is_some() {
            self.called = false;
        }
        if self.mapped && !self.d.choosing(LAUNCHER) {
            self.d.detach_role(LAUNCHER);
            (self.mapped, self.stale) = (false, true);
            // Perhaps the person has called it again, and that is not read yet.
            self.called &= !self.unread.is_empty();
        }
        let kept = self.d.take_kept(now);
        self.given(kept);
        self.d.take_dropped(now);
        if let Some(c) = self.choices.iter_mut().rev().find(|c| c.read)
            && c.how == How::Bar
            && c.answer.is_none()
            && now >= c.time + LIMIT
        {
            // windowd waits no longer. What the bar did before this turn still counts.
            let end = c.time + LIMIT;
            c.answer = Some((end, None));
            self.busy = self.busy.max(end);
        }
        let d = &self.d;
        let times = [
            d.kept_deadline(),
            d.dropped_deadline(),
            d.chooser_deadline(),
        ];
        // Or the loop would turn without end.
        assert!(times.iter().all(|t| *t > now), "{times:?} at {now}");
    }
    fn given(&mut self, routes: impl IntoIterator<Item = (u64, Routing)>) {
        for (id, r) in routes {
            for a in r.actions {
                let Action::Input(events) = a else { continue };
                for e in events.iter().filter(|e| (e.kind, e.value) == (KEY, 1)) {
                    let mut all = self.presses.iter_mut();
                    if let Some(p) = all.find(|p| p.time == e.time_ns) {
                        assert_eq!(p.given.replace(id), None, "twice");
                    }
                }
            }
        }
    }
    /// What ends by the rule, whether windowd knows of it or not.
    fn look_at_the_time(&mut self) {
        let now = self.now;
        if !self.unread.is_empty() {
            self.busy = now;
        }
        let Some(c) = self.choices.last().filter(|c| c.waits()) else {
            return;
        };
        let end = c.time + LIMIT;
        match c.answer {
            None if now < end => self.busy = now,
            None => self.busy = self.busy.max(end),
            Some((at, _)) if self.stale => {
                // The time for the picture.
                let since = if at > end { at } else { c.time };
                if now >= since + PICTURE {
                    self.busy = self.busy.max(since + PICTURE);
                }
            }
            Some(_) => {}
        }
    }
    fn press(&mut self) {
        let now = self.now;
        let front = self.views.last().unwrap().front;
        let mut waits = self.choices.last().into_iter().filter(|c| c.waits());
        let waits = waits.any(|c| c.answer.is_none() && now < c.time + LIMIT);
        let calm = self.unread.is_empty()
            && !waits
            && !self.stale
            && self.leaving.is_none()
            && (now >= self.busy + PAUSE || self.fresh)
            && (!self.called || front == Some(LAUNCHER));
        let code = 4 + self.roll(26) as u16;
        self.unread.push(at(1, now, &tap(code)));
        if let Some((_, keys)) = &mut self.sure {
            keys.push(self.presses.len());
        }
        self.presses.push(Press {
            time: now,
            after: self.choices.len().checked_sub(1),
            read: u64::MAX,
            given: None,
            calm: front.filter(|_| calm),
            fresh: self.fresh,
            clicked: self.fresh && self.clicked,
        });
        (self.base, self.fresh) = (None, false);
    }
    /// The key that starts something.
    fn start(&mut self, key: SeatInput) {
        self.start_with(|e| e.choose(How::Start, key));
        self.clicked = false;
    }
    fn start_with(&mut self, act: impl FnOnce(&mut Self)) {
        let easy = self.unread.is_empty() && !self.stale && self.now >= self.busy + PAUSE;
        // Or this one is still in a pause.
        let easy = easy && self.presses.last().is_none_or(|p| p.given.is_some());
        act(self);
        self.base = self.views.last().unwrap().front.filter(|_| easy);
    }
    /// A frame shows this window in front, for the first time.
    fn follow_start(&mut self, front: Option<u64>) {
        self.fresh = false;
        let before = self.views.last().unwrap();
        if matches!(self.base, Some(LAUNCHER | MENU)) && front != self.base {
            // The launcher or the menu is gone. Is this what was behind it?
            self.base = front.filter(|id| before.all.contains(id));
        } else if self.base.is_some() && front != self.base {
            let gone = |id| id > SIDE && self.side != Some(id) && self.dialog != Some(id);
            self.fresh = !self.base.take().is_some_and(gone);
        }
        if !self.unread.is_empty() {
            (self.base, self.fresh) = (None, false);
        }
    }
    fn choose(&mut self, how: How, events: SeatInput) {
        self.unread.push(events);
        self.busy = self.now;
        (self.base, self.fresh) = (None, false);
        self.choices.push(Choice {
            how,
            time: self.now,
            read: false,
            acted: false,
            answer: None,
        });
    }
    fn answer(&mut self) {
        // The oldest switch that windowd has told the switcher of.
        let mut all = self.choices.iter();
        let due = all.position(|c| c.how == How::Switch && c.read && c.answer.is_none());
        if let Some(i) = due {
            let to = [OLD, NEW, 77][self.roll(3) as usize];
            let done = answer(&mut self.d, &self.l, to).is_ok();
            self.choices[i].answer = Some((self.now, done.then_some(to)));
            (self.busy, self.stale) = (self.now, true);
            if done && to != 77 && i + 1 == self.choices.len() {
                self.chosen(to);
            }
        }
    }
    fn bar_acts(&mut self) {
        let to = [OLD, NEW][self.roll(2) as usize];
        let i = self.choices.iter().rposition(|c| c.how == How::Bar);
        let last = self.choices.iter().rposition(|c| c.read);
        let Some(i) = i.filter(|&i| self.choices[i].read && !self.choices[i].acted) else {
            return;
        };
        let rights = budget::grants(Component::Panel);
        self.d
            .manage_by(BAR, &self.l, rights, 1, &activate(to), Ok(()))
            .unwrap();
        (self.busy, self.stale) = (self.now, true);
        let c = &mut self.choices[i];
        c.acted = true;
        // Too late, or after another choice that windowd knows of, it is a program like
        // any other.
        if Some(i) == last && c.answer.is_none() {
            c.answer = Some((self.now, Some(to)));
        }
    }
    fn launcher(&mut self) {
        if !self.called {
            let keys = [(SPACE, 1, SUPER), (SPACE, 0, SUPER)];
            self.choose(How::Call, at(1, self.now, &keys));
            self.called = true;
            return;
        }
        match self.roll(4) {
            0 if self.unread.is_empty()
                && !self.stale
                && self.now >= self.busy + PAUSE
                && self.views.last().unwrap().front == Some(LAUNCHER) =>
            {
                self.start(at(1, self.now, &tap(40)));
                (self.called, self.stale) = (false, true);
            }
            0 | 1 => {
                self.choose(How::Dismiss, at(1, self.now, &tap(0x29)));
                (self.called, self.stale) = (false, true);
            }
            how if self.d.choosing(LAUNCHER) => {
                if how == 2 {
                    // Its program ends, and another one is there.
                    self.d.remove_surface(LAUNCHER);
                    bind_launcher(&mut self.d);
                    self.mapped = false;
                } else {
                    // Its time is over.
                    assert!(self.d.expire_chooser(u64::MAX).is_some());
                }
                (self.called, self.stale) = (false, true);
            }
            _ => {}
        }
    }
    /// It is drawn and shows at once, or it is on its way for a while.
    fn frame(&mut self, at: u64) {
        let made = if let Some((late, made)) = self.flight.take() {
            ack(&mut self.d, late, true);
            made
        } else if self.roll(3) == 0 {
            let mut pixels = vec![0; (self.l.stride * self.l.height) as usize];
            let late = self.d.paint(&self.l, &mut pixels).unwrap();
            self.stale |= late.is_some();
            self.flight = late.map(|f| (f, self.now));
            return;
        } else {
            present(&mut self.d, &self.l);
            self.now
        };
        let more = self.d.changed(&self.l);
        self.d.seen_at(at);
        let shown = self.d.presented.unwrap().layers;
        if self.stale {
            self.follow_start(shown.top().map(|l| l.image.surface));
        }
        let front = shown.top().map(|l| l.image.surface);
        let all = shown.iter().map(|l| l.image.surface);
        self.views.push(View {
            at,
            made,
            old: made < self.now && more && front != self.d.keys(),
            front,
            all: all.filter(|&id| shown.visible(id)).collect(),
        });
        if self.stale && self.presses.last().is_some_and(|p| p.given.is_none()) {
            // It can show another window than the one that this key waited for.
            self.busy = self.busy.max(self.now);
        }
        self.stale = more;
        if self.menu && self.views.last().unwrap().front != Some(MENU) && !more {
            // The bar hears that its menu has lost the keys.
            self.leaving.get_or_insert(None);
        }
        if !more && let Some((to, keys)) = self.sure.take() {
            // The frame with it. What was typed for it is there now.
            let kept = self.d.take_kept(self.now);
            self.given(kept);
            if !self.unread.is_empty() || self.now >= self.choices.last().unwrap().time + PICTURE {
                return;
            }
            for i in keys {
                let p = &self.presses[i];
                assert_eq!(p.given, Some(to), "at {}: only frames came", p.time / MS);
                self.count[9] += 1;
            }
        }
    }
    fn read(&mut self) {
        for b in std::mem::take(&mut self.unread) {
            let time = b.input.events[0].time_ns;
            if let Some(i) = self.choices.iter().position(|c| c.time == time) {
                self.choices[i].read = true;
                if self.choices[i].how == How::Switch {
                    // One without an answer for two seconds is forgotten.
                    let before = self.choices[..i].iter_mut();
                    for c in before.filter(|c| c.how == How::Switch && c.answer.is_none()) {
                        if time >= c.time + LIMIT {
                            c.answer = Some((self.now, None));
                        }
                    }
                }
            }
            if let Some(p) = self.presses.iter_mut().find(|p| p.time == time) {
                p.read = self.now;
            }
            let routes = self.d.seat_input(&self.l, &b);
            self.given(routes);
        }
    }
    /// This knows only what the person saw and did, and nothing of how windowd
    /// decides.
    fn judge(&mut self, seed: u32) {
        // Since when there is something that the person has to look at first: a key
        // that reached no window, or a client that took none.
        let (mut hole, mut broken) = (None, None);
        let mut failed = self.failed.iter().peekable();
        for (i, p) in self.presses.iter().enumerate() {
            let what = format!(
                "seed {seed}, press {i} at {} for {:?}",
                p.time / MS,
                p.given
            );
            let before = i.checked_sub(1).map(|i| &self.presses[i]);
            let rest = before.map_or(u64::MAX, |b| p.time - b.time);
            while let Some(&at) = failed.next_if(|at| **at <= p.read) {
                broken = Some(at);
            }
            let choice = p.after.map(|i| &self.choices[i]);
            if before.is_some_and(|b| b.after != p.after) {
                // A line does not go on after a choice.
                hole = None;
                broken.take_if(|at| choice.is_some_and(|c| *at < c.time));
            }
            if let Some(before) = before
                && before.after == p.after
                && before.given.is_none()
                && before.read < u64::MAX
            {
                // It was lost when it was read, or later.
                hole = hole.max(Some(before.read));
            }
            if let Some(front) = p.calm.filter(|_| p.read == p.time && rest >= PAUSE) {
                assert_eq!(p.given, Some(front), "{what}: nothing speaks against it");
                self.count[3] += 1;
                self.count[7] += usize::from(p.fresh);
                self.count[8] += usize::from(p.clicked);
            }
            let Some(id) = p.given else {
                self.count[1] += usize::from(choice.is_some_and(|c| p.time < c.time + LIMIT));
                continue;
            };
            // Who runs a line that has a hole could look at it for half a second.
            if let Some(at) = hole.take().max(broken.take()) {
                assert!(p.time >= at + PAUSE && rest >= PAUSE, "{what}: half a line");
            }
            // And a line goes on in another program only by a choice.
            if let Some(before) = before
                && before.after == p.after
                && before.given.map(program) != Some(program(id))
            {
                assert!(rest >= PAUSE, "{what}: it began in {:?}", before.given);
            }
            // The person saw this window in front, or had chosen it and has seen no
            // other one since.
            let view = |time| {
                let mut views = self.views.iter().rev();
                views.find(move |v| v.at <= time && !v.old).unwrap()
            };
            let seen = view(p.time);
            let mut views = self.views.iter().rev();
            let last = views.find(|v| v.at <= p.time).unwrap();
            let in_front = [seen.front, last.front].contains(&Some(id));
            if let Some(start) = choice.filter(|c| c.how == How::Start)
                && before.is_none_or(|b| b.after != p.after)
                && p.time < start.time + PAUSE
                && id != MENU
            {
                // The line is not for the window from before the start, and not for one
                // behind the menu. The menu can still be there, and runs no line.
                let was = view(start.time);
                let behind = was.front == Some(MENU) && was.all.contains(&id);
                let started = in_front && was.front != Some(id) && !behind;
                // Or its dialog came since, and has just gone. That hands the keys back.
                let dialog = |f: u64| f != id && program(f) == program(id);
                let dialog = seen.at > start.time && seen.front.is_some_and(dialog);
                assert!(
                    started || dialog && seen.all.contains(&id),
                    "{what}: that was not started"
                );
            }
            let choices = &self.choices[..p.after.map_or(0, |i| i + 1)];
            let mut answers = choices.iter().rev().filter_map(|c| c.answer);
            let ours = |to: Option<u64>| to.map(program) == Some(program(id));
            // The answer to the last one can come later. Then an older one still holds.
            let answer = answers.find(|(at, to)| ours(*to) || to.is_some() && *at <= p.time);
            let chosen = answer.is_some_and(|(at, to)| {
                let mut since = self.views.iter().filter(|v| v.made > at && v.at <= p.time);
                ours(to) && since.all(|v| ours(v.front))
            });
            // Who closes the launcher or the menu is back in what is in view then. A frame can
            // show it a little longer, and then it can also be called again. A dialog that
            // goes leaves the keys with its window.
            let called = |c: &&Choice| c.how == How::Call && c.time < seen.at;
            let mut calls = choices.iter().rev();
            let closes = |c: &&Choice| matches!(c.how, How::Dismiss | How::Start);
            let call = calls.find(|c| closes(c) || called(c));
            let closed = call.is_some_and(|c| closes(&c));
            // Also a frame that was on its way when it was closed.
            let over = |v: &&View| matches!(v.front, Some(LAUNCHER | MENU));
            let closed = [seen, last].into_iter().find(over).filter(|_| closed);
            let again = id == LAUNCHER && choice.is_some_and(|c| c.how == How::Call);
            let closed = closed.is_some_and(|v| v.all.iter().any(|&id| ours(Some(id))));
            let again = again || id == OLD && ours(seen.front);
            let again = again && last.all.contains(&id);
            let back = closed || again;
            assert!(
                in_front || chosen || back,
                "{what}: {:?} is in front",
                seen.front
            );
            self.count[4] += usize::from(id > SIDE && id < DIALOGS);
            self.count[5] += usize::from(id > DIALOGS);
            self.count[6] += usize::from(id == LAUNCHER);
            let Some(c) = choice.filter(|c| c.waits()) else {
                self.count[2] += usize::from(choice.is_none());
                continue;
            };
            // A window that came after a click ends the wait for the bar.
            let mut since = self
                .views
                .iter()
                .filter(|v| v.at > c.time && v.at <= p.time);
            let came = c.how == How::Bar && since.any(|v| ours(v.front));
            match c.answer {
                _ if came => {}
                // The bar did nothing.
                Some((_, None)) if c.how == How::Bar => {}
                Some((at, to)) if p.time < at && p.time < c.time + LIMIT => {
                    assert!(ours(to), "{what}: {to:?} was chosen");
                    self.count[0] += 1;
                }
                Some(_) => {}
                None => assert!(p.time >= c.time + LIMIT, "{what}: no answer yet"),
            }
        }
    }
}
