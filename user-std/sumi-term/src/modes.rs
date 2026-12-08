//! A terminal's modes: a small termios-like set (spec §12.3), kept per job by `consoled`.

/// The line discipline's modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Modes {
    /// Line editing: the discipline collects a line and delivers it on Enter.
    pub canonical: bool,
    /// The discipline echoes what is typed.
    pub echo: bool,
    /// Ctrl+C, Ctrl+Z and Ctrl+\ are session events, not bytes.
    pub keys_as_events: bool,
    /// Output: LF is shown as CR LF (done by `consoled`, not by the discipline).
    pub map_newline: bool,
}

impl Modes {
    /// What a job starts with, and what the terminal is restored to (spec §12.5).
    pub const COOKED: Modes = Modes {
        canonical: true,
        echo: true,
        keys_as_events: true,
        map_newline: true,
    };

    /// A program with its own line editor: every key is a byte.
    pub const RAW: Modes = Modes {
        canonical: false,
        echo: false,
        keys_as_events: false,
        map_newline: false,
    };
}

impl Default for Modes {
    fn default() -> Modes {
        Modes::COOKED
    }
}
