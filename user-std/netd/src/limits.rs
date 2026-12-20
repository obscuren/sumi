//! Each app's share of `netd` (phase 11 spec §5.3, "Limits per app"; invariant NET6): its
//! open sockets and the buffer memory they hold in `netd`'s heap (smoltcp's socket buffers).
//! Counted by the stamp's app. Over the app's share is `NO_MEMORY`; over the total is `BUSY`;
//! never a stall.

use std::collections::HashMap;

use sumi_abi::Error;
use sumi_proto::{BUSY, Status, from_error};

/// The most sockets one app may hold open.
pub const SOCKETS_PER_APP: usize = 64;
/// The most sockets open in all.
pub const SOCKETS_TOTAL: usize = 512;
/// The most buffer memory one app's sockets may hold, in bytes.
pub const BUFFERS_PER_APP: usize = 4 << 20;

/// An open socket's id in the [`Ledger`]; never reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SocketId(pub u64);

#[derive(Debug)]
struct Entry {
    app: u64,
    buffers: usize,
}

#[derive(Debug, Default)]
struct App {
    sockets: usize,
    buffers: usize,
}

/// The open sockets and what each app holds.
#[derive(Debug, Default)]
pub struct Ledger {
    next: u64,
    sockets: HashMap<SocketId, Entry>,
    apps: HashMap<u64, App>,
}

impl Ledger {
    pub fn new() -> Ledger {
        Ledger::default()
    }

    /// Opens a socket for `app`: `NO_MEMORY` past [`SOCKETS_PER_APP`], `BUSY` past
    /// [`SOCKETS_TOTAL`].
    pub fn open(&mut self, app: u64) -> Result<SocketId, Status> {
        let held = self.apps.get(&app).map_or(0, |a| a.sockets);
        if held >= SOCKETS_PER_APP {
            return Err(from_error(Error::NoMemory));
        }
        if self.sockets.len() >= SOCKETS_TOTAL {
            return Err(BUSY);
        }
        self.next += 1;
        let id = SocketId(self.next);
        self.sockets.insert(id, Entry { app, buffers: 0 });
        self.apps.entry(app).or_default().sockets += 1;
        Ok(id)
    }

    /// Closes `id`, giving back its buffers; an id not open changes nothing.
    pub fn close(&mut self, id: SocketId) {
        let Some(entry) = self.sockets.remove(&id) else {
            return;
        };
        if let Some(app) = self.apps.get_mut(&entry.app) {
            app.sockets -= 1;
            app.buffers -= entry.buffers;
            if app.sockets == 0 {
                self.apps.remove(&entry.app);
            }
        }
    }

    /// Charges `bytes` more of buffer memory to the socket `id` and its app: `NO_MEMORY` (and
    /// nothing charged) past [`BUFFERS_PER_APP`], `INVALID` if `id` is not open.
    pub fn charge_buffers(&mut self, id: SocketId, bytes: usize) -> Result<(), Status> {
        let entry = self
            .sockets
            .get_mut(&id)
            .ok_or(from_error(Error::Invalid))?;
        let app = self.apps.get_mut(&entry.app).expect("an open socket's app");
        let total = app
            .buffers
            .checked_add(bytes)
            .filter(|&t| t <= BUFFERS_PER_APP)
            .ok_or(from_error(Error::NoMemory))?;
        app.buffers = total;
        entry.buffers += bytes;
        Ok(())
    }

    /// The buffer memory `app`'s open sockets hold.
    pub fn buffers(&self, app: u64) -> usize {
        self.apps.get(&app).map_or(0, |a| a.buffers)
    }

    /// How many sockets are open.
    pub fn open_count(&self) -> usize {
        self.sockets.len()
    }
}
