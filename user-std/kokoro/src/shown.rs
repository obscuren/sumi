//! What goes along with the next question: which windows and how much of them, to which model, and
//! what the person is told of it.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::result::Result as StdResult;

use kami::semantics::{Item, Snapshot, Subject};
use kami::{ReadError, WindowRow};
use sumi_ai::{Context, Model, Place, Seen};
use sumi_proto::window::desktop::WINDOWS;

use crate::steps::rules_as_shown;
use crate::text::name;

const WINDOW_CHANGED: &str = "The window has changed.";
const SELECTION_CHANGED: &str = "The selection has changed.";
const OTHERS_CHANGED: &str = "The other windows have changed.";
/// For a model with tools, which gets no window with the question.
const NAMES_CHANGED: &str = "The windows have changed.";

/// Tells a window from every other: its generation and its number.
pub type Identity = (u64, u64);

pub(crate) fn identity(row: &WindowRow) -> Identity {
    (row.generation, row.window)
}

/// How much of a window that is not in front goes along.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goes {
    /// It was added in full. If it cannot be read, or if there is no room for it, only its name
    /// goes, and its label says so.
    Whole,
    /// Only its name.
    Name,
    /// The person took it away: not even its name.
    Nothing,
}

/// What one of the labels stands for. Two looks give the same window the same one.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// A window that goes in full.
    Window(Identity),
    /// The names of all others.
    Names,
}

/// What the person changed about what goes along. It holds as long as the same window is in front.
#[derive(Clone, Default)]
pub(crate) struct Choice {
    front: Option<Identity>,
    /// Nothing of these goes, not even the names.
    out: BTreeSet<Identity>,
    /// These go in full too.
    whole: BTreeSet<Identity>,
    no_names: bool,
}

impl Choice {
    pub fn remove(&mut self, part: Part) {
        match part {
            Part::Window(window) => {
                self.whole.remove(&window);
                self.out.insert(window);
            }
            Part::Names => self.no_names = true,
        }
    }

    pub fn add(&mut self, window: Identity) {
        self.out.remove(&window);
        self.whole.insert(window);
    }

    /// The window is one of the names again.
    pub fn only_name(&mut self, window: Identity) {
        self.out.remove(&window);
        self.whole.remove(&window);
    }

    /// How much goes of a window that is not in front.
    fn of(&self, window: Identity) -> Goes {
        if self.whole.contains(&window) {
            Goes::Whole
        } else if self.no_names || self.out.contains(&window) {
            Goes::Nothing
        } else {
            Goes::Name
        }
    }

    fn turn_to(&mut self, front: Option<Identity>) {
        if self.front != front {
            *self = Choice {
                front,
                ..Choice::default()
            };
        }
    }
}

/// The windows as they were at one look.
#[derive(Clone, Default)]
pub(crate) struct Windows {
    /// The one in front first.
    rows: Vec<WindowRow>,
    /// Why there is no list.
    pub no_list: Option<ReadError>,
    inside: BTreeMap<Identity, StdResult<Rc<Snapshot>, ReadError>>,
    pub choice: Choice,
}

impl Windows {
    pub fn new(choice: Choice) -> Windows {
        Windows {
            choice,
            ..Windows::default()
        }
    }

    /// The same with another choice. What was not read for it cannot be told.
    fn chosen(&self, choice: &Choice) -> Windows {
        let mut windows = Windows {
            choice: choice.clone(),
            ..self.clone()
        };
        windows.choice.turn_to(windows.front().map(identity));
        windows
    }

    pub fn list(&mut self, rows: StdResult<Vec<WindowRow>, ReadError>) {
        match rows {
            Ok(rows) => {
                self.rows = rows;
                // A list has no more. Of more, not all would go along, and the labels would not say
                // so.
                self.rows.truncate(WINDOWS);
                self.choice.turn_to(self.front().map(identity));
            }
            Err(why) => self.no_list = Some(why),
        }
    }

    /// What is in a window. One that is closed by now is as one that was not in the list.
    pub fn read(&mut self, window: Identity, inside: StdResult<Snapshot, ReadError>) {
        if matches!(inside, Err(ReadError::Gone)) {
            self.rows.retain(|row| identity(row) != window);
            self.choice.turn_to(self.front().map(identity));
            return;
        }
        // The labels and the text must be about the same, also if it makes no sense.
        let inside = inside.and_then(|s| s.check().map(|()| Rc::new(s)).or(Err(ReadError::Bad)));
        self.inside.insert(window, inside);
    }

    /// The window that has to be read next.
    pub fn next(&self) -> Option<&WindowRow> {
        let unread = |row: &&WindowRow| row.describes && !self.inside.contains_key(&identity(row));
        self.full().find(unread)
    }

