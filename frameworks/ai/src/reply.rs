//! An answer with its marks: what it points at, and what in it is code or a list.
//!
//! An answer comes from a model and can say anything. What is read here is only shown. It is read once,
//! from the front, and what is read stays as it is. Where only the next letters tell what something is,
//! the text ends before it until they come. That is never more than a few letters. The one thing that
//! is read a second time is a line with a `` ` `` that no other one follows.

use std::ops::Range;

use crate::names::{Look, Names, Target, row};

/// So many things of one window can be pointed at. An app takes no more.
const MARKS: usize = 64;
/// So deep a line can be indented and still begin a list or a block.
const INDENT: usize = 12;
/// The signs around a block: at least and at most so many.
const SIGNS: usize = 3;
const MOST_SIGNS: usize = 16;
/// The language of a block, on the line where it begins, is no longer.
const LANGUAGE: usize = 32;
/// So many spaces can follow the signs of a block on their line.
const AFTER: usize = 4;
/// A number of a list has at most so many digits.
const DIGITS: usize = 3;
/// A word that a mark covers has at most so many letters, and in a script without spaces fewer: there
/// a word cannot be told from the sentence.
const WORD: usize = 40;
const DENSE_WORD: usize = 4;

/// An answer as it is shown: the text, and what parts of it are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reply {
    /// The answer without the names, and without the signs of code and lists.
    pub text: String,
    /// What in the text is more than letters. They are sorted by where they begin.
    ///
    /// **They can lie in each other and cover the same letters**: a mark or code in an item, a mark
    /// over code. If two begin at the same letter, the one that holds the other comes first. One can
    /// also be empty, such as a mark without a word, a list item without a text, or a block that has
    /// just begun. Two never share only a part of their letters: a mark that would begin or end within
    /// code covers all of that code. Marks never share a letter.
    pub spans: Vec<Span>,
    /// What the answer points at, each thing once. The first one is mark number 1.
    pub marks: Vec<Target>,
}

/// A part of the text of a [`Reply`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    /// Its bytes in [`Reply::text`].
    pub range: Range<usize>,
    /// What it is.
    pub what: What,
}

/// What a [`Span`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    /// Code within a line.
    Code,
    /// Lines of code. The range has no line break at its end.
    Block,
    /// One item of a list, which is one line, or more if a block begins right after its sign. A number
    /// is a part of it. The sign of a list without numbers is not in the text.
    Item,
    /// The words for a thing that the answer points at, with the number of the mark. The number is
    /// shown before them.
    Mark(u16),
}

/// Reads an answer while it comes. Each piece costs the time for itself, however long the answer is.
///
/// Whoever shows an answer takes characters out first that must not be shown. The spans count the
/// bytes of what was pushed.
#[derive(Clone, Debug, Default)]
pub struct Reader {
    names: Names,
    reading: Reading,
}

impl Reader {
    /// For the answer to the question that these names went with.
    #[must_use]
    pub fn new(names: Names) -> Reader {
        Reader {
            names,
            reading: Reading::default(),
        }
    }

    /// The next piece of the answer. After [`Self::end`] nothing more is taken.
    pub fn push(&mut self, piece: &str) {
        self.reading.push(&self.names, piece);
    }

    /// The answer is over, whole or not. A name at its very end counts only now, as another digit
    /// could have come.
    pub fn end(&mut self) {
        self.reading.end(&self.names);
    }

    /// The answer so far. What could still become a name is not in it: neither letters nor a mark. A
    /// mark that is there stays, with its number. Only the text of a line can still change, if it has
    /// a `` ` `` that turns out to begin no code. Until then the rest of that line is code, and the
    /// names in it are letters.
    #[must_use]
    pub fn reply(&self) -> &Reply {
        &self.reading.reply
    }

    /// What was pushed, with the names in it. The next question gives it to
    /// [`Context::named`](crate::Context::named) as one of `others`, so that these names count no more.
    /// To the model an earlier answer goes without them.
    #[must_use]
    pub fn answer(&self) -> &str {
        &self.reading.answer
    }
}

/// Reads an answer that is there as a whole, or as far as it has come if it has not `ended`.
///
/// It reads all of it. For an answer that is growing, a [`Reader`] gives the same and reads only what
/// is new.
#[must_use]
pub fn read(answer: &str, names: &Names, ended: bool) -> Reply {
    let mut reading = Reading::default();
    reading.push(names, answer);
    if ended {
        reading.end(names);
    }
    reading.reply
}

#[derive(Clone, Debug)]
struct Reading {
    /// All that came, and how much of it is read.
    answer: String,
    at: usize,
    reply: Reply,
    ended: bool,
    begins: Begins,
    /// Where in the answer the line begins, or what follows a block on its line.
    row: usize,
    /// There were signs of a block within a line, which begin none. So signs without a language may be
    /// those that should end it, and they begin none either.
    loose: bool,
    /// Where the words of the line begin in the text. Those before `free` belong to a mark.
    line: usize,
    free: usize,
    /// A name stood where the words of the line begin, so the space after it goes.
    skip: bool,
    /// What has begun and has no end yet.
    item: Option<usize>,
    code: Option<Code>,
    block: Option<Block>,
}

/// What the next letter of the answer can begin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Begins {
    /// A list or a block.
    Line,
    /// A block, right after the sign of a list.
    Item,
    /// Neither, as it is within a line.
    Nothing,
}

/// Code within a line that has no end yet.
#[derive(Clone, Copy, Debug)]
struct Code {
    span: usize,
    /// Where it begins in the answer, after its sign.
    at: usize,
}

#[derive(Clone, Copy, Debug)]
struct Block {
    span: usize,
    signs: usize,
    line: Line,
}

/// Where in a block the next letter is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
    /// After the signs that begin it. The line break there is not a part of it.
    Signs,
    /// On the same line as these signs, which has code too. The block can also end on it.
    First,
    Other,
}

/// What a line begins with.
#[derive(Debug, PartialEq, Eq)]
enum Start {
    /// So many spaces, a sign that is not shown, and a number that is.
    Item {
        indent: usize,
        sign: usize,
        number: usize,
    },
    /// So many bytes that are not shown.
    Block {
        skip: usize,
        signs: usize,
        line: Line,
    },
}

impl Default for Reading {
    fn default() -> Reading {
        Reading {
            answer: String::new(),
            at: 0,
            reply: Reply::default(),
            ended: false,
            begins: Begins::Line,
            row: 0,
            loose: false,
            line: 0,
            free: 0,
            skip: false,
            item: None,
            code: None,
            block: None,
        }
    }
}

