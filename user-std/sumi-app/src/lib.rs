#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(all(target_os = "sumi", feature = "std"), feature(sumi_ext))]
//! Application lifecycle. An adapter supplies platform
//! events. Both delivery styles borrow this same main-thread dispatcher.
extern crate alloc;
use alloc::{collections::VecDeque, rc::Rc};
use core::marker::PhantomData;
#[cfg(feature = "std")]
pub mod notifications;
mod termination;
pub use sumi_proto::app::termination::{Attempt, Reason};
pub use sumi_proto::window::{Activity, OBSCURED, OFF_DESK, VISIBLE};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Launch {
    pub reason: sumi_proto::app::Intent,
    pub instance: Option<sumi_proto::app::Instance>,
    pub generation: u64,
    pub window: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vote {
    Allow,
    Cancel,
    Defer,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Request {
    Prepare(Reason, Attempt),
    Close,
    Quit,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    target: Launch,
    id: u64,
    kind: Request,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    Theme(u64),
    Locale(u64),
    Displays(u64),
}
#[derive(Debug, PartialEq, Eq)]
pub enum Event<E> {
    Changed(Change),
    WillFinishLaunching(Launch),
    DidFinishLaunching(Launch),
    Ready,
    DidOpen(u64),
    WillBecomeActive,
    DidBecomeKey(u64),
    ResponderChanged(u64, Option<u64>),
    VisibilityChanged(u64, u8),
    FullscreenChanged(u64, bool),
    /// A window of the app has the keys, and the desktop has its first picture. So the app may ask for
    /// what only the window in front may have.
    DidBecomeActive,
    WillResignActive,
    DidResignKey(u64),
    DidResignActive,
    DidResize {
        serial: u64,
        width: u32,
        height: u32,
    },
    Redraw,
    Source(E),
    ShouldClose(Token),
    WillClose,
    DidClose(u64),
    LastWindowClosed,
    ShouldTerminate(Token),
    TerminationCancelled(Attempt),
    WillTerminate,
    DesktopLost,
}
/// The default for an unimplemented close or quit decision is Allow.
pub trait Delegate<E> {
    fn will_finish_launching(&mut self, _context: Launch) {}
    fn did_finish_launching(&mut self, _context: Launch) {}
    fn should_close(&mut self, _token: Token) -> Vote {
        Vote::Allow
    }
    fn should_terminate(&mut self, _token: Token) -> Vote {
        Vote::Allow
    }
    fn termination_cancelled(&mut self, attempt: Attempt) {
        self.notify(Event::TerminationCancelled(attempt))
    }
    fn ready(&mut self) {
        self.notify(Event::Ready)
    }
    fn did_open(&mut self, window: u64) {
        self.notify(Event::DidOpen(window))
    }
    fn will_become_active(&mut self) {
        self.notify(Event::WillBecomeActive)
    }
    fn did_become_key(&mut self, window: u64) {
        self.notify(Event::DidBecomeKey(window))
    }
    fn did_become_active(&mut self) {
        self.notify(Event::DidBecomeActive)
    }
    fn will_resign_active(&mut self) {
        self.notify(Event::WillResignActive)
    }
    fn did_resign_key(&mut self, window: u64) {
        self.notify(Event::DidResignKey(window))
    }
    fn did_resign_active(&mut self) {
        self.notify(Event::DidResignActive)
    }
    fn did_change_fullscreen(&mut self, window: u64, enabled: bool) {
        self.notify(Event::FullscreenChanged(window, enabled))
    }
    fn theme_changed(&mut self, revision: u64) {
        self.notify(Event::Changed(Change::Theme(revision)))
    }
    fn locale_changed(&mut self, revision: u64) {
        self.notify(Event::Changed(Change::Locale(revision)))
    }
    fn displays_changed(&mut self, revision: u64) {
        self.notify(Event::Changed(Change::Displays(revision)))
    }
    fn redraw(&mut self) {
        self.notify(Event::Redraw)
    }
    fn will_close(&mut self) {
        self.notify(Event::WillClose)
    }
    fn did_close(&mut self, window: u64) {
        self.notify(Event::DidClose(window))
    }
    fn last_window_closed(&mut self) {
        self.notify(Event::LastWindowClosed)
    }
    fn will_terminate(&mut self) {
        self.notify(Event::WillTerminate)
    }
    fn desktop_lost(&mut self) {
        self.notify(Event::DesktopLost)
    }
    fn did_resize(&mut self, serial: u64, width: u32, height: u32) {
        self.notify(Event::DidResize {
            serial,
            width,
            height,
        })
    }
    fn notify(&mut self, _event: Event<E>) {}
}
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Phase {
    Launching,
    Ready,
    Closing,
    Empty,
    Terminating,
    Ended,
}
pub struct Dispatcher<E> {
    ballot: termination::Ballot,
    held: VecDeque<E>,
    presence: Option<alloc::rc::Weak<core::cell::Cell<Option<u32>>>>,
    staying: bool,
    target: Launch,
    queue: VecDeque<Event<E>>,
    phase: Phase,
    pending: Option<Token>,
    seq: u64,
    opened: bool,
    revisions: [u64; 3],
    fullscreen: bool,
    key: Option<u64>,
    activity: Option<Activity>,
    responders: [Option<u64>; 2],
    // UI state cannot cross threads. Workers only receive owned messages.
    _main: PhantomData<Rc<()>>,
}
impl<E> Dispatcher<E> {
    pub fn new(target: Launch) -> Self {
        use Event::*;
        Self {
            ballot: Default::default(),
            held: VecDeque::new(),
            presence: None,
            staying: false,
            target,
            queue: VecDeque::from([
                WillFinishLaunching(target),
                DidFinishLaunching(target),
                Ready,
            ]),
            phase: Phase::Launching,
            pending: None,
            seq: 0,
            opened: false,
            revisions: [0; 3],
            fullscreen: false,
            key: None,
            activity: None,
            responders: [None; 2],
            _main: PhantomData,
        }
    }
    fn visible_background(&self) -> bool {
        self.presence
            .as_ref()
            .and_then(alloc::rc::Weak::upgrade)
            .is_some_and(|p| p.get().is_some())
    }
    fn after_last(&mut self) {
        self.staying = self.visible_background();
        if !self.staying {
            self.quit()
        }
    }
    /// A direct client can create its first window during did-finish.
    /// No identity can change after Ready or while launch events remain.
    pub fn attach_direct(&mut self, generation: u64, window: u64) -> bool {
        self.target.instance.is_none()
            && self.target.reason == sumi_proto::app::Intent::Direct
            && self.attach_first(generation, window)
    }
    /// Bind windowd's identity without changing the instance from appd.
    pub fn attach_brokered(&mut self, generation: u64, window: u64) -> bool {
        self.target.instance.is_some()
            && self.target.reason != sumi_proto::app::Intent::Direct
            && self.attach_first(generation, window)
    }
    fn attach_first(&mut self, generation: u64, window: u64) -> bool {
        if self.phase != Phase::Launching
            || self.target.generation != 0
            || self.target.window != 0
            || generation == 0
            || window == 0
            || !matches!(self.queue.front(), Some(Event::Ready))
        {
            return false;
        }
        self.target.generation = generation;
        self.target.window = window;
        true
    }
    pub fn ended(&self) -> bool {
        self.phase == Phase::Ended
    }
    pub fn opened(&mut self) {
        if self.phase == Phase::Ready && !self.opened {
            self.opened = true;
            self.queue.push_back(Event::DidOpen(self.target.window));
        }
    }
    pub fn main_window(&self) -> Option<u64> {
        self.opened.then_some(self.target.window)
    }
    pub fn key_window(&self) -> Option<u64> {
        self.key
    }
    pub fn active(&self) -> bool {
        self.key.is_some()
    }
    pub fn responder(&self) -> Option<u64> {
        let key = self.key?;
        self.responders[usize::from(key != self.target.window)]
    }
    pub fn set_responder(&mut self, window: u64, next: Option<u64>) -> bool {
        if self.phase != Phase::Ready || self.key != Some(window) || next == Some(0) {
            return false;
        }
        let value = &mut self.responders[usize::from(window != self.target.window)];
        if *value != next {
            *value = next;
            self.queue.push_back(Event::ResponderChanged(window, next));
        }
        true
    }
    fn change_key(&mut self, key: Option<u64>) {
        use Event::*;
        let old = self.key;
        if old == key {
            return;
        }
        if old.is_none() {
            self.queue.push_back(WillBecomeActive);
        }
        if key.is_none() {
            self.queue.push_back(WillResignActive);
        }
        if let Some(id) = old {
            self.queue.push_back(DidResignKey(id));
        }
        self.key = key;
        if let Some(id) = key {
            self.queue.push_back(DidBecomeKey(id));
        }
        if old.is_none() {
            self.queue.push_back(DidBecomeActive);
        }
        if key.is_none() {
            self.queue.push_back(DidResignActive);
        }
    }
    /// Counts only once the window is open. It can have the keys before its first picture, and until
    /// then `windowd` takes no question from it. After the picture a snapshot says who has the keys.
    pub fn focus(&mut self, key: bool) {
        if self.phase == Phase::Ready && self.opened {
            self.change_key(key.then_some(self.target.window));
        }
    }
    /// Apply one ordered application snapshot. The root endpoint alone
    /// supplies it, regardless of which surface currently takes keys.
    pub fn activity(&mut self, a: &Activity) -> bool {
        if self.phase != Phase::Ready
            || a.generation != self.target.generation
            || a.main != self.target.window
            || !a.coherent()
            || self.activity.as_ref().is_some_and(|p| p.serial >= a.serial)
        {
            return false;
        }
        self.opened();
        let old = self.activity.replace(a.clone());
        let prev = old.as_ref().map_or(0, |p| p.child);
        if prev != a.child && a.child != 0 {
            self.queue.push_back(Event::DidOpen(a.child));
        }
        self.change_key((a.key != 0).then_some(a.key));
        if prev != a.child {
            self.responders[1] = None;
            if prev != 0 {
                self.queue.push_back(Event::DidClose(prev));
            }
        }
        if old
            .as_ref()
            .is_none_or(|p| p.main_visibility != a.main_visibility)
        {
            self.queue
                .push_back(Event::VisibilityChanged(a.main, a.main_visibility));
        }
        if a.child != 0
            && old
                .as_ref()
                .is_none_or(|p| p.child != a.child || p.child_visibility != a.child_visibility)
        {
            self.queue
                .push_back(Event::VisibilityChanged(a.child, a.child_visibility));
        }
        true
    }
    /// Apply the authoritative configuration. State transitions come
    /// from windowd, including changes made by system gestures.
    pub fn configured(&mut self, c: &sumi_proto::window::Configure) {
        if self.phase != Phase::Ready {
            return;
        }
        self.configure(c.serial, c.width, c.height);
        let full = c.state == sumi_proto::window::FULLSCREEN;
        if full != self.fullscreen {
            self.fullscreen = full;
            self.queue
                .push_back(Event::FullscreenChanged(self.target.window, full));
        }
    }
    /// Only coalesce adjacent updates. Input between configurations
    /// must still observe the dimensions current when it was sent.
    pub fn configure(&mut self, serial: u64, width: u32, height: u32) {
        if self.phase != Phase::Ready {
            return;
        }
        let next = Event::DidResize {
            serial,
            width,
            height,
        };
        if let Some(last @ Event::DidResize { .. }) = self.queue.back_mut() {
            *last = next;
        } else {
            self.queue.push_back(next);
        }
    }
    /// Call after installing the immutable snapshot on the UI thread.
    /// Drop stale revisions. Refuse on pressure so the adapter can retry.
    pub fn changed(&mut self, target: Launch, change: Change) -> Result<(), Change> {
        let (index, revision) = match change {
            Change::Theme(n) => (0, n),
            Change::Locale(n) => (1, n),
            Change::Displays(n) => (2, n),
        };
        if self.target != target
            || self.phase != Phase::Ready
            || revision <= self.revisions[index]
            || self.queue.len() >= 64
        {
            return Err(change);
        }
        self.revisions[index] = revision;
        self.queue.push_back(Event::Changed(change));
        Ok(())
    }
    pub fn redraw(&mut self) {
        if self.phase == Phase::Ready && !matches!(self.queue.back(), Some(Event::Redraw)) {
            self.queue.push_back(Event::Redraw);
        }
    }
    /// Return undeliverable work to its producer. No stale worker result
    /// reaches a replacement target.
    pub fn post(&mut self, target: Launch, item: E) -> Result<(), E> {
        if self.target != target
            || self.phase != Phase::Ready
            || self.prepared()
            || self.queue.len() >= 64
        {
            return Err(item);
        }
        self.queue.push_back(Event::Source(item));
        Ok(())
    }
    pub fn close(&mut self) {
        if self.phase == Phase::Ready && self.opened && !self.ballot.active() {
            self.ask(Request::Close);
        }
    }
    pub fn quit(&mut self) {
        if matches!(self.phase, Phase::Ready | Phase::Empty) && !self.ballot.active() {
            self.ask(Request::Quit);
        }
    }
    fn ask(&mut self, kind: Request) {
        if self.pending.is_some() {
            return;
        }
        let Some(id) = self.seq.checked_add(1) else {
            return;
        };
        self.seq = id;
        let token = Token {
            target: self.target,
            id,
            kind,
        };
        self.pending = Some(token);
        self.queue.push_back(match kind {
            Request::Close => Event::ShouldClose(token),
            Request::Quit | Request::Prepare(..) => Event::ShouldTerminate(token),
        });
    }
    pub fn decide(&mut self, token: Token, vote: Vote) -> bool {
        if self.pending != Some(token) {
            return false;
        }
        if token.termination().is_some() {
            if !self.ballot.vote(vote) {
                return false;
            }
            if vote == Vote::Allow {
                // Freeze now, even when Abort arrives before the next poll.
                self.queue = core::mem::take(&mut self.queue)
                    .into_iter()
                    .filter_map(|e| match e {
                        Event::Source(v) => {
                            self.held.push_back(v);
                            None
                        }
                        other => Some(other),
                    })
                    .collect();
            }
            if vote != Vote::Defer {
                self.pending = None
            }
            return true;
        }
        if vote == Vote::Defer {
            return true;
        }
        self.pending = None;
        if vote == Vote::Cancel {
            return true;
        }
        self.commit(token.kind);
        true
    }
    fn commit(&mut self, kind: Request) {
        self.held.clear();
        // A deferred vote can be answered with callbacks already queued.
        // Once committed, no new work can target this window. Transport
        // retirement (leases and acknowledgements) is independent of callbacks.
        self.queue.retain(|e| {
            !matches!(
                e,
                Event::Source(_) | Event::Changed(_) | Event::Redraw | Event::DidResize { .. }
            )
        });
        match kind {
            Request::Prepare(..) => unreachable!("prepare cannot commit locally"),
            Request::Close => {
                self.queue.push_back(Event::WillClose);
                self.focus(false);
                self.phase = Phase::Closing;
            }
            Request::Quit => {
                self.queue.push_back(Event::WillTerminate);
                if self.opened && self.phase != Phase::Closing {
                    self.queue.push_back(Event::WillClose);
                    self.focus(false);
                }
                self.phase = Phase::Terminating;
            }
        }
    }
    /// Call only after successful surface destruction.
    pub fn destroyed(&mut self) {
        if !matches!(self.phase, Phase::Closing | Phase::Terminating) || !self.opened {
            return;
        }
        self.opened = false;
        if let Some(a) = self.activity.take()
            && a.child != 0
        {
            self.queue.push_back(Event::DidClose(a.child));
        }
        self.responders = [None; 2];
        self.queue.push_back(Event::DidClose(self.target.window));
        if self.phase == Phase::Closing {
            self.phase = Phase::Empty;
            self.queue.push_back(Event::LastWindowClosed);
        }
    }
    pub fn lost(&mut self) {
        if self.ended() {
            return;
        }
        self.pending = None;
        self.ballot = Default::default();
        self.held.clear();
        self.queue.clear();
        self.phase = Phase::Terminating;
        self.opened = false;
        self.key = None;
        self.activity = None;
        self.responders = [None; 2];
        self.queue.push_back(Event::DesktopLost);
    }
    /// Explicit-loop delivery. The caller handles the event once and
    /// answers decisions using decide or default_action.
    pub fn poll(&mut self) -> Option<Event<E>> {
        if self.staying
            && self.phase == Phase::Empty
            && !self.ballot.active()
            && !self.visible_background()
        {
            self.staying = false;
            self.quit()
        }
        let event = self.queue.pop_front()?;
        match &event {
            Event::Ready => self.phase = Phase::Ready,
            Event::WillTerminate | Event::DidClose(_) | Event::DesktopLost
                if self.phase == Phase::Terminating && !self.opened && self.queue.is_empty() =>
            {
                self.phase = Phase::Ended
            }
            _ => {}
        }
        Some(event)
    }
    pub fn default_action(&mut self, event: &Event<E>) {
        match event {
            Event::ShouldClose(t) | Event::ShouldTerminate(t) => {
                self.decide(*t, Vote::Allow);
            }
            Event::LastWindowClosed => self.after_last(),
            _ => {}
        }
    }
    /// Dispatch one callback. The exclusive borrow prevents nested dispatch.
    pub fn dispatch(&mut self, d: &mut impl Delegate<E>) -> bool {
        let Some(event) = self.poll() else {
            return false;
        };
        match event {
            Event::WillFinishLaunching(c) => d.will_finish_launching(c),
            Event::DidFinishLaunching(c) => d.did_finish_launching(c),
            Event::ShouldClose(t) => {
                self.decide(t, d.should_close(t));
            }
            Event::ShouldTerminate(t) => {
                self.decide(t, d.should_terminate(t));
            }
            Event::LastWindowClosed => {
                d.last_window_closed();
                self.after_last();
            }
            Event::TerminationCancelled(a) => d.termination_cancelled(a),
            Event::Ready => d.ready(),
            Event::DidOpen(window) => d.did_open(window),
            Event::WillBecomeActive => d.will_become_active(),
            Event::DidBecomeKey(id) => d.did_become_key(id),
            Event::DidBecomeActive => d.did_become_active(),
            Event::WillResignActive => d.will_resign_active(),
            Event::DidResignKey(id) => d.did_resign_key(id),
            Event::DidResignActive => d.did_resign_active(),
            Event::Changed(Change::Theme(n)) => d.theme_changed(n),
            Event::Changed(Change::Locale(n)) => d.locale_changed(n),
            Event::Changed(Change::Displays(n)) => d.displays_changed(n),
            Event::Redraw => d.redraw(),
            Event::FullscreenChanged(id, full) => d.did_change_fullscreen(id, full),
            Event::WillClose => d.will_close(),
            Event::DidClose(window) => d.did_close(window),
            Event::WillTerminate => d.will_terminate(),
            Event::DesktopLost => d.desktop_lost(),
            Event::DidResize {
                serial,
                width,
                height,
            } => d.did_resize(serial, width, height),
            Event::Source(_) | Event::ResponderChanged(..) | Event::VisibilityChanged(..) => {
                d.notify(event)
            }
        }
        true
    }
}
#[cfg(all(target_os = "sumi", feature = "std"))]
pub mod activation;
#[cfg(all(target_os = "sumi", feature = "std"))]
pub mod inbox;
#[cfg(test)]
mod tests;

#[test]
fn brokered_window_keeps_its_session_and_binds_once_before_ready() {
    use sumi_proto::app::{Instance, Intent};
    let instance = Instance { session: 31, serial: 7 };
    let launch = Launch {
        reason: Intent::Launch,
        instance: Some(instance),
        generation: 0,
        window: 0,
    };
    let mut d = Dispatcher::<()>::new(launch);
    assert!(!d.attach_brokered(12, 3));
    assert_eq!(d.poll(), Some(Event::WillFinishLaunching(launch)));
    assert_eq!(d.poll(), Some(Event::DidFinishLaunching(launch)));
    assert!(!d.attach_direct(12, 3));
    assert!(d.attach_brokered(12, 3));
    assert_eq!(d.target.instance, Some(instance));
    assert_eq!(d.target.generation, 12);
    assert!(!d.attach_brokered(12, 4));
    assert_eq!(d.poll(), Some(Event::Ready));
    d.opened();
    assert_eq!(d.poll(), Some(Event::DidOpen(3)));
}
