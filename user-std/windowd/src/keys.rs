//! Who gets a key. This is all that decides it, and it knows no scene and no client:
//! the desk tells it what is on the screen (`Sight`) and what the person did.
//!
//! The keys are in one of three states. They have an owner, and then every press since a
//! certain time is for that window. They wait for something that the person chose: at most
//! 64 of them, and never without an end. Or they are for nobody, and nothing is kept.
//!
//! A line that has lost a part, or that would go on in another window than it began in,
//! must not be run by the Return at its end. So no press counts after that before the
//! person has paused for half a second. docs/invariants.md has the rules (D7e).
use std::collections::BTreeMap;
use sumi_proto::{input::KEY, screen::ScreenInput};

/// Presses and repeats that wait. Each press can add one release.
const MAX_KEYS: usize = 64;
/// How long the switcher has for its answer, and the bar for what a click on it does.
const ANSWER_NS: u64 = 2_000_000_000;
/// How long keys wait for the picture of what the person chose.
const PICTURE_NS: u64 = 10_000_000_000;
/// A menu or launcher that the person closed goes in this time, or it counts as what is
/// to be seen: a window in front.
const LEAVES_NS: u64 = 2_000_000_000;
/// How long no key may be pressed before the next one counts.
const PAUSE_NS: u64 = 500_000_000;
/// How long a key is down before it is taken for one that hangs, whether it repeats
/// or not. A modifier is never taken for that: with it down a letter would mean
/// something else.
const HANGS_NS: u64 = 10_000_000_000;
/// The first key that is a modifier: Shift, Super and the like. They are not part of
/// a line, as each key says which of them were down with it.
const MODIFIERS: u16 = 0xe0;
/// It chooses a row in a menu.
const RETURN: u16 = 0x28;

/// Whether a line has a hole if this reaches no window. A repeat is enough: after a
/// held Backspace that is cut short, Return runs a line that is half erased.
pub fn types(kind: u16, code: u16, value: i32) -> bool {
    kind == KEY && code < MODIFIERS && value != 0
}
fn typed(e: &ScreenInput) -> bool {
    types(e.kind, e.code, e.value)
}

/// A window that has the keys, or is in front. It may be gone since.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owner {
    pub id: u64,
    /// The window that this one belongs to, or itself.
    pub root: u64,
    pub pid: Option<u64>,
}
impl Owner {
    /// Whether one program reads what is typed into both.
    pub fn shares(&self, other: &Self) -> bool {
        self.root == other.root || self.pid.is_some() && self.pid == other.pid
    }
}
/// What `Keys` sees of the desk.
#[derive(Clone, Copy, Debug)]
pub struct Sight {
    /// The time of this turn of the loop.
    pub now: u64,
    /// The window that has the keys on the desk.
    pub owner: Option<Owner>,
    /// The one that has them if that goes.
    pub next: Option<Owner>,
    /// The last frame shows it, if not always in front.
    pub seen: bool,
    /// And so do all that are on their way.
    pub in_view: bool,
    /// It is the sheet, and no picture from after it was opened is on the screen.
    pub undrawn: bool,
    /// It is a menu of the bar.
    pub menu: bool,
    /// The window in front in the last frame, as it was when that was painted.
    pub front: Option<Owner>,
    /// The one below that in the same frame.
    pub behind: Option<Owner>,
    /// When the display first showed that one in front.
    pub front_since: u64,
    /// The numbers of the last frame that was shown, and of the last one painted.
    pub shown: u64,
    pub painted: u64,
    /// When the owner last opened or came to the front, counted. Then how often a window has
    /// done that so far, and until the last frame that was shown was painted.
    pub raised: u64,
    pub raises: u64,
    pub raises_shown: u64,
    /// The launcher, if the person called it.
    pub chooser: Option<u64>,
}

/// Whether the rest of the line that the person is typing may go on.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
enum Line {
    #[default]
    Whole,
    /// It would go on in another window. A choice of the person or a pause ends that.
    Moved,
    /// A part of it is lost. Only a pause ends that.
    Hole,
}
/// Which keys are down, and when the last one was typed.
#[cfg_attr(test, derive(Clone))]
#[derive(Default, Debug)]
struct Typing {
    /// When a key was last pressed or repeated, whatever it was for, or when keys
    /// were last lost if that was later. Before that nobody could see the loss.
    last: u64,
    /// The keys that are down, and since when.
    down: BTreeMap<u16, u64>,
}
impl Typing {
    /// Answers whether this is a press after a pause: that is long enough, and no other
    /// key is down. No window heard of that one, so it would not know of the chord. A
    /// key that hangs is held by nobody.
    fn hear(&mut self, e: &ScreenInput) -> bool {
        if e.code >= 256 {
            return false;
        }
        let since = self.down.remove(&e.code);
        if e.value == 0 {
            return false;
        }
        let hangs =
            |code: u16, since: u64| code < MODIFIERS && e.time_ns.saturating_sub(since) >= HANGS_NS;
        let since = since.filter(|_| e.value != 1).unwrap_or(e.time_ns);
        let mut paused = false;
        if !hangs(e.code, since) {
            paused = e.value == 1
                && e.time_ns.saturating_sub(self.last) >= PAUSE_NS
                && self.down.iter().all(|(&c, &t)| hangs(c, t));
            self.last = self.last.max(e.time_ns);
        }
        self.down.insert(e.code, since);
        paused
    }
}