impl Reading {
    fn push(&mut self, names: &Names, piece: &str) {
        if !self.ended {
            self.answer.push_str(piece);
            self.go_on(names);
        }
    }

    fn end(&mut self, names: &Names) {
        self.ended = true;
        self.go_on(names);
        if self.code.is_some() {
            self.no_code();
            self.go_on(names);
        }
    }

    /// Reads as far as it can be told what is there.
    fn go_on(&mut self, names: &Names) {
        while self.at < self.answer.len() && self.step(names) {}
        // What has no end yet goes as far as the text.
        let open = [
            self.item,
            self.code.map(|code| code.span),
            self.block.map(|block| block.span),
        ];
        for span in open.into_iter().flatten() {
            self.close(span);
        }
    }

    /// Reads what is next. It gives `false` if that cannot be told yet, and only if the answer has not
    /// ended.
    fn step(&mut self, names: &Names) -> bool {
        if self.block.is_some() {
            return self.in_block();
        }
        if let Some(code) = self.code {
            self.in_code(code);
            return true;
        }
        let rest = &self.answer[self.at..];
        let what = match self.begins {
            Begins::Line => start(rest, self.loose, self.ended),
            Begins::Item => start_in_item(rest, self.loose, self.ended),
            Begins::Nothing => Look::No,
        };
        match what {
            Look::More => return false,
            Look::Yes(what) => {
                self.start(what);
                return true;
            }
            Look::No => self.begins = Begins::Nothing,
        }
        let skip = std::mem::take(&mut self.skip);
        match rest.as_bytes()[0] {
            b' ' if skip => self.at += 1,
            b' ' | b'(' | b'[' | b'@' => match names.starts(rest, self.ended) {
                Look::More => return false,
                Look::No => self.show(1),
                Look::Yes((len, numbers)) => {
                    self.at += len;
                    for number in numbers {
                        self.mark(names, number);
                    }
                    self.skip = self.reply.text.len() == self.line;
                }
            },
            b'`' => return self.sign(),
            b'\n' => {
                if let Some(item) = self.item.take() {
                    self.close(item);
                }
                self.loose |= odd_signs(&self.answer[self.row..self.at]);
                self.show(1);
                self.line = self.reply.text.len();
                self.row = self.at;
                self.begins = Begins::Line;
            }
            _ => {
                let special = [' ', '(', '[', '@', '`', '\n'];
                self.show(rest.find(special).unwrap_or(rest.len()));
            }
        }
        true
    }

    /// The next bytes of the answer are a part of the text.
    fn show(&mut self, len: usize) {
        let next = &self.answer[self.at..self.at + len];
        self.reply.text.push_str(next);
        self.at += len;
    }

    /// A new last span, which begins here. It gives its place.
    fn open(&mut self, what: What) -> usize {
        let here = self.reply.text.len();
        let range = here..here;
        self.reply.spans.push(Span { range, what });
        self.reply.spans.len() - 1
    }

    fn close(&mut self, span: usize) {
        self.reply.spans[span].range.end = self.reply.text.len();
    }

    fn start(&mut self, what: Start) {
        match what {
            Start::Item {
                indent,
                sign,
                number,
            } => {
                self.show(indent);
                self.at += sign;
                self.item = Some(self.open(What::Item));
                self.show(number);
                self.line = self.reply.text.len();
                self.begins = Begins::Item;
            }
            Start::Block { skip, signs, line } => {
                self.begins = Begins::Nothing;
                self.at += skip;
                let span = self.open(What::Block);
                self.block = Some(Block { span, signs, line });
            }
        }
    }

    /// At a `` ` `` that may begin code. Several in a row are letters.
    fn sign(&mut self) -> bool {
        let next = self.answer.as_bytes().get(self.at + 1);
        // The sign that ended the code before is not in the text.
        let in_a_row = self.answer[..self.at].ends_with('`') && self.reply.text.ends_with('`');
        match next {
            None if !self.ended && !in_a_row => return false,
            Some(next) if !in_a_row && *next != b'`' => {
                self.at += 1;
                self.code = Some(Code {
                    span: self.open(What::Code),
                    at: self.at,
                });
            }
            _ => self.show(1),
        }
        true
    }

    fn in_code(&mut self, code: Code) {
        let rest = &self.answer[self.at..];
        match rest.find(['`', '\n']) {
            Some(0) if rest.starts_with('`') => {
                self.close(code.span);
                self.code = None;
                self.at += 1;
            }
            Some(0) => self.no_code(),
            end => self.show(end.unwrap_or(rest.len())),
        }
    }

    /// The line is over and the code in it is not. So its sign is a letter, and the rest of the line is
    /// read again. It has no other such sign, so that happens once for each line.
    fn no_code(&mut self) {
        if let Some(code) = self.code.take() {
            // Nothing in code begins a span.
            if let Some(span) = self.reply.spans.pop() {
                self.reply.text.truncate(span.range.start);
            }
            self.reply.text.push('`');
            self.at = code.at;
        }
    }

    fn in_block(&mut self) -> bool {
        let Some(block) = &mut self.block else {
            return true;
        };
        let rest = &self.answer[self.at..];
        if let Some(next) = rest.strip_prefix('\n') {
            match end_of_block(next, block.signs, self.ended) {
                Look::More => return false,
                Look::Yes(len) => {
                    self.at += 1 + len;
                    self.end_block();
                }
                Look::No if block.line == Line::Signs => {
                    block.line = Line::Other;
                    self.at += 1;
                }
                Look::No => {
                    block.line = Line::Other;
                    self.show(1);
                }
            }
            return true;
        }
        let end = if block.line == Line::First {
            let signs = row(rest.as_bytes(), b"`", block.signs);
            if signs == block.signs {
                self.at += signs;
                self.end_block();
                return true;
            }
            if signs == rest.len() && !self.ended {
                return false;
            }
            match signs {
                0 => rest.find(['`', '\n']),
                signs => Some(signs),
            }
        } else {
            rest.find('\n')
        };
        self.show(end.unwrap_or(rest.len()));
        true
    }

    fn end_block(&mut self) {
        if let Some(block) = self.block.take() {
            self.close(block.span);
            self.line = self.reply.text.len();
            self.row = self.at;
        }
    }

