//! How the steps of a model with tools look, above its answer, and the line of what was done, below it.

use kami::prelude::*;

use crate::Window;
use crate::steps::{Step, StepState};
use crate::view::{button, paragraph};
use crate::window::Said;

/// The first of the steps. Each question has [`EACH`] of these keys.
pub(crate) const STEPS: u64 = 1 << 35;
const EACH: u64 = 1 << 8;
/// The line of what was done.
const DID: u64 = EACH - 1;
/// The line of the numbers from nowhere.
const NUMBERS: u64 = EACH - 2;
/// From the key of a **Show** to that of the text that it opens.
const TEXT: u64 = 1 << 34;

fn key(turn: u64, step: u64) -> u64 {
    STEPS + turn * EACH + step.min(DID)
}

/// The key of the line of the numbers in this answer that the model has from nowhere.
pub(crate) fn numbers_key(turn: u64) -> u64 {
    key(turn, NUMBERS)
}

/// The key of the line of what was done for this question, the first one being 0.
pub(crate) fn did_key(turn: u64) -> u64 {
    key(turn, DID)
}

/// What stands above the answer to this question. When the answer is over, more than one step that was done
/// is behind the line below it.
pub(crate) fn steps(window: &Window, turn: u64, said: &Said) -> Vec<View> {
    let steps = in_view(window, turn, said).into_iter();
    steps
        .flat_map(|(key, step)| one(window, key, step))
        .collect()
}

/// Whether the person has opened the text of a step here since the last question. Then the area does not go
/// to its end, or the button that they have just pressed goes out of view.
pub(crate) fn holds(window: &Window, turn: u64, said: &Said) -> bool {
    let steps = in_view(window, turn, said);
    steps.iter().any(|(key, _)| window.holds(*key))
}

fn in_view<'a>(window: &Window, turn: u64, said: &'a Said) -> Vec<(u64, &'a Step)> {
    let folds = folds(said) && !window.is_step_open(did_key(turn));
    let all = (0..).zip(&said.steps);
    let all = all.filter(|(_, step)| !(folds && step.state == StepState::Done));
    all.map(|(at, step)| (key(turn, at), step)).collect()
}

fn folds(said: &Said) -> bool {
    let done = said.steps.iter().filter(|step| step.is_done());
    said.did.is_some() && done.count() > 1
}

fn one(window: &Window, at: u64, step: &Step) -> Vec<View> {
    let says = match step.state {
        StepState::Runs => format!("{}… {} s", step.says, window.seconds()),
        _ => step.says.clone(),
    };
    let says = match &*step.beside {
        "" => says,
        beside => format!("{says}, {beside}"),
    };
    let mut all = vec![with_show(window, &says, at, STEP)];
    if let StepState::Refused(why) = &step.state
        && !why.is_empty()
    {
        all.push(paragraph(why.as_str(), window));
    }
    if window.is_step_open(at) {
        if !step.wrote.is_empty() {
            all.push(paragraph("The model wrote before it:", window).dim());
            all.push(paragraph(step.wrote.clone(), window));
        }
        if step.went.is_empty() {
            all.push(paragraph("Nothing of it went to the model.", window).dim());
        } else {
            let says = match step.taken {
                true => "This went to the model:",
                false => "The model service has not said that it took this:",
            };
            all.push(paragraph(says, window).dim());
            all.push(paragraph(step.went.clone(), window).key(at + TEXT));
        }
    }
    all
}

/// What Sumi says of the answer, below it: the numbers from nowhere, and then what was done.
pub(crate) fn below(window: &Window, turn: u64, said: &Said) -> Vec<View> {
    let numbers = said.numbers.as_deref();
    let numbers = numbers.map(|line| paragraph(line, window).dim().key(numbers_key(turn)));
    let did = said.did.as_ref();
    let did = did.map(|line| did_line(window, turn, said, line));
    numbers.into_iter().chain(did).collect()
}

fn did_line(window: &Window, turn: u64, said: &Said, did: &str) -> View {
    match folds(said) {
        true => with_show(window, did, did_key(turn), "Show the steps"),
        false => paragraph(did, window).dim().key(did_key(turn)),
    }
}

const STEP: &str = "Show";
/// In a window that is not so wide, the button has no room beside its text.
const NARROW: u32 = 480;

/// A small line with a button that opens what is behind it.
fn with_show(window: &Window, text: &str, key: u64, name: &str) -> View {
    let show = button(name, key, window, move |window| window.open_step(key));
    let show = show.pressed(window.is_step_open(key));
    let text = paragraph(text, window).dim();
    if window.size().0 < NARROW {
        return Column::new((text, Row::new((show, Text::new("").grow(1))).grow(0))).grow(0);
    }
    // The button is no higher than its name, however long the text is.
    Row::new((text.grow(1), Column::new(show).grow(0))).grow(0)
}
