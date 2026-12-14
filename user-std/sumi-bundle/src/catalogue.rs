//! Discovery never runs programs or decides authority. A failed refresh
//! preserves the previous list for diagnostics, while resolution fails closed.
use crate::{Error, MAX_SOURCE, Manifest, Result, safe};
use std::collections::BTreeMap;
pub const MAX_ENTRIES: usize = 256;
pub(crate) const MAX_BYTES: usize = 2 << 20;
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    System,
    Home,
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Location {
    pub origin: Origin,
    pub directory: String,
}
impl Location {
    pub fn new(origin: Origin, name: &str) -> Result<Self> {
        if !safe(name, 255)
            || name.contains(['/', '\\'])
            || !name
                .strip_suffix(".app")
                .is_some_and(|s| !s.trim().is_empty() && !s.starts_with('.'))
        {
            return Err(Error::Invalid("bundle name"));
        }
        Ok(Self {
            origin,
            directory: name.into(),
        })
    }
}
#[derive(Debug, Clone)]
pub struct Entry {
    pub location: Location,
    pub manifest: Manifest,
    pub source: [u8; 32],
}
impl Entry {
    pub fn parse(location: Location, bytes: &[u8]) -> Result<Self> {
        let manifest = Manifest::parse(bytes)?;
        Ok(Self {
            location,
            manifest,
            source: *blake3::hash(bytes).as_bytes(),
        })
    }
}
#[derive(Default)]
struct Root {
    online: bool,
    entries: BTreeMap<String, Entry>,
    rejected: Vec<(String, Error)>,
}
#[derive(Default)]
pub struct Catalogue {
    system: Root,
    home: Root,
}
impl Catalogue {
    fn root(&self, which: Origin) -> &Root {
        match which {
            Origin::System => &self.system,
            Origin::Home => &self.home,
        }
    }
    pub fn online(&self, which: Origin) -> bool {
        self.root(which).online
    }
    pub fn rejected(&self, which: Origin) -> &[(String, Error)] {
        &self.root(which).rejected
    }
    pub fn list(&self, which: Origin) -> impl Iterator<Item = &Entry> {
        self.root(which).entries.values()
    }
    /// The provider enumerates directory entries with a bounded open relative
    /// to the verified root. An enumeration or I/O error invalidates this root.
    pub fn refresh<'a>(
        &mut self,
        which: Origin,
        items: impl IntoIterator<Item = Result<(&'a str, &'a [u8])>>,
    ) -> Result<()> {
        let root = match which {
            Origin::System => &mut self.system,
            Origin::Home => &mut self.home,
        };
        root.online = false;
        let mut next = Root::default();
        let mut remaining = MAX_BYTES;
        for (i, pair) in items.into_iter().enumerate() {
            if i >= MAX_ENTRIES {
                return Err(Error::Limit);
            }
            let (name, bytes) = pair?;
            if !name.ends_with(".app") {
                continue;
            }
            let loc = match Location::new(which, name) {
                Ok(loc) => loc,
                Err(e) => {
                    next.rejected.push(("<invalid name>".into(), e));
                    continue;
                }
            };
            if next.entries.contains_key(name) || next.rejected.iter().any(|(s, _)| s == name) {
                return Err(Error::Ambiguous);
            }
            if bytes.len() > MAX_SOURCE {
                next.rejected.push((name.into(), Error::Limit));
                continue;
            }
            remaining = remaining.checked_sub(bytes.len()).ok_or(Error::Limit)?;
            match Entry::parse(loc, bytes) {
                Ok(e) => {
                    next.entries.insert(name.into(), e);
                }
                Err(e) => next.rejected.push((name.into(), e)),
            }
        }
        next.online = true;
        *root = next;
        Ok(())
    }
    pub fn get(&self, location: &Location) -> Result<&Entry> {
        let r = self.root(location.origin);
        if !r.online {
            return Err(Error::Unavailable);
        }
        r.entries.get(&location.directory).ok_or(Error::Missing)
    }
    pub fn resolve(&self, id: &str) -> Result<&Entry> {
        self.choose(|e| e.manifest.application.id == id)
    }
    pub fn handler(&self, mime: &str, chosen: Option<&Location>) -> Result<&Entry> {
        let accepts = |e: &Entry| e.manifest.files.accepts.iter().any(|v| v == mime);
        if let Some(loc) = chosen {
            let e = self.get(loc)?;
            return accepts(e).then_some(e).ok_or(Error::Missing);
        }
        self.choose(accepts)
    }
    fn choose(&self, predicate: impl Fn(&Entry) -> bool) -> Result<&Entry> {
        if !self.home.online || !self.system.online {
            return Err(Error::Unavailable);
        }
        let mut matches = self
            .home
            .entries
            .values()
            .chain(self.system.entries.values())
            .filter(|e| predicate(e));
        let e = matches.next().ok_or(Error::Missing)?;
        if matches.next().is_some() {
            Err(Error::Ambiguous)
        } else {
            Ok(e)
        }
    }
}