    /// Here stood a name.
    fn mark(&mut self, names: &Names, number: u32) {
        let Some(thing) = names.get(number) else {
            return;
        };
        let Reply { text, spans, marks } = &mut self.reply;
        let from = self.line.max(self.free);
        self.free = text.len();
        let known = marks.iter().position(|target| *target == thing.target);
        let at = known.unwrap_or(marks.len());
        if known.is_none() {
            let window = marks.iter().filter(|m| m.window == thing.target.window);
            if window.count() >= MARKS {
                return;
            }
            marks.push(thing.target);
        }
        let words = covered(&text[from..], &thing.labels);
        let mut range = from + words.start..from + words.end;
        // Code that is only in part among the words belongs to them as a whole. All code after `from`
        // comes after the last mark and after the item, so no more is looked at.
        let codes = spans.iter().rev();
        for code in codes.take_while(|span| span.what == What::Code && span.range.end > from) {
            let Range { start, end } = code.range;
            if start < range.start && range.start < end && end < range.end {
                range.start = start;
            }
            if range.start < start && start < range.end && range.end < end {
                range.end = end;
            }
        }
        // No code that lies in it comes before it. An item holds its whole line, and the end of one that
        // is still open is not known here.
        let inside = |span: &Span| {
            let (start, end) = (span.range.start, span.range.end);
            let same = start == range.start && (start + 1..range.end).contains(&end);
            span.what != What::Item && (start > range.start || same)
        };
        let before = spans.iter().rposition(|span| !inside(span));
        // There are at most eight windows, so this is far below the limit of `u16`.
        let what = What::Mark(at as u16 + 1);
        spans.insert(before.map_or(0, |before| before + 1), Span { range, what });
    }
}

/// What the line begins with, if it is a list or a block.
fn start(rest: &str, loose: bool, ended: bool) -> Look<Start> {
    let bytes = rest.as_bytes();
    let indent = row(bytes, b" \t", INDENT);
    let line = &bytes[indent..];
    match line.first() {
        None => Look::at_end(ended),
        Some(b'`') => block(line, indent, loose, ended),
        Some(b'-' | b'*') => match line.get(1) {
            None => Look::at_end(ended),
            Some(b' ') => Look::Yes(Start::Item {
                indent,
                sign: 2,
                number: 0,
            }),
            Some(_) => Look::No,
        },
        Some(b'0'..=b'9') => {
            let digits = row(line, b"0123456789", DIGITS);
            match (line.get(digits), line.get(digits + 1)) {
                (None, _) | (Some(b'.'), None) => Look::at_end(ended),
                (Some(b'.'), Some(b' ')) => Look::Yes(Start::Item {
                    indent,
                    sign: 0,
                    number: digits + 2,
                }),
                _ => Look::No,
            }
        }
        Some(_) => Look::No,
    }
}

/// Whether a block begins right after the sign of a list.
fn start_in_item(rest: &str, loose: bool, ended: bool) -> Look<Start> {
    let bytes = rest.as_bytes();
    let indent = row(bytes, b" \t", INDENT);
    match bytes.get(indent) {
        None => Look::at_end(ended),
        Some(b'`') => block(&bytes[indent..], indent, loose, ended),
        Some(_) => Look::No,
    }
}

/// Whether the signs of a block stand in this part of a line an odd number of times, so that one of
/// them has no other.
fn odd_signs(line: &str) -> bool {
    let rows = line.split(|c| c != '`');
    rows.filter(|signs| signs.len() >= SIGNS).count() % 2 == 1
}

/// Whether a block begins on this line, which begins with a `` ` ``. One word after the signs is the
/// language and goes. If there is more, all of it is code: some models write a block on one line. If
/// signs before were `loose`, only those with a language and nothing else begin one.
fn block(line: &[u8], indent: usize, loose: bool, ended: bool) -> Look<Start> {
    let signs = row(line, b"`", MOST_SIGNS);
    match line.get(signs) {
        None => return Look::at_end(ended),
        Some(b'`') => return Look::No,
        Some(_) if signs < SIGNS => return Look::No,
        Some(_) => {}
    }
    let begins = |skip, line| Look::Yes(Start::Block { skip, signs, line });
    let letters = line[signs..].iter().take(LANGUAGE + 1);
    let word = letters.take_while(|b| !b.is_ascii_whitespace() && **b != b'`');
    let word = word.count();
    let after = signs + word;
    let spaces = row(&line[after..], b" \t\r", AFTER);
    if word <= LANGUAGE {
        match line.get(after + spaces) {
            None => return Look::at_end(ended),
            Some(b'\n') if word > 0 || !loose => {
                return begins(indent + after + spaces, Line::Signs);
            }
            Some(_) => {}
        }
    }
    if loose {
        return Look::No;
    }
    begins(indent + signs, Line::First)
}

/// Whether this line of a block, with nothing but signs, ends it. It gives how long the line is.
fn end_of_block(line: &str, signs: usize, ended: bool) -> Look<usize> {
    let bytes = line.as_bytes();
    let indent = row(bytes, b" \t", INDENT);
    let given = row(&bytes[indent..], b"`", MOST_SIGNS);
    let spaces = row(&bytes[indent + given..], b" \t\r", AFTER);
    let len = indent + given + spaces;
    match bytes.get(len) {
        None if !ended && (given >= signs || spaces == 0) => Look::More,
        None | Some(b'\n') if given >= signs => Look::Yes(len),
        _ => Look::No,
    }
}

/// The words at the end of a text that a mark covers: what a line of the window calls the thing, if it
/// stands there, else one word. If there is none it is empty, at the end.
fn covered(all: &str, labels: &[String]) -> Range<usize> {
    let quotes = |c| "\"'`*“”„‘’‚«»‹›「」『』".contains(c);
    let whole = all.trim_end();
    let bare = whole.trim_end_matches(quotes);
    for text in [whole, bare] {
        let starts = labels.iter().filter_map(|label| ending(text, label));
        if let Some(start) = starts.min() {
            return start..text.len();
        }
    }
    let text = all.trim_end_matches(|c| kind(c) == Kind::Other);
    // It does not begin with a sign that belongs to the letter before it.
    let word = text[word(text)..].trim_start_matches(is_sign);
    if word.is_empty() {
        return all.len()..all.len();
    }
    text.len() - word.len()..text.len()
}

/// Accents, and the signs of Thai, Lao, Burmese and Khmer that are drawn at the letter before them.
fn is_sign(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}')
        || matches!(c, '\u{e31}' | '\u{e34}'..='\u{e3a}' | '\u{e47}'..='\u{e4e}')
        || matches!(c, '\u{eb1}' | '\u{eb4}'..='\u{ebc}' | '\u{ec8}'..='\u{ece}')
        || matches!(c, '\u{102b}'..='\u{103e}' | '\u{17b6}'..='\u{17d3}' | '\u{17dd}')
}

