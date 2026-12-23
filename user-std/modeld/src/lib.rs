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
use std::ops::RangeInclusive;

use sumi_proto::model::{WHY_MAX, is_unseen};

pub mod chat;
pub mod models;
pub mod pipe;
pub mod slots;

/// Words of a server's as the reason in a `Failed` piece: on one line, at most [`WHY_MAX`] bytes,
/// and with `(address)` for each word that holds an address. The person who asks knows a model by
/// its name and place, and is not told where it is. Control characters become spaces. Characters
/// that cannot be seen, or that turn the direction of text around ([`is_unseen`]), are taken out.
///
/// An address is known by its form: a URL, an IPv4 or IPv6 address, or a name with a port. That can
/// hide a word that is none, such as `main.rs:12`. A host's name without a port looks like any other
/// word and stays, and so do `gpu:80`, which could be `status:503`, and an IPv6 address without a
/// digit, which could be `a::b`.
#[must_use]
pub fn why(text: &str) -> String {
    why_without(text, "")
}

/// [`why`], and with `(address)` for the name `host` too, wherever it is a word of its own, in small
/// letters or capitals. If `host` is empty there is none.
///
/// That is done before the text is cut to [`WHY_MAX`], which could leave the start of a name.
#[must_use]
pub fn why_without(text: &str, host: &str) -> String {
    // Before the search for addresses, which they would hide.
    let text: String = text.chars().filter(|c| !is_unseen(*c)).collect();
    let host = host.to_ascii_lowercase();
    let mut shown = String::new();
    let words = text.split(|c: char| c.is_whitespace() || c.is_control());
    for word in words.filter(|word| !word.is_empty()) {
        if !shown.is_empty() {
            shown.push(' ');
        }
        // A joiner is seen in some scripts, and in an address it would hide that.
        let bare = word.replace(['\u{200c}', '\u{200d}'], "");
        if holds_address(&bare) {
            shown.push_str("(address)");
        } else {
            shown.push_str(without_host(&bare, &host).as_deref().unwrap_or(word));
        }
        if shown.len() > WHY_MAX {
            shown.truncate(shown.floor_char_boundary(WHY_MAX));
            break;
        }
    }
    shown
}

/// `word` with `(address)` for each `host`, given in small letters, that is no part of a longer
/// word. None if there is none. It goes no further than what can be shown.
fn without_host(word: &str, host: &str) -> Option<String> {
    if host.is_empty() {
        return None;
    }
    // The same length, byte for byte.
    let lower = word.to_ascii_lowercase();
    let in_word = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
    let mut shown = String::new();
    let mut from = 0;
    for (at, _) in lower.match_indices(host) {
        let end = at + host.len();
        if !lower[..at].ends_with(in_word) && !lower[end..].starts_with(in_word) {
            shown.push_str(&word[from..at]);
            shown.push_str("(address)");
            from = end;
        }
        if shown.len() > WHY_MAX {
            return Some(shown);
        }
    }
    if from == 0 {
        return None;
    }
    shown.push_str(&word[from..]);
    Some(shown)
}

/// Whether some of `word`, such as `(host=10.0.2.2,`, has the form of an address.
fn holds_address(word: &str) -> bool {
    let ipv4 = |part: &str| part.trim_matches('.').parse::<Ipv4Addr>().is_ok();
    // `fe80::1`, also with the colon of a sentence behind it. Nearly every address in use has a digit,
    // and `a::b` is a name in a program.
    let ipv6 = |part: &str| {
        let shorter = part.strip_suffix(':').unwrap_or(part);
        part.contains(|c: char| c.is_ascii_digit())
            && [part, shorter]
                .iter()
                .any(|part| part.parse::<Ipv6Addr>().is_ok())
    };
    // `gpu:8081`, also after another word and a colon. `10:30` is a time, and `status:503` no port.
    let host_and_port = |part: &str| {
        let mut pairs = part.split(':').zip(part.split(':').skip(1));
        pairs.any(|(host, port)| {
            let digits = if host.contains('.') { 1..=5 } else { 4..=5 };
            host.contains(char::is_alphabetic) && starts_with_port(port, digits)
        })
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

/// Whether `text` starts with a number of so many `digits` that is no part of a longer word.
fn starts_with_port(text: &str, digits: RangeInclusive<usize>) -> bool {
    let rest = text.trim_start_matches(|c: char| c.is_ascii_digit());
    digits.contains(&(text.len() - rest.len())) && !rest.starts_with(char::is_alphanumeric)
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
            ("10.0.\u{200d}2.2 gpu\u{200c}:8081", "(address) (address)"),
            // A short port tells an address only behind a name with a dot.
            ("gpu.test:81 gpu:8081 gpu:81", "(address) (address) gpu:81"),
            ("gpu.test:18081 gpu:18081", "(address) (address)"),
            ("2001:db8::a ::ffff:10.0.2.2", "(address) (address)"),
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
            "status:503, HTTPError:404: failed.",
            "a::b, cafe::babe and :: are names",
        ] {
            assert_eq!(why(text), text);
        }
    }

    #[test]
    fn a_host_is_taken_out_before_the_text_is_cut() {
        // Only the first four letters of the name are within the limit.
        let start = "a ".repeat((WHY_MAX - 4) / 2);
        for name in ["localhost", "LocalHost", "l\u{200d}ocalhost"] {
            let told = why_without(&format!("{start}{name} b"), "localhost");
            assert_eq!(told, format!("{start}(add"));
        }
        // A name again and again in one long word.
        let told = why_without(&"gpu.".repeat(WHY_MAX), "GPU");
        assert_eq!(told.len(), WHY_MAX);
        assert!(told.starts_with("(address).(address).") && !told.contains("gpu"));
        assert_eq!(why_without("no gpu", ""), "no gpu");
    }
}
