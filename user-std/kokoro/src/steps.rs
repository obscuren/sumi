//! How a model that has tools looks things up: what it may see, each step of it, and what Sumi says of it
//! all in the end.
//!
//! [`Kokoro`](crate::Kokoro) asks, and has the tickets. A [`Search`] has the rest of such a question: the
//! loop, the names in it, and the answer as it can be shown.

use std::fmt;
use std::rc::Rc;
use std::result::Result as StdResult;

use kami::{ReadError, WindowRow};
use sumi_ai::{
    About, Code, Conversation, Entry, Listed, Looking, Model, NAME, Names, Next, Outcome, Piece,
    Reader, Reply, Request, Tools, What, list,
};

use crate::Turn;
use crate::shown::{Identity, Windows, identity, no_list};
use crate::state::Source;

/// The tools that Kokoro can run. It offers no other.
pub(crate) const TOOLS: Tools = Tools::WINDOWS;

/// So often the desktop may say "not now" while Kokoro is in front.
const TRIES: u8 = 3;

// For the person.
const LOOKS: &str = "Looking which windows are open";
const LOOKED: &str = "Looked which windows are open";
const COULD_NOT_LOOK: &str = "Could not look which windows are open";
const DID_NOT_LOOK: &str = "Did not look which windows are open";
const STOPPED_LOOKING: &str = "Stopped looking which windows are open";
const NO_STEP: &str = "Did not do a step";
const COME_BACK: &str = "Come back to the front to go on";
const ALL_OUT: &str = "You took the windows away.";
const UNKNOWN: &str = "There is no such step.";

// For the model.
const NO_WINDOWS_WANTED: &str = "Sumi: The user lets you see no window for this question.";
const NOT_READ: &str = "Sumi: The open windows could not be read. Tell the user so.";
const NO_TOOL: &str = "Sumi: There is no such tool here.";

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
}

#[derive(Clone, PartialEq, Eq)]
pub enum StepState {
    Runs,
    Done,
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

impl fmt::Debug for StepState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            StepState::Runs => "Runs",
            StepState::Done => "Done",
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
    if steps.iter().any(|step| step.state == StepState::Done) {
        // The only tool so far looks inside no window.
        Did::Looked(Vec::new())
    } else {
        Did::Nothing
    }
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
    let done = turn
        .steps
        .iter()
        .filter(|step| step.state == StepState::Done);
    let steps = match done.count() {
        1 => "1 step".into(),
        many => format!("{many} steps"),
    };
    let colon = if apps.is_empty() { "" } else { ": " };
    Some(format!("{steps}{colon}{apps}. Nothing was changed."))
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
    TOOLS.rules(&about, code)
}

/// The same for the person: `CODE` stands for the code, as in all that they see.
pub(crate) fn rules_as_shown(model: &Model) -> String {
    let any = Code::kept("K7QD");
    any.map_or_else(String::new, |any| without_code(&rules(model, &any), &any))
}

fn without_code(text: &str, code: &Code) -> String {
    text.replace(code.secret(), "CODE")
}

/// A window that the model may hear of, as it was at Enter.
struct Known {
    window: Identity,
    app: String,
    title: String,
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
    known: Vec<Known>,
    /// Why the model hears of no window: the person took them away, or nobody knew them at Enter.
    /// What it is told, and the two texts of the step.
    none: Option<(&'static str, &'static str, String)>,
    answer: Reader,
    /// So many bytes of the text of this answer are in `answer`.
    read: usize,
    runs: Option<Runs>,
    /// The number of the call behind each step of the turn.
    numbers: Vec<u16>,
    requests: usize,
}

/// The step that runs. It is the last one of the turn.
struct Runs {
    number: u16,
    /// The desktop said "not now", and nobody has asked it again since.
    waits: bool,
    /// How often it said so while Kokoro was in front.
    tries: u8,
}

impl Search {
    /// `base` ends in the question of the person. `None` if there is no random number for the names.
    pub fn begin(
        base: Conversation,
        to: Model,
        code: Code,
        windows: &Windows,
        random: Source,
    ) -> Option<(Search, Next)> {
        let known: Vec<Known> = windows
            .nameable()
            .map(|row| Known {
                window: identity(row),
                app: row.app.clone(),
                title: row.title.clone(),
            })
            .collect();
        let none = match windows.no_list {
            Some(why) => Some((NOT_READ, COULD_NOT_LOOK, no_list(why))),
            None if known.is_empty() && !windows.is_empty() => {
                Some((NO_WINDOWS_WANTED, DID_NOT_LOOK, ALL_OUT.into()))
            }
            None => None,
        };
        let titles = known.iter().flat_map(|its| [&*its.title, &*its.app]);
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
        let (looking, next) = Looking::begin(base, TOOLS, &code);
        let search = Search {
            looking,
            to,
            code,
            answer: Reader::new(names.clone()),
            names,
            known,
            none,
            read: 0,
            runs: None,
            numbers: Vec::new(),
            requests: 0,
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
            let at = self.numbers.iter().position(|its| *its == number);
            let step = at.and_then(|at| steps.get_mut(at));
            if let Some(step) = step {
                step.went = without_code(text, &self.code).into();
            }
        }
    }

