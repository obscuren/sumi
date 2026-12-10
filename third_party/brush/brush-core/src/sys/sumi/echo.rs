//! The terminal's settings on Sumi (Sumi patches 11 and 12): for `read -s` and `read -n`,
//! echo and line input, through one of two ways:
//!
//! - **The hook** (patch 11): a terminal whose input the embedder gave the shell as a stream
//!   (`Stream::is_terminal`; on Sumi, an interactive Fude's command line's console job) has
//!   only its echo set, through the embedder's job-control hook ([`JobControl::terminal_echo`],
//!   [`JobControl::set_terminal_echo`]), on that run's console job. The hook decides there
//!   even now that `std` knows terminals (pre-flight A20).
//! - **`std`'s terminal** (patch 12): one of the process's own standard streams that `std`
//!   says is a terminal (its starter marked it the console's: a script run as `fude file`, a
//!   shell inside a shell) has its echo and line input set through
//!   `std::os::sumi::terminal::current()`, the job's own connection; the console puts them back
//!   if the shell dies with them changed.
//!
//! Interrupt keys and raw input are left as the console has them (Ctrl+C stays an event, which
//! the shell's starter acts on). Without line input the console gives Enter as `\r`, not
//! `\n` (no `ICRNL`), so `read` turns line input off only for `-n`/`-N`, which need no
//! delimiter (`brush-builtins/src/read.rs`); `read -s` keeps it, so the console marks the line
//! typed unseen. A terminal whose settings cannot be had or set fails, and `read -s` refuses
//! rather than read a secret that shows.
//!
//! Plain `std`, the hook and a seam ([`StdTerminal`]): tested on the host too
//! (`sys::sumi_echo`).

use crate::jobcontrol::{self, JobControl};
use crate::terminal::Settings;
use crate::{error, openfiles};

/// The job's modes as the shell sees them through `std`'s terminal (Sumi patch 12): a seam,
/// so the host tests can give a fake.
pub(crate) trait StdTerminal {
    /// `(line input, echo)`.
    fn modes(&self) -> std::io::Result<(bool, bool)>;
    /// Sets line input and echo, keeping the job's other modes.
    fn set_modes(&self, canonical: bool, echo: bool) -> std::io::Result<()>;
}

#[cfg(target_os = "sumi")]
impl StdTerminal for std::os::sumi::terminal::Terminal {
    fn modes(&self) -> std::io::Result<(bool, bool)> {
        let m = std::os::sumi::terminal::Terminal::modes(self)?;
        Ok((m.canonical, m.echo))
    }

    fn set_modes(&self, canonical: bool, echo: bool) -> std::io::Result<()> {
        let m = std::os::sumi::terminal::Terminal::modes(self)?;
        std::os::sumi::terminal::Terminal::set_modes(
            self,
            std::os::sumi::terminal::Modes {
                canonical,
                echo,
                ..m
            },
        )
    }
}

/// `std`'s terminal: the program's current one, if it has one.
#[cfg(target_os = "sumi")]
fn std_terminal() -> Option<&'static dyn StdTerminal> {
    std::os::sumi::terminal::current().map(|t| t as &dyn StdTerminal)
}

/// No `std` terminal off Sumi (the host tests give theirs).
#[cfg(not(target_os = "sumi"))]
fn std_terminal() -> Option<&'static dyn StdTerminal> {
    None
}

/// Which terminal a [`Config`] is for, and what it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// No terminal: nothing is set.
    None,
    /// An embedder's stream: its echo, through the hook.
    Hook { echo: bool },
    /// One of the process's standard streams: line input and echo, through `std`.
    Own { canonical: bool, echo: bool },
}

/// A terminal's configuration on Sumi (see the module docs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    kind: Kind,
}

