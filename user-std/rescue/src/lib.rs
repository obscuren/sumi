//! `rescue`, the recovery menu program (KuraFS 6J-7; owner rulings Q2 and Q3; invariant K-R5),
//! started by `rescued` as `rescue <cause> <access>` (the names of `sumi_rescue::Cause` and
//! `Access`) on the console it hands over.
//!
//! The menu is `sumi_rescue::Menu`: every action visible, enabled or disabled with its reason,
//! up and down to move, Enter to choose, Escape to go back. This program adds the screens and
//! the jobs:
//!
//! - The header's pool line is the public state alone (owner ruling 20: with no password,
//!   only what is open to everyone).
//! - **Inspect** and **Check** are the administrator's reads, so they are disabled until the
//!   owner allows them (`sumi_rescue::ADMIN_READS`). With it they run on a worker ([`link`]),
//!   so the menu answers keys while they run; a check shows its progress and Escape stops it.
//!   Both are read-only questions to the rescue `kurafsd` on a tree connection below `/pool`.
//! - **Rewind** never runs in this version (6L-5 builds it). Enter on it shows the read-only
//!   rewind preview when the pool can be read and the owner allows the administrator's reads
//!   (`sumi_rescue::preview_gate`; off today, since the preview names the pool, its commits,
//!   the homes that change and integrity findings): the retained
//!   states, each eligible or with every reason it is not, and the preview of an eligible
//!   one, beside the reason the rewind itself cannot run. No confirmation is built here;
//!   6L-5's must come from the engine's `RewindToken::confirmation` (`Confirm::rewind`).
//! - **Browse** and **the recovery shell** say what the console can read
//!   (`sumi_rescue::CONSOLE_ACCESS`) and, on Enter, exit with [`MENU_EXIT_SHELL`] so that
//!   `rescued` starts the shell; files are browsed there, below `/pool`.
//! - Everything else is disabled with its reason (Q3: later increments say "Not available in
//!   this version."). An action that writes never runs: the trial-system action (6L-3) is not
//!   built, because the rescue pool is open read-only (K-R2).
//!
//! The installation state is asked for here, as 6J-6b says the menu must, but nothing yet
//! records a validated fresh installation (6M builds it), so the menu is always for an
//! established one ([`install`]).

use sumi_proto::kura::rescue::{RewindView, RootRef};
use sumi_rescue::{
    Access, Action, Cause, Effect, Install, Key, MENU_EXIT_SHELL, Menu, NOT_IN_THIS_VERSION,
};

pub mod link;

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

/// The installation state: always established until 6M records a validated fresh
/// installation (the contract's "separately validated fresh-install state"). A missing
/// account database is never a first boot, so guessing fresh would be the unsafe side.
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

/// A worker's job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    /// The header's pool line ([`link::pool_line`]).
    Status,
    /// Inspect health ([`link::inspect`]).
    Inspect,
    /// Check for damage ([`link::check`]).
    Check,
    /// The rewind list (`None`) or one state's preview ([`link::rewind`]).
    Rewind(Option<RootRef>),
}

/// What the program must do after a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    None,
    /// Start `Work` on a worker; its updates carry this id.
    Start(u64, Work),
    /// Stop the running worker (set its cancel flag); its updates are dropped.
    Cancel,
    /// End the menu with this status ([`MENU_EXIT_SHELL`]: start the shell).
    Exit(u8),
}

/// A worker's answer, for the job of its id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Update {
    /// The header's pool line.
    Pool(String),
    /// A running check's progress.
    Progress(String),
    /// The job's final lines.
    Done(Vec<String>),
    /// The rewind list or a preview.
    Rewind(Result<RewindView, String>),
}

/// Under the rewind's screens: what they are not.
pub const PREVIEW_ONLY: &str = "This is a preview only. Nothing is changed.";
/// Under a preview: the export the contract offers before a rewind (6K-6 builds it).
pub const EXPORT_FIRST: &str = "Before any rewind, copy what you need to another disk. \
     Copying files out: Not available in this version.";

#[derive(Clone, Debug, PartialEq, Eq)]
enum Screen {
    Menu,
    /// What the console can read, before the shell.
    Notice(Action),
    /// A job's text: running until its final lines come.
    Page {
        title: &'static str,
        lines: Vec<String>,
        running: bool,
        top: usize,
    },
    /// The retained states, `view` `None` until they come; `why` the rewind cannot run.
    Roots {
        why: &'static str,
        view: Option<Result<RewindView, String>>,
        focus: usize,
    },
    /// One state's preview, `text` `None` until it comes; Escape goes back to `roots`.
    Preview {
        why: &'static str,
        roots: RewindView,
        focus: usize,
        text: Option<String>,
        top: usize,
    },
}

