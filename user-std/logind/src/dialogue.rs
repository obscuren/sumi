//! The login dialogue of one console (consoles spec §16.4, desktop spec §7.3; plan 7d Task 4):
//! a state machine with no system calls. The program feeds it what happens ([`Input`]) and
//! carries out what it answers ([`Action`]), in order.
//!
//! - **Start** (the dialogue's job is in front): the screen's mark goes to `login`
//!   ([`Mark::Login`]) and its user to nobody ([`Action::NoUser`]: a session a crashed
//!   `logind` left on the status row is not shown over the prompt) before the first prompt,
//!   `sumi login: `.
//! - **A name** (a line; an empty one asks again), then `password: ` with echo off; the
//!   password's line ends with a line break of the dialogue's own (nothing echoed it) and echo
//!   on again, and goes to `accountd` ([`Action::Verify`], answered later as
//!   [`Input::Verified`]).
//! - **Accepted**: the mark goes to `none` and the session starts ([`Action::Start`]); the
//!   dialogue is over. A user who has [`SESSIONS_MAX`] sessions already gets
//!   `too many sessions` and the prompt again (spec §17).
//! - **Refused** (a wrong password, an unknown name, or a check that could not be made): after
//!   [`DELAY_NS`] (2 s; `accountd` adds its own rate limit), input typed meanwhile is dropped,
//!   `login incorrect` is logged (`LOG_WARN`, naming the user only if the name is an
//!   account's, else `unknown user`: a password typed as the name is never logged, ruling
//!   T4-I1), the screen and its scrollback are cleared ([`CLEAR`]: nor is it left for the next
//!   person at the console), `login incorrect` is printed, and the prompt comes again.
//! - **Type-ahead**: keys typed between the name's Return and the terminal's taking echo off
//!   are echoed (the terminal applies `SET_MODES` in order with its input); the password
//!   prompt is printed only once echo is off, so a user who waits for it is never echoed.
//! - **Ctrl+C** (an interrupt event: the dialogue keeps `keys_as_events`) while a name or a
//!   password is asked clears the dialogue: echo on, the screen and its scrollback cleared
//!   ([`CLEAR`], final re-review N3), the prompt again. While a password is being checked, or
//!   during the delay, it changes nothing: the check runs to its end and the delay is never cut
//!   short. There is no idle timeout at `password: ` (a follow-up).
//!
//! The mark (invariant D8) is `login` exactly while the dialogue holds the console's input:
//! from its start until a session starts (Review Focus 3); nothing after that sets it again.

use sumi_accounts::Zeroizing;

/// The first prompt.
pub const LOGIN_PROMPT: &str = "sumi login: ";
/// The second prompt (echo off).
pub const PASSWORD_PROMPT: &str = "password: ";
/// What a refused login prints (after [`DELAY_NS`]).
pub const INCORRECT: &str = "login incorrect\n";
/// What clears the screen and its scrollback before [`INCORRECT`] (final review M2), and on
/// Ctrl+C at either prompt (final re-review N3): the reset `consoled` does at a hang-up. What
/// was typed, a password at the name prompt perhaps, is not left for the next person at the
/// console.
pub const CLEAR: &str = "\x1b[H\x1b[2J\x1b[3J";
/// What a login past [`SESSIONS_MAX`] prints.
pub const TOO_MANY: &str = "too many sessions\n";
/// The wait after a refused password before the dialogue goes on (decided: 2 s).
pub const DELAY_NS: u64 = 2_000_000_000;
/// The most sessions one user may have at once (spec §17).
pub const SESSIONS_MAX: usize = 5;

/// The screen's mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// The login dialogue holds the input.
    Login,
    /// Nothing marks the screen.
    None,
}

/// A log line's level (`LOG_INFO` or `LOG_WARN`: `LOG_OK` is the kernel's own).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
}

/// An account `accountd` accepted (`VERIFY`'s answer).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    /// The supplementary groups (`VERIFY`'s, at most `MAX_GROUPS`).
    pub groups: Vec<u32>,
    pub home: String,
    pub shell: String,
}