/// Keys that wait.
#[cfg_attr(test, derive(Clone))]
#[derive(Default, Debug)]
struct Queue {
    events: Vec<ScreenInput>,
    /// Keys whose press waits here and whose release has not come yet.
    held: [u64; 4],
    keys: usize,
}
fn bit(code: u16) -> (usize, u64) {
    (code as usize / 64, 1 << (code % 64))
}
/// Whether this key is down in what `held` stands for. It has no place for all codes.
pub fn is_down(held: &[u64; 4], code: u16) -> bool {
    let (i, bit) = bit(code);
    held.get(i).is_none_or(|word| word & bit != 0)
}
impl Queue {
    /// False: there is no room for it.
    fn push(&mut self, e: &ScreenInput) -> bool {
        let (i, bit) = bit(e.code);
        let Some(word) = self.held.get_mut(i) else {
            return true;
        };
        if e.value == 0 {
            *word &= !bit;
        } else if self.keys == MAX_KEYS {
            return false;
        } else {
            *word |= bit;
            self.keys += 1;
        }
        self.events.push(*e);
        true
    }
    /// An open menu takes the releases, so they are due now.
    fn release(&mut self, time_ns: u64) {
        for code in (0..256).filter(|&code| is_down(&self.held, code)) {
            self.events.push(ScreenInput {
                time_ns,
                kind: KEY,
                code,
                value: 0,
                mods: 0,
            });
        }
        self.held = [0; 4];
    }
}

