//! What each console does (KuraFS 6J-6), with no system calls: `main.rs` feeds it the
//! console's events and carries out its [`Act`]s.
//!
//! 1. A console hands its session over and its job is in front: it shows the banner
//!    ([`crate::screen::banner`]) and waits for a line. If the menu asked for the shell on this
//!    console's last session, it says so and starts the shell at once instead (the menu held the
//!    console's handles, which only the console can hand over again).
//! 2. A line (Enter): with the cause and access known and the menu there, the menu starts
//!    ([`Program::Menu`]); otherwise the recovery shell ([`Program::Shell`]) with what is known
//!    of the access. Without the cause the menu never starts: it gates every action on it.
//! 3. While the banner waits, `init`'s word changes it: the banner is shown again.
//! 4. The program ends: the session ends (`main.rs` kills its job) and the console hands over
//!    again, so the banner comes back; if the menu ended with
//!    [`MENU_EXIT_SHELL`](sumi_rescue::MENU_EXIT_SHELL), the next handover starts the shell.
//! 5. The input ends (Ctrl+D on an empty line) at the banner: the session ends.

use std::collections::BTreeSet;

use sumi_rescue::{Access, Cause, MENU_EXIT_SHELL};

use crate::handoff::Told;
use crate::screen::{SHELL_STARTS, banner};

/// A program `rescued` starts on a console.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Program {
    /// The menu (`rescue <cause> <access>`).
    Menu(Cause, Access),
    /// The recovery shell, with the access known (`None`: not known, nothing of the pool).
    Shell(Option<Access>),
}

impl Program {
    /// The access the program's view is made for (the menu's: [`crate::handoff::usable`]).
    pub fn access(self) -> Option<Access> {
        match self {
            Program::Menu(c, a) => Some(crate::handoff::usable(c, a)),
            Program::Shell(a) => a,
        }
    }
}

/// What to do on a console.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// Write this text on the console.
    Write(String),
    /// Start this program on the console, with its session connection and job.
    Start(Program),
    /// End the session: the console hangs up and hands over again.
    HangUp,
}

/// Where a console's session is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// The banner shows; a line is awaited.
    Banner,
    /// A program runs.
    Running(Program),
    /// The session is over.
    Done,
}

/// One console's handover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gate {
    console: u8,
    stage: Stage,
}

impl Gate {
    pub fn console(&self) -> u8 {
        self.console
    }

    pub fn stage(&self) -> Stage {
        self.stage
    }

    /// Whether the banner waits for a line (stdin is read only then: once a program runs, what
    /// is typed is the program's).
    pub fn wants_line(&self) -> bool {
        self.stage == Stage::Banner
    }
}

/// What `rescued` keeps across consoles and handovers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rescued {
    told: Told,
    menu: bool,
    /// The consoles whose menu asked for the shell: their next handover starts it.
    shell_next: BTreeSet<u8>,
}

impl Rescued {
    /// `menu`: whether the menu program is in the boot module.
    pub fn new(menu: bool) -> Rescued {
        Rescued {
            told: Told::Waiting,
            menu,
            shell_next: BTreeSet::new(),
        }
    }

    pub fn told(&self) -> Told {
        self.told
    }

    /// `init`'s word changed what is known (`main.rs` folds it with [`Told::after`] and
    /// [`Told::closed`]).
    pub fn tell(&mut self, told: Told) {
        self.told = told;
    }

    /// Console `console` handed its session over and its job is in front.
    pub fn attach(&mut self, console: u8) -> (Gate, Vec<Act>) {
        if self.shell_next.remove(&console) {
            let shell = Program::Shell(self.told.access());
            let gate = Gate {
                console,
                stage: Stage::Running(shell),
            };
            return (
                gate,
                vec![Act::Write(format!("{SHELL_STARTS}\n")), Act::Start(shell)],
            );
        }
        let gate = Gate {
            console,
            stage: Stage::Banner,
        };
        (gate, vec![Act::Write(banner(self.told, self.menu))])
    }

    /// `init`'s word came while `gate`'s banner shows: it is shown again.
    pub fn retold(&self, gate: &Gate) -> Vec<Act> {
        if gate.stage == Stage::Banner {
            vec![Act::Write(banner(self.told, self.menu))]
        } else {
            Vec::new()
        }
    }