/// Where `label` begins, if this text ends with it as a word of its own. Small and large letters are
/// the same.
fn ending(text: &str, label: &str) -> Option<usize> {
    let mut letters = text.char_indices().rev();
    let mut first = None;
    for wanted in label.chars().rev() {
        let (at, c) = letters.next()?;
        if c != wanted && !c.to_lowercase().eq(wanted.to_lowercase()) {
            return None;
        }
        first = Some((at, c));
    }
    let (at, c) = first?;
    let goes_on = |(_, before)| kind(c) == Kind::Letter && kind(before) == Kind::Letter;
    (!letters.next().is_some_and(goes_on)).then_some(at)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Letter,
    /// Of a script that has no spaces between words.
    Dense,
    Other,
}

fn kind(c: char) -> Kind {
    match c {
        // The ends of a sentence in the scripts below.
        '\u{964}' | '\u{965}' | '\u{104a}' | '\u{104b}' => Kind::Other,
        '\u{17d4}'..='\u{17d6}' | '\u{17d8}'..='\u{17da}' => Kind::Other,
        // Accents, and the scripts of India, where many signs of a word do not count as letters.
        '\u{300}'..='\u{36f}' | '\u{900}'..='\u{dff}' => Kind::Letter,
        // Thai and Lao, Burmese, Khmer.
        '\u{e47}'..='\u{e4e}' | '\u{ec8}'..='\u{ece}' => Kind::Dense,
        '\u{1000}'..='\u{109f}' | '\u{1780}'..='\u{17ff}' => Kind::Dense,
        _ if !c.is_alphanumeric() => Kind::Other,
        '\u{e00}'..='\u{eff}' => Kind::Dense,
        // Japanese and Chinese.
        '\u{3005}'..='\u{30ff}' | '\u{31f0}'..='\u{31ff}' | '\u{3400}'..='\u{9fff}' => Kind::Dense,
        '\u{f900}'..='\u{faff}' | '\u{ff66}'..='\u{ff9f}' | '\u{20000}'..='\u{3ffff}' => {
            Kind::Dense
        }
        _ => Kind::Letter,
    }
}

/// Where the last word begins. The text ends with a letter, or is empty.
fn word(text: &str) -> usize {
    let mut letters = text.char_indices().rev().peekable();
    let Some((mut start, last)) = letters.next() else {
        return 0;
    };
    let this = kind(last);
    let most = if this == Kind::Dense {
        DENSE_WORD
    } else {
        WORD
    };
    for _ in 1..most {
        let Some((at, c)) = letters.next() else { break };
        // `120.50` and `price-list` are one word.
        let joins = this == Kind::Letter && ".,-_'’:/".contains(c);
        let joins = joins && letters.peek().is_some_and(|(_, c)| kind(*c) == this);
        if kind(c) == this {
            start = at;
        } else if !joins {
            break;
        }
    }
    start
}

#[cfg(test)]
mod tests {
    use sumi_exchange::semantics::Spot;

    use super::*;
    use crate::names::Giving;

    /// Names from `@kqz1` on, one for each of these things: its window, and what its line calls it.
    fn names(things: &[(usize, &[&str])]) -> Names {
        let mut giving = Giving::new("kqz".into());
        let mut text = String::new();
        for (key, (window, labels)) in things.iter().enumerate() {
            text += &format!("  row {}\n", giving.name(*window, spot(key), labels));
        }
        giving.standing(&text)
    }

    fn spot(at: usize) -> Spot {
        Spot {
            node: 2,
            key: Some(at as u64 + 1),
        }
    }

    /// Twelve orders in the first window. The first two are called more than their number.
    fn orders() -> Names {
        let numbers: Vec<_> = (1042..1054).map(|n| n.to_string()).collect();
        let mut things: Vec<_> = numbers.iter().map(|n| vec![n.as_str()]).collect();
        things[0].extend(["North Paper", "Paper", "€ 120.00"]);
        things[1].extend(["Studio \"Ink\"", "北方纸业", "东海印刷公司"]);
        let things: Vec<_> = things.iter().map(|labels| (0, labels.as_slice())).collect();
        names(&things)
    }

    /// The keys of what is marked, in the order of the numbers.
    fn keys(reply: &Reply) -> Vec<u64> {
        reply.marks.iter().map(|m| m.spot.key.unwrap()).collect()
    }

    /// Each span with what it covers.
    fn spans(reply: &Reply) -> Vec<(What, &str)> {
        let spans = reply.spans.iter();
        spans
            .map(|span| (span.what, &reply.text[span.range.clone()]))
            .collect()
    }

    /// The text of a whole answer to the question about the orders, and its spans.
    #[track_caller]
    fn check(answer: &str, text: &str, expected: &[(What, &str)]) -> Reply {
        let names = orders();
        let reply = read(answer, &names, true);
        assert_eq!(reply.text, text, "{answer:?}");
        assert_eq!(spans(&reply), expected, "{answer:?}");
        sound(&reply);
        reply
    }

    /// What holds for every reply.
    #[track_caller]
    fn sound(reply: &Reply) {
        let mut around: Vec<&Range<usize>> = Vec::new();
        let mut before = 0;
        let mut marked = 0;
        for span in &reply.spans {
            assert!(reply.text.get(span.range.clone()).is_some(), "{reply:?}");
            assert!(span.range.start >= before, "{reply:?}");
            before = span.range.start;
            // Each lies in all those before it that are not over yet.
            while around.last().is_some_and(|last| last.end <= before) {
                around.pop();
            }
            if let Some(last) = around.last() {
                assert!(span.range.end <= last.end, "{reply:?}");
            }
            around.push(&span.range);
            if let What::Mark(number) = span.what {
                assert!((1..=reply.marks.len()).contains(&number.into()));
                assert!(span.range.start >= marked, "{reply:?}");
                marked = span.range.end;
            }
        }
        for (at, mark) in reply.marks.iter().enumerate() {
            assert!(!reply.marks[..at].contains(mark));
        }
    }

    use What::{Block, Code, Item, Mark};

    #[test]
    fn an_order_called_like_a_name_gives_no_mark() {
        // It is in the window and the model repeats it. The tag of the question is another one.
        let reply = check("Open: @a1 and @abc7.", "Open: @a1 and @abc7.", &[]);
        assert_eq!(reply.marks, []);
    }

    #[test]
    fn a_name_from_an_earlier_answer_stays_text() {
        let answer = "As I said, 1042 @xyz1 is open.";
        assert_eq!(check(answer, answer, &[]).marks, []);
    }

