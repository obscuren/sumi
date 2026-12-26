//! How an app asks the desktop which windows are there, what is in one of them, and which rows of a
//! table in it are these. `describing` and `finding` have the other side of it: what an app answers.
//!
//! **One request is under way at a time**, and the others wait in line. The app's callbacks are only
//! called from the run loop, one in each round, so that one that asks again at once can't keep the
//! window from its input.
//!
//! What comes back was made by another program. [`Assembler`] checks it, and what it refuses is
//! gone at once.
use super::*;
use std::{cell::RefCell, collections::VecDeque, result::Result as StdResult};
use sumi_exchange::{
    find::{self, Found, Query, Refused},
    semantics::{Assembler, Snapshot},
};
#[cfg(any(test, target_os = "sumi"))]
use sumi_exchange::{semantics::Surface, wire::Message};

/// For each request, from the first round of the loop after the call to the answer.
#[cfg(any(test, target_os = "sumi"))]
const WAIT_NS: u64 = 3_000_000_000;
/// The same for a search. The app has 3 seconds to find it, and the desktop one more to fetch it.
#[cfg(any(test, target_os = "sumi"))]
const FIND_NS: u64 = 5_000_000_000;
/// How often a request that is over its time still waits for what lies in the channel, once in each
/// round of the loop. A channel holds 64 messages. The loop takes one a round, and those of the
/// window go first.
#[cfg(any(test, target_os = "sumi"))]
const LOOKS: u16 = 256;
/// As many as there are windows in a list, so an app can ask for all of them at once.
const WAITING: usize = 8;

type Done<T> = Box<dyn FnOnce(StdResult<T, ReadError>)>;
/// A callback with its answer.
type Told = Box<dyn FnOnce()>;
/// The connection to the desktop.
#[cfg(any(test, target_os = "sumi"))]
#[derive(Clone, Copy)]
pub(super) struct Desktop<'a> {
    pub session: u64,
    /// Whether the message went out.
    pub send: &'a dyn Fn(&Message) -> bool,
    /// Something lies in the channel.
    pub unread: &'a dyn Fn() -> bool,
}

/// Asks the desktop which windows are open, and what is in one of them. Get it from
/// [`App::reader`]. Its clones are the same reader, for the UI thread only.
///
/// **The desktop decides who may read.** An ordinary app gets [`ReadError::Denied`] and lives on, and
/// so does a program that the desktop did not start, such as one from a shell. Of the programs of
/// Sumi only the assistant may read. There is no permission that an app could ask for.
///
/// The callback gets the answer on the UI thread, after the call and never within it. That takes 3
/// seconds at most, also if the request had to wait for others. A search ([`find`](Self::find)) takes 5
/// seconds at most, and what is asked after it can have to wait that much longer. Else it takes longer
/// only while the app keeps its UI thread busy, or is ready to end and waits for the other apps. If the
/// app's main window closes before that, the callback is dropped and not called. At most 8 requests can wait,
/// the one under way included. The next one gets [`ReadError::Busy`].
///
/// If there is no answer, a person wants to know why. For example:
///
/// - `Denied`: "I may not look at other windows." Also if the connection to the desktop has ended.
/// - `Gone`: "That window is closed."
/// - `NotDescribed`: "That app does not say what is in its window."
/// - `NoAnswer`: "That app is not answering. Try again." It can also be the desktop that does not
///   answer, or takes no more messages.
/// - `NotNow`: "I can't see that window now." It is hidden, the screen is locked, or your own window
///   is not in front. A dialog or a menu of your own window is enough for that.
/// - `Bad`: "That app gave a description that makes no sense."
/// - `Busy`: "I have looked at too many windows. Try again in a moment." The desktop reads 48 in ten
///   seconds at most, searches included.
///
/// ```
/// use kami::{ReadError, prelude::*};
/// let app = App::new("Assistant");
/// let (reader, said) = (app.reader(), State::new(String::new()));
/// let app = app.window("Assistant", move |_| {
///     let (reader, out) = (reader.clone(), said.clone());
///     let look = move || {
///         let (next, out) = (reader.clone(), out.clone());
///         reader.windows(move |rows| match rows.as_deref() {
///             Ok([first, ..]) => next.read(first, move |window| {
///                 out.set(match window {
///                     Ok(window) => format!("There are {} things in it.", window.nodes.len()),
///                     Err(ReadError::NotNow) => "I can't see that window now.".into(),
///                     Err(_) => "I could not read that window.".into(),
///                 })
///             }),
///             Ok([]) => out.set("There is no window.".into()),
///             Err(ReadError::Denied) => out.set("I may not look at other windows.".into()),
///             Err(_) => out.set("I can't see the windows now.".into()),
///         })
///     };
///     Column::new((Button::new("Look", look), Text::new(said.get())))
/// });
/// ```
#[derive(Clone, Default)]
pub struct Reader(Rc<RefCell<Line>>);

