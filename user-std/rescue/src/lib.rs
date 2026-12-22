//! Recovery menu for the local console handed over by `rescued` (K-R5).
//!
//! Enter chooses the focused action. Escape returns to the menu and
//! discards the result. Unavailable actions keep their safety reasons.
//!
//! - The public pool state and read-only damage check run on workers.
//!   Escape cancels a running scan. The server reports only progress
//!   and whether a completed scan found damage.
//! - Inspect, the list of earlier states and each selected preview
//!   require separate authentication. The foreground thread owns input
//!   for one request. No prior result can authorize a later one.
//! - Export keeps the foreground for its two decisions, any owner
//!   prompts and cancellation. The storage service owns the worker.
//!   The only permitted writes are on the confirmed second disk.
//! - On the control console the service can review a trial decision, a
//!   preserving reinstall or a rewind. Apply needs a fresh password.
//!   The menu retires the old view even on loss of the final answer.
//! - An unmounted local menu may ask for a blank installation. Its
//!   dedicated connection never grants access to the primary disk.
//! - Browse and the shell show the console's read limits before asking
//!   `rescued` to start the shell. Local rescan, restart and shutdown
//!   require a separate control route and explicit confirmation.

#![cfg_attr(target_os = "sumi", feature(sumi_ext))]

use sumi_proto::kura::rescue::{RewindView, RootRef};
use sumi_rescue::{
    Access, Action, Cause, Effect, Install, Key, MENU_EXIT_SHELL, Menu, NOT_IN_THIS_VERSION,
};

pub mod blank;
pub mod change;
mod dialogue;
pub mod export;
pub mod link;
pub mod proof;

/// The cause and access of the arguments after the program's own name, or why they do not
/// name one each.
pub fn parse<'a>(mut args: impl Iterator<Item = &'a str>) -> Result<(Cause, Access), String> {
    let (Some(cause), Some(access), None) = (args.next(), args.next(), args.next()) else {
        return Err("usage: rescue <cause> <access>".into());
    };
    let cause = Cause::from_name(cause).ok_or_else(|| format!("no cause {cause:?}"))?;
    let access = Access::from_name(access).ok_or_else(|| format!("no access {access:?}"))?;
    Ok((cause, access))
}

/// Recovery never provisions an administrator. A missing account record
/// cannot establish that this is a fresh installation.
pub fn install() -> Install {
    Install::Established
}

/// The exit status without a terminal: the shell when the menu allows it, else 0.
pub fn exit_status(cause: Cause, access: Access) -> u8 {
    let menu = Menu::new(cause, access, install());
    if menu.item(Action::Shell).enabled() {
        MENU_EXIT_SHELL
    } else {
        0
    }
}

/// The keys of a terminal's bytes: arrows (`ESC [ A`, `ESC O A`, …), Enter (CR or LF), and
/// Escape: a lone one once [`Decoder::timeout`] says no more bytes came, or one followed by a
/// byte that starts no sequence (another Escape, Enter), which then counts on its own.
/// Everything else is ignored.
#[derive(Debug, Default)]
pub struct Decoder(Vec<u8>);

impl Decoder {
    /// The keys `byte` completes, in order (at most two: an Escape and the key after it).
    pub fn byte(&mut self, byte: u8) -> Vec<Key> {
        let mut keys = Vec::new();
        self.feed(byte, &mut keys);
        keys
    }

    fn feed(&mut self, byte: u8, keys: &mut Vec<Key>) {
        match self.0.as_slice() {
            [] => match byte {
                27 => self.0.push(27),
                b'\r' | b'\n' => keys.push(Key::Enter),
                _ => {}
            },
            // A lone Escape: the key itself, and this byte afresh.
            [27] if byte != b'[' && byte != b'O' => {
                self.0.clear();
                keys.push(Key::Escape);
                self.feed(byte, keys);
            }
            // An Escape cuts a sequence and starts its own.
            _ if byte == 27 => {
                self.0.clear();
                self.0.push(27);
            }
            _ => {
                self.0.push(byte);
                let key = match self.0.as_slice() {
                    [27, b'[' | b'O'] => return,
                    [27, b'[' | b'O', b'A'] => Some(Key::Up),
                    [27, b'[' | b'O', b'B'] => Some(Key::Down),
                    // The parameters of a longer sequence: wait for its final byte.
                    [27, b'[', .., last] if self.0.len() < 16 && !(0x40..=0x7e).contains(last) => {
                        return;
                    }
                    _ => None,
                };
                self.0.clear();
                keys.extend(key);
            }
        }
    }

