//! Fude's line editor: reedline, with Fude's suggestions, colours and keys.
//!
//! - Suggestions from history first (favouring this folder), then completions,
//!   dimmed after the cursor; → or End accepts.
//! - The line is coloured as you type; unknown commands are red.
//!
//! brush's own editor stays as the fallback (`FUDE_EDITOR=brush`, or when
//! reedline can't start).
//!
//! **On Sumi** (phase 7.5b Task 7) reedline runs on a thread of its own
//! (`crate::sumi::editor::EditorThread`): its read does not return until a line is
//! entered, and the interpreter's thread, the one thread of its runtime, must go on
//! turning meanwhile (the tasks a completion or a `prompt` function starts run there).
//! The backend sends the thread a prompt and waits for what it read, holding no lock
//! on the shell; the thread sends the line and cursor back with reedline's signal, so
//! a peek, which runs on the interpreter's thread, and `get_read_buffer` have them
//! without reaching into an editor another thread owns. reedline's callbacks (hints,
//! colours, completion) run on the editor's thread and reach the shell through the
//! interpreter's runtime, whose handle that thread has entered ([`with_shell`],
//! [`block_on`]): never `block_in_place`, which a runtime of one thread does not have.
//! The terminal is the shell's own job, through `std::os::sumi::terminal::current()`
//! (crossterm's Sumi backend, `third_party/crossterm/SUMI.md`): while a line is read
//! the editor's thread is the one reader of the job's key input.

pub mod complete;
mod highlight;
mod hint;
pub mod peek;
pub mod search;
pub mod stage_keys;
pub mod trace;
mod validate;

pub use highlight::{FudeHighlighter, style_for};
pub use hint::{FudeHinter, markers};
pub use validate::FudeValidator;

/// For tests: the suggestion a completion of `line` gives.
#[doc(hidden)]
#[must_use]
pub fn complete_hint_for_test(
    line: &str,
    start: usize,
    delete: usize,
    candidates: &[&str],
) -> Option<String> {
    let c = brush_core::completion::Completions {
        insertion_index: start,
        delete_count: delete,
        candidates: candidates.iter().map(|&s| s.to_owned()).collect(),
        options: brush_core::completion::ProcessingOptions::default(),
    };
    hint::completion_hint(line, &c)
}

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use brush_interactive::{InputBackend, InteractivePrompt, ReadResult, ShellError, ShellRef};
use reedline::{
    ColumnarMenu, Emacs, FileBackedHistory, History as _, HistoryItem, KeyCode, KeyModifiers,
    MenuBuilder as _, Reedline, ReedlineEvent, ReedlineMenu, Signal,
};

use crate::history::History;
use crate::launcher::ProcessTracker;

const COMPLETION_MENU: &str = "completion_menu";

/// Runs `future` to its end on the calling thread, from synchronous reedline callbacks: on
/// the runtime the thread is in. On the host that is a worker of the shell's runtime; on
/// Sumi the editor's thread, which has entered the interpreter's runtime (its handle,
/// captured when the thread started), so what the future spawns or waits for runs there.
pub(crate) fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Handle::current().block_on(future)
}

/// Runs `f` with the shell locked, from synchronous reedline callbacks.
#[cfg(not(target_os = "sumi"))]
pub(crate) fn with_shell<SE: brush_core::ShellExtensions, R>(
    shell: &ShellRef<SE>,
    f: impl FnOnce(&mut brush_core::Shell<SE>) -> R,
) -> R {
    tokio::task::block_in_place(|| {
        let mut guard = block_on(shell.lock());
        f(&mut guard)
    })
}

/// Runs `f` with the shell locked, from synchronous reedline callbacks: on the editor's
/// thread, which is no worker of the interpreter's runtime (of one thread: no
/// `block_in_place`). The interpreter's thread holds no lock on the shell while it waits for
/// the editor.
#[cfg(target_os = "sumi")]
pub(crate) fn with_shell<SE: brush_core::ShellExtensions, R>(
    shell: &ShellRef<SE>,
    f: impl FnOnce(&mut brush_core::Shell<SE>) -> R,
) -> R {
    let mut guard = block_on(shell.lock());
    f(&mut guard)
}

