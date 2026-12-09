//! Enter on an incomplete command (an open quote, `do` without `done`) starts a
//! new line instead of running it.

use brush_interactive::ShellRef;

use super::with_shell;

/// Whether `input` needs more lines before it can run.
pub fn needs_more_input<SE: brush_core::ShellExtensions>(
    shell: &brush_core::Shell<SE>,
    input: &str,
) -> bool {
    match shell.parse_string(input) {
        Err(brush_parser::ParseError::Tokenizing { inner, .. }) if inner.is_incomplete() => true,
        Err(brush_parser::ParseError::ParsingAtEndOfInput) => true,
        Err(_) => false,
        Ok(_) => input.ends_with('\\'),
    }
}

/// Fude's validator.
pub struct FudeValidator<SE: brush_core::ShellExtensions> {
    shell: ShellRef<SE>,
}

impl<SE: brush_core::ShellExtensions> FudeValidator<SE> {
    /// A validator for `shell`.
    pub const fn new(shell: ShellRef<SE>) -> Self {
        Self { shell }
    }
}

impl<SE: brush_core::ShellExtensions> reedline::Validator for FudeValidator<SE> {
    fn validate(&self, line: &str) -> reedline::ValidationResult {
        if with_shell(&self.shell, |shell| needs_more_input(shell, line)) {
            reedline::ValidationResult::Incomplete
        } else {
            reedline::ValidationResult::Complete
        }
    }
}
