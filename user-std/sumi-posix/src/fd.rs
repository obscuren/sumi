//! The descriptor table (consoles spec §18.3, invariant P5): C's file descriptors over Sumi
//! handles. A descriptor is a stream end (stdin, stdout, stderr from `fd:0–2`, consoles spec
//! §11.3) or a file connection (an `open`, or `fd:N:file`) with its offset.
//!
//! - [`Table::insert`] takes the **lowest free number**, as POSIX says (`close(1); open(…)`
//!   gives 1: C programs rely on it).
//! - A number is free again **only once its handle is closed** ([`Table::close`]), and never
//!   while a call still uses the descriptor (Review Focus 2): a call takes it with
//!   [`Table::begin`] and gives it back with [`Table::end`]. A `close` meanwhile ends the
//!   descriptor at once (no new call may start on it: `EBADF`) but leaves its number taken
//!   and its handle open; the last [`Table::end`] closes the handle, then frees the number. So
//!   an `open` that reuses the number can never be reached by a read still waiting on the old
//!   handle, nor the old handle's value (which the kernel may hand out again once closed) be
//!   used by a call that began before the close.
//!
//! - A descriptor may be **marked a terminal** ([`Table::mark_terminal`]): `_start` marks 0–2
//!   when the starter said they are the console's and gave the job connection (`tty`, which
//!   `sumi-posix` keeps beside the table; phase 7.5b spec §5.1, invariant P7). Only a marked
//!   descriptor answers the terminal's `ioctl`s (`isatty` is true for it alone); the mark goes
//!   with the descriptor when it is closed.
//! - [`Fd::Interrupt`] is `sumi_interrupt_fd`'s descriptor (phase 7.5b spec §5.4): `ctl`, read
//!   as one byte (`0x03`) for each Ctrl+C.
//! - [`Fd::Null`] is `/dev/null` (phase 7.7 Task 7): no handle at all; reads end at once and
//!   writes take everything.
//! - A file descriptor keeps what its server said when `mmap` asked it for the file's own
//!   object or a snapshot ([`Shared`]; phase 7.7 Task 7, phase 7.8 Task 6, invariant P9):
//!   the handle of a file of the system image or of a frozen snapshot, closed with the
//!   descriptor (a mapping keeps the object alive without it).

use alloc::vec::Vec;

use sumi_abi::Handle;

use crate::errno::{EBADF, EMFILE, Errno};

/// The most descriptors a process has open (Linux's usual `RLIMIT_NOFILE`).
pub const MAX_FDS: usize = 1024;

/// Which end of a stream a descriptor is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// Read from (stdin, a pipe's reading end).
    Reader,
    /// Written to (stdout, stderr).
    Writer,
}

/// What a file's server answered when asked for the file's own memory object (`GetSlice`)
/// and, if it has none, for a snapshot (`GetSnapshot`, phase 7.8): the one object every
/// `mmap` of the descriptor maps from or copies out of, instead of reading the file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shared {
    /// Not asked yet.
    #[default]
    Unasked,
    /// Neither: the server shares no objects and makes no snapshots (`UNSUPPORTED` to both:
    /// `/boot`), or refused a snapshot (`ACCESS_DENIED`: `ramfsd`, for a process without
    /// the file's execute bit). Its pages are copies read from the file and never
    /// executable (invariant P11).
    No,
    /// The file is empty: there is no object.
    Empty,
    /// The file's object (a slice of the system image, or a snapshot `ramfsd` froze: read,
    /// map and execute, never write) and the file's size in bytes. The handle is the
    /// descriptor's, closed with it.
    Object(Handle, u64),
}

/// An open file (or directory) connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct File {
    /// The connection (the file protocol).
    pub conn: Handle,
    /// Where the next read or write goes.
    pub offset: u64,
    /// Opened for reading (`O_RDONLY`, `O_RDWR`).
    pub readable: bool,
    /// Opened for writing (`O_WRONLY`, `O_RDWR`).
    pub writable: bool,
    /// Every write goes at the end (`O_APPEND`, emulated as `std` does: the size first).
    pub append: bool,
    /// The node is a directory (read and written as none).
    pub dir: bool,
    /// The file's own object, once `mmap` has asked for it.
    pub shared: Shared,
    /// Opened through the handle `sys`, the system image as the starter of a marked start
    /// gave it, and not through the process's own view (phase 7.7 Task 8, invariant A8). A
    /// marked process maps code only from such a file.
    pub through_sys: bool,
}

impl File {
    /// The file (or directory, if `dir`) on `conn`, at offset 0, not appending, its object
    /// not asked for, and not opened through `sys` (a descriptor the starter handed in never
    /// is).
    pub const fn new(conn: Handle, readable: bool, writable: bool, dir: bool) -> File {
        File {
            conn,
            offset: 0,
            readable,
            writable,
            append: false,
            dir,
            shared: Shared::Unasked,
            through_sys: false,
        }
    }
}

/// What a descriptor number stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fd {
    /// A stream end.
    Stream(Handle, End),
    /// A file connection.
    File(File),
    /// The process's `ctl` channel, after `HandlesInterrupts` was sent on it: each `Interrupt`
    /// reads as one byte, `0x03` (`sumi_interrupt_fd`).
    Interrupt(Handle),
    /// `/dev/null`: nothing behind it.
    Null,
}

