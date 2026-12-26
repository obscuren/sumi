//! What the assistant knows about itself. All programs send the same words, so that it is the same one
//! everywhere.

use sumi_proto::llm::seen;

use crate::conversation::without_signs;
use crate::tools::Tools;

/// The name of the assistant. No other text has it written out.
pub const NAME: &str = "Kokoro";

/// What only the program can tell of the model.
#[derive(Clone, Copy, Debug)]
pub struct About<'a> {
    /// Where the model runs, as [`Place`](crate::Place) prints: `this computer` or
    /// `another computer (My Mac)`.
    pub place: &'a str,
    /// [`Model::called`](crate::Model::called).
    pub called: Option<&'a str>,
}

/// The first paragraph of the rules. [`Tools::rules`] begins with it. A program without tools sends it by
/// itself, and says after it what the person can do there.
#[must_use]
pub fn itself(about: &About<'_>, tools: Tools) -> String {
    let place = in_line(about.place);
    let called = about.called.map(in_line).filter(|name| !name.is_empty());
    let called = called.map_or(String::new(), |name| format!(", {name},"));
    let can = if tools.is_empty() {
        "You have no tools here. You see no screen, no window and no file, only what is in the messages."
    } else {
        "You can do what your tools do, and nothing else. You see no screen, only what a tool gives you. \
         You remember this conversation until the user starts a new one, and nothing after that."
    };
    format!(
        "You are {NAME}, the assistant of Sumi, the operating system of this computer. You are part of Sumi. \
         Your words come from a language model{called} that runs on {place}. {can}"
    )
}

/// A name that the administrator gave, as a part of our line. The system text goes as it is, so this
/// takes out what could end the line, cannot be seen, or is a server's sign.
fn in_line(text: &str) -> String {
    let text: String = seen(text)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let words: Vec<_> = text.split_whitespace().collect();
    without_signs(words.join(" "))
}

/// The date and the time where the person is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Date<'a> {
    /// 1 to 9999.
    pub year: i64,
    /// 1 to 12.
    pub month: u8,
    /// 1 to 31.
    pub day: u8,
    /// 0 to 23.
    pub hour: u8,
    /// 0 to 59.
    pub minute: u8,
    /// `CET` or `Europe/Amsterdam`. It is left out if it has anything but letters, digits and `/_+-`.
    pub zone: &'a str,
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
/// From the day of 1 January of the year 1.
const DAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

/// The time as a sentence, or `None` if the clock is not set or the date is none.
///
/// It goes with each question, as a line that begins with `Sumi:` before the one that says that the rest is
/// the person's. It is not for the rules: those have to stay the same, so that a server need not read
/// everything again.
#[must_use]
pub fn now(clock: Option<Date<'_>>) -> Option<String> {
    let date = clock?;
    let Date {
        year,
        day,
        hour,
        minute,
        zone,
        ..
    } = date;
    let month = usize::from(date.month).checked_sub(1)?;
    let name = MONTHS.get(month)?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let february = if leap { 29 } else { 28 };
    let lengths = [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let is_date = (1..=9999).contains(&year) && (1..=lengths[month]).contains(&i64::from(day));
    if !is_date || hour > 23 || minute > 59 {
        return None;
    }
    let before = year - 1;
    let years = before * 365 + before / 4 - before / 100 + before / 400;
    let days = years + lengths[..month].iter().sum::<i64>() + i64::from(day) - 1;
    let weekday = DAYS[(days % 7) as usize];
    let is_zone = |b: u8| b.is_ascii_alphanumeric() || b"/_+-".contains(&b);
    let zone = match zone {
        "" => String::new(),
        zone if zone.len() <= 64 && zone.bytes().all(is_zone) => format!(", {zone}"),
        _ => String::new(),
    };
    Some(format!(
        "It is {weekday} {day} {name} {year}, {hour:02}:{minute:02}{zone}."
    ))
}
