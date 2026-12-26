//! How Kokoro looks at the top of the desktop, after mockup 23. The runner is one line: the name with its
//! menu, and a box with the labels, the field, where the question goes, and **Ask**. In the conversation
//! there is more above it: the questions at the left, and beside them the answer to the picked one.
//!
//! What the person has to have seen before a question goes is the same as in the [window](crate::view).
//! If there is no room for all of it, nothing can be asked.

use kami::keys::ESCAPE;
use kami::{Color, Rect, Schema, Spec, prelude::*};
use sumi_ai::Place;

use crate::view::{
    AGAIN, Extra, LABELED, LABELS, NOTICE, PARTS, ROW, SHOW, STOP, Seen, Size, TALK, TEXTS, TO,
    boxes, escapes, goes, input, matches, paragraph, scroll,
};
use crate::window::{Face, Said};
use crate::{Window, slip, trail};

/// The name with its menu, also in a window that can go to the top.
pub(crate) const WHO: u64 = 14;
pub(crate) const QUESTIONS: u64 = 15;

/// From the edge of the screen to the first and the last element.
const SIDE: u32 = 24;
/// The widths of the questions and of an answer, and the space between them. A longer line of an answer
/// is hard to read.
const ASKED: u32 = 270;
const ANSWER: u32 = 600;
const BETWEEN: u32 = 28;
/// What stays free at the right, for what an app offers to do.
const SLOT: u32 = 316;
/// Above what is to be read, and between that and the box.
const TOP: u32 = 18;
const OVER_BOX: u32 = 14;
/// With less than this for the answer the panel is as the runner.
const TALK_LEAST: u32 = 32;
/// Above and below the box, and how high it is with one line, and with each other one.
const ABOVE: u32 = 10;
const BELOW: u32 = 17;
const BOX: u32 = 38;
const LINE: u32 = 33;
/// Between the apps and the box below them.
const UNDER_ROWS: u32 = 10;
/// The lines of labels that the field shows without scrolling.
const LINES: u32 = 3;
/// A wider name of a computer gets a line of its own.
const TO_WIDTH: u32 = 240;
const LABEL: u32 = 360;

/// Kokoro's commands. Give them to the app, as its menu has them.
///
/// # Panics
/// Never: their names are good.
#[must_use]
pub fn commands() -> [Spec; 4] {
    [
        (fresh(), "New conversation"),
        (going_along(), "What goes along"),
        (out(), "Move to a window"),
        (top(), "Move to the top"),
    ]
    .map(|(command, name)| Spec::new(command, name, Schema::None).unwrap())
}

fn fresh() -> Command {
    Command::Custom("kokoro.new".into())
}
fn going_along() -> Command {
    Command::Custom("kokoro.show".into())
}
fn out() -> Command {
    Command::Custom("kokoro.window".into())
}
fn top() -> Command {
    Command::Custom("kokoro.top".into())
}

/// The name of Kokoro, which opens its menu.
pub(crate) fn who(window: &Window) -> View {
    let panel = window.is_panel();
    let name = Button::menu("Kokoro", |menu| {
        let menu = menu.command(fresh());
        match panel {
            true => menu.command(going_along()).command(out()),
            false => menu.command(top()),
        }
    });
    escapes(name.strong().quiet().key(WHO), window)
}

/// What the entries of that menu do. The keys are in the field while it is open.
pub(crate) fn takes_commands(view: View, window: &Window) -> View {
    let takes = |view: View, command, act: fn(&Window)| {
        let its = window.clone();
        view.on_command(command, |_| true, move |_| act(&its))
    };
    let view = takes(view, fresh(), Window::new_conversation);
    let view = takes(view, going_along(), Window::show);
    let view = takes(view, out(), |window| window.move_out(true));
    takes(view, top(), |window| window.move_out(false))
}

/// Nothing, but so wide and so high.
fn space(width: u32, height: u32) -> View {
    Column::new(Vec::new()).least(width, height).grow(0)
}

/// Kokoro's mark, 9 by 9 dots.
fn mark(color: Color) -> View {
    const DOTS: [u16; 8] = [
        0b0_1110_1110,
        0b1_1111_1111,
        0b1_1111_1111,
        0b1_1111_1111,
        0b0_1111_1110,
        0b0_0111_1100,
        0b0_0011_1000,
        0b0_0001_0000,
    ];
    let paint = move |r: Rect, c: &mut kami::Canvas<'_>| {
        let top = r.y + (r.h as i32 - 18) / 2 + 2;
        for (y, dots) in (0..).zip(DOTS) {
            for x in (0..9).filter(|x| dots >> (8 - x) & 1 == 1) {
                c.fill(Rect::new(r.x + 2 * x, top + 2 * y, 2, 2), color);
            }
        }
    };
    Drawing::new("", paint).least(18, 18).grow(0)
}

