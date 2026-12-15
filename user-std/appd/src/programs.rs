//! Connection-local program identities. A rescan preserves a key only
//! while all identity inputs agree. Invalidated keys cannot name a new app.
use sumi_bundle::catalogue::{Entry, Location};
use sumi_exchange::{
    Error, Result,
    program::{Message, Program},
};
type Digest = [u8; 32];
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Choice {
    pub location: Location,
    manifest: Digest,
    code: Option<Digest>,
}
impl Choice {
    pub fn matches(&self, e: &Entry, code: Digest) -> bool {
        self.location == e.location && self.manifest == e.source && self.code == Some(code)
    }
}
#[derive(Default)]
pub struct Book {
    last: u64,
    keys: Vec<(u64, Choice)>,
}
impl Book {
    pub fn select(&self, id: u64) -> Option<&Choice> {
        self.keys
            .iter()
            .find(|(k, c)| *k == id && c.code.is_some())
            .map(|(_, c)| c)
    }
    pub fn invalidate(&mut self) {
        self.keys.clear();
    }
    pub fn refresh(&mut self, entries: Vec<(&Entry, Option<Digest>)>) -> Result<Vec<Program>> {
        let old = std::mem::take(&mut self.keys);
        let mut next = Vec::new();
        let mut rows = Vec::new();
        for (e, code) in entries {
            let choice = Choice {
                location: e.location.clone(),
                manifest: e.source,
                code,
            };
            let id = if let Some((id, _)) = old.iter().find(|(_, key)| key == &choice) {
                *id
            } else {
                self.last = self.last.checked_add(1).ok_or(Error::TooLarge)?;
                self.last
            };
            let app = &e.manifest.application;
            let row = Program {
                id,
                title: app.name.clone(),
                bundle: app.id.clone(),
                directory: e.location.directory.clone(),
                available: code.is_some(),
            };
            // A deceptive label from one bundle must not hide its peers.
            if Message::List(1, vec![row.clone()]).encode().is_err() {
                continue;
            }
            next.push((id, choice));
            rows.push(row);
        }
        let list = Message::List(1, rows);
        list.encode()?;
        self.keys = next;
        let Message::List(_, rows) = list else {
            unreachable!()
        };
        Ok(rows)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use sumi_bundle::catalogue::{Location, Origin};
    fn notes() -> Entry {
        Entry::parse(
            Location::new(Origin::Home, "Notes.app").unwrap(),
            include_bytes!("../../sumi-bundle/fixtures/Notes.app/app.toml"),
        )
        .unwrap()
    }
    #[test]
    fn refresh_preserves_only_exact_installations_and_never_recycles_keys() {
        let mut p = Book::default();
        let e = notes();
        let refresh = |book: &mut Book, d| book.refresh(vec![(&e, d)]).unwrap()[0].id;
        let first = refresh(&mut p, Some([2; 32]));
        assert_eq!(first, refresh(&mut p, Some([2; 32])));
        let changed = refresh(&mut p, Some([3; 32]));
        assert_ne!(first, changed);
        assert!(p.select(first).is_none());
        assert!(!p.select(changed).unwrap().matches(&e, [2; 32]));
        let no = refresh(&mut p, None);
        assert!(p.select(no).is_none());
        p.refresh(vec![]).unwrap();
        assert!(p.select(changed).is_none());
        assert_ne!(changed, refresh(&mut p, Some([3; 32])));
    }
}
