//! Plain text and binary files in the installation's private /data directory.
//! Save As requires a fresh name. Save publishes against an exact prior version.
use super::{Destination, Error, Prior, Provider, Result, StatReply, Version};
use std::{
    fs,
    path::{Path, PathBuf},
};

const MAX_OPEN: usize = 8 << 20;

pub struct PrivateFile(String);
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
    pub fn file(name: &str) -> Result<PrivateFile> {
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
        Ok(PrivateFile(name.into()))
    }
    pub fn list(&self) -> Result<Vec<String>> {
        let mut files = vec![];
        for (i, item) in fs::read_dir(&self.root)
            .map_err(|_| Error::Denied)?
            .enumerate()
        {
            if i >= 1024 {
                return Err(Error::TooLarge);
            }
            let entry = item.map_err(|_| Error::Failed)?;
            if entry.file_type().map_err(|_| Error::Failed)?.is_file()
                && let Some(s) = entry.file_name().to_str()
                && Self::file(s).is_ok()
            {
                files.push(s.to_owned());
            }
        }
        files.sort();
        Ok(files)
    }
    /// Set a single-use destination after the user chooses a new filename.
    pub fn choose(&mut self, name: &str) -> Result<()> {
        self.chosen = None;
        self.chosen = Some(Self::file(name)?);
        Ok(())
    }
}
impl Provider for PrivateFiles {
    type Handle = PrivateFile;
    fn read(&mut self, h: &mut PrivateFile) -> Result<(String, Version)> {
        let (stat, bytes) = snapshot(&self.root.join(&h.0))?;
        Ok((h.0.clone(), Version::new(stat, bytes)?))
    }
    fn pick_save(&mut self) -> Result<Destination<PrivateFile>> {
        let handle = self.chosen.take().ok_or(Error::Cancelled)?;
        Ok(Destination {
            display_name: handle.0.clone(),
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
        let path = self.root.join(&h.0);
        #[cfg(target_os = "sumi")]
        atomic(&self.root, &h.0, prior, bytes)?;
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
