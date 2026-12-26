//! How Kokoro looks in a window. The [panel](crate::panel) at the top of the desktop has the same parts
//! in another order. From top to bottom: the conversation, **Show** if it is open, **Stop** with what
//! the person waits for, the notice, the labels with the buttons, where the question goes, and the
//! field with **Ask**.
//!
//! All of it works by keys alone. Tab goes from the top to the bottom, and Escape is **Stop**
//! everywhere. **Ask** and **Stop** are never at the same place, so a click too many hits nothing.
//!
//! What the person has to have seen before a question goes is the notice, the labels and where it
//! goes. If the window has no room for all of that, it is small: everything but the field is in one
//! area that scrolls, and nothing can be asked.

use std::time::Duration;

use kami::keys::{DOWN, ESCAPE, F2, RETURN, SPACE, UP};
use kami::prelude::*;
use sumi_ai::RULES;

use crate::apps::What;
use crate::window::{Face, Found, Text as Its};
use crate::{Window, slip, trail};

// Kami finds an element by its key wherever it is, so no two of them have the same one.
pub(crate) const FIELD: u64 = 1;
pub(crate) const ASK: u64 = 2;
pub(crate) const STOP: u64 = 3;
pub(crate) const SHOW: u64 = 4;
pub(crate) const AGAIN: u64 = 5;
pub(crate) const NEW: u64 = 6;
pub(crate) const TALK: u64 = 7;
pub(crate) const GOING: u64 = 8;
pub(crate) const NOTICE: u64 = 9;
/// Where the question goes.
pub(crate) const TO: u64 = 10;
/// Says how many labels there are, if not all of them are in view.
pub(crate) const COUNT: u64 = 11;
/// All of a small window but the field.
pub(crate) const SMALL: u64 = 12;
pub(crate) const TOO_SMALL: u64 = 13;
/// Stands where **Ask** is while Enter opens an app.
pub(crate) const OPEN: u64 = 16;
/// The row that stands for the question.
pub(crate) const ASK_ROW: u64 = 17;
/// Rows and areas that nobody presses.
pub(crate) const PARTS: u64 = 20;
/// The labels with the buttons, if all of them have room.
pub(crate) const LABELED: u64 = PARTS + 3;
/// The first of the labels.
pub(crate) const LABELS: u64 = 100;
/// The first of the questions and answers.
pub(crate) const TEXTS: u64 = 1 << 32;
/// The first of the boxes. The desktop counts its windows from 1.
pub(crate) const BOXES: u64 = 1 << 33;

/// The first of the apps. The low half of the number of an app is its own in the list.
pub(crate) const APPS: u64 = 1 << 34;

/// Around everything.
const EDGE: u16 = 6;
/// A label is no wider, however much room there is.
const LABEL: u32 = 360;
/// A slip is no wider either.
const SLIP: u32 = 420;
/// The bar of an area takes 14 of these.
const BAR: u32 = 20;

/// How high one row of the apps is, with the gap to the next.
pub(crate) const ROW: u32 = 32;

/// So long a notice is on the screen before Enter or **Ask** can agree to it, and labels that say
/// something new before their windows can go. The second click of a double click comes within this time,
/// and nobody has read a sentence by then.
pub(crate) const TO_READ: Duration = Duration::from_millis(500);