    #[test]
    fn an_address_is_no_name() {
        let answer = "Write to ink@paper.example or @studio.";
        check(answer, answer, &[]);
    }

    #[test]
    fn a_name_without_a_space_counts() {
        check(
            "North Paper@kqz1 is open",
            "North Paper is open",
            &[(Mark(1), "North Paper")],
        );
        check("1043@kqz2und", "1043und", &[(Mark(1), "1043")]);
        check(
            "订单是北方纸业@kqz2。",
            "订单是北方纸业。",
            &[(Mark(1), "北方纸业")],
        );
        check(
            "北方纸业@kqz2还没有付款",
            "北方纸业还没有付款",
            &[(Mark(1), "北方纸业")],
        );
        check(
            "它是东海印刷公司@kqz2",
            "它是东海印刷公司",
            &[(Mark(1), "东海印刷公司")],
        );
    }

    #[test]
    fn an_invented_name_stays_text() {
        for answer in [
            "1042 @kqz13",
            "1042 @kqz99",
            "1042 @kqz0",
            "1042 @kqz01",
            "1042 @kqz1234567890123456789012345678901234567890",
            "1042 @kqz",
            "1042 @KQZ1",
            "1042 @ kqz1",
            "1042 @kqz 1",
            "1042 @kqz٣",
            "(@kqz13)",
        ] {
            assert_eq!(check(answer, answer, &[]).marks, []);
        }
        // Without names nothing is one, and nothing is hidden.
        let none = Names::default();
        for answer in ["1042 @kqz1", "1042 (", "@"] {
            assert_eq!(read(answer, &none, false).text, answer);
            assert_eq!(read(answer, &none, true).marks, []);
        }
    }

    #[test]
    fn a_name_at_the_end_becomes_a_mark_when_the_answer_ended() {
        let names = orders();
        let growing = read("It is 1042 @kqz1", &names, false);
        assert_eq!(
            (growing.text.as_str(), keys(&growing)),
            ("It is 1042", vec![])
        );
        let ended = read("It is 1042 @kqz1", &names, true);
        assert_eq!((ended.text.as_str(), keys(&ended)), ("It is 1042", vec![1]));
        // One more digit makes it another one.
        let reply = read("It is 1052 @kqz11", &names, true);
        assert_eq!(keys(&reply), [11]);
        assert_eq!(keys(&read("It is 1042 @kqz1 ", &names, false)), [1]);
    }

    #[test]
    fn an_unfinished_name_is_hidden() {
        let names = orders();
        for end in [
            " ",
            " (",
            " [",
            " @",
            "@",
            " @k",
            " @kqz",
            " @kqz1",
            " (@kqz1",
            " (@kqz1, @kq",
            " ( ",
            " ( @kqz1 ",
            " ( @kqz1 , ",
            "   @kq",
        ] {
            let reply = read(&format!("Order{end}"), &names, false);
            assert_eq!(
                (reply.text.as_str(), reply.marks),
                ("Order", vec![]),
                "{end:?}"
            );
            // With the end it is read as it is.
            let reply = read(&format!("Order{end}"), &names, true);
            if !end.contains("@kqz1") {
                assert_eq!(reply.text, format!("Order{end}"));
            }
        }
        // These cannot become one any more.
        for end in ["@x", " @ka", " (a", " @kqz13 ", "@kqz123"] {
            let answer = format!("Order{end}");
            assert_eq!(
                read(&answer, &names, false).text.trim_end(),
                answer.trim_end()
            );
        }
    }

    #[test]
    fn a_mark_covers_the_label() {
        for (answer, text, words) in [
            ("Order 1042 @kqz1.", "Order 1042.", "1042"),
            (
                "Pay North Paper @kqz1 now",
                "Pay North Paper now",
                "North Paper",
            ),
            ("Pay NORTH paper @kqz1", "Pay NORTH paper", "NORTH paper"),
            ("“North Paper” @kqz1", "“North Paper”", "North Paper"),
            ("**North Paper** (@kqz1)", "**North Paper**", "North Paper"),
            (
                "Studio \"Ink\" [@kqz2]!",
                "Studio \"Ink\"!",
                "Studio \"Ink\"",
            ),
            ("It is € 120.00 @kqz1", "It is € 120.00", "€ 120.00"),
        ] {
            check(answer, text, &[(Mark(1), words)]);
        }
        // Code signs around it. The code comes first, as it is not in the mark.
        check(
            "Pay `North Paper` @kqz1.",
            "Pay North Paper.",
            &[(Code, "North Paper"), (Mark(1), "North Paper")],
        );
        check(
            "Pay North `Paper` @kqz1.",
            "Pay North Paper.",
            &[(Mark(1), "North Paper"), (Code, "Paper")],
        );
        check(
            "Pay `North` Paper @kqz1.",
            "Pay North Paper.",
            &[(Mark(1), "North Paper"), (Code, "North")],
        );
        // Code that is only in part in it makes it wider, on both sides.
        check(
            "Pay `North Paper`'s @kqz3 now",
            "Pay North Paper's now",
            &[(Mark(1), "North Paper's"), (Code, "North Paper")],
        );
        check(
            "Is x`a.` @kqz3",
            "Is xa.",
            &[(Mark(1), "xa."), (Code, "a.")],
        );
        check(
            "- `a b`c`d e`'s @kqz3",
            "a bcd e's",
            &[
                (Item, "a bcd e's"),
                (Code, "a b"),
                (Mark(1), "d e's"),
                (Code, "d e"),
            ],
        );
        check(
            "`Studio \"Ink` \" `x` @kqz2",
            "Studio \"Ink \" x",
            &[(Code, "Studio \"Ink"), (Code, "x"), (Mark(1), "x")],
        );
        // It can lie in code as a whole.
        check(
            "`run North Paper` @kqz1",
            "run North Paper",
            &[(Code, "run North Paper"), (Mark(1), "North Paper")],
        );
        // Not the end of a longer word.
        check(
            "The Newspaper @kqz1",
            "The Newspaper",
            &[(Mark(1), "Newspaper")],
        );
        check("Is it 91042 @kqz1", "Is it 91042", &[(Mark(1), "91042")]);
        // Two labels of the same length.
        let names = names(&[(0, &["North Paper", "South Paper"])]);
        for label in ["North Paper", "South Paper"] {
            let reply = read(&format!("Pay {label} @kqz1"), &names, true);
            assert_eq!(spans(&reply), [(Mark(1), label)]);
        }
    }