impl Config {
    /// The configuration of the terminal `file` reads, or an empty one if `file` is no
    /// terminal: an embedder's terminal stream through the installed hook, a standard stream
    /// through `std`'s terminal.
    ///
    /// # Arguments
    ///
    /// * `file` - A reference to the open terminal.
    pub fn from_term(file: &openfiles::OpenFile) -> Result<Self, error::Error> {
        match file {
            openfiles::OpenFile::Stream(_) => {
                jobcontrol::with_installed(|control| Self::from_term_with(file, control))
            }
            _ => Self::from_std(file, file.is_terminal(), std_terminal()),
        }
    }

    /// [`Self::from_term`] for an embedder's stream, through `control`.
    pub(crate) fn from_term_with(
        file: &openfiles::OpenFile,
        control: &dyn JobControl,
    ) -> Result<Self, error::Error> {
        let kind = if file.is_terminal() {
            Kind::Hook {
                echo: control.terminal_echo()?,
            }
        } else {
            Kind::None
        };
        Ok(Self { kind })
    }

    /// [`Self::from_term`] for a standard stream (`terminal`: whether `std` says it is one),
    /// through `term`. A standard stream that is a terminal with no `std` terminal to set it
    /// fails.
    pub(crate) fn from_std(
        file: &openfiles::OpenFile,
        terminal: bool,
        term: Option<&dyn StdTerminal>,
    ) -> Result<Self, error::Error> {
        let standard = matches!(
            file,
            openfiles::OpenFile::Stdin(_)
                | openfiles::OpenFile::Stdout(_)
                | openfiles::OpenFile::Stderr(_)
        );
        if !(standard && terminal) {
            return Ok(Self { kind: Kind::None });
        }
        let term = term.ok_or(error::ErrorKind::NotSupportedOnThisPlatform(
            "setting a terminal the shell holds no connection to",
        ))?;
        let (canonical, echo) = term.modes().map_err(error::ErrorKind::IoError)?;
        Ok(Self {
            kind: Kind::Own { canonical, echo },
        })
    }

    /// Sets the terminal as this configuration has it (through the installed hook, or
    /// `std`'s terminal).
    ///
    /// # Arguments
    ///
    /// * `_file` - A reference to the open terminal.
    pub fn apply_to_term(&self, _file: &openfiles::OpenFile) -> Result<(), error::Error> {
        match self.kind {
            Kind::None => Ok(()),
            Kind::Hook { .. } => jobcontrol::with_installed(|control| self.apply_with(control)),
            Kind::Own { .. } => self.apply_on(std_terminal()),
        }
    }

    /// [`Self::apply_to_term`] for an embedder's stream, through `control`.
    pub(crate) fn apply_with(&self, control: &dyn JobControl) -> Result<(), error::Error> {
        match self.kind {
            Kind::Hook { echo } => control.set_terminal_echo(echo),
            Kind::None | Kind::Own { .. } => Ok(()),
        }
    }

    /// [`Self::apply_to_term`] for a standard stream, through `term`.
    pub(crate) fn apply_on(&self, term: Option<&dyn StdTerminal>) -> Result<(), error::Error> {
        match self.kind {
            Kind::Own { canonical, echo } => {
                let term = term.ok_or(error::ErrorKind::NotSupportedOnThisPlatform(
                    "setting a terminal the shell holds no connection to",
                ))?;
                term.set_modes(canonical, echo)
                    .map_err(|e| error::ErrorKind::IoError(e).into())
            }
            Kind::None | Kind::Hook { .. } => Ok(()),
        }
    }

    /// Takes what `settings` say of echo (and, for a standard stream, of line input), if this
    /// is a terminal; the rest is left as the console has it (see the module docs). Does not
    /// modify any terminal itself.
    ///
    /// # Arguments
    ///
    /// * `settings` - The high-level terminal settings to apply to this configuration.
    pub const fn update(&mut self, settings: &Settings) {
        match &mut self.kind {
            Kind::None => {}
            Kind::Hook { echo } => {
                if let Some(on) = settings.echo_input {
                    *echo = on;
                }
            }
            Kind::Own { canonical, echo } => {
                if let Some(on) = settings.echo_input {
                    *echo = on;
                }
                if let Some(on) = settings.line_input {
                    *canonical = on;
                }
            }
        }
    }
}

