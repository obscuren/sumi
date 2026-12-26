//! How a model that has tools looks things up: what it may see, each step of it, and what Sumi says of it
//! all in the end.
//!
//! [`Kokoro`](crate::Kokoro) asks, and has the tickets. A [`Search`] has the rest of such a question: the
//! loop, the names in it, and the answer as it can be shown.

use std::fmt;
use std::rc::Rc;
use std::result::Result as StdResult;

use kami::find::{Found, Query, Refused};
use kami::semantics::{Snapshot, Subject};
use kami::{ReadError, WindowRow};
use sumi_ai::{
    About, Code, Conversation, Entry, FindRequest, Listed, Looking, Model, NAME, Name, Names, Next,
    Offer, Outcome, Piece, Reader, Reply, Request, SaveRequest, Tables, Tools, What, list, look,
    unfounded, unfounded_in_part, why,
};

use crate::Turn;
use crate::finding::{Page, Titles, how_much};
use crate::shown::{Windows, both_names, identity, no_list};
use crate::slip::Shared;
use crate::state::Source;
use crate::text::name;

/// The tools that Kokoro can run. It offers no other.
pub(crate) fn tools() -> Tools {
    Tools::WINDOWS | Tools::LOOK | Tools::FIND | Tools::SAVE
}

/// So often the desktop may say "not now" while Kokoro is in front.
const TRIES: u8 = 3;

// For the person.
const LOOKS: &str = "Looking which windows are open";
const LOOKED: &str = "Looked which windows are open";
const COULD_NOT_LOOK: &str = "Could not look which windows are open";
const DID_NOT_LOOK: &str = "Did not look which windows are open";
const STOPPED_LOOKING: &str = "Stopped looking which windows are open";
const NO_STEP: &str = "Did not do a step";
const NO_LOOK: &str = "Did not look into a window";
const LOOKED_FOR: &str = "Looked for a window";
const NO_WINDOW: &str = "There is no such window here.";
const NO_FIND: &str = "Did not search a table";
const LOOKED_FOR_TABLE: &str = "Looked for a table";
const NO_TABLE: &str = "There is no such table here.";
const NOT_SO: &str = "The model asked for something that this table does not have or cannot do.";
const LOOKED_FOR_ROWS: &str = "Looked for rows that were kept";
const NO_ROWS: &str = "There are none with this name.";
const NO_FILE: &str = "Did not offer a file";
const NOT_A_FILE: &str = "These rows, columns or this name cannot be a file.";
const COME_BACK: &str = "Come back to the front to go on";
const ALL_OUT: &str = "You took the windows away.";
const UNKNOWN: &str = "There is no such step.";

// For the model.
const NO_WINDOWS_WANTED: &str = "Sumi: The user lets you see no window for this question.";
const NOT_READ: &str = "Sumi: The open windows could not be read. Tell the user so.";
const NO_TOOL: &str = "Sumi: There is no such tool here.";
/// [`why`] would say that the app does not tell what is in its window, and the model has just read that.
const CANNOT_SEARCH: &str = "Sumi: This app cannot search this table, and asking again does not help. You only know the \
                             rows in view. So you cannot tell the largest, the sum or the number for all rows, and \
                             must not guess them. Tell the user that.";

/// What a step asks of the desktop.
#[derive(Clone)]
pub enum Wants {
    /// Which windows are open. Tell [`Kokoro::windows`](crate::Kokoro::windows).
    Windows,
    /// What is in this one. Tell [`Kokoro::read`](crate::Kokoro::read).
    Inside(WindowRow),
    /// Which rows of a table in this window are these. Tell [`Kokoro::found`](crate::Kokoro::found).
    Found(WindowRow, Query),
}

