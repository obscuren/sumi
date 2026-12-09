//! Signal names and numbers on Sumi (Sumi patch 4): bash's (Linux's, 1 to 31), so that
//! `trap '...' INT` and the other names are accepted, `trap -l` lists them and a job can be
//! sent one by name through the embedder's job-control hook. Sumi delivers no signals to the
//! shell, so a trap of one never fires. Plain data, tested on the host too.

use crate::error;

/// A signal, by bash's name and number.
#[allow(unnameable_types)]
#[allow(clippy::upper_case_acronyms, reason = "the signals' own names")]
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(i32)]
pub enum Signal {
    /// `SIGHUP` (1).
    SIGHUP = 1,
    /// `SIGINT` (2).
    SIGINT = 2,
    /// `SIGQUIT` (3).
    SIGQUIT = 3,
    /// `SIGILL` (4).
    SIGILL = 4,
    /// `SIGTRAP` (5).
    SIGTRAP = 5,
    /// `SIGABRT` (6).
    SIGABRT = 6,
    /// `SIGBUS` (7).
    SIGBUS = 7,
    /// `SIGFPE` (8).
    SIGFPE = 8,
    /// `SIGKILL` (9).
    SIGKILL = 9,
    /// `SIGUSR1` (10).
    SIGUSR1 = 10,
    /// `SIGSEGV` (11).
    SIGSEGV = 11,
    /// `SIGUSR2` (12).
    SIGUSR2 = 12,
    /// `SIGPIPE` (13).
    SIGPIPE = 13,
    /// `SIGALRM` (14).
    SIGALRM = 14,
    /// `SIGTERM` (15).
    SIGTERM = 15,
    /// `SIGSTKFLT` (16).
    SIGSTKFLT = 16,
    /// `SIGCHLD` (17).
    SIGCHLD = 17,
    /// `SIGCONT` (18).
    SIGCONT = 18,
    /// `SIGSTOP` (19).
    SIGSTOP = 19,
    /// `SIGTSTP` (20).
    SIGTSTP = 20,
    /// `SIGTTIN` (21).
    SIGTTIN = 21,
    /// `SIGTTOU` (22).
    SIGTTOU = 22,
    /// `SIGURG` (23).
    SIGURG = 23,
    /// `SIGXCPU` (24).
    SIGXCPU = 24,
    /// `SIGXFSZ` (25).
    SIGXFSZ = 25,
    /// `SIGVTALRM` (26).
    SIGVTALRM = 26,
    /// `SIGPROF` (27).
    SIGPROF = 27,
    /// `SIGWINCH` (28).
    SIGWINCH = 28,
    /// `SIGIO` (29).
    SIGIO = 29,
    /// `SIGPWR` (30).
    SIGPWR = 30,
    /// `SIGSYS` (31).
    SIGSYS = 31,
}

impl Signal {
    /// Every signal, in number order.
    const ALL: [Self; 31] = [
        Self::SIGHUP,
        Self::SIGINT,
        Self::SIGQUIT,
        Self::SIGILL,
        Self::SIGTRAP,
        Self::SIGABRT,
        Self::SIGBUS,
        Self::SIGFPE,
        Self::SIGKILL,
        Self::SIGUSR1,
        Self::SIGSEGV,
        Self::SIGUSR2,
        Self::SIGPIPE,
        Self::SIGALRM,
        Self::SIGTERM,
        Self::SIGSTKFLT,
        Self::SIGCHLD,
        Self::SIGCONT,
        Self::SIGSTOP,
        Self::SIGTSTP,
        Self::SIGTTIN,
        Self::SIGTTOU,
        Self::SIGURG,
        Self::SIGXCPU,
        Self::SIGXFSZ,
        Self::SIGVTALRM,
        Self::SIGPROF,
        Self::SIGWINCH,
        Self::SIGIO,
        Self::SIGPWR,
        Self::SIGSYS,
    ];

    /// Returns an iterator over all possible signals.
    pub fn iterator() -> impl Iterator<Item = Self> {
        Self::ALL.into_iter()
    }

