//! The requests of `open`, and later of Files, on a connection to `appd`, and
//! the answers. A request holds the open file and its name. It never holds a
//! path, so a caller can only pass on access that it already has.
use super::{Error, Result};

/// The most apps in one [`Answer::Choose`].
pub const CHOICES: usize = 16;
pub const REQUEST_MAX: usize = 16 + 3 * TEXT;
pub const ANSWER_MAX: usize = 16 + TEXT + CHOICES * (1 + 3 * TEXT);
/// How long to wait for an answer, in nanoseconds. It is longer than the longest
/// request that ends well, which takes 150 s in `appd`:
/// - 5 s to look at the file (`opening::TIME`)
/// - 8 s to check the app (`STARTUP`, in `submit_chosen`)
/// - 121 s for the user to allow what it needs (`hold` in `authorize`)
/// - 8 s to check it again after that (`STARTUP`, in `current`)
/// - 8 s for it to start and answer (`STARTUP`, `hold` in `reviewed`)
pub const PATIENCE: u64 = 165_000_000_000;
/// A string after its length in one byte.
const TEXT: usize = 1 + 255;
const MIME: usize = 128;
const ANSWER: &[u8; 4] = b"SOA1";

/// The two folders that hold apps: `/applications` and `~/applications`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    System,
    Home,
}
/// An app by the name of its bundle, such as `Edit.app`. Without `origin`, it
/// must be in only one of the two folders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct App<'a> {
    pub origin: Option<Origin>,
    pub directory: &'a str,
}
/// What to do with the user's choice for the file's type.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Keep {
    /// Use it and leave it as it is.
    #[default]
    No,
    /// The app that opens the file now is the choice from now on.
    Always,
    /// Forget it and ask again.
    Forget,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request<'a> {
    /// Open the file that comes as the one handle.
    File {
        serial: u64,
        /// Without its folder. It decides the type and labels the document.
        name: &'a str,
        app: Option<App<'a>>,
        /// The type of the [`Choice`] that the user took.
        mime: Option<&'a str>,
        keep: Keep,
    },
    /// Start the app. One that runs only once is shown if it runs already.
    Start { serial: u64, app: App<'a> },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub origin: Origin,
    pub directory: String,
}
/// An app that can open the file, and as what.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub place: Place,
    pub name: String,
    pub mime: String,
}
/// Apps go by the name in their manifest, and `kind` is a type's name for people.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Opened {
        app: String,
        /// Why the choice could not be kept or forgotten as asked.
        unsaved: Option<String>,
    },
    /// Several apps can open it. `more`: there are others.
    Choose {
        apps: Vec<Choice>,
        more: bool,
        /// Why the old choice could not be forgotten as asked.
        unsaved: Option<String>,
    },
    /// Both folders have an app of this name.
    Ambiguous(Vec<Place>),
    /// No app opens this type.
    Nothing { kind: String },
    /// The type is unknown, so an app must be named.
    Unknown,
    /// The app does not open this type. `kind` is empty if the type is unknown.
    Unsupported { kind: String },
    /// Something is wrong with the app or the desktop's own files.
    Broken { reason: String },
    /// There is no such app.
    Missing,
    /// The file or the request is not allowed, or not now.
    Refused,
    /// The file or the app did not answer in time.
    Expired,
    /// The app may or may not have opened the file. Do not try again by itself.
    Uncertain,
    /// Too much is being opened at once.
    Busy,
    /// The app was built with an older SDK and cannot be given a file.
    Outdated { app: String },
    /// The app ended before it took the file. It may have crashed, or it may be
    /// too old to be given a file.
    Ended { app: String },
}

