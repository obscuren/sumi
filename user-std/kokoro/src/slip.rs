//! Files that a model offers: the rows that it has kept for them, the slip on which the person sees the file, and
//! what became of it.
//!
//! The file is made once, before the slip is there, and nothing changes it later. It takes two presses to save
//! it: **Save…** here, and then the one in the question of the system. Only that answer says that it is saved.

use std::cell::RefCell;
use std::rc::Rc;

use kami::prelude::*;
use kami::{
    WindowRow,
    keys::{ESCAPE, RETURN, SPACE},
};
use sumi_ai::{Code, FindRequest, Kept, Offer, Outcome, SAID_NO, SaveRequest, offer};

use crate::shown::{Identity, identity};
use crate::text::name;
use crate::view::{PARTS, Size, TO_READ, button, paragraph};
use crate::{Did, Doing, Kokoro, Ticket, Window};

/// All of the slip. The person has to have seen it whole before they can save.
pub(crate) const SLIP: u64 = PARTS + 14;
pub(crate) const SAVE: u64 = 18;
pub(crate) const DONT: u64 = 19;

/// So many columns of the first rows are shown.
const COLUMNS: usize = 3;
/// How wide one of them gets at most.
const COLUMN: u32 = 200;
/// The most letters of a title.
const TITLE: usize = 40;
const PADDING: u16 = 8;

const ONLY_THESE: &str = "Press Return or click to save.";
const TAKEN: &str = "If the name is taken, it gets a number.";
const ASKS: &str = "Sumi asks you now.";
const CUT: &str = "Save… counts once you see all of this.";

/// What the models of this conversation have kept, and from which window each set is.
#[derive(Default)]
pub(crate) struct Files {
    kept: Kept,
    of: Vec<(String, WindowRow)>,
}

/// The same for the conversation and for the question that runs.
pub(crate) type Shared = Rc<RefCell<Files>>;

impl Files {
    /// `finds` writes what an app has found in this window, and may keep it.
    pub fn found(&mut self, row: &WindowRow, finds: impl FnOnce(&mut Kept) -> Outcome) -> Outcome {
        let told = finds(&mut self.kept);
        if let Outcome::Kept { name, gone, .. } = &told {
            self.of.retain(|(its, _)| !gone.contains(its));
            self.of.push((name.clone(), row.clone()));
        }
        told
    }

    /// The answer to a `find` in kept rows, and the window that they came from if there are such rows. `None` if
    /// it is for a table of an app.
    pub fn find(
        &mut self,
        asked: &FindRequest,
        code: &Code,
    ) -> Option<(Option<WindowRow>, Outcome)> {
        let row = self.window(asked.table.as_str());
        let told = match &row {
            Some(row) => {
                let mut none = false;
                let told = self.found(row, |kept| {
                    let told = kept.find(asked, code);
                    none = told.is_none();
                    told.unwrap_or(Outcome::Silent(String::new()))
                });
                (!none).then_some(told)
            }
            None => self.kept.find(asked, code),
        };
        Some((row, told?))
    }

    fn window(&self, rows: &str) -> Option<WindowRow> {
        let its = self.of.iter().find(|(name, _)| name == rows);
        its.map(|(_, row)| row.clone())
    }

    /// The file that the model asks for, and the window that its rows came from.
    pub fn offer(&self, asked: &SaveRequest) -> Result<(Offer, WindowRow), String> {
        let file = offer(asked, &self.kept)?;
        // Each set has one.
        let row = self.window(asked.rows.as_str()).unwrap_or_default();
        Ok((file, row))
    }

    /// Forgets the rows from windows that the person has taken away.
    fn forget(&mut self, is_out: impl Fn(Identity) -> bool) {
        let kept = &mut self.kept;
        self.of.retain(|(name, row)| {
            let stays = !is_out(identity(row));
            if !stays {
                kept.forget(name);
            }
            stays
        });
    }
}

/// What the person sees of a file. The rest of it is as these rows are.
#[derive(PartialEq)]
pub(crate) struct Look {
    pub name: String,
    pub rows: usize,
    pub titles: Vec<String>,
    pub first: Vec<Vec<String>>,
    /// The window that the rows came from.
    pub from: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    Open,
    /// The system asks the person. Only its answer ends this.
    Asked,
    Saved,
    NotSaved,
}

/// A file that is offered, or was.
pub(crate) struct Slip {
    ticket: Ticket,
    /// The place of its question in the conversation.
    turn: usize,
    look: Rc<Look>,
    /// Empty once it has gone to the system.
    bytes: Vec<u8>,
    state: State,
}

impl Slip {
    pub fn new(ticket: Ticket, turn: usize, (file, row): (Offer, WindowRow)) -> Slip {
        let cells = |row: &Vec<String>| row.iter().map(|cell| name(cell)).collect();
        let look = Look {
            name: file.name,
            rows: file.rows,
            titles: cells(&file.titles),
            first: file.first.iter().map(cells).collect(),
            from: from(&row),
        };
        Slip {
            ticket,
            turn,
            look: Rc::new(look),
            bytes: file.bytes,
            state: State::Open,
        }
    }