impl Account {
    /// The start-up environment of the account's shell, in front on the dialogue's job
    /// `tty_job`: who and where it is, its terminal, and that job's number as `SUMI_TTY_JOB`
    /// (plan 7e ruling L12: the shell edits on that job, and puts it in front again after a
    /// pipeline; Fude takes it out of what its children get).
    pub fn shell_environment(
        &self,
        tty_job: u32,
        zone: &sumi_tz::Rule,
    ) -> Vec<(&'static str, String)> {
        vec![
            ("HOME", self.home.clone()),
            ("USER", self.name.clone()),
            ("LOGNAME", self.name.clone()),
            ("SHELL", self.shell.clone()),
            ("PATH", "/bin".into()),
            ("TERM", "xterm-256color".into()),
            ("COLORTERM", "truecolor".into()),
            ("EDITOR", "kibi".into()),
            ("SUMI_TTY_JOB", tty_job.to_string()),
            // The system's time zone (phase 7.6 Task 3, spec §5.3): a rule C programs' `localtime`
            // and the tools read; a user may export another.
            ("TZ", zone.to_string()),
        ]
    }
}

/// The zone every session's `TZ` carries: the `timezone` of `/boot/etc/console.conf` if the
/// file reads and the value is a rule, else UTC (`UTC0`). `read` is the file's bytes, or why
/// they could not be read (`dispd` and `consoled` log the file's problems; `logind` takes the
/// zone alone).
pub fn session_zone(read: Result<Vec<u8>, String>) -> sumi_tz::Rule {
    sumi_config::console::load(read).0.timezone
}

/// A password as typed: cleared when dropped, and never shown by `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(pub Zeroizing<Vec<u8>>);

impl core::fmt::Debug for Password {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Password(..)")
    }
}

/// What a password check came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The password is right; the user has `sessions` sessions now.
    Accepted { account: Account, sessions: usize },
    /// A wrong password, or a name with no account (`AccessDenied`); `known` if the name is an
    /// account's (looked up apart: `VERIFY` does not say).
    Denied { known: bool },
    /// The check could not be made (`accountd` busy or gone): refused, with the reason logged;
    /// `known` as for `Denied`.
    Failed { why: String, known: bool },
}

/// What happened, for [`Dialogue::step`].
#[derive(Debug)]
pub enum Input<'a> {
    /// The dialogue's job is in front: the dialogue begins.
    Start,
    /// A line typed (without its line break).
    Line(&'a [u8]),
    /// Ctrl+C (an interrupt event on the session).
    Interrupt,
    /// The answer to the [`Action::Verify`] numbered `check`.
    Verified { check: u64, verdict: Verdict },
    /// The [`Action::Wait`] is over.
    Waited,
}

/// What the program does, in order.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    /// Sets the screen's mark (on `/admin/display/marks`, with the console's ticket).
    Mark(Mark),
    /// Clears the screen's user (`SET_USER` with no name, on the marks connection): the status
    /// row names nobody while the dialogue runs, whatever an earlier `logind` left there (final
    /// review M1).
    NoUser,
    /// Turns the job's echo on or off (`SET_MODES`; the prompt after it waits for the answer).
    Echo(bool),
    /// Prints this on the terminal.
    Write(&'static str),
    /// Asks `accountd` (`VERIFY`); the answer comes back as [`Input::Verified`] with `check`.
    Verify {
        check: u64,
        /// As typed: perhaps a password typed at the name prompt, so cleared when dropped
        /// (task 4 review M6).
        name: Zeroizing<String>,
        password: Password,
    },
    /// Comes back as [`Input::Waited`] after this many nanoseconds.
    Wait(u64),
    /// Drops what was typed and not read yet.
    Flush,
    /// Logs this line.
    Log(Level, String),
    /// Starts the session of this account; the dialogue is over.
    Start(Account),
}

/// Where the dialogue is.
#[derive(Debug)]
enum State {
    /// Not begun.
    Idle,
    /// Asking for the name.
    Name,
    /// Asking for `name`'s password (`name` as typed, cleared when dropped).
    Password { name: Zeroizing<String> },
    /// The password is with `accountd` (check number `check`).
    Checking { name: Zeroizing<String>, check: u64 },
    /// Refused: waiting out the delay; `who` is what the log line names.
    Delay { who: String },
    /// A session started.
    Done,
}