/// The window. It is made from what [`Window`] keeps, and asks for nothing.
#[must_use]
pub fn view(window: &Window, env: &kami::Environment) -> View {
    if window.is_panel() {
        return crate::panel::panel(window, env);
    }
    let face = window.face();
    let (width, height) = window.size();
    let size = Size {
        text: env.theme.ui_size.into(),
        mono: env.theme.mono_size.into(),
        gap: env.theme.spacing.into(),
        width: width.saturating_sub(2 * u32::from(EDGE)),
    };
    window.laid_out([width, height, size.text, size.mono, size.gap]);
    // It can go to the top of the desktop, by the menu of its name.
    let who = (window.sheet().has_place()).then(|| crate::panel::who(window));
    let frame = 2 * u32::from(EDGE) + size.button_rows(who.iter().len() as u32) + size.field();
    // The rows leave a little of the conversation in view. The first one is no app.
    let most = (height.saturating_sub(frame) / ROW).saturating_sub(3);
    let found = window.found(most as usize);
    let listed = found.rows.len() as u32 * ROW;
    let mut waits = window.waiting();
    let to = (!face.to.is_empty()).then(|| format!("to {}", face.to));
    let labels = labels(window, &face, size);
    let beside_stop = Size {
        width: size.width.saturating_sub(size.button("Stop")),
        ..size
    };
    // Only on the same line, so that nothing moves while the person waits.
    let long = format!("{waits}{}", window.long_wait());
    if beside_stop.of(&long) <= beside_stop.width {
        waits = long;
    }
    // The row of Stop is as high as it gets from Enter to the end, and it counts always. So nothing
    // moves in that time, and the window looks the same before and after an answer.
    let steps = Window::steps();
    let lines = steps
        .iter()
        .chain([&waits])
        .map(|its| beside_stop.count(its))
        .max();
    let lines = lines.unwrap_or(1);
    let stop_row = size.button_rows(1).max(lines * (size.line() + size.gap));
    let least = frame
        + listed
        + stop_row
        + size.lines(&face.notice)
        + to.as_ref().map_or(0, |to| size.lines(to));
    let count = match labels.len() {
        1 => "1 thing goes along.".into(),
        many => format!("{many} things go along."),
    };
    let shared = with_buttons(rows(&labels, size.width), size).0;
    let all = least + size.button_rows(shared.len() as u32);
    // The labels scroll in what the others leave, and there should be a little of that.
    let counted = least + size.lines(&count) + size.button_rows(size.own_rows() + 1);
    let too_wide = labels.iter().any(|(wide, _)| *wide > size.width);
    let fits = if !size.ask_fits() {
        Fits::Nothing
    } else if all <= height && !too_wide {
        Fits::All
    } else if counted <= height {
        Fits::Count
    } else {
        Fits::Nothing
    };

    let free = match fits {
        Fits::All => height.saturating_sub(all),
        Fits::Count => height.saturating_sub(counted),
        Fits::Nothing => height.saturating_sub(frame + listed + stop_row),
    };
    let notice = (!face.notice.is_empty()).then(|| {
        paragraph(&*face.notice, window)
            .key(NOTICE)
            .only_as_shown(window.notices())
    });
    let to = to.map(|to| paragraph(to, window).key(TO));
    let mut seen: Vec<u64> = Vec::new();
    // What says which windows go.
    let mut tells = LABELED;
    seen.extend(notice.as_ref().map(|_| NOTICE));
    seen.extend(to.as_ref().map(|_| TO));
    let buttons = match fits {
        Fits::Count => {
            seen.push(COUNT);
            tells = COUNT;
            let rows = rows(&labels, size.in_area());
            vec![
                scroll(Column::new(filled(rows, labels)).grow(0), PARTS + 1, window),
                paragraph(count, window)
                    .key(COUNT)
                    .only_as_shown(window.labels()),
                Column::new(own_rows(window, &face, size))
                    .grow(0)
                    .key(PARTS + 2),
            ]
        }
        _ => {
            seen.extend(face.labels.iter().map(|label| LABELS + label.key));
            let all = shared_rows(window, &face, size, labels);
            let all = Column::new(all).grow(0).key(LABELED);
            vec![all.only_as_shown(window.labels())]
        }
    };
    let doing = if face.runs {
        let stop = button("Stop", STOP, window, Window::stop);
        // A text on one line is at the height of the name of the button, a paragraph is not.
        let row = if lines == 1 {
            Row::new((stop, Text::new(waits).grow(1)))
        } else {
            let high = Column::new((0..lines).map(|_| Text::new("")).collect::<Vec<_>>());
            // In the middle of a high row it could be out of view.
            let stop = Column::new(stop).grow(0);
            Row::new((stop, paragraph(waits, window), high.grow(0)))
        };
        Some(row.grow(0).key(PARTS + 4))
    } else {
        (!waits.is_empty()).then(|| paragraph(waits, window).key(PARTS + 5))
    };

    let mut all = Vec::new();
    if found.opens {
        // Nothing goes along, so that has no place here, and the notice only if it has room.
        let stop = if face.runs { stop_row } else { 0 };
        let room = frame + listed + stop + size.lines(&face.notice) + size.line() <= height;
        let (above, inside) = if room { (notice, None) } else { (None, notice) };
        let page = inside.into_iter().chain([talk(window, &face, size, free)]);
        let page: Vec<View> = page.collect();
        all.push(talks(Column::new(page).grow(0), window, &face));
        all.extend(doing.filter(|_| face.runs));
        all.extend(above);
    } else if let Fits::Nothing = fits {
        let say = "Make the window larger to ask.";
        let (high, doing) = match doing {
            Some(doing) if face.runs => (stop_row, Some(doing)),
            _ => (size.lines(say), Some(paragraph(say, window).key(TOO_SMALL))),
        };
        // It is always in view, but not at the cost of the field.
        let room = frame + listed + size.lines(" ") + high <= height;
        let (inside, below) = if room { (None, doing) } else { (doing, None) };
        let mut page: Vec<View> = inside.into_iter().chain(notice).collect();
        page.push(talk(window, &face, size, free));
        if face.open {
            page.push(going(window, &face, size));
        }
        page.extend(buttons);
        page.extend(to);
        all.push(scroll(Column::new(page).grow(0), SMALL, window));
        all.extend(below);
    } else {
        all.push(talks(talk(window, &face, size, free), window, &face));
        if face.open {
            all.push(scroll(going(window, &face, size), PARTS + 6, window));
        }
        all.extend(doing);
        all.extend(notice);
        all.extend(buttons);
        all.extend(to);
    }
    let seen = (!matches!(fits, Fits::Nothing)).then_some(Seen { all: seen, tells });
    let to = format!("to {}", face.to);
    all.extend(matches(window, &face, size, &found, seen.as_ref(), &to));
    let extra = Extra {
        opens: found.opens,
        waits: found.waits,
        ..Extra::default()
    };
    all.push(input(window, &face, size, seen, extra));
    if let Some(who) = who {
        all.insert(0, Row::new((who, Text::new("").grow(1))).grow(0));
    }
    crate::panel::takes_commands(Column::new(all).padding(EDGE), window)
}

