//! The file services of Sumi.
//!
//! Each call opens the folder that it is about and names what is in it, so that a folder above it
//! that gets another name meanwhile changes nothing. Not with `std::fs`, which waits for an answer
//! without an end.
use super::Disk;
use crate::{
    clone::{response, share},
    list::{self, Connection, Kind, Meta, Trouble, trouble},
    place::Place,
};
use std::sync::atomic::{AtomicBool, Ordering};
use sumi_proto::{
    BAD_MESSAGE, BUSY, CANCELLED, HEADER_LEN, Header, NOT_DIR, OK, Status, UNSUPPORTED,
    dir::{CREATE, DIRECTORY, EXCLUSIVE, Mkdir, SetMode, Unlink, WRITE, publish::Publish},
    file::{READ_MAX, SetTimes, Sync, Write, WriteReply},
    from_error, kind,
};
use sumi_rt::{call, deadline_after, file, ns, random_get};

/// How long a service has for one answer.
const ANSWER_NS: u64 = 10_000_000_000;
/// How long it has to bring all that was done to the disk.
const SYNC_NS: u64 = 60_000_000_000;

/// See [`Disk`].
pub struct Volumes {
    home: Place,
}

impl Volumes {
    pub fn new(home: Place) -> Self {
        Self { home }
    }
}

impl Connection {
    /// Opens `path` below this. The second value is a [`kind`].
    fn open(&self, path: &str, flags: u32) -> Result<(Connection, u32), Status> {
        let until = deadline_after(ANSWER_NS);
        // A new file is for this user alone until it gets its mode.
        ns::open_mode(self.0, path, flags, 0o600, until).map(|(to, node)| (Self(to), node))
    }

    /// Asks for something that is answered with a status only.
    fn ask(
        &self,
        len: usize,
        encode: impl FnOnce(&mut [u8]) -> Result<usize, Status>,
        time: u64,
    ) -> Result<(), Status> {
        let mut request = vec![0; HEADER_LEN + len];
        let len = encode(&mut request)?;
        let request = &mut request[..len];
        let mut reply = [0; HEADER_LEN];
        let until = deadline_after(time);
        let got = call(self.0, request, &[], &mut reply, &mut [], until).map_err(from_error)?;
        if got.handles != 0 || got.bytes as usize != reply.len() {
            return Err(BAD_MESSAGE);
        }
        match response(request, &reply)? {
            OK => Ok(()),
            status => Err(status),
        }
    }

    fn write(&self, offset: u64, bytes: &[u8]) -> Result<(), Status> {
        let write = Write { offset, bytes };
        let mut request = vec![0; write.encoded_len()];
        let len = write.encode(&mut request)?;
        let mut reply = [0; HEADER_LEN + 4];
        let until = deadline_after(ANSWER_NS);
        let request = &mut request[..len];
        let got = call(self.0, request, &[], &mut reply, &mut [], until).map_err(from_error)?;
        let reply = &reply[..(got.bytes as usize).min(reply.len())];
        let header = Header::decode(reply)?;
        if header.status != OK {
            return Err(header.status);
        }
        match WriteReply::decode(reply)?.written as usize {
            written if written == bytes.len() => Ok(()),
            // It says no more than that, and nothing of a damaged disk.
            _ => Err(BAD_MESSAGE),
        }
    }

    fn unlink(&self, name: &str) -> Result<(), Status> {
        let unlink = Unlink { path: name };
        self.ask(name.len() + 8, |b| unlink.encode(b), ANSWER_NS)
    }
}

fn root() -> Result<Connection, Status> {
    // Without a way in nobody could be asked, which does not mean that nothing is there.
    ns::root().map(Connection).ok_or(BUSY)
}

/// The open folder that `at` is in, and its name there.
fn above(at: &Place) -> Result<(Connection, &str), Status> {
    let name = at.name().ok_or(UNSUPPORTED)?;
    let folder = at.parent().ok_or(UNSUPPORTED)?;
    let (folder, _) = root()?.open(folder.as_str(), DIRECTORY)?;
    Ok((folder, name))
}

/// The open file `name` in `folder`, for something that needs no more than one of the two rights.
fn open_file(folder: &Connection, name: &str) -> Result<Connection, Status> {
    let (file, node) = folder.open(name, 0).or_else(|_| folder.open(name, WRITE))?;
    if node != kind::FILE {
        return Err(UNSUPPORTED);
    }
    Ok(file)
}

fn fill(
    from: &Connection,
    to: &Connection,
    cancel: &AtomicBool,
    moved: &mut dyn FnMut(u64),
) -> Result<(), Status> {
    let mut piece = vec![0; READ_MAX];
    let mut offset = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED);
        }
        let len = file::read(from.0, offset, &mut piece, deadline_after(ANSWER_NS))?;
        if len == 0 {
            return Ok(());
        }
        to.write(offset, &piece[..len])?;
        offset += len as u64;
        moved(len as u64);
    }
}

fn copy(
    from: &Place,
    to: &Place,
    cancel: &AtomicBool,
    moved: &mut dyn FnMut(u64),
) -> Result<(), Status> {
    let (folder, name) = above(from)?;
    let (source, node) = folder.open(name, 0)?;
    if node != kind::FILE {
        return Err(UNSUPPORTED);
    }
    let size = file::stat(source.0, deadline_after(ANSWER_NS))?;
    let (folder, name) = above(to)?;
    let stop = || cancel.load(Ordering::Relaxed);
    match share(source.0, folder.0, name, 0o600, &stop) {
        Ok(true) => {
            moved(size);
            return Ok(());
        }
        // One such copy at a time for a whole pool. This one may have begun and waited too long, and
        // then another one came. It got no name, and the service has let go of it.
        Ok(false) | Err(BUSY) => {}
        Err(status) => return Err(status),
    }
    let (new, _) = folder.open(name, CREATE | EXCLUSIVE | WRITE)?;
    let done = fill(&source, &new, cancel, moved);
    if done.is_err() && is_still(&folder, name, &new) {
        let _ = folder.unlink(name);
    }
    done
}