    /// A line was typed at `gate`'s banner: the menu with a known cause, else the shell.
    pub fn line(&mut self, gate: &mut Gate) -> Vec<Act> {
        if gate.stage != Stage::Banner {
            return Vec::new();
        }
        let program = match self.told {
            Told::Known(cause, access) if self.menu => Program::Menu(cause, access),
            told => Program::Shell(told.access()),
        };
        gate.stage = Stage::Running(program);
        vec![Act::Start(program)]
    }

    /// The input ended at `gate`'s banner: the session ends.
    pub fn input_ended(&mut self, gate: &mut Gate) -> Vec<Act> {
        if gate.stage != Stage::Banner {
            return Vec::new();
        }
        gate.stage = Stage::Done;
        vec![Act::HangUp]
    }

    /// `gate`'s program ended with `code` (`None`: no code, a crash or a kill). The session ends;
    /// a menu that asked for the shell gets it at the console's next handover.
    pub fn ended(&mut self, gate: &mut Gate, code: Option<i32>) -> Vec<Act> {
        let Stage::Running(program) = gate.stage else {
            return Vec::new();
        };
        let menu = matches!(program, Program::Menu(..));
        if menu && code == Some(i32::from(MENU_EXIT_SHELL)) {
            self.shell_next.insert(gate.console);
        }
        gate.stage = Stage::Done;
        // The menu draws in raw mode on the alternate screen; whatever ended it, the console
        // is left readable (6J-7).
        let mut acts = Vec::new();
        if menu {
            acts.push(Act::Write(crate::screen::MENU_RESET.into()));
        }
        acts.push(Act::HangUp);
        acts
    }

