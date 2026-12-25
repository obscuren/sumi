//! What takes long: the model service is asked in a thread of its own, and tells what it hears.

use sumi_ai::{Conversation, Listing, Model, Models, Piece, Stop, To};

use crate::Ticket;

/// Something for the model service. Only one runs at a time, as an app has one thread for this.
pub struct Job {
    pub(crate) ticket: Ticket,
    pub(crate) work: Work,
}

pub(crate) enum Work {
    ListModels,
    Ask {
        to: Model,
        conversation: Conversation,
        stop: Stop,
    },
}

/// What came of a [`Job`], for [`Window::heard`](crate::Window::heard). It has no `Debug`, since it
/// can have words of an answer.
pub struct Heard(pub(crate) What);

pub(crate) enum What {
    Models(sumi_ai::Result<Listing>),
    Piece(sumi_ai::Result<Piece>),
}

impl Job {
    /// Which act this is for.
    #[must_use]
    pub fn ticket(&self) -> Ticket {
        self.ticket
    }

    /// Does it, in the thread that calls this. `tell` gets all that is heard, in order, and says
    /// whether somebody still listens. If not, the question is given up.
    ///
    /// An answer can end without a word. [`Window::done`](crate::Window::done) sees to that.
    ///
    /// This is the only place of Kokoro where something is sent to a model. The question goes to the
    /// model that the person saw, or nowhere.
    pub fn run(self, models: &impl Models, mut tell: impl FnMut(Heard) -> bool) {
        let (to, conversation, stop) = match self.work {
            Work::ListModels => {
                tell(Heard(What::Models(models.list())));
                return;
            }
            Work::Ask {
                to,
                conversation,
                stop,
            } => (to, conversation, stop),
        };
        let mut piece = |piece| tell(Heard(What::Piece(piece)));
        match models.ask(To::Announced(&to), &conversation, &stop) {
            Ok(answer) => {
                for its in answer {
                    let last = matches!(its, Ok(Piece::End { .. }) | Err(_));
                    if !piece(its) {
                        // Nobody else would end it now.
                        stop.stop();
                        return;
                    }
                    if last {
                        return;
                    }
                }
            }
            Err(why) => {
                piece(Err(why));
            }
        }
    }
}