/// Where the question goes, for the end of the box. An administrator can call another computer as they
/// like, and only this one is called "this computer" here. `None` if that has no room there.
fn short(face: &Face, size: Size) -> Option<String> {
    let to = match &face.place.as_ref()?.place {
        Place::ThisComputer(_) => "to this computer".into(),
        Place::Another(name) if name.to_lowercase().contains("this") => return None,
        Place::Another(name) => format!("to {}", crate::text::name(name)),
        _ => return None,
    };
    (size.of(&to) <= TO_WIDTH).then_some(to)
}

pub(crate) fn panel(window: &Window, env: &kami::Environment) -> View {
    let face = window.face();
    let (width, height) = window.size();
    let gap = u32::from(env.theme.spacing);
    let size = Size {
        text: env.theme.ui_size.into(),
        mono: env.theme.mono_size.into(),
        gap,
        width: width.saturating_sub(2 * SIDE),
    };
    window.laid_out([width, height, size.text, size.mono, size.gap]);

    // The runner gets as high as the apps need. The person has chosen how high the conversation is.
    let most = match window.sheet().at() {
        At::Conversation(_) => {
            let others = ABOVE + BOX + UNDER_ROWS + BELOW + size.lines(&face.notice);
            (height.saturating_sub(others) / ROW).saturating_sub(1)
        }
        _ => u32::MAX,
    };
    let found = window.found(most as usize);
    let high = |rows: usize| match rows as u32 {
        0 => 0,
        rows => rows * ROW + UNDER_ROWS,
    };
    let (listed, shown) = (high(found.high), high(found.rows.len()));
    // Nothing goes along with an app.
    let asks = !found.opens;
    let place = short(&face, size);
    let to = place.clone().filter(|_| asks);
    // The whole name of the place, above the box.
    let whole = format!("to {}", face.to);
    let long = (asks && to.is_none() && !face.to.is_empty()).then(|| whole.clone());
    let stop = size.button("Stop");
    // What the field has at least.
    let name = 18 + 16 + size.button("Kokoro") + gap;
    let to_wide = to.as_ref().map_or(0, |to| size.of(to) + gap);
    let field = size
        .width
        .saturating_sub(name + stop + to_wide + size.button("Ask") + 3 * gap);
    let (labels, lines) = match asks {
        true => labels(window, &face, size, field),
        false => (Vec::new(), 1),
    };
    let few = lines <= LINES;

    let mut said = face.notice.to_string();
    if !few {
        said.push_str(" There are too many labels to ask. Take some away.");
    }
    let mut needs = ABOVE + BOX + LINE * (lines.min(LINES) - 1) + BELOW + size.lines(&said);
    needs += listed;
    needs += long.as_ref().map_or(0, |to| size.lines(to));
    window.sheet().runner(needs);
    let over = needs - ABOVE + TOP + OVER_BOX;
    let talks = over + TALK_LEAST;
    // The slip belongs to its answer, so with an earlier question it is not there.
    let picked = window.picked().get().first().copied().unwrap_or(0);
    let offered = face.slip.as_ref();
    let offered = offered.filter(|slip| slip.is_at(picked.wrapping_sub(1), face.runs));
    let wants = offered.map(|its| (its.ticket, over + its.high(slip_size(size))));
    window.wants(wants);
    let opens = wants.map_or(talks, |(_, high)| high.max(talks));
    window
        .sheet()
        .opens(window.unseen().map(|high| high.max(opens)));
    let fits = height >= needs - listed + shown;

    let mut seen: Vec<u64> = labels.iter().map(|label| label.key).collect();
    seen.extend((to.is_some() || long.is_some()).then_some(TO));
    seen.extend((!face.notice.is_empty()).then_some(NOTICE));
    let mut inside = Vec::new();
    if face.runs {
        let its = window.clone();
        let stop = Button::new("Stop", move || its.stop()).key_in_window(STOP);
        inside.push(escapes(stop, window));
    }
    // It has its place always, so that nothing moves and Ask is never there.
    let mut behind = vec![Row::new(inside).least(stop, 0).grow(0)];
    behind.extend(match (&to, fits) {
        (_, false) if asks => Some(Text::new("Make this higher to ask").dim()),
        (Some(to), true) => Some(Text::new(&**to).dim().key(TO)),
        _ => None,
    });
    let seen = (asks && fits && few).then_some(Seen {
        all: seen,
        tells: LABELED,
    });
    let extra = Extra {
        labels: Some(labels),
        behind,
        ask: size.button("Ask"),
        after: true,
        opens: found.opens,
        waits: found.waits,
    };
    let to = place.as_ref().unwrap_or(&whole);
    let rows = matches(window, &face, size, &found, seen.as_ref(), to);
    // The runner is still as low as before in the first picture with apps. They would push the field out.
    let rows = rows.filter(|_| fits);
    let line = input(window, &face, size, seen, extra);
    let line = line.ground(Ground::Well).least(0, BOX).grow(1);
    let side = || space(SIDE.saturating_sub(gap), 0);
    let row = |view: View| Row::new((side(), view, side())).grow(0);

    let mut all = Vec::new();
    match window.sheet().at() {
        At::Conversation(_) if talks <= height => {
            all.push(space(0, TOP.saturating_sub(gap)));
            all.push(if face.open {
                Row::new((side(), what_goes(window, &face, size), side())).grow(1)
            } else {
                let slip = offered.map(|its| {
                    slip::card(window, its, slip_size(size), height.saturating_sub(over))
                });
                talk(window, &face, size, slip)
            });
            all.push(space(0, OVER_BOX.saturating_sub(2 * gap)));
            // The answer moves once too, and not with each app that goes.
            let free = listed - shown;
            all.extend((free > 0).then(|| space(0, free.saturating_sub(gap))));
        }
        _ => all.push(space(0, ABOVE.saturating_sub(gap)).grow(1)),
    }
    if !said.is_empty() {
        let notice = paragraph(said, window).key(NOTICE);
        all.push(row(notice.only_as_shown(window.notices())));
    }
    all.extend(long.map(|to| row(paragraph(to, window).key(TO))));
    if let Some(rows) = rows {
        // As the field is at the lower edge, the room of apps that went is above the others.
        all.push(
            Row::new((
                side(),
                space(name.saturating_sub(2 * gap), 0),
                rows.grow(1),
                side(),
            ))
            .grow(0),
        );
        all.push(space(0, UNDER_ROWS.saturating_sub(2 * gap)));
    }
    let line = Row::new((
        side(),
        mark(Color::rgb(env.theme.seal)),
        who(window),
        line,
        side(),
    ))
    .grow(0);
    all.push(line.key(LABELED).only_as_shown(window.labels()));
    all.push(space(0, BELOW.saturating_sub(gap)));
    takes_commands(Column::new(all).ground(Ground::Sheet), window)
}