    /// Whether a sequence is half read: wait briefly for its next byte, then
    /// [`Decoder::timeout`].
    pub fn pending(&self) -> bool {
        !self.0.is_empty()
    }

    /// No byte came: a lone Escape is the Escape key; a cut sequence is nothing.
    pub fn timeout(&mut self) -> Option<Key> {
        let lone = self.0 == [27];
        self.0.clear();
        lone.then_some(Key::Escape)
    }
}

/// Public work can run in the background without reading the terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    Status,
    Check,
}

/// One foreground request with its own password prompt. Keeping these
/// out of [`Work`] prevents a worker from competing for terminal input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protected {
    Inspect,
    /// List earlier states (`None`) or preview exactly the selected one.
    Rewind(Option<RootRef>),
}

/// What the program must do after a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    None,
    /// Start `Work` on a worker; its updates carry this id.
    Start(u64, Work),
    /// Run synchronously before resuming the key loop.
    Prompt(u64, Protected),
    /// Request the foreground export dialogue. Entering it authorizes
    /// neither disk admission nor a copy.
    Export(u64),
    /// Run the install review in the foreground on the inherited endpoint.
    InstallBlank(u64),
    /// Authenticated review on its own connection. Keep that connection
    /// through a second proof only if the operator chooses to proceed.
    Review(u64, change::Selection),
    /// Stop the running worker (set its cancel flag); its updates are dropped.
    Cancel,
    /// End the menu with this status ([`MENU_EXIT_SHELL`]: start the shell).
    Exit(u8),
}

/// An answer for the job of its id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Update {
    /// The header's pool line.
    Pool(String),
    /// A running check's progress.
    Progress(String),
    /// The job's final lines.
    Done(Vec<String>),
    /// A source action went to storage. The original mount cannot be
    /// used again, even if the answer was lost.
    Retired(Vec<String>),
    /// The rewind list or a preview.
    Rewind(Result<RewindView, String>),
}

/// The retained states and their previews are strictly read-only.
pub const PREVIEW_ONLY: &str = "This is a preview only. Nothing is changed.";
/// The operator must leave the preview and make a separate selection.
pub const EXPORT_FIRST: &str = "Before any rewind, copy what you need to another disk. \
     Return to the menu and choose Recover files to another disk.";

#[derive(Clone, Debug, PartialEq, Eq)]
enum Screen {
    Menu,
    /// Cancel is selected on every entry, including after a cancelled
    /// request for the same action. Enter alone can never accept it.
    Local {
        action: Action,
        accept: bool,
    },
    /// What the console can read, before the shell.
    Notice(Action),
    /// A job's text: running until its final lines come.
    Page {
        title: &'static str,
        lines: Vec<String>,
        running: bool,
        top: usize,
    },
    /// Before dispatch discard the list. A reason here means the
    /// selected preview may never lead to a source action.
    Roots {
        why: Option<&'static str>,
        view: Option<Result<RewindView, String>>,
        focus: usize,
    },
    /// Drop the list as soon as the operator requests a preview. Both
    /// success and denial return to the menu without asking again.
    Preview {
        why: &'static str,
        text: Option<String>,
        top: usize,
    },
}

/// The menu program's state: the model's menu, the screen and the jobs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    menu: Menu,
    no_view: bool,
    screen: Screen,
    /// The header's pool line, once asked; `None` while asking or when nothing is read.
    pool: Option<String>,
    /// Why Enter ran nothing on an item with no route in this version.
    note: Option<&'static str>,
    /// The id of the job whose updates the screen takes (0: none; the status job has 1).
    job: u64,
    /// The last id given out.
    last: u64,
}

const STATUS_JOB: u64 = 1;

/// The narrowest console the menu draws on; a narrower one is asked to widen.
pub const MIN_COLS: usize = 20;
/// What a console narrower than [`MIN_COLS`] shows.
pub const TOO_NARROW: &str = "Widen the console to 20 columns.";

impl App {
    pub fn new(cause: Cause, access: Access) -> App {
        Self::console(cause, access, false, false)
    }

    /// The console reports whether it has the private route to init and
    /// whether a readable admission lost all tree mounts. Neither flag
    /// contributes any authority to a storage request.
    pub fn console(cause: Cause, access: Access, control: bool, no_view: bool) -> App {
        let no_view = no_view && access.no_read().is_none() && !cause.stops();
        let access = if no_view { Access::Unknown } else { access };
        let menu = Menu::new(cause, access, install());
        App {
            menu: if control { menu.with_control() } else { menu },
            no_view,
            screen: Screen::Menu,
            pool: None,
            note: None,
            job: 0,
            last: STATUS_JOB,
        }
    }