/// One thing that a model looked up.
#[derive(Clone, PartialEq, Eq)]
pub struct Step {
    /// What it is, for the person.
    pub says: String,
    /// What came of it in a few words, or what it waits for. It can be empty.
    pub beside: String,
    /// What the model wrote before it began this step. That is no answer. It can be empty.
    pub wrote: Rc<str>,
    /// The very text for the model, but that `CODE` stands for the code. It is empty as long as there is
    /// none.
    pub went: Rc<str>,
    /// The model service took it. If not, it can have gone all the same: a connection can end before the
    /// answer to that.
    pub taken: bool,
    pub state: StepState,
    /// Waiting for the final size of this result in the next request.
    page: Option<Page>,
    /// The app whose window it told of what is in it.
    app: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub enum StepState {
    Runs,
    Done,
    /// It was done, but not for all rows. This stays in view.
    Part,
    /// It was not done, and why. That is empty if [`Step::says`] tells it.
    Refused(String),
}

/// What was done for an answer. It comes from the steps that ran, and never from the words of the model.
#[derive(Clone, PartialEq, Eq)]
pub enum Did {
    Nothing,
    /// Only looked, inside windows of these apps.
    Looked(Vec<String>),
    /// The person can save something, and has not yet.
    Offered,
    Saved,
    NotSaved,
}

impl fmt::Debug for Step {
    /// None of its texts.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Step")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl Step {
    /// Something came of it for the model.
    pub(crate) fn is_done(&self) -> bool {
        matches!(self.state, StepState::Done | StepState::Part)
    }
}

impl fmt::Debug for StepState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            StepState::Runs => "Runs",
            StepState::Done => "Done",
            StepState::Part => "Part",
            StepState::Refused(_) => "Refused",
        })
    }
}

impl fmt::Debug for Did {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Did::Nothing => "Nothing",
            Did::Looked(_) => "Looked",
            Did::Offered => "Offered",
            Did::Saved => "Saved",
            Did::NotSaved => "NotSaved",
        })
    }
}

/// The service took the question, and with it all results so far.
pub(crate) fn taken(steps: &mut [Step]) {
    // None runs then, so each has its result.
    for step in steps {
        step.taken = true;
    }
}

/// What these steps come to. One that was refused has done nothing.
pub(crate) fn sum(steps: &[Step]) -> Did {
    let done = steps.iter().filter(|step| step.is_done());
    if done.clone().count() == 0 {
        return Did::Nothing;
    }
    let mut apps: Vec<String> = Vec::new();
    for app in done.filter_map(|step| step.app.as_ref()) {
        if !apps.contains(app) {
            apps.push(app.clone());
        }
    }
    Did::Looked(apps)
}

/// The line that Sumi puts under an answer. `None` while the question runs, and for a model without tools.
#[must_use]
pub fn did(turn: &Turn) -> Option<String> {
    let apps = match turn.did.as_ref()? {
        Did::Nothing => return Some("Nothing was looked up or changed.".into()),
        Did::Offered => return Some("Nothing is saved yet.".into()),
        Did::Saved => return Some("Saved in documents.".into()),
        Did::NotSaved => return Some("Nothing was saved.".into()),
        Did::Looked(apps) => apps.join(", "),
    };
    let done = turn.steps.iter().filter(|step| step.is_done());
    let steps = match done.count() {
        1 => "1 step".into(),
        many => format!("{many} steps"),
    };
    let colon = if apps.is_empty() { "" } else { ": " };
    Some(format!("{steps}{colon}{apps}. Nothing was changed."))
}

/// The line under an answer that has numbers from nowhere. `None` if there are none, or if nothing was looked up.
#[must_use]
pub fn worked_out(turn: &Turn) -> Option<String> {
    let all = turn.numbers.join("; ");
    (!all.is_empty()).then(|| format!("Worked out by the model, in no result: {all}."))
}

/// What the person reads if the model did not come to an answer.
pub(crate) fn not_managed() -> String {
    format!("{NAME} did not manage to look this up.")
}

/// The rules for this model, with this code in them.
pub(crate) fn rules(model: &Model, code: &Code) -> String {
    let place = model.place.to_string();
    let about = About {
        place: &place,
        called: model.called(),
    };
    tools().rules(&about, code)
}

/// The same for the person: `CODE` stands for the code, as in all that they see.
pub(crate) fn rules_as_shown(model: &Model) -> String {
    let any = Code::kept("K7QD");
    any.map_or_else(String::new, |any| without_code(&rules(model, &any), &any))
}

fn without_code(text: &str, code: &Code) -> String {
    text.replace(code.secret(), "CODE")
}

/// Its app for the person, or what else there is to call it.
fn app_of(row: &WindowRow) -> String {
    let app = name(&row.app);
    match app.trim() {
        "" => both_names(row),
        _ => app,
    }
}