/// How much of what the person has to see before they ask has room.
enum Fits {
    All,
    /// All but the labels. A line says how many there are, and the labels scroll.
    Count,
    Nothing,
}

/// Escape stops, whatever has the focus.
pub(crate) fn escapes(view: View, window: &Window) -> View {
    let its = window.clone();
    view.on_key(move |key, _, repeat| {
        if key == ESCAPE && !repeat {
            its.leave();
        }
        key == ESCAPE
    })
}

pub(crate) fn button(
    name: &str,
    key: u64,
    window: &Window,
    act: impl Fn(&Window) + 'static,
) -> View {
    let its = window.clone();
    // It can get into another row, and Return has to stay with it.
    let button = Button::new(name, move || act(&its));
    escapes(button.key_in_window(key), window)
}

pub(crate) fn scroll(view: View, key: u64, window: &Window) -> View {
    escapes(Scroll::new(view).key(key), window)
}

/// A click on a text takes the keys there, as the person can copy it.
pub(crate) fn paragraph(text: impl Into<std::rc::Rc<str>>, window: &Window) -> View {
    escapes(Paragraph::new(text), window)
}

/// The area with the conversation. It goes to its end as more comes, but not while the person reads the text
/// of a step.
fn talks(inside: View, window: &Window, face: &Face) -> View {
    let mut turns = (0..).zip(&face.turns);
    let holds = turns.any(|(at, said)| trail::holds(window, at, said));
    scroll(inside, TALK + (window.area() << 40), window).follow_end(!holds)
}

