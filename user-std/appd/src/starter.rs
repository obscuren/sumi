//! Who starts programs: Kokoro, in the sheet at the top of the desktop, or the old launcher. Kokoro can
//! be missing, end or hang at any time. Then the launcher stands in for it, and nothing else notices.
//!
//! Until the table gives Kokoro the right `programs`, the launcher starts them always. Kokoro is there
//! all the same, closed, and the sheet stays shut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Starter {
    Sheet,
    Launcher,
}
/// After so many failures in [`WITHIN`], or so many hangs at any time, it is not tried again.
const FAILURES: usize = 3;
const HANGS: usize = 2;
const WITHIN: u64 = 60_000_000_000;

/// Whether the person has asked for it since it started.
#[derive(Clone, Copy, PartialEq)]
enum Opened {
    No,
    /// It has not answered yet.
    Asked,
    Yes,
}
#[derive(Clone, Copy, PartialEq)]
enum Kokoro {
    Off,
    Starting,
    /// It has drawn its first picture.
    Ready,
}
pub struct Handover {
    programs: bool,
    starter: Starter,
    kokoro: Kokoro,
    opened: Opened,
    /// Whether it may be started, once it is off.
    wanted: bool,
    /// Whether the launcher that runs is open. None before it has its list and says so.
    launcher: Option<bool>,
    failures: Vec<u64>,
    hangs: usize,
    /// What ends next is ended because it hangs.
    hung: bool,
    given_up: bool,
}
impl Handover {
    /// For a new session. `programs`: whether Kokoro is to start them.
    pub fn new(programs: bool) -> Self {
        Self {
            programs,
            starter: if programs {
                Starter::Sheet
            } else {
                Starter::Launcher
            },
            kokoro: Kokoro::Off,
            opened: Opened::No,
            // The launcher comes first if it starts programs, so that nobody waits for Kokoro.
            wanted: programs,
            launcher: None,
            failures: Vec::new(),
            hangs: 0,
            hung: false,
            given_up: false,
        }
    }
    /// Who starts programs. Also while that one is still starting itself.
    pub fn starter(&self) -> Starter {
        self.starter
    }
    /// Whether Kokoro is to be started now.
    pub fn due(&self) -> bool {
        self.wanted && self.kokoro == Kokoro::Off && !self.given_up
    }
    pub fn started(&mut self) {
        self.kokoro = Kokoro::Starting;
        (self.wanted, self.opened) = (false, Opened::No);
    }
    pub fn ready(&mut self) {
        if self.kokoro == Kokoro::Starting {
            self.kokoro = Kokoro::Ready;
            self.take_over();
        }
    }
    /// The person asks for it.
    pub fn opened(&mut self) {
        if self.opened == Opened::No {
            self.opened = Opened::Asked;
        }
    }
    /// A request to open it is over, and it answered or was too late. Whether it hangs. One that has
    /// opened before does not count: it may be busy, and what is in it would be lost.
    pub fn late(&mut self, late: bool) -> bool {
        if self.kokoro != Kokoro::Ready || self.opened != Opened::Asked {
            return false;
        }
        if !late {
            self.opened = Opened::Yes;
        }
        self.hung = late;
        late
    }
    /// It hangs, and [`Self::ended`] follows.
    pub fn hangs(&mut self) {
        self.hung = true;
    }
    /// It ended, or did not start at all.
    pub fn ended(&mut self, now: u64) {
        self.hangs += usize::from(std::mem::take(&mut self.hung));
        self.failures.retain(|t| now.saturating_sub(*t) < WITHIN);
        self.failures.push(now);
        self.given_up |= self.failures.len() >= FAILURES || self.hangs >= HANGS;
        self.kokoro = Kokoro::Off;
        self.starter = Starter::Launcher;
        self.wanted = false;
    }
    /// The session wants to end. True: nobody has used this Kokoro, and it is to be ended without a
    /// question. That is no failure.
    pub fn put_away(&mut self) -> bool {
        let idle = self.idle();
        if idle {
            self.kokoro = Kokoro::Off;
        }
        idle
    }
    /// Kokoro runs, and nobody has asked for it.
    pub fn idle(&self) -> bool {
        self.kokoro != Kokoro::Off && self.starter == Starter::Launcher && self.opened == Opened::No
    }
    /// The launcher says whether it is open: once when it has its list, and then at each change.
    pub fn launcher(&mut self, open: bool) {
        let first = !self.programs && self.launcher.is_none() && self.failures.is_empty();
        if !open && (first || self.launcher == Some(true)) {
            self.wanted = true;
        }
        self.launcher = Some(open);
        self.take_over();
    }
    /// It ended, or another one takes its place.
    pub fn launcher_gone(&mut self) {
        self.launcher = None;
    }
    /// Nobody loses a launcher that is open.
    fn take_over(&mut self) {
        if self.programs && self.kokoro == Kokoro::Ready && self.launcher == Some(false) {
            self.starter = Starter::Sheet;
        }
    }
    /// Whether the sheet has to stay shut. The word for it to `windowd` is that the screen is locked.
    /// It also holds while the launcher starts programs, as the person could pull Kokoro down by the
    /// edge of the screen. But a new launcher first gets the press that waits for it, and `windowd`
    /// gives none while the sheet is shut.
    pub fn shut(&self, locked: bool) -> bool {
        locked || self.starter == Starter::Launcher && self.launcher.is_some()
    }
}
#[cfg(test)]
mod tests;