    /// Whether one of those that go in full could not be read for now.
    pub fn has_unread_now(&self) -> bool {
        let mut full = self.full();
        full.any(|row| matches!(self.inside(row), Err(ReadError::NotNow)))
    }

    pub fn find(&self, window: u64) -> Option<Identity> {
        let row = self.rows.iter().find(|row| row.window == window);
        row.map(identity)
    }

    pub fn row(&self, window: Identity) -> Option<&WindowRow> {
        self.rows.iter().find(|row| identity(row) == window)
    }

    /// The window that the person had before Kokoro.
    fn front(&self) -> Option<&WindowRow> {
        self.rows.iter().find(|row| row.here && !row.minimized)
    }

    pub fn is_front(&self, window: Identity) -> bool {
        self.front().is_some_and(|row| identity(row) == window)
    }

    /// All but the one in front.
    pub fn others(&self) -> impl Iterator<Item = (&WindowRow, Goes)> {
        let others = self.rows.iter().filter(|row| !self.is_front(identity(row)));
        others.map(|row| (row, self.choice.of(identity(row))))
    }

    /// The windows that go with what is in them, the one in front first.
    fn full(&self) -> impl Iterator<Item = &WindowRow> {
        let is_out = |row: &&WindowRow| self.choice.out.contains(&identity(row));
        let front = self.front().filter(|row| !is_out(row));
        front.into_iter().chain(self.that_go(Goes::Whole))
    }

    /// The windows of which only the names go.
    fn names(&self) -> impl Iterator<Item = &WindowRow> {
        self.that_go(Goes::Name)
    }

    /// The windows whose names a model with tools can ask for, also the one in front. None of them is read
    /// for that.
    pub fn nameable(&self) -> impl Iterator<Item = &WindowRow> {
        let is_out = |row: &&WindowRow| self.choice.out.contains(&identity(row));
        let rows = self.rows.iter().filter(move |row| !is_out(row));
        rows.filter(|_| !self.choice.no_names)
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    fn that_go(&self, how: Goes) -> impl Iterator<Item = &WindowRow> {
        let others = self.others().filter(move |(_, goes)| *goes == how);
        others.map(|(row, _)| row)
    }

    fn inside(&self, row: &WindowRow) -> StdResult<&Snapshot, ReadError> {
        match self.inside.get(&identity(row)) {
            Some(Ok(inside)) => Ok(inside),
            Some(Err(why)) => Err(*why),
            None => Err(ReadError::NotDescribed),
        }
    }
}

fn same_selection(old: &Snapshot, new: &Snapshot) -> bool {
    use Subject::{Items, Text};
    old.open == new.open
        && match (&old.subject, &new.subject) {
            (
                Items { node, total, items },
                Items {
                    node: new_node,
                    total: new_total,
                    items: new_items,
                },
            ) => (node, total) == (new_node, new_total) && same_items(items, new_items, *total),
            (
                Text { node, text, total },
                Text {
                    node: new_node,
                    text: new_text,
                    total: new_total,
                },
            ) => (node, text, total) == (new_node, new_text, new_total),
            (Subject::Nothing, Subject::Nothing) => true,
            _ => false,
        }
}

/// Whether these are the same things, `total` in all on both sides.
fn same_items(old: &[Item], new: &[Item], total: u64) -> bool {
    let keys = |items: &[Item]| -> Vec<_> { items.iter().map(|item| item.key).collect() };
    let (mut old, mut new) = (keys(old), keys(new));
    if [old.len(), new.len()]
        .iter()
        .all(|given| *given as u64 == total)
    {
        // All are there, so sorting the table changes nothing.
        old.sort_unstable();
        new.sort_unstable();
        return old == new;
    }
    // As many are given as there is room for. If a price gets longer, there may be room for one less.
    let given = old.len().min(new.len());
    (given > 0 || old == new) && old[..given] == new[..given]
}

/// See [`Shown::tools`].
pub(crate) struct ForTools {
    pub names: String,
    pub rules: Rc<str>,
}

/// What the person sees, and what goes. The two are made here together and never apart.
pub(crate) struct Shown {
    pub windows: Windows,
    /// The model to be asked, or why there is none.
    pub model: StdResult<Model, String>,
    pub context: Context,
    /// For a model with tools: the names that it can ask for, one on each line, and its rules. Nothing goes
    /// along with the question then.
    pub tools: Option<ForTools>,
    pub labels: Vec<String>,
    /// What each label stands for.
    pub parts: Vec<Part>,
    /// What the person has to know about it.
    pub remarks: Vec<String>,
    /// The model and its place.
    pub to: String,
}

impl Shown {
    /// `asks_with`: the model for whose tools this is, if it has some. It is not always `model`, as that can
    /// be gone for now.
    pub fn new(
        windows: Windows,
        model: StdResult<Model, String>,
        asks_with: Option<&Model>,
    ) -> Shown {
        let to = model.as_ref().map_or(String::new(), |model| {
            format!("{} on {}", name(&model.name), place(&model.place))
        });
        let mut shown = Shown {
            windows,
            model,
            context: Context::default(),
            tools: asks_with.map(|model| ForTools {
                names: String::new(),
                rules: rules_as_shown(model).into(),
            }),
            labels: Vec::new(),
            parts: Vec::new(),
            remarks: Vec::new(),
            to,
        };
        shown.tell();
        shown
    }