    #[test]
    fn a_label_is_known_as_the_model_got_it() {
        // What nobody can see did not go out, so it is not in the answer.
        let names = names(&[(0, &["North\u{200b} Paper ", "\u{200b}"])]);
        let reply = read("Pay North Paper @kqz1", &names, true);
        assert_eq!(spans(&reply), [(Mark(1), "North Paper")]);
    }

    #[test]
    fn without_the_label_it_covers_one_word() {
        for (answer, text, words) in [
            ("the first order @kqz1 is", "the first order is", "order"),
            ("the first order, @kqz1", "the first order,", "order"),
            ("for 1,120.50 € @kqz1", "for 1,120.50 €", "1,120.50"),
            ("the price-list: @kqz1", "the price-list:", "price-list"),
            ("wait...what @kqz1", "wait...what", "what"),
            (
                "the end. Cafe\u{301} @kqz1",
                "the end. Cafe\u{301}",
                "Cafe\u{301}",
            ),
            // Without spaces only a few letters, and never the whole sentence.
            ("这个订单还没有付款@kqz1", "这个订单还没有付款", "没有付款"),
            ("付款，订单@kqz1", "付款，订单", "订单"),
            ("订单1099@kqz1", "订单1099", "1099"),
            // Signs that belong to a letter do not end a word.
            ("यह हिन्दी @kqz1", "यह हिन्दी", "हिन्दी"),
            ("இது தமிழ் @kqz1", "இது தமிழ்", "தமிழ்"),
            ("भुगतान हिन्दी। @kqz1", "भुगतान हिन्दी।", "हिन्दी"),
            ("abc မြန်မာ@kqz1", "abc မြန်မာ", "န်မာ"),
            ("abc မြန်။@kqz1", "abc မြန်။", "မြန်"),
            ("abc ខ្មែ។@kqz1", "abc ខ្មែ។", "ខ្មែ"),
            ("abc ที่@kqz1", "abc ที่", "ที่"),
            // A mark does not begin with a sign of the letter before it.
            ("ก็ที่ดี@kqz1", "ก็ที่ดี", "ดี"),
            ("x!\u{301}ab @kqz1", "x!\u{301}ab", "ab"),
        ] {
            check(answer, text, &[(Mark(1), words)]);
        }
        let long = "x".repeat(100);
        check(&format!("{long} @kqz1"), &long, &[(Mark(1), &long[..40])]);
    }

    #[test]
    fn a_name_alone_covers_nothing() {
        for (answer, text) in [
            ("@kqz1", ""),
            ("@kqz1 is open", "is open"),
            ("(@kqz1) is open", "is open"),
            ("  @kqz1 is open", "is open"),
            ("Open:\n@kqz1\nPaid", "Open:\n\nPaid"),
            ("– @kqz1", "–"),
            ("!\u{301} @kqz1", "!\u{301}"),
            ("!\u{301}) @kqz1", "!\u{301})"),
        ] {
            let reply = check(answer, text, &[(Mark(1), "")]);
            assert_eq!(keys(&reply), [1]);
        }
        // It is where the name stood.
        assert_eq!(read("a\n– @kqz1", &orders(), true).spans[0].range, 5..5);
        // A word belongs to one mark.
        check(
            "1042 @kqz1 @kqz2 and 1044 @kqz3",
            "1042 and 1044",
            &[(Mark(1), "1042"), (Mark(2), ""), (Mark(3), "1044")],
        );
        check("- @kqz1 1042", "1042", &[(Item, "1042"), (Mark(1), "")]);
        check(
            "1. @kqz1 1042",
            "1. 1042",
            &[(Item, "1. 1042"), (Mark(1), "")],
        );
    }

    #[test]
    fn the_brackets_of_names_go() {
        check(
            "1042 and 1043 (@kqz1, @kqz2) are",
            "1042 and 1043 are",
            &[(Mark(1), "1043"), (Mark(2), "")],
        );
        check("1042 (see @kqz1)", "1042 (see)", &[(Mark(1), "see")]);
        check("1042 (@kqz1 open)", "1042 ( open)", &[(Mark(1), "1042")]);
        check("1042 (@kqz1]", "1042 (]", &[(Mark(1), "1042")]);
        // With spaces in them.
        check("Save 1042 ( @kqz1 ) x", "Save 1042 x", &[(Mark(1), "1042")]);
        check(
            "1042 [ @kqz1 , @kqz2 ].",
            "1042.",
            &[(Mark(1), "1042"), (Mark(2), "")],
        );
        check("1042 ( ) @kqz1", "1042 ( )", &[(Mark(1), "1042")]);
        // So many that they would be hidden for long do not count as one.
        let many = |count: usize| {
            let answer = format!("1042 ({}@kqz1) x", "@kqz1, ".repeat(count - 1));
            read(&answer, &orders(), true).text
        };
        assert_eq!(many(8), "1042 x");
        assert_eq!(many(9), format!("1042 ({}) x", ",".repeat(8)));
    }

    #[test]
    fn the_same_thing_has_one_number() {
        let reply = check(
            "1043 @kqz2, 1042 @kqz1, North Paper @kqz1, 1043 @kqz2",
            "1043, 1042, North Paper, 1043",
            &[
                (Mark(1), "1043"),
                (Mark(2), "1042"),
                (Mark(2), "North Paper"),
                (Mark(1), "1043"),
            ],
        );
        assert_eq!(keys(&reply), [2, 1]);
    }

    #[test]
    fn the_65th_mark_of_a_window_is_none() {
        let things: Vec<(usize, &[&str])> = (0..140).map(|at| (at % 2, &["x"][..])).collect();
        let names = names(&things);
        let answer: String = (1..=140).map(|n| format!("x{n} @kqz{n}, ")).collect();
        let reply = read(&answer, &names, true);
        sound(&reply);
        assert_eq!(reply.marks.len(), 128);
        for window in 0..2 {
            assert_eq!(
                reply.marks.iter().filter(|m| m.window == window).count(),
                64
            );
        }
        assert_eq!(reply.spans.len(), 128);
        assert!(!reply.text.contains('@') && reply.text.ends_with("x140, "));
        // One that has a number keeps it.
        let again = read(&(answer + "x1 @kqz1"), &names, true);
        assert_eq!(again.spans.last().unwrap().what, Mark(1));
    }

