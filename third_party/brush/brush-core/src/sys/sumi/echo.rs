//! The terminal's settings on Sumi (Sumi patch 11): only its echo, through the embedder's
//! job-control hook ([`JobControl::terminal_echo`], [`JobControl::set_terminal_echo`]), for a
//! terminal whose input the embedder gave the shell as a stream (`Stream::is_terminal`; on
//! Sumi, the command line's console job). So `read -s` turns the console's echo off and the
//! console marks the line typed unseen; a terminal that cannot have its echo set fails, and
//! `read -s` refuses rather than read a secret that shows.
//!
//! The rest of [`Settings`] (line input, interrupt keys, raw input) is left as the console has
//! it: Sumi's console keeps its line discipline, cooked with Ctrl+C as an event, which is what
//! marks a line typed with echo off (consoles invariant D9). So `read -n` still waits for a
//! line on Sumi.
//!
//! Plain `std` and the hook only: tested on the host too (`sys::sumi_echo`).

use crate::jobcontrol::{self, JobControl};
use crate::terminal::Settings;
use crate::{error, openfiles};

/// A terminal's configuration on Sumi: its echo, or nothing for a file that is not a terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    echo: Option<bool>,
}

impl Config {
    /// The configuration of the terminal `file` reads (its echo, asked of the installed hook),
    /// or an empty one if `file` is no terminal.
    ///
    /// # Arguments
    ///
    /// * `file` - A reference to the open terminal.
    pub fn from_term(file: &openfiles::OpenFile) -> Result<Self, error::Error> {
        jobcontrol::with_installed(|control| Self::from_term_with(file, control))
    }

    /// [`Self::from_term`] through `control`.
    pub(crate) fn from_term_with(
        file: &openfiles::OpenFile,
        control: &dyn JobControl,
    ) -> Result<Self, error::Error> {
        let echo = if file.is_terminal() {
            Some(control.terminal_echo()?)
        } else {
            None
        };
        Ok(Self { echo })
    }

    /// Sets the terminal's echo as this configuration has it (through the installed hook).
    ///
    /// # Arguments
    ///
    /// * `_file` - A reference to the open terminal.
    pub fn apply_to_term(&self, _file: &openfiles::OpenFile) -> Result<(), error::Error> {
        jobcontrol::with_installed(|control| self.apply_with(control))
    }

    /// [`Self::apply_to_term`] through `control`.
    pub(crate) fn apply_with(&self, control: &dyn JobControl) -> Result<(), error::Error> {
        match self.echo {
            Some(on) => control.set_terminal_echo(on),
            None => Ok(()),
        }
    }

    /// Takes `settings`' echo, if it says one and this is a terminal; the rest is left as the
    /// console has it (see the module docs). Does not modify any terminal itself.
    ///
    /// # Arguments
    ///
    /// * `settings` - The high-level terminal settings to apply to this configuration.
    pub const fn update(&mut self, settings: &Settings) {
        if let (Some(echo), Some(on)) = (&mut self.echo, settings.echo_input) {
            *echo = on;
        }
    }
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
}