    pub fn part(&self, label: usize) -> Option<Part> {
        self.parts.get(label).copied()
    }

    /// Changes what goes along to what can be told without another look.
    pub fn choose(&mut self, change: impl FnOnce(&mut Choice)) {
        change(&mut self.windows.choice);
        self.tell();
    }

    /// The [`changes`](Shown::changes) without those that the person made by adding a window.
    pub fn changes_beside_choice(&self, now: &Windows) -> Vec<&'static str> {
        self.changes(&now.chosen(&self.windows.choice))
    }

    /// What is not as it is shown, as sentences. Only what a person means by a window, its selection
    /// and the other windows counts, and only where it goes along. Everything else, such as a clock,
    /// can differ.
    ///
    /// Where only the name of a window goes, it counts that it is there, and not what its title is
    /// now: a terminal can have a progress in it, which changes all the time. The name that is shown
    /// goes.
    pub fn changes(&self, now: &Windows) -> Vec<&'static str> {
        let old = &self.windows;
        if self.tools.is_some() {
            let names = |windows: &Windows| -> BTreeSet<_> {
                let names = windows.nameable();
                names.map(|row| (identity(row), row.app.clone())).collect()
            };
            return match names(old) == names(now) {
                true => Vec::new(),
                false => vec![NAMES_CHANGED],
            };
        }
        let no_room = self.context.no_room();
        let no_room: BTreeSet<_> = old
            .full()
            .enumerate()
            .filter(|(place, _)| no_room.contains(place))
            .map(|(_, row)| identity(row))
            .collect();
        // Whether what is in it goes, and not only its name.
        let goes_whole = |windows: &Windows, row: &WindowRow| {
            windows.inside(row).is_ok() && !no_room.contains(&identity(row))
        };
        // A window that gives nothing to read has no generation, so the app has to tell it from
        // another one that got its number.
        let told = |windows: &Windows, row: &WindowRow| {
            let title = goes_whole(windows, row).then(|| row.title.clone());
            (identity(row), row.app.clone(), title)
        };
        let both = || {
            old.full().filter_map(|row| {
                let same = now.full().find(|n| identity(n) == identity(row))?;
                Some((row, same))
            })
        };
        let readable = |(row, same): (&WindowRow, &WindowRow)| {
            old.inside(row).is_ok() == now.inside(same).is_ok()
        };
        // If its label was taken away, another one in front brings a label back, so that is seen here.
        let front = |windows: &Windows| {
            let is_front = |row: &&WindowRow| windows.is_front(identity(row));
            windows.full().find(is_front).map(|row| told(windows, row))
        };
        if front(old) != front(now) || !both().all(readable) {
            // Another window in front changes the others too. One sentence is enough for that.
            return vec![WINDOW_CHANGED];
        }
        let selected = |(row, same): (&WindowRow, &WindowRow)| {
            let (Ok(was), Ok(is)) = (old.inside(row), now.inside(same)) else {
                return true;
            };
            !goes_whole(old, row) || same_selection(was, is)
        };
        // As sets: the order of the windows behind is not what anybody means.
        let whole = |windows: &Windows| -> BTreeSet<_> {
            windows.full().map(|row| told(windows, row)).collect()
        };
        let names = |windows: &Windows| -> BTreeSet<_> {
            let names = windows.names();
            names.map(|row| (identity(row), row.app.clone())).collect()
        };
        let mut changes = Vec::new();
        if !both().all(selected) {
            changes.push(SELECTION_CHANGED);
        }
        if whole(old) != whole(now) || names(old) != names(now) {
            changes.push(OTHERS_CHANGED);
        }
        changes
    }

    fn tell(&mut self) {
        if self.tools.is_some() {
            return self.tell_names();
        }
        let windows = &self.windows;
        let full: Vec<_> = windows.full().collect();
        let names: Vec<_> = windows.names().collect();
        let seen = |row: &&WindowRow, what| (row.app.clone(), row.title.clone(), what);
        let all = full.iter().map(|row| seen(row, windows.inside(row).ok()));
        let all: Vec<_> = all.chain(names.iter().map(|row| seen(row, None))).collect();
        let all: Vec<_> = all
            .iter()
            .map(|(app, title, what)| Seen {
                app,
                title,
                what: *what,
            })
            .collect();
        let context = Context::of(&all);

        let mut labels = Vec::new();
        let mut parts = Vec::new();
        let mut remarks = Vec::new();
        if let Some(why) = windows.no_list {
            remarks.push(no_list(why));
        }
        for (place, row) in full.iter().enumerate() {
            let what = match windows.inside(row) {
                Ok(_) if context.no_room().contains(&place) => {
                    let name = both_names(row);
                    remarks.push(format!(
                        "There is no room for all of {name}. Only its name goes along."
                    ));
                    "only its name".into()
                }
                Ok(inside) => selected(&inside.subject),
                Err(why) => {
                    remarks.push(not_read(row, why));
                    "only its name".into()
                }
            };
            labels.push(format!("{}, {what} ×", both_names(row)));
            parts.push(Part::Window(identity(row)));
        }
        if let Some(label) = names_label(names.len()) {
            labels.push(label);
            parts.push(Part::Names);
        }
        remarks.extend(self.model.as_ref().err().cloned());
        (self.context, self.labels) = (context, labels);
        (self.parts, self.remarks) = (parts, remarks);
    }

    /// The same for a model with tools: no window goes, and one label is for all names.
    fn tell_names(&mut self) {
        let names: Vec<_> = self.windows.nameable().map(both_names).collect();
        let label = names_label(names.len());
        self.parts = label.iter().map(|_| Part::Names).collect();
        self.labels = label.into_iter().collect();
        let no_list = self.windows.no_list.map(no_list);
        let no_model = self.model.as_ref().err().cloned();
        self.remarks = no_list.into_iter().chain(no_model).collect();
        if let Some(tools) = &mut self.tools {
            tools.names = names.join("\n");
        }
    }
}

