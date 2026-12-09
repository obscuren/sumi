//! Fude's line editor: reedline, with Fude's suggestions, colours and keys.
//!
//! - Suggestions from history first (favouring this folder), then completions,
//!   dimmed after the cursor; → or End accepts.
//! - The line is coloured as you type; unknown commands are red.
//!
//! brush's own editor stays as the fallback (`FUDE_EDITOR=brush`, or when
//! reedline can't start).

pub mod complete;
mod highlight;
mod hint;
pub mod peek;
pub mod search;
pub mod stage_keys;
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

use std::sync::{Arc, Mutex};

use brush_interactive::{InputBackend, InteractivePrompt, ReadResult, ShellError, ShellRef};
use reedline::{
    ColumnarMenu, Emacs, FileBackedHistory, History as _, HistoryItem, KeyCode, KeyModifiers,
    MenuBuilder as _, Reedline, ReedlineEvent, ReedlineMenu, Signal,
};

use crate::history::History;
use crate::launcher::ProcessTracker;

const COMPLETION_MENU: &str = "completion_menu";

/// Runs `f` with the shell locked, from synchronous reedline callbacks.
pub(crate) fn with_shell<SE: brush_core::ShellExtensions, R>(
    shell: &ShellRef<SE>,
    f: impl FnOnce(&mut brush_core::Shell<SE>) -> R,
) -> R {
    tokio::task::block_in_place(|| {
        let mut guard = tokio::runtime::Handle::current().block_on(shell.lock());
        f(&mut guard)
    })
}

/// The reedline-based input backend.
pub struct ReedlineBackend {
    editor: Reedline,
    history: Arc<Mutex<History>>,
    tracker: Option<Arc<dyn ProcessTracker>>,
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
                let hinter = FudeHinter::new(shell.clone(), history.clone());
                match policy {
                    Some(p) => hinter.with_policy(p),
                    None => hinter,
                }
            }))
            .with_highlighter(Box::new(
                FudeHighlighter::new(shell.clone()).with_mirror(mirror.clone()),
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

        Ok(Self {
            editor,
            history,
            tracker,
        })
    }
}

impl ReedlineBackend {
    /// Runs the line being edited as a peek and prints its first screenful
    /// below it; the next `read_line` draws the line again underneath.
    async fn peek(&mut self, shell: &ShellRef<impl brush_core::ShellExtensions>) {
        use std::io::Write as _;
        let line = self.editor.current_buffer_contents().to_owned();
        if line.trim().is_empty() {
            return;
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
        let after = &line[self.editor.current_insertion_point().min(line.len())..];
        let mut out = std::io::stdout();
        let _ = write!(
            out,
            "{}",
            peek::frame(after.matches('\n').count(), &captured)
        );
        let _ = out.flush();
    }
}

impl InputBackend for ReedlineBackend {
    #[allow(clippy::unused_async, reason = "reedline reads synchronously")]
    async fn read_line(
        &mut self,
        shell: &ShellRef<impl brush_core::ShellExtensions>,
        prompt: InteractivePrompt,
    ) -> Result<ReadResult, ShellError> {
        let prompt = FudePrompt(prompt);
        loop {
            let signal = self.editor.read_line(&prompt);
            return match signal {
                Ok(Signal::HostCommand(cmd)) if cmd == peek::PEEK_COMMAND => {
                    self.peek(shell).await;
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
                Err(e) => Err(ShellError::InputError(e)),
            };
        }
    }

    fn get_read_buffer(&self) -> Option<(String, usize)> {
        Some((
            self.editor.current_buffer_contents().to_owned(),
            self.editor.current_insertion_point(),
        ))
    }
}

/// brush's prompt, shown by reedline.
struct FudePrompt(InteractivePrompt);

impl reedline::Prompt for FudePrompt {
    fn render_prompt_left(&self) -> std::borrow::Cow<'_, str> {
        self.0.prompt.as_str().into()
    }
    fn render_prompt_right(&self) -> std::borrow::Cow<'_, str> {
        self.0.alt_side_prompt.as_str().into()
    }
    fn render_prompt_indicator(&self, _: reedline::PromptEditMode) -> std::borrow::Cow<'_, str> {
        "".into()
    }
    fn render_prompt_multiline_indicator(&self) -> std::borrow::Cow<'_, str> {
        self.0.continuation_prompt.as_str().into()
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
