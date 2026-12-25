//! A folder of a file service of Sumi.
//!
//! Not with `std::fs`: that has no numbers of files, and waits for an answer without an end.
use super::{
    Folder, Kind, Meta, Trouble, status,
    turns::{ANSWER_NS, Failed, Turns},
};
use crate::{list::Identity, place::Place};
use sumi_proto::{Status, UNSUPPORTED, dir, file::StatReply, from_error, kind};
use sumi_rt::{Error, Handle, clock_get, deadline_after, file, handle_close, ns};

const INVALID: Status = from_error(Error::Invalid);

pub(crate) struct Connection(pub Handle);

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = handle_close(self.0);
    }
}

/// The folder stays open. So all names are looked up in the same one, also if it gets another name
/// meanwhile, and only its own service is asked, but for mounts: each of these is another service.
pub struct Open {
    folder: Connection,
    turns: Turns,
}

pub(crate) fn trouble(status: Status) -> Trouble {
    match status {
        // The kernel's word for it, which only a guest has.
        INVALID => Trouble::NotPossible,
        status => status::trouble(status),
    }
}

fn failed(status: Status) -> Failed {
    if status == from_error(Error::TimedOut) {
        Failed::Late
    } else {
        Failed::Said(trouble(status))
    }
}

fn connect(from: Handle, path: &str, flags: u32, until: u64) -> Result<(Connection, u32), Status> {
    ns::open(from, path, flags, until).map(|(handle, node)| (Connection(handle), node))
}

impl Open {
    pub fn new(place: &Place) -> Result<Self, Trouble> {
        let root = Connection(ns::root().ok_or(Trouble::NotAnswered)?);
        let until = deadline_after(ANSWER_NS);
        let (folder, _) =
            connect(root.0, place.as_str(), dir::DIRECTORY, until).map_err(trouble)?;
        Ok(Self {
            folder,
            turns: Turns::default(),
        })
    }
}

fn ask(folder: Handle, name: &str, until: u64) -> Result<(u32, Meta), Status> {
    let (entry, node) = connect(folder, name, 0, until)?;
    let stat = match node {
        // Any other one speaks its own language.
        kind::DIR | kind::FILE => file::stat_full(entry.0, until),
        _ => Err(UNSUPPORTED),
    };
    let stat = match stat {
        // The folders that hold the mounts tell nothing of themselves.
        Err(UNSUPPORTED) => StatReply::default(),
        stat => stat?,
    };
    let meta = Meta {
        size: stat.size,
        mtime_ns: stat.mtime_ns,
        mode: stat.mode,
        id: Identity {
            service: stat.service_id,
            file: stat.file_id,
        },
    };
    Ok((node, meta))
}

impl Folder for Open {
    fn names(&mut self) -> Result<Vec<(String, Kind)>, Trouble> {
        let until = deadline_after(ANSWER_NS);
        let entries = ns::read_dir(self.folder.0, until).map_err(trouble)?;
        // What is mounted there is known only to itself.
        let ask = |name: &str, until| {
            let (_, node) = connect(self.folder.0, name, 0, until).ok()?;
            Some(node)
        };
        Ok(self.turns.kinds(entries, clock_get, ask))
    }

    fn look(&mut self, name: &str) -> Result<(Kind, Meta), Trouble> {
        let folder = self.folder.0;
        self.turns.look(name, clock_get(), |until| {
            ask(folder, name, until).map_err(failed)
        })
    }

    fn silent(&self) -> bool {
        self.turns.silent()
    }
}
