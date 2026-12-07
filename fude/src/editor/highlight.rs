//! Colours the line as it's typed, from brush's highlighter; unknown commands red.

use brush_interactive::ShellRef;
use brush_interactive::highlighting::{HighlightKind, highlight_command};
use nu_ansi_term::Style;

use super::with_shell;
use crate::style::term::{BLUE, DIM, GREEN, MAGENTA, RED, TEAL, YELLOW};

/// The style for each kind of text.
#[must_use]
pub fn style_for(kind: HighlightKind) -> Style {
    match kind {
        HighlightKind::Default | HighlightKind::UnknownCommand => Style::new(),
        HighlightKind::Comment => Style::new().fg(DIM).italic(),
        HighlightKind::Arithmetic => Style::new().fg(YELLOW),
        HighlightKind::Parameter | HighlightKind::Assignment => Style::new().fg(MAGENTA),
        HighlightKind::CommandSubstitution => Style::new().fg(TEAL),
        HighlightKind::Quoted => Style::new().fg(GREEN),
        HighlightKind::Operator => Style::new().fg(DIM).bold(),
        HighlightKind::HyphenOption => Style::new().fg(TEAL),
        HighlightKind::Keyword => Style::new().fg(MAGENTA).bold(),
        HighlightKind::Function
        | HighlightKind::Builtin
        | HighlightKind::Alias
        | HighlightKind::ExternalCommand => Style::new().fg(BLUE).bold(),
        HighlightKind::NotFoundCommand => Style::new().fg(RED).bold(),
    }
}

/// Fude's highlighter.
pub struct FudeHighlighter<SE: brush_core::ShellExtensions> {
    shell: ShellRef<SE>,
}

impl<SE: brush_core::ShellExtensions> FudeHighlighter<SE> {
    /// A highlighter for `shell`.
    pub const fn new(shell: ShellRef<SE>) -> Self {
        Self { shell }
    }

    /// The line as (style, text) pieces.
    pub fn pieces(&self, line: &str, _cursor: usize) -> Vec<(Style, String)> {
        // brush leaves the word under the cursor unchecked; Fude checks it too,
        // so a command still being typed is red until it names something (as fish).
        with_shell(&self.shell, |shell| {
            highlight_command(shell, line, line.len() + 1)
                .iter()
                .map(|(kind, text)| (style_for(kind), text.to_owned()))
                .collect()
        })
    }
}

impl<SE: brush_core::ShellExtensions> reedline::Highlighter for FudeHighlighter<SE> {
    fn highlight(&self, line: &str, cursor: usize) -> reedline::StyledText {
        let mut styled = reedline::StyledText::new();
        for piece in self.pieces(line, cursor) {
            styled.push(piece);
        }
        styled
    }
}
