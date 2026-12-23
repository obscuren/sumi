//! File types: the system's table, and what a file's name or start says it is. Apps define types
//! too, but each speaks only for itself: what one says is never merged with, changed by or
//! limited by another. Knowing a type confers no authority.
use crate::{
    Error, MAX_SOURCE, Result,
    catalogue::{Entry, Location, Origin},
    mime, safe,
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
#[cfg(test)]
mod tests;
/// How much of a file [`sniff`] is given.
pub const HEAD: usize = 4096;
const MAX_EXTENSIONS: usize = 16;
const MAX_PARENTS: usize = 8;
const MAX_EXTENSION: usize = 32;
/// One `[types]` entry, of the system's table or of an `app.toml`.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypeDef {
    pub name: String,
    #[serde(default)]
    pub extensions: Vec<String>,
    pub kind_of: Option<String>,
}
fn extension(s: &str) -> bool {
    (1..=MAX_EXTENSION).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b".+-_".contains(&b))
        && !s.starts_with('.')
        && !s.ends_with('.')
}
/// The `[types]` of one table or manifest, where an extension means one type.
pub(crate) fn validate(types: &BTreeMap<String, TypeDef>) -> Result<()> {
    let mut of = BTreeMap::new();
    for (key, def) in types {
        if def.extensions.len() > MAX_EXTENSIONS {
            return Err(Error::Limit);
        }
        if !mime(key)
            || !safe(&def.name, 128)
            || !def.extensions.iter().all(|e| extension(e))
            || def.kind_of.as_ref().is_some_and(|v| !mime(v))
            || def
                .extensions
                .iter()
                .any(|e| of.insert(e, key).is_some_and(|other| other != key))
        {
            return Err(Error::Invalid("types"));
        }
    }
    Ok(())
}
/// What a file name can mean.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Named {
    /// The longest extension that an app gave. None if the system's table decided, so that no
    /// app has a say in it.
    pub extension: Option<String>,
    /// Each type once. Several only when apps disagree.
    pub meanings: Vec<Meaning>,
}
/// A type a file can have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Meaning {
    pub mime: String,
    /// The type and then its parents from near to far, once for each different statement.
    pub lines: Vec<Vec<String>>,
}
/// The system's table.
#[derive(Clone, Debug)]
pub struct Types {
    types: BTreeMap<String, TypeDef>,
    /// Each extension's one type.
    extensions: BTreeMap<String, String>,
}
impl Types {
    /// Read the table: `[types]` and nothing else, with each extension in one type.
    pub fn system(source: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Table {
            types: BTreeMap<String, TypeDef>,
        }
        if source.len() > MAX_SOURCE {
            return Err(Error::Limit);
        }
        let text = std::str::from_utf8(source).map_err(|_| Error::Invalid("UTF-8"))?;
        let Table { types } = toml::from_str(text).map_err(|_| Error::Invalid("types"))?;
        validate(&types)?;
        let extensions = types
            .iter()
            .flat_map(|(key, def)| def.extensions.iter().map(|e| (e.clone(), key.clone())))
            .collect();
        Ok(Self { types, extensions })
    }
    /// What a file name can mean. A system extension means its one type. Otherwise each app
    /// answers with its own longest match, and all answers are given: `/applications` before
    /// `~/applications`, then by application ID.
    ///
    /// An app's definition of a system type is ignored. So is its claim on a system extension
    /// or on a longer form of one (`notes.txt`), since the system's is found first.
    pub fn of_name<'a>(&self, apps: impl Iterator<Item = &'a Entry>, name: &str) -> Option<Named> {
        let endings = endings(name);
        if let Some(mime) = endings.iter().find_map(|e| self.extensions.get(e)) {
            return Some(Named {
                extension: None,
                meanings: vec![self.of_type(mime)],
            });
        }
        let mut answers: Vec<(&Entry, &str, &str)> = apps
            .filter_map(|app| {
                let (extension, mime) = self.answer(app, &endings)?;
                Some((app, extension, mime))
            })
            .collect();
        answers.sort_by_key(|(app, ..)| order(app));
        let longest = answers.iter().map(|(_, e, _)| *e).max_by_key(|e| e.len())?;
        let extension = Some(longest.into());
        let mut meanings: Vec<Meaning> = Vec::new();
        let (mut places, mut stated) = (BTreeMap::new(), BTreeSet::new());
        for (app, _, mime) in answers {
            let line = self.line(mime, &app.manifest.types);
            let place = *places.entry(mime).or_insert_with(|| {
                meanings.push(Meaning {
                    mime: mime.into(),
                    lines: Vec::new(),
                });
                meanings.len() - 1
            });
            if stated.insert(line.clone()) {
                let own = line.into_iter().map(Into::into).collect();
                meanings[place].lines.push(own);
            }
        }
        Some(Named {
            extension,
            meanings,
        })
    }
    /// The app's longest extension among `endings`, and the type it means there.
    fn answer<'a>(&self, app: &'a Entry, endings: &[String]) -> Option<(&'a str, &'a str)> {
        let types = app.manifest.types.iter();
        types
            .filter(|(mime, _)| !self.types.contains_key(*mime))
            .flat_map(|(mime, def)| def.extensions.iter().map(move |e| (&**e, &**mime)))
            .filter(|(e, _)| endings.iter().any(|ending| ending == e))
            .max_by_key(|(e, _)| e.len())
    }
    /// One type as the system's table knows it, for a type found from the contents.
    pub fn of_type(&self, mime: &str) -> Meaning {
        let none = BTreeMap::new();
        let line = self.line(mime, &none);
        Meaning {
            mime: mime.into(),
            lines: vec![line.into_iter().map(Into::into).collect()],
        }
    }
    /// The type itself, then its parents from near to far. Each is looked up in the system's
    /// table and then in `own`, the types of one manifest.
    fn line<'a>(&'a self, mime: &'a str, own: &'a BTreeMap<String, TypeDef>) -> Vec<&'a str> {
        let parent = |mime: &str| {
            let def = self.types.get(mime).or_else(|| own.get(mime))?;
            def.kind_of.as_deref()
        };
        let mut line = vec![mime];
        while let Some(next) = parent(line[line.len() - 1])
            && line.len() <= MAX_PARENTS
            && !line.contains(&next)
        {
            line.push(next);
        }
        line
    }
    /// The human name, or the type itself if it has none. Of several apps that name a type,
    /// the first in the order of [`Types::of_name`] counts.
    pub fn label<'a>(&self, apps: impl Iterator<Item = &'a Entry>, mime: &str) -> String {
        let system = self.types.get(mime);
        let def = system.or_else(|| {
            apps.filter(|app| app.manifest.types.contains_key(mime))
                .min_by_key(|app| order(app))
                .map(|app| &app.manifest.types[mime])
        });
        def.map_or(mime, |def| &def.name).into()
    }
}
fn order(app: &Entry) -> (Origin, &str, &Location) {
    let at = &app.location;
    (at.origin, &app.manifest.application.id, at)
}
/// The endings of a file name that an app could claim as an extension, longest first.
pub fn endings(name: &str) -> Vec<String> {
    let name = name.to_ascii_lowercase();
    // A leading dot starts nothing.
    name.match_indices('.')
        .filter(|(at, _)| *at > 0)
        .map(|(at, _)| &name[at + 1..])
        .filter(|e| (1..=MAX_EXTENSION).contains(&e.len()))
        .map(Into::into)
        .collect()
}
/// The type that the start of a file shows, `None` if it shows none. `head` is at most
/// [`HEAD`] bytes. `whole` is false when `head` is only the start of the file.
pub fn sniff(head: &[u8], whole: bool) -> Option<&'static str> {
    const SIGNATURES: [(&[u8], &str); 11] = [
        (b"\x89PNG\r\n\x1a\n", "image/png"),
        (b"\xff\xd8\xff", "image/jpeg"),
        (b"GIF87a", "image/gif"),
        (b"GIF89a", "image/gif"),
        (b"%PDF-", "application/pdf"),
        (b"\x7fELF", "application/x-elf"),
        (b"PK\x03\x04", "application/zip"),
        // An archive with nothing in it.
        (b"PK\x05\x06", "application/zip"),
        (b"\x1f\x8b", "application/gzip"),
        (b"\xfd7zXZ\0", "application/x-xz"),
        (b"\x28\xb5\x2f\xfd", "application/zstd"),
    ];
    if let Some((_, mime)) = SIGNATURES.iter().find(|(start, _)| head.starts_with(start)) {
        return Some(mime);
    }
    if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        return Some("image/webp");
    }
    // The magic of the two common kinds of tar, past the first file's name and numbers.
    if matches!(head.get(257..265), Some(b"ustar\x0000" | b"ustar  \0")) {
        return Some("application/x-tar");
    }
    // "BZh", the block size, then the magic of a first block or of the end of an empty stream.
    if let [b'B', b'Z', b'h', b'1'..=b'9', rest @ ..] = head
        && (rest.starts_with(b"1AY&SY") || rest.starts_with(b"\x17rE8P\x90"))
    {
        return Some("application/x-bzip2");
    }
    let utf8 = match std::str::from_utf8(head) {
        Ok(_) => true,
        // A character cut off by the end of `head`.
        Err(e) => !whole && e.error_len().is_none(),
    };
    (utf8 && !head.contains(&0)).then_some("text/plain")
}
