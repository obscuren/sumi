//! Numbers in an answer that stand in no result.
//!
//! A model can add up wrongly, or make a number up. So whoever shows its answer can say which numbers it
//! worked out itself. This is a help and no proof: a true number with a false name is not found, and among
//! many numbers a wrong one can be the sum of two by chance.
//!
//! A line that is often wrong would teach people to ignore it. So what may be no claim, such as a date or the
//! place in a list, is left out.
//!
//! The numbers come from apps and models and can have any length. One that is too long is only compared, and
//! nothing here can leave its type. There can be hundreds of thousands of them too, so they are read one by one and
//! never collected.

use std::collections::BTreeMap;
use std::iter;
use std::ops::Range;

/// So many lines are told at most.
const LINES: usize = 20;
/// So many numbers of an answer are looked at, and so many that were told are taken in pairs. With more, nearly
/// every number is the sum of two.
const LOOKED_AT: usize = 400;
const PAIRED: usize = 400;
/// So many that were told are compared at once.
const AT_ONCE: usize = 4096;
/// So many with one `-` or `/` between them are read together. More than two are a name in any case.
const JOINED: usize = 16;
/// Numbers are counted in millionths. An app has at most 6 digits after the point.
const DIGITS: usize = 6;
const ONE: i128 = 1_000_000;
/// Up to this one everybody counts in the head, and a small number stands for many things.
const SMALL: i128 = 10 * ONE;
/// Nothing is made of a larger one, such as the number of a parcel or a card. It is only equal to itself.
const COUNTS: i128 = 1_000_000_000_000 * ONE;
/// Between thousands, besides `,` and `.`: a space, two that do not break, and two ways to write `'`.
const GAPS: [char; 5] = [' ', '\u{a0}', '\u{202f}', '\'', '\u{2019}'];
const MINUS: [char; 2] = ['-', '\u{2212}'];
const MONEY: [char; 4] = ['€', '$', '£', '¥'];
/// What can stand right beside a number without making it a name.
const CURRENCIES: &[&str] = &[
    "EUR", "USD", "GBP", "JPY", "CHF", "CNY", "SEK", "NOK", "DKK", "PLN", "CAD", "AUD", "INR",
];
const UNITS: &[&str] = &[
    "B", "kB", "KB", "MB", "GB", "TB", "KiB", "MiB", "GiB", "TiB", "mg", "g", "kg", "mm", "cm",
    "km", "ml", "kW", "kWh",
];
/// With one of these behind it, a number is another one than its digits say. `15k` is a word already.
const MANY: &[&str] = &[
    "thousand", "million", "millions", "billion", "billions", "trillion", "duizend", "miljoen",
    "miljard", "biljoen", "mln", "mio", "mrd", "bn",
];
/// So are these, but where the results have them as a unit: `m` is also metre.
const MANY_OR_UNIT: [&str; 2] = ["k", "m"];
/// These stand behind an hour.
const HOURS: &[&str] = &["uur", "u", "h", "am", "pm"];
/// Numbers that everybody knows, with the start of what they count.
const KNOWN: &[(&str, &str)] = &[
    ("24", "hour"),
    ("24", "uur"),
    ("24", "uren"),
    ("60", "minu"),
    ("60", "seco"),
    ("12", "month"),
    ("12", "maand"),
    ("52", "week"),
    ("52", "weken"),
    ("365", "day"),
    ("365", "dag"),
];
/// Between two days of one month.
const TO: &[&str] = &[
    "-", "\u{2013}", "to", "and", "or", "until", "tot", "en", "of", "t/m",
];
/// In English and Dutch. The short ones and those without one stand in both.
const MONTHS: &[&str] = &[
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
    "januari",
    "februari",
    "maart",
    "mei",
    "juni",
    "juli",
    "augustus",
    "oktober",
    "jan",
    "feb",
    "mar",
    "mrt",
    "apr",
    "jun",
    "jul",
    "aug",
    "sep",
    "sept",
    "oct",
    "okt",
    "nov",
    "dec",
];

