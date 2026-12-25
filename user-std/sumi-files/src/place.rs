//! Where a file or folder is: a path from the root, as a file service takes it.
use crate::name::{self, Bad};
use sumi_proto::PATH_MAX;

/// An absolute path without `.`, `..`, empty parts or a slash at the end. Only the root is `/`.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Place(Box<str>);

/// Why a text is no place.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BadPlace {
    Empty,
    /// One part of it is no name.
    Name(Bad),
    /// More than [`PATH_MAX`] bytes.
    TooLong,
}

/// How far a text can be completed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Completion {
    /// The text, with all that the names agree in. Without a name that fits it is as it was.
    pub text: String,
    /// Whether more than one name fits.
    pub more: bool,
}

impl Place {
    pub fn root() -> Self {
        Self("/".into())
    }

    /// The place that a person means by `text`: from the root, from `home` after `~`, or else from
    /// `here`. `..` goes up by one name and stays at the root. Nothing is looked up, so there may
    /// be nothing at that place.
    ///
    /// Spaces count, as a name can begin or end with one.
    pub fn parse(text: &str, home: &Place, here: &Place) -> Result<Self, BadPlace> {
        let (from, rest) = match text {
            "" => return Err(BadPlace::Empty),
            "~" => (home, ""),
            _ => match text.strip_prefix("~/") {
                Some(rest) => (home, rest),
                None if text.starts_with('/') => (&Self::root(), text),
                None => (here, text),
            },
        };
        let mut parts: Vec<_> = from.parts().collect();
        for part in rest.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                part => {
                    name::possible(part).map_err(BadPlace::Name)?;
                    parts.push(part);
                }
            }
        }
        Self::checked("/".to_owned() + &parts.join("/"))
    }

    /// `path` is one but for its length.
    fn checked(path: String) -> Result<Self, BadPlace> {
        if path.len() > PATH_MAX {
            return Err(BadPlace::TooLong);
        }
        Ok(Self(path.into()))
    }

    fn parts(&self) -> impl DoubleEndedIterator<Item = &str> {
        self.0.split('/').filter(|part| !part.is_empty())
    }

    /// The folder that this is in. The root is in none.
    pub fn parent(&self) -> Option<Self> {
        self.name()?;
        let (folder, _) = self.0.rsplit_once('/')?;
        Some(if folder.is_empty() {
            Self::root()
        } else {
            Self(folder.into())
        })
    }

    /// What has the name `name` in this folder.
    pub fn join(&self, name: &str) -> Result<Self, BadPlace> {
        name::possible(name).map_err(BadPlace::Name)?;
        Self::checked(self.0.trim_end_matches('/').to_owned() + "/" + name)
    }

    /// What is at `path` below this, such as `/folder/file`. If it is empty, that is this place.
    pub(crate) fn below(&self, path: &str) -> Result<Self, BadPlace> {
        let mut names = path.split('/').filter(|name| !name.is_empty());
        names.try_fold(self.clone(), |at, name| at.join(name))
    }

    /// The last name. The root has none.
    pub fn name(&self) -> Option<&str> {
        self.parts().next_back()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether `other` is this place or somewhere below it.
    pub fn holds(&self, other: &Place) -> bool {
        let mut below = other.parts();
        self.parts().all(|part| below.next() == Some(part))
    }
}

/// Completes the last name in `text`, which a person typed, from the `names` of the folder that the
/// part before it means. Letter case counts. A name that begins with a dot fits only if a dot was
/// typed.
pub fn complete(text: &str, names: &[String]) -> Completion {
    let typed = text.rsplit('/').next().unwrap_or(text);
    let mut fit = names.iter().filter(|name| {
        name.starts_with(typed) && (typed.starts_with('.') || !name.starts_with('.'))
    });
    let Some(first) = fit.next() else {
        return Completion {
            text: text.to_owned(),
            more: false,
        };
    };
    let mut same = first.as_str();
    let mut more = false;
    for name in fit {
        // One can be the beginning of the other.
        let end = same
            .char_indices()
            .zip(name.chars())
            .find(|((_, a), b)| a != b)
            .map_or(same.len().min(name.len()), |((at, _), _)| at);
        same = &same[..end];
        more = true;
    }
    Completion {
        text: text[..text.len() - typed.len()].to_owned() + same,
        more,
    }
}

#[cfg(test)]
mod tests;