    /// Converts the signal into its name (`SIGINT`) as a `&'static str`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SIGHUP => "SIGHUP",
            Self::SIGINT => "SIGINT",
            Self::SIGQUIT => "SIGQUIT",
            Self::SIGILL => "SIGILL",
            Self::SIGTRAP => "SIGTRAP",
            Self::SIGABRT => "SIGABRT",
            Self::SIGBUS => "SIGBUS",
            Self::SIGFPE => "SIGFPE",
            Self::SIGKILL => "SIGKILL",
            Self::SIGUSR1 => "SIGUSR1",
            Self::SIGSEGV => "SIGSEGV",
            Self::SIGUSR2 => "SIGUSR2",
            Self::SIGPIPE => "SIGPIPE",
            Self::SIGALRM => "SIGALRM",
            Self::SIGTERM => "SIGTERM",
            Self::SIGSTKFLT => "SIGSTKFLT",
            Self::SIGCHLD => "SIGCHLD",
            Self::SIGCONT => "SIGCONT",
            Self::SIGSTOP => "SIGSTOP",
            Self::SIGTSTP => "SIGTSTP",
            Self::SIGTTIN => "SIGTTIN",
            Self::SIGTTOU => "SIGTTOU",
            Self::SIGURG => "SIGURG",
            Self::SIGXCPU => "SIGXCPU",
            Self::SIGXFSZ => "SIGXFSZ",
            Self::SIGVTALRM => "SIGVTALRM",
            Self::SIGPROF => "SIGPROF",
            Self::SIGWINCH => "SIGWINCH",
            Self::SIGIO => "SIGIO",
            Self::SIGPWR => "SIGPWR",
            Self::SIGSYS => "SIGSYS",
        }
    }

    /// Creates a `Signal` from its name (`SIGINT`; callers add the `SIG` a user may leave
    /// out).
    pub fn from_str(s: &str) -> Result<Self, error::Error> {
        Self::iterator()
            .find(|signal| signal.as_str() == s)
            .ok_or_else(|| error::ErrorKind::InvalidSignal(s.into()).into())
    }
}

impl TryFrom<i32> for Signal {
    type Error = error::Error;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        Self::iterator()
            .find(|signal| *signal as i32 == value)
            .ok_or_else(|| error::ErrorKind::InvalidSignal(std::format!("{value}")).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every signal's name and number lead back to it.
    #[test]
    fn every_signal_round_trips() {
        for signal in Signal::iterator() {
            assert_eq!(Signal::from_str(signal.as_str()).ok(), Some(signal));
            assert_eq!(Signal::try_from(signal as i32).ok(), Some(signal));
        }
    }

    /// The names and numbers are bash's (Linux's): 1 to 31, in order.
    #[test]
    fn bash_names_and_numbers() {
        let numbers: Vec<i32> = Signal::iterator().map(|s| s as i32).collect();
        assert_eq!(numbers, (1..=31).collect::<Vec<_>>());
        for (name, number) in [
            ("SIGHUP", 1),
            ("SIGINT", 2),
            ("SIGQUIT", 3),
            ("SIGKILL", 9),
            ("SIGUSR1", 10),
            ("SIGTERM", 15),
            ("SIGCHLD", 17),
            ("SIGCONT", 18),
            ("SIGSTOP", 19),
            ("SIGTSTP", 20),
            ("SIGWINCH", 28),
            ("SIGSYS", 31),
        ] {
            assert_eq!(Signal::from_str(name).map(|s| s as i32).ok(), Some(number));
        }
    }

    /// Anything else is refused, as an invalid signal.
    #[test]
    fn unknown_names_and_numbers_are_refused() {
        for name in ["SIGFOO", "INT", "", "SIGINT2"] {
            assert!(Signal::from_str(name).is_err(), "{name:?}");
        }
        for number in [0, 32, 64, -1] {
            assert!(Signal::try_from(number).is_err(), "{number}");
        }
    }
}