/// Whether `file`, which `std` does not call a terminal, may still be one whose echo the shell
/// cannot set (Sumi patch 14; review of Task 6, m-4): the process's own standard input when
/// `std` holds no connection to a console job (`holds_terminal` false), so cannot say. Its
/// starter may have been refused one (the console's limit of 16 connections a job) or passed
/// a console stream unmarked; `read -s` refuses it rather than read a secret that may show. A
/// process that holds a connection was marked by its starter, so its unmarked stdin is no
/// terminal (`cat x | fude s.sh` reads its pipe).
pub(crate) const fn may_be_terminal_with(file: &openfiles::OpenFile, holds_terminal: bool) -> bool {
    matches!(file, openfiles::OpenFile::Stdin(_)) && !holds_terminal
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, PoisonError};

    use super::*;
    use crate::openfiles::{OpenFile, Stream};

    /// A console job's echo, recording each change.
    struct Console {
        echo: Mutex<bool>,
        set: Mutex<Vec<bool>>,
    }

    impl Console {
        fn new() -> Self {
            Self {
                echo: Mutex::new(true),
                set: Mutex::new(Vec::new()),
            }
        }
    }

    impl JobControl for Console {
        fn terminal_echo(&self) -> Result<bool, error::Error> {
            Ok(*self.echo.lock().unwrap_or_else(PoisonError::into_inner))
        }

        fn set_terminal_echo(&self, on: bool) -> Result<(), error::Error> {
            *self.echo.lock().unwrap_or_else(PoisonError::into_inner) = on;
            self.set
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(on);
            Ok(())
        }
    }

    /// The input of a terminal, as an embedder gives it.
    #[derive(Clone)]
    struct Typed;

    impl std::io::Read for Typed {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Ok(0)
        }
    }

    impl std::io::Write for Typed {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Stream for Typed {
        fn clone_box(&self) -> Box<dyn Stream> {
            Box::new(self.clone())
        }

        #[cfg(unix)]
        fn try_clone_to_owned(&self) -> Result<std::os::fd::OwnedFd, error::Error> {
            Err(error::ErrorKind::CannotConvertToNativeFd.into())
        }

        #[cfg(unix)]
        fn try_borrow_as_fd(&self) -> Result<std::os::fd::BorrowedFd<'_>, error::Error> {
            Err(error::ErrorKind::CannotConvertToNativeFd.into())
        }

        fn is_terminal(&self) -> bool {
            true
        }
    }

    /// `read -s`'s settings, as `AutoModeGuard` applies them: the echo goes off through the
    /// hook, the rest is left as the console has it, and the first configuration (the guard's
    /// restore) turns it on again.
    #[test]
    fn read_s_turns_the_echo_off_through_the_hook_and_back_on() {
        let console = Console::new();
        let file = OpenFile::Stream(Box::new(Typed));
        let initial = Config::from_term_with(&file, &console).unwrap();
        let mut config = Config::from_term_with(&file, &console).unwrap();
        config.update(
            &Settings::builder()
                .line_input(false)
                .interrupt_signals(false)
                .echo_input(false)
                .build(),
        );
        config.apply_with(&console).unwrap();
        assert!(!*console.echo.lock().unwrap());
        initial.apply_with(&console).unwrap();
        assert!(*console.echo.lock().unwrap());
        assert_eq!(*console.set.lock().unwrap(), [false, true]);
        // Settings that say nothing of echo (`mapfile`'s) leave it as it is.
        let mut config = Config::from_term_with(&file, &console).unwrap();
        config.update(&Settings::builder().line_input(false).build());
        config.apply_with(&console).unwrap();
        assert_eq!(*console.set.lock().unwrap(), [false, true, true]);
    }

    /// A file that is no terminal asks nothing; a terminal with no hook to set its echo fails,
    /// so `read -s` refuses.
    #[test]
    fn no_terminal_asks_nothing_and_no_hook_fails() {
        struct NoHook;
        impl JobControl for NoHook {}

        let console = Console::new();
        let null = OpenFile::Stream(Box::new(crate::ioutils::FailingReaderWriter::new("x")));
        let mut config = Config::from_term_with(&null, &console).unwrap();
        config.update(&Settings::builder().echo_input(false).build());
        config.apply_with(&console).unwrap();
        assert!(console.set.lock().unwrap().is_empty());
        let file = OpenFile::Stream(Box::new(Typed));
        assert!(Config::from_term_with(&file, &NoHook).is_err());
    }

    /// The console job's modes as `std`'s terminal has them (Sumi patch 12), recording each
    /// change as `(canonical, echo)`.
    struct Own {
        modes: Mutex<(bool, bool)>,
        set: Mutex<Vec<(bool, bool)>>,
    }

    impl Own {
        fn new() -> Self {
            Self {
                modes: Mutex::new((true, true)),
                set: Mutex::new(Vec::new()),
            }
        }

        fn set(&self) -> Vec<(bool, bool)> {
            self.set
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }

    impl StdTerminal for Own {
        fn modes(&self) -> std::io::Result<(bool, bool)> {
            Ok(*self.modes.lock().unwrap_or_else(PoisonError::into_inner))
        }

        fn set_modes(&self, canonical: bool, echo: bool) -> std::io::Result<()> {
            *self.modes.lock().unwrap_or_else(PoisonError::into_inner) = (canonical, echo);
            self.set
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((canonical, echo));
            Ok(())
        }
    }

    /// `read -n 1` on a stream `std` says is a terminal (a script's stdin, no hook): line
    /// input goes off through the terminal, so one key is read without a line, and the
    /// guard's restore turns it on again; echo stays as it was.
    #[test]
    fn read_n_reads_one_key_without_a_line() {
        let own = Own::new();
        let stdin = OpenFile::Stdin(std::io::stdin());
        let initial = Config::from_std(&stdin, true, Some(&own)).unwrap();
        let mut config = initial.clone();
        config.update(
            &Settings::builder()
                .line_input(false)
                .interrupt_signals(false)
                .echo_input(true)
                .build(),
        );
        config.apply_on(Some(&own)).unwrap();
        initial.apply_on(Some(&own)).unwrap();
        assert_eq!(own.set(), [(false, true), (true, true)]);
    }

    /// `read -s` on a stream `std` says is a terminal: echo goes off through the terminal,
    /// line input stays (the console marks the line typed unseen), and comes back on. With no
    /// terminal to set, it fails (so `read -s` refuses); a stream `std` says is no terminal
    /// asks nothing.
    #[test]
    fn read_s_turns_echo_off_through_the_terminal() {
        let own = Own::new();
        let stdin = OpenFile::Stdin(std::io::stdin());
        let initial = Config::from_std(&stdin, true, Some(&own)).unwrap();
        let mut config = initial.clone();
        config.update(
            &Settings::builder()
                .line_input(true)
                .interrupt_signals(false)
                .echo_input(false)
                .build(),
        );
        config.apply_on(Some(&own)).unwrap();
        assert_eq!(*own.modes.lock().unwrap(), (true, false));
        initial.apply_on(Some(&own)).unwrap();
        assert_eq!(own.set(), [(true, false), (true, true)]);
        assert!(Config::from_std(&stdin, true, None).is_err());
        let mut none = Config::from_std(&stdin, false, Some(&own)).unwrap();
        none.update(&Settings::builder().echo_input(false).build());
        none.apply_on(Some(&own)).unwrap();
        assert_eq!(own.set().len(), 2);
    }

    /// Patch 14: stdin may be a terminal only when `std` holds no job connection; another
    /// file never is one by this rule.
    #[test]
    fn stdin_may_be_a_terminal_only_without_a_connection() {
        let stdin = OpenFile::Stdin(std::io::stdin());
        assert!(may_be_terminal_with(&stdin, false));
        assert!(!may_be_terminal_with(&stdin, true));
        let stream = OpenFile::Stream(Box::new(Typed));
        assert!(!may_be_terminal_with(&stream, false));
    }
}