impl<'a> Request<'a> {
    pub const PREFIX: &'static [u8; 4] = b"SOP1";
    pub fn serial(&self) -> u64 {
        match self {
            Self::File { serial, .. } | Self::Start { serial, .. } => *serial,
        }
    }
    pub fn handles(&self) -> usize {
        usize::from(matches!(self, Self::File { .. }))
    }
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut w = Out::new(Self::PREFIX, self.serial())?;
        match *self {
            Self::File {
                name,
                app,
                mime,
                keep,
                ..
            } => {
                w.0.extend([1, keep as u8]);
                w.checked(name, file_name)?;
                w.app(app)?;
                match mime {
                    Some(mime) => w.checked(mime, media_type)?,
                    None => w.0.push(0),
                }
            }
            Self::Start { app, .. } => {
                w.0.push(2);
                w.app(Some(app))?;
            }
        }
        Ok(w.0)
    }
    pub fn decode(b: &'a [u8], handles: usize) -> Result<Self> {
        let (mut r, serial) = In::new(b, Self::PREFIX)?;
        let q = match r.byte()? {
            1 => Self::File {
                serial,
                keep: match r.byte()? {
                    0 => Keep::No,
                    1 => Keep::Always,
                    2 => Keep::Forget,
                    _ => return Err(Error::Invalid),
                },
                name: r.checked(file_name)?,
                app: r.app()?,
                mime: match r.text()? {
                    "" => None,
                    s if media_type(s) => Some(s),
                    _ => return Err(Error::Invalid),
                },
            },
            2 => Self::Start {
                serial,
                app: r.app()?.ok_or(Error::Invalid)?,
            },
            _ => return Err(Error::Invalid),
        };
        r.end()?;
        if handles != q.handles() {
            return Err(Error::Invalid);
        }
        Ok(q)
    }
}
impl Answer {
    /// Texts for people are cut to what fits, so that an app with a long name
    /// still gets an answer.
    pub fn encode(&self, serial: u64) -> Result<Vec<u8>> {
        let mut w = Out::new(ANSWER, serial)?;
        let plain = |w: &mut Out, kind| w.0.push(kind);
        let text = |w: &mut Out, kind, s: &str| {
            w.0.push(kind);
            w.text(s);
        };
        match self {
            Self::Opened { app, unsaved } => {
                w.0.push(1);
                w.reason(unsaved);
                w.text(app);
            }
            Self::Choose {
                apps,
                more,
                unsaved,
            } => {
                w.0.extend([2, (*more).into()]);
                w.reason(unsaved);
                w.count(apps.len())?;
                for a in apps {
                    w.place(&a.place)?;
                    w.text(&a.name);
                    w.checked(&a.mime, media_type)?;
                }
            }
            Self::Ambiguous(places) => {
                w.0.push(3);
                w.count(places.len())?;
                for p in places {
                    w.place(p)?;
                }
            }
            Self::Nothing { kind } => text(&mut w, 4, kind),
            Self::Unknown => plain(&mut w, 5),
            Self::Unsupported { kind } => text(&mut w, 6, kind),
            Self::Broken { reason } => text(&mut w, 7, reason),
            Self::Missing => plain(&mut w, 8),
            Self::Refused => plain(&mut w, 9),
            Self::Expired => plain(&mut w, 10),
            Self::Uncertain => plain(&mut w, 11),
            Self::Busy => plain(&mut w, 12),
            Self::Outdated { app } => text(&mut w, 13, app),
            Self::Ended { app } => text(&mut w, 14, app),
        }
        Ok(w.0)
    }
    /// The answer, and the serial of its request.
    pub fn decode(b: &[u8]) -> Result<(u64, Self)> {
        let (mut r, serial) = In::new(b, ANSWER)?;
        let answer = match r.byte()? {
            1 => Self::Opened {
                unsaved: r.reason()?,
                app: r.text()?.into(),
            },
            2 => Self::Choose {
                more: r.flag()?,
                unsaved: r.reason()?,
                apps: (0..r.count()?)
                    .map(|_| {
                        Ok(Choice {
                            place: r.place()?,
                            name: r.text()?.into(),
                            mime: r.checked(media_type)?.into(),
                        })
                    })
                    .collect::<Result<_>>()?,
            },
            3 => Self::Ambiguous((0..r.count()?).map(|_| r.place()).collect::<Result<_>>()?),
            4 => Self::Nothing {
                kind: r.text()?.into(),
            },
            5 => Self::Unknown,
            6 => Self::Unsupported {
                kind: r.text()?.into(),
            },
            7 => Self::Broken {
                reason: r.text()?.into(),
            },
            8 => Self::Missing,
            9 => Self::Refused,
            10 => Self::Expired,
            11 => Self::Uncertain,
            12 => Self::Busy,
            13 => Self::Outdated {
                app: r.text()?.into(),
            },
            14 => Self::Ended {
                app: r.text()?.into(),
            },
            _ => return Err(Error::Invalid),
        };
        r.end()?;
        Ok((serial, answer))
    }
}

