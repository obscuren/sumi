//! Plain text and binary files in the installation's private /data directory.
//! Save As requires a fresh name. Save publishes against an exact prior version.
//!
//! Sumi's private mount has no symlink support. Unix is a host test
//! adapter for an isolated, stable directory only. It rejects links
//! during traversal but cannot prevent concurrent path substitution.
mod bookmark;
use super::{Destination, Error, Prior, Provider, Result, StatReply, Version};
use std::{
    fs,
    path::{Path, PathBuf},
};

const MAX_OPEN: usize = 8 << 20;

const MAX_DEPTH: usize = 16;
const MAX_ENTRIES: usize = 1024;

/// A validated relative location. Default denotes the private root.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrivateFolder(String);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PrivateEntry {
    Folder(String),
    File(String),
}

pub struct PrivateFile {
    expected: Option<blake3::Hash>,
    folder: PrivateFolder,
    name: String,
}

impl PrivateFile {
    pub(super) fn snapshot_handle(&self) -> Self {
        Self {
            expected: self.expected,
            folder: self.folder.clone(),
            name: self.name.clone(),
        }
    }
}

impl PrivateFolder {
    /// Relative breadcrumb for display. Navigation accepts one segment at a time.
    pub fn path(&self) -> &str {
        &self.0
    }

    pub fn parent(&self) -> Option<Self> {
        (!self.0.is_empty()).then(|| Self(self.0.rsplit_once('/').map_or("", |(p, _)| p).into()))
    }

    pub fn child(&self, name: &str) -> Result<Self> {
        self.validate(name)?;
        if self.0.split_terminator('/').count() >= MAX_DEPTH {
            return Err(Error::TooLarge);
        }
        Ok(Self(if self.0.is_empty() {
            name.into()
        } else {
            format!("{}/{name}", self.0)
        }))
    }

    pub fn file(&self, name: &str) -> Result<PrivateFile> {
        self.validate(name)?;
        Ok(PrivateFile {
            expected: None,
            folder: self.clone(),
            name: name.into(),
        })
    }

    fn validate(&self, name: &str) -> Result<()> {
        if name.trim().is_empty()
            || name.starts_with('.')
            || name.len() > 128
            || name.contains(['/', '\\'])
            || name.chars().any(|c| {
                c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
            })
        {
            return Err(Error::Invalid);
        }
        let prefix = "/data/".len() + self.0.len() + usize::from(!self.0.is_empty());
        if prefix + name.len() > sumi_proto::PATH_MAX {
            return Err(Error::TooLarge);
        }
        Ok(())
    }
}
pub struct PrivateFiles {
    root: PathBuf,
    chosen: Option<PrivateFile>,
}
impl Default for PrivateFiles {
    fn default() -> Self {
        Self {
            root: "/data".into(),
            chosen: None,
        }
    }
}
impl PrivateFiles {
    pub(super) fn worker(&self) -> Self {
        Self {
            root: self.root.clone(),
            chosen: None,
        }
    }

    #[cfg(unix)]
    pub(super) fn for_preview(root: PathBuf) -> Self {
        Self { root, chosen: None }
    }

    pub fn file(name: &str) -> Result<PrivateFile> {
        PrivateFolder::default().file(name)
    }