    /// The first request of the question has its answer, so the service may still be busy with that.
    pub fn goes_on(&self) -> bool {
        self.requests > 1
    }

    /// Begins a step. `wrote` is what the model said before it. `None` if the desktop has to be asked, and
    /// else what is next.
    pub fn begins(
        &mut self,
        number: u16,
        what: &Request,
        wrote: &str,
        steps: &mut Vec<Step>,
    ) -> Option<Next> {
        self.numbers.push(number);
        steps.push(Step {
            says: LOOKS.into(),
            beside: String::new(),
            wrote: wrote.into(),
            went: "".into(),
            taken: false,
            state: StepState::Runs,
        });
        self.runs = Some(Runs {
            number,
            waits: false,
            tries: 0,
        });
        if !matches!(what, Request::Windows) {
            return Some(self.refused(NO_TOOL, NO_STEP, UNKNOWN.into(), steps));
        }
        let (told, says, why) = self.none.clone()?;
        Some(self.refused(told, says, why, steps))
    }

    /// What the desktop says to a step. `None` if that has to wait, see [`Search::waits`].
    pub fn windows(
        &mut self,
        rows: StdResult<Vec<WindowRow>, ReadError>,
        in_front: bool,
        steps: &mut [Step],
    ) -> Option<Next> {
        let rows = match rows {
            Ok(rows) => rows,
            Err(ReadError::NotNow) if self.has_to_wait(in_front) => {
                self.shows_wait(in_front, steps);
                return None;
            }
            Err(why) => {
                return Some(self.refused(NOT_READ, COULD_NOT_LOOK, no_list(why), steps));
            }
        };
        let front = rows
            .iter()
            .find(|row| row.here && !row.minimized)
            .map(identity);
        let listed = rows.iter().filter_map(|row| {
            // One without a description has no generation, so another app can have its number by now.
            let is_it = |its: &Known| its.window == identity(row) && its.app == row.app;
            let window = self.known.iter().position(is_it)?;
            let its = &self.known[window];
            Some(Listed {
                window,
                app: &its.app,
                // As it was when the names were drawn, so that no title can have one of them.
                title: &its.title,
                front: front == Some(identity(row)),
                selected: None,
            })
        });
        let listed: Vec<_> = listed.collect();
        let text = list(&listed, &mut self.names, &self.code);
        let s = if listed.len() == 1 { "" } else { "s" };
        let beside = format!("{} name{s}", listed.len());
        self.is_over(steps, LOOKED, StepState::Done, beside);
        Some(self.ran(Outcome::Good(text)))
    }

    fn has_to_wait(&mut self, in_front: bool) -> bool {
        let Some(runs) = &mut self.runs else {
            return false;
        };
        runs.tries += u8::from(in_front);
        runs.waits = runs.tries < TRIES;
        runs.waits
    }

    pub fn runs(&self) -> bool {
        self.runs.is_some()
    }

    /// The desktop has to be asked again: when Kokoro comes to the front, or in a moment if it is there.
    pub fn waits(&self) -> bool {
        self.runs.as_ref().is_some_and(|runs| runs.waits)
    }

    /// The desktop is asked again.
    pub fn tries_again(&mut self, steps: &mut [Step]) {
        if let Some(runs) = &mut self.runs {
            runs.waits = false;
        }
        self.shows_wait(true, steps);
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
        if self.runs() {
            let refused = StepState::Refused(String::new());
            self.is_over(steps, STOPPED_LOOKING, refused, String::new());
        }
        self.runs = None;
    }

    fn refused(&mut self, told: &str, says: &str, why: String, steps: &mut [Step]) -> Next {
        self.is_over(steps, says, StepState::Refused(why), String::new());
        // It is no mistake of the model.
        self.ran(Outcome::Silent(told.into()))
    }

    fn is_over(&self, steps: &mut [Step], says: &str, state: StepState, beside: String) {
        if let Some(step) = steps.last_mut() {
            (step.state, step.beside) = (state, beside);
            step.says = says.into();
        }
    }

    fn ran(&mut self, outcome: Outcome) -> Next {
        match self.runs.take() {
            Some(runs) => self.looking.ran(runs.number, outcome),
            None => Next::Wait,
        }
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