#[cfg_attr(test, derive(Clone))]
#[derive(Debug)]
enum State {
    /// Presses from `from` on are for the owner. Frames up to number `drawn` are from
    /// before that, and may show another window in front.
    Has { from: u64, drawn: u64 },
    /// Presses from `at` on wait for something that the person chose then.
    Waits {
        goal: Goal,
        at: u64,
        until: u64,
        queue: Queue,
    },
    /// Presses are for nobody. No press from before `since` counts later.
    Nobody { why: Why, since: u64 },
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Goal {
    /// The window that this switcher's last answer will name.
    Answer(u64),
    /// What the bar does after a click. If that is nothing, it is this window, which had
    /// the keys then.
    Bar(Option<u64>),
    Window(u64),
    /// The sheet that Super+Space brought.
    Sheet(u64),
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Why {
    /// No window has the keys.
    NoWindow,
    /// No frame has shown the owner in front yet.
    Unseen,
    /// The person has started a program, and which window that opens nobody knows. With
    /// the menu of the bar that they did it in, and the count of raises that
    /// they knew of.
    Started(Option<u64>, u64),
    /// The owner is a menu or launcher that the person has closed.
    Leaving,
    /// The sheet is open without a picture, and what waited for it is lost.
    Spent,
}
/// What the person chose.
#[derive(Clone, Copy, Debug)]
pub enum Choice {
    /// The window that has the keys now, with a click.
    Click,
    /// The same with a shortcut. If that left the keys where they were, what waits for
    /// that window still belongs to it.
    Here,
    /// The launcher. It can come later, or never. Until then nothing new has the keys.
    Launcher,
    /// What this switcher will name.
    Switcher(u64),
    /// What the bar will do.
    Bar,
    /// This sheet, with the key or the hand.
    Sheet(u64),
    /// The same, and the bar brings it.
    SheetOfBar(u64),
    /// The same, for a press from a while ago. A choice in the switcher since then counts.
    OwedSheet(u64),
}
/// A choice that the switcher has still to answer. It answers in order.
#[derive(Clone, Copy, Debug)]
struct Due {
    by: u64,
    until: u64,
    overruled: bool,
}
/// An answer that was due.
#[derive(Clone, Copy, Debug)]
pub struct Answer {
    /// The person chose something else since.
    pub overruled: bool,
    /// No other one is due from the same switcher.
    pub last: bool,
}
/// What a client asked the desk for, and what came of it.
#[derive(Clone, Copy, Default, Debug)]
pub struct Asked {
    pub by: u64,
    /// It is the bar.
    pub bar: bool,
    /// To bring a window to the front.
    pub activate: bool,
    /// Whether it was done, and whether the keys went to another window by it.
    pub done: bool,
    pub moved: bool,
    /// It was the answer of the switcher to this.
    pub answer: Option<Answer>,
    /// The person stands behind it for another reason.
    pub chosen: bool,
    /// The sheet keeps the keys.
    pub kept: bool,
}
/// A key that `Keys` has heard. `route` needs one, so none is given out unheard.
#[must_use]
pub struct Heard(ScreenInput);
#[derive(Debug, PartialEq)]
pub enum Verdict {
    /// To the owner.
    Give,
    /// It waits.
    Keep,
    /// To nobody. The log of a test desktop says why.
    Drop(&'static str),
}

#[derive(Clone, Copy, Debug)]
struct Closed {
    id: u64,
    at: u64,
    /// The window that the person saw behind it, or the bar brought there.
    behind: Option<Owner>,
    /// How often a window had come forward until then, as far as the person saw.
    raises: u64,
}
/// A Return or a click that a window got. Its program can say later that this has started
/// another one.
#[derive(Clone, Copy, Debug)]
pub struct Press {
    root: u64,
    at: u64,
    /// The count of raises that the person knew of.
    knew: u64,
    /// And the whole count then.
    pub raises: u64,
}
#[cfg_attr(test, derive(Clone))]
#[derive(Debug)]
pub struct Keys {
    /// Who had them when `Keys` looked last.
    owner: Option<Owner>,
    state: State,
    line: Line,
    typing: Typing,
    /// When the last press was made that a window got.
    given: u64,
    /// What the switcher has still to answer, oldest first.
    due: Vec<Due>,
    /// The menu or launcher that the person closed last. One that goes without this did so by
    /// itself.
    closed: Option<Closed>,
    /// The count of raises when the person last brought a window forward.
    raises: u64,
    /// What the person did last, if a window can start a program for it.
    press: Option<Press>,
    /// Keys were lost, and the log does not know of it yet.
    lost: bool,
}
impl Default for Keys {
    fn default() -> Self {
        Self {
            owner: None,
            state: State::Nobody {
                why: Why::NoWindow,
                since: 0,
            },
            line: Line::Whole,
            typing: Typing::default(),
            given: 0,
            due: Vec::new(),
            closed: None,
            raises: 0,
            press: None,
            lost: false,
        }
    }
}
impl Keys {
    /// What programs and frames did since. Twice is as good as once.
    pub fn look(&mut self, s: &Sight) {
        let old = std::mem::replace(&mut self.owner, s.owner);
        let same = old.map(|o| o.id) == s.owner.map(|o| o.id);
        let was_closed = old.is_some_and(|o| self.follows(o.id, s));
        let leaves = s.owner.is_some_and(|o| self.leaves(o.id, s.now));
        let ours = same
            || was_closed
            || leaves
            || (s.owner.zip(old))
                .is_some_and(|(new, old)| new.shares(&old) || s.chooser == Some(new.id));
        let moves = !ours && old.is_some();
        match self.state {
            State::Has { from, .. } if !ours => {
                self.line_moves(moves);
                self.settle(from, s);
            }
            State::Has { from, .. } if !same && (!s.in_view || leaves) => {
                self.settle(from, s);
            }
            State::Has { drawn, .. } => {
                let other = |f: Owner| s.owner.is_some_and(|o| !f.shares(&o));
                if s.shown > drawn && s.front.is_some_and(other) {
                    // The screen shows something else than what was chosen.
                    self.line_moves(self.given > s.front_since);
                    self.nobody(Why::Unseen, s.now);
                }
            }
            // Nothing waits that `take` has to hand over.
            State::Waits { ref queue, .. }
                if queue.events.is_empty() && self.arrived(s).is_some() =>
            {
                self.end_wait(s);
            }
            State::Waits { goal, .. } => match goal {
                Goal::Answer(_) => self.line_moves(moves),
                Goal::Bar(_) if ours => {}
                Goal::Window(id) if s.owner.is_some_and(|o| o.id == id) => {}
                Goal::Bar(_) | Goal::Window(_) => {
                    self.fail(s.now, s);
                    self.line_moves(moves);
                }
                Goal::Sheet(_) => {}
            },
            State::Nobody { why, since } => match why {
                Why::Started(_, raises) => {
                    // Not one that was behind the menu, and not one that was in front.
                    let front = s.front.map(|f| f.id) == s.owner.map(|o| o.id);
                    let new = s.raised > raises && s.front_since >= since;
                    if front && s.owner.is_some() && new {
                        self.settle(since, s);
                    }
                }
                Why::Leaving if was_closed => {
                    self.has_or(Why::Unseen, since, s);
                }
                _ => {
                    self.line_moves(moves);
                    self.settle(since, s);
                }
            },
        }
    }
    /// The line would go on in another window, if `moves`. Nothing is lost by that yet.
    fn line_moves(&mut self, moves: bool) {
        if moves && self.line == Line::Whole {
            self.line = Line::Moved;
        }
    }
    /// The person says what the next keys are for. So no line goes on in another window
    /// than it was meant for, but one with a hole could still be run.
    fn chosen(&mut self) {
        if self.line == Line::Moved {
            self.line = Line::Whole;
        }
    }
    /// The answers that are due do not count, but they stay counted. So none of them is
    /// taken for the one to a later choice.
    fn overrule(&mut self) {
        for due in &mut self.due {
            due.overruled = true;
        }
    }
    /// Whether the person closed this one, and the window behind it is next, or another one
    /// of its program. One that comes forward since is not, also if it was there.
    fn follows(&self, id: u64, s: &Sight) -> bool {
        let next = |c: Closed| (s.owner.zip(c.behind)).is_some_and(|(o, b)| o.shares(&b));
        self.closed
            .is_some_and(|c| c.id == id && next(c) && s.raised <= c.raises)
    }
    pub fn is_closed(&self, id: u64) -> bool {
        self.closed.is_some_and(|c| c.id == id)
    }
    /// Whether it can be expected to go yet.
    fn leaves(&self, id: u64, now: u64) -> bool {
        let still = |c: Closed| c.id == id && now < c.at.saturating_add(LEAVES_NS);
        self.closed.is_some_and(still)
    }
    fn nobody(&mut self, why: Why, since: u64) {
        self.state = State::Nobody { why, since };
    }
    /// The owner has the keys if it is in view, by the person's choice.
    fn has_or(&mut self, why: Why, from: u64, s: &Sight) {
        if s.owner.is_some() && s.in_view && !s.undrawn {
            let drawn = s.painted;
            self.state = State::Has { from, drawn };
        } else {
            self.nobody(why, from);
        }
    }
    /// The one way out of a wait: the window that the screen shows in front has the
    /// keys, if the desk says so too. No press from before `t` is for it.
    fn settle(&mut self, mut t: u64, s: &Sight) {
        let Some(owner) = s.owner else {
            return self.nobody(Why::NoWindow, t);
        };
        if s.undrawn {
            return self.nobody(Why::Spent, t);
        }
        if s.front.is_none_or(|f| f.id != owner.id) {
            return self.nobody(Why::Unseen, t);
        }
        if self.leaves(owner.id, s.now) {
            return self.nobody(Why::Leaving, t);
        }
        if let Some(closed) = self.closed.take_if(|c| c.id == owner.id) {
            // It has stayed, and is a window like any other from then on.
            t = t.max(closed.at.saturating_add(LEAVES_NS));
        }
        self.state = State::Has {
            from: s.front_since.max(t),
            drawn: s.shown,
        };
    }
    /// What waits is for nobody. The person did not choose that.
    fn fail(&mut self, now: u64, s: &Sight) {
        self.lose_queue(s.now);
        if let State::Waits { until, .. } = self.state {
            self.settle(now.min(until), s);
        }
    }
    fn lose_queue(&mut self, now: u64) {
        if let State::Waits { queue, .. } = &mut self.state
            && std::mem::take(queue).events.iter().any(typed)
        {
            self.press = None;
            self.lose(now);
        }
    }
    /// Keys that can be part of a line reached no window. That can be long after they
    /// were pressed.
    pub fn lose(&mut self, now: u64) {
        (self.line, self.lost) = (Line::Hole, true);
        self.typing.last = self.typing.last.max(now);
    }
    /// The same for this key.
    pub fn lose_key(&mut self, e: &ScreenInput, now: u64) {
        if typed(e) {
            self.lose(now);
        }
    }
    /// What has waited until `now` is over.
    fn expire(&mut self, now: u64, s: &Sight) {
        let State::Waits {
            goal, until, at, ..
        } = &mut self.state
        else {
            return;
        };
        if now < *until {
            return;
        }
        match *goal {
            // It did nothing, and the window from the click may still have to show.
            Goal::Bar(Some(had)) if s.owner.is_some_and(|o| o.id == had) => {
                (*goal, *until) = (Goal::Window(had), at.saturating_add(PICTURE_NS));
                self.expire(now, s);
            }
            Goal::Sheet(_) => {
                let since = *until;
                self.lose_queue(s.now);
                self.nobody(Why::Spent, since);
            }
            _ => self.fail(now, s),
        }
    }

    /// Every key of the seat, before anything is done with it.
    pub fn hear(&mut self, e: &ScreenInput, s: &Sight) -> Heard {
        self.look(s);
        // What ends at this very moment does so after the key.
        self.expire(e.time_ns.saturating_sub(1), s);
        if self.typing.hear(e) {
            self.line = Line::Whole;
            if let State::Nobody {
                why: Why::Started(..),
                since,
            } = self.state
                && e.time_ns.saturating_sub(since) >= PAUSE_NS
            {
                self.settle(since, s);
            }
        }
        Heard(*e)
    }
    /// Whose a key is that windowd does not need itself. `held` has the keys that are
    /// down in the owner.
    pub fn route(&mut self, heard: Heard, s: &Sight, held: &[u64; 4]) -> Verdict {
        let e = heard.0;
        let down = is_down(held, e.code);
        if let State::Waits { queue, .. } = &mut self.state
            && e.value != 1
        {
            if is_down(&queue.held, e.code) {
                return self.keep(&e, s);
            }
            // The window that saw the press gets the release.
            return match (e.value, down) {
                (0, true) => Verdict::Give,
                _ => Verdict::Drop("its press was for another window"),
            };
        }
        if e.value == 0 {
            return match down {
                true => Verdict::Give,
                false => Verdict::Drop("its press was for another window"),
            };
        }
        let menu = s.owner.map(|o| o.id).filter(|_| s.menu);
        match self.state {
            // A line that has moved can still be for what the switcher names.
            State::Waits { at, goal, .. }
                if e.time_ns < at
                    || self.line == Line::Hole
                    || self.line == Line::Moved && !matches!(goal, Goal::Answer(_)) =>
            {
                // What waits already would have a hole.
                self.lose_queue(s.now);
                self.lost(&e, s, "in a pause or after a wait")
            }
            State::Waits { .. } => self.keep(&e, s),
            State::Has { from, .. } => {
                if self.line != Line::Whole || e.time_ns < from {
                    self.lost(&e, s, "in a pause or after a wait")
                } else if !s.seen {
                    self.lost(&e, s, "no window with the keys is on the screen")
                } else if e.value == 2 && !down {
                    Verdict::Drop("its press was for another window")
                } else {
                    self.give(&e, menu, s)
                }
            }
            State::Nobody {
                why: Why::Started(from, _),
                since,
            } => {
                // It starts nothing if the person goes on in the menu. If it does, what
                // is typed into the menu has no end in another window.
                let front = s.front.map(|f| f.id) == menu;
                let there = from.is_some() && from == menu && front && e.time_ns >= since;
                let there = there && self.line != Line::Hole;
                if there && (e.value == 1 || down) {
                    self.line_moves(typed(&e));
                    self.give(&e, menu, s)
                } else if e.value == 2 {
                    // It is down since before that. No line goes on with it.
                    Verdict::Drop("its press was for another window")
                } else {
                    self.lost(&e, s, "in a pause or after a wait")
                }
            }
            State::Nobody { why, .. } => self.lost(
                &e,
                s,
                match why {
                    Why::Unseen => "nobody had seen its window in front",
                    Why::NoWindow => "no window with the keys is on the screen",
                    _ => "in a pause or after a wait",
                },
            ),
        }
    }
    fn lost(&mut self, e: &ScreenInput, s: &Sight, why: &'static str) -> Verdict {
        self.lose_key(e, s.now);
        Verdict::Drop(why)
    }
    fn keep(&mut self, e: &ScreenInput, s: &Sight) -> Verdict {
        let State::Waits { goal, queue, .. } = &mut self.state else {
            return Verdict::Drop("nothing waits");
        };
        if queue.push(e) {
            if let (Goal::Sheet(id), RETURN, 1) = (*goal, e.code, e.value) {
                self.pressed(id, e.time_ns, s);
            }
            return Verdict::Keep;
        }
        // So none after it waits either: text with a hole in it is worse than no text.
        let sheet = matches!(goal, Goal::Sheet(_));
        self.lose_queue(s.now);
        if sheet {
            self.nobody(Why::Spent, e.time_ns);
        }
        self.lost(e, s, "too many wait")
    }
    fn give(&mut self, e: &ScreenInput, menu: Option<u64>, s: &Sight) -> Verdict {
        if typed(e) && e.value == 1 {
            self.given = self.given.max(e.time_ns);
        }
        if (e.code, e.value) == (RETURN, 1) {
            match s.owner {
                Some(_) if menu.is_some() => self.start(menu, e.time_ns, s),
                Some(owner) => self.pressed(owner.root, e.time_ns, s),
                None => {}
            }
        }
        Verdict::Give
    }
    fn pressed(&mut self, root: u64, at: u64, s: &Sight) {
        self.press = Some(Press {
            root,
            at,
            knew: self.raises.max(s.raises_shown),
            raises: s.raises,
        });
    }
    /// The last Return or click that this window got, if the person has chosen nothing since.
    /// It is good for one start.
    pub fn take_press(&mut self, root: u64) -> Option<Press> {
        self.press.take_if(|p| p.root == root)
    }

    /// Whether keys wait that the person typed after what they did at `at`.
    fn typed_since(&self, at: u64) -> bool {
        let later = |e: &ScreenInput| typed(e) && e.time_ns > at;
        matches!(&self.state, State::Waits { queue, .. } if queue.events.iter().any(later))
    }
    /// The person chose something at `at`, and the desk has done it.
    pub fn choose(&mut self, c: Choice, at: u64, s: &Sight) {
        let old = std::mem::replace(&mut self.owner, s.owner);
        let owed = matches!(c, Choice::OwedSheet(_));
        if owed && self.awaits_answer() {
            return;
        }
        self.press = None;
        if let (Choice::Click, Some(owner)) = (c, s.owner) {
            self.pressed(owner.root, at, s);
        }
        // The window that came by itself is chosen only now.
        let came = self.line == Line::Moved;
        if !matches!(c, Choice::Click) {
            self.chosen();
        }
        if !owed && !matches!(c, Choice::Switcher(_)) {
            self.overrule();
        }
        if !matches!(c, Choice::Launcher | Choice::Switcher(_) | Choice::Bar) {
            // It is in front by the choice, and nothing that starts later.
            self.raises = s.raises;
        }
        let owner = s.owner.map(|o| o.id);
        let late = self.typed_since(at);
        let (mut since, mut queue) = (at, Queue::default());
        let goal = match c {
            Choice::Click | Choice::Here => {
                let same = match &mut self.state {
                    State::Has { from, drawn } => {
                        // Frames that are on their way are from before this.
                        *drawn = s.painted;
                        let same = !came && owner.is_some() && owner == old.map(|o| o.id);
                        if same {
                            // A click that is read late counts from where it stands.
                            *from = at.max(s.front_since).min(*from);
                        }
                        same
                    }
                    State::Waits {
                        goal: Goal::Window(id),
                        ..
                    } => matches!(c, Choice::Here) && owner == Some(*id),
                    State::Waits {
                        goal: Goal::Sheet(id),
                        ..
                    } => s.owner.is_some_and(|o| o.root == *id),
                    State::Nobody {
                        why: Why::Spent | Why::Leaving,
                        ..
                    } => owner == old.map(|o| o.id),
                    _ => false,
                };
                if same {
                    return;
                }
                match owner {
                    None => {
                        self.nobody(Why::NoWindow, at);
                        None
                    }
                    Some(_) if s.in_view && !s.undrawn => {
                        self.has_or(Why::Unseen, at, s);
                        None
                    }
                    Some(id) => Some((Goal::Window(id), at.saturating_add(PICTURE_NS))),
                }
            }
            Choice::Launcher => {
                match &mut self.state {
                    State::Has { from, .. } => *from = at.max(*from),
                    _ => self.settle(at, s),
                }
                None
            }
            Choice::Switcher(by) => {
                let until = at.saturating_add(ANSWER_NS);
                self.due.retain(|due| at < due.until);
                self.due.push(Due {
                    by,
                    until,
                    overruled: false,
                });
                Some((Goal::Answer(by), until))
            }
            Choice::Bar => {
                let had = owner.filter(|&id| match self.state {
                    State::Has { from, .. } => at >= from,
                    State::Waits { goal, .. } => goal == Goal::Window(id),
                    State::Nobody { .. } => false,
                });
                Some((Goal::Bar(had), at.saturating_add(ANSWER_NS)))
            }
            Choice::Sheet(id) | Choice::SheetOfBar(id) | Choice::OwedSheet(id) => {
                if let State::Waits {
                    goal: Goal::Bar(_),
                    at: clicked_at,
                    queue: clicked,
                    ..
                } = &mut self.state
                    && matches!(c, Choice::SheetOfBar(_))
                {
                    // The click was for the sheet. So the keys since then are for that.
                    (since, queue) = (*clicked_at, std::mem::take(clicked));
                }
                // From when windowd opened it, which can be long after the key.
                Some((Goal::Sheet(id), s.now.saturating_add(PICTURE_NS)))
            }
        };
        if let Some((goal, until)) = goal {
            self.state = State::Waits {
                goal,
                at: since,
                until,
                queue,
            };
        }
        self.read_late(at);
        if late {
            self.lose(s.now);
        }
    }
    /// What the person did at `at` was read after a key that came later. That went to the
    /// window before, so the line has begun there.
    fn read_late(&mut self, at: u64) {
        if at < self.given {
            self.line = Line::Hole;
        }
    }
    /// A key or a click of the person starts a program. `menu`: in this menu of the bar.
    pub fn start(&mut self, menu: Option<u64>, at: u64, s: &Sight) {
        self.start_since(menu, at, self.raises.max(s.raises_shown), s);
    }
    /// A program says that it has started another one for this press.
    pub fn started(&mut self, press: Press, s: &Sight) {
        self.start_since(None, press.at, press.knew, s);
    }
    fn start_since(&mut self, menu: Option<u64>, at: u64, knew: u64, s: &Sight) {
        self.press = None;
        self.owner = s.owner;
        self.chosen();
        self.overrule();
        let late = self.typed_since(at);
        self.nobody(Why::Started(menu, knew), at);
        self.read_late(at);
        if late {
            self.lose(s.now);
        }
    }
    /// The oldest answer that this switcher owes.
    pub fn due(&mut self, by: u64) -> Option<Answer> {
        let i = self.due.iter().position(|d| d.by == by)?;
        let Due { overruled, .. } = self.due.remove(i);
        let last = !self.due.iter().any(|d| d.by == by);
        Some(Answer { overruled, last })
    }
    /// A client asked the desk for something, and was answered. That can be what the
    /// person chose.
    pub fn asked(&mut self, q: &Asked, s: &Sight) {
        let row = match self.state {
            State::Nobody {
                why: Why::Started(menu, _),
                since,
            } => menu.filter(|_| q.done && q.bar).map(|menu| (menu, since)),
            _ => None,
        };
        let goal = match self.state {
            State::Waits { goal, .. } => Some(goal),
            _ => None,
        };
        let last = q.answer.is_some_and(|a| a.last);
        let shows = q.activate || q.moved;
        let says = match goal {
            Some(Goal::Answer(by)) => by == q.by && last,
            Some(Goal::Bar(_)) => q.done && q.bar && shows,
            // An answer after two seconds. The last of several says which window.
            Some(Goal::Window(_)) => q.done && q.answer.is_some(),
            // It is a later choice than any that is still to be answered. But after it the
            // person can have clicked on the bar.
            Some(Goal::Sheet(_)) => q.done && !q.kept && q.chosen,
            None => q.answer.is_some() || !q.kept && (q.chosen || row.is_some() && shows),
        };
        let owner = s.owner.filter(|_| q.done);
        if !says {
            // What was chosen in the menu starts no program. It can have gone already.
            if let Some((menu, since)) = row {
                self.send_away(menu, true, s.now, s);
                if let Some(closed) = &mut self.closed {
                    closed.behind = s.next;
                }
                if s.owner.is_none_or(|o| o.id != menu) {
                    self.owner = s.owner;
                    self.has_or(Why::Unseen, since, s);
                }
            }
            return;
        }
        let Some(owner) = owner else {
            if goal.is_some() {
                self.fail(s.now, s);
            }
            return;
        };
        self.owner = s.owner;
        self.raises = s.raises;
        if goal.is_some() || q.chosen {
            self.chosen();
        }
        let (at, queue) = match &mut self.state {
            State::Waits {
                goal: Goal::Sheet(_),
                ..
            }
            | State::Has { .. }
            | State::Nobody { .. } => (s.now, Queue::default()),
            State::Waits { at, queue, .. } => (*at, std::mem::take(queue)),
        };
        if goal.is_none() && q.answer.is_some() && q.moved {
            // Keys went to the last window meanwhile. A line does not go on in this one.
            self.line = Line::Hole;
        }
        self.state = State::Waits {
            goal: Goal::Window(owner.id),
            at,
            until: at.saturating_add(PICTURE_NS),
            queue,
        };
    }
    /// The bar opened this menu, and the person had clicked on it.
    pub fn bar_opened(&mut self, id: u64) {
        self.called(id);
        if let State::Waits {
            goal: goal @ Goal::Bar(_),
            at,
            until,
            ..
        } = &mut self.state
        {
            (*goal, *until) = (Goal::Window(id), at.saturating_add(PICTURE_NS));
        }
    }
    /// The person sent this window away. `goes`: it is a menu or a launcher, and goes
    /// for sure. Another one may stay.
    pub fn send_away(&mut self, id: u64, goes: bool, at: u64, s: &Sight) {
        if goes {
            // No frame may have shown it yet.
            let behind = s.front.filter(|f| f.id != id).or(s.behind);
            self.closed = Some(Closed {
                id,
                at,
                behind,
                raises: s.raises_shown,
            });
        }
        let waits = |goal| goal == Goal::Window(id);
        match self.state {
            State::Waits { goal, .. } if waits(goal) => self.settle(at, s),
            State::Has { .. }
            | State::Nobody {
                why: Why::Started(..),
                ..
            } if goes && s.owner.is_some_and(|o| o.id == id) => {
                self.chosen();
                self.settle(at, s);
            }
            _ => {}
        }
        // Nothing was typed into a launcher that has not come.
        if goes && s.owner.is_some_and(|o| o.id == id) {
            self.read_late(at);
        }
    }
    /// The bar brings the launcher. That shows too late for the keys since the click.
    pub fn launcher_comes(&mut self, s: &Sight) {
        self.overrule();
        match self.state {
            State::Waits {
                goal: Goal::Bar(_), ..
            } => self.fail(s.now, s),
            State::Waits { at, .. } => self.settle(at, s),
            _ => {}
        }
    }
    pub fn awaits_bar(&self) -> bool {
        self.waits_for(|goal| matches!(goal, Goal::Bar(_)))
    }
    pub fn awaits_answer(&self) -> bool {
        self.waits_for(|goal| matches!(goal, Goal::Answer(_)))
    }
    fn waits_for(&self, this: impl Fn(Goal) -> bool) -> bool {
        matches!(self.state, State::Waits { goal, .. } if this(goal))
    }
    /// This switcher will not answer any more.
    pub fn abandon(&mut self, by: u64, now: u64) {
        self.due.retain(|due| due.by != by);
        if self.waits_for(|goal| goal == Goal::Answer(by)) {
            self.lose_queue(now);
            self.nobody(Why::Unseen, now);
        }
    }
    /// The person calls this launcher or menu again, so it does not go.
    pub fn called(&mut self, id: u64) {
        self.closed.take_if(|c| c.id == id);
    }
    /// The sheet that the keys waited for went at `at`, and the person did not do that.
    pub fn sheet_went(&mut self, at: u64, now: u64) {
        if self.awaits_sheet() {
            self.lose_queue(now);
            self.nobody(Why::NoWindow, at);
        }
    }
    /// The sheet closes by itself, without a picture. The person can be about to type into it, also
    /// if nothing has waited yet. That would go on in another window. If the keys wait for
    /// something else, or another window has them, nothing changes. `s` is from after the close.
    pub fn sheet_gave_up(&mut self, id: u64, s: &Sight) {
        let now = s.now;
        let has = matches!(self.state, State::Has { .. });
        if self.awaits_sheet() || has && self.owner.is_some_and(|o| o.root == id) {
            self.sheet_went(now, now);
            self.line_moves(true);
            self.typing.last = self.typing.last.max(now);
        } else if self.awaits_bar() && self.owner.is_some_and(|o| o.root == id) {
            // What the bar does is not for the window behind, so that one does not end the wait.
            self.owner = s.owner;
        }
    }
    /// The person does not want the sheet any more, or it closes for a lock. That is no loss.
    pub fn release_sheet(&mut self, now: u64) {
        if self.awaits_sheet() {
            self.nobody(Why::Unseen, now);
        }
    }
    fn awaits_sheet(&self) -> bool {
        self.waits_for(|goal| matches!(goal, Goal::Sheet(_)))
            || matches!(
                self.state,
                State::Nobody {
                    why: Why::Spent,
                    ..
                }
            )
    }
    /// A new seat epoch. No key of the old one counts, and no release comes for what is
    /// down. The switcher still answers what it was told before.
    pub fn epoch(&mut self) {
        self.nobody(Why::Unseen, 0);
        (self.owner, self.line, self.given) = (None, Line::Whole, 0);
        self.press = None;
        self.typing = Typing::default();
    }
    /// An open menu of windowd takes the releases from now on.
    pub fn release(&mut self, time_ns: u64) {
        if let State::Waits { queue, .. } = &mut self.state {
            queue.release(time_ns);
        }
    }
    pub fn owner(&self) -> Option<Owner> {
        self.owner
    }
    /// Whether presses go to the owner.
    pub fn has(&self) -> bool {
        matches!(self.state, State::Has { .. })
    }
    /// Whether Return may run what was typed.
    pub fn whole(&self) -> bool {
        let starting = matches!(
            self.state,
            State::Nobody {
                why: Why::Started(..),
                ..
            }
        );
        self.line == Line::Whole && !starting
    }
    /// When `take_lost` has something to say.
    pub fn lost_deadline(&self) -> u64 {
        if self.lost {
            self.typing.last.saturating_add(PAUSE_NS)
        } else {
            u64::MAX
        }
    }
    /// Whether keys were lost, once in each pause of the person.
    pub fn take_lost(&mut self, now: u64) -> bool {
        now >= self.lost_deadline() && std::mem::take(&mut self.lost)
    }
    /// As if the person had typed nothing yet.
    #[cfg(any(test, feature = "desktop-tests"))]
    pub fn forget(&mut self, s: &Sight) {
        (self.line, self.lost, self.typing) = (Line::Whole, false, Typing::default());
        if let State::Nobody {
            why: Why::Started(..),
            since,
        } = self.state
        {
            self.settle(since, s);
        }
    }
    /// The keys that waited, once their window is on the screen. `held` hears which of
    /// them are down. Call this after the clients have heard of a new focus.
    pub fn take(
        &mut self,
        now: u64,
        s: &Sight,
        held: &mut [u64; 4],
    ) -> Option<(u64, Vec<ScreenInput>)> {
        self.look(s);
        self.expire(now, s);
        let id = self.arrived(s)?;
        let queue = self.end_wait(s);
        for (word, more) in held.iter_mut().zip(queue.held) {
            *word |= more;
        }
        (!queue.events.is_empty()).then_some((id, queue.events))
    }
    /// The window that keys wait for, once it is on the screen.
    fn arrived(&self, s: &Sight) -> Option<u64> {
        let State::Waits { goal, .. } = self.state else {
            return None;
        };
        let owner = s.owner.filter(|_| s.in_view && !s.undrawn)?;
        let there = goal == Goal::Window(owner.id) || goal == Goal::Sheet(owner.root);
        there.then_some(owner.id)
    }
    fn end_wait(&mut self, s: &Sight) -> Queue {
        let State::Waits { at, queue, .. } = &mut self.state else {
            return Queue::default();
        };
        let (from, queue) = (*at, std::mem::take(queue));
        self.state = State::Has {
            from,
            drawn: s.painted,
        };
        let last = queue.events.iter().filter(|e| typed(e) && e.value == 1);
        self.given = last.map(|e| e.time_ns).fold(self.given, u64::max);
        queue
    }
    /// When `take` has something to do.
    pub fn wake_at(&self) -> u64 {
        match self.state {
            State::Waits { until, .. } => until,
            _ => u64::MAX,
        }
    }
    /// From when on a press counts, or waits.
    #[cfg(test)]
    pub fn since(&self) -> u64 {
        match self.state {
            State::Has { from: t, .. } | State::Waits { at: t, .. } => t,
            State::Nobody { since, .. } => since,
        }
    }
    #[cfg(test)]
    pub fn waiting(&self) -> usize {
        match &self.state {
            State::Waits { queue, .. } => queue.keys,
            _ => 0,
        }
    }
}
#[cfg(test)]
mod line;
#[cfg(test)]
mod walk;