/// The whole conversation, also what no longer goes along.
///
/// `free` is how high a slip in it can be, so that all of it is in view.
fn talk(window: &Window, face: &Face, size: Size, free: u32) -> View {
    if face.turns.is_empty() {
        return paragraph(
            "Type a question about your windows, and press Enter.",
            window,
        );
    }
    let mut all = Vec::new();
    for (at, said) in (0u64..).zip(&face.turns) {
        // An answer is nearer to its question than to the next one.
        if at > 0 {
            all.push(Text::new(""));
        }
        if !said.goes {
            all.push(paragraph("This part no longer goes along:", window));
        }
        let text = |who, its, key| text(window, who, its, key);
        all.push(text("You", &said.question, TEXTS + 2 * at));
        all.extend(trail::steps(window, at, said));
        if !said.answer.text.is_empty() {
            all.push(text("Kokoro", &said.answer, TEXTS + 2 * at + 1));
        }
        all.extend(trail::below(window, at, said));
        let slip = face.slip.as_ref().filter(|slip| slip.is_at(at, face.runs));
        all.extend(slip.map(|its| {
            let size = Size {
                width: size.in_area().min(SLIP),
                ..size
            };
            slip::card(window, its, size, free)
        }));
    }
    Column::new(all).grow(0).key(PARTS + 7)
}

/// The name is beside the text, so that no text can look like another turn.
fn text(window: &Window, who: &str, its: &Its, key: u64) -> View {
    let said = paragraph(its.text.clone(), window);
    let mut all = vec![said.label(who).key(key)];
    if its.cut {
        all.push(paragraph(
            "Only the first 256 KiB of this text are shown.",
            window,
        ));
    }
    // A paragraph is at least four lines wide, whatever is in it. That is more than both names, so
    // the texts begin at the same place. What is left of the width goes to the text.
    let text = Column::new(all).grow(u8::MAX);
    Row::new((paragraph(who, window), text)).grow(0)
}

/// What **Show** opens: a box for each other window, to add it in full, and all that goes.
fn going(window: &Window, face: &Face, size: Size) -> View {
    let mut all = boxes(window, face, size);
    all.extend(goes(window, face));
    Column::new(all).grow(0).key(PARTS + 8)
}

/// All that goes and is not in the window anyway.
pub(crate) fn goes(window: &Window, face: &Face) -> Vec<View> {
    if let Some(rules) = &face.rules {
        return can_ask(window, face, rules);
    }
    let mut all = if face.going.text.is_empty() {
        vec![paragraph("Nothing of your windows goes along.", window)]
    } else {
        vec![
            paragraph("This goes along with your question:", window),
            paragraph(face.going.text.clone(), window).key(GOING),
        ]
    };
    all.push(paragraph(
        "So do these rules, which are always the same. CODE stands for four signs that the computer \
         chooses at random and does not show, so that no text can know them:",
        window,
    ));
    all.push(paragraph(RULES.text(), window));
    all
}

/// The same for a model with tools: what it can look up, and its rules.
fn can_ask(window: &Window, face: &Face, rules: &std::rc::Rc<str>) -> Vec<View> {
    let mut all = Vec::new();
    if let Some(tells) = face.tells {
        let says = "This line goes along, as you did not save the file:";
        all.push(paragraph(says, window));
        all.push(paragraph(tells, window));
    }
    if face.going.text.is_empty() {
        all.push(paragraph("The model can look into no window.", window));
    } else {
        all.extend([
            paragraph(
                "No window goes along with your question. The model can look into these, and you see each \
                 time what it gets:",
                window,
            ),
            paragraph(face.going.text.clone(), window).key(GOING),
        ]);
    }
    all.push(paragraph(
        "These rules go along. CODE stands for four signs that the computer chooses at random and does \
         not show, so that no text can know them:",
        window,
    ));
    all.push(paragraph(rules.clone(), window));
    all
}

