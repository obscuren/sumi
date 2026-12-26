//! Kokoro, the assistant of the desktop. [`Kokoro`] is all but its window: what it shows, what it
//! compares when the person presses Enter, and what is to be done next. [`Window`] does that and keeps
//! what is on the screen, and [`view`] draws it.
//!
//! **What the person sees is what is sent, and nothing is sent unless they press Enter.** A question
//! goes with [`RULES`](sumi_ai::RULES), the [`turns`](Kokoro::turns) that still go, the text
//! [`going`](Kokoro::going) and the words of the field, and with nothing else. Characters in the words
//! that nobody can see do not go, since they could tell the model something that the person does not
//! know of, for example after a paste. The notice says so, and what went stands in `turns`.
//!
//! After Enter, Kokoro looks at the same windows again, but only to compare. If another window is in
//! front, if another thing is selected, if there are other windows or if the model is another one or
//! in another place, nothing goes until the person has seen that and presses Enter again. That the
//! model reads the same is not enough: another server can stand behind the same words. A new title is
//! such a change only for a window whose contents go. Where only the name goes, it is the name that is
//! shown, and a title that keeps changing holds up nothing. A window that cannot be seen now, such as
//! one that Kokoro covers, goes as a name too.
//!
//! Whatever became of that Enter, what is new on the screen is said until the next one, and a new
//! model or place always first. When the person opens Kokoro, reads again or begins a new
//! conversation, they want to see the windows as they are, so only that is said. The very first model
//! is no new one.
//!
//! **A model that has tools gets no window with the question**, and none is read before Enter. The label says
//! how many names of windows it can ask for. After Enter it gets what it asks for of those, and nothing of
//! a window that opened later. Each such [`Step`] shows the very text that went. The [`did`] line under the
//! answer comes from the steps that ran, and never from what the model says. Numbers in the answer that the model has
//! from nowhere stand in a line of their own ([`worked_out`]). The answer goes along with later
//! questions, and the steps do not.
//!
//! **A model can offer a file, and only the person saves it.** It is made once, from rows that an app gave, and stands on a
//! slip with **Save…** and **Don't**. [`Kokoro::save`] gives the [`File`] for the box of the system, and
//! [`Kokoro::saved`] takes its answer. Until then the line says that nothing is saved, whatever the model says.
//! Rows of a window that the person takes out are forgotten with the next question.
//!
//! So on the first look the windows wait until the models are known. Without a model, or with one that has no
//! tools, they are read as they always were.
//!
//! # How a program uses it
//!
//! [`Kokoro`] itself has no window, no handle and no clock. Each call gives the [`Act`]s to do next. All but
//! [`Act::Ask`] stay on this computer. An act has a [`Ticket`], and its answer comes back with it:
//!
//! | Act | Answer |
//! |---|---|
//! | [`Act::ListWindows`] | [`Kokoro::windows`] |
//! | [`Act::Read`] | [`Kokoro::read`] |
//! | [`Act::ListModels`] | [`Kokoro::models`] |
//! | [`Act::Run`] | [`Kokoro::windows`], [`Kokoro::read`] or [`Kokoro::found`], as [`Wants`] says |
//! | [`Act::Ask`] | [`Kokoro::taken`] if the service took it, and [`Kokoro::piece`] until [`Piece::End`](sumi_ai::Piece::End) or an error |
//!
//! **Give every act its answer, or an error.** Without one Kokoro waits. When a thread cannot start,
//! that is an error too: [`Error::Gone`](sumi_ai::Error::Gone). An answer that is late, comes twice
//! or is for something that was called off does nothing, so nobody has to sort them out.
//! [`front`](Kokoro::front) and [`again`](Kokoro::again) start a look anew whatever is missing, and
//! [`stop`](Kokoro::stop) ends a question.
//!
//! **Kokoro keeps the words of the field**, since only it knows when they were sent. Give it what the
//! field has before each call, and show [`words`](Kokoro::words) after it. They stay while nothing is
//! sent. They go when the question does, and come back if it gets no answer.
//!
//! ```
//! use kami::ReadError;
//! use kokoro::{Act, Kokoro};
//! use sumi_ai::{Listing, Model, Place};
//!
//! /// Does what is to be done. Here no window can be seen, and there is one model.
//! fn run(kokoro: &mut Kokoro, mut acts: Vec<Act>) -> usize {
//!     let mut asked = 0;
//!     while let Some(act) = acts.pop() {
//!         acts.extend(match act {
//!             Act::ListWindows(ticket) => kokoro.windows(ticket, Err(ReadError::Denied)),
//!             Act::Read(ticket, _) => kokoro.read(ticket, Err(ReadError::Denied)),
//!             Act::ListModels(ticket) => {
//!                 let place = Place::Another("My Mac".into());
//!                 let model = Model::new("mac", place, true);
//!                 kokoro.models(ticket, Ok(Listing { models: vec![model], ..Listing::default() }))
//!             }
//!             // This model has no tools.
//!             Act::Run { .. } => vec![],
//!             // Send it to `To::Announced(&to)`.
//!             Act::Ask { .. } => {
//!                 asked += 1;
//!                 vec![]
//!             }
//!         });
//!     }
//!     asked
//! }
//!
//! let mut kokoro = Kokoro::default();
//! let acts = kokoro.front();
//! assert_eq!(run(&mut kokoro, acts), 0);
//! assert_eq!(kokoro.to(), "mac on another computer (My Mac)");
//! assert_eq!(kokoro.notice(), "Kokoro may not see windows.");
//!
//! kokoro.typed("Why is the sky blue?");
//! let acts = kokoro.enter();
//! assert_eq!(run(&mut kokoro, acts), 1);
//! assert_eq!(kokoro.words(), "");
//! ```
//!
//! Nothing here is logged or kept on a disk, and `Debug` shows no word of a window, a question or an
//! answer.

mod apps;
mod finding;
mod panel;
mod shown;
mod slip;
mod state;
mod steps;
#[cfg(test)]
mod tests;
mod text;
mod trail;
mod view;
mod window;
mod work;

pub use panel::commands;
pub use shown::{Goes, Identity, Part};
pub use slip::File;
pub use state::{Act, Doing, Kokoro, Other, Ticket, Turn};
pub use steps::{Did, Step, StepState, Wants, did, worked_out};
pub use view::view;
pub use window::Window;
pub use work::{Heard, Job};