    #[test]
    fn code_and_lists_become_spans() {
        check("Type `ls -la` now", "Type ls -la now", &[(Code, "ls -la")]);
        check(
            "Open:\n- 1042 @kqz1\n* `b`\n  - c\n1. one\n12. two\nend",
            "Open:\n1042\nb\n  c\n1. one\n12. two\nend",
            &[
                (Item, "1042"),
                (Mark(1), "1042"),
                (Item, "b"),
                (Code, "b"),
                (Item, "c"),
                (Item, "1. one"),
                (Item, "12. two"),
            ],
        );
        check(
            "Run:\n```sh\nls\n\ncd /\n```\nDone",
            "Run:\nls\n\ncd /\nDone",
            &[(Block, "ls\n\ncd /")],
        );
        check("a\n  ```\n  x\n  ``` \nb", "a\n  x\nb", &[(Block, "  x")]);
        check("```rust\r\na\r\n```\r\nb", "a\r\nb", &[(Block, "a\r")]);
        // Four signs around three.
        check(
            "````\n```\nx\n```\n````",
            "```\nx\n```",
            &[(Block, "```\nx\n```")],
        );
        // On one line, as some models write it, and with more than a language.
        check("```ls -la``` ok", "ls -la ok", &[(Block, "ls -la")]);
        check("```ls```", "ls", &[(Block, "ls")]);
        check("```a b\nc\n```", "a b\nc", &[(Block, "a b\nc")]);
        check("```\n```\nx", "\nx", &[(Block, "")]);
        // These lines do not end it.
        check(
            "```\na\n``` b\n``\n                 ```\n```",
            "a\n``` b\n``\n                 ```",
            &[(Block, "a\n``` b\n``\n                 ```")],
        );
        // The words of a block belong to no mark after it.
        check(
            "```1042``` @kqz1",
            "1042",
            &[(Block, "1042"), (Mark(1), "")],
        );
    }

    #[test]
    fn a_block_in_a_list_ends() {
        // The item goes on to the end of the line after it.
        check(
            "- ```sh\n  ls\n  ```\nNow 1042 @kqz1 is open",
            "  ls\nNow 1042 is open",
            &[(Item, "  ls"), (Block, "  ls"), (Mark(1), "1042")],
        );
        check(
            "1.  ```\nls\n``` ok\n- b",
            "1. ls\n``` ok\n- b",
            &[(Item, "1. ls\n``` ok\n- b"), (Block, "ls\n``` ok\n- b")],
        );
        check(
            "2. ```ls``` lists @kqz1\n- b",
            "2. ls lists\nb",
            &[
                (Item, "2. ls lists"),
                (Block, "ls"),
                (Mark(1), "lists"),
                (Item, "b"),
            ],
        );
        // Nothing else begins there.
        check("- - a\n-   b", "- a\n  b", &[(Item, "- a"), (Item, "  b")]);
        check("- ", "", &[(Item, "")]);
        check("- `a`", "a", &[(Item, "a"), (Code, "a")]);
    }

    /// Signs behind other words begin no block. Those that end it later would begin one, and the
    /// rest of the answer would be code.
    #[test]
    fn signs_within_a_line_take_no_answer() {
        for before in [
            "Run: ```sh",
            "> ```",
            "a ``` b",
            "1) ```sh",
            "a ```b``` ```",
        ] {
            let answer =
                format!("{before}\nls\n```\nNow 1042 @kqz1 is open\n``` \nx\n``` ok\n1043 @kqz2");
            let text = answer.replace(" @kqz1", "").replace(" @kqz2", "");
            check(&answer, &text, &[(Mark(1), "1042"), (Mark(2), "1043")]);
        }
        // One with a language can only begin a block.
        check(
            "Run: ```sh\nls\n```\n```sh\nls\n```\n1042 @kqz1",
            "Run: ```sh\nls\n```\nls\n1042",
            &[(Block, "ls"), (Mark(1), "1042")],
        );
        // If the signs end on their line, nothing is open.
        for before in [
            "Run ```ls``` now",
            "```ls``` now",
            "it`s",
            "```\n``` b\n```",
            "a `` b ` c",
            "x",
        ] {
            let reply = read(
                &format!("{before}\n```\nls\n```\n1042 @kqz1"),
                &orders(),
                true,
            );
            sound(&reply);
            let spans = spans(&reply);
            assert_eq!(
                spans[spans.len() - 2..],
                [(Block, "ls"), (Mark(1), "1042")],
                "{before}"
            );
        }
    }

    #[test]
    fn what_is_no_code_or_list_stays_as_it_came() {
        for answer in [
            "# Title\n**bold** and *it*\n| a | b |\n|---|---|\n---",
            "it`s\nfive o`clock",
            "a `` b ``x`` c",
            "-1 is less\n1.5 is more\n2026. was a year\n1) one\n+ a",
            "a ` ",
            "`",
            "``",
            "``````````````````````````x",
            "a - b * c 1. d",
            "a ``` b",
            "              - deep",
            "-",
            "12",
            "12.",
            "a\n   ",
        ] {
            check(answer, answer, &[]);
        }
        // Only the line with the sign is letters.
        check("a ` b\n`c`", "a ` b\nc", &[(Code, "c")]);
        check("`a``b`", "ab", &[(Code, "a"), (Code, "b")]);
    }

    #[test]
    fn a_name_in_a_block_stays_text() {
        check("`1042 @kqz1`", "1042 @kqz1", &[(Code, "1042 @kqz1")]);
        let reply = check(
            "```\n1042 @kqz1\n```\n1043 @kqz2",
            "1042 @kqz1\n1043",
            &[(Block, "1042 @kqz1"), (Mark(1), "1043")],
        );
        assert_eq!(keys(&reply), [2]);
        // A sign that begins no code hides no name.
        check(
            "it`s 1042 @kqz1\n1043 @kqz2",
            "it`s 1042\n1043",
            &[(Mark(1), "1042"), (Mark(2), "1043")],
        );
    }

    #[test]
    fn a_block_that_never_ends_shows_all_its_text() {
        check("a\n```sh\nls\n``", "a\nls\n``", &[(Block, "ls\n``")]);
        check("```\nx\n", "x\n", &[(Block, "x\n")]);
        check("```rust", "```rust", &[]);
        check("```ls -la", "ls -la", &[(Block, "ls -la")]);
        let long = format!("```\n{}", "- 1042 @kqz1 `a`\n".repeat(1000));
        assert_eq!(read(&long, &orders(), true).text, long[4..]);
    }

