//! What the parts of a paragraph are: code, a block of it, an item of a list.
use super::*;
use sumi_gfx::text::Set;

/// A number of a list has at most so many digits. A longer one is a year, or a price.
const DIGITS: usize = 3;

/// What a part of a paragraph is, see [`Node::spans`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Style {
    /// Code in a line of words, in letters of equal width.
    Code,
    /// Lines of code. They have their own ground, keep all their spaces and go on in the next line at
    /// any letter.
    Block,
    /// An item of a list. It begins a line, with nothing before it but spaces, and not within a block. Its
    /// other lines begin under its first word. If it starts with a number of up to three digits, a point
    /// and a space, that is its sign. Otherwise a `- ` is drawn before it, which is not in the text and in
    /// no copy.
    Item,
}
pub(super) type Spans = Rc<[(Range<usize>, Style)]>;

/// From here on the letters are set like this, up to the next run.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Run {
    start: usize,
    set: Set,
    /// The innermost item that they are in.
    item: Option<usize>,
}
/// An item of a list.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Item {
    /// Where its line starts.
    pub(super) line: usize,
    /// Where it starts itself, behind the spaces of that line.
    pub(super) start: usize,
    /// How long its number is, with the space behind it. Without one it has a sign.
    pub(super) number: usize,
    /// The item that its line is in.
    pub(super) around: Option<usize>,
}
/// The spans of a text that fit it, in the order of its letters.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct Parts {
    runs: Vec<Run>,
    items: Vec<Item>,
}
/// A span that goes on at the place that is looked at.
struct Open {
    end: usize,
    run: Run,
}
fn is_blank(b: u8) -> bool {
    matches!(b, b' ' | b'\t')
}
/// How long the number at the start of an item is, with the point and the space.
fn number(text: &str) -> usize {
    let digits = text.bytes().take(DIGITS + 1);
    let digits = digits.take_while(u8::is_ascii_digit).count();
    let is_one = (1..=DIGITS).contains(&digits) && text[digits..].starts_with(". ");
    if is_one { digits + 2 } else { 0 }
}
impl Parts {
    /// The spans can come from anywhere. Only the text up to `end` is shown. This goes once through the
    /// text and through the spans, however they lie in each other.
    pub(super) fn new(text: &str, end: usize, spans: &[(Range<usize>, Style)]) -> Self {
        let mut parts = Self::default();
        let mut open: Vec<Open> = Vec::new();
        // Where the last span starts, the line that is in, and the first letter of that line.
        let (mut last, mut line, mut word) = (0, 0, None);
        for (range, style) in spans {
            let Range { start, end: stop } = *range;
            if start < last || stop < start || text.get(range.clone()).is_none() {
                continue;
            }
            let before = text[last..start].rfind('\n').map(|at| last + at + 1);
            if let Some(start) = before {
                (line, word) = (start, None)
            }
            last = start;
            parts.close(&mut open, start, end);
            let around = open.last().map_or(Run::default(), |open| open.run);
            // Two that cross cannot be told apart from two that lie in each other.
            if open.last().is_some_and(|open| stop > open.end) || start > end {
                continue;
            }
            // What is cut off can still have begun.
            let stop = stop.min(end);
            let mut run = Run { start, ..around };
            match style {
                Style::Item => {
                    let word = *word.get_or_insert_with(|| {
                        let blank = text[line..].bytes().take_while(|b| is_blank(*b));
                        line + blank.count()
                    });
                    let taken = parts.items.last().is_some_and(|item| item.line == line);
                    // Its own spaces can belong to a block that begins with it.
                    if start > word || taken || run.set == Set::Block {
                        continue;
                    }
                    parts.items.push(Item {
                        line,
                        start,
                        number: number(&text[start..stop]),
                        around: run.item,
                    });
                    run.item = Some(parts.items.len() - 1)
                }
                Style::Code => run.set = run.set.max(Set::Code),
                Style::Block => run.set = Set::Block,
            }
            // In code a number is code.
            if run.set != Set::Text
                && let Some(item) = parts.items.last_mut()
                && start < item.start + item.number
                && start < stop
            {
                item.number = 0
            }
            if start < stop {
                parts.run(run, end);
                open.push(Open { end: stop, run })
            }
        }
        parts.close(&mut open, end, end);
        parts
    }
    /// The spans that end up to here are over, and what is around them goes on.
    fn close(&mut self, open: &mut Vec<Open>, at: usize, end: usize) {
        while let Some(last) = open.pop_if(|open| open.end <= at) {
            let around = open.last().map_or(Run::default(), |open| open.run);
            let run = Run {
                start: last.end,
                ..around
            };
            self.run(run, end)
        }
    }
    fn run(&mut self, run: Run, end: usize) {
        // Else a piece more of the last part would look like another part.
        if run.start >= end {
            return;
        }
        self.runs.pop_if(|last| last.start == run.start);
        let last = self.runs.last().copied().unwrap_or_default();
        if (last.set, last.item) != (run.set, run.item) {
            self.runs.push(run)
        }
    }
    /// Up to where another text with the same letters looks the same with its parts.
    pub(super) fn alike(&self, other: &Self) -> usize {
        fn first<T: PartialEq>(a: &[T], b: &[T], start: impl Fn(&T) -> usize) -> usize {
            let same = a.iter().zip(b).take_while(|(a, b)| a == b).count();
            let starts = [a.get(same), b.get(same)].into_iter().flatten().map(start);
            starts.min().unwrap_or(usize::MAX)
        }
        let runs = first(&self.runs, &other.runs, |run| run.start);
        runs.min(first(&self.items, &other.items, |item| item.line))
    }
    fn run_at(&self, at: usize) -> Run {
        let begun = self.runs.partition_point(|run| run.start <= at);
        let last = begun.checked_sub(1).map(|last| self.runs[last]);
        last.unwrap_or_default()
    }
    pub(super) fn set(&self, at: usize) -> Set {
        self.run_at(at).set
    }
    /// The innermost item that a place is in.
    pub(super) fn item_around(&self, at: usize) -> Option<usize> {
        self.run_at(at).item
    }
    /// The item whose line starts here.
    pub(super) fn item_on(&self, line: usize) -> Option<&Item> {
        let at = self.items.binary_search_by_key(&line, |item| item.line);
        at.ok().map(|at| &self.items[at])
    }
    pub(super) fn item(&self, at: usize) -> &Item {
        &self.items[at]
    }
    /// How the bytes in this range are set, each with where that begins. The first is there also if it
    /// begins before.
    pub(super) fn sets(&self, range: Range<usize>) -> impl Iterator<Item = (usize, Set)> {
        let begun = self.runs.partition_point(|run| run.start <= range.start);
        let first = (range.start, self.set(range.start));
        let more = self.runs[begun..].iter();
        let more = more.take_while(move |run| run.start < range.end);
        std::iter::once(first).chain(more.map(|run| (run.start, run.set)))
    }
}