    fn directory(&self, folder: &PrivateFolder) -> Result<PathBuf> {
        let mut path = self.root.clone();
        #[cfg(unix)]
        if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
            return Err(Error::Denied);
        }
        for component in folder.0.split_terminator('/') {
            path.push(component);
            #[cfg(unix)]
            if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
                return Err(Error::Denied);
            }
        }
        Ok(path)
    }

    pub fn create_folder(&self, folder: &PrivateFolder, name: &str) -> Result<PrivateFolder> {
        let child = folder.child(name)?;
        fs::create_dir(self.directory(folder)?.join(name)).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => Error::Conflict,
            std::io::ErrorKind::PermissionDenied => Error::Denied,
            _ => Error::Failed,
        })?;
        Ok(child)
    }

    /// Folders first, then files. Hidden, unsafe and unreachable names
    /// are omitted. An oversized directory never yields a partial page.
    pub fn list_in(&self, folder: &PrivateFolder) -> Result<Vec<PrivateEntry>> {
        let mut entries = vec![];
        visit(&self.directory(folder)?, |name, kind| {
            if kind == sumi_proto::kind::DIR && folder.child(name).is_ok() {
                entries.push(PrivateEntry::Folder(name.into()));
            } else if kind == sumi_proto::kind::FILE && folder.validate(name).is_ok() {
                entries.push(PrivateEntry::File(name.into()));
            }
        })?;
        entries.sort();
        entries.dedup();
        Ok(entries)
    }

    pub fn list(&self) -> Result<Vec<String>> {
        Ok(self
            .list_in(&PrivateFolder::default())?
            .into_iter()
            .filter_map(|entry| match entry {
                PrivateEntry::File(name) => Some(name),
                PrivateEntry::Folder(_) => None,
            })
            .collect())
    }

    pub fn choose_in(&mut self, folder: &PrivateFolder, name: &str) -> Result<()> {
        self.chosen = None;
        self.chosen = Some(folder.file(name)?);
        Ok(())
    }
    /// Set a single-use destination after the user chooses a new filename.
    pub fn choose(&mut self, name: &str) -> Result<()> {
        self.choose_in(&PrivateFolder::default(), name)
    }
}
#[cfg(unix)]
fn visit(path: &Path, mut add: impl FnMut(&str, u32)) -> Result<()> {
    for (i, item) in fs::read_dir(path).map_err(|_| Error::Denied)?.enumerate() {
        if i >= MAX_ENTRIES {
            return Err(Error::TooLarge);
        }
        let entry = item.map_err(|_| Error::Failed)?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let kind = entry.file_type().map_err(|_| Error::Failed)?;
        if kind.is_dir() {
            add(name, sumi_proto::kind::DIR);
        }
        if kind.is_file() {
            add(name, sumi_proto::kind::FILE);
        }
    }
    Ok(())
}

// Sumi std read_dir materialises every page up front. Stop at our own
// bound, counting even names excluded from the visible listing.
#[cfg(target_os = "sumi")]
fn visit(path: &Path, add: impl FnMut(&str, u32)) -> Result<()> {
    use std::os::sumi::{handle::AsRawHandle, ns};
    use sumi_proto::{
        HEADER_LEN,
        dir::{READ_DIR_MAX, ReadDir, ReadDirReply},
    };
    use sumi_rt::{Handle, call, deadline_after};
    let conn = ns::open(path.to_str().ok_or(Error::Invalid)?, 0).map_err(|_| Error::Denied)?;
    let handle = Handle(conn.as_raw_handle());
    let until = deadline_after(10_000_000_000);
    let mut reply = vec![0; HEADER_LEN + 10 + READ_DIR_MAX];
    pages(
        |cursor| {
            let mut msg = [0; HEADER_LEN + 8];
            let n = ReadDir { cursor }
                .encode(&mut msg)
                .map_err(|_| Error::Invalid)?;
            let info = call(handle, &mut msg[..n], &[], &mut reply, &mut [], until)
                .map_err(|_| Error::Failed)?;
            let bytes = reply.get(..info.bytes as usize).ok_or(Error::Failed)?;
            if info.stamp.pid == 0
                || sumi_proto::Header::decode(bytes)
                    .map_err(|_| Error::Failed)?
                    .status
                    != sumi_proto::OK
            {
                return Err(Error::Denied);
            }
            let page = ReadDirReply::decode(bytes).map_err(|_| Error::Failed)?;
            Ok((
                page.next_cursor,
                page.entries
                    .into_iter()
                    .map(|e| (e.name.to_owned(), e.kind))
                    .collect(),
            ))
        },
        add,
    )
}

#[cfg(any(test, target_os = "sumi"))]
fn pages(
    mut read: impl FnMut(u64) -> Result<(u64, Vec<(String, u32)>)>,
    mut add: impl FnMut(&str, u32),
) -> Result<()> {
    let mut cursor = 0;
    let mut left = MAX_ENTRIES;
    loop {
        let (next, entries) = read(cursor)?;
        left = left.checked_sub(entries.len()).ok_or(Error::TooLarge)?;
        if next != 0 && (entries.is_empty() || next == cursor) {
            return Err(Error::Failed);
        }
        for (name, kind) in entries {
            add(&name, kind);
        }
        if next == 0 {
            return Ok(());
        }
        if left == 0 {
            return Err(Error::TooLarge);
        }
        cursor = next;
    }
}