/// A name in a folder. It may hold control characters, which `appd` replaces
/// before the app sees the name.
fn file_name(s: &str) -> bool {
    !s.is_empty() && !s.contains(['/', '\0'])
}
/// The same rule as for an app in `sumi_proto::app::control`.
fn bundle(s: &str) -> bool {
    s.strip_suffix(".app").is_some_and(|s| !s.is_empty())
        && !s.starts_with('.')
        && !s.contains(|c: char| c.is_control() || matches!(c, '/' | '\\'))
}
/// Whether `s` is a media type as Sumi writes one, such as `text/plain`.
pub fn media_type(s: &str) -> bool {
    s.len() <= MIME
        && s.split_once('/').is_some_and(|(a, b)| {
            [a, b].iter().all(|v| {
                !v.is_empty()
                    && v.bytes().all(|c| {
                        c.is_ascii_lowercase() || c.is_ascii_digit() || b".+-_".contains(&c)
                    })
            })
        })
}

struct Out(Vec<u8>);
impl Out {
    fn new(prefix: &[u8; 4], serial: u64) -> Result<Self> {
        if serial == 0 {
            return Err(Error::Invalid);
        }
        Ok(Self([&prefix[..], &serial.to_le_bytes()].concat()))
    }
    fn text(&mut self, s: &str) {
        let s = &s[..s.floor_char_boundary(TEXT - 1)];
        self.0.push(s.len() as u8);
        self.0.extend(s.as_bytes());
    }
    fn reason(&mut self, s: &Option<String>) {
        self.0.push(s.is_some().into());
        if let Some(s) = s {
            self.text(s);
        }
    }
    fn checked(&mut self, s: &str, valid: fn(&str) -> bool) -> Result<()> {
        if s.len() >= TEXT || !valid(s) {
            return Err(Error::Invalid);
        }
        self.text(s);
        Ok(())
    }
    fn count(&mut self, n: usize) -> Result<()> {
        if !(1..=CHOICES).contains(&n) {
            return Err(Error::Invalid);
        }
        self.0.push(n as u8);
        Ok(())
    }
    fn origin(&mut self, origin: Option<Origin>) {
        self.0.push(match origin {
            None => 1,
            Some(Origin::System) => 2,
            Some(Origin::Home) => 3,
        });
    }
    fn app(&mut self, app: Option<App<'_>>) -> Result<()> {
        let Some(app) = app else {
            self.0.push(0);
            return Ok(());
        };
        self.origin(app.origin);
        self.checked(app.directory, bundle)
    }
    fn place(&mut self, place: &Place) -> Result<()> {
        self.origin(Some(place.origin));
        self.checked(&place.directory, bundle)
    }
}

struct In<'a>(&'a [u8]);
impl<'a> In<'a> {
    fn new(b: &'a [u8], prefix: &[u8; 4]) -> Result<(Self, u64)> {
        let mut r = Self(b.strip_prefix(prefix).ok_or(Error::Invalid)?);
        let serial = r.take(8)?.try_into().map_err(|_| Error::Invalid)?;
        match u64::from_le_bytes(serial) {
            0 => Err(Error::Invalid),
            serial => Ok((r, serial)),
        }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n).ok_or(Error::Invalid)?;
        self.0 = b;
        Ok(a)
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn flag(&mut self) -> Result<bool> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::Invalid),
        }
    }
    fn reason(&mut self) -> Result<Option<String>> {
        let given = self.flag()?;
        given.then(|| self.text().map(Into::into)).transpose()
    }
    fn count(&mut self) -> Result<usize> {
        let n = self.byte()?.into();
        (1..=CHOICES)
            .contains(&n)
            .then_some(n)
            .ok_or(Error::Invalid)
    }
    fn text(&mut self) -> Result<&'a str> {
        let n = self.byte()?.into();
        std::str::from_utf8(self.take(n)?).map_err(|_| Error::Invalid)
    }
    fn checked(&mut self, valid: fn(&str) -> bool) -> Result<&'a str> {
        self.text()
            .and_then(|s| valid(s).then_some(s).ok_or(Error::Invalid))
    }
    fn app(&mut self) -> Result<Option<App<'a>>> {
        let origin = match self.byte()? {
            0 => return Ok(None),
            1 => None,
            2 => Some(Origin::System),
            3 => Some(Origin::Home),
            _ => return Err(Error::Invalid),
        };
        Ok(Some(App {
            origin,
            directory: self.checked(bundle)?,
        }))
    }
    fn place(&mut self) -> Result<Place> {
        match self.app()? {
            Some(App {
                origin: Some(origin),
                directory,
            }) => Ok(Place {
                origin,
                directory: directory.into(),
            }),
            _ => Err(Error::Invalid),
        }
    }
    fn end(&self) -> Result<()> {
        self.0.is_empty().then_some(()).ok_or(Error::Invalid)
    }
}

#[cfg(test)]
mod tests;