/// The label for so many names.
fn names_label(many: usize) -> Option<String> {
    let s = if many == 1 { "" } else { "s" };
    (many > 0).then(|| format!("{many} window name{s} ×"))
}

/// The place of a model as a person reads it.
pub(crate) fn place(place: &Place) -> String {
    name(&place.to_string())
}

fn selected(subject: &Subject) -> String {
    match subject {
        Subject::Nothing | Subject::Items { total: 0, .. } => "nothing selected".into(),
        Subject::Items { total, .. } => format!("{total} selected"),
        Subject::Text { .. } => "text selected".into(),
    }
}

/// The app and the window. An app can leave each of them empty. Many a title begins with the app and a dash,
/// and then it has both.
pub(crate) fn both_names(row: &WindowRow) -> String {
    let (app, title) = (name(&row.app), name(&row.title));
    match (app.trim(), title.trim()) {
        ("", "") => "A window without a name".into(),
        (app, "") => app.into(),
        ("", title) => title.into(),
        (app, title) if has_app(title, app) => title.into(),
        (app, title) => format!("{app} – {title}"),
    }
}

fn has_app(title: &str, app: &str) -> bool {
    let rest = title.strip_prefix(app).unwrap_or_default();
    [" — ", " – ", " - "]
        .iter()
        .any(|dash| rest.starts_with(dash))
}

/// Why there is no list of the windows.
pub(crate) fn no_list(why: ReadError) -> String {
    match why {
        ReadError::Denied => "Kokoro may not see windows.",
        ReadError::NotNow => "Kokoro cannot look at the windows now.",
        ReadError::Busy => "The windows are being looked at already. Try again in a moment.",
        ReadError::Gone | ReadError::NotDescribed | ReadError::NoAnswer | ReadError::Bad => {
            "The desktop did not say which windows are open."
        }
    }
    .into()
}

/// Why nothing is known of what is in a window.
pub(crate) fn not_read(row: &WindowRow, why: ReadError) -> String {
    let app = match name(&row.app) {
        app if app.trim().is_empty() => both_names(row),
        app => app,
    };
    match why {
        ReadError::Denied => "Kokoro may not see windows.".into(),
        ReadError::Gone => format!("{} is closed.", both_names(row)),
        ReadError::NotDescribed => format!("Kokoro cannot see inside {app}."),
        ReadError::NoAnswer => format!("{app} did not answer."),
        ReadError::Bad => format!("What {app} said about its window makes no sense."),
        ReadError::NotNow => format!(
            // It is out of view, or `windowd` was too slow.
            "Kokoro cannot see {} now, so only its name goes along. Choose Read again to try once \
             more.",
            both_names(row)
        ),
        ReadError::Busy => format!(
            "{} could not be read, as too much was being read just then. Try again in a moment.",
            both_names(row)
        ),
    }
}
