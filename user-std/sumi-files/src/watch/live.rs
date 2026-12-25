//! The [`Source`] that is a file service of Sumi.
use super::{Source, Waited, Why};
use crate::{
    list::{Identity, Kind, Meta, Trouble},
    place::Place,
};
use sumi_proto::{
    ACCESS_DENIED, NO_SPACE, NOT_DIR, NOT_FOUND, Status, UNSUPPORTED,
    dir::{DIRECTORY, watch::OVERFLOW},
    file::StatReply,
    kind,
};
use sumi_rt::{
    Error, Handle, clock_get, deadline_after, file, handle_close, ns, wait_one,
    watch::{STOP, Watch, Woken},
};

/// How long a service has for an answer about a file, as in a reading.
const ANSWER_NS: u64 = 10_000_000_000;
/// How long it has to make a watch, or to begin one anew.
const WATCH_NS: u64 = 1_000_000_000;

struct Connection(Handle);

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = handle_close(self.0);
    }
}

pub struct Live {
    stop: Handle,
    open: Option<Open>,
}

struct Open {
    /// The folder itself, so that its entries are found also when it has another name.
    folder: Connection,
    watch: Watch,
    /// An overflow was told. Until a scan the service would say only that again.
    over: bool,
}

impl Live {
    /// `stop` ends it when it signals one of [`STOP`], which must then stay so. A channel whose other
    /// end is closed does, and so does a timer that is set to 0. The handle is not closed here, and
    /// has to be open as long as this is used.
    pub fn new(stop: Handle) -> Self {
        Self { stop, open: None }
    }

    fn stopped_by(&self, until: u64) -> bool {
        // A handle that cannot be waited for will never say anything, and nobody could end it.
        !matches!(wait_one(self.stop, STOP, until), Err(Error::TimedOut))
    }
}

fn connect(from: Handle, path: &str, flags: u32, until: u64) -> Result<(Connection, u32), Status> {
    ns::open(from, path, flags, until).map(|(handle, node)| (Connection(handle), node))
}

fn root() -> Result<Connection, Status> {
    ns::root().map(Connection).ok_or(sumi_proto::UNAVAILABLE)
}

fn trouble(status: Status) -> Trouble {
    match status {
        ACCESS_DENIED => Trouble::NotAllowed,
        NOT_FOUND | NOT_DIR => Trouble::Gone,
        _ => Trouble::NotAnswered,
    }
}

fn why(status: Status) -> Why {
    match status {
        UNSUPPORTED => Why::NotOffered,
        NO_SPACE => Why::TooMany,
        _ => Why::Refused,
    }
}

fn stat(node: &Connection, until: u64) -> Result<StatReply, Status> {
    match file::stat_full(node.0, until) {
        // The folders that hold the mounts tell nothing of themselves.
        Err(UNSUPPORTED) => Ok(StatReply::default()),
        stat => stat,
    }
}

fn identity(stat: &StatReply) -> Identity {
    Identity {
        service: stat.service_id,
        file: stat.file_id,
    }
}

impl Source for Live {
    fn open(&mut self, at: &Place) -> Result<(), Why> {
        self.open = None;
        let until = deadline_after(WATCH_NS);
        let open = || {
            let root = root()?;
            let (folder, _) = connect(root.0, at.as_str(), DIRECTORY, until)?;
            let watch = Watch::open(root.0, at.as_str(), until)?;
            Ok(Open {
                folder,
                watch,
                over: false,
            })
        };
        self.open = Some(open().map_err(why)?);
        Ok(())
    }

    fn scan(&mut self) -> Result<(), Why> {
        let open = self.open.as_mut().ok_or(Why::Refused)?;
        // The names in the answer are not needed, as the folder is read after it.
        match open.watch.scan(deadline_after(WATCH_NS)) {
            Ok(_) => {
                open.over = false;
                Ok(())
            }
            Err(status) => {
                self.open = None;
                Err(why(status))
            }
        }
    }

    fn wait(&mut self, until: u64) -> Waited {
        let Some(open) = self.open.as_mut().filter(|open| !open.over) else {
            return match self.stopped_by(until) {
                true => Waited::Stopped,
                false => Waited::Time,
            };
        };
        match open.watch.wait_or(until, self.stop) {
            Ok(Woken::Event(event)) => {
                open.over = event.op == OVERFLOW;
                Waited::Event(event)
            }
            Ok(Woken::Time) => Waited::Time,
            Ok(Woken::Stop) => {
                self.open = None;
                Waited::Stopped
            }
            Err(_) => {
                self.open = None;
                Waited::Lost
            }
        }
    }

    fn close(&mut self) {
        self.open = None;
    }

    fn now(&self) -> u64 {
        clock_get()
    }

    fn stopped(&self) -> bool {
        self.stopped_by(0)
    }

    fn look(&self, at: &Place) -> Result<Identity, Trouble> {
        let until = deadline_after(ANSWER_NS);
        let look = || {
            let (folder, _) = connect(root()?.0, at.as_str(), DIRECTORY, until)?;
            stat(&folder, until)
        };
        look().map(|stat| identity(&stat)).map_err(trouble)
    }

    fn entry(&self, name: &str) -> Result<(Kind, Meta), Trouble> {
        let folder = &self.open.as_ref().ok_or(Trouble::NotAnswered)?.folder;
        let until = deadline_after(ANSWER_NS);
        let look = || {
            let (entry, node) = connect(folder.0, name, 0, until)?;
            let (kind, stat) = match node {
                kind::DIR => (Kind::of_folder(name), stat(&entry, until)?),
                kind::FILE => (Kind::File, stat(&entry, until)?),
                // Any other one speaks its own language.
                _ => (Kind::Other, StatReply::default()),
            };
            let meta = Meta {
                size: stat.size,
                mtime_ns: stat.mtime_ns,
                mode: stat.mode,
                id: identity(&stat),
            };
            Ok((kind, meta))
        };
        look().map_err(trouble)
    }
}
