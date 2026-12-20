//! The first administrator's dialogue of one console (KuraFS 6M-3b-2; recovery spec, "First
//! boot"; invariant K-R7): a state machine with no system calls, run before the login dialogue
//! ([`crate::dialogue`]) while `accountd` is in its setup mode. The program feeds it what
//! happens ([`Input`]) and carries out what it answers ([`Action`]), in order.
//!
//! - **Start** (the dialogue's job is in front): the screen's mark goes to `login` and its user
//!   to nobody, as the login dialogue does (invariant D8: `logind` holds the input), and the
//!   setup state is asked ([`Action::Ask`], `SETUP_STATE` on `/admin/accounts/setup`).
//! - **The state**: `Established` hands the console to the login dialogue ([`Action::Login`]):
//!   nothing to set up. `Needed` logs `first administrator asked for on console N`, prints
//!   [`INTRO`] and asks for the account name. `Creating` (another console is making it) and
//!   no answer print why (once while it stays the same),
//!   wait [`DELAY_NS`] and ask again ([`WaitKind::Retry`]: a timer that fails does not end the
//!   wait, or an ask that fails at once would loop; a typed line or Ctrl+C asks again at once,
//!   and what was typed while waiting is dropped before the first question). `Established`
//!   after a wait for another console prints [`OTHER_CREATED`], after another wait
//!   [`EXISTS_NOW`].
//! - **Made elsewhere**: `Established` fed while the dialogue asks a question or waits (`logind`
//!   tells every console once another made the administrator) drops what was typed, turns echo
//!   back on, prints [`OTHER_CREATED`] and hands the console to the login dialogue.
//! - **The questions**, each checked as soon as it is typed, so a mistake costs no Argon2 run
//!   (`accountd` checks everything again): the name ([`NAME_PROMPT`];
//!   `Accounts::check_first_admin` with no full name: a valid account name that is not
//!   `root`'s, a group's or the recovery console's `rescue`), the full name
//!   ([`FULL_NAME_PROMPT`], may be empty; `check_first_admin` with it), the password twice with
//!   echo off ([`PASSWORD_PROMPT`], [`AGAIN_PROMPT`]; `new_password_ok`, and the two the same),
//!   then the confirmation ([`confirm`]: only `yes` creates). A refused answer says why and asks
//!   the same question again; two passwords that differ ask for the password again; any answer
//!   but `yes` creates nothing and starts again at the name.
//! - **Creating** ([`Action::Create`], `CREATE_FIRST_ADMIN`): [`CREATING`] is printed and the
//!   answer awaited (Argon2, the save, the mark: seconds). `Created`: the administrator's line,
//!   `first administrator created on console N` logged (no name: the log names no typed
//!   field), and the console goes to the login dialogue. `Exists` (made on another console
//!   first): [`OTHER_CREATED`], and the login dialogue. `Busy` (another console's is being
//!   made): [`OTHER_CREATING`], a wait, the state asked again. `Refused`: why, and the name
//!   again. No answer or another status (`accountd` gone, `IO`): logged with its status, never a
//!   typed field, [`NOT_CREATED_FAILED`], a wait, the state asked again: `accountd`'s restart
//!   says whether the record was saved (then `Established`) or not (`Needed`).
//! - **Ctrl+C** at any question clears the screen and starts again at the name (echo back on);
//!   while creating it changes nothing; while waiting it asks again.
//! - **Idle**: from the password prompt to the confirmation (the password is held), a wait of
//!   the console's password idle ([`crate::dialogue::PASSWORD_IDLE_NS`] unless told another);
//!   if it fires first, what was typed is dropped, echo comes back on, the screen is cleared,
//!   `first administrator setup idle on N` is logged and the name is asked again.
//!
//! Nothing typed is ever logged. The password is held only in buffers cleared when dropped and
//! is never shown by `Debug` (the name and full name are no secret: they end up in the public
//! `/etc/passwd`). Waits are
//! numbered from [`WAIT_BASE`], apart from the login dialogue's, so a timer this dialogue set
//! that fires after the console moved to the login dialogue is no wait of that dialogue's.

use sumi_accounts::{Accounts, Zeroizing, new_password_ok};
use sumi_proto::accounts::Setup as SetupMode;

use crate::dialogue::{CLEAR, DELAY_NS, Level, Mark, PASSWORD_IDLE_NS, Password, WaitKind};

