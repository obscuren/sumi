//! The limit on `dnsd`'s trouble lines (milestone 3 plan, Task 4): a line per dropped reply, a
//! socket that could not be opened, a status `netd` did not give. At most [`TROUBLE_LOG_MAX`]
//! lines per [`TROUBLE_WINDOW_NS`], as `netd`'s driver trouble is limited
//! (`netd::iface::TROUBLE_LOG_MAX`), so a peer sending garbage cannot flood the log. The lines
//! a window left out are counted in one line once it ends: at the next trouble line, or when
//! the program's timer reaches [`Trouble::due`] and it calls [`Trouble::flush`], whichever is
//! first.

/// The most trouble lines logged per [`TROUBLE_WINDOW_NS`]; the rest are counted.
pub const TROUBLE_LOG_MAX: u32 = 8;
/// The window [`TROUBLE_LOG_MAX`] counts in.
pub const TROUBLE_WINDOW_NS: u64 = 10_000_000_000;

/// The trouble logged in this window.
#[derive(Debug)]
pub struct Trouble {
    since: u64,
    logged: u32,
    left_out: u32,
}

impl Trouble {
    /// A window starting at `now`.
    pub fn new(now: u64) -> Trouble {
        Trouble {
            since: now,
            logged: 0,
            left_out: 0,
        }
    }

    /// The lines to log for the trouble `line` at `now`: none past the window's share; else
    /// `line`, after a count of the ones the last window left out, if any.
    pub fn line(&mut self, line: String, now: u64) -> Vec<String> {
        let mut out = self.flush(now);
        if now.saturating_sub(self.since) >= TROUBLE_WINDOW_NS {
            *self = Trouble::new(now);
        }
        if self.logged < TROUBLE_LOG_MAX {
            self.logged += 1;
            out.push(line);
        } else {
            self.left_out += 1;
        }
        out
    }

    /// When a window that left lines out ends (for the program's timer); `None` if none was
    /// left out.
    pub fn due(&self) -> Option<u64> {
        (self.left_out > 0).then(|| self.since.saturating_add(TROUBLE_WINDOW_NS))
    }

    /// The count of the lines left out, once their window has ended at `now` (a new window
    /// starts then); nothing before, or if none was left out.
    pub fn flush(&mut self, now: u64) -> Vec<String> {
        if self.left_out == 0 || now.saturating_sub(self.since) < TROUBLE_WINDOW_NS {
            return Vec::new();
        }
        let line = format!("dnsd: {} more lines not logged", self.left_out);
        *self = Trouble::new(now);
        vec![line]
    }
}