/// `Print Shop: looked in “Orders”`, where `looks` is `looked`.
fn look_at(row: &WindowRow, looks: &str) -> String {
    let (app, title) = (name(&row.app), name(&row.title));
    let has = |text: &str| !text.trim().is_empty();
    let what = match has(&title) {
        true => format!("“{title}”"),
        false if has(&app) => "its window".into(),
        false => "a window without a name".into(),
    };
    match has(&app) {
        true => format!("{app}: {looks} in {what}"),
        false => format!("{}{} in {what}", looks[..1].to_uppercase(), &looks[1..]),
    }
}

/// The same for one that could not be read.
fn no_look(row: &WindowRow, why: ReadError) -> String {
    let why = match why {
        ReadError::Gone => "the window is closed",
        ReadError::NotDescribed => "it does not say what is in its window",
        ReadError::NoAnswer => "it did not answer",
        ReadError::Bad => "what it said about its window makes no sense",
        ReadError::NotNow => "the window cannot be seen now",
        ReadError::Busy => "too much was being read just then",
        ReadError::Denied => return format!("{}: {NAME} may not see windows", app_of(row)),
    };
    format!("{}: {why}", app_of(row))
}

/// So often names are drawn that could not hold the code. A source that always gives the same must not hold
/// it up.
const DRAWS: usize = 100;

/// A question with tools, from Enter to its end.
pub(crate) struct Search {
    looking: Looking,
    /// Each request of it goes there.
    pub to: Model,
    code: Code,
    names: Names,
    /// Those of the label at Enter, and no window that opens later. The place here is the number of the
    /// window in `names`.
    known: Vec<WindowRow>,
    /// The tables that the model has looked at, for the framework, and what they are called for the person.
    tables: Tables,
    titles: Titles,
    /// All that the model was told before the first step: the rules, the turns before, and the question.
    before: Vec<String>,
    /// Why the model hears of no window: the person took them away, or nobody knew them at Enter.
    /// What it is told, and the two texts of the step.
    none: Option<(&'static str, &'static str, String)>,
    answer: Reader,
    /// So many bytes of the text of this answer are in `answer`.
    read: usize,
    runs: Option<Runs>,
    /// The number of the call behind each step of the turn.
    calls: Vec<u16>,
    requests: usize,
    files: Shared,
    /// The file that the last step offers, with the window that its rows came from.
    pub offered: Option<(Offer, WindowRow)>,
}

/// The step that runs. It is the last one of the turn.
struct Runs {
    number: u16,
    at: At,
    /// The desktop said "not now" or that it has read too much, and nobody has asked it again since.
    waits: bool,
    /// How often it said "not now" while Kokoro was in front.
    tries: u8,
    /// It said that it has read too much. One more try is enough.
    was_busy: bool,
}

/// What the desktop is asked for in a step.
#[derive(Clone)]
enum At {
    /// The list of the windows.
    List,
    /// With the list there: what is selected in this one of them, the one in front.
    Front(Vec<WindowRow>, WindowRow),
    /// What is in this window. It is a place in [`Search::known`].
    Inside(usize, WindowRow),
    /// These rows of a table.
    Found(Rc<Sought>),
    /// What is in the window of that search now, as the table has changed. The model hears this then.
    Again(Rc<Sought>, Outcome),
}

/// A search in a table.
struct Sought {
    /// A place in [`Search::known`], with its window.
    place: usize,
    row: WindowRow,
    asked: FindRequest,
    query: Query,
    /// What it is called for the person.
    says: String,
}

impl At {
    fn wants(&self) -> Wants {
        match self {
            At::List => Wants::Windows,
            At::Front(_, row) | At::Inside(_, row) => Wants::Inside(row.clone()),
            At::Found(its) => Wants::Found(its.row.clone(), its.query.clone()),
            At::Again(its, _) => Wants::Inside(its.row.clone()),
        }
    }
}

/// How it goes on.
pub(crate) enum Then {
    /// The step asks the desktop for this.
    Asks(Wants),
    /// The step is over, or none began.
    Goes(Next),
    /// The desktop has to be asked again, see [`Search::waits`].
    Waits,
}

