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
    mirror: Option<super::stage_keys::Mirror>,
}

impl<SE: brush_core::ShellExtensions> FudeHighlighter<SE> {
    /// A highlighter for `shell`.
    pub const fn new(shell: ShellRef<SE>) -> Self {
        Self {
            shell,
            mirror: None,
        }
    }

    /// Also keeps `mirror` up to date with the line and cursor (for stage jumps).
    #[must_use]
    pub fn with_mirror(mut self, mirror: super::stage_keys::Mirror) -> Self {
        self.mirror = Some(mirror);
        self
    }

    /// The line as (style, text) pieces. In a line of several stages, the
    /// stage under the cursor is underlined.
    pub fn pieces(&self, line: &str, cursor: usize) -> Vec<(Style, String)> {
        // brush leaves the word under the cursor unchecked; Fude checks it too,
        // so a command still being typed is red until it names something (as fish).
        let spans: Vec<(HighlightKind, std::ops::Range<usize>)> =
            with_shell(&self.shell, |shell| {
                let h = highlight_command(shell, line, line.len() + 1);
                h.spans()
                    .iter()
                    .map(|s| (s.kind, s.range.clone()))
                    .collect()
            });
        let current = if crate::stages::stages(line).len() > 1 {
            crate::stages::stage_at(line, cursor).map(|s| s.range)
        } else {
            None
        };
        let mut out = Vec::new();
        for (kind, range) in spans {
            let style = style_for(kind);
            // Split the span where the current stage starts and ends.
            let mut cuts = vec![range.start, range.end];
            if let Some(c) = &current {
                for p in [c.start, c.end] {
                    if p > range.start && p < range.end {
                        cuts.push(p);
                    }
                }
            }
            cuts.sort_unstable();
            for w in cuts.windows(2) {
                let (a, b) = (w[0], w[1]);
                let Some(text) = line.get(a..b) else { continue };
                let inside = current.as_ref().is_some_and(|c| a >= c.start && b <= c.end);
                out.push((
                    if inside { style.underline() } else { style },
                    text.to_owned(),
                ));
            }
        }
        out
    }
}

impl<SE: brush_core::ShellExtensions> reedline::Highlighter for FudeHighlighter<SE> {
    fn highlight(&self, line: &str, cursor: usize) -> reedline::StyledText {
        if let Some(m) = &self.mirror {
            *m.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                (line.to_owned(), cursor);
        }
        let mut styled = reedline::StyledText::new();
        for piece in self.pieces(line, cursor) {
            styled.push(piece);
        }
        styled
    }
}
