//! `llmd`, the model service (assistant design §4.1): all of it but the program around it,
//! which serves `/svc/llm` ([`sumi_proto::llm`]) with Sumi's own system calls. Tested on the host.
//!
//! - [`models`]: `/etc/models.toml`, the models the administrator lists, and which of them may be
//!   asked without TLS. [`file`] reads it again when it has changed.
//! - [`marks`]: what stands for a server's address towards a client, who may not know it.
//! - [`questions`]: what each client may do next, the times, and what the loop is to do.
//! - [`worker`]: the thread that puts one question to a model's server.
//! - [`chat`]: chat completions, the one kind of model so far: the request, and the reader of the
//!   server's event stream.
//! - [`pipe`]: the pieces of an answer on their way from the thread that reads them to the
//!   service's loop, and how the loop ends that thread.
//! - [`slots`]: how many answers, and how many bytes of questions, there may be at a time.
//!
//! **The server is not trusted.** What it sends is counted and has a limit wherever it is kept, and
//! its words pass through [`why`] before a person reads them.
//!
//! Nothing here writes to a log. [`questions`] and [`file`] make lines for the program to log, and
//! these must hold no question, no answer and no word of a server's.

use sumi_proto::llm::{WHY_MAX, is_unseen};

pub mod chat;
pub mod file;
pub mod marks;
pub mod models;
pub mod pipe;
pub mod questions;
pub mod slots;
pub mod worker;

/// Words that may be a server's, as the reason in a `Failed` piece: one line, cut to [`WHY_MAX`]
/// bytes. Control characters become spaces. Characters that cannot be seen, or that turn the
/// direction of text around ([`is_unseen`]), are taken out.
///
/// Servers repeat what they were sent. When `llmd` sends keys, a key must be cut out here.
#[must_use]
pub fn why(text: &str) -> String {
    let seen: String = text.chars().filter(|c| !is_unseen(*c)).collect();
    let words = seen.split(|c: char| c.is_whitespace() || c.is_control());
    // Each word has a byte or more, so further ones would not fit.
    let words = words.filter(|word| !word.is_empty()).take(WHY_MAX);
    let mut line = words.collect::<Vec<_>>().join(" ");
    line.truncate(line.floor_char_boundary(WHY_MAX));
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_servers_words_are_made_fit_to_read() {
        assert_eq!(why("no memory"), "no memory");
        assert_eq!(
            why(" no\r\n\tmemory\u{1b}[31m\u{7}\u{9b} "),
            "no memory [31m"
        );
        assert_eq!(why("\u{0}\n"), "");
        // Cut between letters: `é` is two bytes and does not fit in the last one.
        let long = format!("a{}", "é".repeat(WHY_MAX));
        assert_eq!(why(&long), format!("a{}", "é".repeat((WHY_MAX - 1) / 2)));
        assert_eq!(why(&"a ".repeat(WHY_MAX)).len(), WHY_MAX);
    }

    #[test]
    fn a_servers_words_turn_no_text_around() {
        for hidden in [
            '\u{ad}',
            '\u{61c}',
            '\u{200b}',
            '\u{200f}',
            '\u{202a}',
            '\u{202e}',
            '\u{2060}',
            '\u{2066}',
            '\u{206f}',
            '\u{feff}',
            '\u{e0000}',
            '\u{e007f}',
        ] {
            assert_eq!(
                why(&format!("no{hidden} mem{hidden}ory {hidden}")),
                "no memory"
            );
        }
        // Their neighbours are ordinary: a hyphen, a dagger.
        assert_eq!(why("a\u{2010}b \u{2020}"), "a\u{2010}b \u{2020}");
        // The joiners stay: Persian and joined emoji need them.
        let joined = "\u{645}\u{6cc}\u{200c}\u{62e} \u{1f469}\u{200d}\u{1f4bb}";
        assert_eq!(why(joined), joined);
    }
}