/// What a fresh installation's console prints before the first question.
pub const INTRO: &str = "Sumi is newly installed. Create its first administrator.\n\
                         This account can approve system changes (group admin).\n";
/// The first question.
pub const NAME_PROMPT: &str = "Account name: ";
/// The second.
pub const FULL_NAME_PROMPT: &str = "Full name (may be empty): ";
/// The password (echo off).
pub const PASSWORD_PROMPT: &str = "Password: ";
/// The password again (echo off).
pub const AGAIN_PROMPT: &str = "Password again: ";
/// A name `Accounts::check_first_admin` refuses.
pub const BAD_NAME: &str = "That name cannot be used: up to 32 of a-z 0-9 - _, not starting \
                            with a digit or -, and not root, admin or rescue.\n";
/// A full name the record cannot hold.
pub const BAD_FULL_NAME: &str =
    "That full name cannot be used: at most 255 bytes, no colon, no control keys.\n";
/// A password `new_password_ok` refuses.
pub const BAD_PASSWORD: &str = "A password is 1 to 256 bytes.\n";
/// Two passwords that differ.
pub const MISMATCH: &str = "The passwords differ.\n";
/// An answer to the confirmation that is not `yes`.
pub const NOT_CREATED: &str = "Not created.\n";
/// Once `yes` is answered.
pub const CREATING: &str = "Creating the administrator...\n";
/// `EXISTS`: another console made it first.
pub const OTHER_CREATED: &str = "An administrator was created on another console. Log in.\n";
/// `Creating` or `BUSY`: another console is making it.
pub const OTHER_CREATING: &str = "An administrator is being created on another console.\n";
/// `accountd` refused the fields (its rule is the one checked here, so seldom).
pub const NOT_CREATED_REFUSED: &str = "The administrator was refused. Start again.\n";
/// No answer, or another status.
pub const NOT_CREATED_FAILED: &str = "The administrator could not be created.\n";
/// `Established` after a wait that was not for another console (this console's creation that
/// failed and was saved after all, or one made elsewhere meanwhile).
pub const EXISTS_NOW: &str = "An administrator exists now. Log in.\n";
/// The setup state could not be asked.
pub const WAITING: &str = "Waiting for the account service... Press Enter to try again.\n";
/// The first wait's number: far above the login dialogue's, which counts from 1.
pub const WAIT_BASE: u64 = 1 << 32;

/// The confirmation for the administrator `name` with the full name `full_name`.
pub fn confirm(name: &str, full_name: &str) -> String {
    if full_name.is_empty() {
        format!("Create administrator \"{name}\"? Type yes to create: ")
    } else {
        format!("Create administrator \"{name}\" ({full_name})? Type yes to create: ")
    }
}

/// What a `CREATE_FIRST_ADMIN` came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// `OK`: made, saved and marked; login is enabled.
    Created,
    /// `BUSY`: another console's is being made.
    Busy,
    /// `EXISTS`: the installation has its administrator.
    Exists,
    /// `INVALID`: `accountd` refused the fields.
    Refused,
    /// Anything else, or no answer: why (a status or the connection's end, never a field).
    Failed(String),
}

/// What happened, for [`Setup::step`].
#[derive(Debug)]
pub enum Input<'a> {
    /// The dialogue's job is in front: the dialogue begins.
    Start,
    /// The answer to [`Action::Ask`]: the setup state, or `None` if it could not be asked.
    State(Option<SetupMode>),
    /// A line typed (without its line break).
    Line(&'a [u8]),
    /// Ctrl+C.
    Interrupt,
    /// The [`Action::Wait`] numbered so is over.
    Waited(u64),
    /// The answer to the [`Action::Create`] numbered `check`.
    Answered { check: u64, outcome: Outcome },
}