/// reedline itself, as Fude sets it up. On the host the backend reads with it directly; on
/// Sumi a thread of its own does (`crate::sumi::editor::EditorThread`).
pub struct Engine {
    editor: Reedline,
}

/// What one read of the editor gave.
pub struct Read {
    /// reedline's signal: a line, Ctrl+C, Ctrl+D, a host command (a peek).
    pub signal: std::io::Result<Signal>,
    /// The line as the read left it (still there after a host command, to be drawn again).
    pub buffer: String,
    /// The cursor in it.
    pub cursor: usize,
}

impl Engine {
    /// Reads until a line is entered or a key ends the read, showing `prompt`.
    pub fn read(&mut self, prompt: &FudePrompt) -> Read {
        let signal = self.editor.read_line(prompt);
        Read {
            signal,
            buffer: self.editor.current_buffer_contents().to_owned(),
            cursor: self.editor.current_insertion_point(),
        }
    }
}

/// The reedline-based input backend.
pub struct ReedlineBackend {
    #[cfg(not(target_os = "sumi"))]
    editor: Engine,
    #[cfg(target_os = "sumi")]
    editor: crate::sumi::editor::EditorThread,
    history: Arc<Mutex<History>>,
    tracker: Option<Arc<dyn ProcessTracker>>,
    trace: trace::Trace,
    /// What a peek's run is wrapped in ([`ReedlineBackend::with_hooks`]).
    hooks: Option<Arc<dyn crate::backend::LineHooks>>,
    /// The line and the cursor in it, as the last read left them.
    buffer: (String, usize),
}

fn key_bindings() -> reedline::Keybindings {
    let mut kb = reedline::default_emacs_keybindings();
    kb.add_binding(
        KeyModifiers::NONE,
        KeyCode::Tab,
        ReedlineEvent::UntilFound(vec![
            ReedlineEvent::Menu(COMPLETION_MENU.to_owned()),
            ReedlineEvent::MenuNext,
        ]),
    );
    kb.add_binding(
        KeyModifiers::SHIFT,
        KeyCode::BackTab,
        ReedlineEvent::MenuPrevious,
    );
    kb.add_binding(
        KeyModifiers::CONTROL,
        KeyCode::Char('r'),
        ReedlineEvent::UntilFound(vec![
            ReedlineEvent::Menu(search::SEARCH_MENU.to_owned()),
            ReedlineEvent::MenuNext,
        ]),
    );
    kb.add_binding(KeyModifiers::ALT, KeyCode::Enter, peek::binding());
    kb
}

/// Fude's key bindings (for tests).
#[doc(hidden)]
#[must_use]
pub fn key_bindings_for_test() -> reedline::Keybindings {
    key_bindings()
}