/// The numbers in the answer that the model has from nowhere, as they stand there, each once.
///
/// `told` is all that it could know: the results, the words of the person, and what else it was told, such as
/// the date. A number is fine if it stands there, or if it is the sum, the difference or the share in percent
/// of two that do, at as many digits as the answer shows. `1,310.00` and `1.310,00` are the same, and
/// `265,000` can stand for `264,670.00`.
///
/// Numbers up to 10 do not count, and neither do those in a word, a name, a date, a time or `12 million`, nor
/// the place at the start of a line in a list. A number of more than 12 digits is only equal to itself, or the sum of two that
/// are shorter. If so many numbers were told that nearly each one is a sum of two, there are none.
///
/// ```
/// let told = ["1,000 rows, 428 match"];
/// assert!(sumi_ai::unfounded("428 match, and 572 do not.", &told).is_empty());
/// assert_eq!(sumi_ai::unfounded("They cost €257,142.00.", &told), ["€257,142.00"]);
/// ```
#[must_use]
pub fn unfounded(answer: &str, told: &[&str]) -> Vec<String> {
    let many = MANY_OR_UNIT.map(|word| Some(word).filter(|word| !is_unit(word, told)));
    let mut claims = claims(numbers(answer, many));
    let mut known = Vec::with_capacity(AT_ONCE);
    let mut pairs = [Way::Point, Way::Comma].map(ToPair::new);
    if claims.is_empty() {
        return Vec::new();
    }
    for (at, n) in told.iter().flat_map(|text| numbers(text, many)).enumerate() {
        for value in n.ways.iter().map(|(_, value)| value.is).chain(n.parts()) {
            known.push(value);
            if known.len() == AT_ONCE {
                compare(&mut claims, &mut known);
            }
        }
        for pairs in &mut pairs {
            pairs.add(at, &n);
        }
    }
    compare(&mut claims, &mut known);
    let pairs = pairs.map(ToPair::pairs);
    let [Some(point), Some(comma)] = pairs else {
        // Nobody can say then that a number is no sum.
        return Vec::new();
    };
    let is_known = |w: &Wanted| w.is_known || point.make(&w.value) || comma.make(&w.value);
    let is_fine = |claim: &Claim<'_>| {
        let are_two = !claim.parts.is_empty() && claim.parts.iter().all(is_known);
        are_two || claim.values.iter().any(is_known)
    };
    let wrong = claims.iter().filter(|claim| !is_fine(claim));
    wrong.take(LINES).map(|n| n.shown.to_owned()).collect()
}

/// A number of the answer that has to stand somewhere.
struct Claim<'a> {
    shown: &'a str,
    /// One of these,
    values: Vec<Wanted>,
    /// or all of these.
    parts: Vec<Wanted>,
}

struct Wanted {
    value: Value,
    /// It was told, or everybody knows it.
    is_known: bool,
}

/// The first of the answer, each once.
fn claims<'a>(numbers: impl Iterator<Item = Number<'a>>) -> Vec<Claim<'a>> {
    let mut all: Vec<Claim<'_>> = Vec::new();
    for n in numbers.filter(|n| n.counts) {
        if all.len() == LOOKED_AT {
            break;
        }
        let values = n.ways.iter().map(|(_, value)| *value);
        let is_same = |claim: &Claim<'_>| values.clone().eq(claim.values.iter().map(|w| w.value));
        if values.clone().all(|v| v.is.abs() <= SMALL) || all.iter().any(is_same) {
            continue;
        }
        let wanted = |value| Wanted {
            value,
            is_known: false,
        };
        let part = |is| Wanted {
            value: Value::whole(is),
            is_known: is <= SMALL,
        };
        all.push(Claim {
            shown: n.shown,
            values: values.clone().map(wanted).collect(),
            parts: n.parts().map(part).collect(),
        });
    }
    all
}

/// Looks for the claims among these that were told, and forgets these.
fn compare(claims: &mut [Claim<'_>], known: &mut Vec<i128>) {
    known.sort_unstable();
    let all = claims.iter_mut();
    let all = all.flat_map(|claim| claim.values.iter_mut().chain(&mut claim.parts));
    for wanted in all.filter(|wanted| !wanted.is_known) {
        wanted.is_known = wanted.value.is_among(known);
    }
    known.clear();
}

/// One value of a number, in millionths.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Value {
    is: i128,
    /// What its last digit counts. Of a round number that is the last one that is not 0.
    step: i128,
}