pub(crate) fn boxes(window: &Window, face: &Face, size: Size) -> Vec<View> {
    let mut names: Vec<String> = Vec::new();
    let mut boxes = Vec::new();
    for other in &face.others {
        let Some(on) = window.tick(other.window) else {
            continue;
        };
        // As wide as a button, with the box before it, and with room for a number.
        let room = size.in_area().saturating_sub(18 + size.of(" (8)"));
        let cut = size.cut(&other.name, "", room);
        // Two windows can have the same name, or the same beginning of it.
        let same = names.iter().filter(|name| **name == cut).count();
        let name = match same {
            0 => cut.clone(),
            same => format!("{cut} ({})", same + 1),
        };
        names.push(cut);
        let tick = Checkbox::new(name, on.binding());
        let key = BOXES.wrapping_add(other.window);
        boxes.push(escapes(tick.key_in_window(key), window));
    }
    if boxes.is_empty() {
        return boxes;
    }
    let what = match (face.rules.is_some(), face.runs) {
        (true, false) => "The model can look into these windows:",
        (true, true) => "For your next question the model can look into these windows:",
        (false, false) => "Add all of a window:",
        (false, true) => "Another window can be added when the answer is over.",
    };
    let boxes = Column::new(boxes).grow(0).key(PARTS + 9);
    vec![paragraph(what, window), boxes]
}

/// Views with how wide they are, in rows.
type Wide = Vec<(u32, View)>;

/// The labels, each with its width at most.
fn labels(window: &Window, face: &Face, size: Size) -> Wide {
    let labels = face.labels.iter().map(|label| {
        // The end stays. It tells how much of the window goes, and that a press takes it away.
        let end = label.text.rfind(", ").or_else(|| label.text.rfind(" ×"));
        let end = end.unwrap_or(label.text.len());
        let (name, end) = label.text.split_at(end);
        let text = size.cut(name, end, size.in_area().min(LABEL));
        let part = label.part;
        let view = button(&text, LABELS + label.key, window, move |w| w.remove(part));
        (size.button(&text), view)
    });
    labels.collect()
}

/// Which of these share a row, and how much of it they use.
fn rows(all: &Wide, width: u32) -> Vec<(u32, usize)> {
    let mut rows: Vec<(u32, usize)> = Vec::new();
    for (wide, _) in all {
        match rows.last_mut() {
            Some((used, count)) if *used + wide <= width => {
                *used += wide;
                *count += 1;
            }
            _ => rows.push((*wide, 1)),
        }
    }
    rows
}

/// These rows with their views. What is left of the width stays empty.
fn filled(rows: Vec<(u32, usize)>, all: Wide) -> Vec<View> {
    let mut all = all.into_iter().map(|(_, view)| view);
    let rows = rows.into_iter().map(|(_, count)| {
        let mut row: Vec<_> = all.by_ref().take(count).collect();
        row.push(Text::new("").grow(1));
        Row::new(row).grow(0)
    });
    rows.collect()
}

/// **Show** and **Read again**, and then **New**, which is at the other side, as it takes away the
/// conversation.
const BUTTONS: [&str; 3] = ["Show", "Read again", "New"];

fn three(window: &Window, face: &Face) -> [View; 3] {
    let [show, again, new] = BUTTONS;
    [
        button(show, SHOW, window, Window::show).pressed(face.open),
        button(again, AGAIN, window, Window::again),
        button(new, NEW, window, Window::new_conversation),
    ]
}

/// The buttons in a row of their own, or below each other if the window is too narrow.
fn own_rows(window: &Window, face: &Face, size: Size) -> Vec<View> {
    let [show, again, new] = three(window, face);
    if size.own_rows() == 1 {
        return vec![Row::new((show, again, Text::new("").grow(1), new)).grow(0)];
    }
    vec![show, again, new]
}

/// Puts each button in the first row that has room for it, and says in which one it is.
fn with_buttons(mut rows: Vec<(u32, usize)>, size: Size) -> (Vec<(u32, usize)>, [usize; 3]) {
    let mut places = [0; 3];
    for (at, name) in BUTTONS.iter().enumerate() {
        let wide = size.button(name);
        // New is in the last row, so that it is the last one for Tab too.
        let first = if at == 2 { rows.len().max(1) - 1 } else { 0 };
        let mut its = first..rows.len();
        let place = its.find(|row| rows[*row].0 + wide <= size.width);
        places[at] = place.unwrap_or(rows.len());
        if place.is_none() {
            rows.push((0, 0));
        }
        rows[places[at]].0 += wide;
    }
    (rows, places)
}