    /// The menu (the model's).
    pub fn menu(&self) -> &Menu {
        &self.menu
    }

    /// Whether the pool may be read: only then is there a pool to ask.
    pub fn reads(&self) -> bool {
        self.menu.access().no_read().is_none()
    }

    /// Do not accept blind confirmation when the display has gone away,
    /// or when a resize would hide the action or its consequences. The
    /// shortest supported confirmation fits at 24 columns by 12 rows.
    pub fn can_choose(&self, size: Option<(usize, usize)>) -> bool {
        !matches!(self.screen, Screen::Local { .. }) || matches!(size, Some((24.., 12..)))
    }

    /// The first job: the header's pool line, when the pool may be read.
    pub fn start(&self) -> Job {
        if self.reads() {
            Job::Start(STATUS_JOB, Work::Status)
        } else {
            Job::None
        }
    }

    fn begin(&mut self) -> u64 {
        self.last += 1;
        self.job = self.last;
        self.job
    }

    /// Apply one key.
    pub fn key(&mut self, key: Key) -> Job {
        match std::mem::replace(&mut self.screen, Screen::Menu) {
            Screen::Menu => self.menu_key(key),
            Screen::Local { action, accept } => match key {
                Key::Escape => Job::None,
                Key::Enter if accept => match action {
                    Action::Rescan => Job::Exit(sumi_rescue::MENU_EXIT_RESCAN),
                    Action::Restart => Job::Exit(sumi_rescue::MENU_EXIT_RESTART),
                    Action::ShutDown => Job::Exit(sumi_rescue::MENU_EXIT_SHUTDOWN),
                    _ => Job::None,
                },
                Key::Enter => Job::None,
                Key::Up | Key::Down => {
                    self.screen = Screen::Local {
                        action,
                        accept: !accept,
                    };
                    Job::None
                }
            },
            Screen::Notice(action) => match key {
                Key::Enter => Job::Exit(MENU_EXIT_SHELL),
                Key::Escape => Job::None,
                _ => {
                    self.screen = Screen::Notice(action);
                    Job::None
                }
            },
            Screen::Page {
                title,
                lines,
                running,
                top,
            } => match key {
                Key::Escape if running => {
                    self.job = 0;
                    Job::Cancel
                }
                Key::Escape | Key::Enter if !running => Job::None,
                _ => {
                    let top = scroll(top, key, lines.len());
                    self.screen = Screen::Page {
                        title,
                        lines,
                        running,
                        top,
                    };
                    Job::None
                }
            },
            Screen::Roots { why, view, focus } => self.roots_key(key, why, view, focus),
            Screen::Preview { why, text, top } => {
                if key == Key::Escape {
                    self.job = 0;
                } else {
                    let n = text.as_deref().map_or(0, |t| t.lines().count());
                    self.screen = Screen::Preview {
                        why,
                        text,
                        top: scroll(top, key, n),
                    };
                }
                Job::None
            }
        }
    }

    fn roots_key(
        &mut self,
        key: Key,
        why: Option<&'static str>,
        view: Option<Result<RewindView, String>>,
        focus: usize,
    ) -> Job {
        if key == Key::Escape {
            self.job = 0;
            return Job::None;
        }
        let Some(Ok(roots)) = view else {
            self.screen = Screen::Roots { why, view, focus };
            return Job::None;
        };
        let n = roots.roots.len();
        let focus = match key {
            Key::Enter if roots.roots.get(focus).is_some_and(|r| r.1) => {
                let root = roots.roots[focus].0;
                let Some(why) = why else {
                    return Job::Review(
                        self.page(Action::Rewind.label()),
                        change::Selection::Rewind(root),
                    );
                };
                self.screen = Screen::Preview {
                    why,
                    text: None,
                    top: 0,
                };
                return Job::Prompt(self.begin(), Protected::Rewind(Some(root)));
            }
            Key::Up if n > 0 => (focus + n - 1) % n,
            Key::Down if n > 0 => (focus + 1) % n,
            _ => focus,
        };
        self.screen = Screen::Roots {
            why,
            view: Some(Ok(roots)),
            focus,
        };
        Job::None
    }

