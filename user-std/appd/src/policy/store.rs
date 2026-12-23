//! A single versioned policy file in appd's service-only Kura volume.
//! A digest checks corruption. Only the private service namespace grants
//! write authority. Never consult a file in an app's view for grants.
use super::{Decision, Ledger, MAX_RECORDS, Scope, Subject};
#[cfg(target_os = "sumi")]
use std::os::sumi::fs::OpenOptionsExt;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    path::Path,
};
use sumi_bundle::{
    catalogue::{Location, Origin},
    installation::{MAX_INSTALLATIONS, Record, Registry},
};

const MAGIC: &[u8; 8] = b"SABPOL\0\x01";
const MAX: usize = 512 * 1024;
const NAME: &str = "policy";
pub const DIRECTORY: &str = "/var/private/appd";
fn corrupt() -> io::Error {
    io::Error::from(ErrorKind::InvalidData)
}
fn string(out: &mut Vec<u8>, s: &str) -> io::Result<()> {
    out.push(s.len().try_into().map_err(|_| corrupt())?);
    out.extend_from_slice(s.as_bytes());
    Ok(())
}
fn encode(registry: &Registry, ledger: &Ledger) -> io::Result<Vec<u8>> {
    let mut b = MAGIC.to_vec();
    let (user, namespace, next) = registry.issuer();
    b.extend(user.to_le_bytes());
    b.extend(namespace);
    b.extend(next.to_le_bytes());
    let records: Vec<_> = registry.entries().collect();
    b.extend((records.len() as u16).to_le_bytes());
    for (at, r) in &records {
        b.push(if at.origin == Origin::Home { 0 } else { 1 });
        string(&mut b, &at.directory)?;
        string(&mut b, &r.id)?;
        b.extend(r.installation);
        b.extend(r.code);
        b.extend(r.manifest);
    }
    if ledger.choices.len() > MAX_RECORDS {
        return Err(corrupt());
    }
    b.extend((ledger.choices.len() as u16).to_le_bytes());
    for (who, scope, decision) in ledger.records() {
        if user != who.user {
            return Err(corrupt());
        }
        let i = records
            .iter()
            .position(|(_, r)| r.installation == who.installation && r.code == who.code)
            .ok_or_else(corrupt)?;
        b.extend((i as u16).to_le_bytes());
        // Withhold unsupported grants even if a future version stores them.
        b.push(match scope {
            Scope::Overlay => 1,
            Scope::Desktop => 2,
            Scope::Geometry(None) => 3,
            _ => return Err(corrupt()),
        });
        b.push(match decision {
            Decision::Deny => 0,
            Decision::Allow => 1,
        });
    }
    let digest = *blake3::hash(&b).as_bytes();
    b.extend(digest);
    if b.len() > MAX {
        return Err(corrupt());
    }
    Ok(b)
}
struct Reader<'a>(&'a [u8]);
impl Reader<'_> {
    fn bytes<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let (b, tail) = self.0.split_at_checked(N).ok_or_else(corrupt)?;
        self.0 = tail;
        Ok(b.try_into().unwrap())
    }
    fn byte(&mut self) -> io::Result<u8> {
        Ok(self.bytes::<1>()?[0])
    }
    fn count(&mut self) -> io::Result<usize> {
        Ok(u16::from_le_bytes(self.bytes()?) as usize)
    }
    fn string(&mut self) -> io::Result<String> {
        let n = self.byte()? as usize;
        let (b, tail) = self.0.split_at_checked(n).ok_or_else(corrupt)?;
        self.0 = tail;
        std::str::from_utf8(b)
            .map(str::to_owned)
            .map_err(|_| corrupt())
    }
}
fn decode(bytes: &[u8], user: u32) -> io::Result<(Registry, Ledger)> {
    if bytes.len() > MAX || bytes.len() < 32 {
        return Err(corrupt());
    }
    let (b, sum) = bytes.split_at(bytes.len() - 32);
    if blake3::hash(b).as_bytes() != sum {
        return Err(corrupt());
    }
    let mut r = Reader(b);
    if &r.bytes::<8>()? != MAGIC || u32::from_le_bytes(r.bytes()?) != user {
        return Err(corrupt());
    }
    let namespace = r.bytes()?;
    let next = u64::from_le_bytes(r.bytes()?);
    let n = r.count()?;
    if n > MAX_INSTALLATIONS {
        return Err(corrupt());
    }
    let mut records = Vec::with_capacity(n);
    for _ in 0..n {
        let origin = match r.byte()? {
            0 => Origin::Home,
            1 => Origin::System,
            _ => return Err(corrupt()),
        };
        let location = Location::new(origin, &r.string()?).map_err(|_| corrupt())?;
        let record = Record {
            id: r.string()?,
            installation: r.bytes()?,
            code: r.bytes()?,
            manifest: r.bytes()?,
        };
        records.push((location, record))
    }
    let mut ledger = Ledger::default();
    let count = r.count()?;
    if count > MAX_RECORDS {
        return Err(corrupt());
    }
    for _ in 0..count {
        let (_, rec) = records.get(r.count()?).ok_or_else(corrupt)?;
        let who = Subject {
            user,
            installation: rec.installation,
            code: rec.code,
        };
        let grant = match r.byte()? {
            1 => Scope::Overlay,
            2 => Scope::Desktop,
            3 => Scope::Geometry(None),
            _ => return Err(corrupt()),
        };
        let d = match r.byte()? {
            0 => Decision::Deny,
            1 => Decision::Allow,
            _ => return Err(corrupt()),
        };
        if ledger.choices.insert((who, grant), d).is_some() {
            return Err(corrupt());
        }
    }
    if !r.0.is_empty() {
        return Err(corrupt());
    }
    let registry = Registry::restore(user, namespace, next, records).map_err(|_| corrupt())?;
    Ok((registry, ledger))
}
pub fn load(dir: &Path, user: u32) -> io::Result<Option<(Registry, Ledger)>> {
    let file = match File::open(dir.join(NAME)) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    let mut bytes = Vec::new();
    file.take((MAX + 1) as u64).read_to_end(&mut bytes)?;
    decode(&bytes, user).map(Some)
}
pub fn save(dir: &Path, registry: &Registry, ledger: &Ledger) -> io::Result<()> {
    let bytes = encode(registry, ledger)?;
    publish(dir, NAME, "policy.new", &bytes)
}
pub(crate) fn publish(dir: &Path, name: &str, temporary: &str, bytes: &[u8]) -> io::Result<()> {
    publish_with(dir, name, temporary, |file| file.write_all(bytes))
}
pub(crate) fn publish_with(
    dir: &Path,
    name: &str,
    temporary: &str,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let tmp = dir.join(temporary);
    let file = dir.join(name);
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    if let Err(e) = write(&mut f)
        .and_then(|_| f.sync_all())
        .and_then(|_| fs::rename(&tmp, &file))
    {
        // A partial staging file can itself prevent the next write on
        // a full volume. Never unlink the durable name on failure.
        drop(f);
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    settle(dir, &f)
}
/// The last step of a publication: make the file's new name last too.
fn settle(dir: &Path, f: &File) -> io::Result<()> {
    // Kura sync commits the whole pool, including the rename. Use the
    // directory on a Unix host to persist the directory entry itself.
    #[cfg(target_os = "sumi")]
    let _ = dir;
    #[cfg(target_os = "sumi")]
    f.sync_all()?;
    #[cfg(not(target_os = "sumi"))]
    let _ = f;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}
/// Do that step again for a file that may have missed it. A missing file is fine.
///
/// It must be opened for writing, although nothing is written: Sumi's `sync_all`
/// does nothing for a file opened for reading, and says that all is well. No test
/// on the Mac can notice that, since a Mac syncs the directory here.
pub(crate) fn resettle(dir: &Path, name: &str) -> io::Result<()> {
    match OpenOptions::new().write(true).open(dir.join(name)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        f => settle(dir, &f?),
    }
}
#[cfg(test)]
mod tests;