impl Value {
    fn whole(is: i128) -> Value {
        Value { is, step: ONE }
    }

    /// Whether it can be compared with more than itself.
    fn counts(&self) -> bool {
        self.is.abs() <= COUNTS
    }

    /// The least and the largest one that look like this if they are written with as many digits.
    fn range(&self) -> (i128, i128) {
        if !self.counts() {
            return (self.is, self.is);
        }
        (self.is - self.step / 2, self.is + self.step / 2)
    }

    /// Whether one of these, which are in order, looks like this. Without a minus sign it can also be a loss.
    fn is_among(&self, known: &[i128]) -> bool {
        let (from, to) = self.range();
        let has = |from: i128, to: i128| {
            let at = known.partition_point(|is| *is < from);
            known.get(at).is_some_and(|is| *is <= to)
        };
        has(from, to) || self.is > 0 && has(-to, -from)
    }
}

/// Which sign stands before the last digits.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    /// `1,310.00`
    Point,
    /// `1.310,00`
    Comma,
}

/// What can be made of two numbers that were told.
///
/// All are read in the same way, so no number is paired with itself in the other one.
struct Pairs {
    /// Each with the place of its number, in the order of the values. One value is here twice at most.
    all: Vec<(i128, usize)>,
}

/// Collects them. There are too many as soon as there are more than [`PAIRED`] values.
struct ToPair {
    way: Way,
    all: Option<Values>,
    /// Those of the lines that are about all rows. A row begins with two spaces.
    of_all_rows: Option<Values>,
}

type Values = BTreeMap<i128, Stands>;

/// Where a value stands.
#[derive(Default)]
struct Stands {
    first: Option<usize>,
    stands_twice: bool,
    in_rows: [Option<usize>; 2],
}

impl Stands {
    fn add(&mut self, at: usize, is_in_row: bool) {
        if is_in_row {
            if let Some(free) = self.in_rows.iter_mut().find(|place| place.is_none()) {
                *free = Some(at);
            }
        } else {
            self.stands_twice = self.first.is_some();
            self.first.get_or_insert(at);
        }
    }

    /// Two rows can have the same amount. What the lines above them say twice is one number.
    fn two(&self) -> impl Iterator<Item = usize> {
        let [one, other] = self.in_rows;
        let two = match self.first {
            Some(_) if self.stands_twice => [self.first, None],
            Some(_) => [self.first, one],
            None => [one, other],
        };
        two.into_iter().flatten()
    }
}

impl ToPair {
    fn new(way: Way) -> ToPair {
        ToPair {
            way,
            all: Some(Values::new()),
            of_all_rows: Some(Values::new()),
        }
    }

    fn add(&mut self, at: usize, n: &Number<'_>) {
        let Some(is) = n.paired(self.way).filter(|_| n.counts) else {
            return;
        };
        let of_all_rows = (!n.is_in_row).then_some(&mut self.of_all_rows);
        for set in iter::once(&mut self.all).chain(of_all_rows) {
            if let Some(values) = set {
                values.entry(is).or_default().add(at, n.is_in_row);
            }
            set.take_if(|values| values.len() > PAIRED);
        }
    }

    /// With too many only those that are about all rows, and `None` if these are too many as well.
    fn pairs(self) -> Option<Pairs> {
        let mut sets = [self.all, self.of_all_rows].into_iter().flatten();
        sets.find_map(|values| {
            let all = values.iter();
            let all = all.flat_map(|(is, stands)| stands.two().map(|at| (*is, at)));
            let all: Vec<_> = all.collect();
            (all.len() <= PAIRED).then_some(Pairs { all })
        })
    }
}

impl Pairs {
    /// Whether this looks like the sum, the difference or the share in percent of two.
    fn make(&self, v: &Value) -> bool {
        // `v` has at most 38 digits and `a` at most 18, so no sum of them leaves the type.
        let (from, to) = v.range();
        self.all.iter().any(|(a, at)| {
            let is_sum = self.has(from - a, to - a, *at);
            let is_loss = v.is > 0 && self.has(-to - a, -from - a, *at);
            let is_difference = self.has(a + from, a + to, *at);
            is_sum || is_loss || is_difference || self.is_share(v, *a, *at)
        })
    }