    fn menu_key(&mut self, key: Key) -> Job {
        self.note = None;
        match self.menu.key(key) {
            // A disabled item's reason shows while it has the focus.
            Effect::Moved | Effect::Stay | Effect::Disabled(_) => Job::None,
            Effect::Run(action @ (Action::Shell | Action::Browse)) => {
                self.screen = Screen::Notice(action);
                Job::None
            }
            Effect::Run(action @ (Action::Rescan | Action::Restart | Action::ShutDown)) => {
                self.screen = Screen::Local {
                    action,
                    accept: false,
                };
                Job::None
            }
            Effect::Run(Action::Inspect) => {
                Job::Prompt(self.page("Inspect the pool's health"), Protected::Inspect)
            }
            Effect::Run(Action::Check) => {
                Job::Start(self.page("Check for damage (read-only)"), Work::Check)
            }
            Effect::Confirm(Action::Export) => Job::Export(self.page(Action::Export.label())),
            Effect::Confirm(Action::InstallBlank) => {
                Job::InstallBlank(self.page(Action::InstallBlank.label()))
            }
            Effect::Confirm(Action::Trial) => {
                Job::Review(self.page(Action::Trial.label()), change::Selection::Trial)
            }
            Effect::Confirm(Action::Reinstall) => Job::Review(
                self.page(Action::Reinstall.label()),
                change::Selection::Reinstall,
            ),
            Effect::Confirm(Action::Rewind) => self.roots(None),
            Effect::Preview(why) => self.roots(Some(why)),
            // Nothing else is built: an action the model enables without a route here, or one
            // that asks to confirm a write, runs nothing.
            Effect::Run(_) | Effect::Confirm(_) => {
                self.note = Some(NOT_IN_THIS_VERSION);
                Job::None
            }
        }
    }

    fn roots(&mut self, why: Option<&'static str>) -> Job {
        self.screen = Screen::Roots {
            why,
            view: None,
            focus: 0,
        };
        Job::Prompt(self.begin(), Protected::Rewind(None))
    }

    fn page(&mut self, title: &'static str) -> u64 {
        self.screen = Screen::Page {
            title,
            lines: vec!["Working…".into()],
            running: true,
            top: 0,
        };
        self.begin()
    }

    /// Retire the id on a final answer. In particular, a late result
    /// cannot revive a closed report or replace a denial.
    pub fn update(&mut self, id: u64, update: Update) {
        if let Update::Pool(line) = update {
            if id == STATUS_JOB && self.reads() && self.pool.is_none() {
                self.pool = Some(line);
            }
            return;
        }
        if id == 0 || id != self.job {
            return;
        }
        match (&mut self.screen, update) {
            (Screen::Page { lines, .. }, Update::Progress(text)) => {
                *lines = vec![text];
                return;
            }
            (Screen::Page { lines, running, .. }, Update::Retired(done)) => {
                self.menu.retire();
                self.pool = None;
                *lines = done;
                *running = false;
            }
            (Screen::Page { lines, running, .. }, Update::Done(done)) => {
                *lines = done;
                *running = false;
            }
            (Screen::Roots { view, focus, .. }, Update::Rewind(got)) => {
                // Start on the first state that previews.
                if let Ok(v) = &got {
                    *focus = v.roots.iter().position(|r| r.1).unwrap_or(0);
                }
                *view = Some(got);
            }
            (Screen::Preview { text, .. }, Update::Rewind(got)) => {
                *text = Some(match got {
                    Ok(v) => v.text,
                    Err(why) => why,
                });
            }
            _ => return,
        }
        self.job = 0;
    }

