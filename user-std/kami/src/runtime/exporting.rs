//! **A button can offer a file to save**, with [`ExportRequest`]. It asks for what Super+S asks for, and the
//! desktop wants the proof of a press for it. When a press counts is the matter of `views`: the rule is one
//! for windows and for files, and one press opens a window or saves, never both.
//!
//! The app has to hear of every file that it offered, as its window can say "Saving…". So an [`Answer`] that
//! nobody uses says no by itself when it goes away, whichever way it was lost.
use super::*;
use std::cell::RefCell;

/// A button or a command offers a file with this, and the desktop asks the person if it may save it, as after
/// Super+S. Give the app a clone with [`App::exports`].
///
/// Call [`ask`](Self::ask) in what a press in the main window runs. The desktop accepts Return and the left
/// mouse button, without a modifier, and Super+S if [`App::on_export`] has offered nothing for it. One press
/// saves at most one file, and one that opens a window with a [`WindowRequest`] saves none.
///
/// [`Export::completed`] is called once. While an app holds this request the callback runs after
/// `ask` returns. It gets `true` only if the file
/// was saved. If there is no press that could still save it, such as at the end of a job, for a key that is
/// held, or in another window than the main one, it gets `false` in the next turn of the loop. If no app has
/// the request, nobody could call it later, and it gets `false` in `ask`.
///
/// ```
/// use kami::{Export, ExportRequest, prelude::*};
///
/// let (saves, said) = (ExportRequest::default(), State::new("Not saved"));
/// let request = saves.clone();
/// let app = App::new("Orders").exports(saves).window("Orders", move |_| {
///     let (request, told) = (request.clone(), said.clone());
///     let save = move || {
///         told.set("Saving…");
///         let told = told.clone();
///         request.ask(Export {
///             name: "orders.csv".into(),
///             bytes: b"order,total\n1044,60\n".to_vec(),
///             completed: Box::new(move |saved| told.set(if saved { "Saved" } else { "Not saved" })),
///         })
///     };
///     Column::new((Button::new("Save as a table", save), Text::new(said.get())))
/// });
/// ```
#[derive(Clone, Default)]
pub struct ExportRequest(Rc<Slot>);

#[derive(Default)]
struct Slot {
    /// A press has its turn now, and nothing was asked for with it.
    open: Cell<bool>,
    asked: Cell<Option<Save>>,
    /// The app hears a no in the next turn of the loop. In `ask` it could be in the middle of something, such as
    /// with a `RefCell` borrowed.
    refused: RefCell<Vec<Answer>>,
    /// How many [`Offers`] there are, which tell it.
    apps: Cell<usize>,
}
impl ExportRequest {
    pub fn ask(&self, export: Export) {
        let save = Save::from(export);
        if self.0.open.replace(false) {
            self.0.asked.set(Some(save))
        } else if self.0.apps.get() > 0 {
            self.0.refused.borrow_mut().push(save.answer)
        }
    }
    /// The turn of some input begins. `may`: something can be asked for with its press.
    #[cfg(any(test, target_os = "sumi"))]
    pub(super) fn begin(&self, may: bool) {
        self.0.open.set(may)
    }
    /// The turn is over.
    #[cfg(any(test, target_os = "sumi"))]
    pub(super) fn end(&self) -> Option<Save> {
        self.0.open.set(false);
        self.0.asked.take()
    }
}

/// The request that an app holds. When it goes away with the app, or as another one takes its place, all that
/// waits is told. The request itself can live on, also only because what waits holds it.
#[derive(Default)]
pub(super) struct Offers(ExportRequest);
impl From<ExportRequest> for Offers {
    fn from(request: ExportRequest) -> Self {
        request.0.apps.update(|apps| apps + 1);
        Self(request)
    }
}
impl Drop for Offers {
    fn drop(&mut self) {
        self.0.0.apps.update(|apps| apps.saturating_sub(1));
        if self.0.0.apps.get() == 0 {
            self.tell()
        }
    }
}
impl Offers {
    /// Tell the app of all that was refused before now. What it offers again meanwhile is for the next time.
    pub fn tell(&self) {
        let refused = self.0.0.refused.take();
        drop(refused)
    }
    /// The app is to hear something, so the loop must not wait.
    #[cfg(any(test, target_os = "sumi"))]
    pub fn waits(&self) -> bool {
        !self.0.0.refused.borrow().is_empty()
    }
    #[cfg(any(test, target_os = "sumi"))]
    pub fn request(&self) -> ExportRequest {
        self.0.clone()
    }
}

/// What the app hears of a file. If it goes away unused, that is a no.
pub(super) struct Answer(Option<Box<dyn FnOnce(bool)>>);
impl Answer {
    #[cfg(any(test, target_os = "sumi"))]
    pub fn tell(mut self, saved: bool) {
        if let Some(completed) = self.0.take() {
            completed(saved)
        }
    }
}
impl Drop for Answer {
    fn drop(&mut self) {
        if let Some(completed) = self.0.take() {
            completed(false)
        }
    }
}

/// A file that the app offers.
#[cfg_attr(not(any(test, target_os = "sumi")), allow(dead_code))]
pub(super) struct Save {
    name: String,
    bytes: Vec<u8>,
    answer: Answer,
}
impl From<Export> for Save {
    fn from(export: Export) -> Self {
        Self {
            name: export.name,
            bytes: export.bytes,
            answer: Answer(Some(export.completed)),
        }
    }
}

/// The file that the desktop has not answered for yet. It is one at a time, also if one came from Super+S and
/// the other from a button.
#[cfg(any(test, target_os = "sumi"))]
pub(super) struct Saving<P>(Option<(P, Answer)>);
#[cfg(any(test, target_os = "sumi"))]
impl<P> Default for Saving<P> {
    fn default() -> Self {
        Self(None)
    }
}
#[cfg(any(test, target_os = "sumi"))]
impl<P> Saving<P> {
    pub fn busy(&self) -> bool {
        self.0.is_some()
    }
    /// `send` gives the desktop the name and the bytes.
    pub fn start(&mut self, save: Save, send: impl FnOnce(&str, &[u8]) -> Option<P>) {
        if !self.busy()
            && let Some(pending) = send(&save.name, &save.bytes)
        {
            self.0 = Some((pending, save.answer))
        }
    }
    /// The desktop has answered.
    pub fn take(&mut self) -> Option<(P, Answer)> {
        self.0.take()
    }
}
