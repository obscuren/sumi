//! The apps a user chose for file types, and what the extensions that apps disagree about mean
//! to them. A choice carries no file access and no right to start: `open` checks on every use
//! that the app is still there.
use crate::policy::store::publish;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read},
    path::Path,
};
use sumi_bundle::catalogue::{Location, Origin};
const NAME: &str = "choices";
/// The table this one replaced. It named one exact version of an app.
const OLD: &str = "handlers";
const MAGIC: &[u8; 4] = b"SAC1";
/// Types and extensions together.
const LIMIT: usize = 256;
/// The header, rows of at most three strings and an origin, and the checksum.
const MAX: usize = 12 + LIMIT * (3 * 256 + 1) + 32;

/// An app by its ID and place, so that an update of it is still the same app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    pub id: String,
    pub at: Location,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choices {
    /// The app for a type.
    pub types: BTreeMap<String, App>,
    /// The type an extension means, where apps disagree.
    pub extensions: BTreeMap<String, String>,
}
impl Choices {
    /// Missing, damaged or another user's: empty. Any other failure to read is an error, so
    /// that a later `save` cannot replace choices nobody has seen.
    pub fn load(dir: &Path, uid: u32) -> io::Result<Self> {
        let f = match File::open(dir.join(NAME)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            r => r?,
        };
        let mut b = Vec::new();
        f.take(MAX as u64 + 1).read_to_end(&mut b)?;
        Ok(decode(&b, uid).unwrap_or_default())
    }
    pub fn save(&self, dir: &Path, uid: u32) -> io::Result<()> {
        publish(dir, NAME, "choices.new", &self.encode(uid)?)?;
        // The choices are saved, whether or not this succeeds.
        let _ = fs::remove_file(dir.join(OLD));
        Ok(())
    }
    fn encode(&self, uid: u32) -> io::Result<Vec<u8>> {
        if self.types.len() + self.extensions.len() > LIMIT {
            return Err(io::ErrorKind::StorageFull.into());
        }
        let mut b = MAGIC.to_vec();
        b.extend(uid.to_le_bytes());
        b.extend((self.types.len() as u16).to_le_bytes());
        b.extend((self.extensions.len() as u16).to_le_bytes());
        for (mime, app) in &self.types {
            string(&mut b, mime)?;
            string(&mut b, &app.id)?;
            b.push(match app.at.origin {
                Origin::Home => 0,
                Origin::System => 1,
            });
            string(&mut b, &app.at.directory)?;
        }
        for (extension, mime) in &self.extensions {
            string(&mut b, extension)?;
            string(&mut b, mime)?;
        }
        b.extend(blake3::hash(&b).as_bytes());
        Ok(b)
    }
}
fn string(b: &mut Vec<u8>, s: &str) -> io::Result<()> {
    b.push(
        s.len()
            .try_into()
            .map_err(|_| io::ErrorKind::InvalidInput)?,
    );
    b.extend(s.as_bytes());
    Ok(())
}
fn decode(b: &[u8], uid: u32) -> Option<Choices> {
    let (data, hash) = b.split_at_checked(b.len().checked_sub(32)?)?;
    if b.len() > MAX || blake3::hash(data).as_bytes() != hash {
        return None;
    }
    let mut r = Reader(data);
    if r.bytes(4)? != MAGIC || r.bytes(4)? != uid.to_le_bytes() {
        return None;
    }
    let (types, extensions) = (r.count()?, r.count()?);
    if types + extensions > LIMIT {
        return None;
    }
    let mut c = Choices::default();
    for _ in 0..types {
        let (mime, id) = (r.string()?, r.string()?);
        let origin = match r.bytes(1)? {
            [0] => Origin::Home,
            [1] => Origin::System,
            _ => return None,
        };
        let at = Location::new(origin, &r.string()?).ok()?;
        if c.types.insert(mime, App { id, at }).is_some() {
            return None;
        }
    }
    for _ in 0..extensions {
        if c.extensions.insert(r.string()?, r.string()?).is_some() {
            return None;
        }
    }
    r.0.is_empty().then_some(c)
}
struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let (b, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(b)
    }
    fn count(&mut self) -> Option<usize> {
        Some(u16::from_le_bytes(self.bytes(2)?.try_into().ok()?).into())
    }
    fn string(&mut self) -> Option<String> {
        let n = self.bytes(1)?[0].into();
        Some(std::str::from_utf8(self.bytes(n)?).ok()?.into())
    }
}
#[test]
fn choices_are_private_to_one_user_and_survive_damage() {
    let dir = std::env::temp_dir().join(format!("sumi-choices-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join(NAME);
    let app = |origin, name: &str| App {
        id: "org.edit".into(),
        at: Location::new(origin, name).unwrap(),
    };
    assert_eq!(Choices::load(&dir, 7).unwrap(), Choices::default());
    std::fs::write(dir.join("handlers"), b"old").unwrap();
    let mut c = Choices::default();
    c.types
        .insert("text/plain".into(), app(Origin::System, "Edit.app"));
    c.types
        .insert("text/x-rust".into(), app(Origin::Home, "Édit mine.app"));
    c.extensions
        .insert("dup".into(), "application/x-dup".into());
    c.save(&dir, 7).unwrap();
    assert!(!dir.join("handlers").exists());
    assert_eq!(Choices::load(&dir, 7).unwrap(), c);
    assert_eq!(Choices::load(&dir, 8).unwrap(), Choices::default());
    let good = std::fs::read(&file).unwrap();
    for at in 0..good.len() {
        let mut bad = good.clone();
        bad[at] ^= 1;
        std::fs::write(&file, bad).unwrap();
        assert_eq!(
            Choices::load(&dir, 7).unwrap(),
            Choices::default(),
            "byte {at}"
        );
        std::fs::write(&file, &good[..at]).unwrap();
        assert_eq!(
            Choices::load(&dir, 7).unwrap(),
            Choices::default(),
            "cut at {at}"
        );
    }
    // Both kinds of row count towards the limit.
    for n in c.types.len() + c.extensions.len()..LIMIT {
        c.types
            .insert(format!("text/t{n}"), app(Origin::Home, "Two.app"));
    }
    c.save(&dir, 7).unwrap();
    assert_eq!(Choices::load(&dir, 7).unwrap(), c);
    let mut more = c.clone();
    more.extensions.insert("more".into(), "text/plain".into());
    assert_eq!(
        more.save(&dir, 7).unwrap_err().kind(),
        io::ErrorKind::StorageFull
    );
    assert_eq!(Choices::load(&dir, 7).unwrap(), c);
    // The longest names there can be still fit.
    let long = "x".repeat(251) + ".app";
    c.types.clear();
    c.extensions.clear();
    for n in 0..LIMIT {
        let mut a = app(Origin::Home, &long);
        a.id = "i".repeat(255);
        c.types.insert(format!("{n:0>255}"), a);
    }
    c.save(&dir, 7).unwrap();
    assert_eq!(Choices::load(&dir, 7).unwrap(), c);
    c.extensions.clear();
    c.types.pop_first();
    c.extensions.insert("e".repeat(256), "text/plain".into());
    assert!(c.save(&dir, 7).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}
#[test]
fn a_failed_read_is_not_an_empty_table() {
    let dir = std::env::temp_dir().join(format!("sumi-choices-read-{}", std::process::id()));
    // Opening or reading a folder as a file fails.
    std::fs::create_dir_all(dir.join(NAME)).unwrap();
    assert!(Choices::load(&dir, 7).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}