    /// The screen as lines of at most `cols` characters, at most `rows` of them.
    pub fn render(&self, cols: usize, rows: usize) -> Vec<String> {
        if cols < MIN_COLS {
            let mut out = wrap(TOO_NARROW, cols.max(1));
            out.truncate(rows.max(1));
            return out;
        }
        let mut head = vec!["Sumi recovery".to_string()];
        // The preflight report describes the old disk. In particular
        // a verified install has just published a partition table.
        if self.menu.item(Action::Shell).enabled() {
            head.extend(wrap(self.menu.cause().explain(), cols));
        }
        if !self.menu.item(Action::Shell).enabled() {
            head.extend(wrap(
                "Session closed. Look for disks again or restart.",
                cols,
            ));
        } else if self.no_view {
            head.extend(wrap(
                "No pool view opened. Look for disks again to retry.",
                cols,
            ));
        } else {
            head.extend(wrap(self.menu.access().explain(), cols));
        }
        if self.reads() {
            head.extend(wrap(self.pool.as_deref().unwrap_or("Pool: asking…"), cols));
        }
        head.push(String::new());
        let (body, focus, foot) = self.body(cols);
        let body: Vec<String> = body.iter().map(|l| cut(l, cols)).collect();
        let mut foot: Vec<String> = foot.iter().flat_map(|l| wrap(l, cols)).collect();
        // A confirmation must keep both choices and all consequences
        // visible, even when a long cause or pool report fills the header.
        let rows = rows.max(1);
        let keep = if matches!(self.screen, Screen::Local { .. }) {
            // A partial explanation can invert the meaning of the
            // confirmation. Retain the title alone on a small screen.
            if head.len() + foot.len() + body.len() > rows {
                head.truncate(1);
            }
            body.len()
        } else {
            1
        };
        while head.len() + foot.len() + keep > rows && !head.is_empty() {
            head.pop();
        }
        while head.len() + foot.len() + keep > rows && !foot.is_empty() {
            foot.remove(0);
        }
        let room = rows - head.len() - foot.len();
        // Scroll to reveal the focused row including any refusal text.
        // On very small consoles preserve its selection marker first.
        let top = focus.end.saturating_sub(room).min(focus.start);
        let mut out = head;
        out.extend(body.into_iter().skip(top).take(room));
        out.extend(foot);
        out
    }

    /// The body lines, the range to keep in view, and footer lines.
    fn body(&self, cols: usize) -> (Vec<String>, std::ops::Range<usize>, Vec<String>) {
        let mut body = Vec::new();
        let mut foot = Vec::new();
        let mut focus = 0..0;
        match &self.screen {
            Screen::Menu => {
                let mut group = None;
                for (i, item) in self.menu.items().iter().enumerate() {
                    let g = item.action.group();
                    let label = if group == Some(g) { "" } else { g.label() };
                    group = Some(g);
                    let mark = if i == self.menu.focus() { '>' } else { ' ' };
                    // A read-only pool still allows a protected preview.
                    let off = if item.enabled() {
                        ""
                    } else if item.action == Action::Rewind && self.reads() {
                        " (preview only)"
                    } else {
                        " (unavailable)"
                    };
                    body.push(cut(
                        &format!("{label:<9} {mark} {}{off}", item.action.label()),
                        cols,
                    ));
                }
                focus = self.menu.focus()..self.menu.focus() + 1;
                foot.push(String::new());
                if let Some(why) = self.menu.focused().reason.or(self.note) {
                    if self.menu.focused().action == Action::Rewind && self.reads() {
                        foot.extend(wrap(&format!("Rewind is disabled. {why}"), cols));
                    } else {
                        foot.extend(wrap(&format!("Unavailable: {why}"), cols));
                    }
                }
                match self.menu.focused().action {
                    Action::Inspect if self.reads() => {
                        foot.push("Details require an administrator password.".into());
                    }
                    Action::Export if self.reads() => {
                        foot.push(
                            "Copy public files or use your own password for private files.".into(),
                        );
                    }
                    Action::Check if self.reads() => {
                        foot.push(
                            "No password needed. The scan reports damage without repairing it."
                                .into(),
                        );
                    }
                    Action::InstallBlank if self.menu.focused().enabled() => {
                        foot.push(
                            "Check the whole disk before deciding whether to install.".into(),
                        );
                    }
                    Action::Reinstall if self.menu.focused().enabled() => {
                        foot.push("Review a reinstall that keeps accounts and files.".into());
                    }
                    Action::Trial if self.menu.focused().enabled() => {
                        foot.push("Review a trial decision with an administrator password.".into());
                    }
                    Action::Rewind if self.reads() => {
                        foot.push(
                            "Enter lists earlier states with an administrator password.".into(),
                        );
                    }
                    _ => {}
                }
                foot.push("Up and Down move, Enter chooses.".into());
            }
            Screen::Local { action, accept } => {
                let effect = match action {
                    Action::Rescan => "End this session, clear /tmp and reopen disks read-only?",
                    Action::Restart => "End recovery and restart Sumi?",
                    _ => "End recovery and shut down this computer?",
                };
                body.extend(wrap(effect, cols));
                let choice = body.len() + usize::from(*accept);
                focus = choice..choice + 1;
                body.push(if *accept { "  Cancel" } else { "> Cancel" }.into());
                body.push(format!(
                    "{} {}",
                    if *accept { '>' } else { ' ' },
                    action.label()
                ));
                foot.push("Up and Down move, Enter chooses. Escape cancels.".into());
            }
            Screen::Notice(action) => {
                body.push(action.label().into());
                if let Some(notice) = action.notice() {
                    body.extend(wrap(notice, cols));
                }
                if *action == Action::Browse {
                    body.extend(wrap(
                        "Files are browsed with the recovery shell: the pool is below /pool, \
                         for example ls /pool/etc.",
                        cols,
                    ));
                }
                foot.push("Enter starts the recovery shell. Escape goes back.".into());
            }
            Screen::Page {
                title,
                lines,
                running,
                top,
            } => {
                body.push((*title).into());
                for line in lines.iter().skip(*top) {
                    body.extend(wrap(line, cols));
                }
                foot.push(
                    if *running {
                        "Working. Escape stops it and goes back."
                    } else {
                        "Enter or Escape goes back. Up and Down scroll."
                    }
                    .into(),
                );
            }
            Screen::Roots {
                why,
                view,
                focus: f,
            } => {
                body.push("Rewind the pool: earlier states".into());
                match view {
                    None => body.push("Asking…".into()),
                    Some(Err(e)) => body.extend(wrap(e, cols)),
                    Some(Ok(v)) => {
                        let (rows, other) = root_lines(v);
                        for line in other {
                            body.extend(wrap(line, cols));
                        }
                        for (i, line) in rows.iter().enumerate() {
                            if i == *f {
                                // A refusal usually follows the time and
                                // digest. Keep it visible on focus even
                                // when it is past the terminal margin.
                                let start = body.len();
                                body.extend(wrap(&format!(">{}", &line[1..]), cols));
                                focus = start..body.len();
                            } else {
                                body.push(cut(line, cols));
                            }
                        }
                    }
                }
                foot.push(String::new());
                if let Some(why) = why {
                    foot.extend(wrap(&format!("The rewind itself: {why}"), cols));
                    foot.extend(wrap(PREVIEW_ONLY, cols));
                } else {
                    foot.push("You can copy current files before any rewind.".into());
                }
                if matches!(view, Some(Ok(v)) if v.roots.iter().any(|r| r.1)) {
                    foot.push(
                        "Enter previews an eligible state with an administrator password.".into(),
                    );
                }
                foot.push("Escape goes back to the menu.".into());
            }
            Screen::Preview { why, text, top } => {
                match text {
                    None => body.push("Asking…".into()),
                    Some(t) => {
                        for line in t.lines().skip(*top) {
                            body.extend(wrap(line, cols));
                        }
                    }
                }
                foot.push(String::new());
                foot.extend(wrap(EXPORT_FIRST, cols));
                foot.extend(wrap(&format!("The rewind itself: {why}"), cols));
                foot.push("Escape goes back to the menu. Up and Down scroll.".into());
            }
        }
        (body, focus, foot)
    }
}