impl Search {
    /// `base` ends in the question of the person. `None` if there is no random number for the names.
    pub fn begin(
        base: Conversation,
        to: Model,
        code: Code,
        windows: &Windows,
        random: Source,
        files: Shared,
    ) -> Option<(Search, Next)> {
        let known: Vec<_> = windows.nameable().cloned().collect();
        let none = match windows.no_list {
            Some(why) => Some((NOT_READ, COULD_NOT_LOOK, no_list(why))),
            None if known.is_empty() && !windows.is_empty() => {
                Some((NO_WINDOWS_WANTED, DID_NOT_LOOK, ALL_OUT.into()))
            }
            None => None,
        };
        let titles = known.iter().flat_map(|row| [&*row.title, &*row.app]);
        let others: Vec<&str> = base.turns().map(|(_, text)| text).chain(titles).collect();
        // Three equal bytes for ever would find no name either, so without a number it ends.
        let mut is_random = true;
        let mut draw = || match (random.0)() {
            Some([a, b, c, _]) => [a, b, c],
            None => {
                is_random = false;
                [0; 3]
            }
        };
        let mut drawn = (0..DRAWS).map_while(|_| Names::begin(&others, &mut draw));
        let names = drawn.find(|names| !names.could_hold(&code));
        let names = names.filter(|_| is_random)?;
        let before = base.turns().map(|(_, text)| text.to_owned()).collect();
        let (looking, next) = Looking::begin(base, tools(), &code);
        let search = Search {
            looking,
            to,
            code,
            answer: Reader::new(names.clone()),
            names,
            known,
            tables: Tables::default(),
            titles: Titles::default(),
            before,
            none,
            read: 0,
            runs: None,
            calls: Vec::new(),
            requests: 0,
            files,
            offered: None,
        };
        Some((search, next))
    }

    /// The next piece of the answer. `answer` gets what the person sees of it.
    pub fn heard(&mut self, piece: sumi_ai::Result<Piece>, answer: &mut String) -> Next {
        let next = self.looking.heard(piece);
        let text = self.looking.text();
        if let Some(new) = text.get(self.read..) {
            self.answer.push(new);
            self.read = text.len();
        }
        match next {
            Next::Wait => *answer = as_text(self.answer.reply()),
            Next::Over(_) => self.end(answer),
            // It stands beside a call, and the step gets it.
            _ => self.all_of(answer),
        }
        next
    }

    /// No more of the answer comes. What stands beside a call is none, however the question ends.
    pub fn end(&mut self, answer: &mut String) {
        match self.looking.has_call() {
            true => answer.clear(),
            false => self.all_of(answer),
        }
    }

    fn all_of(&mut self, answer: &mut String) {
        self.answer.end();
        *answer = as_text(self.answer.reply());
    }

    /// The code was in what the model wrote, so it is no secret any more. This reads all of the answer, so it is
    /// for the end of the question.
    pub fn found_code(&self) -> bool {
        self.looking.found_code()
    }

    pub fn no_more_time(&mut self) {
        self.looking.no_more_time();
    }

    /// The model is asked again. The results are in `conversation` as the model gets them, and each step
    /// takes its own.
    pub fn asks(&mut self, conversation: &Conversation, steps: &mut [Step]) {
        self.requests += 1;
        self.answer = Reader::new(self.names.clone());
        self.read = 0;
        for entry in conversation.entries() {
            let Entry::Result(number, text) = entry else {
                continue;
            };
            let at = self.calls.iter().position(|its| *its == number);
            let step = at.and_then(|at| steps.get_mut(at));
            if let Some(step) = step {
                if let Some(page) = step.page.take() {
                    step.beside = page.count(text);
                }
                step.went = without_code(text, &self.code).into();
            }
        }
    }

    /// The first request of the question has its answer, so the service may still be busy with that.
    pub fn goes_on(&self) -> bool {
        self.requests > 1
    }