/// What the program does, in order.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    /// Sets the screen's mark.
    Mark(Mark),
    /// Clears the screen's user.
    NoUser,
    /// Turns the job's echo on or off.
    Echo(bool),
    /// Prints this on the terminal.
    Write(String),
    /// Comes back as [`Input::Waited`] with `id` after `ns` nanoseconds (one timer: a new wait
    /// replaces the one before).
    Wait { id: u64, ns: u64, kind: WaitKind },
    /// Drops what was typed and not read yet.
    Flush,
    /// Logs this line (never a typed field).
    Log(Level, String),
    /// Asks `accountd` the setup state (`SETUP_STATE`); answered as [`Input::State`].
    Ask,
    /// Asks `accountd` to make the administrator (`CREATE_FIRST_ADMIN`); answered as
    /// [`Input::Answered`] with `check`.
    Create {
        check: u64,
        name: Zeroizing<String>,
        full_name: Zeroizing<String>,
        password: Password,
    },
    /// The setup is over (or was never wanted): the console goes to the login dialogue.
    Login,
}

/// The fields typed so far (cleared when dropped).
#[derive(Debug)]
struct Fields {
    name: Zeroizing<String>,
    full_name: Zeroizing<String>,
}

/// Where the dialogue is.
#[derive(Debug)]
enum State {
    /// Not begun.
    Idle,
    /// The state is being asked; `paused`: after a wait (what was typed meanwhile is dropped
    /// before the first question).
    Asking { paused: bool },
    /// Waiting before asking again: until the wait is over, a line is typed or Ctrl+C. A
    /// failed timer does not end it ([`WaitKind::Retry`]).
    Pause { wait: u64 },
    /// Asking for the name.
    Name,
    /// Asking for the full name.
    FullName { name: Zeroizing<String> },
    /// Asking for the password.
    Password { fields: Fields, wait: u64 },
    /// Asking for it again.
    Again {
        fields: Fields,
        password: Password,
        wait: u64,
    },
    /// Asking for `yes`.
    Confirm {
        fields: Fields,
        password: Password,
        wait: u64,
    },
    /// The administrator is being made (check number `check`).
    Creating { name: Zeroizing<String>, check: u64 },
    /// Handed to the login dialogue.
    Done,
}

/// The first administrator's dialogue of console `console` (see the module docs).
#[derive(Debug)]
pub struct Setup {
    console: u8,
    state: State,
    checks: u64,
    waits: u64,
    idle_ns: u64,
    /// The wait's reason last printed since the last question.
    told: Option<&'static str>,
    /// Whether a wait since the last question was for another console's administrator.
    other: bool,
}

