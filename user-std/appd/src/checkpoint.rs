//! Session reopen data in appd's private user directory. The store
//! holds stable identities and geometry only. It grants no access.
use std::{
    fs::File,
    io::{self, ErrorKind, Read},
    path::Path,
};
use sumi_bundle::{code::Digest, installation::Record};
#[cfg(test)]
use sumi_proto::window::NORMAL;
pub use sumi_proto::window::placement::Placement;
#[cfg(test)]
mod tests;

const MAGIC: &[u8; 8] = b"SUMIRE\0\x01";
const NAME: &str = "reopen";
const MAX: usize = 32;
const MAX_BYTES: usize = 8192;
const LIMIT: u8 = 2;
fn bad() -> io::Error {
    ErrorKind::InvalidData.into()
}
fn seal(bytes: &mut Vec<u8>) {
    let digest = blake3::hash(bytes);
    bytes.extend(digest.as_bytes())
}
fn get<const N: usize>(b: &mut &[u8]) -> io::Result<[u8; N]> {
    b.split_off(..N)
        .ok_or_else(bad)?
        .try_into()
        .map_err(|_| bad())
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Entry {
    installation: Digest,
    code: Digest,
    manifest: Digest,
    pub role: u64,
    pub placement: Placement,
    pub document: Option<Digest>,
    failures: u8,
    attempt: u64,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Snapshot {
    user: u32,
    pub reopen: bool,
    last: u64,
    entries: Vec<Entry>,
}
impl Snapshot {
    pub fn new(user: u32, reopen: bool) -> Self {
        Self {
            user,
            reopen,
            last: 0,
            entries: vec![],
        }
    }
    pub fn record(
        &mut self,
        app: &Record,
        role: u64,
        placement: Placement,
        document: Option<Digest>,
    ) -> io::Result<()> {
        self.add(Entry {
            installation: app.installation,
            code: app.code,
            manifest: app.manifest,
            role,
            placement,
            document,
            failures: 0,
            attempt: 0,
        })
    }
    fn add(&mut self, q: Entry) -> io::Result<()> {
        if self.entries.len() >= MAX
            || q.role == 0
            || [q.installation, q.code, q.manifest].contains(&[0; 32])
            || q.document == Some([0; 32])
            || !q.placement.valid()
            || q.attempt > self.last
            || q.failures > LIMIT
            || (q.attempt == 0) != (q.failures == 0)
            || self.entries.iter().any(|e| {
                e.installation == q.installation && e.role == q.role
                    || q.document.is_some() && q.document == e.document
                    || q.attempt != 0 && e.attempt == q.attempt
            })
        {
            return Err(bad());
        }
        self.entries.push(q);
        Ok(())
    }
    /// The caller verifies the current code set and document authority
    /// independently. Explicit user opens take priority over restoration.
    fn candidate(
        &self,
        app: &Record,
        role: u64,
        authorised: bool,
        opened: &[Digest],
    ) -> Option<&Entry> {
        if !self.reopen || !authorised {
            return None;
        }
        self.entries.iter().find(|e| {
            e.installation == app.installation
                && e.code == app.code
                && e.manifest == app.manifest
                && e.role == role
                && e.failures < LIMIT
                && e.document.is_none_or(|id| !opened.contains(&id))
        })
    }
    /// Discover eligible roles without exposing document identities or
    /// accepting the checkpoint as authority to launch the installation.
    pub fn geometry_roles(&self, app: &Record) -> Vec<u64> {
        self.restore_roles(app, false)
    }
    /// Document references are opaque per-launch nonces. The client
    /// must independently reopen and verify its own private file.
    pub fn restore_roles(&self, app: &Record, documents: bool) -> Vec<u64> {
        self.entries
            .iter()
            .filter(|e| {
                (documents || e.document.is_none())
                    && e.installation == app.installation
                    && self.candidate(app, e.role, true, &[]).is_some()
            })
            .map(|e| e.role)
            .collect()
    }
    /// Geometry-only restore must never convert a document entry into
    /// an empty launch. Persist the attempt before returning placement.
    pub fn claim_geometry(
        &mut self,
        dir: &Path,
        app: &Record,
        role: u64,
    ) -> io::Result<Option<Entry>> {
        if self
            .candidate(app, role, true, &[])
            .is_none_or(|e| e.document.is_some())
        {
            return Ok(None);
        }
        self.claim(dir, app, role, true, &[])
    }
    /// A terminal has no document or command payload. A document entry
    /// must never be treated as an empty launch by the session adapter.
    pub fn claim_terminal(
        &mut self,
        dir: &Path,
        app: &Record,
        role: u64,
    ) -> io::Result<Option<Entry>> {
        self.claim_geometry(dir, app, role)
    }
    // appd is the single writer for this account. A failed sync after
    // rename can leave disk ahead of memory. Never publish another claim
    // or completion from stale state, even if the requested role matches.
    fn transition(&mut self, dir: &Path, next: Self) -> io::Result<()> {
        if Self::load(dir, self.user)?.as_ref() != Some(self) {
            return Err(bad());
        }
        next.save(dir)?;
        *self = next;
        Ok(())
    }

    /// Claim only from a saved snapshot. Persist the attempt before
    /// handing it to the launcher. An immediate crash still consumes a retry.
    pub fn claim(
        &mut self,
        dir: &Path,
        app: &Record,
        role: u64,
        authorised: bool,
        opened: &[Digest],
    ) -> io::Result<Option<Entry>> {
        let Some(old) = self.candidate(app, role, authorised, opened).copied() else {
            return Ok(None);
        };
        let mut next = self.clone();
        next.last = next.last.checked_add(1).ok_or_else(bad)?;
        let slot = next
            .entries
            .iter_mut()
            .find(|e| **e == old)
            .ok_or_else(bad)?;
        slot.attempt = next.last;
        slot.failures += 1;
        let result = *slot;
        self.transition(dir, next)?;
        Ok(Some(result))
    }
    pub fn stable(&mut self, dir: &Path, entry: Entry) -> io::Result<()> {
        if entry.attempt == 0 {
            return Err(bad());
        }
        let mut next = self.clone();
        let slot = next
            .entries
            .iter_mut()
            .find(|e| **e == entry)
            .ok_or_else(bad)?;
        slot.attempt = 0;
        slot.failures = 0;
        self.transition(dir, next)
    }
    fn encode(&self) -> io::Result<Vec<u8>> {
        let mut b = MAGIC.to_vec();
        b.extend(self.user.to_le_bytes());
        b.extend([self.reopen as u8, self.entries.len() as u8, 0, 0]);
        b.extend(self.last.to_le_bytes());
        for e in &self.entries {
            for id in [
                e.installation,
                e.code,
                e.manifest,
                e.document.unwrap_or_default(),
            ] {
                b.extend(id)
            }
            let g = e.placement;
            for n in [e.role, e.attempt, g.output] {
                b.extend(n.to_le_bytes())
            }
            for n in [g.x as u32, g.y as u32, g.width, g.height] {
                b.extend(n.to_le_bytes())
            }
            b.extend([g.desktop, g.mode, g.prior, g.minimized as u8, e.failures])
        }
        seal(&mut b);
        if b.len() > MAX_BYTES {
            return Err(bad());
        }
        Ok(b)
    }
    fn decode(bytes: &[u8], user: u32) -> io::Result<Self> {
        if !(56..=MAX_BYTES).contains(&bytes.len()) {
            return Err(bad());
        }
        let (mut b, hash) = bytes.split_at(bytes.len() - 32);
        if blake3::hash(b).as_bytes() != hash
            || &get::<8>(&mut b)? != MAGIC
            || u32::from_le_bytes(get(&mut b)?) != user
        {
            return Err(bad());
        }
        let [on, count, 0, 0] = get(&mut b)? else {
            return Err(bad());
        };
        if on > 1 || count as usize > MAX {
            return Err(bad());
        }
        let mut s = Self::new(user, on == 1);
        s.last = u64::from_le_bytes(get(&mut b)?);
        for _ in 0..count {
            let installation = get(&mut b)?;
            let code = get(&mut b)?;
            let manifest = get(&mut b)?;
            let doc = get(&mut b)?;
            let role = u64::from_le_bytes(get(&mut b)?);
            let attempt = u64::from_le_bytes(get(&mut b)?);
            let output = u64::from_le_bytes(get(&mut b)?);
            let x = i32::from_le_bytes(get(&mut b)?);
            let y = i32::from_le_bytes(get(&mut b)?);
            let width = u32::from_le_bytes(get(&mut b)?);
            let height = u32::from_le_bytes(get(&mut b)?);
            let [desktop, mode, prior, min, failures] = get(&mut b)?;
            if min > 1 {
                return Err(bad());
            }
            let placement = Placement {
                x,
                y,
                width,
                height,
                desktop,
                mode,
                prior,
                output,
                minimized: min == 1,
            };
            s.add(Entry {
                installation,
                code,
                manifest,
                document: (doc != [0; 32]).then_some(doc),
                role,
                placement,
                attempt,
                failures,
            })?;
        }
        if !b.is_empty() {
            return Err(bad());
        }
        Ok(s)
    }
    pub fn save(&self, dir: &Path) -> io::Result<()> {
        crate::policy::store::publish(dir, NAME, "reopen.new", &self.encode()?)
    }
    pub fn load(dir: &Path, user: u32) -> io::Result<Option<Self>> {
        let file = match File::open(dir.join(NAME)) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        let mut bytes = Vec::new();
        file.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes)?;
        Self::decode(&bytes, user).map(Some)
    }
}

#[test]
fn geometry_roles_exclude_documents_wrong_generations_and_exhausted_attempts() {
    let record = Record {
        installation: [1; 32],
        code: [2; 32],
        manifest: [3; 32],
        id: "org.sumi.example".into(),
    };
    let placement = Placement {
        x: 10,
        y: 12,
        width: 420,
        height: 240,
        desktop: 1,
        output: 1,
        mode: NORMAL,
        prior: NORMAL,
        minimized: false,
    };
    let mut s = Snapshot::new(9, true);
    for role in 1..=5 {
        s.record(&record, role, placement, None).unwrap();
    }
    s.record(&record, 6, placement, Some([4; 32])).unwrap();
    assert_eq!(s.geometry_roles(&record), vec![1, 2, 3, 4, 5]);
    assert!(
        s.geometry_roles(&Record {
            installation: [5; 32],
            ..record.clone()
        })
        .is_empty()
    );
    assert!(
        s.geometry_roles(&Record {
            code: [5; 32],
            ..record.clone()
        })
        .is_empty()
    );
    assert!(
        s.geometry_roles(&Record {
            manifest: [5; 32],
            ..record.clone()
        })
        .is_empty()
    );
    let dir = std::env::temp_dir().join(format!("sumi-geometry-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    assert!(s.claim_geometry(&dir, &record, 6).unwrap().is_none());
    assert!(s.claim_geometry(&dir, &record, 1).is_err());
    s.save(&dir).unwrap();
    for _ in 0..LIMIT {
        let saved = s.claim_geometry(&dir, &record, 1).unwrap().unwrap();
        assert_eq!(saved.placement, placement);
        s = Snapshot::load(&dir, 9).unwrap().unwrap();
    }
    assert_eq!(s.geometry_roles(&record), vec![2, 3, 4, 5]);
    s.reopen = false;
    assert!(s.geometry_roles(&record).is_empty());
    std::fs::remove_file(dir.join(NAME)).unwrap();
    std::fs::remove_dir(dir).unwrap();
}
