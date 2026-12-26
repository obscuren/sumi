//! Short names for the things in a [`Context`](crate::Context), and for those that a model looks for.
//!
//! A name is `@`, three letters and a number, such as `@kqz12`. The letters are the tag. It is drawn at
//! random for each question, after the windows were read, and it occurs in no text that goes along. So
//! nobody who wrote a text in a window can know it, and a name of an earlier question is none of this
//! one. A model that repeats what it read makes no mark by that. It can still point at the wrong thing.

use std::collections::BTreeMap;
use std::fmt;

use sumi_exchange::semantics::Spot;
use sumi_proto::llm::is_unseen;

use crate::code::Code;

/// The letters of a tag, and how many tags there are.
const LETTERS: usize = 3;
const TAGS: usize = 26usize.pow(LETTERS as u32);
/// So often a tag is drawn before the question goes without names. A source that always gives the
/// same must not hold it up.
const DRAWS: usize = 100;
/// So many spaces before a name go with it, and so many names can be in one pair of brackets. Both
/// are limited, as an answer that is still growing is hidden from there on.
const SPACES: usize = 4;
const TOGETHER: usize = 8;

/// A thing that an answer points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    /// Its window, as a place in the list that [`Context::named`](crate::Context::named) got, or as
    /// [`Listed::window`](crate::Listed::window).
    pub window: usize,
    /// What it is in that window.
    pub spot: Spot,
}

/// The names of one question. Those of [`Context::named`](crate::Context::named) are only the ones that
/// stand in the text that goes. What was cut or had no room has none, so nothing can point at it.
///
/// It is empty if no name could be given. Then the answer is read without marks.
///
/// Its `Debug` tells how many there are. What they stand for has titles and texts.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Names {
    /// `@` and the tag.
    sign: String,
    things: BTreeMap<u32, Thing>,
}

impl fmt::Debug for Names {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Names({})", self.things.len())
    }
}

/// What has a name.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Thing {
    pub(crate) target: Target,
    /// What its lines call it.
    pub(crate) labels: Vec<String>,
}

impl Thing {
    fn is_called(&mut self, labels: &[&str]) {
        for label in labels {
            // As it was sent, and so as the model repeats it.
            let label: String = sumi_proto::llm::seen(label).collect();
            let label = label.trim();
            if !label.is_empty() && !self.labels.iter().any(|known| known == label) {
                self.labels.push(label.into());
            }
        }
    }
}

/// What the start of a text is, if that can be told already.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Look<T> {
    Yes(T),
    No,
    /// Only what comes next tells.
    More,
}

impl<T> Look<T> {
    /// At the end of the text. If the answer is over, nothing comes any more.
    pub(crate) fn at_end(ended: bool) -> Look<T> {
        if ended { Look::No } else { Look::More }
    }
}

/// The tag of the names of kept rows, such as `@rows1`.
const ROWS: &str = "@row";

impl Names {
    /// Names for things that come one by one, while a model [looks](crate::Looking) for them. Begin with new
    /// ones for each question.
    ///
    /// `others` are all texts that are known by now: the words of the person, the conversation and the titles
    /// of the windows. `None` if no tag could be drawn that is in none of them. What is read later can have
    /// it only by chance, as nobody who writes a text gets to see it before.
    ///
    /// Draw again if the names [`could_hold`](Names::could_hold) the code of the question.
    #[must_use]
    pub fn begin(others: &[&str], random: &mut dyn FnMut() -> [u8; LETTERS]) -> Option<Names> {
        let taken = others.iter().copied().chain([ROWS]);
        Some(Names {
            sign: ["@", &draw(taken, random)?].concat(),
            things: BTreeMap::new(),
        })
    }

    /// Whether these are from [`Names::begin`], so that a new thing can get a name.
    pub(crate) fn can_give(&self) -> bool {
        !self.sign.is_empty()
    }

    /// The name of this thing, such as `@kqz12`. It gets one if it has none yet.
    pub fn name(&mut self, target: Target) -> String {
        self.called(target, &[])
    }

    /// The same for a thing that its line calls so.
    pub(crate) fn called(&mut self, target: Target, labels: &[&str]) -> String {
        let known = self.things.iter().find(|(_, thing)| thing.target == target);
        let number = known.map_or(self.things.len() as u32 + 1, |(number, _)| *number);
        let new = || Thing {
            target,
            labels: Vec::new(),
        };
        let thing = self.things.entry(number).or_insert_with(new);
        thing.is_called(labels);
        format!("{}{number}", self.sign)
    }

    /// The name of this thing, if it has one.
    pub(crate) fn of(&self, target: Target) -> Option<String> {
        let (number, _) = self
            .things
            .iter()
            .find(|(_, thing)| thing.target == target)?;
        Some(format!("{}{number}", self.sign))
    }

    /// The thing with this name. `None` if it is no name of this question, whoever wrote it.
    #[must_use]
    pub fn target(&self, name: &str) -> Option<Target> {
        match self.one(name, true) {
            Look::Yes((len, number)) if len == name.len() => Some(self.get(number)?.target),
            _ => None,
        }
    }