    /// Whether another one than that at `not` is in this range.
    fn has(&self, from: i128, to: i128, not: usize) -> bool {
        let first = self.all.partition_point(|(is, _)| *is < from);
        // If that is the one at `not`, the pair is found from the other one of it.
        let next = self.all.get(first);
        next.is_some_and(|(is, at)| *is <= to && *at != not)
    }

    /// Whether another one is so many percent of `whole`.
    fn is_share(&self, v: &Value, whole: i128, not: usize) -> bool {
        let (from, to) = v.range();
        if whole <= 0 || from <= 0 {
            return false;
        }
        let ends = (whole.checked_mul(from), whole.checked_mul(to));
        let (Some(least), Some(most)) = ends else {
            return false;
        };
        let all = 100 * ONE;
        self.has(least / all, most / all, not)
    }
}

struct Number<'a> {
    /// With its signs and units, if they are right beside it.
    shown: &'a str,
    /// More than one if it can be read in both ways. None if it is no number, such as `1.2.3`.
    ways: Vec<(Way, Value)>,
    digits: &'a str,
    /// It can be a claim, and is no part of a word, a name, a date or a time.
    counts: bool,
    is_in_row: bool,
}

impl Number<'_> {
    /// If it can also be more than one number: those between the spaces, or the parts of a date or version.
    fn parts(&self) -> impl Iterator<Item = i128> {
        inside(self.digits, self.ways.is_empty())
    }

    /// Its value for a sum with another one that is read in this way.
    ///
    /// `1,310` is always 1310 there: Sumi writes its numbers so, and 1.31 would make many wrong ones right.
    fn paired(&self, way: Way) -> Option<i128> {
        let is_plain = self.shown.contains(',') && self.ways.len() > 1;
        let way = if is_plain { Way::Point } else { way };
        let own = self.ways.iter().find(|(of, _)| *of == way);
        let (_, value) = own.or(self.ways.first())?;
        // Each result has a 1, so with it every count that is wrong by one would be right.
        (value.counts() && value.is != ONE).then_some(value.is)
    }
}

/// Those of [`MANY_OR_UNIT`] that stand for many.
type Many = [Option<&'static str>; 2];

/// Whether this stands behind a number in one of these texts.
fn is_unit(word: &str, texts: &[&str]) -> bool {
    let mut lines = texts.iter().flat_map(|text| text.lines());
    lines.any(|line| {
        let mut ends = places(line).map(|place| &line[place.end..]);
        ends.any(|after| {
            let rest = after.strip_prefix(is_gap);
            rest.is_some_and(|rest| first_word(rest) == word)
        })
    })
}

/// All numbers in a text, in their order.
fn numbers(text: &str, many: Many) -> impl Iterator<Item = Number<'_>> {
    text.lines()
        .flat_map(move |line| numbers_of_line(line, many))
}

fn numbers_of_line(line: &str, many: Many) -> impl Iterator<Item = Number<'_>> {
    let mut places = places(line).peekable();
    let is_in_row = line.starts_with("  ");
    // Whether the one before is a part of a date.
    let mut is_after_date = false;
    let mut is_first = true;
    let chains = iter::from_fn(move || {
        // Those with one `-` or `/` between them, such as a date or `428/5,000`.
        let mut chain = vec![places.next()?];
        while chain.len() < JOINED {
            let end = chain[chain.len() - 1].end;
            let is_joined = |next: &Range<usize>| matches!(&line[end..next.start], "-" | "/");
            let Some(next) = places.next_if(is_joined) else {
                break;
            };
            chain.push(next);
        }
        let last = chain.len() - 1;
        let end = chain[last].end;
        let parts: Vec<_> = chain.iter().map(|place| &line[place.clone()]).collect();
        let (before, after) = (&line[..chain[0].start], &line[end..]);
        let is_date = match parts[..] {
            [day] => {
                let next = places.peek();
                let next = next.map(|next| (&line[end..next.start], &line[next.end..]));
                is_in_date(before, day, after, next, is_after_date)
            }
            [from, to] => is_day(from) && is_day(to) && has_month(before, after),
            _ => false,
        };
        is_after_date = is_date;
        let near = Near::new(before, after);
        let is_no_claim = is_date
            || near.is_in_word
            || is_name(&parts)
            || parts.len() == 1 && is_known(parts[0], after, many)
            || is_first && is_place_in_list(before, parts[0], after);
        is_first = false;
        let number = |(at, digits): (usize, &&str)| {
            let start = if at == 0 { near.start } else { chain[at].start };
            let more = if at == last { near.more } else { 0 };
            let ways = ways(digits, at == 0 && near.is_less);
            Number {
                shown: &line[start..chain[at].end + more],
                digits: &line[chain[at].clone()],
                counts: !is_no_claim && !ways.is_empty(),
                ways,
                is_in_row,
            }
        };
        Some(parts.iter().enumerate().map(number).collect::<Vec<_>>())
    });
    chains.flatten()
}

