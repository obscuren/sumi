//! A folder of the Mac, where the tests run.
use super::{Folder, Kind, Meta, Trouble};
use crate::{list::Identity, place::Place};
use std::{
    fs::{self, FileType},
    io,
    os::unix::fs::MetadataExt,
    path::PathBuf,
};

pub struct Open(PathBuf);

impl Open {
    pub fn new(place: &Place) -> Result<Self, Trouble> {
        Ok(Self(place.as_str().into()))
    }
}

/// An error of the disk, for which `std` has no name.
const EIO: i32 = 5;

pub(crate) fn trouble(e: io::Error) -> Trouble {
    match e.kind() {
        _ if e.raw_os_error() == Some(EIO) => Trouble::Damaged,
        io::ErrorKind::AlreadyExists | io::ErrorKind::DirectoryNotEmpty => Trouble::Exists,
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Trouble::Full,
        io::ErrorKind::CrossesDevices => Trouble::OtherVolume,
        io::ErrorKind::IsADirectory | io::ErrorKind::Unsupported => Trouble::NotPossible,
        io::ErrorKind::PermissionDenied => Trouble::NotAllowed,
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Trouble::Gone,
        _ => Trouble::NotAnswered,
    }
}

fn kind(name: &str, kind: FileType) -> Kind {
    if kind.is_dir() {
        Kind::of_folder(name)
    } else if kind.is_file() {
        Kind::File
    } else if kind.is_symlink() {
        Kind::Link
    } else {
        Kind::Other
    }
}

impl Folder for Open {
    fn names(&mut self) -> Result<Vec<(String, Kind)>, Trouble> {
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.0).map_err(trouble)? {
            let entry = entry.map_err(trouble)?;
            // A name on Sumi is always a text.
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let kind = kind(&name, entry.file_type().map_err(trouble)?);
            names.push((name, kind));
        }
        Ok(names)
    }

    fn look(&mut self, name: &str) -> Result<(Kind, Meta), Trouble> {
        // Of the link itself.
        let meta = fs::symlink_metadata(self.0.join(name)).map_err(trouble)?;
        let seconds = u64::try_from(meta.mtime()).unwrap_or(0);
        let nanos = u64::try_from(meta.mtime_nsec()).unwrap_or(0);
        Ok((
            kind(name, meta.file_type()),
            Meta {
                size: meta.len(),
                mtime_ns: seconds.saturating_mul(1_000_000_000).saturating_add(nanos),
                mode: (meta.mode() & 0o7777) as u16,
                id: Identity {
                    service: meta.dev(),
                    file: meta.ino(),
                },
            },
        ))
    }

    fn silent(&self) -> bool {
        false
    }
}