#[cfg(test)]
#[test]
fn listing_stops_on_stalled_or_oversized_pages() {
    assert_eq!(pages(|_| Ok((3, vec![])), |_, _| {}), Err(Error::Failed));
    let mut count = 0;
    let result = pages(
        |cursor| Ok((cursor + 1, vec![("a".into(), sumi_proto::kind::FILE); 128])),
        |_, _| count += 1,
    );
    assert_eq!(result, Err(Error::TooLarge));
    assert_eq!(count, MAX_ENTRIES);
    assert_eq!(
        pages(
            |_| Ok((0, vec![("a".into(), sumi_proto::kind::FILE); MAX_ENTRIES])),
            |_, _| {}
        ),
        Ok(())
    );
}

impl Provider for PrivateFiles {
    type Handle = PrivateFile;
    fn read(&mut self, h: &mut PrivateFile) -> Result<(String, Version)> {
        let (stat, bytes) = snapshot(&self.directory(&h.folder)?.join(&h.name))?;
        let version = Version::new(stat, bytes)?;
        h.check(Some(version.prior()))?;
        Ok((h.name.clone(), version))
    }
    fn pick_save(&mut self) -> Result<Destination<PrivateFile>> {
        let handle = self.chosen.take().ok_or(Error::Cancelled)?;
        Ok(Destination {
            display_name: handle.name.clone(),
            handle,
            prior: None,
        })
    }
    fn publish(
        &mut self,
        h: &mut PrivateFile,
        prior: Option<Prior<'_>>,
        bytes: &[u8],
    ) -> Result<StatReply> {
        h.check(prior)?;
        let directory = self.directory(&h.folder)?;
        let path = directory.join(&h.name);
        #[cfg(target_os = "sumi")]
        atomic(&directory, &h.name, prior, bytes)?;
        #[cfg(unix)]
        {
            // Host previews have no KuraFS service. Only permit exclusive creation.
            use std::io::Write;
            if prior.is_some() {
                return Err(Error::Denied);
            }

            let mut file = fs::File::create_new(&path).map_err(|e| match e.kind() {
                std::io::ErrorKind::AlreadyExists => Error::Conflict,
                std::io::ErrorKind::PermissionDenied => Error::Denied,
                _ => Error::Failed,
            })?;
            // Never unlink by name after a failed write: it could already refer to
            // another object. The caller must retain its dirty buffer on uncertainty.
            file.write_all(bytes).map_err(|_| Error::Uncertain)?;
            drop(file);
        }
        let (stat, saved) = snapshot(&path).map_err(|_| Error::Uncertain)?;
        if saved != bytes {
            return Err(Error::Uncertain);
        }
        // A successful atomic replacement binds the document to its new
        // version. Future saves use the usual compare-and-publish check.
        h.expected = None;
        Ok(stat)
    }
}

#[cfg(target_os = "sumi")]
fn snapshot(path: &Path) -> Result<(StatReply, Vec<u8>)> {
    use std::os::sumi::{handle::AsRawHandle, ns};
    use sumi_rt::{Handle, deadline_after, file};
    let conn = ns::open(path.to_str().ok_or(Error::Invalid)?, 0).map_err(|_| Error::Denied)?;
    let handle = Handle(conn.as_raw_handle());
    let until = deadline_after(10_000_000_000);
    let stat = file::stat_full(handle, until).map_err(|_| Error::Denied)?;
    if stat.size > MAX_OPEN as u64 {
        return Err(Error::TooLarge);
    }
    let bytes = file::read_all(handle, MAX_OPEN, until).map_err(|_| Error::Failed)?;
    if file::stat_full(handle, until) != Ok(stat) {
        return Err(Error::Conflict);
    }
    Ok((stat, bytes))
}