#[derive(Default)]
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
struct Line {
    /// The first one is under way, or is the next to be sent.
    requests: VecDeque<Request>,
    ready: VecDeque<Told>,
    serial: u64,
    /// A callback has run. It can have done anything, so the loop looks at all once more before it
    /// waits.
    again: bool,
    closed: bool,
}
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
struct Request {
    serial: u64,
    wish: Wish,
    /// The desktop owes an answer.
    asked: bool,
    until: Option<u64>,
    /// See `LOOKS`.
    looks: u16,
}
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
enum Wish {
    List(Done<Vec<WindowRow>>),
    Window {
        /// The window's generation and number.
        identity: (u64, u64),
        /// The part that is wanted next.
        part: u16,
        /// From the first question on.
        set: Option<Box<Assembler>>,
        done: Done<Snapshot>,
    },
    Rows {
        window: u64,
        /// Goes along with each part.
        query: Query,
        part: u16,
        set: Option<find::Assembler>,
        done: Done<find::Answer>,
    },
}
impl Wish {
    fn refused(self, why: ReadError) -> Told {
        match self {
            Self::List(done) => Box::new(move || done(Err(why))),
            Self::Window { done, .. } => Box::new(move || done(Err(why))),
            Self::Rows { done, .. } => Box::new(move || done(Err(why))),
        }
    }
}