    /// Whether this text could hold one of these names. Ask it about words that the person typed after
    /// the names were made. If it says yes, make the [`Context`](crate::Context) again.
    #[must_use]
    pub fn clash(&self, text: &str) -> bool {
        let own = self.sign.as_bytes().get(1..);
        tags(text).any(|tag| own == Some(&tag))
    }

    /// Whether one of these names, with some number, has this code in it, as `@kqz2` has `KQZ2`. The result of
    /// a tool would come without that name then, and every call with it would be refused.
    #[must_use]
    pub fn could_hold(&self, code: &Code) -> bool {
        let tag = self.sign.trim_start_matches('@').to_ascii_uppercase();
        let ends = (0..tag.len()).filter_map(|from| tag.get(from..));
        // A code has four signs and a tag has three, so the last ones are of the number.
        let mut rests = ends.filter_map(|end| code.secret().strip_prefix(end));
        rests.any(|rest| rest.bytes().all(|sign| sign.is_ascii_digit()))
    }

    /// Whether nothing has a name. Then the answer gets no marks, and the model needs no
    /// [`RULES_WITH_NAMES`](crate::RULES_WITH_NAMES).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.things.is_empty()
    }

    pub(crate) fn get(&self, number: u32) -> Option<&Thing> {
        self.things.get(&number)
    }

    /// The names that `rest` begins with, together with the spaces before them and with brackets that
    /// hold nothing else but a comma between two and single spaces: how many bytes that is, and the
    /// number of each.
    pub(crate) fn starts(&self, rest: &str, ended: bool) -> Look<(usize, Vec<u32>)> {
        if self.things.is_empty() {
            return Look::No;
        }
        let bytes = rest.as_bytes();
        let mut at = row(bytes, b" ", SPACES);
        let close = match bytes.get(at) {
            None => return Look::at_end(ended),
            Some(b'(') => Some(&b')'),
            Some(b'[') => Some(&b']'),
            Some(b'@') => None,
            Some(_) => return Look::No,
        };
        if close.is_some() {
            at += 1;
            at += row(&bytes[at..], b" ", 1);
        }
        let mut found = Vec::new();
        loop {
            match self.one(&rest[at..], ended) {
                Look::Yes((len, number)) => {
                    at += len;
                    found.push(number);
                }
                Look::No => return Look::No,
                Look::More => return Look::More,
            }
            if close.is_none() {
                return Look::Yes((at, found));
            }
            at += row(&bytes[at..], b" ", 1);
            match bytes.get(at) {
                None => return Look::at_end(ended),
                Some(b',') if found.len() < TOGETHER => {
                    at += 1;
                    at += row(&bytes[at..], b" ", 1);
                }
                next if next == close => return Look::Yes((at + 1, found)),
                Some(_) => return Look::No,
            }
        }
    }

    /// The name that `rest` begins with: how long it is, and its number. The tag is in no text that
    /// went out, so the name counts whatever stands around it, also in a script without spaces. Only
    /// one more digit makes it another name.
    fn one(&self, rest: &str, ended: bool) -> Look<(usize, u32)> {
        if rest.len() < self.sign.len() && self.sign.starts_with(rest) {
            return Look::at_end(ended);
        }
        let Some(number) = rest.strip_prefix(&self.sign) else {
            return Look::No;
        };
        let longest = self.things.last_key_value();
        let longest = longest.map_or(0, |(number, _)| number.to_string().len());
        let digits = row(number.as_bytes(), b"0123456789", longest + 1);
        if digits > longest || number.starts_with('0') {
            return Look::No;
        }
        if !ended && digits == number.len() {
            return Look::More;
        }
        match number[..digits].parse() {
            Ok(n) if self.things.contains_key(&n) => Look::Yes((self.sign.len() + digits, n)),
            _ => Look::No,
        }
    }
}

/// How many bytes at the start are one of `these`, but no more than `most`.
pub(crate) fn row(bytes: &[u8], these: &[u8], most: usize) -> usize {
    let bytes = bytes.iter().take(most);
    bytes.take_while(|b| these.contains(b)).count()
}

/// Whether a person sees anything of `c`, if it is no control character. They do not see a joiner or
/// a selector either, though a text can need some.
pub(crate) fn shows(c: char) -> bool {
    let joins = matches!(c, '\u{200c}' | '\u{200d}' | '\u{fe0e}' | '\u{fe0f}')
        || matches!(c, '\u{180b}'..='\u{180d}' | '\u{180f}');
    !is_unseen(c) && !joins
}

/// All that could be a tag in this text, in small letters. It looks through characters that a person
/// does not see, and through joiners, as a model may leave them out.
fn tags(text: &str) -> impl Iterator<Item = [u8; LETTERS]> {
    text.match_indices('@').filter_map(|(at, sign)| {
        let mut letters = text[at + sign.len()..].chars().filter(|c| shows(*c));
        let mut tag = [0; LETTERS];
        for letter in &mut tag {
            let next = letters.next().filter(char::is_ascii_alphabetic)?;
            *letter = next.to_ascii_lowercase() as u8;
        }
        Some(tag)
    })
}