    /// The person did not press **Save…**.
    fn ends(&mut self) -> bool {
        let ends = self.state == State::Open;
        if ends {
            self.state = State::NotSaved;
            self.bytes = Vec::new();
        }
        ends
    }

    #[cfg(test)]
    pub fn look(&self) -> &Look {
        &self.look
    }

    fn did(&self) -> Did {
        match self.state {
            State::Open | State::Asked => Did::Offered,
            State::Saved => Did::Saved,
            State::NotSaved => Did::NotSaved,
        }
    }
}

/// `From “Orders” in Print Shop.`
fn from(row: &WindowRow) -> String {
    let (app, title) = (name(&row.app), name(&row.title));
    match (title.trim(), app.trim()) {
        ("", "") => "From a window without a name.".into(),
        ("", app) => format!("From {app}."),
        (title, "") => format!("From “{title}”."),
        (title, app) => format!("From “{title}” in {app}."),
    }
}

/// All that Kokoro has to do with files.
#[derive(Default)]
pub(crate) struct Saving {
    pub files: Shared,
    pub slip: Option<Slip>,
    /// The next question tells the model that the person did not save.
    said_no: bool,
}

impl Saving {
    fn ends(&mut self) {
        self.said_no |= self.slip.as_mut().is_some_and(Slip::ends);
    }

    /// The system asks the person now.
    pub fn asks(&self) -> bool {
        let its = self.slip.as_ref();
        its.is_some_and(|slip| slip.state == State::Asked)
    }

    /// What goes before the next question. That question ends a slip that is still there.
    pub fn told(&self) -> Option<&'static str> {
        let open = |slip: &Slip| slip.state == State::Open;
        (self.said_no || self.slip.as_ref().is_some_and(open)).then_some(SAID_NO)
    }
}

/// A file for the system to ask about.
pub struct File {
    /// For [`Kokoro::saved`].
    pub ticket: Ticket,
    pub name: String,
    pub bytes: Vec<u8>,
}

/// Files. A model can only offer one, and nothing it says saves it.
impl Kokoro {
    /// **Save…**: the file for the question of the system. Tell [`saved`](Kokoro::saved) what came of it. `None`
    /// if there is no file to save, or if a question is about to be sent, which ends the slip.
    pub fn save(&mut self) -> Option<File> {
        if self.doing() == Doing::Comparing {
            return None;
        }
        let slip = self.saving.slip.as_mut();
        let slip = slip.filter(|slip| slip.state == State::Open)?;
        slip.state = State::Asked;
        Some(File {
            ticket: slip.ticket,
            name: slip.look.name.clone(),
            bytes: std::mem::take(&mut slip.bytes),
        })
    }

    /// **Don't**, and whatever else ends the slip without a press on **Save…**.
    pub fn dont(&mut self) {
        self.saving.ends();
        self.tell_slip();
    }

    /// The system has saved this file or not. It does not say why not.
    pub fn saved(&mut self, ticket: Ticket, yes: bool) {
        let slip = self.saving.slip.as_mut();
        let slip = slip.filter(|slip| slip.ticket == ticket && slip.state == State::Asked);
        if let Some(slip) = slip {
            slip.state = if yes { State::Saved } else { State::NotSaved };
        }
        self.tell_slip();
    }

    /// Puts what became of the file into the line below its answer, if that is over.
    pub(crate) fn tell_slip(&mut self) {
        let Some((at, did)) = self.saving.slip.as_ref().map(|its| (its.turn, its.did())) else {
            return;
        };
        if let Some(turn) = self.turn(at)
            && turn.did.is_some()
        {
            turn.did = Some(did);
        }
    }

    /// A question goes, so what was offered before it is over. A window that is out by now is in no kept rows either.
    pub(crate) fn begins_anew(&mut self, is_out: impl Fn(Identity) -> bool) {
        self.dont();
        self.saving.slip = None;
        self.saving.said_no = false;
        self.saving.files.borrow_mut().forget(is_out);
    }

    /// The slip as it is now, for the picture.
    pub(crate) fn slip(&self) -> Option<Card> {
        self.saving.slip.as_ref().map(|slip| Card {
            ticket: slip.ticket,
            turn: slip.turn as u64,
            look: slip.look.clone(),
            state: slip.state,
        })
    }
}

/// What the window shows of a slip.
#[derive(Clone, PartialEq)]
pub(crate) struct Card {
    pub ticket: Ticket,
    pub turn: u64,
    look: Rc<Look>,
    pub state: State,
}

impl Card {
    /// Whether it is there below or beside the answer to this question. `runs`: the answer is not over, so no line
    /// says yet what became of the file.
    pub fn is_at(&self, turn: u64, runs: bool) -> bool {
        self.turn == turn && (runs || matches!(self.state, State::Open | State::Asked))
    }

    fn heading(&self) -> String {
        match self.state {
            State::Saved | State::NotSaved => self.look.name.clone(),
            _ => format!("Save “{}” in documents?", self.look.name),
        }
    }

