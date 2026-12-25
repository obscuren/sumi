//! Connection-local program identities. A rescan preserves a key only
//! while all identity inputs agree. Invalidated keys cannot name a new app.
use crate::system::reserved;
use sumi_bundle::{
    catalogue::{Catalogue, Entry, Location, Origin},
    installation::{Record, Registry},
};
use sumi_exchange::{
    Error, Result,
    program::{Message, Program},
};
use sumi_proto::app::permissions::Place;

fn present(list: &Catalogue, at: &Location) -> bool {
    list.get(at).is_ok()
        || list
            .rejected(at.origin)
            .iter()
            .any(|(s, _)| s == &at.directory)
}

/// A failed pin does not remove a manifest from the scan. A rejected
/// manifest also proves the directory was present. Only a successful
/// enumeration missing both kinds of entry establishes removal.
pub fn confirmed_absent(list: &Catalogue, at: &Location) -> bool {
    list.online(at.origin) && !present(list, at)
}

/// Collect removals before allocation so adding a bundle and removing
/// another in one scan also works at the installation limit.
pub fn removals(list: &Catalogue, registry: &Registry) -> Vec<Location> {
    registry
        .entries()
        .filter(|(at, _)| !reserved(at) && confirmed_absent(list, at))
        .map(|(at, _)| at.clone())
        .collect()
}

/// Include incomplete copies in ambiguity checks. A broken home copy
/// must never silently redirect a bare open to the system installation. Only a
/// desktop has apps of the system.
pub fn bare(
    list: &Catalogue,
    desktop: bool,
    name: &str,
) -> std::result::Result<Location, sumi_proto::app::control::ResultCode> {
    use sumi_proto::app::control::ResultCode as Code;
    let home = Location::new(Origin::Home, name).map_err(|_| Code::Denied)?;
    if !desktop {
        return Ok(home);
    }
    let system = Location::new(Origin::System, name).map_err(|_| Code::Denied)?;
    if reserved(&system) || present(list, &system) {
        if present(list, &home) {
            return Err(Code::Ambiguous);
        }
        return Ok(system);
    }
    Ok(home)
}

/// The running copy that a request of `tell` means, out of all that run with
/// their numbers. A number other than 0 decides alone, and `name` must then be
/// the name of that copy. The folders have no say: the bundle of an app that
/// runs may have been replaced or removed since it started.
pub fn running<'a, T>(
    copies: impl Iterator<Item = (u64, &'a Location, T)>,
    number: u64,
    name: &str,
) -> std::result::Result<T, sumi_proto::app::control::ResultCode> {
    use sumi_proto::app::control::ResultCode as Code;
    let mut found =
        copies.filter(|(n, at, _)| (number == 0 || *n == number) && at.directory == name);
    let (_, _, copy) = found.next().ok_or(Code::Stale)?;
    if found.next().is_some() {
        return Err(Code::Ambiguous);
    }
    Ok(copy)
}

/// The app with the lowest number above `last`: the next one of a list that is
/// read one by one, while apps start and end. A list of installed apps has
/// places instead of numbers.
pub fn next<K: Copy + Ord, T>(apps: impl Iterator<Item = (K, T)>, last: K) -> Option<T> {
    apps.filter(|(n, _)| *n > last)
        .min_by_key(|(n, _)| *n)
        .map(|(_, app)| app)
}
/// The first installed app after `last`, or the first of all.
pub fn next_installation<'a>(
    registry: &'a Registry,
    last: Option<Place>,
) -> Option<(&'a Location, &'a Record)> {
    let apps = registry.entries().map(|(at, record)| {
        let place = Place {
            home: at.origin == Origin::Home,
            directory: &at.directory,
        };
        (Some(place), (at, record))
    });
    next(apps, last)
}

