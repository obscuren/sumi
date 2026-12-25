//! One window on its way from the app that owns it to the program that reads it. Here is what may
//! be asked, by whom, and what goes on to whom. `driver/desktop/clients.rs` sends and receives.
//!
//! The reader and the app do not trust each other, and `appd` trusts neither. **What goes on to the
//! reader is written anew** from the checked description, and never the bytes of the app: a part can
//! have records of a later version, which the check skips unread.
//!
//! **One window is read at a time,** and nothing here waits. A read has a time for each of its two
//! halves, and [`Reads::expire`] ends it.
use crate::system::SystemApp;
use std::collections::VecDeque;
use sumi_abi::Error;
use sumi_exchange::{
    Peer,
    semantics::{Assembler, Surface},
    wire::{Message, ReadError, WindowRow},
};
use sumi_proto::{ACCESS_DENIED, Status, UNAVAILABLE, from_error, window::listing::Row};

/// The app has so long from the first question to its last part.
pub const ANSWER_NS: u64 = 1_000_000_000;
/// Then the reader has so long to fetch all parts.
pub const FETCH_NS: u64 = 2_000_000_000;
/// How long `windowd` may take to give the list, or to say whether the reader is in front.
pub const FRONT_NS: u64 = 500_000_000;
/// In any `SPAN_NS` apps are asked for so many descriptions at most. One of 5,000 elements takes an
/// app about 6 ms, so a reader in a loop costs it about 3 % of its time. A person does not get there: a
/// list has 8 windows, so all of them can be read six times.
const READS: usize = 48;
const SPAN_NS: u64 = 10_000_000_000;

/// An app that owes so many answers is not asked again. What a hung app does not take stays in its
/// channel. If its 64 places are full, the app is ended when it wakes and asks for something. One debt
/// does not count for much: an app drops an answer if there is no room or no memory for it.
const OWED: usize = 8;

/// To whom it goes, and what.
pub type Told = (Peer, Message);

/// Whether the program may ask at all, and whether now. `app` is what the running copy was started
/// from, `None` for an ordinary app. `protected` is that the screen is locked or the session ends.
/// Who may never ask does not learn more than that.
pub fn allowed(app: Option<&SystemApp>, protected: bool) -> Result<(), ReadError> {
    if !app.is_some_and(|app| app.rights.reads_windows) {
        return Err(ReadError::Denied);
    }
    if protected {
        return Err(ReadError::NotNow);
    }
    Ok(())
}

/// An app that runs, as `driver` has it.
pub struct App {
    pub peer: Peer,
    /// As the manifest says it.
    pub name: Option<String>,
    /// The generation and the number of each of its windows, also of its extra ones.
    pub windows: Vec<(u64, u64)>,
}
/// What only the system can say. Nothing here waits for an app, but `windowd` may take `FRONT_NS` for
/// each question.
pub trait Outside {
    fn apps(&self) -> Vec<App>;
    /// The windows beside the one that asks.
    fn windows(&self) -> Result<Vec<Row>, Status>;
    /// Whether the first window of this program is in front.
    fn active(&self, reader: Peer) -> bool;
    /// Nothing waits that could tell of a lock.
    fn calm(&self) -> bool;
    fn now(&self) -> u64;
}
/// The time, if the reader is in front and nothing is locked. A lock that came while `windowd` was
/// asked counts, so that is looked at last.
fn front(reader: Peer, out: &impl Outside) -> Option<u64> {
    (out.active(reader) && out.calm()).then(|| out.now())
}
/// Whether the message is for [`Reads::message`].
pub fn concerns(m: &Message) -> bool {
    use Message::*;
    matches!(m, Windows(_) | Read(..) | Described(..) | ReadFailed(..))
}
/// The app of a window and what it is called there, by the window's number.
fn find(apps: &[App], window: u64) -> Option<(&App, Surface)> {
    apps.iter().find_map(|app| {
        let (generation, window) = *app.windows.iter().find(|(_, its)| *its == window)?;
        let surface = Surface {
            session: app.peer.session,
            generation,
            window,
        };
        Some((app, surface))
    })
}
/// What is known of a window whose app `appd` has started.
struct Known {
    app: String,
    describes: bool,
    generation: u64,
}
/// The answer to a question for the windows. `rows` is what `windowd` said. `known` finds a window by
/// its number.
fn list(
    serial: u64,
    rows: Result<Vec<Row>, Status>,
    known: impl Fn(u64) -> Option<Known>,
) -> Message {
    const SLOW: [Status; 2] = [from_error(Error::TimedOut), from_error(Error::ShouldWait)];
    let rows = match rows {
        Ok(rows) => rows,
        Err(why) => {
            let why = match why {
                UNAVAILABLE => ReadError::NotNow,
                why if SLOW.contains(&why) => ReadError::NotNow,
                ACCESS_DENIED => ReadError::Denied,
                // Such as a `windowd` that has ended.
                _ => ReadError::NoAnswer,
            };
            return Message::ReadFailed(serial, why);
        }
    };
    let row = |row: Row| {
        // A program that a shell has started opened its window without `appd`.
        let known = known(row.launch).unwrap_or_else(|| Known {
            app: "a program in a terminal".into(),
            describes: false,
            generation: 0,
        });
        WindowRow {
            window: row.launch,
            title: row.title,
            app: known.app,
            minimized: row.minimized,
            here: row.here,
            describes: known.describes,
            generation: known.generation,
        }
    };
    Message::WindowRows(serial, rows.into_iter().map(row).collect())
}