/// The labels, and how many lines they take at most in a field that is at least so wide. The text needs a
/// little too.
fn labels(window: &Window, face: &Face, size: Size, field: u32) -> (Vec<Chip>, u32) {
    // A label has 38 beside its text, the field 12 around all, and 7 between two.
    let room = field.saturating_sub(12);
    let (mut lines, mut used) = (1, 0);
    let mut next = |wide: u32| {
        if used > 0 && used + 7 + wide > room {
            (lines, used) = (lines + 1, 0);
        }
        used += wide + if used > 0 { 7 } else { 0 };
    };
    let mut all = Vec::new();
    for label in &face.labels {
        let text = label.text.trim_end_matches(" ×");
        // The end stays. It tells how much of the window goes.
        let (name, end) = text.split_at(text.rfind(", ").unwrap_or(text.len()));
        let most = room.saturating_sub(38).min(LABEL) + 5 * size.gap;
        let text = size.cut(name, end, most);
        next(size.of(&text) + 38);
        let (shows, removes, part) = (window.clone(), window.clone(), label.part);
        all.push(Chip {
            key: LABELS + label.key,
            label: text,
            remove: Some(std::rc::Rc::new(move || removes.remove(part))),
            press: Some(std::rc::Rc::new(move || shows.show())),
        });
    }
    next(60);
    (all, lines)
}

fn slip_size(size: Size) -> Size {
    Size {
        width: SLOT.min(size.width),
        ..size
    }
    .area()
}

