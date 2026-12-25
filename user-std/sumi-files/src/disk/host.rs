//! The Mac's disk, where the tests run.
use super::Disk;
use crate::{
    list::{self, Kind, Meta, Trouble, trouble},
    place::Place,
};
use std::{
    ffi::{CString, c_char, c_int, c_uint},
    fs::{self, DirBuilder, File, OpenOptions, Permissions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, symlink},
    path::Path,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::{Duration, UNIX_EPOCH},
};

/// See [`Disk`].
pub struct Volumes {
    home: Place,
}

impl Volumes {
    pub fn new(home: Place) -> Self {
        Self { home }
    }
}

fn path(at: &Place) -> &Path {
    Path::new(at.as_str())
}

/// The kind of what is at `at`, which must be there.
fn kind(at: &Place) -> Result<Kind, Trouble> {
    list::look(at).map(|(kind, _)| kind)
}

fn fill(
    from: &mut File,
    to: &mut File,
    cancel: &AtomicBool,
    moved: &mut dyn FnMut(u64),
) -> Result<(), Trouble> {
    let mut piece = vec![0; 32 << 10];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Trouble::Cancelled);
        }
        let len = from.read(&mut piece).map_err(trouble)?;
        if len == 0 {
            return Ok(());
        }
        to.write_all(&piece[..len]).map_err(trouble)?;
        moved(len as u64);
    }
}

fn new_file(at: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(at)
}

/// `renamex_np` with `RENAME_EXCL`, which `std` does not have.
#[cfg(target_os = "macos")]
fn rename_exclusive(from: &Place, to: &Place) -> Result<(), Trouble> {
    unsafe extern "C" {
        fn renamex_np(from: *const c_char, to: *const c_char, flags: c_uint) -> c_int;
    }
    const RENAME_EXCL: c_uint = 4;
    let text = |place: &Place| CString::new(place.as_str()).map_err(|_| Trouble::NotPossible);
    let (from, to) = (text(from)?, text(to)?);
    // SAFETY: both are texts with a zero at the end that live until the call is over.
    match unsafe { renamex_np(from.as_ptr(), to.as_ptr(), RENAME_EXCL) } {
        0 => Ok(()),
        _ => Err(trouble(io::Error::last_os_error())),
    }
}

#[cfg(not(target_os = "macos"))]
fn rename_exclusive(_: &Place, _: &Place) -> Result<(), Trouble> {
    Err(Trouble::NotPossible)
}

impl Disk for Volumes {
    fn home(&self) -> &Place {
        &self.home
    }

    fn random(&self) -> Result<u64, Trouble> {
        let mut bytes = [0; 8];
        let source = File::open("/dev/urandom");
        let read = source.and_then(|mut source| source.read_exact(&mut bytes));
        read.map_err(trouble)?;
        Ok(u64::from_ne_bytes(bytes))
    }

    fn look(&self, at: &Place) -> Result<(Kind, Meta), Trouble> {
        list::look(at)
    }

    fn names(&self, at: &Place, each: &mut dyn FnMut(&str) -> bool) -> Result<(), Trouble> {
        // `read_dir` would follow a link.
        if !matches!(kind(at)?, Kind::Folder | Kind::App) {
            return Err(Trouble::Gone);
        }
        for entry in fs::read_dir(path(at)).map_err(trouble)? {
            // A name on Sumi is always a text.
            if let Ok(name) = entry.map_err(trouble)?.file_name().into_string()
                && !each(&name)
            {
                break;
            }
        }
        Ok(())
    }

    fn make_folder(&self, at: &Place, mode: u16) -> Result<(), Trouble> {
        let mode = u32::from(mode);
        let made = DirBuilder::new().mode(mode).create(path(at));
        made.map_err(trouble)?;
        // What the process masks out.
        fs::set_permissions(path(at), Permissions::from_mode(mode)).map_err(trouble)
    }

    fn copy_file(
        &self,
        from: &Place,
        to: &Place,
        cancel: &AtomicBool,
        moved: &mut dyn FnMut(u64),
    ) -> Result<(), Trouble> {
        if kind(from)? != Kind::File {
            return Err(Trouble::NotPossible);
        }
        let mut source = File::open(path(from)).map_err(trouble)?;
        let mut copy = new_file(path(to)).map_err(trouble)?;
        let done = fill(&mut source, &mut copy, cancel, moved);
        if done.is_err() {
            let _ = fs::remove_file(path(to));
        }
        done
    }

    fn copy_link(&self, from: &Place, to: &Place) -> Result<(), Trouble> {
        let target = fs::read_link(path(from)).map_err(trouble)?;
        symlink(target, path(to)).map_err(trouble)
    }

    fn rename_new(&self, from: &Place, to: &Place) -> Result<(), Trouble> {
        rename_exclusive(from, to)
    }

    fn set(&self, at: &Place, mode: Option<u16>, mtime_ns: Option<u64>) -> Result<(), Trouble> {
        match kind(at)? {
            Kind::File => {}
            Kind::Folder | Kind::App if mtime_ns.is_none() => {}
            _ => return Err(Trouble::NotPossible),
        }
        // The new mode can forbid what the time needs.
        if let Some(ns) = mtime_ns {
            let time = UNIX_EPOCH + Duration::from_nanos(ns);
            let set = File::open(path(at)).and_then(|file| file.set_modified(time));
            set.map_err(trouble)?;
        }
        if let Some(mode) = mode {
            let mode = Permissions::from_mode(u32::from(mode));
            fs::set_permissions(path(at), mode).map_err(trouble)?;
        }
        Ok(())
    }

    fn write_new(&self, at: &Place, bytes: &[u8]) -> Result<(), Trouble> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let folder = at.parent().ok_or(Trouble::NotPossible)?;
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let part = path(&folder).join(format!(".new-{}-{number}", std::process::id()));
        let mut file = new_file(&part).map_err(trouble)?;
        // A second name for a file is refused if something has it.
        let done = file
            .write_all(bytes)
            .and_then(|()| fs::hard_link(&part, path(at)));
        let _ = fs::remove_file(&part);
        done.map_err(trouble)
    }

    fn read(&self, at: &Place, most: usize) -> Result<Vec<u8>, Trouble> {
        if kind(at)? != Kind::File {
            return Err(Trouble::NotPossible);
        }
        let mut bytes = Vec::new();
        let file = File::open(path(at)).map_err(trouble)?;
        let read = file.take(most as u64 + 1).read_to_end(&mut bytes);
        read.map_err(trouble)?;
        if bytes.len() > most {
            return Err(Trouble::NotPossible);
        }
        Ok(bytes)
    }

    fn sync(&self, at: &Place) -> Result<(), Trouble> {
        if kind(at)? != Kind::File {
            return Err(Trouble::NotPossible);
        }
        let file = File::open(path(at));
        file.and_then(|file| file.sync_all()).map_err(trouble)
    }

    fn remove_file(&self, at: &Place) -> Result<(), Trouble> {
        if matches!(kind(at)?, Kind::Folder | Kind::App) {
            return Err(Trouble::NotPossible);
        }
        fs::remove_file(path(at)).map_err(trouble)
    }

    fn remove_folder(&self, at: &Place) -> Result<(), Trouble> {
        if !matches!(kind(at)?, Kind::Folder | Kind::App) {
            return Err(Trouble::NotPossible);
        }
        fs::remove_dir(path(at)).map_err(trouble)
    }
}