    /// Begins a step. `wrote` is what the model said before it.
    pub fn begins(
        &mut self,
        number: u16,
        what: &Request,
        wrote: &str,
        steps: &mut Vec<Step>,
    ) -> Then {
        self.calls.push(number);
        steps.push(Step {
            says: LOOKS.into(),
            beside: String::new(),
            wrote: wrote.into(),
            went: "".into(),
            taken: false,
            state: StepState::Runs,
            page: None,
            app: None,
        });
        self.runs = Some(Runs {
            number,
            at: At::List,
            waits: false,
            tries: 0,
            was_busy: false,
        });
        // It is no mistake of the model.
        let silent = |told: &str| Outcome::Silent(told.into());
        if let Request::Find(asked) = what
            && let Some(then) = self.finds_kept(asked, steps)
        {
            return then;
        }
        match (what, self.none.clone()) {
            (Request::Save(asked), _) => self.saves(asked, steps),
            (Request::Windows, None) => Then::Asks(Wants::Windows),
            (Request::Look { window }, None) => self.looks(window, steps),
            (Request::Find(asked), None) => self.finds(asked, steps),
            (Request::Windows, Some((told, says, why))) => {
                self.refused(silent(told), says, why, steps)
            }
            (Request::Look { .. }, Some((told, _, why))) => {
                self.refused(silent(told), NO_LOOK, why, steps)
            }
            (Request::Find(_), Some((told, _, why))) => {
                self.refused(silent(told), NO_FIND, why, steps)
            }
            _ => self.refused(silent(NO_TOOL), NO_STEP, UNKNOWN.into(), steps),
        }
    }

    /// Only a window of the label has a name, so nothing else can be looked at.
    fn looks(&mut self, window: &Name, steps: &mut [Step]) -> Then {
        let its = window.as_str();
        let target = self.names.target(its);
        let place = target.as_ref().filter(|its| its.is_window());
        let known = place.and_then(|its| Some((its.window, self.known.get(its.window)?.clone())));
        let Some((place, row)) = known else {
            let told = match target {
                Some(_) => format!("Sumi: {its} is a table, not a window."),
                None => format!("Sumi: \"{its}\" is no name that was given. Call windows first."),
            };
            return self.refused(Outcome::Bad(told), LOOKED_FOR, NO_WINDOW.into(), steps);
        };
        if !row.describes {
            return self.cannot_look(&row, ReadError::NotDescribed, steps);
        }
        if let Some(step) = steps.last_mut() {
            step.says = look_at(&row, "looking");
        }
        self.asks_for(At::Inside(place, row))
    }

    /// Only a table that the model has looked at can be searched, so its window is one of the label too.
    fn finds(&mut self, asked: &FindRequest, steps: &mut [Step]) -> Then {
        let (target, query) = match self.tables.query(asked, &self.names) {
            Ok(both) => both,
            Err(told) => {
                let target = self.names.target(asked.table.as_str());
                let table = target.filter(|its| self.titles.has(its.window, its.spot.node));
                let row = table.and_then(|its| self.known.get(its.window));
                let (says, why) = match row {
                    Some(row) => (format!("{}: nothing was searched", app_of(row)), NOT_SO),
                    None => (LOOKED_FOR_TABLE.into(), NO_TABLE),
                };
                return self.refused(Outcome::Bad(told), &says, why.into(), steps);
            }
        };
        let place = target.window;
        let Some(row) = self.known.get(place).cloned() else {
            let told = Outcome::Silent(NO_TOOL.into());
            return self.refused(told, LOOKED_FOR_TABLE, NO_TABLE.into(), steps);
        };
        let says = self.titles.search(place, &query);
        if let Some(step) = steps.last_mut() {
            step.says = format!("{}: searching {says}", app_of(&row));
        }
        self.asks_for(At::Found(Rc::new(Sought {
            place,
            row,
            asked: asked.clone(),
            query,
            says,
        })))
    }

    /// Rows that were kept come from no app again, so there is nothing to wait for. `None` if it is for a table.
    fn finds_kept(&mut self, asked: &FindRequest, steps: &mut [Step]) -> Option<Then> {
        let (row, told) = self.files.borrow_mut().find(asked, &self.code)?;
        let Some(row) = row else {
            return Some(self.refused(told, LOOKED_FOR_ROWS, NO_ROWS.into(), steps));
        };
        let app = app_of(&row);
        Some(match told {
            Outcome::Good(_) | Outcome::Kept { .. } => {
                let says = format!("{app}: searched the rows that were kept");
                self.is_over(steps, &says, StepState::Done, String::new());
                has_told(steps, &row);
                self.ran(told)
            }
            told => {
                let says = format!("{app}: nothing was searched");
                self.refused(told, &says, NOT_SO.into(), steps)
            }
        })
    }