/// The menu program's state: the model's menu, the screen and the jobs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    menu: Menu,
    screen: Screen,
    /// The header's pool line, once asked; `None` while asking or when nothing is read.
    pool: Option<String>,
    /// Why Enter ran nothing: an item the model enables but this version has no route for, or
    /// a rewind question asked while the last one is still being answered.
    note: Option<&'static str>,
    /// The id of the job whose updates the screen takes (0: none; the status job has 1).
    job: u64,
    /// The last id given out.
    last: u64,
    /// The rewind question being answered (its job id and root), if any: one at a time, so
    /// leaving and coming back never piles up workers.
    asking: Option<(u64, Option<RootRef>)>,
    /// The rewind list, once read: the pool is read-only, so it is shown again, not asked.
    roots: Option<RewindView>,
}

const STATUS_JOB: u64 = 1;

/// Why Enter on a state asked nothing while another rewind question is being answered.
pub const STILL_ASKING: &str = "Still answering the last question. Try again in a moment.";

/// The narrowest console the menu draws on; a narrower one is asked to widen.
pub const MIN_COLS: usize = 20;
/// What a console narrower than [`MIN_COLS`] shows.
pub const TOO_NARROW: &str = "Widen the console to 20 columns.";

impl App {
    pub fn new(cause: Cause, access: Access) -> App {
        App {
            menu: Menu::new(cause, access, install()),
            screen: Screen::Menu,
            pool: None,
            note: None,
            job: 0,
            last: STATUS_JOB,
            asking: None,
            roots: None,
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

    /// The first job: the header's pool line, when the pool may be read.
    pub fn start(&self) -> Job {
        if self.reads() {
            Job::Start(STATUS_JOB, Work::Status)
        } else {
            Job::None
        }
    }

    fn begin(&mut self, work: Work) -> Job {
        self.last += 1;
        self.job = self.last;
        if let Work::Rewind(root) = work {
            self.asking = Some((self.job, root));
        }
        Job::Start(self.job, work)
    }

    /// Ask the rewind question `root` (the list, or one state's preview): the answer already
    /// read (`None` returned, the list put on screen), the one being asked (adopted), or a new
    /// job; while another rewind question is answered, nothing (`Err`).
    fn rewind(&mut self, root: Option<RootRef>) -> Result<Job, ()> {
        match self.asking {
            Some((id, asked)) if asked == root => {
                self.job = id;
                Ok(Job::None)
            }
            Some(_) => Err(()),
            None => Ok(self.begin(Work::Rewind(root))),
        }
    }

    /// Apply one key.
    pub fn key(&mut self, key: Key) -> Job {
        match std::mem::replace(&mut self.screen, Screen::Menu) {
            Screen::Menu => self.menu_key(key),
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
            Screen::Preview {
                why,
                roots,
                focus,
                text,
                top,
            } => {
                if key == Key::Escape {
                    self.job = 0;
                    self.screen = Screen::Roots {
                        why,
                        view: Some(Ok(roots)),
                        focus,
                    };
                } else {
                    let n = text.as_deref().map_or(0, |t| t.lines().count());
                    let top = scroll(top, key, n);
                    self.screen = Screen::Preview {
                        why,
                        roots,
                        focus,
                        text,
                        top,
                    };
                }
                Job::None
            }
        }
    }

    fn roots_key(
        &mut self,
        key: Key,
        why: &'static str,
        view: Option<Result<RewindView, String>>,
        focus: usize,
    ) -> Job {
        self.note = None;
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
                let Ok(job) = self.rewind(Some(root)) else {
                    self.note = Some(STILL_ASKING);
                    self.screen = Screen::Roots {
                        why,
                        view: Some(Ok(roots)),
                        focus,
                    };
                    return Job::None;
                };
                self.screen = Screen::Preview {
                    why,
                    roots,
                    focus,
                    text: None,
                    top: 0,
                };
                return job;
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
            Effect::Run(Action::Inspect) => self.page("Inspect the pool's health", Work::Inspect),
            Effect::Run(Action::Check) => self.page("Check for damage (read-only)", Work::Check),
            Effect::Preview(why) => self.roots(why),
            // Nothing else is built: an action the model enables without a route here, or one
            // that asks to confirm a write, runs nothing.
            Effect::Run(_) | Effect::Confirm(_) => {
                self.note = Some(NOT_IN_THIS_VERSION);
                Job::None
            }
        }
    }

    /// The rewind's list screen, `why` the rewind itself cannot run: the list already read, or
    /// its question (the one being asked, or a new one).
    fn roots(&mut self, why: &'static str) -> Job {
        if let Some(roots) = self.roots.clone() {
            let focus = roots.roots.iter().position(|r| r.1).unwrap_or(0);
            self.screen = Screen::Roots {
                why,
                view: Some(Ok(roots)),
                focus,
            };
            return Job::None;
        }
        // Not reached: with no list read, no preview can have been asked (a preview starts
        // from the list), so the only question outstanding is the list's own, which is
        // adopted. Kept so that a refusal never shows a screen no answer will fill.
        let Ok(job) = self.rewind(None) else {
            return Job::None;
        };
        self.screen = Screen::Roots {
            why,
            view: None,
            focus: 0,
        };
        job
    }

    fn page(&mut self, title: &'static str, work: Work) -> Job {
        self.screen = Screen::Page {
            title,
            lines: vec!["Working…".into()],
            running: true,
            top: 0,
        };
        self.begin(work)
    }

    /// A worker's update for job `id`; an update of an earlier job is dropped (a rewind
    /// question's answer still ends that question, and a list is kept).
    pub fn update(&mut self, id: u64, update: Update) {
        if let Update::Pool(line) = update {
            if id == STATUS_JOB {
                self.pool = Some(line);
            }
            return;
        }
        if let Update::Rewind(got) = &update
            && let Some((asked, root)) = self.asking
            && asked == id
        {
            self.asking = None;
            if let (None, Ok(list)) = (root, got) {
                self.roots = Some(list.clone());
            }
        }
        if id != self.job {
            return;
        }
        match (&mut self.screen, update) {
            (Screen::Page { lines, .. }, Update::Progress(text)) => *lines = vec![text],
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
            _ => {}
        }
    }

    /// The screen as lines of at most `cols` characters, at most `rows` of them.
    pub fn render(&self, cols: usize, rows: usize) -> Vec<String> {
        if cols < MIN_COLS {
            let mut out = wrap(TOO_NARROW, cols.max(1));
            out.truncate(rows.max(1));
            return out;
        }
        let mut head = vec!["Sumi recovery".to_string()];
        head.extend(wrap(self.menu.cause().explain(), cols));
        head.extend(wrap(self.menu.access().explain(), cols));
        if self.reads() {
            head.extend(wrap(self.pool.as_deref().unwrap_or("Pool: asking…"), cols));
        }
        head.push(String::new());
        let (body, focus, foot) = self.body(cols);
        let body: Vec<String> = body.iter().map(|l| cut(l, cols)).collect();
        let mut foot: Vec<String> = foot.iter().flat_map(|l| wrap(l, cols)).collect();
        // On a small console the body keeps a line: the header gives way first, then the
        // footer.
        let rows = rows.max(1);
        while head.len() + foot.len() >= rows && !head.is_empty() {
            head.pop();
        }
        while head.len() + foot.len() >= rows && !foot.is_empty() {
            foot.remove(0);
        }
        let room = rows - head.len() - foot.len();
        let top = focus.map_or(0, |f| f.saturating_sub(room - 1));
        let mut out = head;
        out.extend(body.into_iter().skip(top).take(room));
        out.extend(foot);
        out
    }

    /// The screen's body lines, the line to keep in view, and its footer lines.
    fn body(&self, cols: usize) -> (Vec<String>, Option<usize>, Vec<String>) {
        let mut body = Vec::new();
        let mut foot = Vec::new();
        let mut focus = None;
        match &self.screen {
            Screen::Menu => {
                let mut group = None;
                for (i, item) in self.menu.items().iter().enumerate() {
                    let g = item.action.group();
                    let label = if group == Some(g) { "" } else { g.label() };
                    group = Some(g);
                    let mark = if i == self.menu.focus() { '>' } else { ' ' };
                    let off = if item.enabled() { "" } else { " (unavailable)" };
                    body.push(cut(
                        &format!("{label:<9} {mark} {}{off}", item.action.label()),
                        cols,
                    ));
                }
                focus = Some(self.menu.focus());
                foot.push(String::new());
                if let Some(why) = self.menu.focused().reason.or(self.note) {
                    foot.extend(wrap(&format!("Unavailable: {why}"), cols));
                }
                foot.push("Up and Down move, Enter chooses.".into());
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
                            let mark = if i == *f {
                                focus = Some(body.len());
                                '>'
                            } else {
                                ' '
                            };
                            body.push(cut(&format!("{mark}{}", &line[1..]), cols));
                        }
                    }
                }
                foot.push(String::new());
                if let Some(note) = self.note {
                    foot.extend(wrap(note, cols));
                }
                foot.extend(wrap(&format!("The rewind itself: {why}"), cols));
                foot.extend(wrap(PREVIEW_ONLY, cols));
                foot.push("Enter previews an eligible state. Escape goes back.".into());
            }
            Screen::Preview { why, text, top, .. } => {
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
                foot.push("Escape goes back to the list. Up and Down scroll.".into());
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