/// The login dialogue of console `console` (see the module docs).
#[derive(Debug)]
pub struct Dialogue {
    console: u8,
    state: State,
    /// The last check's number.
    checks: u64,
}

/// `line` without a final line break (`\n`, `\r\n` or `\r`).
fn chomp(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// Who a log line names: `name` if it is an account's (`known`), else `unknown user`, so a
/// password typed at the name prompt is never logged (ruling T4-I1).
fn who(name: &str, known: bool) -> String {
    if known {
        name.to_string()
    } else {
        "unknown user".to_string()
    }
}

impl Dialogue {
    pub fn new(console: u8) -> Dialogue {
        Dialogue {
            console,
            state: State::Idle,
            checks: 0,
        }
    }

    /// Whether the dialogue reads a line now (a name or a password): lines typed at other times
    /// stay unread.
    pub fn wants_line(&self) -> bool {
        matches!(self.state, State::Name | State::Password { .. })
    }

    /// Whether the dialogue holds the input (begun, and no session started yet): the screen
    /// is marked `login` exactly then.
    pub fn holds_input(&self) -> bool {
        !matches!(self.state, State::Idle | State::Done)
    }

    /// Whether a session started.
    pub fn done(&self) -> bool {
        matches!(self.state, State::Done)
    }

    /// Takes `input`; the actions to carry out, in order.
    pub fn step(&mut self, input: Input<'_>) -> Vec<Action> {
        let n = self.console;
        let state = std::mem::replace(&mut self.state, State::Idle);
        let (next, actions) = match (state, input) {
            (State::Idle, Input::Start) => (
                State::Name,
                vec![
                    Action::Mark(Mark::Login),
                    Action::NoUser,
                    Action::Write(LOGIN_PROMPT),
                ],
            ),
            (State::Name, Input::Line(line)) => match chomp(line) {
                [] => (State::Name, vec![Action::Write(LOGIN_PROMPT)]),
                name => (
                    State::Password {
                        name: Zeroizing::new(String::from_utf8_lossy(name).into_owned()),
                    },
                    vec![Action::Echo(false), Action::Write(PASSWORD_PROMPT)],
                ),
            },
            (State::Password { name }, Input::Line(line)) => {
                self.checks += 1;
                let check = self.checks;
                let password = Password(Zeroizing::new(chomp(line).to_vec()));
                (
                    State::Checking {
                        name: name.clone(),
                        check,
                    },
                    vec![
                        // Nothing echoed the line's end.
                        Action::Write("\n"),
                        Action::Echo(true),
                        Action::Verify {
                            check,
                            name,
                            password,
                        },
                    ],
                )
            }
            // What was typed (a password at the name prompt, perhaps) is cleared from the
            // screen, as after a refusal (final re-review N3).
            (State::Name, Input::Interrupt) => (
                State::Name,
                vec![Action::Write(CLEAR), Action::Write(LOGIN_PROMPT)],
            ),
            (State::Password { .. }, Input::Interrupt) => (
                State::Name,
                vec![
                    Action::Echo(true),
                    Action::Write(CLEAR),
                    Action::Write(LOGIN_PROMPT),
                ],
            ),
            (State::Checking { name, check }, Input::Verified { check: c, verdict })
                if c == check =>
            {
                match verdict {
                    Verdict::Accepted { sessions, .. } if sessions >= SESSIONS_MAX => (
                        State::Name,
                        vec![
                            Action::Log(
                                Level::Warn,
                                format!("too many sessions for {} on {n}", name.as_str()),
                            ),
                            Action::Write(TOO_MANY),
                            Action::Write(LOGIN_PROMPT),
                        ],
                    ),
                    Verdict::Accepted { account, .. } => (
                        State::Done,
                        vec![Action::Mark(Mark::None), Action::Start(account)],
                    ),
                    Verdict::Denied { known } => (
                        State::Delay {
                            who: who(&name, known),
                        },
                        vec![Action::Wait(DELAY_NS)],
                    ),
                    Verdict::Failed { why, known } => {
                        let who = who(&name, known);
                        let line = format!("cannot check the password for {who} on {n}: {why}");
                        (
                            State::Delay { who },
                            vec![Action::Log(Level::Warn, line), Action::Wait(DELAY_NS)],
                        )
                    }
                }
            }
            (State::Delay { who }, Input::Waited) => (
                State::Name,
                vec![
                    Action::Flush,
                    Action::Log(Level::Warn, format!("login incorrect for {who} on {n}")),
                    Action::Write(CLEAR),
                    Action::Write(INCORRECT),
                    Action::Write(LOGIN_PROMPT),
                ],
            ),
            // Anything else changes nothing: a line or an interrupt while a check or the delay
            // runs, an old check's answer, a wait that is not the dialogue's, and everything
            // before the start and after a session started.
            (state, _) => (state, Vec::new()),
        };
        self.state = next;
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWORD: &[u8] = b"sumi-test-password";

    fn account() -> Account {
        Account {
            name: "test".into(),
            uid: 1000,
            gid: 1000,
            groups: vec![1000, 10],
            home: "/home/test".into(),
            shell: "/bin/sessiontest".into(),
        }
    }

    /// Phase 7.7 Task 4: a session's `PATH` is `/bin`, the system image's programs (what
    /// `/boot/bin` held until then), and nothing of `/boot`: the services are not commands.
    #[test]
    fn path_is_bin() {
        let env = account().shell_environment(7, &zone());
        let paths: Vec<&str> = env
            .iter()
            .filter(|(name, _)| *name == "PATH")
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(paths, ["/bin"]);
    }

    /// Phase 7.6 (kibi): a new session's `EDITOR` is `kibi`, Sumi's default text editor
    /// (`/sys/bin/kibi`, a command on `PATH`).
    #[test]
    fn session_environment_names_the_editor() {
        let env = account().shell_environment(7, &zone());
        let editors: Vec<&str> = env
            .iter()
            .filter(|(name, _)| *name == "EDITOR")
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(editors, ["kibi"]);
    }

    /// The shell's start-up environment: 7d's variables, and the number of the dialogue's job,
    /// which the shell is in front as (plan 7e ruling L12): Fude edits on that job.
    #[test]
    fn the_shell_learns_its_job() {
        let env = account().shell_environment(7, &zone());
        let get = |k: &str| {
            env.iter()
                .find(|(name, _)| *name == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("SUMI_TTY_JOB"), Some("7"));
        assert_eq!(get("HOME"), Some("/home/test"));
        assert_eq!(get("USER"), Some("test"));
        assert_eq!(get("LOGNAME"), Some("test"));
        assert_eq!(get("SHELL"), Some("/bin/sessiontest"));
        assert_eq!(get("TERM"), Some("xterm-256color"));
        assert_eq!(get("COLORTERM"), Some("truecolor"));
        assert_eq!(get("EDITOR"), Some("kibi"));
        assert_eq!(env.len(), 10, "{env:?}");
    }

    fn zone() -> sumi_tz::Rule {
        sumi_tz::Rule::parse("CET-1CEST,M3.5.0,M10.5.0/3").unwrap()
    }

    /// Phase 7.6 Task 3: every session's `TZ` is the system's rule, in the form the file
    /// has it (a rule `Rule::parse` reads back), and `UTC0` when there is none.
    #[test]
    fn session_environment_sets_tz() {
        let env = account().shell_environment(7, &zone());
        let tz: Vec<&str> = env
            .iter()
            .filter(|(name, _)| *name == "TZ")
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(tz, ["CET-1CEST,M3.5.0,M10.5.0/3"]);
        let env = account().shell_environment(7, &sumi_tz::Rule::UTC);
        assert!(env.contains(&("TZ", "UTC0".to_string())), "{env:?}");
    }

    /// The zone of a session is the file's `timezone` if it parses; else UTC. (A file that is
    /// missing, too long, not UTF-8, or with a bad or old-form value gives `UTC0`.)
    #[test]
    fn the_zone_is_the_files_or_utc() {
        let text = |t: &str| session_zone(Ok(t.as_bytes().to_vec()));
        assert_eq!(
            text("hostname = a\ntimezone = AEST-10AEDT,M10.1.0,M4.1.0/3\n"),
            sumi_tz::Rule::parse("AEST-10AEDT,M10.1.0,M4.1.0/3").unwrap()
        );
        for bad in [
            "timezone = host",
            "timezone = UTC+05:30",
            "timezone = junk",
            "",
        ] {
            assert_eq!(text(bad), sumi_tz::Rule::UTC, "{bad}");
        }
        assert_eq!(session_zone(Err("not found".into())), sumi_tz::Rule::UTC);
    }

    /// A dialogue on console 2 asking for `test`'s password.
    fn at_password() -> Dialogue {
        let mut d = Dialogue::new(2);
        d.step(Input::Start);
        d.step(Input::Line(b"test\n"));
        d
    }

    /// Types `password` and returns the check's number.
    fn type_password(d: &mut Dialogue, password: &[u8]) -> u64 {
        let actions = d.step(Input::Line(password));
        let check = actions.iter().find_map(|a| match a {
            Action::Verify {
                check,
                name,
                password: p,
            } => {
                assert_eq!(name.as_str(), "test");
                assert_eq!(p.0.as_slice(), chomp(password));
                Some(*check)
            }
            _ => None,
        });
        check.expect("the password goes to accountd")
    }

    fn writes(actions: &[Action]) -> Vec<&'static str> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::Write(s) => Some(*s),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn prompts_and_echo() {
        let mut d = Dialogue::new(2);
        assert!(!d.wants_line());
        let a = d.step(Input::Start);
        // The status row names nobody (final review M1: a user a crashed `logind` left there).
        assert_eq!(
            a,
            vec![
                Action::Mark(Mark::Login),
                Action::NoUser,
                Action::Write(LOGIN_PROMPT)
            ]
        );
        assert!(d.wants_line());
        // An empty line asks again.
        assert_eq!(
            d.step(Input::Line(b"\n")),
            vec![Action::Write(LOGIN_PROMPT)]
        );
        let a = d.step(Input::Line(b"test\r\n"));
        assert_eq!(a, vec![Action::Echo(false), Action::Write(PASSWORD_PROMPT)]);
        let a = d.step(Input::Line(b"sumi-test-password\n"));
        assert_eq!(a[0], Action::Write("\n"));
        assert_eq!(a[1], Action::Echo(true));
        assert!(matches!(a[2], Action::Verify { check: 1, .. }));
        assert_eq!(a.len(), 3);
        // Checking: lines stay unread.
        assert!(!d.wants_line());
        assert!(d.holds_input());
    }

    /// A wrong password: nothing is printed until the 2 s delay is over; then typed-ahead
    /// input is dropped, `login incorrect` is logged and printed, and the prompt comes again.
    #[test]
    fn wrong_password_waits_two_seconds() {
        assert_eq!(DELAY_NS, 2_000_000_000);
        let mut d = at_password();
        let check = type_password(&mut d, b"wrong\n");
        let a = d.step(Input::Verified {
            check,
            verdict: Verdict::Denied { known: true },
        });
        assert_eq!(a, vec![Action::Wait(DELAY_NS)]);
        // The delay is not cut short, and nothing is read meanwhile.
        assert!(!d.wants_line());
        assert_eq!(d.step(Input::Interrupt), vec![]);
        let a = d.step(Input::Waited);
        assert_eq!(
            a,
            vec![
                Action::Flush,
                Action::Log(Level::Warn, "login incorrect for test on 2".into()),
                // Final review M2: what was typed (a password at the name prompt, perhaps)
                // leaves the screen and its scrollback before the next person comes.
                Action::Write(CLEAR),
                Action::Write(INCORRECT),
                Action::Write(LOGIN_PROMPT),
            ]
        );
        assert!(d.wants_line());
        // A check that could not be made is refused the same way, with its reason logged.
        d.step(Input::Line(b"test"));
        let check = type_password(&mut d, b"another");
        let a = d.step(Input::Verified {
            check,
            verdict: Verdict::Failed {
                why: "BUSY".into(),
                known: true,
            },
        });
        assert_eq!(
            a,
            vec![
                Action::Log(
                    Level::Warn,
                    "cannot check the password for test on 2: BUSY".into()
                ),
                Action::Wait(DELAY_NS),
            ]
        );
        assert_eq!(
            writes(&d.step(Input::Waited)),
            vec![CLEAR, INCORRECT, LOGIN_PROMPT]
        );
        // An answer to an old check, or one that comes twice, changes nothing.
        assert_eq!(
            d.step(Input::Verified {
                check,
                verdict: Verdict::Denied { known: true }
            }),
            vec![]
        );
    }

    /// Ruling T4-I1: a name with no account (a password typed at the name prompt, even one of
    /// an account name's shape) is never logged, nor shown in any action but the check itself:
    /// the lines say `unknown user`.
    #[test]
    fn unknown_name_is_never_logged() {
        const TYPED: &str = "sumi-test-password";
        let mut d = Dialogue::new(2);
        let mut all = d.step(Input::Start);
        all.extend(d.step(Input::Line(TYPED.as_bytes())));
        let a = d.step(Input::Line(b"x"));
        let check = a
            .iter()
            .find_map(|a| match a {
                Action::Verify { check, name, .. } => {
                    assert_eq!(name.as_str(), TYPED, "the check asks for the name typed");
                    Some(*check)
                }
                _ => None,
            })
            .expect("a check");
        all.extend(
            a.into_iter()
                .filter(|a| !matches!(a, Action::Verify { .. })),
        );
        all.extend(d.step(Input::Verified {
            check,
            verdict: Verdict::Denied { known: false },
        }));
        let waited = d.step(Input::Waited);
        assert!(
            waited.contains(&Action::Log(
                Level::Warn,
                "login incorrect for unknown user on 2".into()
            )),
            "{waited:?}"
        );
        all.extend(waited);
        // A check that could not be made, for a name with no account.
        d.step(Input::Line(TYPED.as_bytes()));
        let a = d.step(Input::Line(b"y"));
        let Some(Action::Verify { check, .. }) = a.into_iter().last() else {
            panic!("no check");
        };
        let failed = d.step(Input::Verified {
            check,
            verdict: Verdict::Failed {
                why: "BUSY".into(),
                known: false,
            },
        });
        assert!(failed.contains(&Action::Log(
            Level::Warn,
            "cannot check the password for unknown user on 2: BUSY".into()
        )));
        all.extend(failed);
        all.extend(d.step(Input::Waited));
        let text = format!("{all:?}");
        assert!(!text.contains(TYPED), "{text}");
    }

    /// Ctrl+C clears the dialogue: at the password, echo comes back on and the next line is a
    /// name again.
    #[test]
    fn ctrl_c_restarts_dialogue() {
        let mut d = at_password();
        let a = d.step(Input::Interrupt);
        assert_eq!(
            a,
            vec![
                Action::Echo(true),
                Action::Write(CLEAR),
                Action::Write(LOGIN_PROMPT)
            ]
        );
        // The next line is a name.
        assert_eq!(
            d.step(Input::Line(b"test")),
            vec![Action::Echo(false), Action::Write(PASSWORD_PROMPT)]
        );
        // At the name: the prompt again, echo untouched.
        let mut d = Dialogue::new(2);
        d.step(Input::Start);
        assert_eq!(
            d.step(Input::Interrupt),
            vec![Action::Write(CLEAR), Action::Write(LOGIN_PROMPT)]
        );
        // While a password is checked it changes nothing: the answer still counts.
        let mut d = at_password();
        let check = type_password(&mut d, PASSWORD);
        assert_eq!(d.step(Input::Interrupt), vec![]);
        let a = d.step(Input::Verified {
            check,
            verdict: Verdict::Accepted {
                account: account(),
                sessions: 0,
            },
        });
        assert!(a.contains(&Action::Start(account())));
        // Before the start, and after a session started, it is not the dialogue's.
        assert_eq!(Dialogue::new(2).step(Input::Interrupt), vec![]);
        assert_eq!(d.step(Input::Interrupt), vec![]);
    }

    /// Ctrl+C at either prompt clears the screen and its scrollback before the prompt comes
    /// again (final re-review N3): a password typed at `sumi login: `, or half a password, is
    /// not left on the screen for the next person at the console.
    #[test]
    fn interrupt_clears_the_screen() {
        let mut d = Dialogue::new(2);
        d.step(Input::Start);
        let a = d.step(Input::Interrupt);
        assert_eq!(writes(&a), vec![CLEAR, LOGIN_PROMPT], "{a:?}");
        let mut d = at_password();
        let a = d.step(Input::Interrupt);
        assert_eq!(writes(&a), vec![CLEAR, LOGIN_PROMPT], "{a:?}");
        // Echo is back on before anything is written.
        assert_eq!(a.first(), Some(&Action::Echo(true)), "{a:?}");
    }

    /// The mark is `login` from before the first prompt until the session starts, `none` before
    /// the session's first action, and never `login` again from this dialogue (Review Focus 3).
    #[test]
    fn mark_only_while_dialogue() {
        let mut d = Dialogue::new(2);
        assert!(!d.holds_input());
        let a = d.step(Input::Start);
        let mark = a.iter().position(|x| *x == Action::Mark(Mark::Login));
        let prompt = a.iter().position(|x| matches!(x, Action::Write(_)));
        assert!(mark.is_some() && mark < prompt, "{a:?}");
        assert!(d.holds_input());
        // Refusals and interrupts keep it.
        d.step(Input::Line(b"test"));
        let check = type_password(&mut d, b"wrong");
        let mut all = d.step(Input::Verified {
            check,
            verdict: Verdict::Denied { known: true },
        });
        all.extend(d.step(Input::Waited));
        all.extend(d.step(Input::Interrupt));
        assert!(!all.iter().any(|x| matches!(x, Action::Mark(_))), "{all:?}");
        assert!(d.holds_input());
        // Accepted: `none` first, then the session.
        d.step(Input::Line(b"test"));
        let check = type_password(&mut d, PASSWORD);
        let a = d.step(Input::Verified {
            check,
            verdict: Verdict::Accepted {
                account: account(),
                sessions: 1,
            },
        });
        assert_eq!(a, vec![Action::Mark(Mark::None), Action::Start(account())]);
        assert!(!d.holds_input());
        assert!(d.done());
        // Nothing marks the screen again: a second start, lines, interrupts, answers and
        // delays are not the dialogue's any more (a fake prompt in the session gets no mark).
        let mut after = d.step(Input::Start);
        after.extend(d.step(Input::Line(b"test")));
        after.extend(d.step(Input::Interrupt));
        after.extend(d.step(Input::Waited));
        after.extend(d.step(Input::Verified {
            check,
            verdict: Verdict::Denied { known: true },
        }));
        assert_eq!(after, vec![]);
        assert!(!d.wants_line());
    }

    /// A user with five sessions is refused a sixth: `too many sessions`, the prompt again, no
    /// session; with four the fifth starts.
    #[test]
    fn sixth_session_refused() {
        let mut d = at_password();
        let check = type_password(&mut d, PASSWORD);
        let a = d.step(Input::Verified {
            check,
            verdict: Verdict::Accepted {
                account: account(),
                sessions: SESSIONS_MAX,
            },
        });
        assert_eq!(
            a,
            vec![
                Action::Log(Level::Warn, "too many sessions for test on 2".into()),
                Action::Write(TOO_MANY),
                Action::Write(LOGIN_PROMPT),
            ]
        );
        assert!(d.wants_line() && d.holds_input());
        d.step(Input::Line(b"test"));
        let check = type_password(&mut d, PASSWORD);
        let a = d.step(Input::Verified {
            check,
            verdict: Verdict::Accepted {
                account: account(),
                sessions: SESSIONS_MAX - 1,
            },
        });
        assert_eq!(a.last(), Some(&Action::Start(account())));
    }

    #[test]
    fn password_debug_shows_nothing() {
        let p = Password(Zeroizing::new(PASSWORD.to_vec()));
        assert_eq!(format!("{p:?}"), "Password(..)");
    }
}