/// Like [`unfounded`], for an answer that stopped early. Only a number at the very end
/// can still be growing, even when two amounts stand side by side.
#[must_use]
pub fn unfounded_in_part(answer: &str, told: &[&str]) -> Vec<String> {
    let line = answer.rsplit('\n').next().unwrap_or_default();
    let prefix = match places(line).last() {
        Some(last) if matches!(&line[last.end..], "" | "." | ",") => {
            &answer[..answer.len() - line.len() + last.start]
        }
        _ => answer,
    };
    unfounded(prefix, told)
}

/// Where the numbers of a line are, without their signs and units.
fn places(line: &str) -> impl Iterator<Item = Range<usize>> {
    let mut from = 0;
    iter::from_fn(move || {
        let at = line[from..].find(|c: char| c.is_ascii_digit())?;
        let start = from + at;
        from = start + length(&line[start..]);
        Some(start..from)
    })
}

/// How many bytes the number is that `text` begins with. A `.` or `,` is a part of it between two digits, and a gap
/// between thousands.
fn length(text: &str) -> usize {
    let digits = |text: &str| text.bytes().take_while(u8::is_ascii_digit).count();
    let first = digits(text);
    let mut len = first;
    // As in `1 554 297,50`.
    let gap = text[len..].chars().next().filter(|c| GAPS.contains(c));
    if let Some(gap) = gap.filter(|_| first <= 3 && !text.starts_with('0')) {
        while let Some(rest) = text[len..].strip_prefix(gap)
            && digits(rest) == 3
        {
            len += gap.len_utf8() + 3;
        }
    }
    while text[len..].starts_with(['.', ',']) && digits(&text[len + 1..]) > 0 {
        len += 1 + digits(&text[len + 1..]);
    }
    len
}

/// The ways to read this. None if it is no number, such as `1.2.3`, or if it is too long.
fn ways(digits: &str, is_less: bool) -> Vec<(Way, Value)> {
    let both = [Way::Point, Way::Comma].into_iter();
    if digits.contains(GAPS) {
        // The gaps are between the thousands, so another sign is before the last digits.
        let plain = digits.replace(GAPS, "");
        let sign = |way: &Way| plain.contains(way.signs().1);
        let way = both.clone().find(sign).unwrap_or(Way::Point);
        let is_one = plain.matches([',', '.']).count() < 2;
        let value = is_one.then(|| read(&plain, way, is_less)).flatten();
        return value.map(|value| (way, value)).into_iter().collect();
    }
    let ways = both.filter_map(|way| Some((way, read(digits, way, is_less)?)));
    let mut ways: Vec<_> = ways.collect();
    ways.dedup_by_key(|(_, value)| *value);
    ways
}

impl Way {
    /// That between the thousands, and that before the last digits.
    fn signs(self) -> (char, char) {
        match self {
            Way::Point => (',', '.'),
            Way::Comma => ('.', ','),
        }
    }
}