    /// `gate`'s console went away (it hung up or restarted): nothing is owed to it but the
    /// shell its menu asked for, which its next handover still gets.
    pub fn gone(&mut self, gate: &mut Gate) {
        gate.stage = Stage::Done;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::{MENU_RESET, PROMPT_MENU, PROMPT_SHELL, PROMPT_WAITING};

    const KNOWN: Told = Told::Known(Cause::NoSystem, Access::Admitted);

    fn written(acts: &[Act]) -> String {
        acts.iter()
            .filter_map(|a| match a {
                Act::Write(s) => Some(s.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Told: the banner, then Enter starts the menu with the cause and access; the menu's end
    /// hangs up, and the next handover shows the banner again.
    #[test]
    fn enter_starts_the_menu_with_the_cause_and_access() {
        let mut r = Rescued::new(true);
        r.tell(KNOWN);
        let (mut g, acts) = r.attach(1);
        assert!(written(&acts).contains("boot: rescue for NoSystem, access Admitted"));
        assert!(written(&acts).ends_with(&format!("{PROMPT_MENU}\n")));
        assert!(g.wants_line());
        let start = r.line(&mut g);
        assert_eq!(
            start,
            [Act::Start(Program::Menu(Cause::NoSystem, Access::Admitted))]
        );
        assert!(!g.wants_line());
        // A second line is the menu's, not the banner's.
        assert!(r.line(&mut g).is_empty());
        assert_eq!(
            r.ended(&mut g, Some(0)),
            [Act::Write(MENU_RESET.into()), Act::HangUp]
        );
        assert_eq!(g.stage(), Stage::Done);
        let (g, acts) = r.attach(1);
        assert_eq!(g.stage(), Stage::Banner);
        assert!(written(&acts).contains(PROMPT_MENU));
    }

    /// The menu's `MENU_EXIT_SHELL`: the session ends and that console's next handover starts
    /// the shell with the access, once; another console is not affected.
    #[test]
    fn the_menu_asks_for_the_shell_on_its_console() {
        let mut r = Rescued::new(true);
        r.tell(Told::Known(Cause::Asked, Access::ReadOnly));
        let (mut g, _) = r.attach(1);
        r.line(&mut g);
        assert_eq!(
            r.ended(&mut g, Some(i32::from(MENU_EXIT_SHELL))),
            [Act::Write(MENU_RESET.into()), Act::HangUp]
        );
        let (other, acts) = r.attach(2);
        assert_eq!(other.stage(), Stage::Banner, "{acts:?}");
        let (mut g, acts) = r.attach(1);
        assert_eq!(
            acts.last(),
            Some(&Act::Start(Program::Shell(Some(Access::ReadOnly))))
        );
        assert!(written(&acts).contains(SHELL_STARTS));
        assert_eq!(
            g.stage(),
            Stage::Running(Program::Shell(Some(Access::ReadOnly)))
        );
        // The shell's end hangs up; the next handover is the banner again.
        assert_eq!(
            r.ended(&mut g, Some(i32::from(MENU_EXIT_SHELL))),
            [Act::HangUp]
        );
        let (g, _) = r.attach(1);
        assert_eq!(g.stage(), Stage::Banner);
        // Any other code, or none, is the end of the session.
        for code in [None, Some(0), Some(1), Some(11), Some(-1)] {
            let (mut g, _) = r.attach(3);
            r.line(&mut g);
            r.ended(&mut g, code);
            assert_eq!(r.attach(3).0.stage(), Stage::Banner, "{code:?}");
        }
    }

    /// Without `init`'s word, or without the menu, Enter starts the shell, with no access
    /// unless one is known.
    #[test]
    fn without_a_cause_or_a_menu_enter_starts_the_shell() {
        let mut r = Rescued::new(true);
        let (mut g, acts) = r.attach(1);
        assert!(written(&acts).ends_with(&format!("{PROMPT_WAITING}\n")));
        assert_eq!(r.line(&mut g), [Act::Start(Program::Shell(None))]);
        let mut r = Rescued::new(true);
        r.tell(Told::Lost);
        let (mut g, acts) = r.attach(1);
        assert!(written(&acts).ends_with(&format!("{PROMPT_SHELL}\n")));
        assert_eq!(r.line(&mut g), [Act::Start(Program::Shell(None))]);
        let mut r = Rescued::new(false);
        r.tell(KNOWN);
        let (mut g, acts) = r.attach(1);
        assert!(written(&acts).ends_with(&format!("{PROMPT_SHELL}\n")));
        assert_eq!(
            r.line(&mut g),
            [Act::Start(Program::Shell(Some(Access::Admitted)))]
        );
        // A shell's own code never asks for anything.
        assert_eq!(
            r.ended(&mut g, Some(i32::from(MENU_EXIT_SHELL))),
            [Act::HangUp]
        );
        assert_eq!(r.attach(1).0.stage(), Stage::Banner);
    }

    /// `init`'s word while the banner shows redraws it; while a program runs, it is kept for
    /// the next banner.
    #[test]
    fn the_banner_follows_inits_word() {
        let mut r = Rescued::new(true);
        let (mut g, _) = r.attach(1);
        r.tell(KNOWN);
        let acts = r.retold(&g);
        assert!(written(&acts).contains("boot: rescue for NoSystem"));
        assert_eq!(
            r.line(&mut g),
            [Act::Start(Program::Menu(Cause::NoSystem, Access::Admitted))]
        );
        assert!(r.retold(&g).is_empty());
    }

    /// The end of the input at the banner hangs up; a program's end or the input's end does
    /// nothing twice, and a console that went away owes nothing.
    #[test]
    fn hang_ups_come_once() {
        let mut r = Rescued::new(true);
        let (mut g, _) = r.attach(1);
        assert_eq!(r.input_ended(&mut g), [Act::HangUp]);
        assert!(r.input_ended(&mut g).is_empty());
        assert!(r.line(&mut g).is_empty());
        assert!(r.ended(&mut g, Some(0)).is_empty());
        let (mut g, _) = r.attach(1);
        r.line(&mut g);
        assert!(r.input_ended(&mut g).is_empty());
        r.gone(&mut g);
        assert!(r.ended(&mut g, Some(0)).is_empty());
        assert_eq!(g.console(), 1);
        assert_eq!(
            Program::Menu(Cause::Asked, Access::Stopped).access(),
            Some(Access::Stopped)
        );
        assert_eq!(
            Program::Menu(Cause::ActiveGuard, Access::Admitted).access(),
            Some(Access::Stopped)
        );
        assert_eq!(Program::Shell(None).access(), None);
    }
}
