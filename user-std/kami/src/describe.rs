//! What an app adds to the description of its window. The elements say the rest themselves, and
//! nothing is put together before somebody asks.
use super::*;
use sumi_ui::semantics::{About, Snapshot, Surface};

/// What an app said of one element. Most say nothing, so a [`View`] has room for a pointer only.
#[derive(Default)]
pub(crate) struct Said {
    description: String,
    thing: Option<Thing>,
    required: bool,
    busy: bool,
    parts: Option<Box<dyn Fn() -> Vec<Drawn>>>,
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
    /// Keep this and everything in it to the app. A reader learns that there is a private part and
    /// whether that is a list, a drawing or another element, and nothing else: no label, no
    /// content, not where it is, not whether it has the focus and not that it changed. On the root
    /// view this holds for the whole window.
    ///
    /// The window works as ever, so what is around it moves if it gets larger. A label, a
    /// description or a title elsewhere that repeats what is in it is read as any other. A
    /// [`Password`] keeps its content to the app without this.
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
    /// All that the app says of this element. It is not asked for a private part.
    fn about(&self) -> About {
        let mut about = About {
            read_only: self.readonly,
            tab: self.tab.map(|_| self.checked),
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
    /// That goes by element: a field of which only a part is in view gives all of its text. An
    /// open menu that lies over the window is not described.
    ///
    /// The numbers of the elements in it are not those of [`id`](Self::id), which would tell how
    /// much is in a private part.
    pub fn describe(&mut self, surface: Surface) -> Result<Snapshot> {
        let (w, h, scale) = self.size;
        if self.closed || w == 0 {
            return Err(Error::NoWindow);
        }
        // This may do the work of the next update, which still has to say that there is something
        // to paint.
        self.redraw = self.update(w, h, scale)?;
        let views = &self.controls.views;
        let about = |id| views.get(&id).map_or_else(About::default, View::about);
        let described = self.tree.describe(&mut self.names, surface, about);
        // Whatever the elements are, it was made to fit. So the surface is wrong, or no number is
        // left for another element.
        described.map_err(|_| sumi_ui::Error::Invalid.into())
    }
}