fn read(digits: &str, way: Way, is_less: bool) -> Option<Value> {
    let (thousands, point) = way.signs();
    let (whole, rest) = digits.split_once(point).unwrap_or((digits, ""));
    let mut groups = whole.split(thousands);
    let first = groups.next().unwrap_or_default();
    let is_whole = !whole.contains(thousands)
        || first.len() <= 3 && !first.starts_with('0') && groups.all(|group| group.len() == 3);
    if !is_whole || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let whole = whole.replace(thousands, "");
    // An app cannot have more digits after the point.
    let rest = &rest[..rest.len().min(DIGITS)];
    let all = format!("{whole}{rest:0<DIGITS$}");
    // At most 38 digits fit, and the largest one is still far from the end of the type.
    let is: i128 = all.parse().ok().filter(|_| all.len() < 39)?;
    // `265,000` is meant as a round number, but `5,000` and `12,300` can be exact.
    let zeros = whole.len() - whole.trim_end_matches('0').len();
    let is_round = rest.is_empty() && zeros >= 3 && whole.len() - zeros >= 3;
    let open = match is_round {
        true => DIGITS + zeros,
        false => DIGITS - rest.len(),
    };
    Some(Value {
        is: if is_less { -is } else { is },
        step: 10i128.checked_pow(open as u32)?,
    })
}

/// The numbers inside of something that can be more than one. `310 428` can be two side by side, and somebody can
/// ask about a year that is only in the name of a file.
fn inside(digits: &str, is_none: bool) -> impl Iterator<Item = i128> {
    let has_gaps = digits.contains(GAPS);
    let is_between = move |c: char| match has_gaps {
        true => GAPS.contains(&c),
        false => matches!(c, '.' | ','),
    };
    let parts = (has_gaps || is_none).then(|| digits.split(is_between));
    let parts = parts.into_iter().flatten();
    parts.filter_map(|part| Some(read(part, Way::Point, false)?.is))
}

/// What is right beside a number.
struct Near {
    /// Where it begins with its signs and units.
    start: usize,
    /// How many bytes of them are behind it.
    more: usize,
    is_less: bool,
    is_in_word: bool,
}

impl Near {
    fn new(before: &str, after: &str) -> Near {
        // From the inside out: `-`, then `€` or `EUR`, then `-` if there was none.
        let (rest, inner) = less(before);
        let word = last_word(rest);
        let mut is_in_word = false;
        let rest = if word.is_empty() {
            let near = rest.strip_suffix(is_gap).unwrap_or(rest);
            near.strip_suffix(MONEY).unwrap_or(rest)
        } else {
            is_in_word = !CURRENCIES.contains(&word);
            &rest[..rest.len() - word.len()]
        };
        let (rest, outer) = if inner { (rest, false) } else { less(rest) };
        let start = rest.len();
        is_in_word |= is_joined(rest.chars().rev());

        let word = first_word(after);
        let rest = if word.is_empty() {
            let near = after.strip_prefix(is_gap).unwrap_or(after);
            near.strip_prefix('%').unwrap_or(after)
        } else {
            is_in_word |= !CURRENCIES.contains(&word) && !UNITS.contains(&word);
            &after[word.len()..]
        };
        is_in_word |= is_joined(rest.chars());
        Near {
            start,
            more: after.len() - rest.len(),
            is_less: inner || outer,
            is_in_word,
        }
    }
}

/// The text without a minus sign at its end, and whether there was one. In `10-20` it is none, and at the start of a
/// line it can be the sign of a list.
fn less(text: &str) -> (&str, bool) {
    let rest = text.strip_suffix(MINUS).filter(|rest| {
        let is_free = |c: char| !c.is_alphanumeric() && !MINUS.contains(&c);
        rest.ends_with(is_free) && !rest.trim_end().is_empty()
    });
    rest.map_or((text, false), |rest| (rest, true))
}

/// Whether what follows makes one word with the number.
fn is_joined(mut next: impl Iterator<Item = char>) -> bool {
    let is_in_word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    match next.next() {
        Some('@') => true,
        // `Total:4712` is none, but `14:35` is.
        Some(':') => next.next().is_some_and(|c| c.is_ascii_digit()),
        // In `_4712_` they are only signs around it.
        Some('_' | '-' | '.' | '/') => is_in_word(next.next()),
        c => is_in_word(c),
    }
}

fn is_gap(c: char) -> bool {
    matches!(c, ' ' | '\u{a0}' | '\u{202f}')
}

fn first_word(text: &str) -> &str {
    let end = text.find(|c: char| !c.is_alphabetic());
    &text[..end.unwrap_or(text.len())]
}

fn last_word(text: &str) -> &str {
    &text[text.trim_end_matches(char::is_alphabetic).len()..]
}

