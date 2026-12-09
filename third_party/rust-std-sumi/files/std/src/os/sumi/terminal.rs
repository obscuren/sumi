//! The console terminal a program runs on (phase 7.5b spec §5.1, §5.5; invariants P2, P7).
//!
//! A program's standard stream is a terminal when its starter marked it the console's and the
//! program holds a connection to its console job (`std` keeps the one it was started with:
//! `tty:job`, else `tty`). Then `std::io::IsTerminal` is true for it, and [`current`] gives the
//! [`Terminal`]: the console's size and resizes, the job's modes (line editing, echo, keys as
//! events, newline mapping), the key input, and more connections to the job for a child.
//! A redirected stream is never marked, however many programs down: `std::process::Command`
//! marks a child's stream only when it is one of the parent's that is a terminal
//! (`std::os::sumi::process::CommandExt::terminal` says otherwise).
//!
//! **Modes** set through a connection are put back by the console when that connection closes,
//! the program's end included: a program that turns echo off and crashes leaves the console as
//! it found it. Setting them is refused unless the job is in front.
//!
//! **One reader per connection:** a [`Terminal`] reads its connection itself, under its own
//! lock; another thread that needs the console beside it (an editor) asks for a connection of
//! its own ([`Terminal::connect_again`]) and makes its own [`Terminal`].
//!
//! **Ctrl+C** is not a signal on Sumi. With keys as events (the default) the program's starter
//! gets it and ends the program, unless the program asked for it with
//! [`std::os::sumi::interrupt::on_interrupt`](crate::os::sumi::interrupt::on_interrupt). With
//! keys as events off (raw), Ctrl+C is the byte 0x03 in the key input. A resize is an event
//! ([`Event::Resized`]), never a signal.

use crate::io;
use crate::os::sumi::handle::OwnedHandle;
use crate::sys::terminal as imp;
use crate::time::Duration;

/// A job's terminal modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Modes {
    /// Line editing by the console: a read gets a whole line, Enter as `\n`. Off, each key is
    /// read as typed (Enter as `\r`).
    pub canonical: bool,
    /// Typed keys shown.
    pub echo: bool,
    /// Ctrl+C, Ctrl+Z and Ctrl+\ go to the starter as events, not into the key input.
    pub keys_as_events: bool,
    /// Output's `\n` shown as `\r\n`.
    pub map_newline: bool,
}

impl Modes {
    /// What a job starts with, and what the console comes back to.
    pub const COOKED: Modes = Modes::from_proto(sumi_proto::term::Modes::COOKED);
    /// Every key a byte, nothing echoed or mapped.
    pub const RAW: Modes = Modes::from_proto(sumi_proto::term::Modes::RAW);

    const fn from_proto(m: sumi_proto::term::Modes) -> Modes {
        Modes {
            canonical: m.canonical,
            echo: m.echo,
            keys_as_events: m.keys_as_events,
            map_newline: m.map_newline,
        }
    }

    const fn to_proto(self) -> sumi_proto::term::Modes {
        sumi_proto::term::Modes {
            canonical: self.canonical,
            echo: self.echo,
            keys_as_events: self.keys_as_events,
            map_newline: self.map_newline,
        }
    }
}

/// The console's size: `cols` × `rows` cells, `width` × `height` pixels of text area.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
    pub width: u32,
    pub height: u32,
}

impl Size {
    fn from_proto(s: sumi_proto::term::Size) -> Size {
        Size {
            cols: s.cols,
            rows: s.rows,
            width: s.width,
            height: s.height,
        }
    }
}

/// Something the console said on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// The console's size changed (only the latest is kept).
    Resized(Size),
}

/// What [`Terminal::wait`] saw first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ready {
    /// Key input can be read ([`Terminal::read_input`]), or its stream ended.
    Input,
    /// An event is waiting ([`Terminal::next_event`]).
    Event,
    /// Neither, by the deadline.
    TimedOut,
}

/// A connection to a console job, with its key input if the program has it.
#[repr(transparent)]
pub struct Terminal(imp::Terminal);

impl Terminal {
    /// A terminal over the job connection `conn` and the key input `input` (a stream's read
    /// end, the job's stdin), both its own from now on: for a program that holds a connection
    /// `std` does not (a shell's own job).
    pub fn from_handles(conn: OwnedHandle, input: OwnedHandle) -> Terminal {
        Terminal(imp::Terminal::from_handles(
            conn.into_inner(),
            Some(input.into_inner()),
        ))
    }

    /// The console's size.
    pub fn size(&self) -> io::Result<Size> {
        self.0.size().map(Size::from_proto)
    }

    /// The job's modes.
    pub fn modes(&self) -> io::Result<Modes> {
        self.0.modes().map(Modes::from_proto)
    }

    /// Sets the job's modes: refused unless the job is in front. The console puts them back
    /// when this connection closes.
    pub fn set_modes(&self, modes: Modes) -> io::Result<()> {
        self.0.set_modes(modes.to_proto())
    }

    /// Reads key input into `buf`, waiting for some; 0 at its end. `NotConnected` if this
    /// terminal has no key input (the program's stdin is not the console's).
    pub fn read_input(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read_input(buf)
    }

    /// Waits until key input can be read or an event comes, at most `timeout` (`None`: for
    /// ever).
    pub fn wait(&self, timeout: Option<Duration>) -> io::Result<Ready> {
        Ok(match self.0.wait(timeout)? {
            imp::Ready::Input => Ready::Input,
            imp::Ready::Event => Ready::Event,
            imp::Ready::TimedOut => Ready::TimedOut,
        })
    }

    /// The next event, if one came (without waiting).
    pub fn next_event(&self) -> Option<Event> {
        self.0
            .next_resized()
            .map(|s| Event::Resized(Size::from_proto(s)))
    }

    /// Another connection to the same job, for a child or another thread (`ResourceBusy` past
    /// the console's limit).
    pub fn connect_again(&self) -> io::Result<OwnedHandle> {
        self.0.connect_again().map(OwnedHandle::from_inner)
    }

    /// The session connection of a new sub-session of the job: for a shell run inside a shell,
    /// whose jobs then take the console's front in turn (`ResourceBusy` if the job has one).
    pub fn open_subsession(&self) -> io::Result<OwnedHandle> {
        self.0.open_subsession().map(OwnedHandle::from_inner)
    }
}

/// The program's terminal: the last one given to [`set_current`], else the one `std` keeps
/// (the job connection the program was started with, with its stdin as key input when that is
/// the console's). `None` if the program has neither.
pub fn current() -> Option<&'static Terminal> {
    let t: &'static imp::Terminal = imp::current()?;
    // SAFETY: `Terminal` is `repr(transparent)` over `imp::Terminal`: same layout, and the
    // reference keeps its lifetime.
    Some(unsafe { &*(t as *const imp::Terminal as *const Terminal) })
}

/// Makes `terminal` the program's [`current`] one (a shell's own job, before its editor
/// starts). The one it replaces is never freed, since a reference to it may be held: set it
/// once or twice, not in a loop.
pub fn set_current(terminal: Terminal) {
    imp::set_current(terminal.0)
}
