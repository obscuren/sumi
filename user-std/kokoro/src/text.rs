//! Texts from outside, made fit to be shown among Kokoro's own.

use sumi_proto::llm::{is_unseen, seen};

/// The most bytes of a name, a title or a place that is shown.
const NAME: usize = 256;
/// The most bytes of a reason that is shown. The service gives no longer one.
const WHY: usize = 1024;

/// A name, a title or a place, for a line of Kokoro's. What a person could not see is `�`: they
/// should know that something is there.
pub(crate) fn name(text: &str) -> String {
    short(text, NAME)
}

/// One of our own reasons as a sentence. A name in it has to be a [`name`], as here the whole can
/// only be cut at its end.
pub(crate) fn sentence(text: &str) -> String {
    let text = short(text.trim(), WHY);
    let mut letters = text.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    ended(&first.chain(letters).collect::<String>())
}

/// A sentence that begins with `ours` and goes on with reasons from outside. Those can begin with a
/// name, so their first letters stay as they are.
pub(crate) fn because<'a>(ours: &str, whys: impl IntoIterator<Item = &'a str>) -> String {
    let whys = whys.into_iter().map(|why| short(why.trim(), WHY));
    let whys: Vec<_> = whys
        .map(|why| why.trim_end_matches('.').to_owned())
        .collect();
    ended(&format!("{ours}: {}", whys.join("; ")))
}

fn ended(text: &str) -> String {
    let end = if text.ends_with(['.', '!', '?', '…']) {
        ""
    } else {
        "."
    };
    format!("{text}{end}")
}

/// A text of more than one line, without what a person could not see and what is no text.
fn visible(text: &str) -> String {
    // Without control characters first: one between two joiners would hide a long row from `seen`.
    let text = text.chars().filter_map(|c| match c {
        '\u{2028}' | '\u{2029}' => Some('\n'),
        c if c.is_control() && !matches!(c, '\n' | '\t') => None,
        c => Some(c),
    });
    seen(&text.collect::<String>()).collect()
}

/// The person's own words as they go, and whether anything was taken out of them. Words can be
/// pasted, and a model reads what the person does not see.
pub(crate) fn own(words: &str) -> (String, bool) {
    // Nobody misses the other half of a line break.
    let words = words.replace("\r\n", "\n");
    let goes = visible(&words);
    let taken = goes.chars().count() < words.chars().count();
    (goes, taken)
}

/// Whether there is nothing in it that a person sees.
pub(crate) fn is_blank(words: &str) -> bool {
    // `seen` never lets three joiners or selectors through, and none of what is unseen.
    let alone = |c: char| seen(&String::from_iter([c; 3])).count() < 3;
    let (words, _) = own(words);
    words.chars().all(|c| c.is_whitespace() || alone(c))
}

/// Adds the next piece of an answer, [`visible`]. It begins with its first letter. Where one piece
/// ends and the next begins makes no difference.
pub(crate) fn append(answer: &mut String, piece: &str) {
    // `seen` lets through two joiners in a row. So that a row over two pieces is no longer, it also
    // gets the last two characters that are there. It lets them through once more.
    let from = answer.char_indices().rev().nth(1).map_or(0, |(at, _)| at);
    let last = answer.get(from..).unwrap_or_default().to_owned();
    let both = visible(&[&last, piece].concat());
    answer.extend(both.chars().skip(last.chars().count()));
    if last.is_empty() {
        let blank = answer.len() - answer.trim_start().len();
        answer.drain(..blank);
    }
}

/// One line with at most `most` bytes. It ends in `…` if that is not all.
fn short(text: &str, most: usize) -> String {
    let is_odd = |c: char| c.is_control() || is_unseen(c) || matches!(c, '\u{2028}' | '\u{2029}');
    let line: String = text
        .chars()
        .map(|c| if is_odd(c) { '�' } else { c })
        .collect();
    let mut line: String = seen(&line).collect();
    if line.len() > most {
        line.truncate(line.floor_char_boundary(most - '…'.len_utf8()));
        line.push('…');
    }
    line
}
