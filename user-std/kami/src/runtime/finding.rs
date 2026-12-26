//! What the app answers when the desktop asks which rows of a table are these. It goes by the same rules as a
//! description, see [`describing`](super::describing): only of a window that is on the desktop, and fetched
//! part by part.
//!
//! **A search takes longer than one picture may wait.** So it is done in small slices, and only when nothing
//! else waits: a key pressed during a search is handled first. Nothing in the window moves. The rows are
//! read as the app gave them when the search began. If the app gives others meanwhile, the search ends and
//! says so, as the answer would be of rows that are gone.
//!
//! **One at a time.** A new search ends the one before it. Each question gets exactly one answer, as the
//! desktop counts those that are owed.
use super::describing::{Asked, Kept, Target};
use std::{collections::VecDeque, result::Result as StdResult};
use sumi_exchange::{
    find::{self, Engine, Query, Refused},
    wire::{Message, ReadError},
};
use sumi_ui::semantics::Searched;

/// A slice is over after the row with which it has taken so long. The clock is read after each row, as nobody knows
/// before how long the app takes for one.
const SLICE_NS: u64 = 4_000_000;
/// So long a search takes at most. The desktop waits 3 seconds, which leaves time for the way.
const SEARCH_NS: u64 = 2_500_000_000;

struct Walk {
    serial: u64,
    window: u64,
    rows: Searched,
    engine: Engine,
    until: u64,
}
/// How far a slice came.
enum Step {
    /// There is more to do.
    On,
    /// All is done, or the time is over.
    Over,
}
/// Holds one search and the parts of one answer at most.
#[derive(Default)]
pub(super) struct Finding {
    walk: Option<Walk>,
    kept: Option<Kept>,
    /// Each with the window that it is about.
    say: VecDeque<(u64, Message)>,
}
impl Finding {
    /// Call `expire` and `turn` then, also if nothing else happens. 0 is at once.
    pub fn deadline(&self) -> u64 {
        if self.walk.is_some() || !self.say.is_empty() {
            return 0;
        }
        self.kept.as_ref().map_or(u64::MAX, |kept| kept.until)
    }
    pub fn expire(&mut self, now: u64) {
        self.kept.take_if(|kept| now >= kept.until);
    }
    /// What is to be sent next.
    pub fn say(&mut self) -> Option<Message> {
        self.say.pop_front().map(|(_, m)| m)
    }
    /// Call this if a window has left the desktop. Nothing of it is told any further, also if it comes back
    /// at once.
    pub fn hidden(&mut self, window: u64) {
        self.kept.take_if(|kept| kept.window == window);
        for (its, m) in &mut self.say {
            if let (true, Message::Found(serial, _)) = (*its == window, &*m) {
                *m = Message::ReadFailed(*serial, ReadError::NotNow)
            }
        }
        if self.walk.as_ref().is_some_and(|w| w.window == window) {
            self.stop(ReadError::NotNow)
        }
    }
    fn stop(&mut self, why: ReadError) {
        if let Some(walk) = self.walk.take() {
            let failed = Message::ReadFailed(walk.serial, why);
            self.say.push_back((walk.window, failed))
        }
    }
    /// The desktop asks. The question counts only with part 0. `ending` is as in
    /// [`Describing::answer`](super::describing::Describing::answer).
    pub fn ask<'a>(
        &mut self,
        asked: Asked,
        query: Query,
        windows: impl IntoIterator<Item = Target<'a>>,
        ending: bool,
        now: u64,
    ) {
        self.expire(now);
        let serial = asked.serial;
        let answer = if asked.part > 0 {
            let on_desk = Target::find(windows, asked.window, ending);
            let part = on_desk.and_then(|_| Kept::next(&mut self.kept, asked));
            part.map(|part| Message::Found(serial, part))
        } else {
            // First, so that there are never two.
            self.stop(ReadError::NoAnswer);
            self.kept = None;
            match self.begin(asked, query, windows, ending, now) {
                Ok(Ok(())) => return,
                Ok(Err(refused)) => return self.give(serial, asked.window, Err(refused), now),
                Err(why) => Err(why),
            }
        };
        let answer = answer.unwrap_or_else(|why| {
            self.kept = None;
            Message::ReadFailed(serial, why)
        });
        self.say.push_back((asked.window, answer))
    }
    fn begin<'a>(
        &mut self,
        asked: Asked,
        query: Query,
        windows: impl IntoIterator<Item = Target<'a>>,
        ending: bool,
        now: u64,
    ) -> StdResult<StdResult<(), Refused>, ReadError> {
        let (target, size) = Target::find(windows, asked.window, ending)?;
        let scene = target.up_to_date(size)?;
        let begin = || {
            let rows = scene.tree.searched(&scene.names, query.table)?;
            let engine = Engine::new(query, &rows, &|column| rows.place(&scene.names, column))?;
            Ok((rows, engine))
        };
        Ok(begin().map(|(rows, engine)| {
            self.walk = Some(Walk {
                serial: asked.serial,
                window: asked.window,
                rows,
                engine,
                until: now.saturating_add(SEARCH_NS),
            })
        }))
    }
    /// The next slice of the search, if there is one. Call this only if nothing else is to be done.
    pub fn turn<'a>(
        &mut self,
        windows: impl IntoIterator<Item = Target<'a>>,
        ending: bool,
        clock: impl Fn() -> u64,
    ) {
        let Some(walk) = &mut self.walk else { return };
        let step = walk.go_on(windows, ending, &clock);
        if matches!(step, Ok(Ok(Step::On))) {
            return;
        }
        if let Err(why) = step {
            return self.stop(why);
        }
        if let (Some(walk), Ok(step)) = (self.walk.take(), step) {
            let answer = step.map(|_| walk.engine.end());
            self.give(walk.serial, walk.window, answer, clock())
        }
    }
    /// Sends the first part, and keeps the others until they are fetched.
    fn give(&mut self, serial: u64, window: u64, answer: find::Answer, now: u64) {
        let asked = Asked {
            serial,
            window,
            part: 0,
        };
        let part = match find::parts(&answer) {
            Ok(parts) => {
                self.kept = Some(Kept::new(asked, parts, now));
                Kept::next(&mut self.kept, asked)
            }
            Err(_) => Err(ReadError::NotDescribed),
        };
        let answer = match part {
            Ok(part) => Message::Found(serial, part),
            Err(why) => Message::ReadFailed(serial, why),
        };
        self.say.push_back((window, answer))
    }
}
impl Walk {
    fn go_on<'a>(
        &mut self,
        windows: impl IntoIterator<Item = Target<'a>>,
        ending: bool,
        clock: &dyn Fn() -> u64,
    ) -> StdResult<StdResult<Step, Refused>, ReadError> {
        let (target, size) = Target::find(windows, self.window, ending)?;
        let begin = clock();
        let mut scene = &mut *target.scene;
        // The person or the app has changed the window since the last slice.
        if scene.dirty.get() {
            scene = target.up_to_date(size)?
        }
        if let Err(refused) = scene.tree.still(&scene.names, &self.rows) {
            return Ok(Err(refused));
        }
        loop {
            match self.engine.step(&self.rows, 1) {
                Ok(false) => {}
                Ok(true) => return Ok(Ok(Step::Over)),
                Err(refused) => return Ok(Err(refused)),
            }
            let now = clock();
            if now >= self.until {
                return Ok(Ok(Step::Over));
            }
            if now.saturating_sub(begin) >= SLICE_NS {
                return Ok(Ok(Step::On));
            }
        }
    }
}
#[cfg(test)]
mod tests;