/// The window that is asked about.
struct Window {
    /// The app, if it has said that it answers.
    owner: Option<Peer>,
    surface: Surface,
}
/// What is read now, if anything is.
///
/// `front` is asked at the last moment before an app is asked and before each part goes out. It gives
/// the time if the reader is still in front and nothing is locked. It may wait, so the time is a new
/// one.
#[derive(Default)]
pub struct Reads {
    read: Option<Read>,
    /// The number of the last question to an app. The reader's own numbers do not go to an app: a late
    /// answer to an old question could then pass for one to a new question with the same number.
    asked: u64,
    /// When apps were asked, the oldest first.
    starts: VecDeque<u64>,
    /// The apps that have said that they answer.
    describe: Vec<Peer>,
    /// The questions without an answer, by app and number. See `OWED`.
    owe: Vec<(Peer, u64)>,
}
struct Read {
    reader: Peer,
    /// The reader's own number.
    serial: u64,
    owner: Peer,
    window: u64,
    step: Step,
    until: u64,
}
enum Step {
    /// The app was asked for this part, under this number.
    Asked {
        asked: u64,
        part: u16,
        set: Box<Assembler>,
    },
    /// The parts that the reader has not fetched yet. The first of them is this one.
    Checked {
        part: u16,
        parts: std::vec::IntoIter<Vec<u8>>,
    },
}
impl Read {
    fn refused(self, why: ReadError) -> Told {
        (self.reader, Message::ReadFailed(self.serial, why))
    }
}
impl Reads {
    /// This app answers when it is asked what is in one of its windows. One that has not said so does not
    /// know the question, and it would end it.
    pub fn describes(&mut self, app: Peer) {
        if !self.describe.contains(&app) {
            self.describe.push(app)
        }
    }
    /// Takes what a reader asks, and what the app says that it reads. `app` and `protected` are those of
    /// [`allowed`], for the program that sent it. Returns what is to be sent now.
    pub fn message(
        &mut self,
        from: Peer,
        app: Option<&SystemApp>,
        protected: bool,
        m: &Message,
        out: &impl Outside,
    ) -> Option<Told> {
        let front = |reader| front(reader, out);
        // What apps say counts from every app, and also while the screen is locked, as nothing is read
        // then.
        match m {
            Message::Described(serial, bytes) => {
                return self.answered(from, *serial, bytes, out.now(), front);
            }
            Message::ReadFailed(serial, why) => return self.failed(from, *serial, *why),
            _ => {}
        }
        let (Message::Windows(serial) | Message::Read(serial, ..)) = *m else {
            return None;
        };
        // The right comes before all that is done for a reader.
        if let Err(why) = allowed(app, protected) {
            return Some((from, Message::ReadFailed(serial, why)));
        }
        let describes = |app: &App| self.describe.contains(&app.peer);
        Some(match *m {
            Message::Read(serial, window, 0) => {
                let apps = out.apps();
                let window = find(&apps, window).map(|(app, surface)| Window {
                    owner: describes(app).then_some(app.peer),
                    surface,
                });
                self.begin(from, serial, window, out.now(), front)
            }
            Message::Read(serial, window, part) => {
                self.part(from, (serial, window, part), out.now(), front)
            }
            _ => {
                let rows = out.windows();
                let rows = if out.calm() { rows } else { Err(UNAVAILABLE) };
                let apps = out.apps();
                let known = |window| {
                    let (app, surface) = find(&apps, window)?;
                    Some(Known {
                        app: app.name.clone().unwrap_or_default(),
                        describes: describes(app),
                        generation: surface.generation,
                    })
                };
                (from, list(serial, rows, known))
            }
        })
    }
    /// `send` says whether the program took it. If an app takes no more messages, the reader hears that
    /// it does not answer. Nobody is ended for it here.
    pub fn send(&mut self, told: Option<Told>, send: impl Fn(Peer, Message) -> bool) {
        let Some((to, m)) = told else {
            return;
        };
        let question = match m {
            Message::Describe(serial, ..) => Some((to, serial)),
            _ => None,
        };
        if send(to, m) {
            return;
        }
        // It did not get this one. The older ones can wait there all the same.
        self.owe.retain(|its| Some(*its) != question);
        if let Some((reader, m)) = self.ended(to, ReadError::NoAnswer) {
            send(reader, m);
        }
    }
    /// The reader asks for a new description. This ends what it was reading before. Returns the
    /// question to the app, or a refusal.
    fn begin(
        &mut self,
        reader: Peer,
        serial: u64,
        window: Option<Window>,
        now: u64,
        front: impl FnOnce(Peer) -> Option<u64>,
    ) -> Told {
        let refused = |why| (reader, Message::ReadFailed(serial, why));
        self.read.take_if(|read| read.reader == reader);
        // What another try does not change comes first.
        let Some(window) = window else {
            return refused(ReadError::Gone);
        };
        let Window { owner, surface } = window;
        let Some(owner) = owner else {
            return refused(ReadError::NotDescribed);
        };
        self.starts.retain(|at| now.saturating_sub(*at) < SPAN_NS);
        if self.read.is_some() || self.starts.len() >= READS {
            return refused(ReadError::Busy);
        }
        if self.owe.iter().filter(|(app, _)| *app == owner).count() >= OWED {
            return refused(ReadError::NoAnswer);
        }
        let Some(now) = front(reader) else {
            return refused(ReadError::NotNow);
        };
        self.starts.push_back(now);
        self.asked += 1;
        self.read = Some(Read {
            reader,
            serial,
            owner,
            window: surface.window,
            step: Step::Asked {
                asked: self.asked,
                part: 0,
                set: Box::new(Assembler::new(surface)),
            },
            until: now.saturating_add(ANSWER_NS),
        });
        self.owe.push((owner, self.asked));
        (owner, Message::Describe(self.asked, surface.window, 0))
    }
    /// A part from an app. Returns the next question to it, or what goes to the reader. Nothing comes
    /// of a part that nobody waits for.
    fn answered(
        &mut self,
        from: Peer,
        serial: u64,
        bytes: &[u8],
        now: u64,
        front: impl FnOnce(Peer) -> Option<u64>,
    ) -> Option<Told> {
        self.settle(from, serial);
        let mut read = self.awaited(from, serial)?;
        if now >= read.until {
            return Some(read.refused(ReadError::NoAnswer));
        }
        let Step::Asked { part, set, .. } = &mut read.step else {
            return None;
        };
        let snapshot = match set.push(bytes) {
            Ok(Some(snapshot)) => snapshot,
            Ok(None) => {
                *part += 1;
                let next = Message::Describe(serial, read.window, *part);
                self.read = Some(read);
                self.owe.push((from, serial));
                return Some((from, next));
            }
            Err(_) => return Some(read.refused(ReadError::Bad)),
        };
        let Ok(parts) = snapshot.parts() else {
            return Some(read.refused(ReadError::Bad));
        };
        drop(snapshot);
        read.step = Step::Checked {
            part: 0,
            parts: parts.into_iter(),
        };
        Some(self.hand_out(read, front))
    }
    /// The app says why it does not describe the window.
    fn failed(&mut self, from: Peer, serial: u64, why: ReadError) -> Option<Told> {
        use ReadError::*;
        self.settle(from, serial);
        let read = self.awaited(from, serial)?;
        Some(read.refused(match why {
            Gone | NotDescribed | NotNow => why,
            // An app has no say in the others. "Denied" would be about the reader.
            Denied | NoAnswer | Bad | Busy => NoAnswer,
        }))
    }
    /// An app takes its questions in order. So with this answer nothing is left of the older ones, and if
    /// there was no answer to one, none comes any more.
    fn settle(&mut self, from: Peer, serial: u64) {
        self.owe.retain(|(app, its)| *app != from || *its > serial);
    }
    /// Takes the read out if this app was asked for it under this number.
    fn awaited(&mut self, from: Peer, serial: u64) -> Option<Read> {
        self.read.take_if(|read| {
            read.owner == from && matches!(read.step, Step::Asked { asked, .. } if asked == serial)
        })
    }
    /// The reader fetches one of the later parts of what it began to read. They go in their order, and
    /// each once.
    fn part(
        &mut self,
        reader: Peer,
        (serial, window, part): (u64, u64, u16),
        now: u64,
        front: impl FnOnce(Peer) -> Option<u64>,
    ) -> Told {
        let refused = |why| (reader, Message::ReadFailed(serial, why));
        let read = match self.read.take_if(|read| read.reader == reader) {
            Some(read) => read,
            None if self.read.is_some() => return refused(ReadError::Busy),
            None => return refused(ReadError::NoAnswer),
        };
        let next = matches!(read.step, Step::Checked { part: next, .. } if next == part);
        if !next || (read.serial, read.window) != (serial, window) || now >= read.until {
            return refused(ReadError::NoAnswer);
        }
        self.hand_out(read, front)
    }
    /// The next part goes to the reader, if that is in front. The last one ends the read.
    fn hand_out(&mut self, mut read: Read, front: impl FnOnce(Peer) -> Option<u64>) -> Told {
        let Some(now) = front(read.reader) else {
            return read.refused(ReadError::NotNow);
        };
        let Step::Checked { part, parts } = &mut read.step else {
            return read.refused(ReadError::NoAnswer);
        };
        if *part == 0 {
            read.until = now.saturating_add(FETCH_NS)
        }
        let Some(bytes) = parts.next() else {
            return read.refused(ReadError::NoAnswer);
        };
        *part += 1;
        let told = (read.reader, Message::ReadPart(read.serial, bytes));
        if parts.len() > 0 {
            self.read = Some(read)
        }
        told
    }
    /// Call [`expire`](Self::expire) then, also if nothing else happens.
    pub fn deadline(&self) -> u64 {
        self.read.as_ref().map_or(u64::MAX, |read| read.until)
    }
    pub fn expire(&mut self, now: u64) -> Option<Told> {
        let read = self.read.take_if(|read| now >= read.until)?;
        Some(read.refused(ReadError::NoAnswer))
    }
    /// This program is gone, or its channel is. Only the reader can still be told why.
    pub fn left(&mut self, who: Peer, why: ReadError) -> Option<Told> {
        self.describe.retain(|app| *app != who);
        self.owe.retain(|(app, _)| *app != who);
        self.ended(who, why)
    }
    /// Nothing more comes from one of the two.
    fn ended(&mut self, who: Peer, why: ReadError) -> Option<Told> {
        let read = self
            .read
            .take_if(|read| [read.reader, read.owner].contains(&who))?;
        (read.reader != who).then(|| read.refused(why))
    }
    /// The screen is locked, or the session ends. What was read is forgotten.
    pub fn lock(&mut self) -> Option<Told> {
        Some(self.read.take()?.refused(ReadError::NotNow))
    }
}
#[cfg(test)]
mod tests;
