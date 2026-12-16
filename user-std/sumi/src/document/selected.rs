//! An activation carries exactly one broker-confined file connection. Read
//! the selected object itself, never a path, and drop the connection on
//! success or error. The resulting document can be copied to private storage.
use super::{
    Destination, Document, Error, Identity, Prior, Provider, Result, StatReply, Version,
    private::{PrivateFile, PrivateFiles},
};

const MAX_OPEN: usize = 8 << 20;
pub struct Selected {
    identity: Identity,
    snapshot: Option<Version>,
}

impl Selected {
    pub fn identity(&self) -> Identity {
        self.identity
    }

    pub(super) fn capture(
        mut stat: impl FnMut() -> Result<StatReply>,
        fetch: impl FnOnce(usize) -> Result<Vec<u8>>,
    ) -> Result<Self> {
        let before = stat()?;
        if before.size > MAX_OPEN as u64 {
            return Err(Error::TooLarge);
        }
        let len = before.size as usize;
        let identity = Identity::verified(&before, len)?;
        let bytes = fetch(len)?;
        if bytes.len() != len || stat()? != before {
            return Err(Error::Conflict);
        }
        Ok(Self {
            identity,
            snapshot: Some(Version::new(before, bytes)?),
        })
    }

    /// Take the transfer from a validated Intent::Documents delivery.
    #[cfg(target_os = "sumi")]
    pub fn read(connection: std::os::sumi::handle::OwnedHandle) -> Result<Self> {
        use std::os::sumi::handle::AsRawHandle;
        use sumi_rt::{Handle, deadline_after, file};
        let h = Handle(connection.as_raw_handle());
        let until = deadline_after(10_000_000_000);
        Self::capture(
            || file::stat_full(h, until).map_err(|_| Error::Denied),
            |len| file::read_all(h, len, until).map_err(|_| Error::Failed),
        )
    }

    /// Host adapter for a file already opened by the caller.
    #[cfg(unix)]
    pub fn read(file: std::fs::File) -> Result<Self> {
        use std::os::unix::fs::MetadataExt;
        Self::capture(
            || {
                let m = file.metadata().map_err(|_| Error::Denied)?;
                if !m.is_file() {
                    return Err(Error::Invalid);
                }
                Ok(StatReply {
                    file_id: m.ino(),
                    service_id: m.dev(),
                    size: m.len(),
                    kind: sumi_proto::kind::FILE,
                    mtime_ns: (m.mtime() as u64)
                        .wrapping_mul(1_000_000_000)
                        .wrapping_add(m.mtime_nsec() as u64),
                    ..Default::default()
                })
            },
            |len| {
                let mut bytes = vec![0; len];
                std::os::unix::fs::FileExt::read_exact_at(&file, &mut bytes, 0)
                    .map_err(|_| Error::Failed)?;
                Ok(bytes)
            },
        )
    }
}

/// A selected document has no authority to replace anything. Only a
/// successful Save As changes the document to a private file.
pub enum File {
    Selected(Selected),
    Private(PrivateFile),
}

impl Document<File> {
    pub fn is_selected(&self) -> bool {
        matches!(self.handle, File::Selected(_))
    }
}

#[derive(Default)]
pub struct Files(PrivateFiles);
impl Files {
    pub fn file(name: &str) -> Result<File> {
        PrivateFiles::file(name).map(File::Private)
    }
    pub fn list(&self) -> Result<Vec<String>> {
        self.0.list()
    }
    pub fn choose(&mut self, name: &str) -> Result<()> {
        self.0.choose(name)
    }
}
impl Provider for Files {
    type Handle = File;
    fn read(&mut self, handle: &mut File) -> Result<(String, Version)> {
        match handle {
            File::Selected(s) => Ok((
                "Selected document".into(),
                s.snapshot.take().ok_or(Error::Stale)?,
            )),
            File::Private(h) => self.0.read(h),
        }
    }
    fn pick_save(&mut self) -> Result<Destination<File>> {
        let d = self.0.pick_save()?;
        Ok(Destination {
            handle: File::Private(d.handle),
            display_name: d.display_name,
            prior: d.prior,
        })
    }
    fn publish(
        &mut self,
        handle: &mut File,
        prior: Option<Prior<'_>>,
        bytes: &[u8],
    ) -> Result<StatReply> {
        match handle {
            File::Selected(_) => Err(Error::Denied),
            File::Private(h) => self.0.publish(h, prior, bytes),
        }
    }
}