impl Fd {
    /// The handles it holds, each to be closed when the descriptor is: none for
    /// [`Fd::Null`], a file's connection and its object if it has one, else the one handle.
    pub fn handles(&self) -> [Option<Handle>; 2] {
        match self {
            Fd::Stream(h, _) | Fd::Interrupt(h) => [Some(*h), None],
            Fd::File(f) => {
                let object = match f.shared {
                    Shared::Object(h, _) => Some(h),
                    _ => None,
                };
                [Some(f.conn), object]
            }
            Fd::Null => [None, None],
        }
    }
}

/// A taken number: its descriptor, the calls using it, whether it was closed meanwhile, and
/// whether it is the console's.
#[derive(Clone, Debug)]
struct Slot {
    fd: Fd,
    users: u32,
    closed: bool,
    terminal: bool,
}

/// The descriptors, by number.
#[derive(Clone, Debug, Default)]
pub struct Table {
    slots: Vec<Option<Slot>>,
}

impl Table {
    /// No descriptors.
    pub const fn new() -> Table {
        Table { slots: Vec::new() }
    }

    /// Gives `fd` the lowest free number. `EMFILE` past [`MAX_FDS`] (the caller still owns its
    /// handle then).
    pub fn insert(&mut self, fd: Fd) -> Result<i32, Errno> {
        let slot = Some(Slot {
            fd,
            users: 0,
            closed: false,
            terminal: false,
        });
        let n = match self.slots.iter().position(Option::is_none) {
            Some(n) => {
                self.slots[n] = slot;
                n
            }
            None if self.slots.len() < MAX_FDS => {
                self.slots.push(slot);
                self.slots.len() - 1
            }
            None => return Err(EMFILE),
        };
        // At most MAX_FDS: fits.
        Ok(n as i32)
    }

    /// Puts `fd` at number `n` (`_start`'s descriptors 0–2, which keep their numbers even
    /// when one is missing). `EBADF` if `n` is taken or out of range.
    pub fn insert_at(&mut self, n: i32, fd: Fd) -> Result<(), Errno> {
        let n = usize::try_from(n)
            .ok()
            .filter(|&n| n < MAX_FDS)
            .ok_or(EBADF)?;
        if self.slots.len() <= n {
            self.slots.resize(n + 1, None);
        }
        if self.slots[n].is_some() {
            return Err(EBADF);
        }
        self.slots[n] = Some(Slot {
            fd,
            users: 0,
            closed: false,
            terminal: false,
        });
        Ok(())
    }

    /// Marks the open descriptor `n` a terminal (see the module docs); nothing if it is not
    /// open.
    pub fn mark_terminal(&mut self, n: i32) {
        if let Some(slot) = self.live(n) {
            slot.terminal = true;
        }
    }

    /// Whether descriptor `n` is open and marked a terminal.
    pub fn is_terminal(&self, n: i32) -> bool {
        usize::try_from(n)
            .ok()
            .and_then(|n| self.slots.get(n))
            .and_then(Option::as_ref)
            .is_some_and(|slot| !slot.closed && slot.terminal)
    }

    /// The live slot `n` (not closed).
    fn live(&mut self, n: i32) -> Option<&mut Slot> {
        let slot = self.slots.get_mut(usize::try_from(n).ok()?)?.as_mut()?;
        (!slot.closed).then_some(slot)
    }

    /// The descriptor `n`, if it is open (not closed, even while a call still uses it).
    pub fn get(&self, n: i32) -> Option<&Fd> {
        let slot = self.slots.get(usize::try_from(n).ok()?)?.as_ref()?;
        (!slot.closed).then_some(&slot.fd)
    }

    /// Starts a call on descriptor `n`: a copy of it, which stays valid (its handle open)
    /// until the matching [`end`](Self::end). `EBADF` if `n` is not open.
    pub fn begin(&mut self, n: i32) -> Result<Fd, Errno> {
        let slot = self.live(n).ok_or(EBADF)?;
        slot.users += 1;
        Ok(slot.fd)
    }

    /// Ends a call [`begin`](Self::begin) started on `n`. If `n` was closed meanwhile and this
    /// was its last call, its handles are closed (`close_handle`, once for each), and then
    /// the number is free.
    pub fn end(&mut self, n: i32, close_handle: impl FnMut(Handle)) {
        let Some(index) = usize::try_from(n).ok() else {
            return;
        };
        let Some(Some(slot)) = self.slots.get_mut(index) else {
            return;
        };
        slot.users = slot.users.saturating_sub(1);
        if slot.closed && slot.users == 0 {
            slot.fd
                .handles()
                .into_iter()
                .flatten()
                .for_each(close_handle);
            self.slots[index] = None;
        }
    }

    /// Changes the open descriptor `n` (a file's offset, say); nothing if it is not open.
    pub fn update(&mut self, n: i32, change: impl FnOnce(&mut Fd)) {
        if let Some(slot) = self.live(n) {
            change(&mut slot.fd);
        }
    }

    /// Closes descriptor `n`: its handles are closed (`close_handle`, once for each), and
    /// only then is the number free; while calls still use it, both wait for the last
    /// [`end`](Self::end). `EBADF` if `n` is not open.
    pub fn close(&mut self, n: i32, close_handle: impl FnMut(Handle)) -> Result<(), Errno> {
        let slot = self.live(n).ok_or(EBADF)?;
        slot.closed = true;
        if slot.users == 0 {
            slot.fd
                .handles()
                .into_iter()
                .flatten()
                .for_each(close_handle);
            // `live` found it, so `n` is an index.
            self.slots[n as usize] = None;
        }
        Ok(())
    }
}