/// The labels and the buttons.
fn shared_rows(window: &Window, face: &Face, size: Size, labels: Wide) -> Vec<View> {
    let (rows, places) = with_buttons(rows(&labels, size.width), size);
    let mut labels = labels.into_iter().map(|(_, view)| view);
    let [show, again, new] = three(window, face);
    let mut all: Vec<Vec<View>> = rows
        .into_iter()
        .map(|(_, count)| labels.by_ref().take(count).collect())
        .collect();
    all[places[0]].push(show);
    all[places[1]].push(again);
    // What is left of the width stays empty, and in the last row it is before New.
    all.iter_mut()
        .for_each(|row| row.push(Text::new("").grow(1)));
    all[places[2]].push(new);
    all.into_iter().map(|row| Row::new(row).grow(0)).collect()
}

/// What the person has to have seen of the window before a question goes.
#[derive(Default)]
pub(crate) struct Seen {
    /// All of these whole.
    pub all: Vec<u64>,
    /// The one that tells which windows go, for long enough.
    pub tells: u64,
}

impl Seen {
    /// This view asks the question, so a press only counts for what the person has read.
    fn guards(&self, view: View, window: &Window, face: &Face) -> View {
        // Without labels nothing goes that somebody has to read before.
        let labels = (!face.labels.is_empty()).then_some(self.tells);
        let notice = face.consent.then_some(NOTICE);
        let view = view
            .only_as_shown(window.version())
            .only_with_in_view(self.all.iter().copied());
        let all = labels.into_iter().chain(notice);
        all.fold(view, |view, key| view.only_after_seeing(key, TO_READ))
    }
}

/// What the words find, as in mockup 23: the question, and the apps. The keys stay in the field.
pub(crate) fn matches(
    window: &Window,
    face: &Face,
    size: Size,
    found: &Found,
    seen: Option<&Seen>,
    to: &str,
) -> Option<View> {
    if found.rows.is_empty() {
        return None;
    }
    let to = if face.to.is_empty() { "no model" } else { to };
    let to = size.cut(to, "", size.width / 2);
    let rows = found.rows.iter().map(|row| {
        let what = row.what;
        let mut beside = match what {
            What::Ask => &*to,
            What::App(_) => row.beside,
        }
        .to_owned();
        if row.marked {
            beside.push_str(", press Enter");
        }
        // The first click only marks the question, and shows with that what goes along.
        let does = what != What::Ask || !row.marked || seen.is_some() && !face.runs;
        let its = window.clone();
        let view = Match::new(&*row.name, beside, row.marked, move || {
            if does {
                its.press_row(what);
            }
        });
        let view = view.least(0, ROW.saturating_sub(size.gap));
        match what {
            What::App(id) => view.key_in_window(APPS + (id & u64::from(u32::MAX))),
            What::Ask => {
                let view = view.key_in_window(ASK_ROW);
                match seen.filter(|_| row.marked) {
                    Some(seen) => seen.guards(view, window, face),
                    None => view,
                }
            }
        }
    });
    Some(
        Column::new(rows.collect::<Vec<_>>())
            .grow(0)
            .key(PARTS + 12),
    )
}

/// What the panel has in the row of the field.
#[derive(Default)]
pub(crate) struct Extra {
    /// Enter opens an app, or waits to see whether it does.
    pub opens: bool,
    pub waits: bool,
    /// They are in the field, and it has no box of its own then.
    pub labels: Option<Vec<Chip>>,
    /// Between the field and **Ask**.
    pub behind: Vec<View>,
    /// How wide **Ask** is at least.
    pub ask: u32,
    /// There is a box around all of it, and a little room between that and **Ask**.
    pub after: bool,
}