/// A tag that is in none of these texts, or `None` if there is none to be had.
pub(crate) fn draw<'a>(
    texts: impl Iterator<Item = &'a str>,
    random: &mut dyn FnMut() -> [u8; LETTERS],
) -> Option<String> {
    let place = |tag: [u8; LETTERS]| {
        let letters = tag.iter().map(|letter| usize::from(letter - b'a'));
        letters.fold(0, |place, letter| place * 26 + letter)
    };
    let mut taken = vec![false; TAGS];
    texts
        .flat_map(tags)
        .for_each(|tag| taken[place(tag)] = true);
    // Whoever fills a window with nearly all tags could guess the one that is left.
    if taken.iter().filter(|taken| **taken).count() > TAGS / 2 {
        return None;
    }
    let mut drawn = (0..DRAWS).map(|_| random().map(|byte| b'a' + byte % 26));
    let tag = drawn.find(|tag| !taken[place(*tag)])?;
    Some(tag.map(char::from).iter().collect())
}

/// The names of one window. The same thing has the same one wherever it stands.
#[derive(Clone, Debug, Default)]
pub(crate) struct Given {
    tag: String,
    numbers: BTreeMap<Spot, u32>,
}

impl Given {
    /// The name, or nothing for a thing that has none.
    pub(crate) fn name(&self, spot: Spot) -> String {
        let number = self.numbers.get(&spot);
        number.map_or_else(String::new, |number| format!("@{}{number}", self.tag))
    }
}

/// Gives the names while the text is written. The numbers go on over all windows.
pub(crate) struct Giving {
    names: Names,
    now: Given,
}

impl Giving {
    pub(crate) fn new(tag: String) -> Giving {
        Giving {
            names: Names {
                sign: format!("@{tag}"),
                things: BTreeMap::new(),
            },
            now: Given {
                tag,
                ..Given::default()
            },
        }
    }

    /// The name of a thing in the window at this place, which one of its lines calls so.
    pub(crate) fn name(&mut self, window: usize, spot: Spot, labels: &[&str]) -> String {
        let next = self.names.things.len() as u32 + 1;
        let number = *self.now.numbers.entry(spot).or_insert(next);
        let thing = self.names.things.entry(number).or_insert_with(|| Thing {
            target: Target { window, spot },
            labels: Vec::new(),
        });
        thing.is_called(labels);
        self.now.name(spot)
    }

    /// The names of the window that was just written. The next one begins.
    pub(crate) fn window(&mut self) -> Given {
        let next = Given {
            tag: self.now.tag.clone(),
            ..Given::default()
        };
        std::mem::replace(&mut self.now, next)
    }

    /// Only the names that stand in this text, which goes to the model.
    pub(crate) fn standing(mut self, text: &str) -> Names {
        let sign = [" ", &self.names.sign].concat();
        // A name is the last thing in its line. A line that ends in a text of an app ends in its
        // quotes.
        let ends = text.lines().filter_map(|line| line.rsplit_once(&sign));
        let mut standing = BTreeMap::new();
        for number in ends.filter_map(|(_, number)| number.parse().ok()) {
            if let Some(thing) = self.names.things.remove(&number) {
                standing.insert(number, thing);
            }
        }
        self.names.things = standing;
        self.names
    }
}

#[cfg(test)]
mod tests {
    use super::{Names, shows};
    use crate::code::Code;

    #[test]
    fn a_tag_that_could_become_the_code_is_known() {
        let could = |tag: &[u8; 3], code: &str| {
            // The letters are drawn from bytes, `a` from 0.
            let names = Names::begin(&[], &mut || tag.map(|letter| letter - b'a')).unwrap();
            assert!(names.sign.ends_with(str::from_utf8(tag).unwrap()));
            names.could_hold(&Code::kept(code).unwrap())
        };
        for (tag, code) in [(b"kqz", "KQZ2"), (b"akq", "KQ23"), (b"abk", "K234")] {
            assert!(could(tag, code), "{code}");
        }
        for (tag, code) in [
            (b"akq", "KQ2A"),
            (b"kqa", "KQZ2"),
            (b"kqz", "2KQZ"),
            (b"kqz", "K7QD"),
            (b"kab", "K234"),
        ] {
            assert!(!could(tag, code), "{code}");
        }
        assert!(!Names::default().could_hold(&Code::kept("K234").unwrap()));
    }

    #[test]
    fn a_joiner_or_a_selector_does_not_show() {
        for c in "a é名\t\n\0\u{85}\u{2028}\u{a0}\u{1f600}".chars() {
            assert!(shows(c), "{c:?}");
        }
        for c in "\u{200c}\u{200d}\u{fe0e}\u{fe0f}".chars() {
            assert!(!shows(c), "{c:?}");
        }
        // The selectors of Mongolian, and between them a character that `is_unseen` names.
        for c in '\u{180b}'..='\u{180f}' {
            assert!(!shows(c), "{c:?}");
        }
        for c in "\u{180a}\u{1810}\u{200b}\u{202e}".chars() {
            assert_eq!(shows(c), matches!(c, '\u{180a}' | '\u{1810}'), "{c:?}");
        }
    }
}
