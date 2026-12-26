//! Every short row of things that can happen, and long random ones, against what the
//! person can know: what was on the screen, and what they did. Nothing here asks `Keys`
//! for its state, but how many presses it holds, and what the bar's requests are about.
use super::*;
use std::collections::VecDeque;

const MS: u64 = 1_000_000;
const QUIET: u64 = 500 * MS;
const SHEET: u64 = 9;
const SWITCHER: u64 = 50;
const BAR: u64 = 60;
const MENU: u64 = 160;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Do {
    Press,
    Shift,
    /// A press from just before the last thing that was done or shown, read after it.
    Late,
    Click,
    Tab,
    /// The switcher names a window. If nobody asked it, a program brings its own forward.
    Answer,
    Refuse,
    Space,
    Picture,
    Start,
    Opens,
    Goes,
    Paint,
    Show,
    Pause,
    Long,
    /// From here on only in the random rows.
    Dialog,
    Bar,
    BarActs,
    Hides,
    /// A click from just before the last press, read after it. Beside the menu, if that is open.
    Older,
    /// Not long enough for a pause.
    Short,
    /// The other window, with a shortcut.
    Pick,
    /// A click on the bar opens its menu.
    Menu,
    Escape,
    /// A row of the menu acts, with the mouse or with Return.
    Row,
    Enter,
    /// The button came up just before the last press, and is read after it.
    LateRow,
}
const EACH: [Do; 16] = [
    Do::Press,
    Do::Shift,
    Do::Late,
    Do::Click,
    Do::Tab,
    Do::Answer,
    Do::Refuse,
    Do::Space,
    Do::Picture,
    Do::Start,
    Do::Opens,
    Do::Goes,
    Do::Paint,
    Do::Show,
    Do::Pause,
    Do::Long,
];
const MORE: [Do; 12] = [
    Do::Dialog,
    Do::Bar,
    Do::BarActs,
    Do::Hides,
    Do::Older,
    Do::Short,
    Do::Pick,
    Do::Menu,
    Do::Escape,
    Do::Row,
    Do::Enter,
    Do::LateRow,
];
/// While the menu of the bar is open.
const IN_MENU: [Do; 15] = [
    Do::Press,
    Do::Late,
    Do::Click,
    Do::Older,
    Do::Escape,
    Do::Row,
    Do::Enter,
    Do::LateRow,
    Do::BarActs,
    Do::Goes,
    Do::Opens,
    Do::Paint,
    Do::Show,
    Do::Pause,
    Do::Long,
];