/// `line` without a final line break.
fn chomp(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// `line` as text, if it is UTF-8 (cleared when dropped).
fn text(line: &[u8]) -> Option<Zeroizing<String>> {
    std::str::from_utf8(chomp(line))
        .ok()
        .map(|s| Zeroizing::new(s.to_string()))
}

fn write(s: &str) -> Action {
    Action::Write(s.to_string())
}

impl Setup {
    pub fn new(console: u8) -> Setup {
        Setup {
            console,
            state: State::Idle,
            checks: 0,
            waits: WAIT_BASE,
            idle_ns: PASSWORD_IDLE_NS,
            told: None,
            other: false,
        }
    }

    /// The same dialogue with another idle wait (`password_idle`).
    pub fn with_password_idle(mut self, ns: u64) -> Setup {
        self.idle_ns = ns;
        self
    }

    fn next_wait(&mut self) -> u64 {
        self.waits += 1;
        self.waits
    }

    /// An idle wait: its number and its action.
    fn idle(&mut self) -> (u64, Action) {
        let id = self.next_wait();
        let wait = Action::Wait {
            id,
            ns: self.idle_ns,
            kind: WaitKind::Idle,
        };
        (id, wait)
    }

    /// Whether the dialogue reads a line now.
    pub fn wants_line(&self) -> bool {
        matches!(
            self.state,
            State::Name
                | State::FullName { .. }
                | State::Password { .. }
                | State::Again { .. }
                | State::Confirm { .. }
                | State::Pause { .. }
        )
    }

    /// Whether the dialogue holds the input (begun, not handed on): the screen is marked
    /// `login` then.
    pub fn holds_input(&self) -> bool {
        !matches!(self.state, State::Idle | State::Done)
    }

    /// Whether the console went to the login dialogue.
    pub fn done(&self) -> bool {
        matches!(self.state, State::Done)
    }

    /// The intro and the first question, the screen cleared first if `clear`.
    fn begin_again(&mut self, clear: bool) -> Vec<Action> {
        self.told = None;
        self.other = false;
        let mut actions = Vec::new();
        if clear {
            actions.push(write(CLEAR));
        }
        actions.push(write(INTRO));
        actions.push(write(NAME_PROMPT));
        actions
    }

    /// Waits [`DELAY_NS`] before asking again, printing `why` unless it was the last reason
    /// printed since the last question.
    fn pause(&mut self, why: &'static str) -> (State, Vec<Action>) {
        self.other |= why == OTHER_CREATING;
        let mut actions = Vec::new();
        if self.told != Some(why) {
            self.told = Some(why);
            actions.push(write(why));
        }
        let id = self.next_wait();
        actions.push(Action::Wait {
            id,
            ns: DELAY_NS,
            kind: WaitKind::Retry,
        });
        (State::Pause { wait: id }, actions)
    }

    /// Takes `input`; the actions to carry out, in order.
    pub fn step(&mut self, input: Input<'_>) -> Vec<Action> {
        let n = self.console;
        let state = std::mem::replace(&mut self.state, State::Idle);
        let (next, actions) = match (state, input) {
            (State::Idle, Input::Start) => (
                State::Asking { paused: false },
                vec![Action::Mark(Mark::Login), Action::NoUser, Action::Ask],
            ),
            (State::Asking { paused }, Input::State(answer)) => match answer {
                Some(SetupMode::Established) => {
                    let mut actions = Vec::new();
                    if self.other {
                        actions.push(write(OTHER_CREATED));
                    } else if paused {
                        actions.push(write(EXISTS_NOW));
                    }
                    actions.push(Action::Login);
                    (State::Done, actions)
                }
                Some(SetupMode::Needed) => {
                    // What was typed while waiting is no answer to the first question.
                    let mut actions = if paused {
                        vec![Action::Flush]
                    } else {
                        Vec::new()
                    };
                    // A line of the normal image's log (no typed field): the boots wait for it.
                    actions.push(Action::Log(
                        Level::Info,
                        format!("first administrator asked for on console {n}"),
                    ));
                    actions.extend(self.begin_again(false));
                    (State::Name, actions)
                }
                Some(SetupMode::Creating) => self.pause(OTHER_CREATING),
                None => self.pause(WAITING),
            },
            (State::Pause { wait }, Input::Waited(id)) if id == wait => {
                (State::Asking { paused: true }, vec![Action::Ask])
            }
            // A line or Ctrl+C while waiting asks again now (with no timer, the only way on).
            (State::Pause { .. }, Input::Line(_) | Input::Interrupt) => (
                State::Asking { paused: true },
                vec![Action::Flush, Action::Ask],
            ),
            // Another console made the administrator while this one was asking or waiting:
            // what was typed is dropped, echo is back on, and the login dialogue follows.
            (State::Pause { .. }, Input::State(Some(SetupMode::Established))) => {
                let said = if self.other {
                    OTHER_CREATED
                } else {
                    EXISTS_NOW
                };
                (State::Done, vec![Action::Flush, write(said), Action::Login])
            }
            (
                State::Name
                | State::FullName { .. }
                | State::Password { .. }
                | State::Again { .. }
                | State::Confirm { .. },
                Input::State(Some(SetupMode::Established)),
            ) => (
                State::Done,
                vec![
                    Action::Flush,
                    Action::Echo(true),
                    write("\n"),
                    write(OTHER_CREATED),
                    Action::Login,
                ],
            ),
            (State::Name, Input::Line(line)) => match text(line) {
                Some(name) if name.is_empty() => (State::Name, vec![write(NAME_PROMPT)]),
                Some(name) if Accounts::check_first_admin(&name, "").is_ok() => {
                    (State::FullName { name }, vec![write(FULL_NAME_PROMPT)])
                }
                _ => (State::Name, vec![write(BAD_NAME), write(NAME_PROMPT)]),
            },
            (State::FullName { name }, Input::Line(line)) => match text(line) {
                Some(full_name) if Accounts::check_first_admin(&name, &full_name).is_ok() => {
                    let (wait, idle) = self.idle();
                    (
                        State::Password {
                            fields: Fields { name, full_name },
                            wait,
                        },
                        vec![Action::Echo(false), write(PASSWORD_PROMPT), idle],
                    )
                }
                _ => (
                    State::FullName { name },
                    vec![write(BAD_FULL_NAME), write(FULL_NAME_PROMPT)],
                ),
            },
            (State::Password { fields, .. }, Input::Line(line)) => {
                let password = Password(Zeroizing::new(chomp(line).to_vec()));
                let (wait, idle) = self.idle();
                if new_password_ok(&password.0) {
                    (
                        State::Again {
                            fields,
                            password,
                            wait,
                        },
                        // Nothing echoed the line's end.
                        vec![write("\n"), write(AGAIN_PROMPT), idle],
                    )
                } else {
                    (
                        State::Password { fields, wait },
                        vec![
                            write("\n"),
                            write(BAD_PASSWORD),
                            write(PASSWORD_PROMPT),
                            idle,
                        ],
                    )
                }
            }
            (
                State::Again {
                    fields, password, ..
                },
                Input::Line(line),
            ) => {
                let (wait, idle) = self.idle();
                if chomp(line) == password.0.as_slice() {
                    let question = confirm(&fields.name, &fields.full_name);
                    (
                        State::Confirm {
                            fields,
                            password,
                            wait,
                        },
                        vec![
                            write("\n"),
                            Action::Echo(true),
                            Action::Write(question),
                            idle,
                        ],
                    )
                } else {
                    (
                        State::Password { fields, wait },
                        vec![write("\n"), write(MISMATCH), write(PASSWORD_PROMPT), idle],
                    )
                }
            }
            (
                State::Confirm {
                    fields, password, ..
                },
                Input::Line(line),
            ) => {
                if chomp(line) == b"yes" {
                    self.checks += 1;
                    let check = self.checks;
                    (
                        State::Creating {
                            name: fields.name.clone(),
                            check,
                        },
                        vec![
                            write(CREATING),
                            Action::Create {
                                check,
                                name: fields.name,
                                full_name: fields.full_name,
                                password,
                            },
                        ],
                    )
                } else {
                    let mut actions = vec![write(NOT_CREATED)];
                    actions.extend(self.begin_again(false));
                    (State::Name, actions)
                }
            }
            (State::Creating { name, check }, Input::Answered { check: c, outcome })
                if c == check =>
            {
                match outcome {
                    Outcome::Created => (
                        State::Done,
                        vec![
                            Action::Write(format!(
                                "Administrator {} created. Log in with it now.\n",
                                name.as_str()
                            )),
                            Action::Log(
                                Level::Info,
                                format!("first administrator created on console {n}"),
                            ),
                            Action::Login,
                        ],
                    ),
                    Outcome::Exists => (State::Done, vec![write(OTHER_CREATED), Action::Login]),
                    Outcome::Busy => {
                        self.told = None;
                        self.pause(OTHER_CREATING)
                    }
                    Outcome::Refused => {
                        let mut actions = vec![write(NOT_CREATED_REFUSED)];
                        actions.extend(self.begin_again(false));
                        (State::Name, actions)
                    }
                    Outcome::Failed(why) => {
                        self.told = None;
                        let (next, mut actions) = self.pause(NOT_CREATED_FAILED);
                        actions.insert(
                            0,
                            Action::Log(
                                Level::Warn,
                                format!("cannot create the first administrator on {n}: {why}"),
                            ),
                        );
                        (next, actions)
                    }
                }
            }
            // Ctrl+C at a question: from the start, echo back on where it was off.
            (State::Name | State::FullName { .. } | State::Confirm { .. }, Input::Interrupt) => {
                (State::Name, self.begin_again(true))
            }
            (State::Password { .. } | State::Again { .. }, Input::Interrupt) => {
                let mut actions = vec![Action::Echo(true)];
                actions.extend(self.begin_again(true));
                (State::Name, actions)
            }
            // Idle while the password is held: dropped, the screen cleared, from the start.
            (
                State::Password { wait, .. }
                | State::Again { wait, .. }
                | State::Confirm { wait, .. },
                Input::Waited(id),
            ) if id == wait => {
                let mut actions = vec![
                    Action::Flush,
                    Action::Log(
                        Level::Warn,
                        format!("first administrator setup idle on {n}"),
                    ),
                    Action::Echo(true),
                ];
                actions.extend(self.begin_again(true));
                (State::Name, actions)
            }
            // Anything else changes nothing: a line while asking, waiting or creating, an old
            // answer or wait, and everything before the start and after the hand-over.
            (state, _) => (state, Vec::new()),
        };
        self.state = next;
        actions
    }
}

#[cfg(test)]
mod tests;