type Digest = [u8; 32];
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Choice {
    pub location: Location,
    manifest: Digest,
    code: Option<Digest>,
    pub installation: Option<Digest>,
}
impl Choice {
    pub fn matches(&self, e: &Entry, code: Digest) -> bool {
        self.location == e.location && self.manifest == e.source && self.code == Some(code)
    }
}
#[derive(Default)]
pub struct Book {
    last: u32,
    invalidated: bool,
    keys: Vec<(u64, Choice)>,
}
impl Book {
    pub fn select(&self, id: u64) -> Option<&Choice> {
        if self.invalidated {
            return None;
        }
        self.keys
            .iter()
            .find(|(k, c)| *k == id && c.code.is_some())
            .map(|(_, c)| c)
    }
    pub fn invalidate(&mut self) {
        // Preserve the bounded previous rows solely to match verified
        // favourites on the next scan. No old key may be selected.
        self.invalidated = true;
    }
    pub fn refresh(&mut self, entries: Vec<(&Entry, Option<Digest>)>) -> Result<Vec<Program>> {
        let entries = entries
            .into_iter()
            .map(|(e, code)| (e, code, None))
            .collect();
        self.publish(entries, vec![])
    }
    /// An installed choice also carries the broker-issued generation. This
    /// prevents a byte-identical reinstall from reviving another client's key.
    pub fn publish(
        &mut self,
        entries: Vec<(&Entry, Option<Digest>, Option<Digest>)>,
        rejected: Vec<(Location, &'static str)>,
    ) -> Result<Vec<Program>> {
        let old = std::mem::take(&mut self.keys);
        let mut next = Vec::new();
        let mut rows = Vec::new();
        for (e, code, installation) in entries {
            let choice = Choice {
                location: e.location.clone(),
                manifest: e.source,
                code,
                installation,
            };
            let previous = old
                .iter()
                .find(|(_, key)| key == &choice)
                .map(|(id, _)| *id);
            let id = if let Some(id) = previous.filter(|_| !self.invalidated) {
                id
            } else {
                self.last = self.last.checked_add(1).ok_or(Error::TooLarge)?;
                let favourite = (code.is_some() && installation.is_some())
                    .then(|| previous.map_or(self.last, |id| (id >> 32) as u32));
                Program::key(self.last, favourite)
            };
            let app = &e.manifest.application;
            let row = Program {
                id,
                title: app.name.clone(),
                bundle: app.id.clone(),
                directory: e.location.directory.clone(),
                available: code.is_some(),
                home: e.location.origin == Origin::Home,
                problem: if code.is_some() {
                    String::new()
                } else {
                    "Check executable and permissions".into()
                },
            };
            // A deceptive label from one bundle must not hide its peers.
            if Message::List(1, vec![row.clone()]).encode().is_err() {
                continue;
            }
            next.push((id, choice));
            rows.push(row);
        }
        for (at, problem) in rejected {
            self.last = self.last.checked_add(1).ok_or(Error::TooLarge)?;
            let row = Program {
                id: Program::key(self.last, None),
                home: at.origin == Origin::Home,
                title: at.directory.clone(),
                directory: at.directory,
                bundle: String::new(),
                available: false,
                problem: problem.into(),
            };
            if Message::List(1, vec![row.clone()]).encode().is_ok() {
                rows.push(row);
            }
        }
        let (rows, retained) = Program::bounded_list(rows)?;
        next.truncate(retained);
        let list = Message::List(1, rows);
        list.encode()?;
        self.keys = next;
        self.invalidated = false;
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
    fn only_a_complete_scan_can_retire_a_missing_installation() {
        let e = notes();
        let data = include_bytes!("../../sumi-bundle/fixtures/Notes.app/app.toml").as_slice();
        let mut list = Catalogue::default();
        let mut book = Book::default();
        let verified = || vec![(&e, Some([2; 32]), Some([3; 32]))];
        let first = book.publish(verified(), vec![]).unwrap()[0].id;
        assert!(!confirmed_absent(&list, &e.location));
        for bytes in [data, b"broken".as_slice()] {
            list.refresh(Origin::Home, [Ok(("Notes.app", bytes))])
                .unwrap();
            assert!(!confirmed_absent(&list, &e.location));
            let bad = book
                .publish(vec![], vec![(e.location.clone(), "Unavailable")])
                .unwrap();
            assert!(!bad[0].available);
            assert!(book.select(bad[0].id).is_none());
            assert!(book.select(first).is_none());
        }
        let retry = book.publish(verified(), vec![]).unwrap()[0].id;
        assert_ne!(first, retry);
        assert_eq!(book.select(retry).unwrap().installation, Some([3; 32]));
        list.refresh(Origin::Home, []).unwrap();
        assert!(confirmed_absent(&list, &e.location));
    }

    #[test]
    fn rejected_bundles_cannot_blank_the_catalogue() {
        let e = notes();
        for width in [1, 100] {
            let broken = (0..256)
                .map(|i| {
                    (
                        Location::new(Origin::Home, &format!("{}{}.app", "X".repeat(width), i))
                            .unwrap(),
                        "Check app.toml",
                    )
                })
                .collect();
            let mut book = Book::default();
            let rows = book
                .publish(vec![(&e, Some([2; 32]), None)], broken)
                .unwrap();
            assert!(book.select(rows[0].id).is_some());
            let last = rows.last().unwrap();
            assert!(last.problem.starts_with("Catalogue full"));
            assert!(book.select(last.id).is_none());
            Message::List(1, rows).encode().unwrap();
        }
    }
    #[test]
    fn bare_opens_reject_duplicates_including_broken_and_reserved_copies() {
        use sumi_proto::app::control::ResultCode as Code;
        let boot = Location::new(Origin::System, "Suzuri.app").unwrap();
        let data = include_bytes!("../../sumi-bundle/fixtures/Notes.app/app.toml").as_slice();
        let mut list = Catalogue::default();
        list.refresh(Origin::System, [Ok(("Notes.app", data))])
            .unwrap();
        list.refresh(Origin::Home, []).unwrap();
        let resolve = |list: &Catalogue, name| bare(list, true, name);
        assert_eq!(resolve(&list, "Notes.app").unwrap().origin, Origin::System);
        assert_eq!(resolve(&list, "Suzuri.app").unwrap(), boot);
        list.refresh(
            Origin::Home,
            [
                Ok(("Notes.app", &[][..])),
                Ok(("Suzuri.app", data)),
                Ok(("Copy.app", data)),
            ],
        )
        .unwrap();
        assert_eq!(resolve(&list, "Notes.app"), Err(Code::Ambiguous));
        assert_eq!(resolve(&list, "Suzuri.app"), Err(Code::Ambiguous));
        assert_eq!(resolve(&list, "Copy.app").unwrap().origin, Origin::Home);
        assert_eq!(resolve(&list, "../Copy.app"), Err(Code::Denied));
    }
    #[test]
    fn an_instance_number_finds_its_own_copy() {
        use sumi_proto::app::control::ResultCode as Code;
        let at = |origin, name| Location::new(origin, name).unwrap();
        let system = at(Origin::System, "Edit.app");
        let home = at(Origin::Home, "Edit.app");
        let meter = at(Origin::Home, "Meter.app");
        let both = [(3, &system), (5, &meter), (9, &home)];
        let find = |list: &[(u64, &Location)], number, name| {
            running(list.iter().map(|&(n, at)| (n, at, n)), number, name)
        };
        // The number decides, although both folders have an app of this name.
        assert_eq!(find(&both, 3, "Edit.app"), Ok(3));
        assert_eq!(find(&both, 9, "Edit.app"), Ok(9));
        // A name alone must be enough to know the one that is meant.
        assert_eq!(find(&both, 0, "Edit.app"), Err(Code::Ambiguous));
        assert_eq!(find(&both, 0, "Meter.app"), Ok(5));
        // Only what runs counts, so the other copy does not matter once it has ended.
        assert_eq!(find(&both[1..], 0, "Edit.app"), Ok(9));
        // Two of the same bundle, for example the old one after an update.
        let twice = [(3, &home), (9, &home)];
        assert_eq!(find(&twice, 0, "Edit.app"), Err(Code::Ambiguous));
        assert_eq!(find(&twice, 9, "Edit.app"), Ok(9));
        // The number of another app, of none, and an app that does not run.
        for (number, name) in [(5, "Edit.app"), (4, "Edit.app"), (0, "Nope.app")] {
            assert_eq!(find(&both, number, name), Err(Code::Stale), "{number}");
        }
    }
    #[test]
    fn the_next_running_app_has_the_next_higher_number() {
        let all = |list: &[u64]| {
            let (mut found, mut last) = (vec![], 0);
            while let Some(n) = next(list.iter().map(|&n| (n, n)), last) {
                assert!(n > last, "it would never end");
                found.push(n);
                last = n;
            }
            found
        };
        assert_eq!(all(&[2, 3, 9]), [2, 3, 9]);
        assert_eq!(all(&[9, 2, 3]), [2, 3, 9]);
        assert_eq!(all(&[]), []);
        // What has ended meanwhile does not move the others: before the last one,
        // that one itself, and the one after it.
        for (left, expected) in [(&[3, 9][..], 9), (&[2, 9], 9), (&[2, 3, 12], 12)] {
            assert_eq!(next(left.iter().map(|&n| (n, n)), 3), Some(expected));
        }
        assert_eq!(next([(2, ()), (3, ())].into_iter(), 3), None);
        assert_eq!(next([(u64::MAX, ())].into_iter(), u64::MAX), None);
    }
    #[test]
    fn the_permission_list_goes_on_after_the_last_place_whatever_is_gone() {
        let places = [
            (Origin::System, "Glaze.app"),
            (Origin::System, "Zoom.app"),
            (Origin::Home, "A b.app"),
            (Origin::Home, "Glaze.app"),
        ];
        let registry = |places: &[(Origin, &str)]| {
            let records = places.iter().enumerate().map(|(n, (origin, name))| {
                let record = Record {
                    installation: [n as u8 + 1; 32],
                    code: [1; 32],
                    manifest: [1; 32],
                    id: "org.sumi.test".into(),
                };
                (Location::new(*origin, name).unwrap(), record)
            });
            Registry::restore(1, [1; 32], 9, records.collect()).unwrap()
        };
        let place = |(origin, directory)| Place {
            home: origin == Origin::Home,
            directory,
        };
        let after = |registry: &Registry, last: Option<Place>| {
            let (at, _) = next_installation(registry, last)?;
            Some((at.origin, at.directory.clone()))
        };
        let full = registry(&places);
        for n in 0..=places.len() {
            let last = n.checked_sub(1).map(|n| place(places[n]));
            let expected = places
                .get(n)
                .map(|(origin, name)| (*origin, (*name).into()));
            assert_eq!(after(&full, last), expected, "{n}");
            // The app that was seen last is gone, or one before it.
            for gone in 0..n {
                let mut left = places.to_vec();
                left.remove(gone);
                assert_eq!(
                    after(&registry(&left), last),
                    expected,
                    "{n} without {gone}"
                );
            }
        }
        assert_eq!(after(&registry(&[]), None), None);
    }
    #[test]
    fn identical_copies_and_reinstalls_have_distinct_keys() {
        let home = notes();
        let mut system = home.clone();
        system.location.origin = Origin::System;
        let mut book = Book::default();
        let publish = |book: &mut Book, generation| {
            book.publish(
                vec![
                    (&system, Some([1; 32]), Some([2; 32])),
                    (&home, Some([1; 32]), Some([generation; 32])),
                ],
                vec![(
                    Location::new(Origin::Home, "Broken.app").unwrap(),
                    "Check app.toml",
                )],
            )
            .unwrap()
        };
        let first = publish(&mut book, 3);
        assert!(!first[0].home && first[1].home);
        assert_ne!(first[0].id, first[1].id);
        assert!(book.select(first[2].id).is_none());
        assert_eq!(first[2].problem, "Check app.toml");
        let next = publish(&mut book, 4);
        assert_eq!(first[0].id, next[0].id);
        assert_ne!(first[1].id, next[1].id);
        assert!(book.select(first[1].id).is_none());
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
    #[test]
    fn unrelated_changes_preserve_only_the_favourite_not_the_launch_key() {
        let mut book = Book::default();
        let install = notes();
        let mut other = notes();
        other.location = Location::new(Origin::System, "Notes.app").unwrap();
        let list = |b: &mut Book, generation, code, include_other| {
            let mut rows = vec![(&install, Some([code; 32]), Some([generation; 32]))];
            if include_other {
                rows.push((&other, Some([code; 32]), Some([8; 32])));
            }
            b.publish(rows, vec![]).unwrap()[0].id
        };
        let before = list(&mut book, 1, 2, false);
        book.invalidate();
        book.invalidate();
        assert!(book.select(before).is_none());
        let next = list(&mut book, 1, 2, true);
        assert!(book.select(before).is_none() && book.select(next).is_some());
        assert_ne!(before, next);
        assert_ne!(before >> 32, 0);
        assert_eq!(before >> 32, next >> 32);
        book.invalidate();
        let replaced = list(&mut book, 3, 2, true);
        assert_ne!(next >> 32, replaced >> 32);
        book.invalidate();
        assert_ne!(replaced >> 32, list(&mut book, 3, 4, true) >> 32);
    }
}

/// Display filter only. Fude resolves the reviewed absolute path under
/// the user's own credentials when they actually submit the line.
pub fn executable(who: &sumi_proto::Stamp, uid: u32, gid: u32, mode: u16) -> bool {
    let Some(groups) = who.groups.get(..who.ngroups as usize) else {
        return false;
    };
    let bit = if who.uid == uid {
        0o100
    } else if who.gid == gid || groups.contains(&gid) {
        0o010
    } else {
        0o001
    };
    mode & bit != 0 && mode & 0o6000 == 0
}

#[test]
fn command_permissions_use_one_class_and_never_grant_a_book_key() {
    let mut who = sumi_proto::Stamp {
        uid: 3,
        gid: 4,
        ngroups: 1,
        ..Default::default()
    };
    who.groups[0] = 5;
    assert!(!executable(&who, 3, 4, 0o011));
    assert!(executable(&who, 7, 5, 0o010));
    assert!(!executable(&who, 7, 4, 0o001));
    assert!(executable(&who, 7, 8, 0o001));
    assert!(!executable(&who, 7, 8, 0o4755));
    for root in sumi_config::session_view::COMMAND_PATH.split(':') {
        let row = Program::command(1, root, "demo").unwrap();
        assert!(Book::default().select(row.id).is_none());
    }
}
