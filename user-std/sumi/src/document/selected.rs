//! An activation carries exactly one broker-confined file connection. Read
//! the selected object itself, never a path, and drop the connection on
//! success or error. The resulting document can be copied to private storage.
use super::{
    Destination, Document, Error, Identity, Prior, Provider, Result, StatReply, Version,
    private::{PrivateEntry, PrivateFile, PrivateFiles, PrivateFolder},
};

mod resume;
pub use resume::remember;

const MAX_OPEN: usize = 8 << 20;
pub struct Selected {
    name: String,
    identity: Identity,
    snapshot: Option<Version>,
}

impl Selected {
    pub fn identity(&self) -> Identity {
        self.identity
    }

    pub(super) fn capture(
        name: &str,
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
            name: name.into(),
            identity,
            snapshot: Some(Version::new(before, bytes)?),
        })
    }

    /// Take the transfer and the name from a validated Intent::Documents
    /// delivery. The name is display-only.
    #[cfg(target_os = "sumi")]
    pub fn read(connection: std::os::sumi::handle::OwnedHandle, name: &str) -> Result<Self> {
        use std::os::sumi::handle::AsRawHandle;
        use sumi_rt::{Handle, deadline_after, file};
        let h = Handle(connection.as_raw_handle());
        let until = deadline_after(10_000_000_000);
        Self::capture(
            name,
            || file::stat_full(h, until).map_err(|_| Error::Denied),
            |len| file::read_all(h, len, until).map_err(|_| Error::Failed),
        )
    }

    /// Host adapter for a file already opened by the caller.
    #[cfg(unix)]
    pub fn read(file: std::fs::File, name: &str) -> Result<Self> {
        use std::os::unix::fs::MetadataExt;
        Self::capture(
            name,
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
    /// Carry the same compare-and-publish precondition to a writer thread.
    /// No selected connection or unbounded read-only contents may escape.
    pub fn private_snapshot(&self) -> Result<Self> {
        let File::Private(handle) = &self.handle else {
            return Err(Error::Denied);
        };
        if self.uncertain {
            return Err(Error::Uncertain);
        }
        if self.version.bytes.len() > super::LIMIT {
            return Err(Error::TooLarge);
        }
        Ok(Self {
            handle: File::Private(handle.snapshot_handle()),
            name: self.name.clone(),
            version: Version {
                id: self.version.id,
                mtime_ns: self.version.mtime_ns,
                bytes: self.version.bytes.clone(),
            },
            uncertain: false,
        })
    }

    /// Record the last verified private version for opt-in session restore.
    /// Keep the opaque bytes in this installation's private storage.
    /// Dirty editor state is outside the document provider.
    pub fn bookmark(&self) -> Result<Vec<u8>> {
        if self.uncertain {
            return Err(Error::Uncertain);
        }
        match &self.handle {
            File::Selected(_) => Err(Error::Denied),
            File::Private(h) => Ok(h.bookmark(self.version.prior())),
        }
    }

    pub fn is_selected(&self) -> bool {
        matches!(self.handle, File::Selected(_))
    }
}

#[derive(Default)]
pub struct Files(PrivateFiles);
impl Files {
    /// An independent provider for background operations. A pending
    /// destination belongs only to the provider that received it.
    pub fn worker(&self) -> Self {
        Self(self.0.worker())
    }

    /// Unix previews only. Use a private, stable test directory. This
    /// adapter cannot guard against concurrent path substitution and
    /// permits only exclusive creation when saving.
    #[cfg(unix)]
    pub fn for_preview(root: std::path::PathBuf) -> Self {
        Self(PrivateFiles::for_preview(root))
    }

    /// Reopen a bookmark only through the current private root. Reading
    /// the returned handle checks the exact version again before exposure.
    pub fn restore(&mut self, bytes: &[u8]) -> Result<File> {
        let mut h = PrivateFile::from_bookmark(bytes)?;
        self.0.read(&mut h)?;
        Ok(File::Private(h))
    }

    pub fn file(name: &str) -> Result<File> {
        PrivateFiles::file(name).map(File::Private)
    }
    pub fn list_in(&self, folder: &PrivateFolder) -> Result<Vec<PrivateEntry>> {
        self.0.list_in(folder)
    }
    pub fn create_folder(&self, folder: &PrivateFolder, name: &str) -> Result<PrivateFolder> {
        self.0.create_folder(folder, name)
    }
    pub fn choose_in(&mut self, folder: &PrivateFolder, name: &str) -> Result<()> {
        self.0.choose_in(folder, name)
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
            File::Selected(s) => {
                let version = s.snapshot.take().ok_or(Error::Stale)?;
                Ok((s.name.clone(), version))
            }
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
