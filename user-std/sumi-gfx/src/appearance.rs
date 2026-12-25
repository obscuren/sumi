//! Session-owned appearance snapshots. Parsing has no filesystem access.
use std::rc::Rc;
pub use style::{Rgb, pointer};
use sumi_style as style;
mod cursor;
pub use cursor::Cursor;
#[cfg(test)]
mod tests;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Theme {
    pub paper: Rgb,
    /// The ground of a sheet that comes over the desktop, which is lighter than a window.
    pub sheet: Rgb,
    /// A box to type in on such a sheet.
    pub well: Rgb,
    pub ink: Rgb,
    pub face: Rgb,
    pub seal: Rgb,
    pub light: Rgb,
    pub shadow: Rgb,
    pub title: Rgb,
    pub title_text: Rgb,
    pub inactive: Rgb,
    pub inactive_text: Rgb,
    pub desk: Rgb,
    pub outline: Rgb,
    pub pressed: Rgb,
    pub ui_size: u8,
    pub mono_size: u8,
    /// Letters for a text that is read and not only looked at, such as an answer. It goes with
    /// `ui_size`: who wants larger letters gets them here too.
    pub reading_size: u8,
    pub spacing: u8,
}
impl Default for Theme {
    fn default() -> Self {
        Self::SYSTEM
    }
}
impl Theme {
    pub const SYSTEM: Self = Self {
        paper: style::PAPER,
        sheet: style::SHEET,
        well: style::WELL,
        ink: style::INK,
        face: style::FACE,
        seal: style::SEAL,
        light: style::BEVEL_LIGHT,
        shadow: style::BEVEL_SHADOW,
        title: style::TITLE_ACTIVE,
        title_text: style::TITLE_ACTIVE_TEXT,
        inactive: style::TITLE_INACTIVE,
        inactive_text: style::TITLE_INACTIVE_TEXT,
        desk: style::DESK,
        outline: style::OUTLINE,
        pressed: style::FACE_PRESSED,
        ui_size: style::FONT_UI_PX as u8,
        mono_size: style::FONT_MONO_PX as u8,
        reading_size: style::FONT_READING_PX as u8,
        spacing: style::SPACING_PX as u8,
    };
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Locale {
    tag: String,
}
impl Locale {
    pub fn parse(tag: &str) -> Option<Self> {
        let (lang, region) = tag
            .split_once('-')
            .map_or((tag, None), |(a, b)| (a, Some(b)));
        if !(2..=3).contains(&lang.len())
            || !lang.bytes().all(|c| c.is_ascii_lowercase())
            || region.is_some_and(|s| s.len() != 2 || !s.bytes().all(|c| c.is_ascii_uppercase()))
        {
            return None;
        }
        Some(Self {
            tag: tag.to_owned(),
        })
    }
    pub fn tag(&self) -> &str {
        &self.tag
    }
    fn language(&self) -> &str {
        self.tag.split_once('-').map_or(&self.tag, |t| t.0)
    }
    pub fn text<'a>(&self, key: &'a str, table: &[(&str, &str, &'a str)]) -> &'a str {
        for tag in [self.tag(), self.language(), "en"] {
            if let Some((_, _, s)) = table.iter().find(|(t, k, _)| *t == tag && *k == key) {
                return s;
            }
        }
        key
    }
    pub fn rtl(&self) -> bool {
        matches!(self.language(), "ar" | "he" | "fa" | "ur")
    }
    pub fn leading(&self, width: u32, item: u32, inset: u32) -> u32 {
        let gap = width.saturating_sub(item);
        if self.rtl() {
            gap.saturating_sub(inset)
        } else {
            inset.min(gap)
        }
    }
    pub fn number(&self, n: i64) -> String {
        let digits = n.unsigned_abs().to_string();
        let sep = match self.language() {
            "nl" | "de" => '.',
            "fr" => '\u{202f}',
            _ => ',',
        };
        let mut s = if n < 0 {
            String::from("-")
        } else {
            String::new()
        };
        for (i, c) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                s.push(sep)
            }
            s.push(c)
        }
        s
    }
    pub fn time(&self, hour: u8, minute: u8) -> Option<String> {
        if hour > 23 || minute > 59 {
            return None;
        }
        Some(if self.tag == "en-US" {
            let period = if hour < 12 { "AM" } else { "PM" };
            format!("{}:{minute:02} {period}", (hour + 11) % 12 + 1)
        } else {
            format!("{hour:02}:{minute:02}")
        })
    }
    pub fn date(&self, year: u16, month: u8, day: u8) -> Option<String> {
        let leap =
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let last = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 => 28 + u8::from(leap),
            _ => return None,
        };
        if year == 0 || year > 9999 || day == 0 || day > last {
            return None;
        }
        Some(match self.tag() {
            "en-US" => format!("{month:02}/{day:02}/{year:04}"),
            "en-GB" | "fr-FR" => format!("{day:02}/{month:02}/{year:04}"),
            "nl-NL" => format!("{day:02}-{month:02}-{year:04}"),
            "de-DE" => format!("{day:02}.{month:02}.{year:04}"),
            _ => format!("{year:04}-{month:02}-{day:02}"),
        })
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Snapshot {
    pub session: u64,
    pub version: u16,
    pub revision: u64,
    pub theme: Theme,
    pub locale: Locale,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Stale,
    Invalid,
}
pub struct Appearance(Rc<Snapshot>);
#[derive(Debug, Eq, PartialEq)]
pub struct Changes {
    pub locale: bool,
    pub layout: bool,
    pub paint: bool,
}
impl Appearance {
    pub fn new(session: u64) -> Self {
        Self(Rc::new(Snapshot {
            session,
            version: 1,
            revision: 1,
            theme: Theme::SYSTEM,
            locale: Locale {
                tag: "en-US".into(),
            },
        }))
    }
    /// The caller supplies only the authenticated user's preference bytes.
    pub fn load(session: u64, settings: Option<&[u8]>) -> Self {
        let mut a = Self::new(session);
        if let Some(b) = settings
            && b.len() <= 1024
            && let Ok(text) = std::str::from_utf8(b)
        {
            let _ = a.update(session, 2, text);
        }
        a
    }
    pub fn snapshot(&self) -> Rc<Snapshot> {
        self.0.clone()
    }
    /// Replace the whole preference set. Session zero is the system default.
    pub fn update(&mut self, session: u64, revision: u64, text: &str) -> Result<Changes, Error> {
        if session == 0 || session != self.0.session || revision <= self.0.revision {
            return Err(Error::Stale);
        }
        if text.len() > 1024 {
            return Err(Error::Invalid);
        }
        let mut next = Self::new(session).0.as_ref().clone();
        next.revision = revision;
        let mut seen = std::collections::BTreeSet::new();
        for line in text.lines() {
            let (key, v) = line.split_once('=').ok_or(Error::Invalid)?;
            if !seen.insert(key) {
                return Err(Error::Invalid);
            }
            match key {
                "locale" => next.locale = Locale::parse(v).ok_or(Error::Invalid)?,
                "font" => {
                    next.theme.ui_size = v
                        .parse()
                        .ok()
                        .filter(|n| (10..=18).contains(n))
                        .ok_or(Error::Invalid)?;
                    let system = Theme::SYSTEM;
                    next.theme.reading_size =
                        next.theme.ui_size + (system.reading_size - system.ui_size)
                }
                "mono" => {
                    next.theme.mono_size = v
                        .parse()
                        .ok()
                        .filter(|n| (10..=24).contains(n))
                        .ok_or(Error::Invalid)?
                }
                "spacing" => {
                    next.theme.spacing = v
                        .parse()
                        .ok()
                        .filter(|n| (2..=10).contains(n))
                        .ok_or(Error::Invalid)?
                }
                "seal" if v.len() == 6 && v.bytes().all(|c| c.is_ascii_hexdigit()) => {
                    let [_, r, g, b] = u32::from_str_radix(v, 16)
                        .map_err(|_| Error::Invalid)?
                        .to_be_bytes();
                    if 299 * r as u32 + 587 * g as u32 + 114 * b as u32 > 125000 || r <= g || r <= b
                    {
                        return Err(Error::Invalid);
                    }
                    next.theme.seal = Rgb(r, g, b);
                }
                _ => return Err(Error::Invalid),
            }
        }
        let old = &self.0;
        let locale = next.locale != old.locale;
        let layout = locale
            || next.theme.ui_size != old.theme.ui_size
            || next.theme.mono_size != old.theme.mono_size
            || next.theme.spacing != old.theme.spacing;
        let paint = layout || next.theme != old.theme;
        self.0 = Rc::new(next);
        Ok(Changes {
            locale,
            layout,
            paint,
        })
    }
}