    /// Shows the person a file. Nothing is written by that.
    fn saves(&mut self, asked: &SaveRequest, steps: &mut [Step]) -> Then {
        let offered = self.files.borrow().offer(asked);
        match offered {
            Ok((file, row)) => {
                let says = format!("{}: offered you “{}”", app_of(&row), file.name);
                self.is_over(steps, &says, StepState::Done, String::new());
                has_told(steps, &row);
                let told = file.told();
                self.offered = Some((file, row));
                self.ran(told)
            }
            Err(told) => self.refused(Outcome::Bad(told), NO_FILE, NOT_A_FILE.into(), steps),
        }
    }

    fn asks_for(&mut self, at: At) -> Then {
        let wants = at.wants();
        if let Some(runs) = &mut self.runs {
            (runs.at, runs.tries, runs.was_busy) = (at, 0, false);
        }
        Then::Asks(wants)
    }

    /// Which windows there are. The one in front is read next, to say what is selected in it.
    pub fn windows(
        &mut self,
        rows: StdResult<Vec<WindowRow>, ReadError>,
        in_front: bool,
        steps: &mut [Step],
    ) -> Then {
        if !matches!(&self.runs, Some(runs) if matches!(runs.at, At::List)) {
            return Then::Waits;
        }
        let rows = match rows {
            Ok(rows) => rows,
            Err(why) if self.has_to_wait(why, in_front) => {
                self.shows_wait(in_front, steps);
                return Then::Waits;
            }
            Err(why) => {
                let told = Outcome::Silent(NOT_READ.into());
                return self.refused(told, COULD_NOT_LOOK, no_list(why), steps);
            }
        };
        let front = front(&rows).filter(|row| row.describes && place(&self.known, row).is_some());
        match front.cloned() {
            Some(front) => self.asks_for(At::Front(rows, front)),
            None => self.lists(&rows, None, steps),
        }
    }

    /// What is in the window that the step has asked for.
    pub fn read(
        &mut self,
        inside: StdResult<Snapshot, ReadError>,
        in_front: bool,
        steps: &mut [Step],
    ) -> Then {
        let at = self.runs.as_ref().map(|runs| runs.at.clone());
        if let None | Some(At::List | At::Found(_)) = at {
            return Then::Waits;
        }
        let inside = inside.and_then(|its| its.check().map(|()| its).or(Err(ReadError::Bad)));
        if let Err(why) = inside
            && self.has_to_wait(why, in_front)
        {
            self.shows_wait(in_front, steps);
            return Then::Waits;
        }
        match (at, inside) {
            (Some(At::Front(mut rows, front)), inside) => {
                if let Err(ReadError::Gone) = inside {
                    rows.retain(|row| identity(row) != identity(&front));
                }
                // The list goes without it too.
                self.lists(&rows, inside.ok().map(|its| its.subject), steps)
            }
            (Some(At::Inside(place, row)), Ok(inside)) => {
                self.knows(place, &inside);
                let (names, code) = (&mut self.names, &self.code);
                let text = look(&row.app, &row.title, place, &inside, names, code);
                let says = look_at(&row, "looked");
                self.is_over(steps, &says, StepState::Done, String::new());
                has_told(steps, &row);
                self.ran(Outcome::Good(text))
            }
            (Some(At::Inside(_, row)), Err(why)) => self.cannot_look(&row, why, steps),
            (Some(At::Again(its, told)), Ok(inside)) => {
                let why = self.titles.refused(its.place, Refused::Changed, &its.query);
                self.knows(its.place, &inside);
                self.not_found(&its, told, &why, steps)
            }
            (Some(At::Again(its, _)), Err(why)) => self.cannot_look(&its.row, why, steps),
            _ => Then::Waits,
        }
    }

    /// This is in the window now, so the next search goes by it.
    fn knows(&mut self, place: usize, inside: &Snapshot) {
        self.tables.seen(place, inside);
        self.titles.seen(place, inside);
    }

