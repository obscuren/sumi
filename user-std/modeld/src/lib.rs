//! `modeld`, the model service (assistant design §4.1): the parts with no system calls, tested on
//! the host. The program around them serves `/svc/model` ([`sumi_proto::model`]) and makes the
//! connections.
//!
//! - [`models`]: `/etc/models.toml`, the models the administrator lists, and which of them may be
//!   asked without TLS.
//! - [`chat`]: chat completions, the one kind of model so far: the request, and the reader of the
//!   server's event stream.
//! - [`pipe`]: the pieces of an answer on their way from the thread that reads them to the
//!   service's loop, and how the loop ends that thread.
//! - [`slots`]: how many answers, and how many bytes of questions, there may be at a time.
//!
//! **The server is not trusted.** What it sends is counted and has a limit wherever it is kept, and
//! its words pass through [`why`] before a person reads them. Nothing here logs. A question, an
//! answer and a server's words must not reach a log.

use std::net::{Ipv4Addr, Ipv6Addr};

use sumi_proto::model::WHY_MAX;

pub mod chat;
pub mod models;
pub mod pipe;
pub mod slots;

/// Words of a server's as the reason in a `Failed` piece: on one line, at most [`WHY_MAX`] bytes,
/// and with `(address)` for each word that holds an address. The person who asks knows a model by
/// its name and place, and is not told where it is. Control characters become spaces. Characters
/// that cannot be seen, or that turn the direction of text around, are taken out.
///
/// An address is known by its form: a URL, an IPv4 or IPv6 address, or a name with a port. That can
/// hide a word that is none, such as `main.rs:12`. A host's name without a port looks like any other
/// word and stays.
#[must_use]
pub fn why(text: &str) -> String {
    // Before the search for addresses, which they would hide.
    let text: String = text.chars().filter(|c| !is_unseen(*c)).collect();
    let mut shown = String::new();
    let words = text.split(|c: char| c.is_whitespace() || c.is_control());
    for word in words.filter(|word| !word.is_empty()) {
        if !shown.is_empty() {
            shown.push(' ');
        }
        shown.push_str(if holds_address(word) {
            "(address)"
        } else {
            word
        });
        if shown.len() > WHY_MAX {
            shown.truncate(shown.floor_char_boundary(WHY_MAX));
            break;
        }
    }
    shown
}

/// Whether `c` has no width, or only sets the direction of the text around it. Nothing that a person
/// reads to know what they ask, or why it failed, may hold one.
fn is_unseen(c: char) -> bool {
    matches!(
        c,
        '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2069}'
            | '\u{feff}'
    )
}

/// Whether some of `word`, such as `(host=10.0.2.2,`, has the form of an address.
fn holds_address(word: &str) -> bool {
    let ipv4 = |part: &str| part.trim_matches('.').parse::<Ipv4Addr>().is_ok();
    // `fe80::1`, also with the colon of a sentence behind it.
    let ipv6 = |part: &str| {
        let shorter = part.strip_suffix(':').unwrap_or(part);
        [part, shorter]
            .iter()
            .any(|part| part.parse::<Ipv6Addr>().is_ok())
    };
    // `gpu:8081`, also after another word and a colon. `10:30` is a time.
    let host_and_port = |part: &str| {
        let mut pairs = part.split(':').zip(part.split(':').skip(1));
        pairs.any(|(host, port)| host.contains(char::is_alphabetic) && starts_with_port(port))
    };
    word.contains("://")
        || word
            .split(|c: char| !c.is_ascii_digit() && c != '.')
            .any(ipv4)
        || word
            .split(|c: char| !c.is_alphanumeric() && !"_:".contains(c))
            .any(ipv6)
        || word
            .split(|c: char| !c.is_alphanumeric() && !"-._:".contains(c))
            .any(host_and_port)
}

/// Whether `text` starts with a number of one to five digits that is no part of a longer word.
fn starts_with_port(text: &str) -> bool {
    let rest = text.trim_start_matches(|c: char| c.is_ascii_digit());
    (1..=5).contains(&(text.len() - rest.len())) && !rest.starts_with(char::is_alphanumeric)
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
            '\u{200b}', '\u{200f}', '\u{202a}', '\u{202e}', '\u{2060}', '\u{2066}', '\u{2069}',
            '\u{feff}',
        ] {
            assert_eq!(
                why(&format!("no{hidden} mem{hidden}ory {hidden}")),
                "no memory"
            );
        }
        // Their neighbours are ordinary: a hyphen, a dagger.
        assert_eq!(why("a\u{2010}b \u{2020}"), "a\u{2010}b \u{2020}");
    }

    #[test]
    fn a_servers_words_hold_no_address() {
        for (said, told) in [
            ("no route to http://gpu.test/v1", "no route to (address)"),
            (
                "no route to 'https://gpu.test:81/'.",
                "no route to (address)",
            ),
            ("no route to 10.0.2.2", "no route to (address)"),
            ("no route to 10.0.2.2.", "no route to (address)"),
            ("(host=10.0.2.2, port=81)", "(address) port=81)"),
            (
                "no route to 10.0.2.2:8081: refused",
                "no route to (address) refused",
            ),
            ("no route to gpu.test:8081", "no route to (address)"),
            ("connect:gpu.test:8081: refused", "(address) refused"),
            ("connect:10.0.2.2 ip-10.0.2.2", "(address) (address)"),
            ("no route to gpu:8081", "no route to (address)"),
            ("(gpu:8081/v1) localhost:8081.", "(address) (address)"),
            (
                "no route to gpü_2:8081: refused",
                "no route to (address) refused",
            ),
            ("no route to [fe80::1]:8081", "no route to (address)"),
            ("[fe80::1%en0]:8081 [::1]", "(address) (address)"),
            (
                "no route to fe80::1: refused",
                "no route to (address) refused",
            ),
            // Characters that cannot be seen do not hide one.
            ("10.0.\u{200b}2.2 gpu\u{2060}:8081", "(address) (address)"),
        ] {
            assert_eq!(why(said), told);
        }
        // What only looks a little like one stays.
        for text in [
            "Qwen3.8-27B-MLX-4bit is not loaded.",
            "std::bad_alloc: 12.5 of 16.0 GB at 10:30",
            "error: 404",
            "no route to gpu.corp or gpu",
            "a 16:9 picture, layer:norm, code:123456, step:5a",
        ] {
            assert_eq!(why(text), text);
        }
    }
}