impl ReedlineBackend {
    /// Builds the editor for `shell`, with `history` as Fude's history. With a
    /// `tracker` (Fude's launcher), a peek cut short stops what it started; with
    /// a `policy`, narrowed commands are marked `◇` in the line.
    ///
    /// # Errors
    ///
    /// If reedline's history cannot be made; on Sumi also if the shell has no terminal of
    /// its own to edit on, or the editor's thread cannot start. It must be called on the
    /// interpreter's runtime there (the editor's thread enters it).
    pub fn new<SE: brush_core::ShellExtensions>(
        shell: &ShellRef<SE>,
        history: Arc<Mutex<History>>,
        tracker: Option<Arc<dyn ProcessTracker>>,
        policy: Option<crate::narrow::SharedPolicy>,
    ) -> Result<Self, ShellError> {
        // reedline keeps its own in-memory history for ↑/↓; seed it from Fude's.
        let mut rl_history = FileBackedHistory::new(10_000)
            .map_err(|e| ShellError::IoError(std::io::Error::other(e.to_string())))?;
        for e in history
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries()
        {
            let _ = rl_history.save(HistoryItem::from_command_line(e.command.clone()));
        }

        let trace = trace::Trace::default();
        let mirror = stage_keys::Mirror::default();
        let menu = ColumnarMenu::default()
            .with_name(COMPLETION_MENU)
            .with_marker("")
            .with_columns(8)
            .with_input_mode(reedline::InputMode::FullBuffer)
            .with_text_style(nu_ansi_term::Style::new())
            .with_selected_text_style(nu_ansi_term::Style::new().bold().reverse())
            .with_description_text_style(nu_ansi_term::Style::new().fg(crate::style::term::DIM));

        let editor = Reedline::create()
            .with_history(Box::new(rl_history))
            .with_hinter(Box::new({
                let hinter =
                    FudeHinter::new(shell.clone(), history.clone()).with_trace(trace.clone());
                match policy {
                    Some(p) => hinter.with_policy(p),
                    None => hinter,
                }
            }))
            .with_highlighter(Box::new(
                FudeHighlighter::new(shell.clone())
                    .with_mirror(mirror.clone())
                    .with_trace(trace.clone()),
            ))
            .with_validator(Box::new(FudeValidator::new(shell.clone())))
            .with_completer(Box::new(complete::FudeCompleter::new(shell.clone())))
            .with_quick_completions(true)
            .with_menu(ReedlineMenu::EngineCompleter(Box::new(menu)))
            .with_menu(ReedlineMenu::WithCompleter {
                menu: Box::new(
                    reedline::ListMenu::default()
                        .with_name(search::SEARCH_MENU)
                        .with_input_mode(reedline::InputMode::FullBuffer)
                        .with_marker("search: ")
                        .with_page_size(10)
                        .with_description_text_style(
                            nu_ansi_term::Style::new().fg(crate::style::term::DIM),
                        )
                        .with_selected_text_style(nu_ansi_term::Style::new().bold().reverse()),
                ),
                completer: Box::new(search::HistorySearch::new(shell.clone(), history.clone())),
            })
            .with_edit_mode(Box::new(stage_keys::StageKeys::new(
                Emacs::new(key_bindings()),
                mirror,
            )))
            .use_bracketed_paste(true);
        // A launcher draft belongs to this editor once. It never enters
        // argv, the environment, command evaluation or a child's input.
        #[cfg(target_os = "sumi")]
        let editor = {
            use std::os::sumi::handle::AsRawHandle;
            let mut editor = editor;
            if let Some(h) = std::os::sumi::startup::take("editor-draft") {
                let mut bytes = [0; 128];
                let mut info = sumi_rt::MsgInfo::default();
                if sumi_rt::channel_read(
                    sumi_rt::Handle(h.as_raw_handle()),
                    &mut bytes,
                    &mut [],
                    &mut info,
                )
                .is_ok()
                    && info.stamp.pid != 0
                    && info.handles == 0
                    && let Ok(line) = std::str::from_utf8(&bytes[..info.bytes as usize])
                    && !line.trim().is_empty()
                    && line.bytes().all(|b| (0x20..=0x7e).contains(&b))
                {
                    editor.run_edit_commands(&[reedline::EditCommand::InsertString(line.into())]);
                }
            }
            editor
        };
        let editor = Engine { editor };

        // On Sumi the editor edits on the shell's own job (`terminal::current()`), on a
        // thread of its own with the interpreter's stack size: completions and hints run
        // there and may run shell functions.
        #[cfg(target_os = "sumi")]
        let editor = {
            crossterm::terminal::size().map_err(ShellError::IoError)?;
            crate::sumi::editor::EditorThread::start(editor, tokio::runtime::Handle::current())
                .map_err(ShellError::IoError)?
        };

        Ok(Self {
            editor,
            history,
            tracker,
            trace,
            hooks: None,
            buffer: (String::new(), 0),
        })
    }