/// A rewind list's lines: one per retained state (`kurafsd`'s lines starting with
/// `  commit `), in the order of its roots, and the others. When they do not match the roots
/// one for one (the text was cut), each state gets a line of its own.
fn root_lines(v: &RewindView) -> (Vec<String>, Vec<&str>) {
    let (mut rows, mut other) = (Vec::new(), Vec::new());
    for line in v.text.lines() {
        if line.starts_with("  commit ") {
            rows.push(line.to_string());
        } else {
            other.push(line);
        }
    }
    if rows.len() != v.roots.len() {
        rows = v
            .roots
            .iter()
            .map(|(r, ok)| {
                let state = if *ok { "eligible" } else { "not offered" };
                format!("  commit {}: {state}", r.commit)
            })
            .collect();
    }
    (rows, other)
}

/// `top` after `key` on `n` lines: Up and Down by one.
fn scroll(top: usize, key: Key, n: usize) -> usize {
    match key {
        Key::Up => top.saturating_sub(1),
        Key::Down if top + 1 < n => top + 1,
        _ => top,
    }
}

/// `line` cut to `cols` characters.
fn cut(line: &str, cols: usize) -> String {
    line.chars().take(cols).collect()
}

/// `text` wrapped at spaces to lines of at most `cols` characters (a longer word is cut).
pub fn wrap(text: &str, cols: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    for word in text.split(' ') {
        let have = line.chars().count();
        if have > 0 && have + 1 + word.chars().count() > cols {
            out.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
        while line.chars().count() > cols {
            let rest: String = line.chars().skip(cols).collect();
            out.push(cut(&line, cols));
            line = rest;
        }
    }
    out.push(line);
    out
}

#[cfg(test)]
mod tests;