    /// Numbers for a test, always the same.
    fn numbers() -> impl FnMut(usize) -> usize {
        let mut seed = 1u64;
        move |below| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize % below
        }
    }

    /// A random answer out of these parts.
    fn random(next: &mut impl FnMut(usize) -> usize, parts: &[&str]) -> String {
        (0..next(30)).map(|_| parts[next(parts.len())]).collect()
    }

    const PARTS: [&str; 38] = [
        "'s",
        "- ```sh\n",
        "\n```\n",
        "( @kqz5 )",
        " ",
        " ",
        "\n",
        "\n",
        "`",
        "```",
        "``",
        "- ",
        "* ",
        "1. ",
        "12",
        ".",
        "(",
        ")",
        "[",
        "]",
        ",",
        "@",
        "@k",
        "@kqz",
        "@kqz1",
        "@kqz2",
        "@kqz12",
        " @kqz3",
        "(@kqz4)",
        "@abc1",
        "z1",
        "1042",
        "North Paper",
        "北方纸业",
        "é",
        "\t",
        "\r\n",
        "\u{301}",
    ];

    /// The answer is cut at every place between two letters.
    #[test]
    fn marks_do_not_change_while_the_answer_grows() {
        let names = orders();
        let mut next = numbers();
        let fixed = [
            "- North Paper (@kqz1, @kqz2) `x @kqz3` it`s @kqz4\n```sh\nls @kqz5\n```\n北方纸业@kqz2 @kqz11",
            "```a `b` c``` @kqz1\n12. @kqz12@kqz1 é (@kqz3",
            "```\na\n``` b\n```  \n```sh x\n1\n   ``` \n2",
            "- ```sh\n  ls\n  ```\n1.   ``` x\n``` @kqz1\na ```sh ` @kqz2\n``` b\n```\n`a b`c @kqz3 ( @kqz4 , @kqz5 ) x",
            "1042 (@kqz1, @kqz2, @kqz1, @kqz2, @kqz1, @kqz2, @kqz1, @kqz2, @kqz1, @kqz2, @kqz1, @kqz2, @kqz1, @kqz2) x",
        ];
        let mut answers: Vec<_> = fixed.map(String::from).into();
        answers.extend((0..1500).map(|_| random(&mut next, &PARTS)));
        for answer in answers {
            let whole = read(&answer, &names, true);
            sound(&whole);
            let mut reader = Reader::new(names.clone());
            let mut marks = Vec::new();
            for (at, letter) in answer.char_indices() {
                reader.push(letter.encode_utf8(&mut [0; 4]));
                let end = at + letter.len_utf8();
                let reply = reader.reply();
                sound(reply);
                // It is the same in one piece as letter by letter.
                assert_eq!(
                    *reply,
                    read(&answer[..end], &names, false),
                    "{answer:?} {end}"
                );
                // Only more marks come.
                assert!(reply.marks.starts_with(&marks), "{answer:?} {end}");
                marks.clone_from(&reply.marks);
                // Only a little is not shown yet.
                assert!(end - reader.reading.at <= 100, "{answer:?} {end}");
            }
            reader.end();
            assert_eq!(*reader.reply(), whole, "{answer:?}");
            // Also in pieces of other sizes.
            let mut pieces = Reader::new(names.clone());
            let mut from = 0;
            for (at, _) in answer.char_indices() {
                if next(6) == 0 {
                    pieces.push(&answer[from..at]);
                    from = at;
                }
            }
            pieces.push(&answer[from..]);
            pieces.end();
            assert_eq!(*pieces.reply(), whole, "{answer:?}");
            assert!(whole.marks.starts_with(&marks), "{answer:?}");
            assert_eq!(reader.answer(), answer);
            // Nothing comes after the end.
            reader.push(" 1042 @kqz1 ");
            assert_eq!(*reader.reply(), whole);
        }
    }

    /// Whatever comes, and however much of it, what is not shown yet stays short.
    #[test]
    fn only_little_is_hidden() {
        let names = orders();
        let starts = [
            "",
            "a",
            "```",
            "```\n",
            "```sh\nx\n",
            "1042 @kqz",
            "(",
            "- ",
            "- ```",
            "a ```\n",
        ];
        let more = [
            " ", "\t", "`", "x", "1", "@", "(", "@kqz1", "@kqz1, ", "@kqz1,", "\r", "\n", "- ",
            ".", "@kqz1 , ", "( ",
        ];
        for start in starts {
            for more in more {
                let mut reader = Reader::new(names.clone());
                reader.push(start);
                for _ in 0..300 {
                    reader.push(more);
                    let hidden = reader.answer().len() - reader.reading.at;
                    assert!(hidden <= 100, "{start:?} {more:?} {hidden}");
                }
            }
        }
    }

    #[test]
    fn no_letter_is_lost() {
        let names = orders();
        let mut next = numbers();
        // Without names and signs an answer comes out as it went in.
        let plain = [
            " ",
            "\n",
            "a",
            "é",
            "北",
            "@",
            "@kq",
            "(",
            ")",
            "[",
            "]",
            ",",
            "**",
            "#",
            ".",
            "\t",
            "\u{200d}",
            "@studio",
            "x@",
            "👩‍👧",
            "\r\n",
            "|",
            "12",
            "\"",
        ];
        for _ in 0..3000 {
            let answer = random(&mut next, &plain);
            let reply = read(&answer, &names, true);
            assert_eq!(
                reply,
                Reply {
                    text: answer,
                    ..Reply::default()
                }
            );
        }
        // Of any other only names and signs go. The letters of a name are not looked at.
        let letters = |text: &str| -> String {
            let other = |c: &char| !" `-*()[],\r\n\t@kqz0123456789".contains(*c);
            text.chars().filter(other).collect()
        };
        let mut read_any = 0;
        for _ in 0..3000 {
            let answer = random(&mut next, &PARTS);
            // After three signs a word can be a language, which goes.
            if answer.contains("```") {
                continue;
            }
            read_any += 1;
            let reply = read(&answer, &names, true);
            assert_eq!(letters(&reply.text), letters(&answer), "{answer:?}");
        }
        assert!(read_any > 1000, "{read_any}");
    }

    /// If reading began again at each piece, or looked at all that follows for each sign, this would
    /// take hours.
    #[test]
    fn a_long_answer_costs_no_more_for_each_piece() {
        let names = orders();
        let lines = [
            "- 1042 @kqz1 `ls` (see @kqz2) it`s\n",
            "`a",
            "@kqz1",
            "`a`b @kqz1",
            "`a`",
            "```x``` ",
            "- ```\nx ```\n```\n",
            "(@kqz1, ",
            "``` `a ",
            " ",
            "12. ",
            "word ",
        ];
        for line in lines {
            let mut reader = Reader::new(names.clone());
            for _ in 0..50_000 {
                reader.push(line);
            }
            reader.end();
            sound(reader.reply());
            assert!(reader.reply().marks.len() <= 2);
            assert_eq!(*reader.reply(), read(reader.answer(), &names, true));
        }
    }
}