/// The field and **Ask**. Enter and **Ask** only count for what was on the screen, with all of `seen`
/// in view, and with the one that tells which windows go for long enough. Without `seen` the window is
/// too small to ask.
pub(crate) fn input(
    window: &Window,
    face: &Face,
    size: Size,
    seen: Option<Seen>,
    extra: Extra,
) -> View {
    let version = window.version();
    let may = seen.is_some();
    let seen = seen.unwrap_or_default();
    let [its, points, second, comes] = [(); 4].map(|()| window.clone());
    // It takes the focus when nothing else has it, as when Stop is gone. So the keys always have a
    // place to go to. Kami tells when that is, and `Window::enter` takes no first Enter for it then.
    let field = TextEditor::new(window.field().binding())
        .label("Question")
        .key(FIELD)
        .grow(1)
        .paste_as_one_line()
        .autofocus(true)
        .selected_anew(window.selects())
        .on_unasked_focus(move |how| comes.came(how))
        .on_point(move |_, _| points.field_clicked())
        .on_context_point(move |_, _| second.field_clicked())
        .on_key(move |key, modifiers, repeat| {
            its.key_in_field();
            if key != RETURN {
                its.other_key();
            }
            match key {
                RETURN if !repeat && !its.enter_app() && may => its.enter(),
                ESCAPE if !repeat => its.escape(),
                UP | DOWN if modifiers == 0 => return its.step(key == UP),
                F2 if modifiers == 0 && !repeat => return its.favourite(),
                _ => {}
            }
            matches!(key, RETURN | ESCAPE)
        });
    // An app opens for the letters typed so far, whether they have been on the screen or not.
    let mut field = match extra.opens || extra.waits {
        true => field,
        false => seen.guards(field, window, face),
    };
    if window.sheet().at() == At::Closed {
        // Words can wait here that the person sees no more, and nobody else is told of them.
        field = field.private();
    }
    if let Some(labels) = extra.labels {
        field = field.chips(labels).quiet().hint(match window.has_apps() {
            true => "Open an app, or ask about your windows",
            false => "Ask about your windows",
        });
    }
    let row = |ask: Option<View>, asks: bool| {
        let after = extra
            .after
            .then(|| Column::new(Vec::new()).least(1, 0).grow(0));
        let ask = ask.map(|ask| match extra.after {
            true if asks => ask.least(extra.ask, 0).strong(),
            true => ask.least(extra.ask, 0),
            false => ask,
        });
        let all = std::iter::once(field).chain(extra.behind);
        let all = all.chain(ask).chain(after);
        let all: Vec<_> = all.collect();
        let row = Row::new(all).grow(0).key(PARTS + 10);
        row.only_as_shown(u64::from(asks))
    };
    if !size.ask_fits() {
        return row(None, false);
    }
    if extra.opens {
        let [its, clicks, comes] = [(); 3].map(|()| window.clone());
        let open = Button::new("Open", move || {
            clicks.enter_app();
        });
        let open = open.key(OPEN).only_as_shown(version);
        let open = open.on_unasked_focus(move |how| comes.came(how));
        let open = open.on_key(move |key, _, repeat| {
            match key {
                // Not Space: `windowd` lets no key but Return start an app, and what the person types next would
                // reach no window.
                RETURN if !repeat => {
                    its.enter_app();
                }
                ESCAPE if !repeat => its.escape(),
                _ => {}
            }
            matches!(key, RETURN | SPACE | ESCAPE)
        });
        return row(Some(open), true);
    }
    if face.runs || !may {
        // Kami has no button that is off.
        return row(Some(Text::new("Ask").dim().key(ASK)), false);
    }
    let [its, clicks, comes] = [(); 3].map(|()| window.clone());
    // Until a moment ago Stop was the next one for Tab, and a press can still be meant for that.
    let ask = Button::new("Ask", move || clicks.ask())
        .key(ASK)
        .only_after_seeing(PARTS + 10, TO_READ)
        .on_unasked_focus(move |how| comes.came(how))
        .on_key(move |key, _, repeat| {
            match key {
                RETURN | SPACE if !repeat => its.enter(),
                ESCAPE if !repeat => its.escape(),
                _ => {}
            }
            matches!(key, RETURN | SPACE | ESCAPE)
        });
    row(Some(seen.guards(ask, window, face)), true)
}