    /// A peek runs the line while the editor waits: with `hooks`, it runs as a command line
    /// does, `after_read` before it and `before_read` after it. On Sumi those are the
    /// launcher's: the peek's programs run in a console job of their own, in front (Ctrl+C
    /// ends them), and the shell's own job is in front again, where the editor reads, before
    /// the line is drawn anew.
    #[must_use]
    pub fn with_hooks(mut self, hooks: Arc<dyn crate::backend::LineHooks>) -> Self {
        self.hooks = Some(hooks);
        self
    }

    /// One read of the editor.
    #[cfg(not(target_os = "sumi"))]
    #[allow(clippy::unused_async, reason = "reedline reads synchronously")]
    async fn read(&mut self, prompt: &FudePrompt) -> std::io::Result<Read> {
        Ok(self.editor.read(prompt))
    }

    /// One read of the editor: its thread reads, this one waits for what it read.
    #[cfg(target_os = "sumi")]
    async fn read(&mut self, prompt: &FudePrompt) -> std::io::Result<Read> {
        self.editor.read(prompt.clone()).await
    }
}

/// Where the editor's trace goes for the line about to be read ([`trace::file`]).
async fn trace_file(shell: &ShellRef<impl brush_core::ShellExtensions>) -> Option<PathBuf> {
    trace::file(&*shell.lock().await)
}

impl ReedlineBackend {
    /// Runs the line being edited as a peek and prints its first screenful
    /// below it; the next `read_line` draws the line again underneath. How many
    /// lines of output it showed; `None` for an empty line, which runs nothing.
    async fn peek(&mut self, shell: &ShellRef<impl brush_core::ShellExtensions>) -> Option<usize> {
        use std::io::Write as _;
        let (line, cursor) = self.buffer.clone();
        if line.trim().is_empty() {
            return None;
        }
        let rows = crossterm::terminal::size().map_or(24, |(_, rows)| rows);
        let captured = {
            let shell = shell.lock().await;
            crate::capture::capture(
                &shell,
                &line,
                peek::lines_for(rows),
                peek::PEEK_TIMEOUT,
                true,
                self.tracker.as_deref(),
            )
            .await
        };
        // Move below the rest of the line being edited, then print.
        let after = line.get(cursor.min(line.len())..).unwrap_or_default();
        let mut out = std::io::stdout();
        let _ = write!(
            out,
            "{}",
            peek::frame(after.matches('\n').count(), &captured)
        );
        let _ = out.flush();
        Some(captured.text.lines().count())
    }
}

/// OSC 2 is a display hint. Never let a directory name end the sequence.
#[cfg(any(test, target_os = "sumi"))]
fn directory_title(directory: &std::path::Path, home: &std::path::Path) -> String {
    let path = if home.is_absolute()
        && let Ok(rest) = directory.strip_prefix(home)
    {
        if rest.as_os_str().is_empty() {
            PathBuf::from("~")
        } else {
            PathBuf::from("~").join(rest)
        }
    } else {
        directory.to_owned()
    };
    let text: String = path
        .to_string_lossy()
        .chars()
        .take(200)
        .map(|c| if c.is_control() { '�' } else { c })
        .collect();
    format!("\x1b]2;{text}\x07")
}

#[test]
fn title_escapes_control_characters_and_matches_whole_components() {
    use std::path::Path;
    let title = |path: &str| directory_title(Path::new(path), Path::new("/home/u"));
    assert_eq!(title("/home/u"), "\x1b]2;~\x07");
    assert_eq!(title("/home/u/src"), "\x1b]2;~/src\x07");
    assert_eq!(title("/home/users"), "\x1b]2;/home/users\x07");
    assert_eq!(title("/tmp/\x1b\x07"), "\x1b]2;/tmp/��\x07");
}