fn is_plain(digits: &str) -> bool {
    digits.bytes().all(|b| b.is_ascii_digit())
}

/// Whether these, which have a `-` or `/` between them, are a date, a telephone number, two years or the like.
fn is_name(chain: &[&str]) -> bool {
    let [a, b] = chain else {
        return chain.len() > 2;
    };
    let is_year = |part: &str| part.len() == 4 && part.starts_with(['1', '2']);
    let is_part = |part: &str| is_plain(part) && (part.len() <= 2 || is_year(part));
    let is_code = |part: &str| part.len() > 1 && part.starts_with('0') && is_plain(part);
    is_code(a) || is_code(b) || is_part(a) && is_part(b)
}

/// `12 million`, a time, `24 hours` or `100 %`.
fn is_known(digits: &str, after: &str, many: Many) -> bool {
    let rest = after.trim_start_matches(is_gap);
    if digits == "100" && rest.starts_with('%') {
        return true;
    }
    // `12 M` is no metre.
    let is_large = first_word(rest) == "M";
    let word = first_word(rest).to_lowercase();
    let word = word.as_str();
    if is_large || MANY.contains(&word) || many.contains(&Some(word)) {
        return true;
    }
    let is_time = match digits.split_once('.') {
        Some((hour, minute)) => hour.len() <= 2 && minute.len() == 2 && is_plain(minute),
        None => digits.parse().is_ok_and(|hour: u32| hour <= 24),
    };
    let is_hour = HOURS.contains(&word) || rest.starts_with("o'") || rest.starts_with("o\u{2019}");
    let is_known = |(is, what): &(&str, &str)| *is == digits && word.starts_with(what);
    is_time && is_hour || KNOWN.iter().any(is_known)
}

fn is_day(digits: &str) -> bool {
    digits.len() <= 2 && digits.parse().is_ok_and(|day: u32| (1..=31).contains(&day))
}

/// Whether the name of a month is right before or after this.
fn has_month(before: &str, after: &str) -> bool {
    let is_month = |word: &str| MONTHS.iter().any(|month| month.eq_ignore_ascii_case(word));
    let is_between = |c: char| is_gap(c) || c == '.';
    is_month(last_word(before.trim_end_matches(is_between)))
        || is_month(first_word(after.trim_start_matches(is_between)))
}

/// Whether this is the day or the year beside the name of a month. `next` is what is between this and the next
/// number, and what is behind that one.
fn is_in_date(
    before: &str,
    digits: &str,
    after: &str,
    next: Option<(&str, &str)>,
    is_after_date: bool,
) -> bool {
    if is_day(digits) {
        // `14–16 November` and `November 14–16`
        let goes_on = next.is_some_and(|(between, after)| {
            TO.contains(&between.trim_matches(is_gap)) && has_month("", after)
        });
        let follows = is_after_date && before.ends_with('\u{2013}');
        return has_month(before, after) || goes_on || follows;
    }
    if digits.len() != 4 || !digits.starts_with(['1', '2']) || !is_plain(digits) {
        return false;
    }
    // `March, 2026` and `March 26, 2026`
    let gap = before.trim_end_matches(|c| is_gap(c) || matches!(c, '.' | ','));
    has_month(gap, "") || is_after_date && gap.ends_with(|c: char| c.is_ascii_digit())
}

/// Whether this is the number of a line in a list or table, as in `12. `, `12) `, `**12.** `, `#12 ` and `| 12 |`.
/// `before` is all of the line before it.
fn is_place_in_list(before: &str, digits: &str, after: &str) -> bool {
    if digits.len() > 3 || !is_plain(digits) || before.contains(char::is_alphanumeric) {
        return false;
    }
    let is_mark = |c: char| matches!(c, '*' | '_' | '\\');
    let rest = after.trim_start_matches(is_mark);
    let end = rest.strip_prefix(['.', ')']);
    let end = end.map(|rest| rest.trim_start_matches(is_mark));
    let cell = before.trim_end_matches(|c| is_mark(c) || is_gap(c));
    end.is_some_and(|rest| rest.starts_with(' '))
        || before.ends_with('#')
        || cell.ends_with('|') && rest.trim_start().starts_with('|')
}

#[cfg(test)]
mod tests;
