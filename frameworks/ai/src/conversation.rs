//! The turns of a conversation, and what goes when it is too long.

use sumi_proto::model::{QUESTION_MAX, TURNS_MAX};

use crate::{Error, Result, Role};

/// What was said so far. The service keeps none of it, so all of it goes with each question.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Conversation {
    system: Option<String>,
    /// Oldest first; never [`Role::System`].
    turns: Vec<(Role, String)>,
}

impl Conversation {
    /// The most text that can be asked with, in bytes, the system text included.
    pub const MAX_BYTES: usize = QUESTION_MAX;

    /// Sets the system text: the program's instructions to the model. It comes before every
    /// turn and replaces an earlier one.
    pub fn system(&mut self, text: impl Into<String>) {
        self.system = Some(text.into());
    }

    /// Adds what the person said.
    pub fn user(&mut self, text: impl Into<String>) {
        self.turns.push((Role::User, text.into()));
    }

    /// Adds what the model answered.
    pub fn assistant(&mut self, text: impl Into<String>) {
        self.turns.push((Role::Assistant, text.into()));
    }

    /// The system text, if there is one, and then the turns, oldest first.
    pub fn turns(&self) -> impl Iterator<Item = (Role, &str)> {
        let system = self.system.iter().map(|text| (Role::System, text.as_str()));
        system.chain(self.turns.iter().map(|(role, text)| (*role, text.as_str())))
    }

    /// Drops the oldest turns until it fits, and says how many went. The system text and the
    /// last turn stay.
    ///
    /// # Errors
    ///
    /// [`Error::TooLong`] if those two alone do not fit. Nothing is dropped then.
    pub fn shorten(&mut self) -> Result<usize> {
        let (mut count, mut bytes) = self.size();
        let mut gone = 0;
        while !fits(count, bytes) {
            if gone + 1 >= self.turns.len() {
                return Err(Error::TooLong);
            }
            count -= 1;
            bytes -= self.turns[gone].1.len();
            gone += 1;
        }
        self.turns.drain(..gone);
        Ok(gone)
    }

    /// Whether one question can carry it.
    pub(crate) fn fits(&self) -> bool {
        let (count, bytes) = self.size();
        fits(count, bytes)
    }

    /// How many turns it has and how many bytes of text, the system text included in both, as
    /// the service counts them.
    fn size(&self) -> (usize, usize) {
        self.turns().fold((0, 0), |(count, bytes), (_, text)| {
            (count + 1, bytes + text.len())
        })
    }
}

fn fits(count: usize, bytes: usize) -> bool {
    count <= TURNS_MAX && bytes <= QUESTION_MAX
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(conversation: &Conversation) -> Vec<(Role, &str)> {
        conversation.turns().collect()
    }

    #[test]
    fn turns_are_in_order_after_the_system_text() {
        let mut c = Conversation::default();
        c.user("one");
        c.assistant("two");
        c.system("old");
        c.system("be short");
        assert_eq!(
            texts(&c),
            [
                (Role::System, "be short"),
                (Role::User, "one"),
                (Role::Assistant, "two"),
            ]
        );
    }

    #[test]
    fn shorten_drops_the_oldest_and_keeps_the_ends() {
        let third = "a".repeat(Conversation::MAX_BYTES / 3);
        let mut c = Conversation::default();
        c.system("be short");
        c.user(third.clone());
        c.assistant(third.clone());
        c.user(third);
        c.assistant("four");
        c.user("last");
        // The system text and the small turns make it a little too long: one third must go.
        assert!(!c.fits());
        assert_eq!(c.shorten(), Ok(1));
        assert!(c.fits());
        let left = texts(&c);
        assert_eq!(left.len(), 5);
        assert_eq!(left[0], (Role::System, "be short"));
        assert_eq!(left[1].0, Role::Assistant);
        assert_eq!(left[4], (Role::User, "last"));
        // Now it fits, and stays as it is.
        assert_eq!(c.shorten(), Ok(0));
        assert_eq!(texts(&c).len(), 5);
        assert_eq!(Conversation::default().shorten(), Ok(0));
    }

    #[test]
    fn a_conversation_may_be_exactly_as_long_as_the_limit() {
        let mut c = Conversation::default();
        c.system("ab");
        c.user("a".repeat(Conversation::MAX_BYTES - 2));
        assert!(c.fits());
        assert_eq!(c.shorten(), Ok(0));
        c.system("abc");
        assert!(!c.fits());
    }

    #[test]
    fn too_many_turns_are_dropped_too() {
        let mut c = Conversation::default();
        c.system("be short");
        for i in 0..TURNS_MAX + 9 {
            c.user(i.to_string());
        }
        assert!(!c.fits());
        // The system text is one of the turns that count.
        assert_eq!(c.shorten(), Ok(10));
        assert_eq!(texts(&c).len(), TURNS_MAX);
        assert_eq!(texts(&c)[1], (Role::User, "10"));
    }

    #[test]
    fn a_last_turn_that_never_fits_is_too_long() {
        let mut c = Conversation::default();
        c.user("first");
        c.user("a".repeat(Conversation::MAX_BYTES + 1));
        let before = c.clone();
        assert_eq!(c.shorten(), Err(Error::TooLong));
        assert_eq!(c, before);
        // Nor does one that the system text leaves no room for.
        let mut c = Conversation::default();
        c.system("be short");
        c.user("a".repeat(Conversation::MAX_BYTES));
        assert_eq!(c.shorten(), Err(Error::TooLong));
    }
}