impl InputBackend for ReedlineBackend {
    async fn read_line(
        &mut self,
        shell: &ShellRef<impl brush_core::ShellExtensions>,
        prompt: InteractivePrompt,
    ) -> Result<ReadResult, ShellError> {
        #[cfg(target_os = "sumi")]
        if std::env::var("SUMI_SUZURI_TITLE").as_deref() == Ok("1") {
            use std::io::Write;
            let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
            let title = directory_title(shell.lock().await.working_dir(), &home);
            let _ = std::io::stdout().write_all(title.as_bytes());
        }
        let prompt = FudePrompt::from(prompt);
        self.trace.start_line(trace_file(shell).await);
        loop {
            let read = self.read(&prompt).await.map_err(ShellError::InputError)?;
            self.buffer = (read.buffer, read.cursor);
            return match read.signal {
                Ok(Signal::HostCommand(cmd)) if cmd == peek::PEEK_COMMAND => {
                    if let Some(hooks) = &self.hooks {
                        hooks.after_read();
                    }
                    let shown = self.peek(shell).await;
                    if let Some(hooks) = &self.hooks {
                        hooks.before_read();
                    }
                    // Traced once the peek is over and the editor's terminal is its own
                    // again: a test may type on from this line.
                    if let Some(lines) = shown {
                        self.trace.peek(lines);
                    }
                    continue;
                }
                Ok(Signal::Success(line)) => {
                    let folder = shell
                        .lock()
                        .await
                        .working_dir()
                        .to_string_lossy()
                        .into_owned();
                    self.history
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .add(&line, &folder);
                    Ok(ReadResult::Input(line))
                }
                Ok(Signal::CtrlC(_)) => Ok(ReadResult::Interrupted),
                Ok(Signal::CtrlD) => Ok(ReadResult::Eof),
                Ok(Signal::HostCommand(cmd)) => Ok(ReadResult::BoundCommand(cmd)),
                Ok(_) => Err(ShellError::UnexpectedInputFailure),
                // The terminal's key input ended (the console closed it: a hang-up, or the
                // end of this shell's session): the end of the input, as Ctrl+D, not an
                // error that would end the shell with a message.
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(ReadResult::Eof),
                Err(e) => Err(ShellError::InputError(e)),
            };
        }
    }

    fn get_read_buffer(&self) -> Option<(String, usize)> {
        Some(self.buffer.clone())
    }
}

/// brush's prompt, shown by reedline.
#[derive(Clone, Debug, Default)]
pub struct FudePrompt {
    left: String,
    right: String,
    continuation: String,
}

impl From<InteractivePrompt> for FudePrompt {
    fn from(prompt: InteractivePrompt) -> Self {
        Self {
            left: prompt.prompt,
            right: prompt.alt_side_prompt,
            continuation: prompt.continuation_prompt,
        }
    }
}

impl reedline::Prompt for FudePrompt {
    fn render_prompt_left(&self) -> std::borrow::Cow<'_, str> {
        self.left.as_str().into()
    }
    fn render_prompt_right(&self) -> std::borrow::Cow<'_, str> {
        self.right.as_str().into()
    }
    fn render_prompt_indicator(&self, _: reedline::PromptEditMode) -> std::borrow::Cow<'_, str> {
        "".into()
    }
    fn render_prompt_multiline_indicator(&self) -> std::borrow::Cow<'_, str> {
        self.continuation.as_str().into()
    }
    fn render_prompt_history_search_indicator(
        &self,
        search: reedline::PromptHistorySearch,
    ) -> std::borrow::Cow<'_, str> {
        format!("(search: {}) ", search.term).into()
    }
    fn get_prompt_color(&self) -> reedline::Color {
        reedline::Color::Default
    }
    fn get_prompt_right_color(&self) -> reedline::Color {
        reedline::Color::Default
    }
}