    fn says(&self) -> String {
        let many = |n: usize, what: &str| {
            let s = if n == 1 { "" } else { "s" };
            format!("{n} {what}{s}")
        };
        let (rows, columns) = (self.look.rows, self.look.titles.len());
        let [rows, columns] = [many(rows, "row"), many(columns, "column")];
        format!("{rows}, {columns}. {}", self.look.from)
    }

    /// What stands in place of the buttons.
    fn became(&self) -> Option<&'static str> {
        match self.state {
            State::Open => None,
            State::Asked => Some(ASKS),
            State::Saved => Some("Saved in documents."),
            State::NotSaved => Some("Nothing was saved."),
        }
    }

    /// The titles of all columns, if not each of them has room above its rows.
    fn titles(&self, size: Size) -> Option<String> {
        let all = &self.look.titles;
        let wide = column(all.len(), size);
        let fits = |title: &String| size.cut_text(title, wide) == *title;
        if all.len() <= COLUMNS && all.iter().all(fits) {
            return None;
        }
        let titles: Vec<_> = all.iter().map(|title| short(title)).collect();
        Some(format!("Columns: {}.", titles.join(", ")))
    }

    /// How high it is at most, in this width. A text on one line is as high as a paragraph with one.
    pub fn high(&self, size: Size) -> u32 {
        let size = inside(size);
        let lines = |text: &str| size.lines(text);
        let grid = lines("x") * (1 + self.look.first.len() as u32);
        let texts = lines(&self.heading()) + lines(&self.says()) + lines(TAKEN) + lines(CUT);
        let titles = self.titles(size).map_or(0, |titles| lines(&titles));
        texts + titles + grid + size.button_rows(1) + 2 * u32::from(PADDING)
    }

    /// In one line, for a check in a guest.
    #[cfg(any(test, feature = "guest-check"))]
    pub fn line(&self) -> String {
        [Some(&*self.heading()), Some(&*self.says()), self.became()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ")
    }
}

fn short(title: &str) -> String {
    match title.char_indices().nth(TITLE) {
        Some((at, _)) => format!("{}…", &title[..at]),
        None => title.into(),
    }
}

fn inside(size: Size) -> Size {
    Size {
        width: size.width.saturating_sub(2 * u32::from(PADDING)),
        ..size
    }
}

/// The slip, in this width. `room` is how high it can be before a part of it is cut off.
pub(crate) fn card(window: &Window, card: &Card, size: Size, room: u32) -> View {
    let its = inside(size);
    let mut all = vec![paragraph(card.heading(), window)];
    if card.state == State::Open && card.high(size) > room {
        // Above what is cut off.
        all.push(paragraph(CUT, window).dim());
    }
    all.push(paragraph(card.says(), window));
    all.extend(card.titles(its).map(|titles| paragraph(titles, window)));
    all.push(rows(&card.look, its));
    match card.became() {
        Some(became) => all.push(paragraph(became, window)),
        None => {
            let note = if window.hints() { ONLY_THESE } else { TAKEN };
            all.push(paragraph(note, window));
            let dont = button("Don't", DONT, window, Window::dont);
            all.push(Row::new((save(window), dont, Text::new("").grow(1))).grow(0));
        }
    }
    let all = Column::new(all).padding(PADDING).least(size.width, 0);
    let all = Column::new(all.grow(0)).ground(Ground::Well).grow(0);
    let all = all
        .key(SLIP)
        .only_as_shown(window.slip_version(card.ticket));
    Row::new((all, Text::new("").grow(1))).grow(0)
}

/// It never gets the focus by itself, and takes only a press that no program can make up later: the desktop
/// proves a Return or a click to the system, and no Space.
fn save(window: &Window) -> View {
    let [keys, clicks] = [(); 2].map(|()| window.clone());
    Button::new("Save…", move || clicks.save())
        .key_in_window(SAVE)
        .only_as_shown(window.version())
        .only_with_in_view([SLIP])
        .only_after_seeing(SLIP, TO_READ)
        .on_key(move |key, modifiers, repeat| {
            match key {
                RETURN if !repeat && modifiers == 0 => keys.save(),
                SPACE if !repeat => keys.hint(),
                ESCAPE if !repeat => keys.leave(),
                _ => {}
            }
            matches!(key, RETURN | SPACE | ESCAPE)
        })
}

/// How wide each column of the rows is.
fn column(many: usize, size: Size) -> u32 {
    let many = many.clamp(1, COLUMNS) as u32;
    (size.width / many).saturating_sub(size.gap).min(COLUMN)
}

/// The titles, and the first rows below them.
fn rows(look: &Look, size: Size) -> View {
    let wide = column(look.titles.len(), size);
    let row = |cells: &[String], dim: bool| {
        let cells = cells.iter().take(COLUMNS).map(|cell| {
            let text = Text::new(size.cut_text(cell, wide));
            let text = if dim { text.dim() } else { text };
            text.least(wide, 0).grow(0)
        });
        Row::new(cells.collect::<Vec<_>>()).grow(0)
    };
    let titles = row(&look.titles, true);
    let first = look.first.iter().map(|cells| row(cells, false));
    Column::new([titles].into_iter().chain(first).collect::<Vec<_>>()).grow(0)
}