/// The questions, and the answer to the picked one, with the slip at its right if there is room for both.
fn talk(window: &Window, face: &Face, size: Size, slip: Option<View>) -> View {
    let gap = size.gap;
    let asked = ASKED.min(size.width / 3);
    let left = size.width.saturating_sub(asked + BETWEEN);
    let beside_slot = left.saturating_sub(BETWEEN + SLOT);
    let has_slot = beside_slot >= 400;
    let wide = if has_slot { beside_slot } else { left };
    let (beside, below) = if has_slot { (slip, None) } else { (None, slip) };
    let rows = face.turns.iter().zip(1..);
    let rows = rows.map(|(turn, at)| (at, turn.question.text.chars().take(200).collect()));
    let its = window.clone();
    let questions = FileTree::new(rows.collect(), window.picked().binding())
        .label("Your questions")
        .context_menu(|menu| menu)
        .quiet()
        .least(asked, 0)
        .grow(0)
        .key(QUESTIONS)
        .on_key(move |key, _, repeat| {
            if key == ESCAPE && !repeat {
                its.leave();
            }
            key == ESCAPE
        });
    let picked = window.picked().get().first().copied().unwrap_or(0);
    let turn = picked.checked_sub(1).map(|at| at as usize);
    let turn = turn.and_then(|at| Some((picked, face.turns.get(at)?)));
    let newest = picked as usize == face.turns.len();
    let holds = turn.is_some_and(|(at, said)| trail::holds(window, at - 1, said));
    let mut said = answer(window, turn, newest);
    if let Some(slip) = below {
        said = Column::new((said, slip)).grow(0);
    }
    let answer = scroll(said, TALK + (picked << 40), window);
    let mut all = vec![
        space(SIDE.saturating_sub(gap), 0),
        questions,
        space(BETWEEN.saturating_sub(2 * gap), 0),
        answer
            .follow_end(!holds)
            .quiet()
            .least(wide.min(ANSWER), 0)
            .grow(0),
        space(0, 0).grow(1),
    ];
    if let Some(slip) = beside {
        // In a low panel it scrolls.
        let slip = scroll(slip, PARTS + 13, window).quiet();
        all.push(slip.least(SLOT, 0).grow(0));
        all.push(space(SIDE.saturating_sub(gap), 0));
    }
    Row::new(all).grow(1)
}

fn answer(window: &Window, turn: Option<(u64, &Said)>, newest: bool) -> View {
    let mut all = Vec::new();
    let mut answers = false;
    if let Some((at, said)) = turn {
        if !said.goes {
            all.push(Text::new("This part no longer goes along.").dim());
        }
        all.extend(trail::steps(window, at - 1, said));
        answers = !said.answer.text.is_empty();
        if answers {
            let text = paragraph(said.answer.text.clone(), window).large();
            all.push(text.label("Kokoro").key(TEXTS + 2 * (at - 1) + 1));
        }
        if said.answer.cut {
            all.push(Text::new("Only the first 256 KiB of this text are shown.").dim());
        }
        all.extend(trail::below(window, at - 1, said));
    }
    let waits = window.waiting();
    if newest && !waits.is_empty() && !(answers && window.answers()) {
        let more = window.long_wait();
        all.push(Text::new(format!("{waits}{more}")).dim().key(PARTS + 5));
    } else if turn.is_none() {
        all.push(Text::new("Type a question about your windows, and press Enter.").dim());
    }
    Column::new(all).grow(0).key(PARTS + 7)
}

/// What a press on a label opens.
fn what_goes(window: &Window, face: &Face, size: Size) -> View {
    let button = |name: &str, key, act: fn(&Window)| {
        let its = window.clone();
        escapes(
            Button::new(name, move || act(&its)).key_in_window(key),
            window,
        )
    };
    let head = Row::new((
        Text::new("What goes along").strong(),
        Text::new("").grow(1),
        button("Read again", AGAIN, Window::again),
        button("Back", SHOW, Window::show),
    ));
    let to = (!face.to.is_empty()).then(|| paragraph(format!("It goes to {}.", face.to), window));
    // The boxes are beside the text if there is room, as the text is long.
    let slot = Size {
        width: SLOT,
        ..size
    };
    let beside = size.width >= 3 * SLOT;
    let boxes = boxes(window, face, if beside { slot } else { size });
    let mut all: Vec<View> = to.into_iter().collect();
    all.extend(goes(window, face));
    let mut parts = Vec::new();
    if beside && !boxes.is_empty() {
        let area = scroll(Column::new(boxes).grow(0), PARTS + 11, window);
        parts.push(space(BETWEEN.saturating_sub(2 * size.gap), 0));
        parts.push(area.least(SLOT, 0).grow(0));
    } else {
        all.extend(boxes);
    }
    parts.insert(
        0,
        scroll(Column::new(all).grow(0), PARTS + 6, window).grow(1),
    );
    Column::new((head.grow(0), Row::new(parts).grow(1))).grow(1)
}