/// Whether `name` is still the name of the open `file`.
fn is_still(folder: &Connection, name: &str, file: &Connection) -> bool {
    let id = |file: &Connection| {
        let stat = file::stat_full(file.0, deadline_after(ANSWER_NS)).ok()?;
        Some((stat.service_id, stat.file_id))
    };
    open_file(folder, name).is_ok_and(|now| id(&now).is_some() && id(&now) == id(file))
}

impl Disk for Volumes {
    fn home(&self) -> &Place {
        &self.home
    }

    fn random(&self) -> Result<u64, Trouble> {
        let mut bytes = [0; 8];
        random_get(&mut bytes).map_err(|error| trouble(from_error(error)))?;
        Ok(u64::from_ne_bytes(bytes))
    }

    fn look(&self, at: &Place) -> Result<(Kind, Meta), Trouble> {
        list::look(at)
    }

    fn names(&self, at: &Place, each: &mut dyn FnMut(&str) -> bool) -> Result<(), Trouble> {
        let names = |root: Connection| {
            let (folder, _) = root.open(at.as_str(), DIRECTORY)?;
            let until = deadline_after(ANSWER_NS);
            ns::each_entry(folder.0, until, &mut |name, _| each(name))
        };
        root().and_then(names).map_err(trouble)
    }

    fn make_folder(&self, at: &Place, mode: u16) -> Result<(), Trouble> {
        let make = |(folder, name): (Connection, &str)| {
            let mkdir = Mkdir { path: name, mode };
            folder.ask(name.len() + 8, |b| mkdir.encode(b), ANSWER_NS)
        };
        above(at).and_then(make).map_err(trouble)
    }

    fn copy_file(
        &self,
        from: &Place,
        to: &Place,
        cancel: &AtomicBool,
        moved: &mut dyn FnMut(u64),
    ) -> Result<(), Trouble> {
        copy(from, to, cancel, moved).map_err(trouble)
    }

    fn copy_link(&self, _: &Place, _: &Place) -> Result<(), Trouble> {
        Err(Trouble::NotPossible)
    }

    /// The protocol has only a rename that replaces. To look first and then use that one is not
    /// the same: what gets the name in between is lost.
    fn rename_new(&self, _: &Place, _: &Place) -> Result<(), Trouble> {
        Err(Trouble::NotPossible)
    }

    fn set(&self, at: &Place, mode: Option<u16>, mtime_ns: Option<u64>) -> Result<(), Trouble> {
        let set = |(folder, name): (Connection, &str)| {
            // The new mode can forbid to open the file, and for the service of `/tmp` it is a
            // change with a time of its own.
            let file = match mtime_ns {
                Some(mtime_ns) => Some((open_file(&folder, name)?, SetTimes { mtime_ns })),
                None => None,
            };
            if let Some(mode) = mode {
                let mode = SetMode { path: name, mode };
                folder.ask(name.len() + 8, |b| mode.encode(b), ANSWER_NS)?;
            }
            if let Some((file, times)) = file {
                file.ask(8, |b| times.encode(b), ANSWER_NS)?;
            }
            Ok(())
        };
        above(at).and_then(set).map_err(trouble)
    }

    fn write_new(&self, at: &Place, bytes: &[u8]) -> Result<(), Trouble> {
        let write = |(folder, name): (Connection, &str)| {
            let new = Publish {
                name,
                prior: None,
                bytes,
            };
            let len = name.len() + bytes.len() + 16;
            folder.ask(len, |b| new.encode(b), ANSWER_NS)
        };
        above(at).and_then(write).map_err(trouble)
    }

    fn read(&self, at: &Place, most: usize) -> Result<Vec<u8>, Trouble> {
        let read = |(folder, name): (Connection, &str)| {
            let (file, node) = folder.open(name, 0)?;
            if node != kind::FILE {
                return Err(UNSUPPORTED);
            }
            let mut bytes = vec![0; most + 1];
            let mut end = 0;
            while end < bytes.len() {
                let until = deadline_after(ANSWER_NS);
                match file::read(file.0, end as u64, &mut bytes[end..], until)? {
                    0 => break,
                    len => end += len,
                }
            }
            if end > most {
                return Err(UNSUPPORTED);
            }
            bytes.truncate(end);
            Ok(bytes)
        };
        above(at).and_then(read).map_err(trouble)
    }

    fn sync(&self, at: &Place) -> Result<(), Trouble> {
        let sync = |(folder, name): (Connection, &str)| {
            open_file(&folder, name)?.ask(0, |b| Sync.encode(b), SYNC_NS)
        };
        above(at).and_then(sync).map_err(trouble)
    }

    // The protocol has one request for both, so each looks first at what it is about.

    fn remove_file(&self, at: &Place) -> Result<(), Trouble> {
        let remove = |(folder, name): (Connection, &str)| {
            open_file(&folder, name)?;
            folder.unlink(name)
        };
        above(at).and_then(remove).map_err(trouble)
    }

    fn remove_folder(&self, at: &Place) -> Result<(), Trouble> {
        let remove = |(folder, name): (Connection, &str)| {
            folder
                .open(name, DIRECTORY)
                .map_err(|status| match status {
                    // It is there, and is a file.
                    NOT_DIR => UNSUPPORTED,
                    status => status,
                })?;
            folder.unlink(name)
        };
        above(at).and_then(remove).map_err(trouble)
    }
}