impl App {
    /// To ask which windows are open and what is in them. The desktop allows that to few programs,
    /// see [`Reader`].
    pub fn reader(&self) -> Reader {
        self.reader.clone()
    }
}
impl Reader {
    /// Ask for the windows that are open.
    pub fn windows(&self, done: impl FnOnce(StdResult<Vec<WindowRow>, ReadError>) + 'static) {
        self.ask(Wish::List(Box::new(done)))
    }
    /// Ask what is in the window of this row.
    pub fn read(
        &self,
        window: &WindowRow,
        done: impl FnOnce(StdResult<Snapshot, ReadError>) + 'static,
    ) {
        self.ask(Wish::Window {
            identity: (window.generation, window.window),
            part: 0,
            set: None,
            done: Box::new(done),
        })
    }
    /// Ask which rows of a table in this window are these, of all that it has, also those out of view. The
    /// app looks for them, and nothing moves in its window. The table and its columns go by their numbers in
    /// the last description of the window, so [`read`](Self::read) it first.
    ///
    /// The callback gets one of three:
    ///
    /// - `Ok(Ok(found))`: the answer. [`Found::page`] has the rows that were asked for. Look at
    ///   [`Found::complete`], which is false if the time was not enough for all rows, and tell the person of
    ///   [`Found::unknown`] if it is not 0: those rows could match too.
    /// - `Ok(Err(refused))`: the question has no answer, and [`Refused`] says why. After
    ///   [`Refused::Changed`], when the rows changed during the search, ask again.
    /// - `Err(why)`: there was nobody to ask, as in [`read`](Self::read). [`ReadError::NotDescribed`] is that
    ///   this app cannot search its tables, or not this one.
    ///
    /// The texts in it are those of the app, and it alone knows whether they are true.
    ///
    /// ```
    /// use kami::{Reader, WindowRow, find::{By, Query}};
    /// /// The customer with the largest total, if it is only one.
    /// fn largest(reader: &Reader, window: &WindowRow, table: u64, total: u64) {
    ///     let query = Query {
    ///         table,
    ///         sort: Some((By::Column(total), true)),
    ///         first: 2,
    ///         ..Query::default()
    ///     };
    ///     reader.find(window, query.clone(), move |found| match found {
    ///         Ok(Ok(found)) if found.shares_first == 1 => {
    ///             println!("{}", found.page(&query)[0][1].text)
    ///         }
    ///         Ok(Ok(_)) => println!("There is no single largest one, or I could not look at all."),
    ///         Ok(Err(_)) => println!("I can't sort by that."),
    ///         Err(_) => println!("I can't look at that window now."),
    ///     })
    /// }
    /// ```
    pub fn find(
        &self,
        window: &WindowRow,
        query: Query,
        done: impl FnOnce(StdResult<StdResult<Found, Refused>, ReadError>) + 'static,
    ) {
        if query.check().is_err() {
            let told = Box::new(move || done(Ok(Err(Refused::NoColumn(0)))));
            let mut line = self.0.borrow_mut();
            if !line.closed {
                return line.ready.push_back(told);
            }
            // Dropping it runs code of the app, see `ask`.
            drop(line);
            return drop(told);
        }
        self.ask(Wish::Rows {
            window: window.window,
            query,
            part: 0,
            set: None,
            done: Box::new(done),
        })
    }
    fn ask(&self, wish: Wish) {
        let mut line = self.0.borrow_mut();
        if line.closed {
            // Dropping a callback runs code of the app, which may call the reader.
            drop(line);
            return drop(wish);
        }
        if line.requests.len() == WAITING {
            return line.ready.push_back(wish.refused(ReadError::Busy));
        }
        line.serial += 1;
        let serial = line.serial;
        line.requests.push_back(Request {
            serial,
            wish,
            asked: false,
            until: None,
            looks: 0,
        })
    }
}
/// For the run loop.
#[cfg(any(test, target_os = "sumi"))]
impl Reader {
    /// Call this once in each round, but not while the app is ready to end, as it does not change
    /// any more then. Without a connection there is no `desktop`.
    pub(super) fn turn(&self, now: u64, desktop: Option<Desktop<'_>>) {
        let told = {
            let mut line = self.0.borrow_mut();
            line.go_on(now, desktop);
            let told = line.ready.pop_front();
            line.again = told.is_some();
            told
        };
        // The line is as it should be by now, so the callback may ask, close the window or panic.
        if let Some(told) = told {
            told()
        }
    }
    /// What the desktop answers. The next `turn` tells the app.
    pub(super) fn receive(&self, message: Message) {
        use Message::*;
        let (WindowRows(serial, _)
        | ReadPart(serial, _)
        | SeekPart(serial, _)
        | ReadFailed(serial, _)) = &message
        else {
            return;
        };
        let mut line = self.0.borrow_mut();
        // It can also be for one that has had no answer in time.
        if line.requests.front().is_none_or(|r| r.serial != *serial) {
            return;
        }
        let Some(mut request) = line.requests.pop_front() else {
            return;
        };
        let told: Told = match (request.wish, message) {
            (wish, ReadFailed(_, why)) => wish.refused(why),
            (wish, _) if !request.asked => wish.refused(ReadError::Bad),
            (Wish::List(done), WindowRows(_, rows)) => Box::new(move || done(Ok(rows))),
            (
                Wish::Window {
                    identity,
                    part,
                    set: Some(mut set),
                    done,
                },
                ReadPart(_, bytes),
            ) => match set.push(&bytes) {
                Ok(None) => {
                    request.asked = false;
                    request.wish = Wish::Window {
                        identity,
                        part: part + 1,
                        set: Some(set),
                        done,
                    };
                    return line.requests.push_front(request);
                }
                Ok(Some(snapshot)) => Box::new(move || done(Ok(snapshot))),
                Err(_) => Box::new(move || done(Err(ReadError::Bad))),
            },
            (
                Wish::Rows {
                    window,
                    query,
                    part,
                    set: Some(mut set),
                    done,
                },
                SeekPart(_, bytes),
            ) => match set.push(&bytes) {
                Ok(None) => {
                    request.asked = false;
                    request.wish = Wish::Rows {
                        window,
                        query,
                        part: part + 1,
                        set: Some(set),
                        done,
                    };
                    return line.requests.push_front(request);
                }
                Ok(Some(answer)) => {
                    let fits = match &answer {
                        Ok(found) => found.answers(&query),
                        Err(refused) => refused.answers(&query),
                    };
                    Box::new(move || done(fits.map_err(|_| ReadError::Bad).and(Ok(answer))))
                }
                Err(_) => Box::new(move || done(Err(ReadError::Bad))),
            },
            (wish, _) => wish.refused(ReadError::Bad),
        };
        line.ready.push_back(told)
    }
    /// Call `turn` then, also if nothing else happens. 0 is at once. `ending` is that the app is
    /// ready to end.
    pub(super) fn deadline(&self, ending: bool) -> u64 {
        let line = self.0.borrow();
        if ending {
            return u64::MAX;
        }
        // The time of a new one begins with the next turn, also if it has to wait for others.
        let new = line.requests.back().is_some_and(|r| r.until.is_none());
        if line.again || new || !line.ready.is_empty() {
            return 0;
        }
        let first = line.requests.front();
        first.map_or(u64::MAX, |r| r.until.filter(|_| r.asked).unwrap_or(0))
    }
    /// The window is closed. Nobody is told anything any more.
    pub(super) fn close(&self) {
        let closed = Line {
            closed: true,
            ..Line::default()
        };
        // Out of the cell first, see `ask`.
        drop(self.0.replace(closed))
    }
}
#[cfg(any(test, target_os = "sumi"))]
impl Line {
    /// Ends what has waited too long, and asks for what is next.
    fn go_on(&mut self, now: u64, desktop: Option<Desktop<'_>>) {
        // What comes after a search has its whole time once that is over.
        let mut from = now;
        for request in &mut self.requests {
            let search = matches!(request.wish, Wish::Rows { .. });
            let wait = if search { FIND_NS } else { WAIT_NS };
            let until = *request.until.get_or_insert(from.saturating_add(wait));
            if search {
                from = from.max(until)
            }
        }
        while let Some(request) = self.requests.front_mut() {
            let waits = match desktop {
                None => false,
                // The first one has waited longest. If the app was busy, the answer can lie there.
                Some(desktop) if request.until.is_some_and(|until| now >= until) => {
                    request.looks += 1;
                    request.asked && request.looks <= LOOKS && (desktop.unread)()
                }
                Some(_) if request.asked => true,
                Some(desktop) => request.send(desktop),
            };
            if waits {
                return;
            }
            let why = if desktop.is_none() && request.is_new() {
                ReadError::Denied
            } else {
                ReadError::NoAnswer
            };
            if let Some(request) = self.requests.pop_front() {
                self.ready.push_back(request.wish.refused(why))
            }
        }
    }
}
#[cfg(any(test, target_os = "sumi"))]
impl Request {
    /// Nothing was sent for it.
    fn is_new(&self) -> bool {
        let begun = matches!(
            self.wish,
            Wish::Window { set: Some(_), .. } | Wish::Rows { set: Some(_), .. }
        );
        !self.asked && !begun
    }
    fn send(&mut self, desktop: Desktop<'_>) -> bool {
        let message = match &mut self.wish {
            Wish::List(_) => Message::Windows(self.serial),
            Wish::Window {
                identity: (generation, window),
                part,
                set,
                ..
            } => {
                set.get_or_insert_with(|| {
                    Box::new(Assembler::new(Surface {
                        session: desktop.session,
                        generation: *generation,
                        window: *window,
                    }))
                });
                Message::Read(self.serial, *window, *part)
            }
            Wish::Rows {
                window,
                query,
                part,
                set,
                ..
            } => {
                set.get_or_insert_default();
                Message::Seek(self.serial, *window, *part, query.clone())
            }
        };
        self.asked = (desktop.send)(&message);
        self.asked
    }
}
#[cfg(test)]
mod tests;
