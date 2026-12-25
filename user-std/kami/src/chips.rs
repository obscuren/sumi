//! Labels in a field, and how typing gets back to a field from where nothing can be typed.
use super::*;

/// Something that goes along with the text of a [`TextEditor`], as a label in front of it. Give them to
/// [`View::chips`].
#[derive(Clone)]
pub struct Chip {
    /// As with [`View::key`], and for the same reason.
    pub key: Id,
    /// If it is wider than the field, its end is left out, with `…` in its place.
    pub label: String,
    /// The person takes it away: the app has to leave it out of the next view. Without this the label has
    /// no `×`, and stays.
    pub remove: Option<Rc<dyn Fn()>>,
    /// The person presses the label itself, by a click, Return or Space.
    pub press: Option<Rc<dyn Fn()>>,
}
impl Chip {
    fn view(self) -> View {
        let mut v = View::of_kind(Kind::Chip).key(self.key);
        v.click = self.press.map(call);
        if let Some(remove) = self.remove {
            let mut cross = View::of_kind(Kind::Remove).label(format!("Remove {}", self.label));
            cross.click = Some(call(remove));
            v.children = vec![cross]
        }
        v.label(self.label)
    }
}
fn call(action: Rc<dyn Fn()>) -> Box<dyn Fn()> {
    Box::new(move || action())
}
impl View {
    /// Put labels in a [`TextEditor`], in front of its text: what goes along with a message, or by what
    /// a search is narrowed. It does nothing for other views, and the last call counts.
    ///
    /// Labels and text share up to three lines, and more of them scroll. A field that gets more height
    /// shows more. The person removes a label by its `×`. From the start of the text Left goes to the
    /// labels, and so does Backspace. Return and Space press the one with the focus, and Delete and
    /// Backspace remove it. One Backspace too many removes nothing, as the first one only marks a label.
    ///
    /// A reader gets each label as a button in the field. With their keys an app can ask that
    /// [all of them are in view](Self::only_with_in_view) before a press counts.
    ///
    /// ```
    /// use kami::{keys, prelude::*};
    /// use std::rc::Rc;
    ///
    /// let folders = State::new(vec![(1, "Orders"), (2, "Prices")]);
    /// let shown = folders.clone();
    /// let mut scene = Scene::new(move |_| {
    ///     let labels = shown.get().into_iter().map(|(key, name)| {
    ///         let folders = shown.clone();
    ///         let remove = move || folders.update(|all| all.retain(|its| its.0 != key));
    ///         Chip {
    ///             key,
    ///             label: name.into(),
    ///             remove: Some(Rc::new(remove)),
    ///             press: None,
    ///         }
    ///     });
    ///     TextEditor::new(State::new(String::new()).binding())
    ///         .label("Search in")
    ///         .autofocus(true)
    ///         .chips(labels.collect())
    /// });
    /// scene.update(300, 100, 1)?;
    /// // The first press marks the last label, and the second one removes it.
    /// scene.key(keys::BACKSPACE, 0, false);
    /// assert_eq!(scene.focused(), scene.id(2));
    /// scene.key(keys::BACKSPACE, 0, false);
    /// assert_eq!(folders.get(), [(1, "Orders")]);
    /// # Ok::<(), kami::Error>(())
    /// ```
    pub fn chips(mut self, chips: Vec<Chip>) -> Self {
        if self.kind == Kind::Field {
            self.children = chips.into_iter().map(Chip::view).collect()
        }
        self
    }
    /// Show this without a box around it. It does nothing for other views than these:
    ///
    /// - A [`TextEditor`] is on the ground of a sheet of paper, for a window that is mostly this field, or
    ///   on the [`ground`](Self::ground) that something around it has.
    /// - A [`Button`] looks like a text until it is pressed. One with a [menu](Button::menu) has a small arrow
    ///   behind its name.
    /// - A [`FileTree`] has its rows at the end of its place, with the last one in view: a list that grows,
    ///   such as that of the questions so far. A name that has no room ends in `…`. A click picks a row and
    ///   leaves the keys where they are, as in the field below it. Tab goes to the list.
    /// - A [`Scroll`] has what it shows at its end, if that is less than its height.
    pub fn quiet(mut self) -> Self {
        self.quiet = matches!(
            self.kind,
            Kind::Field | Kind::Button | Kind::List | Kind::Scroll
        );
        self
    }
    /// Take a paste of several lines in a [`TextEditor`], as one line. Each run of line breaks, with the
    /// spaces and tabs around it, becomes one space, so the person sees what they send. Pasted code loses
    /// its lines. Without this the field refuses such a paste. It does nothing for other views.
    ///
    /// ```
    /// use kami::prelude::*;
    ///
    /// fn question(text: State<String>) -> Scene {
    ///     Scene::new(move |_| TextEditor::new(text.binding()).autofocus(true).paste_as_one_line())
    /// }
    /// question(State::new(String::new())).update(300, 100, 1)?;
    /// # Ok::<(), kami::Error>(())
    /// ```
    pub fn paste_as_one_line(mut self) -> Self {
        self.joins_lines = self.kind == Kind::Field;
        self
    }
    /// What a paste of this text puts in.
    pub(crate) fn pasted<'a>(&self, text: &'a str) -> Cow<'a, str> {
        // Those that Unicode has for the end of a line. CR LF is a run too.
        let breaks = |c| matches!(c, '\n'..='\r' | '\u{85}' | '\u{2028}' | '\u{2029}');
        if !self.joins_lines || !text.contains(breaks) {
            return text.into();
        }
        let mut line = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find(breaks) {
            line.push_str(rest[..at].trim_end());
            line.push(' ');
            rest = rest[at..].trim_start()
        }
        line.push_str(rest);
        line.into()
    }
}
/// The keys of a label, and where typing goes.
impl Scene {
    pub(crate) fn is_label(&self) -> bool {
        self.focused()
            .is_some_and(|id| self.tree.field_of(id).is_some())
    }
    /// Whether this key presses the label with the focus, though it has a text.
    #[cfg(any(test, target_os = "sumi"))]
    pub(crate) fn presses_label(&self, code: u16) -> bool {
        code == keys::SPACE && self.is_label()
    }
    /// Which field gets a letter or a paste, if what has the focus has no use for one: from a label its
    /// own field, and from a text or a scroll area the one that had the focus last, or if there is none,
    /// the one with [`autofocus`](View::autofocus). So who selects in an answer can type on at once.
    pub(crate) fn field_to_type(&self) -> Option<Id> {
        let id = self.focused()?;
        if let Some(field) = self.tree.field_of(id) {
            return Some(field);
        }
        let views = &self.controls.views;
        let takes = |v: &View| v.text_handler.is_some();
        if !matches!(views[&id].kind, Kind::Paragraph | Kind::Scroll)
            || self.taker(takes).is_some_and(|id| takes(&views[&id]))
        {
            return None;
        }
        let writes = |id: &Id| {
            let field = views.get(id).filter(|v| {
                let field = v.field.is_some() || v.kind == Kind::Secret;
                field && !v.readonly
            });
            field.is_some() && self.tree.active(*id)
        };
        match self.tree.last_typed() {
            // Another field than the one they were in would be a surprise.
            Some(id) if views.contains_key(&id) => Some(id).filter(writes),
            _ => {
                let mut its = views.iter().filter(|(_, v)| v.autofocus);
                let password = self.hands.password(&self.tree);
                password.or_else(|| its.find(|(id, _)| writes(id)).map(|(id, _)| *id))
            }
        }
    }
    /// The app can have a use of its own for this letter while a text has the focus. Then it does not go
    /// to the field.
    #[cfg(any(test, target_os = "sumi"))]
    pub(crate) fn text_uses(&mut self, code: u16, modifiers: u16, repeat: bool) -> bool {
        if self.popup.is_some() || self.is_label() || self.field_to_type().is_none() {
            return false;
        }
        let used = self.taker(|v| v.key_handler.is_some()).is_some_and(|id| {
            if code == keys::SPACE && !self.element_as_shown(id) {
                return false;
            }
            let handler = &self.controls.views[&id].key_handler;
            handler.as_ref().is_some_and(|f| f(code, modifiers, repeat))
        });
        self.redraw |= used;
        used
    }
    /// Give the focus to that field. Returns whether there is one.
    pub(crate) fn go_to_type(&mut self) -> bool {
        let from = self.focused_key();
        let Some(field) = self.field_to_type().filter(|_| !self.is_astray()) else {
            return false;
        };
        if self.tree.focus(field).is_err() {
            return false;
        }
        self.tree.reveal(field);
        // As with Tab: the picture may not have shown this field as it is now.
        self.focus_unseen(from);
        true
    }
    /// What a key does if a label has the focus. All others are for its field. Returns whether it was one.
    pub(crate) fn label_key(&mut self, code: u16, modifiers: u16, repeat: bool) -> bool {
        use keys::*;
        let Some(id) = self.focused().filter(|_| modifiers == 0 && self.is_label()) else {
            return false;
        };
        let action = match code {
            LEFT | RIGHT => return self.tree.step_chip(code == LEFT),
            RETURN | SPACE => Some(id),
            BACKSPACE | DELETE => self.tree.cross_of(id),
            END => {
                let went = self.go_to_type();
                return went && self.edit(Edit::Move(Direction::End, false)).is_ok();
            }
            _ => return false,
        };
        let Some(action) = action.filter(|_| !repeat) else {
            return true;
        };
        if action != id {
            // The person goes back to the text by this, and not because the label is gone then.
            self.go_to_type();
        }
        if let Some(action) = &self.controls.views[&action].click {
            action()
        }
        true
    }
    /// From the start of the text the keys go on to the last label. Backspace only marks it, and the next
    /// one removes it. A held Backspace that has deleted the text ends there.
    pub(crate) fn go_to_label(&mut self, code: u16, modifiers: u16, repeat: bool) -> bool {
        use keys::*;
        if modifiers != 0 || !(code == LEFT || code == BACKSPACE && !repeat) {
            return false;
        }
        let Some(chip) = self.tree.chip_before_caret() else {
            return false;
        };
        let went = self.tree.focus(chip).is_ok();
        self.tree.reveal(chip);
        went
    }
}