    /// What came of the search that the step has asked for.
    pub fn found(
        &mut self,
        answer: StdResult<StdResult<Found, Refused>, ReadError>,
        in_front: bool,
        steps: &mut [Step],
    ) -> Then {
        let Some(At::Found(its)) = self.runs.as_ref().map(|runs| runs.at.clone()) else {
            return Then::Waits;
        };
        let answer = match answer {
            Ok(answer) => answer,
            Err(why) if self.has_to_wait(why, in_front) => {
                self.shows_wait(in_front, steps);
                return Then::Waits;
            }
            Err(ReadError::NotDescribed) => {
                let told = Outcome::Good(CANNOT_SEARCH.into());
                return self.not_found(&its, told, "it cannot search this table", steps);
            }
            Err(why) => return self.cannot_look(&its.row, why, steps),
        };
        let (names, code) = (&self.names, &self.code);
        // The rows can go to those that are kept, so what is said of them is counted before.
        let its_answer = match &answer {
            Ok(found) if found.check().is_ok() => {
                Ok(Some((found.complete, how_much(&its.query, found))))
            }
            Ok(_) => Ok(None),
            Err(why) => Err(*why),
        };
        let told = self.files.borrow_mut().found(&its.row, |kept| {
            self.tables.found(&its.asked, answer, names, code, kept)
        });
        match (its_answer, &told) {
            // An app that did not get to the end gives nothing to keep, and the text says so.
            (Ok(Some((complete, (beside, page)))), Outcome::Good(_) | Outcome::Kept { .. }) => {
                let (says, state) = match complete {
                    true => (its.says.clone(), StepState::Done),
                    false => (self.titles.part(its.place, &its.query), StepState::Part),
                };
                let says = format!("{}: {says}", app_of(&its.row));
                self.is_over(steps, &says, state, beside);
                if let Some(step) = steps.last_mut() {
                    step.page = page;
                }
                self.ran(told)
            }
            // The next search goes by what the window has now, or the same one would be refused each time.
            (Err(Refused::Changed), _) => self.asks_for(At::Again(its, told)),
            (Err(why), _) if why.answers(&its.query).is_ok() => {
                let why = self.titles.refused(its.place, why, &its.query);
                self.not_found(&its, told, &why, steps)
            }
            // It is no answer to this question.
            _ => self.cannot_look(&its.row, ReadError::Bad, steps),
        }
    }

    fn not_found(&mut self, its: &Sought, told: Outcome, why: &str, steps: &mut [Step]) -> Then {
        let says = format!("{}: {why}", app_of(&its.row));
        self.refused(told, &says, String::new(), steps)
    }

    /// The numbers of the answer that the model has from nowhere. If the answer is not `whole`, it can end in the
    /// middle of one.
    pub fn made_up(&self, answer: &str, whole: bool, steps: &[Step]) -> Vec<String> {
        if !steps.iter().any(Step::is_done) {
            return Vec::new();
        }
        let before = self.before.iter().map(String::as_str);
        let told: Vec<_> = before.chain(steps.iter().map(|step| &*step.went)).collect();
        match whole {
            true => unfounded(answer, &told),
            false => unfounded_in_part(answer, &told),
        }
    }

    fn cannot_look(&mut self, row: &WindowRow, error: ReadError, steps: &mut [Step]) -> Then {
        self.refused(why(error), &no_look(row, error), String::new(), steps)
    }

    /// The list is there, with what is selected in the window in front, if that could be read.
    fn lists(&mut self, rows: &[WindowRow], selected: Option<Subject>, steps: &mut [Step]) -> Then {
        let front = front(rows).map(identity);
        let mut told = None;
        let listed = rows.iter().filter_map(|row| {
            let window = place(&self.known, row)?;
            let its = &self.known[window];
            let is_front = front == Some(identity(row));
            let selected = selected.as_ref().filter(|_| is_front);
            if selected.is_some_and(|its| !matches!(its, Subject::Nothing)) {
                told = Some(row);
            }
            Some(Listed {
                window,
                app: &its.app,
                // As it was when the names were drawn, so that no title can have one of them.
                title: &its.title,
                front: is_front,
                selected,
            })
        });
        let listed: Vec<_> = listed.collect();
        let text = list(&listed, &mut self.names, &self.code);
        let s = if listed.len() == 1 { "" } else { "s" };
        let beside = format!("{} name{s}", listed.len());
        self.is_over(steps, LOOKED, StepState::Done, beside);
        if let Some(row) = told {
            has_told(steps, row);
        }
        self.ran(Outcome::Good(text))
    }