#[cfg(unix)]
fn snapshot(path: &Path) -> Result<(StatReply, Vec<u8>)> {
    use std::{io::Read, os::unix::fs::MetadataExt};
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
        return Err(Error::Denied);
    }
    let file = fs::File::open(path).map_err(|_| Error::Denied)?;
    let info = || {
        let meta = file.metadata().map_err(|_| Error::Failed)?;
        Ok(StatReply {
            file_id: meta.ino(),
            service_id: meta.dev(),
            mtime_ns: (meta.mtime() as u64)
                .wrapping_mul(1_000_000_000)
                .wrapping_add(meta.mtime_nsec() as u64),
            size: meta.len(),
            kind: sumi_proto::kind::FILE,
            ..Default::default()
        })
    };
    let stat = info()?;
    let mut bytes = Vec::new();
    (&file)
        .take(MAX_OPEN as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Failed)?;
    if bytes.len() > MAX_OPEN {
        return Err(Error::TooLarge);
    }
    if info()? != stat {
        return Err(Error::Conflict);
    }
    Ok((stat, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;
    #[test]
    fn exclusive_plain_text_and_scoped_names() {
        let root = std::env::temp_dir().join(format!(
            "sumi-private-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir(&root).unwrap();
        let mut files = PrivateFiles {
            root: root.clone(),
            chosen: None,
        };
        for name in ["", "..", "/home/name", "../other", "a/b", "\n"] {
            assert!(files.choose(name).is_err());
        }
        files.choose("hello.c").unwrap();
        let mut doc = Document::save_as(&mut files, None, b"hello", |_| false).unwrap();
        assert_eq!(files.list().unwrap(), ["hello.c"]);
        assert_eq!(doc.save(&mut files, b"other"), Err(Error::Denied));
        files.choose("hello.c").unwrap();
        assert!(matches!(
            Document::save_as(&mut files, None, b"overwrite", |_| false),
            Err(Error::Conflict)
        ));
        let opened = Document::open(&mut files, PrivateFiles::file("hello.c").unwrap()).unwrap();
        assert_eq!(opened.identity(), doc.identity());
        assert_eq!(opened.version().bytes(), b"hello");
        fs::remove_file(root.join("hello.c")).unwrap();
        fs::remove_dir(root).unwrap();
    }
}

#[cfg(target_os = "sumi")]
fn atomic(root: &Path, name: &str, prior: Option<Prior<'_>>, bytes: &[u8]) -> Result<()> {
    use std::os::sumi::{handle::AsRawHandle, ns};
    use sumi_proto::{
        Header,
        dir::publish::{CHUNK, MAX_REQUEST, PUBLISH, Part, Publish, STAGE},
    };
    use sumi_rt::{Handle, call, deadline_after};
    let conn = ns::open(root.to_str().ok_or(Error::Invalid)?, 0).map_err(|_| Error::Denied)?;
    let handle = Handle(conn.as_raw_handle());
    let until = deadline_after(10_000_000_000);
    let send = |msg: &mut [u8], ordinal: u32| {
        let mut reply = [0; 16];
        let info =
            call(handle, msg, &[], &mut reply, &mut [], until).map_err(|_| Error::Uncertain)?;
        let h = Header::decode(&reply).map_err(|_| Error::Uncertain)?;
        if info.bytes != 16 || h.flags != 0 || h.ordinal != ordinal || info.stamp.pid == 0 {
            return Err(Error::Uncertain);
        }
        match h.status {
            sumi_proto::OK => Ok(()),
            sumi_proto::EXISTS | sumi_proto::BUSY | sumi_proto::NOT_FOUND => Err(Error::Conflict),
            sumi_proto::IO => Err(Error::Uncertain),
            _ => Err(Error::Denied),
        }
    };
    let mut message = vec![0; MAX_REQUEST];
    let len = Publish { name, prior, bytes }
        .encode(&mut message)
        .map_err(|_| Error::Invalid)?;
    if len <= sumi_abi::MSG_MAX_BYTES {
        return send(&mut message[..len], PUBLISH);
    }
    let mut part = vec![0; sumi_abi::MSG_MAX_BYTES];
    // Exactly one stream on this freshly opened private directory connection.
    for (i, data) in message[..len].chunks(CHUNK).enumerate() {
        let n = Part {
            token: 1,
            offset: (i * CHUNK) as u32,
            total: len as u32,
            data,
        }
        .encode(&mut part)
        .map_err(|_| Error::Invalid)?;
        send(&mut part[..n], STAGE)?;
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod folders {
    use super::*;
    use crate::document::Document;

    #[test]
    fn bounded_component_navigation() {
        let root = PrivateFolder::default();
        assert_eq!(root.path(), "");
        assert_eq!(root.parent(), None);
        for name in [
            "",
            ".",
            "..",
            ".hidden",
            "a/b",
            "/home",
            "a\\b",
            "x\u{202e}",
            " x\n",
        ] {
            assert_eq!(root.child(name), Err(Error::Invalid));
            assert!(root.file(name).is_err());
        }
        let mut folder = root.clone();
        for _ in 0..16 {
            folder = folder.child("a").unwrap();
        }
        assert_eq!(folder.child("b"), Err(Error::TooLarge));
        for _ in 0..16 {
            folder = folder.parent().unwrap();
        }
        assert_eq!(folder, root);
        for _ in 0..7 {
            folder = folder.child(&"x".repeat(128)).unwrap();
        }
        assert!(matches!(
            folder.file(&"y".repeat(128)),
            Err(Error::TooLarge)
        ));
    }

    #[test]
    fn nested_open_and_save_preserve_identity_and_refuse_links() {
        use std::os::unix::fs::symlink;
        let temp = std::env::temp_dir().join(format!(
            "sumi-folders-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir(&temp).unwrap();
        let data = temp.join("data");
        fs::create_dir(&data).unwrap();
        let mut p = PrivateFiles {
            root: data.clone(),
            chosen: None,
        };
        let root = PrivateFolder::default();
        let a = p.create_folder(&root, "a").unwrap();
        let b = p.create_folder(&a, "b").unwrap();
        assert_eq!(b.path(), "a/b");
        assert_eq!(b.parent(), Some(a.clone()));
        assert_eq!(p.create_folder(&a, "b"), Err(Error::Conflict));
        fs::write(data.join("note"), "root").unwrap();
        p.choose_in(&b, "note").unwrap();
        let saved = Document::save_as(&mut p, None, b"nested", |_| false).unwrap();
        let reopened = Document::open(&mut p, b.file("note").unwrap()).unwrap();
        let other = Document::open(&mut p, root.file("note").unwrap()).unwrap();
        assert_eq!(saved.identity(), reopened.identity());
        assert_ne!(saved.identity(), other.identity());
        assert_eq!(reopened.version().bytes(), b"nested");
        assert_eq!(other.version().bytes(), b"root");
        p.choose_in(&a, "fresh").unwrap();
        assert_eq!(p.choose_in(&b, ".."), Err(Error::Invalid));
        assert!(matches!(p.pick_save(), Err(Error::Cancelled)));
        symlink(&temp, data.join("link")).unwrap();
        symlink(data.join("note"), data.join("alias")).unwrap();
        assert_eq!(
            p.list_in(&root).unwrap(),
            [
                PrivateEntry::Folder("a".into()),
                PrivateEntry::File("note".into())
            ]
        );
        assert!(Document::open(&mut p, root.file("alias").unwrap()).is_err());
        let link = root.child("link").unwrap();
        assert_eq!(p.list_in(&link), Err(Error::Denied));
        assert!(p.create_folder(&link, "outside").is_err());
        p.choose_in(&b, "fresh").unwrap();
        fs::rename(data.join("a"), data.join("old")).unwrap();
        symlink(&temp, data.join("a")).unwrap();
        fs::create_dir(temp.join("b")).unwrap();
        fs::write(temp.join("b/note"), "external").unwrap();
        assert!(Document::open(&mut p, b.file("note").unwrap()).is_err());
        assert!(Document::save_as(&mut p, None, b"unsafe", |_| false).is_err());
        assert!(!temp.join("b/fresh").exists());
        assert!(!temp.join("outside").exists());
        fs::remove_dir_all(temp).unwrap();
    }
}
