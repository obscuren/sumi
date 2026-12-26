//! What an app adds to the description of its window. The elements say the rest themselves, and
//! nothing is put together before somebody asks.
use super::*;
use std::cell::RefCell;
use sumi_ui::semantics::{About, Names, Snapshot, Subject, Surface, Whole, quoted};
#[cfg(test)]
mod tests;
/// How many mistakes of an app are logged for one description.
const MISTAKES: usize = 20;

/// What an app said of one element. Most say nothing, so a [`View`] has room for a pointer only.
#[derive(Default)]
pub(crate) struct Said {
    description: String,
    thing: Option<Thing>,
    required: bool,
    busy: bool,
    parts: Option<Box<dyn Fn() -> Vec<Drawn>>>,
    subject: Option<Box<dyn Fn() -> Option<Selected>>>,
    open: Option<Thing>,
}
/// What "this" means in the window now, for [`View::subject`]. `key` is that of the element it is
/// in, as given to [`View::key`]. No other element of the window may have it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Selected {
    /// `total` counts all selected items, also those that are not given. The first 64 are read.
    Items {
        key: Id,
        total: u64,
        items: Vec<Item>,
    },
    /// `total` counts all bytes of the selected text. If `key` is that of a field or a
    /// [`Paragraph`], the revision also counts where in it the selection is, so that the same word
    /// at another place is not taken for this one. Of a text that the app draws itself nobody knows that.
    Text { key: Id, total: u64, text: String },
}
/// For readers of the window, such as a screen reader. None of it changes how an element looks or
/// works. All texts can be read outside of the app: what nobody may know goes in a part that is
/// [`private`](View::private).
impl View {
    fn say(mut self, what: impl FnOnce(&mut Said)) -> Self {
        what(self.said.get_or_insert_default());
        self
    }
    /// Say in one short sentence what the label does not: what this is for, or what it shows. Of
    /// more than 256 bytes the end is cut off. Nothing is said of a [`Password`] but its label and
    /// whether it is [`required`](Self::required), so this is ignored there.
    ///
    /// ```
    /// use kami::prelude::*;
    /// # use kami::semantics::{Surface, text};
    /// # let window = Surface { session: 1, generation: 1, window: 1 };
    /// let mut scene = Scene::new(|_| {
    ///     Button::new("Send", || {}).describe("Sends the invoice to the customer.")
    /// });
    /// scene.update(400, 300, 1)?;
    /// assert_eq!(
    ///     text("Shop", "Order", &scene.describe(window)?).contents,
    ///     "contents:\n  button \"Send\". \"Sends the invoice to the customer.\"\n",
    /// );
    /// # Ok::<(), kami::Error>(())
    /// ```
    pub fn describe(self, text: impl Into<String>) -> Self {
        self.say(|said| said.description = text.into())
    }
    /// Say that this has to be filled in or chosen. It counts for a field, a password, a checkbox,
    /// a choice, a list and a drawing. The others have nothing to fill in, and do not say it.
    ///
    /// ```
    /// use kami::prelude::*;
    /// # use kami::semantics::{Surface, text};
    /// # let window = Surface { session: 1, generation: 1, window: 1 };
    /// let name = State::new(String::new());
    /// let mut scene =
    ///     Scene::new(move |_| TextEditor::new(name.binding()).label("Name").required(true));
    /// scene.update(400, 300, 1)?;
    /// assert_eq!(
    ///     text("Shop", "Order", &scene.describe(window)?).contents,
    ///     "contents:\n  field \"Name\", required, empty\n",
    /// );
    /// # Ok::<(), kami::Error>(())
    /// ```
    pub fn required(self, yes: bool) -> Self {
        self.say(|said| said.required = yes)
    }
    /// Say that this is still being loaded or worked on, so that it may be incomplete. It is
    /// ignored on a [`Password`].
    ///
    /// ```
    /// use kami::prelude::*;
    /// # use kami::semantics::{Surface, text};
    /// # let window = Surface { session: 1, generation: 1, window: 1 };
    /// let mut scene = Scene::new(|_| Progress::new(40).label("Printing").busy(true));
    /// scene.update(400, 300, 1)?;
    /// assert_eq!(
    ///     text("Shop", "Order", &scene.describe(window)?).contents,
    ///     "contents:\n  progress \"Printing\": \"40%\", busy\n",
    /// );
    /// # Ok::<(), kami::Error>(())
    /// ```
    pub fn busy(self, yes: bool) -> Self {
        self.say(|said| said.busy = yes)
    }
    /// Keep this and everything in it to the app. On the root view this holds for the whole window.
    ///
    /// A reader learns that there is a private part, exactly what it is, such as a list, a checkbox
    /// or a dialog, in which element and between which others it stands, and how many of them there
    /// are. It is not told a label or any content, where on the screen the part is, that it has the
    /// focus or that something in it changed.
    ///
    /// But the window works as ever, and some signs of that can be seen in what is around it:
    ///
    /// - A [`Scroll`] around it moves to show what has the focus in it, and tells how far it is
    ///   scrolled and how much there is. If that says too much, make the outermost `Scroll` around
    ///   it private.
    /// - If no element that is told has the focus any more, it is probably in a private part.
    /// - What is around it moves if it gets larger.
    /// - A label, a description or a title elsewhere that repeats what is in it is read as any
    ///   other, and so is a state that an element outside shares with it.
    ///
    /// A [`Password`] keeps its content to the app without this.
    ///
    /// ```
    /// use kami::prelude::*;
    /// # use kami::semantics::{Surface, text};
    /// # let window = Surface { session: 1, generation: 1, window: 1 };
    /// let mut scene = Scene::new(|_| {
    ///     Column::new((
    ///         Text::new("Order 1042"),
    ///         Row::new((Text::new("Our margin"), Text::new("41 percent"))).private(),
    ///     ))
    /// });
    /// scene.update(400, 300, 1)?;
    /// assert_eq!(
    ///     text("Shop", "Order", &scene.describe(window)?).contents,
    ///     "contents:\n  text \"Order 1042\"\n  (private part)\n",
    /// );
    /// # Ok::<(), kami::Error>(())
    /// ```
    pub fn private(mut self) -> Self {
        self.private = true;
        self
    }
    /// Say what this stands for, such as an order or a customer. The kind is a word of the app's
    /// own of at most 32 bytes: small letters, digits, `.`, `_` and `-`. With any other kind the
    /// whole thing is left out. It is ignored on a [`Password`].
    ///
    /// ```
    /// use kami::{Thing, prelude::*};
    /// # use kami::semantics::{Surface, text};
    /// # let window = Surface { session: 1, generation: 1, window: 1 };
    /// let order = Thing {
    ///     kind: "order".into(),
    ///     name: "1042".into(),
    ///     ..Thing::default()
    /// };
    /// let mut scene = Scene::new(move |_| Text::new("North Paper").thing(order.clone()));
    /// scene.update(400, 300, 1)?;
    /// assert_eq!(
    ///     text("Shop", "Order", &scene.describe(window)?).contents,
    ///     "contents:\n  text \"North Paper\", \"order\" \"1042\"\n",
    /// );
    /// # Ok::<(), kami::Error>(())
    /// ```
    pub fn thing(self, t: Thing) -> Self {
        self.say(|said| said.thing = Some(t))
    }
    /// Say what a [`Drawing`] shows, as nobody else can know. `parts` is called when somebody
    /// asks, so let it read the same state as what paints. The other elements know what they show
    /// and never call it.
    ///
    /// The first 256 parts are given, so that a drawing leaves room for the rest of the window. Of
    /// a chart with many points, give a summary: the highest, the lowest, the sum of each month.
    ///
    /// ```
    /// use kami::{Drawn, prelude::*};
    /// # use kami::semantics::{Surface, text};
    /// # let window = Surface { session: 1, generation: 1, window: 1 };
    /// let sold = State::new(vec![120, 80]);
    /// let mut scene = Scene::new(move |_| {
    ///     let sold = sold.clone();
    ///     Drawing::new("Sold in each week", |_, _| { /* a bar for each week */ }).shows(move || {
    ///         let week = |(n, sum): (u64, u32)| Drawn {
    ///             key: n,
    ///             label: format!("Week {n}"),
    ///             value: Some(format!("€ {sum}")),
    ///             ..Drawn::default()
    ///         };
    ///         (1..).zip(sold.get()).map(week).collect()
    ///     })
    /// });
    /// scene.update(400, 300, 1)?;
    /// assert_eq!(
    ///     text("Shop", "Sales", &scene.describe(window)?).contents,
    ///     "contents:\n  drawing \"Sold in each week\"\n    \
    ///      item \"Week 1\": \"€ 120\"\n    item \"Week 2\": \"€ 80\"\n",
    /// );
    /// # Ok::<(), kami::Error>(())
    /// ```
    pub fn shows(self, parts: impl Fn() -> Vec<Drawn> + 'static) -> Self {
        self.say(|said| said.parts = Some(Box::new(parts)))
    }
    /// Say what the person means by "this", such as the orders behind the selected rows. It goes on
    /// the root view, and is ignored on any other. `now` is called when somebody asks.
    ///
    /// Without this, or if it gives `None`, it is the selected rows of a list or a table, or the
    /// selected text of the field that last had the focus: of the two the one that had the focus
    /// later, or if nothing is selected in that, the other one. So who types in a field for searching
    /// keeps the selected rows, and pressing a button changes nothing of that. A [`Paragraph`] in
    /// which something is selected counts as a field here. Of both the selected text is told also
    /// where it is out of view, as the person marked it.
    ///
    /// If nothing is selected in the list or table that last had the focus, or none had it, the
    /// only one that has something selected takes its place, as on a page that a person comes back
    /// to. If several have, there is none. This is only about lists that were shown in a picture
    /// since they are in the window, wherever they are scrolled to now, as nobody means what they
    /// never saw. One that moves into another container has to be shown again. So a test
    /// [`paint`](Scene::paint)s first. A text that is selected where the person was goes before such
    /// a list.
    ///
    /// What is selected in a [`private`](Self::private) part or a [`Password`] is never told: if
    /// `now` names an element there, or one that is not in the window, nothing counts as selected.
    ///
    /// ```
    /// use kami::{Item, Selected, Thing, prelude::*};
    /// # use kami::semantics::{Surface, text};
    /// # let window = Surface { session: 1, generation: 1, window: 1 };
    /// let picked = State::new(vec![7]);
    /// let mut scene = Scene::new(move |_| {
    ///     let rows = vec![(7, "North Paper".into()), (8, "Ink & Co".into())];
    ///     let now = picked.clone();
    ///     FileTree::new(rows, picked.binding()).key(1).subject(move || {
    ///         let order = |row: u64| Item {
    ///             key: row,
    ///             thing: Some(Thing {
    ///                 kind: "order".into(),
    ///                 name: format!("{}", 1035 + row),
    ///                 ..Thing::default()
    ///             }),
    ///             ..Item::default()
    ///         };
    ///         let items: Vec<_> = now.get().into_iter().map(order).collect();
    ///         let total = items.len() as u64;
    ///         Some(Selected::Items { key: 1, total, items })
    ///     })
    /// });
    /// scene.update(400, 300, 1)?;
    /// assert_eq!(
    ///     text("Shop", "Orders", &scene.describe(window)?).head,
    ///     "window \"Orders\" of app \"Shop\"\nselected: 1 of 2\n  \"order\" \"1042\"\n\
    ///      commands: none\n",
    /// );
    /// # Ok::<(), kami::Error>(())
    /// ```
    pub fn subject(self, now: impl Fn() -> Option<Selected> + 'static) -> Self {
        self.say(|said| said.subject = Some(Box::new(now)))
    }
    /// Say which document or folder is open. It goes on the root view, and is ignored on any other.
    /// For the kind the same holds as in [`thing`](Self::thing).
    ///
    /// ```
    /// use kami::{Thing, prelude::*};
    /// # use kami::semantics::{Surface, text};
    /// # let window = Surface { session: 1, generation: 1, window: 1 };
    /// let mut scene = Scene::new(|_| {
    ///     Text::new("3 orders").open_thing(Thing {
    ///         kind: "folder".into(),
    ///         name: "Orders 2026".into(),
    ///         ..Thing::default()
    ///     })
    /// });
    /// scene.update(400, 300, 1)?;
    /// assert_eq!(
    ///     text("Shop", "Orders", &scene.describe(window)?).head,
    ///     "window \"Orders\" of app \"Shop\"\nopen: \"folder\" \"Orders 2026\"\n\
    ///      selected: nothing\ncommands: none\n",
    /// );
    /// # Ok::<(), kami::Error>(())
    /// ```
    pub fn open_thing(self, t: Thing) -> Self {
        self.say(|said| said.open = Some(t))
    }
    /// All that the app says of this element. It is not asked for a private part.
    fn about(&self) -> About {
        let mut about = About {
            read_only: self.readonly,
            ..About::default()
        };
        if let Some(said) = &self.said {
            about.description = said.description.clone();
            about.thing = said.thing.clone();
            about.required = said.required;
            about.busy = said.busy;
            if self.kind == Kind::Canvas
                && let Some(parts) = &said.parts
            {
                about.parts = parts()
            }
        }
        about
    }
}
impl Scene {
    /// What the window says of itself now, also before it was painted. An app that uses the
    /// elements of Kami need not do anything for it. See [`View::describe`] for an example.
    /// Before the first [`update`](Self::update) has given the window a size, and after it was
    /// closed, the answer is [`Error::NoWindow`].
    ///
    /// What is out of sight comes last and without its texts, of which only the length is told.
    /// That goes by element, but a field and a [`Text`] of more than 256 bytes give only the letters
    /// that are in view, and a [`Paragraph`] the lines, and tell how many bytes there are besides
    /// them. If a part of the text is missing before these, or letters at a side in a line of a
    /// paragraph, a sign, `…`, stands in its place. It is not counted. For what is missing after
    /// them there is only the number. The whole text still counts for the revision. An open menu
    /// that lies over the window is not described.
    ///
    /// The numbers of the elements in it are not those of [`id`](Self::id), which would tell how
    /// much is in a private part. The subject names its element by such a number too.
    ///
    /// The revision goes up if the content differs from the last description: texts, states,
    /// things, rows, the order of elements, of the parts of a drawing and of the items that
    /// [`View::subject`] gives, what is open or selected and where in a text that is, or the
    /// commands. It stays the same for scrolling, other sizes and the order of rows. A focus move
    /// raises it only if something else is selected then, see [`View::subject`]. Nothing in a
    /// password field raises it. Nothing in a private part raises it, only that such a part comes,
    /// goes or moves among the others, and one exception: if a private part gains or loses an
    /// element with the key that `subject` names, that key names nothing any more, or does again.
    ///
    /// For all of these there is one more exception: the first time that a list with a selection
    /// is shown in a picture. It can become what is selected then, or be one too many, see
    /// [`View::subject`]. After that it stays so.
    ///
    /// A [`Thing`] with a kind or a media type that cannot be is left out, and so is a subject
    /// whose key is not that of one element. The app's error output then says which.
    pub fn describe(&mut self, surface: Surface) -> Result<Snapshot> {
        let (w, h, scale) = self.size;
        if self.closed || w == 0 {
            return Err(Error::NoWindow);
        }
        // This may do the work of the next update, which still has to say that there is something
        // to paint.
        self.redraw = self.update(w, h, scale)?;
        let wrong = RefCell::new(BTreeSet::new());
        let mut names = std::mem::take(&mut self.names);
        let about = |id| {
            let Some(view) = self.controls.views.get(&id) else {
                return About::default();
            };
            let about = view.about();
            // Of a password field only that it is required counts.
            if view.kind != Kind::Secret {
                let parts = about.parts.iter().map(|part| &part.thing);
                for thing in parts.chain([&about.thing]).flatten() {
                    note_wrong(thing, || view.called(), &wrong)
                }
                for column in self.tree.wrong_amounts(id) {
                    let (name, of) = (quoted(column), view.called());
                    let why =
                        "it has more than 6 digits, or its unit is no word of up to 8 letters";
                    wrong.borrow_mut().insert(format!(
                        "the amount of column {name} in {of} is left out: {why}"
                    ));
                }
            }
            about
        };
        let whole = |names: &Names| Whole {
            #[cfg(any(test, target_os = "sumi"))]
            over: self.strip_told(),
            ..self.whole(names, &wrong)
        };
        let described = self.tree.describe(&mut names, surface, about, whole);
        self.names = names;
        if let Err(e) = &described {
            // Whatever the elements are, it was made to fit.
            let why = match e {
                semantics::Error::TooLarge => "the numbers for elements are used up",
                _ => "it was asked for with a wrong surface",
            };
            wrong
                .borrow_mut()
                .insert(format!("the window is not described: {why}"));
        }
        self.log(wrong.into_inner());
        described.map_err(|_| sumi_ui::Error::Invalid.into())
    }
    /// What the root view and the commands say. If the root view is private, nobody asks them.
    fn whole(&self, names: &Names, wrong: &RefCell<BTreeSet<String>>) -> Whole {
        // The tree has a column of its own around it, which has the smallest number.
        let root = self.controls.paths.first_key_value();
        let Some(root) = root.and_then(|(_, id)| self.controls.views.get(id)) else {
            return Whole::default();
        };
        if root.private {
            return Whole::default();
        }
        let said = root.said.as_deref();
        let open = said.and_then(|said| said.open.clone());
        if let Some(thing) = &open {
            note_wrong(thing, || "what is open".into(), wrong)
        }
        let given = said.and_then(|said| said.subject.as_ref()?());
        let (subject, element) = match given {
            Some(selected) => {
                let element = self.told(names, selected.key(), wrong);
                let number = element.and_then(|id| names.number(id));
                let subject = number.map_or(Subject::Nothing, |n| selected.into_subject(n));
                (Some(subject), element)
            }
            None => (None, self.tree.selected_in(names)),
        };
        if let Some(Subject::Items { items, .. }) = &subject {
            // No more of them are given.
            for thing in items.iter().take(64).filter_map(|item| item.thing.as_ref()) {
                note_wrong(thing, || "what is selected".into(), wrong)
            }
        }
        Whole {
            open,
            subject,
            commands: self.notes(names, element),
            over: None,
        }
    }
    /// The element with this key, if there is one of it and it may be told.
    fn told(&self, names: &Names, key: Id, wrong: &RefCell<BTreeSet<String>>) -> Option<Id> {
        let views = self.controls.views.iter();
        let mut all = views.filter(|(_, v)| v.key == Some(key)).map(|(id, _)| *id);
        if let (Some(id), None) = (all.next(), all.next())
            && self.tree.tells(names, id)
        {
            return Some(id);
        }
        // One text for every reason, as the reason may be in a private part.
        wrong.borrow_mut().insert(format!(
            "what is selected is left out: the key {key} is not that of one element that may be told"
        ));
        None
    }
    /// For whoever makes the app. It names nothing that is private, and says a thing once for as
    /// long as it is wrong. What is too much for one time follows with the next descriptions.
    fn log(&mut self, wrong: BTreeSet<String>) {
        use std::io::Write;
        self.mistakes.retain(|text| wrong.contains(text));
        let new = wrong.difference(&self.mistakes).take(MISTAKES);
        let new: Vec<_> = new.cloned().collect();
        for text in new.iter().filter(|_| !cfg!(test)) {
            // Without somewhere to write to there is nobody to tell.
            let _ = writeln!(std::io::stderr(), "kami: {text}");
        }
        // The tests read them here.
        #[cfg(test)]
        self.logged.extend(new.iter().cloned());
        self.mistakes.extend(new)
    }
}
impl View {
    /// For the log.
    fn called(&self) -> String {
        match self.key {
            Some(key) => format!("{} with key {key}", quoted(&self.label)),
            None => quoted(&self.label).to_string(),
        }
    }
}
impl Selected {
    fn key(&self) -> Id {
        match self {
            Self::Items { key, .. } | Self::Text { key, .. } => *key,
        }
    }
    /// `node` is the number of the element in the description.
    fn into_subject(self, node: u64) -> Subject {
        match self {
            Self::Items {
                total: 0, items, ..
            } if items.is_empty() => Subject::Nothing,
            Self::Text { total: 0, text, .. } if text.is_empty() => Subject::Nothing,
            Self::Items { total, items, .. } => Subject::Items { node, total, items },
            Self::Text { total, text, .. } => Subject::Text { node, text, total },
        }
    }
}
/// Note what is wrong with a thing. The format itself is asked, so that it has the only word.
fn note_wrong(t: &Thing, of: impl Fn() -> String, wrong: &RefCell<BTreeSet<String>>) {
    let surface = Surface {
        session: 1,
        generation: 1,
        window: 1,
    };
    let mut probe = Snapshot::new(surface, 1);
    // A long name is no mistake. Its end is cut off.
    probe.open = Some(Thing {
        name: String::new(),
        ..t.clone()
    });
    probe.fit();
    let (kind, media) = (quoted(&t.kind), quoted(&t.media));
    let what = match &probe.open {
        None => format!("the thing of {} is left out: {kind} is no kind", of()),
        Some(fits) if fits.media != t.media => {
            format!(
                "the thing of {} is told without {media}, which is no media type",
                of()
            )
        }
        Some(_) => return,
    };
    wrong.borrow_mut().insert(what);
}