    /// Whether another try can help.
    fn has_to_wait(&mut self, why: ReadError, in_front: bool) -> bool {
        let Some(runs) = &mut self.runs else {
            return false;
        };
        runs.waits = match why {
            ReadError::NotNow => {
                runs.tries += u8::from(in_front);
                runs.tries < TRIES
            }
            ReadError::Busy => !std::mem::replace(&mut runs.was_busy, true),
            _ => false,
        };
        runs.waits
    }

    pub fn runs(&self) -> bool {
        self.runs.is_some()
    }

    /// The desktop has to be asked again: when Kokoro comes to the front, or in a moment if it is there.
    pub fn waits(&self) -> bool {
        self.runs.as_ref().is_some_and(|runs| runs.waits)
    }

    /// The desktop is asked again, for this.
    pub fn tries_again(&mut self, steps: &mut [Step]) -> Option<Wants> {
        let runs = self.runs.as_mut()?;
        runs.waits = false;
        let wants = runs.at.wants();
        self.shows_wait(true, steps);
        Some(wants)
    }

    /// Tells the person what a step that waits is waiting for.
    pub fn shows_wait(&self, in_front: bool, steps: &mut [Step]) {
        if self.runs()
            && let Some(step) = steps.last_mut()
        {
            let waits = self.waits() && !in_front;
            step.beside = if waits { COME_BACK } else { "" }.into();
        }
    }

    /// The person wants no more of it.
    pub fn stops(&mut self, steps: &mut [Step]) {
        if let Some(runs) = &self.runs {
            let says = match &runs.at {
                At::List | At::Front(..) => STOPPED_LOOKING.into(),
                At::Inside(_, row) => format!("{}: it was stopped", app_of(row)),
                At::Found(its) | At::Again(its, _) => {
                    format!("{}: it was stopped", app_of(&its.row))
                }
            };
            let refused = StepState::Refused(String::new());
            self.is_over(steps, &says, refused, String::new());
        }
        self.runs = None;
    }

    fn refused(&mut self, told: Outcome, says: &str, why: String, steps: &mut [Step]) -> Then {
        self.is_over(steps, says, StepState::Refused(why), String::new());
        self.ran(told)
    }

    fn is_over(&self, steps: &mut [Step], says: &str, state: StepState, beside: String) {
        if let Some(step) = steps.last_mut() {
            (step.state, step.beside) = (state, beside);
            step.says = says.into();
        }
    }

    fn ran(&mut self, outcome: Outcome) -> Then {
        match self.runs.take() {
            Some(runs) => Then::Goes(self.looking.ran(runs.number, outcome)),
            None => Then::Waits,
        }
    }
}

/// Which of the windows of the label this is.
fn place(known: &[WindowRow], row: &WindowRow) -> Option<usize> {
    // One without a description has no generation, so another app can have its number by now.
    let is_it = |its: &WindowRow| identity(its) == identity(row) && its.app == row.app;
    known.iter().position(is_it)
}

/// The window that the person had before Kokoro.
fn front(rows: &[WindowRow]) -> Option<&WindowRow> {
    rows.iter().find(|row| row.here && !row.minimized)
}

/// The last step has told the model something of what is in this window.
fn has_told(steps: &mut [Step], row: &WindowRow) {
    if let Some(step) = steps.last_mut() {
        step.app = Some(app_of(row));
    }
}

/// The answer as plain text, with the signs that the model wrote and without the names.
fn as_text(reply: &Reply) -> String {
    let mut signs: Vec<(usize, &str)> = Vec::new();
    for span in &reply.spans {
        let (start, end) = (span.range.start, span.range.end);
        match span.what {
            // A number is still there.
            What::Item if has_number(&reply.text[start..end]) => {}
            What::Item => signs.push((start, "- ")),
            What::Code => signs.extend([(start, "`"), (end, "`")]),
            What::Block => signs.extend([(start, "```\n"), (end, "\n```")]),
            _ => {}
        }
    }
    signs.sort_by_key(|(at, _)| *at);
    let mut text = String::with_capacity(reply.text.len());
    let mut from = 0;
    for (at, sign) in signs {
        text.extend([&reply.text[from..at], sign]);
        from = at;
    }
    text.push_str(&reply.text[from..]);
    text.trim_start().into()
}

fn has_number(item: &str) -> bool {
    let rest = item.trim_start_matches(|c: char| c.is_ascii_digit());
    rest.len() < item.len() && rest.starts_with(". ")
}