/// How large the letters are, and how wide the window. A window is made before anything is measured, so
/// this can only say how wide and how high something is at most.
#[derive(Clone, Copy)]
pub(crate) struct Size {
    pub text: u32,
    pub mono: u32,
    pub gap: u32,
    pub width: u32,
}

impl Size {
    /// In hundredths of the size of the text, for Kami's own font.
    fn letter(c: char) -> u32 {
        match c {
            ' ' | '\'' | 'i' | 'j' | 'l' | ',' | '.' | '!' | ':' | ';' | '|' => 32,
            '%' | '@' | 'W' | 'm' | 'M' | 'w' => 94,
            'a'..='z' | '–' => 60,
            '0'..='9' | '×' => 61,
            c if c.is_ascii() => 73,
            // Those of other scripts are as wide as they are high.
            _ => 100,
        }
    }

    pub fn of(self, text: &str) -> u32 {
        let hundredths = text.chars().map(Size::letter).fold(0, u32::saturating_add);
        hundredths.saturating_mul(self.text).div_ceil(100)
    }

    /// With its edge, and the gap to the next one.
    pub fn button(self, text: &str) -> u32 {
        self.of(text) + 5 * self.gap
    }

    /// `name` and `end`, and if they have no room in a button of this `width`, the name cut with `…`.
    pub fn cut(self, name: &str, end: &str, width: u32) -> String {
        let whole = format!("{name}{end}");
        if self.button(&whole) <= width {
            return whole;
        }
        let room = width.saturating_sub(self.button(end) + self.of("…"));
        let mut cut = String::new();
        let mut used = 0;
        for c in name.chars() {
            used += Size::letter(c) * self.text;
            if used > room * 100 {
                break;
            }
            cut.push(c);
        }
        format!("{}…{end}", cut.trim_end())
    }

    /// A text without a button around it, cut with `…` at this `width`.
    pub fn cut_text(self, text: &str, width: u32) -> String {
        self.cut(text, "", width + 5 * self.gap)
    }

    /// What is left of the width beside the bar of an area.
    fn in_area(self) -> u32 {
        self.width.saturating_sub(BAR)
    }

    /// The same for all that is in it.
    pub fn area(self) -> Size {
        Size {
            width: self.in_area(),
            ..self
        }
    }

    fn line(self) -> u32 {
        (4 * self.text).div_ceil(3)
    }

    /// How high a paragraph is with this text, with the gap to the next element. Without a text there
    /// is none.
    pub fn lines(self, text: &str) -> u32 {
        if text.is_empty() {
            return 0;
        }
        let lines = self.count(text);
        lines.saturating_mul(self.line()).saturating_add(self.gap)
    }

    /// How many lines this text needs at most.
    fn count(self, text: &str) -> u32 {
        let mut lines = 0u32;
        for part in text.lines() {
            lines += 1;
            let mut used = 0;
            for word in part.split(' ') {
                let wide = self.of(word);
                if used > 0 && used + self.of(" ") + wide > self.width {
                    lines += 1;
                    used = 0;
                }
                if wide > self.width {
                    // It is broken where it can be, which may leave half of a line empty.
                    lines = lines.saturating_add(wide.saturating_mul(2) / self.width.max(1));
                }
                used = (used + self.of(" ") + wide).min(self.width);
            }
        }
        lines
    }

    /// So many rows of labels or buttons, with the gaps.
    pub fn button_rows(self, rows: u32) -> u32 {
        rows.saturating_mul(self.line() + 3 * self.gap)
    }

    /// The field, or **Ask** beside it.
    fn field(self) -> u32 {
        self.line().max((7 * self.mono).div_ceil(5)) + 2 * self.gap
    }

    /// Whether **Ask** has room beside the field, which is at least as wide as its name.
    fn ask_fits(self) -> bool {
        let field = (8 * 6 * self.mono).div_ceil(10) + 5 * self.gap;
        field + self.button("Ask") <= self.width
    }

    /// How many rows **Show**, **Read again** and **New** need alone.
    fn own_rows(self) -> u32 {
        let wide: u32 = BUTTONS.iter().map(|name| self.button(name)).sum();
        if wide <= self.width { 1 } else { 3 }
    }
}