/// What came onto the screen, and when.
#[derive(Clone, Debug)]
struct Frame {
    number: u64,
    painted: u64,
    front: Option<Owner>,
    visible: Vec<u64>,
    /// Which opening of the sheet its picture is for.
    picture: u32,
    raises: u64,
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Thing {
    /// Still to be named by the switcher or the bar.
    Asked,
    Window(u64),
    /// The menu was sent away, and this window was behind it.
    Behind(u64),
    /// The sheet, opened for this time.
    Sheet(u32),
    /// The first window that opens or comes forward from now on.
    New,
    /// It was refused, or came to nothing.
    Nothing,
}
#[derive(Clone, Copy, Debug)]
struct Done {
    at: u64,
    /// When it was known what that is.
    known: u64,
    what: Thing,
    /// When it came to nothing.
    over: u64,
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fate {
    Held,
    Given(u64),
    /// And when.
    Lost(u64),
    /// It was held, and the person did something else after it.
    Forgotten,
}
#[derive(Clone, Debug)]
struct Press {
    at: u64,
    letter: bool,
    fate: Fate,
    /// It went to a window that was right when it went. An older click can come later.
    right: bool,
}
/// What the person saw, did and typed.
#[derive(Clone, Default, Debug)]
struct Person {
    screen: Vec<(u64, Frame)>,
    done: Vec<Done>,
    presses: Vec<Press>,
    /// The windows that opened or came forward by themselves, and when.
    came: Vec<(u64, u64)>,
}
impl Person {
    fn seen(&self, at: u64) -> Option<&Frame> {
        let mut all = self.screen.iter().rev();
        all.find(|(since, _)| *since <= at).map(|(_, f)| f)
    }
    /// Whether half a second without a key lies between these two moments.
    fn quiet(&self, from: u64, to: u64) -> bool {
        let mut last = from;
        let keys = self.presses.iter().map(|p| p.at);
        let mut keys: Vec<_> = keys.filter(|k| (from..to).contains(k)).collect();
        keys.sort();
        keys.push(to);
        keys.into_iter()
            .any(|k| k - std::mem::replace(&mut last, k) >= QUIET)
    }
    /// The windows that a key of this moment can have been meant for.
    fn meant(&self, at: u64) -> Vec<u64> {
        let front = |f: &Frame| f.front.map(|o| o.id);
        let screen = || {
            self.seen(at)
                .and_then(front)
                .into_iter()
                .collect::<Vec<_>>()
        };
        let Some(i) = self.done.iter().rposition(|d| d.at <= at) else {
            return screen();
        };
        let d = &self.done[i];
        // What was done counts until the screen answers it.
        let mut since = self.screen.iter().filter(|(t, _)| (d.at..=at).contains(t));
        match d.what {
            _ if at >= d.over => screen(),
            Thing::Nothing | Thing::Asked => vec![],
            Thing::Window(id) => {
                if since.any(|(_, f)| f.painted > d.known) {
                    screen()
                } else {
                    let mut all = vec![id];
                    // Or a program took them back to what the screen shows.
                    let undone = |d: &Done| d.over != u64::MAX;
                    if at >= d.at + 10_000 * MS || self.done[i..].iter().any(undone) {
                        all.extend(screen());
                    }
                    all
                }
            }
            Thing::Behind(id) => {
                let mut all = vec![id];
                // If it stays, it is a window like any other.
                let stays = d.at + 2_000 * MS;
                let there = at < stays && screen().contains(&MENU);
                let menu = |f: &Frame| front(f) == Some(MENU) && f.painted < stays;
                if since.any(|(_, f)| f.painted > d.at && !menu(f)) {
                    all.clear();
                }
                if !there {
                    all.extend(screen());
                }
                // The screen can show another one behind it by now.
                let over = self.seen(at).filter(|f| front(f) == Some(MENU));
                let behind = |f: &Frame| f.visible.iter().copied().find(|id| *id != MENU);
                all.extend(over.and_then(behind));
                all
            }
            Thing::Sheet(n) => {
                let mut all = vec![SHEET];
                if since.any(|(_, f)| f.painted > d.at && f.picture == n) {
                    all.extend(screen());
                }
                all
            }
            Thing::New => {
                // Once one of them was in front the screen counts, also when it has gone.
                // They are new if the person had not seen them so.
                let known = self.seen(d.at).map_or(0, |f| f.painted);
                let came = |id| self.came.iter().any(|c| c.0 == id && c.1 > known);
                let shown = self.screen.iter().rev().filter(|(t, _)| *t <= at);
                let before = |(t, _): &&(u64, Frame)| *t > d.at;
                let old = shown.clone().find(|f| !before(f));
                let mut all = shown.take_while(before).chain(old);
                if all.any(|(_, f)| front(f).is_some_and(came)) || self.quiet(d.at, at) {
                    screen()
                } else {
                    // A row can start nothing, and the menu goes on.
                    vec![MENU]
                }
            }
        }
    }
    fn check(&self, s: &Stage) -> Result<(), String> {
        let letters = || self.presses.iter().filter(|p| p.letter);
        let (mut last, mut into) = (0, None);
        for p in letters() {
            match p.fate {
                Fate::Given(id) => {
                    let meant = self.meant(p.at);
                    // The menu that was called, or the window behind it, shows below a window
                    // that has gone already.
                    let front = self.seen(p.at).and_then(|f| f.front);
                    let gone = front.is_some_and(|o| s.stack.iter().all(|w| w.0 != o.id));
                    let done = self.done.iter().rev().filter(|d| d.at <= p.at);
                    let below = gone
                        && done.take(1).any(|d| match d.what {
                            Thing::Window(to) => to == MENU && id == MENU,
                            Thing::Behind(to) => to == id,
                            _ => false,
                        });
                    if !p.right
                        && !below
                        && !meant.iter().any(|&m| m == id || program(m) == program(id))
                    {
                        return Err(format!("{} went to {id}, meant {meant:?}", p.at / MS));
                    }
                    if p.at < last {
                        return Err(format!("{} came after {}", p.at / MS, last / MS));
                    }
                    // A line goes on in another window only if the person has done something.
                    let turned = self.done.iter().any(|d| (last..=p.at).contains(&d.at));
                    if into.is_some_and(|w| w != program(id)) && !turned && !self.quiet(last, p.at)
                    {
                        return Err(format!("the line of {} goes on in {id}", last / MS));
                    }
                    (last, into) = (p.at, Some(program(id)));
                    for lost in letters() {
                        if let Fate::Lost(when) = lost.fate
                            && lost.at < p.at
                            && !self.quiet(when.max(lost.at).min(p.at), p.at)
                        {
                            let (lost, p) = (lost.at / MS, p.at / MS);
                            return Err(format!("{lost} was lost, and {p} arrives"));
                        }
                    }
                }
                Fate::Held
                    if !s.busy
                        && s.now >= self.done.last().map_or(0, |d| d.known) + 10_000 * MS =>
                {
                    return Err(format!("{} waits for ever", p.at / MS));
                }
                _ => {}
            }
        }
        Ok(())
    }
}
/// Which program a window is of: 1 and its dialogs 101, 201, and so on.
fn program(id: u64) -> u64 {
    id % 100
}
/// Windows of one place hide each other.
fn place(id: u64) -> u64 {
    if [SHEET, BAR].contains(&program(id)) {
        program(id)
    } else {
        id % 2
    }
}

#[derive(Clone)]
struct Stage {
    keys: Keys,
    now: u64,
    /// From the back to the front, with the time of the last raise.
    stack: Vec<(u64, u64)>,
    coming: Vec<u64>,
    key: Option<u64>,
    raises: u64,
    next: u64,
    /// How often the sheet was opened, and for which time its picture is.
    open: bool,
    opened: u32,
    picture: u32,
    before: Option<u64>,
    frames: VecDeque<Frame>,
    shown: Option<Frame>,
    front_since: u64,
    painted: u64,
    /// The numbers of the presses that are held.
    held: Vec<usize>,
    person: Person,
    /// The program that got the last letter, if nobody has done anything since, and the
    /// screen has shown nothing else in front.
    calm: Option<u64>,
    /// The window with the keys, if it is not on the screen.
    unseen: Option<u64>,
    /// When a program took the keys from what the person chose last.
    undone: Option<u64>,
    /// The loop has not looked at the waiting keys since.
    busy: bool,
}
impl Stage {
    fn new() -> Self {
        let mut s = Self {
            keys: Keys::default(),
            now: 20_000 * MS,
            stack: vec![(2, 0), (1, 0)],
            coming: vec![],
            key: Some(1),
            raises: 0,
            next: 3,
            open: false,
            opened: 0,
            picture: 0,
            before: None,
            frames: VecDeque::new(),
            shown: None,
            front_since: 0,
            painted: 0,
            held: vec![],
            person: Person::default(),
            calm: None,
            unseen: None,
            undone: None,
            busy: false,
        };
        s.apply(Do::Paint);
        s.apply(Do::Show);
        s.now += 1000 * MS;
        s
    }
    fn owner_of(id: u64) -> Owner {
        Owner {
            id,
            root: id,
            pid: Some(program(id)),
        }
    }
    fn owner(&self) -> Option<u64> {
        let all = || self.stack.iter().rev().map(|w| w.0);
        let behind = all().find(|id| !self.coming.contains(id));
        self.key.or(behind).or_else(|| all().next())
    }
    fn visible(&self) -> Vec<u64> {
        let mut places = vec![];
        let mut out = vec![];
        for id in self.stack.iter().rev().map(|w| w.0) {
            if !places.contains(&place(id)) {
                places.push(place(id));
                out.push(id);
            }
        }
        out
    }
    fn sight(&self) -> Sight {
        let owner = self.owner();
        let fresh = |f: &Frame| f.picture == self.opened;
        let sees = |f: &Frame| owner.is_some_and(|id| f.visible.contains(&id));
        let undrawn = owner == Some(SHEET) && !self.shown.as_ref().is_some_and(fresh);
        let seen = self.shown.as_ref().is_some_and(sees);
        let raised = self.stack.iter().find(|w| Some(w.0) == owner);
        Sight {
            now: self.now,
            owner: owner.map(Self::owner_of),
            next: {
                let mut all = self.stack.iter().rev().map(|w| w.0);
                all.find(|id| Some(*id) != owner && !self.coming.contains(id))
                    .map(Self::owner_of)
            },
            seen,
            in_view: seen && self.frames.iter().all(sees),
            undrawn,
            front: self.shown.as_ref().and_then(|f| f.front),
            behind: self.shown.as_ref().and_then(|f| {
                let front = f.front.map(|o| o.id);
                let mut all = f.visible.iter().copied();
                all.find(|id| Some(*id) != front).map(Self::owner_of)
            }),
            front_since: self.front_since,
            shown: self.shown.as_ref().map_or(0, |f| f.number),
            painted: self.painted,
            raised: raised.map_or(0, |w| w.1),
            raises: self.raises,
            raises_shown: self.shown.as_ref().map_or(0, |f| f.raises),
            menu: owner == Some(MENU),
            chooser: None,
        }
    }
    /// A program brings its window forward. It does not take the keys from the sheet.
    fn comes(&mut self, id: u64) {
        let held = self.owner() == Some(SHEET);
        self.person.came.push((id, self.now));
        self.raise(id);
        if held {
            self.key = Some(SHEET);
        }
    }
    fn raise(&mut self, id: u64) {
        self.raises += 1;
        let i = self.stack.iter().position(|w| w.0 == id).unwrap();
        self.stack.remove(i);
        self.stack.push((id, self.raises));
        if self.open && id != SHEET {
            // The sheet lies over the windows, whoever has the keys.
            let i = self.stack.iter().position(|w| w.0 == SHEET).unwrap();
            let sheet = self.stack.remove(i);
            self.stack.push(sheet);
        }
        self.coming.clear();
        self.key = Some(id);
    }
    /// The next window that is not the one with the keys.
    fn other(&self) -> Option<u64> {
        let mut all = self.stack.iter().rev().map(|w| w.0);
        let owner = self.owner();
        all.find(|&id| {
            Some(id) != owner && ![SHEET, MENU].contains(&id) && !self.coming.contains(&id)
        })
    }
    fn did(&mut self, what: Thing) {
        self.did_at(what, self.now);
    }
    fn did_at(&mut self, what: Thing, at: u64) {
        self.person.done.push(Done {
            at,
            known: self.now,
            what,
            over: if what == Thing::Nothing { at } else { u64::MAX },
        });
    }
    fn choose(&mut self, c: Choice) {
        self.keys.choose(c, self.now, &self.sight());
        self.forget(self.now);
    }
    /// What was held is for nobody now, and the person knows that. But what they typed after
    /// their deed was meant for that.
    fn forget(&mut self, done: u64) {
        if self.keys.waiting() == 0 {
            for i in self.held.drain(..) {
                let p = &mut self.person.presses[i];
                p.fate = match p.at > done {
                    true => Fate::Lost(self.now),
                    false => Fate::Forgotten,
                };
            }
        }
    }
    /// The last thing that was done is a request that has its answer now.
    fn named(&mut self, what: Thing) {
        let (at, done) = (self.now, &mut self.person.done);
        let Some(d) = done.last_mut().filter(|d| d.what == Thing::Asked) else {
            return;
        };
        let over = if what == Thing::Nothing { at } else { u64::MAX };
        if d.over == u64::MAX {
            (d.what, d.known, d.over) = (what, at, over);
        } else {
            // The person had what the screen showed meanwhile.
            done.push(Done {
                at,
                known: at,
                what,
                over,
            });
        }
    }
    fn press(&mut self, code: u16, at: u64) {
        let letter = code < 0xe0;
        let event = |value, time_ns| ScreenInput {
            time_ns,
            kind: KEY,
            code,
            value,
            mods: 0,
        };
        self.look();
        let s = self.sight();
        let heard = self.keys.hear(&event(1, at), &s);
        let held = [0; 4];
        let fate = match self.keys.route(heard, &s, &held) {
            Verdict::Give => Fate::Given(self.owner().unwrap()),
            Verdict::Keep => {
                self.held.push(self.person.presses.len());
                Fate::Held
            }
            Verdict::Drop(_) => Fate::Lost(self.now),
        };
        if let Fate::Given(id) = fate {
            assert!(s.seen && !s.undrawn, "{id} is not to be seen");
        }
        self.person.presses.push(Press {
            at,
            letter,
            fate,
            right: false,
        });
        let mut held = [0; 4];
        if matches!(fate, Fate::Given(_)) {
            held[code as usize / 64] = 1 << (code % 64);
        }
        let up = self.keys.hear(&event(0, at), &s);
        let up = self.keys.route(up, &s, &held);
        assert_eq!(matches!(fate, Fate::Given(_)), matches!(up, Verdict::Give));
        self.lost();
    }
    /// Notes what `Keys` has dropped of what it held.
    fn lost(&mut self) {
        if self.keys.waiting() == 0 {
            for i in self.held.drain(..) {
                self.person.presses[i].fate = Fate::Lost(self.now);
            }
        }
    }
    fn look(&mut self) {
        // A choice that a program has undone is over.
        if let Some(at) = self.undone
            && let Some(d) = self.person.done.last_mut()
        {
            d.over = d.over.min(at);
        }
        let s = self.sight();
        self.keys.look(&s);
        let once = format!("{:?}", self.keys);
        self.keys.look(&s);
        assert_eq!(once, format!("{:?}", self.keys), "a second look changes it");
        self.lost();
    }
    /// The end of a turn of the loop.
    fn turn(&mut self) {
        self.look();
        let s = self.sight();
        if let Some((id, events)) = self.keys.take(s.now, &s, &mut [0; 4]) {
            assert!(s.in_view && !s.undrawn && self.owner() == Some(id));
            let presses = events.iter().filter(|e| e.value == 1);
            let held = self.held.iter().map(|i| self.person.presses[*i].at);
            assert!(presses.map(|e| e.time_ns).eq(held));
            for i in self.held.drain(..) {
                self.person.presses[i].fate = Fate::Given(id);
            }
        }
        self.lost();
        assert!(self.keys.wake_at() > self.now, "it would turn without end");
    }
    /// The loop sleeps, and wakes when `Keys` wants it to.
    fn passes(&mut self, ms: u64) {
        let end = self.now + ms * MS;
        while self.keys.wake_at() <= end {
            self.now = self.keys.wake_at().max(self.now);
            self.turn();
        }
        self.now = end;
    }
    fn opens(&mut self, id: u64) {
        self.raises += 1;
        let had = self.owner();
        self.person.came.push((id, self.now));
        self.stack.push((id, self.raises));
        if self.open {
            let i = self.stack.iter().position(|w| w.0 == SHEET).unwrap();
            let sheet = self.stack.remove(i);
            self.stack.push(sheet);
        }
        if had == Some(SHEET) {
            // It lies below.
        } else if had.is_some_and(|had| program(had) != program(id)) {
            self.key = had;
            self.coming.push(id);
        } else {
            self.key = Some(id);
            self.coming.clear();
        }
    }
    /// The window that the person sees behind the menu.
    fn behind(&self) -> Option<u64> {
        let mut all = self.shown.iter().flat_map(|f| f.visible.iter().copied());
        all.find(|id| *id != MENU)
    }
    /// The person sends the menu away. It goes later, or never.
    fn leaves(&mut self, at: u64) {
        if let Some(id) = self.behind() {
            self.did_at(Thing::Behind(id), at);
            self.keys.send_away(MENU, true, at, &self.sight());
            self.forget(at);
        }
    }
    /// False: nothing would happen.
    fn apply(&mut self, what: Do) -> bool {
        self.now += MS;
        let menu = self.owner() == Some(MENU);
        let no_menu = [Do::Tab, Do::Space, Do::Start, Do::Bar, Do::Pick, Do::Menu];
        let in_menu = [Do::Escape, Do::Row, Do::Enter, Do::LateRow];
        if menu && no_menu.contains(&what) || !menu && in_menu.contains(&what) {
            return false;
        }
        // Nobody chooses a row in a menu that goes, or that is not there yet.
        let goes = |d: &Done| matches!(d.what, Thing::Behind(_)) && self.now < d.at + 2_000 * MS;
        let rows = [Do::Row, Do::Enter, Do::LateRow];
        let there = self
            .shown
            .as_ref()
            .is_some_and(|f| f.visible.contains(&MENU));
        if rows.contains(&what) && (!there || self.person.done.iter().any(goes)) {
            return false;
        }
        match what {
            Do::Press => self.press(4, self.now),
            Do::Shift => self.press(0xe1, self.now),
            Do::Late => {
                let done = self.person.done.last().map_or(0, |d| d.at);
                let shown = self.person.screen.last().map_or(0, |f| f.0);
                let done = done.max(shown);
                let key = self.person.presses.iter().map(|p| p.at).max();
                if key.is_some_and(|k| k >= done) {
                    return false;
                }
                self.press(5, done - MS / 2);
            }
            Do::Menu => {
                if self.open || self.stack.iter().any(|w| w.0 == MENU) {
                    return false;
                }
                self.look();
                self.choose(Choice::Bar);
                self.raises += 1;
                self.stack.push((MENU, self.raises));
                self.coming.clear();
                self.key = Some(MENU);
                self.did(Thing::Window(MENU));
                self.keys.bar_opened(MENU);
            }
            // It is no other choice than the one that the switcher answers.
            Do::Escape if self.keys.awaits_answer() => return false,
            Do::Escape => {
                self.look();
                let e = ScreenInput {
                    time_ns: self.now,
                    kind: KEY,
                    code: 0x29,
                    value: 1,
                    mods: 0,
                };
                let s = self.sight();
                let _ = self.keys.hear(&e, &s);
                let _ = self.keys.hear(&ScreenInput { value: 0, ..e }, &s);
                self.person.presses.push(Press {
                    at: self.now,
                    letter: false,
                    fate: Fate::Forgotten,
                    right: false,
                });
                self.leaves(self.now);
            }
            Do::Row => {
                self.look();
                self.choose(Choice::Click);
                self.did(Thing::New);
                self.keys.start(Some(MENU), self.now, &self.sight());
                self.forget(self.now);
            }
            Do::Enter => {
                self.press(RETURN, self.now);
                if matches!(self.person.presses.last(), Some(p) if p.fate == Fate::Given(MENU)) {
                    self.did(Thing::New);
                }
            }
            Do::LateRow => {
                let last = self.person.presses.iter().map(|p| p.at).max();
                let at = last.unwrap_or(0).saturating_sub(MS / 2);
                if self.person.done.last().is_some_and(|d| d.at >= at) || at == 0 {
                    return false;
                }
                self.look();
                self.did_at(Thing::New, at);
                self.keys.start(Some(MENU), at, &self.sight());
                self.forget(at);
            }
            Do::Click if menu && self.behind().is_none() => return false,
            Do::Click if menu => {
                self.look();
                self.choose(Choice::Click);
                self.leaves(self.now);
            }
            Do::Click | Do::Pick => {
                self.look();
                let Some(id) = self.other().or(self.owner()) else {
                    return false;
                };
                if id != SHEET {
                    self.raise(id);
                }
                self.did(Thing::Window(id));
                self.choose(if what == Do::Click {
                    Choice::Click
                } else {
                    Choice::Here
                });
            }
            Do::Older => {
                let last = self.person.presses.iter().map(|p| p.at).max();
                let at = last.unwrap_or(0).saturating_sub(MS / 2);
                if self.person.done.last().is_some_and(|d| d.at >= at) || at == 0 {
                    return false;
                }
                self.look();
                if menu {
                    if self.behind().is_none() {
                        return false;
                    }
                    self.keys.choose(Choice::Click, at, &self.sight());
                    self.leaves(at);
                } else {
                    let Some(id) = self.other() else { return false };
                    self.raise(id);
                    self.did_at(Thing::Window(id), at);
                    self.keys.choose(Choice::Here, at, &self.sight());
                    self.forget(at);
                }
            }
            Do::Tab => {
                self.look();
                self.did(Thing::Asked);
                self.choose(Choice::Switcher(SWITCHER));
            }
            Do::Answer | Do::Refuse => {
                self.look();
                let due = self.keys.due(SWITCHER);
                if due.is_none() && what == Do::Refuse {
                    return false;
                }
                let Some(id) = self.other() else {
                    return false;
                };
                let counts = due.is_some_and(|d| !d.overruled);
                let done = what == Do::Answer && (due.is_none() || counts);
                if done && counts {
                    self.raise(id);
                } else if done {
                    self.comes(id);
                }
                // Of several answers in time the last one counts. Late ones are carried out
                // one by one.
                let late = self.person.done.last().is_some_and(|d| d.over != u64::MAX);
                if due.is_some_and(|d| d.last || done && late) && counts {
                    self.named(if done {
                        Thing::Window(id)
                    } else {
                        Thing::Nothing
                    });
                }
                if due.is_some() {
                    let asked = Asked {
                        by: SWITCHER,
                        activate: true,
                        done,
                        answer: due,
                        moved: done,
                        ..Default::default()
                    };
                    self.keys.asked(&asked, &self.sight());
                }
            }
            Do::Space => {
                self.look();
                if self.open {
                    self.open = false;
                    self.stack.retain(|w| w.0 != SHEET);
                    self.key = None;
                    let before = self.before.filter(|b| self.stack.iter().any(|w| w.0 == *b));
                    if let Some(id) = before {
                        self.raise(id);
                    }
                    let to = self.owner();
                    self.did(to.map_or(Thing::Nothing, Thing::Window));
                    self.keys.release_sheet(self.now);
                    self.choose(Choice::Here);
                } else {
                    self.before = self.owner();
                    (self.open, self.opened) = (true, self.opened + 1);
                    self.raises += 1;
                    self.stack.push((SHEET, self.raises));
                    self.coming.clear();
                    self.key = Some(SHEET);
                    self.did(Thing::Sheet(self.opened));
                    self.choose(Choice::Sheet(SHEET));
                }
            }
            Do::Picture => {
                if !self.open || self.picture == self.opened {
                    return false;
                }
                self.picture = self.opened;
            }
            Do::Start => {
                self.look();
                self.did(Thing::New);
                self.keys.start(None, self.now, &self.sight());
                self.forget(self.now);
            }
            Do::Opens => {
                if self.stack.len() > 5 {
                    return false;
                }
                let id = self.next;
                // 9 is the sheet.
                self.next += 1 + u64::from(id == 8);
                self.opens(id);
            }
            Do::Dialog => {
                let Some(id) = self.owner().filter(|&id| id < 100 && id != SHEET) else {
                    return false;
                };
                if self.stack.len() > 5 {
                    return false;
                }
                let all = self.stack.iter().filter(|w| program(w.0) == id).count() as u64;
                self.opens(id + 100 * all);
            }
            Do::Goes | Do::Hides => {
                let mut all = self.stack.iter().rev().map(|w| w.0);
                let Some(id) = all.nth(usize::from(what == Do::Hides)) else {
                    return false;
                };
                if id == SHEET {
                    return false;
                }
                self.stack.retain(|w| w.0 != id);
                self.coming.retain(|c| *c != id);
                self.key.take_if(|k| *k == id);
            }
            Do::Bar => {
                self.look();
                // It can do nothing, and then the window in front was meant.
                self.did(self.owner().map_or(Thing::Nothing, Thing::Window));
                self.choose(Choice::Bar);
            }
            Do::BarActs => {
                let Some(id) = self.other() else { return false };
                self.look();
                let started = matches!(
                    self.keys.state,
                    State::Nobody {
                        why: Why::Started(Some(_), _),
                        ..
                    }
                );
                let bar = self.keys.awaits_bar() || started;
                if bar {
                    self.raise(id);
                } else {
                    self.comes(id);
                }
                if bar && let Some(d) = self.person.done.last_mut() {
                    (d.what, d.known, d.over) = (Thing::Window(id), self.now, u64::MAX);
                }
                let asked = Asked {
                    by: BAR,
                    activate: true,
                    done: true,
                    bar: true,
                    moved: true,
                    ..Default::default()
                };
                self.keys.asked(&asked, &self.sight());
            }
            Do::Paint => {
                if self.frames.len() == 3 {
                    return false;
                }
                self.painted += 1;
                let visible = self.visible();
                let front = self.coming.last().copied().or(self.owner());
                let front = front.filter(|id| visible.contains(id));
                self.frames.push_back(Frame {
                    number: self.painted,
                    painted: self.now,
                    front: front.map(Self::owner_of),
                    visible,
                    picture: self.picture,
                    raises: self.raises,
                });
            }
            Do::Show => {
                let Some(f) = self.frames.pop_front() else {
                    return false;
                };
                self.look();
                let id = |f: &Option<Owner>| f.map(|o| o.id);
                let before = self.shown.as_ref().and_then(|f| id(&f.front));
                if before != id(&f.front) {
                    self.front_since = self.now;
                }
                let new = self.coming.iter().rposition(|c| f.visible.contains(c));
                if let Some(i) = new {
                    self.key = Some(self.coming[i]);
                    self.coming.drain(..=i);
                }
                self.person.screen.push((self.now, f.clone()));
                self.shown = Some(f);
            }
            Do::Short => self.passes(450),
            Do::Pause => self.passes(600),
            Do::Long => self.passes(10_000),
        }
        let (now, owner) = (self.now, self.owner().map(program));
        let chosen = self.person.done.last().map(|d| d.what);
        self.undone = match chosen {
            Some(Thing::Window(id)) if owner != Some(program(id)) => self.undone.or(Some(now)),
            _ => None,
        };
        // A request that nobody has answered is over by itself.
        if let Some(d) = self.person.done.last_mut()
            && (d.over, d.what) == (u64::MAX, Thing::Asked)
            && now >= d.at + 2_000 * MS
        {
            d.over = d.at + 2_000 * MS;
        }
        true
    }
    /// A press in a window that was in front for half a second, and no other key and no
    /// deed since, has to arrive.
    fn arrives(&self) -> Result<(), String> {
        let p = &self.person;
        let Some(press) = p.presses.last().filter(|k| k.letter) else {
            return Ok(());
        };
        let from = press.at.saturating_sub(QUIET);
        let recent = |t: u64| t > from;
        let others = &p.presses[..p.presses.len() - 1];
        let front = p.seen(from).and_then(|f| f.front);
        let same = p.screen.iter().filter(|(t, _)| recent(*t));
        let same = same.fold(true, |s, (_, f)| {
            s && f.front.map(|o| o.id) == front.map(|o| o.id)
        });
        let settled = p.done.last().is_none_or(|d| {
            !recent(d.known)
                && match d.what {
                    Thing::Window(id) | Thing::Behind(id) => {
                        front.is_some_and(|o| o.id == id) || press.at >= d.over
                    }
                    Thing::New => true,
                    Thing::Sheet(_) => front.is_some_and(|o| o.id == SHEET),
                    _ => press.at >= d.over,
                }
        });
        // Until then the menu counts as gone.
        let leaves = |d: &Done| matches!(d.what, Thing::Behind(_)) && press.at < d.at + 2_000 * MS;
        if !matches!(press.fate, Fate::Lost(_))
            || front.is_some_and(|o| o.id == MENU) && p.done.iter().any(leaves)
            || others
                .iter()
                .any(|k| recent(k.at) || matches!(k.fate, Fate::Lost(t) if recent(t)))
            || !same
            || !settled
            || front.is_none()
            || front.is_some_and(|o| o.id == SHEET)
                && p.seen(from).is_some_and(|f| f.picture != self.opened)
            || front.map(|o| o.id) != self.owner()
        {
            return Ok(());
        }
        // The loop hears of a request without an answer when it looks.
        Err(format!("{} is for {front:?} and lost", press.at / MS))
    }
    /// The line goes on where it was, whatever is painted and shown meanwhile.
    fn goes_on(&mut self, what: Do) -> Result<(), String> {
        let s = self.sight();
        let was = self.calm.take();
        let was = was.filter(|_| s.owner.map(|o| program(o.id)) == was);
        // One that nobody saw cannot hand them on, also not to its own window.
        let owner = s.owner.map(|o| o.id);
        let was = was.filter(|_| self.unseen.is_none() || self.unseen == owner);
        self.unseen = owner.filter(|_| !s.seen);
        let letter = self.person.presses.last().filter(|_| what == Do::Press);
        if let Some(Press { fate, at, .. }) = letter {
            match fate {
                Fate::Given(id) => self.calm = Some(program(*id)),
                // A dialog that no frame has shown gets no letter yet.
                _ if was.is_some() && s.seen => {
                    return Err(format!("{} is lost in the middle of a line", at / MS));
                }
                _ => {}
            }
            return Ok(());
        }
        let deeds = [
            Do::Late,
            Do::Click,
            Do::Older,
            Do::Tab,
            Do::Refuse,
            Do::Space,
            Do::Start,
            Do::Bar,
            Do::Pick,
            Do::Menu,
            Do::Escape,
            Do::Row,
            Do::Enter,
            Do::LateRow,
        ];
        // A frame from before the last deed says nothing, as long as that deed stands.
        let done = self.person.done.last().filter(|d| d.over == u64::MAX);
        // After a start what is in front says who has the keys, and a menu that was sent away
        // and has stayed is like any other window.
        let done = done.filter(|d| !matches!(d.what, Thing::New | Thing::Behind(_)));
        let done = done.map_or(0, |d| d.at);
        let sees =
            |f: &Frame| f.painted <= done || f.front.is_none_or(|o| Some(program(o.id)) == was);
        self.calm = was.filter(|_| !deeds.contains(&what) && self.shown.as_ref().is_none_or(sees));
        Ok(())
    }
    fn step(&mut self, what: Do) -> Option<Result<(), String>> {
        if !self.apply(what) {
            return None;
        }
        let pressed = matches!(what, Do::Press | Do::Late);
        let arrives = if pressed { self.arrives() } else { Ok(()) };
        let arrives = self.goes_on(what).and(arrives);
        self.lost();
        if !self.busy {
            self.turn();
        }
        let done = arrives.and_then(|()| self.person.check(self));
        for p in &mut self.person.presses {
            p.right |= matches!(p.fate, Fate::Given(_));
        }
        Some(done)
    }
}
fn every(s: &Stage, each: &[Do], row: &mut Vec<Do>, left: usize, count: &mut usize) {
    for &what in each {
        let mut next = s.clone();
        row.push(what);
        if let Some(done) = next.step(what) {
            *count += 1;
            if let Err(why) = done {
                panic!("{row:?}: {why}\n{:?}\n{:?}", next.keys, next.person);
            }
            if left > 1 {
                every(&next, each, row, left - 1, count);
            }
        }
        row.pop();
    }
}
#[test]
fn every_row_of_five() {
    // Shorter faults first, so that the row that is found is the shortest.
    for steps in 1..=5 {
        let mut count = 0;
        every(&Stage::new(), &EACH, &mut vec![], steps, &mut count);
        assert!(count > 10usize.pow(steps as u32), "{count}");
    }
}
/// The menu is open and on the screen.
fn in_menu() -> Stage {
    let mut s = Stage::new();
    for what in [Do::Menu, Do::Paint, Do::Show, Do::Pause] {
        assert_eq!(s.step(what), Some(Ok(())));
    }
    s
}
#[test]
fn every_row_of_five_in_a_menu() {
    for steps in 1..=5 {
        let mut count = 0;
        every(&in_menu(), &IN_MENU, &mut vec![], steps, &mut count);
        assert!(count > 6usize.pow(steps as u32), "{count}");
    }
}
/// Rows that are too long for `every_row`, and too rare for the random ones.
#[test]
fn rows_that_were_wrong_once() {
    use Do::*;
    let rows: [&[Do]; 4] = [
        // A program brings the window behind the closed menu forward, and another one shows.
        &[
            Click, Opens, Goes, Escape, Opens, Paint, BarActs, Press, Opens, Pause, Show, Press,
        ],
        // The window above a menu that was closed goes before the menu.
        &[Click, Opens, Paint, Show, Press, Goes, Press],
        // The same long after that.
        &[Escape, BarActs, Long, Paint, Show, Press, Goes, Press],
        // A letter from before the click on a row is read after it.
        &[BarActs, Click, Press, Press, Goes, Goes, Opens, Row, Late],
    ];
    for row in rows {
        let mut s = in_menu();
        for &what in row {
            assert_eq!(s.step(what), Some(Ok(())), "{what:?} in {row:?}");
        }
    }
}
/// More of them: `WALKS=900000 cargo test -p windowd --lib long_random_rows`.
#[test]
fn long_random_rows() {
    let anywhere: Vec<_> = EACH.into_iter().chain(MORE).collect();
    let rows = std::env::var("WALKS").map_or(20_000, |n| n.parse().unwrap());
    for seed in 0..rows {
        let mut dice = 0x9e37_79b9_7f4a_7c15u64.wrapping_mul(seed + 1);
        let mut roll = |n: usize| {
            dice ^= dice << 13;
            dice ^= dice >> 7;
            dice ^= dice << 17;
            (dice >> 20) as usize % n
        };
        // Every third row begins in the menu.
        let (mut s, all) = match seed % 3 {
            0 => (in_menu(), &IN_MENU[..]),
            _ => (Stage::new(), &anywhere[..]),
        };
        let mut row = vec![];
        while row.len() < 12 {
            let what = all[roll(all.len())];
            // Several things can come in one turn of the loop.
            s.busy = !matches!(what, Do::Short | Do::Pause | Do::Long) && roll(4) == 0;
            let mut next = s.clone();
            let Some(done) = next.step(what) else {
                continue;
            };
            row.push(what);
            if let Err(why) = done {
                panic!("{seed} {row:?}: {why}\n{:?}\n{:?}", next.keys, next.person);
            }
            s = next;
        }
    }
}
