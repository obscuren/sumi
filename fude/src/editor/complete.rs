//! Tab completion, from brush's completion engine, with short descriptions.

use brush_interactive::ShellRef;
use nu_ansi_term::Style;

use super::with_shell;
use crate::style::term::BLUE;

/// Turns brush's completions for `line` into reedline suggestions.
#[must_use]
pub fn suggestions(line: &str, completions: brush_core::completion::Completions) -> Vec<reedline::Suggestion> {
    let filenames = completions.options.treat_as_filenames;
    completions
        .candidates
        .into_iter()
        .map(|mut value| {
            let mut start = completions.insertion_index;
            let mut delete = completions.delete_count;
            let mut style = Style::new();
            if filenames {
                if value.ends_with('/') {
                    style = style.fg(BLUE);
                }
                // Show and insert only the last path component.
                if let Some(removed) = line.get(start..start + delete)
                    && let Some(sep) = removed.rfind('/')
                    && value.starts_with(removed)
                {
                    value = value.split_off(sep + 1);
                    start += sep + 1;
                    delete -= sep + 1;
                }
            }
            let append_whitespace = value.ends_with(' ');
            if append_whitespace {
                value.pop();
            }
            reedline::Suggestion {
                value,
                description: None,
                style: Some(style),
                extra: None,
                span: reedline::Span { start, end: start + delete },
                match_indices: None,
                display_override: None,
                append_whitespace,
            }
        })
        .collect()
}

/// Fude's completer.
pub struct FudeCompleter<SE: brush_core::ShellExtensions> {
    shell: ShellRef<SE>,
    dir: Option<std::path::PathBuf>,
}

impl<SE: brush_core::ShellExtensions> FudeCompleter<SE> {
    /// A completer for `shell`.
    pub fn new(shell: ShellRef<SE>) -> Self {
        Self { shell, dir: completions_dir() }
    }

    /// Reads completion files from `dir` instead.
    #[must_use]
    pub fn with_dir(mut self, dir: std::path::PathBuf) -> Self {
        self.dir = Some(dir);
        self
    }
}

impl<SE: brush_core::ShellExtensions> reedline::Completer for FudeCompleter<SE> {
    fn complete(&mut self, line: &str, pos: usize) -> reedline::CompletionResult {
        let list = with_shell(&self.shell, |shell| {
            let mut list = complete_stage(shell, line, pos);
            describe(shell, line, pos, &mut list, self.dir.as_deref());
            list
        });
        reedline::CompletionResult::fresh(list)
    }
}

/// brush's completions for `line` at `pos`. brush offers no command names
/// for the first word after `|`, `;` or `&&`, so that word is completed as if
/// its stage were the whole line, and the result moved back into place.
pub fn complete_stage<SE: brush_core::ShellExtensions>(
    shell: &mut brush_core::Shell<SE>,
    line: &str,
    pos: usize,
) -> Vec<reedline::Suggestion> {
    let run = |shell: &mut brush_core::Shell<SE>, line: &str, pos: usize| {
        tokio::runtime::Handle::current()
            .block_on(shell.complete(line, pos))
            .map(|c| suggestions(line, c))
            .unwrap_or_default()
    };
    let start = crate::stages::stage_at(line, pos)
        .filter(|st| st.range.start > 0 && st.spans[0].start <= pos && pos <= st.spans[0].end)
        .map(|st| st.range.start);
    let Some(start) = start else {
        return run(shell, line, pos);
    };
    let mut list = run(shell, &line[start..], pos - start);
    for s in &mut list {
        s.span.start += start;
        s.span.end += start;
    }
    list
}

/// What a command name is, as a completion's description: a builtin's own
/// short description, `function`, `alias for …`, `keyword`, or the folder an
/// external program is in.
pub fn command_description<SE: brush_core::ShellExtensions>(
    shell: &brush_core::Shell<SE>,
    name: &str,
) -> Option<String> {
    if shell.is_keyword(name) {
        return Some(String::from("keyword"));
    }
    if let Some(a) = shell.aliases().get(name) {
        return Some(format!("alias for {a}"));
    }
    if shell.funcs().get(name).is_some() {
        return Some(String::from("function"));
    }
    if let Some(b) = shell.builtins().get(name) {
        let text = b
            .content(
                name,
                brush_core::builtins::ContentType::ShortDescription,
                &brush_core::builtins::ContentOptions::default(),
            )
            .ok()?;
        let text = text.trim();
        let text = text.strip_prefix(&format!("{name} - ")).unwrap_or(text);
        return Some(if text.is_empty() { String::from("builtin") } else { text.to_owned() });
    }
    let path = shell.find_first_executable_in_path(name)?;
    Some(format!("in {}", shell.tilde_shorten(path.parent()?.to_string_lossy().into_owned())))
}

/// Flags with descriptions, from a completion file: one per line,
/// `-f --flag  description` (names, then two or more spaces or a tab, then
/// the description); `#` starts a comment.
#[must_use]
pub fn parse_flags(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let split = line.find('\t').or_else(|| line.find("  ")).unwrap_or(line.len());
        let (names, desc) = line.split_at(split);
        for name in names.split_whitespace() {
            out.push((name.to_owned(), desc.trim().to_owned()));
        }
    }
    out
}

/// Flags Fude's own builtins describe. (Sumi's tools will generate theirs from
/// their argument parsers.)
fn builtin_flags(command: &str) -> &'static str {
    match command {
        "always" => "-r\tremove the rules for these commands\n",
        "only" | "reach" => "--\tthe command follows\n",
        _ => "",
    }
}

/// Where completion files live: `$FUDE_COMPLETIONS`, else
/// `$XDG_CONFIG_HOME/fude/completions`, else `~/.config/fude/completions`.
#[must_use]
pub fn completions_dir() -> Option<std::path::PathBuf> {
    if let Some(d) = std::env::var_os("FUDE_COMPLETIONS") {
        return Some(d.into());
    }
    crate::config::config_dir().map(|d| d.join("completions"))
}

/// Adds descriptions to `list` (the completions of `line` at `pos`): command
/// names say what they are; flags get theirs from the command's completion file
/// in `dir` (and flags from the file that brush didn't offer are added).
pub fn describe<SE: brush_core::ShellExtensions>(
    shell: &brush_core::Shell<SE>,
    line: &str,
    pos: usize,
    list: &mut Vec<reedline::Suggestion>,
    dir: Option<&std::path::Path>,
) {
    let stage = crate::stages::stage_at(line, pos);
    let (index, token_range) = match &stage {
        None => (0, pos..pos),
        Some(st) => match st.spans.iter().position(|r| r.start <= pos && pos <= r.end) {
            Some(i) => (i, st.spans[i].clone()),
            None => (st.spans.iter().filter(|r| r.end < pos).count(), pos..pos),
        },
    };
    if index == 0 {
        for s in list.iter_mut() {
            if s.description.is_none() {
                s.description = command_description(shell, &s.value);
            }
        }
        return;
    }
    let Some(st) = stage else { return };
    let token = &line[token_range.clone()];
    if !token.starts_with('-') {
        return;
    }
    let command = std::path::Path::new(&st.words[0])
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&st.words[0])
        .to_owned();
    let mut text = builtin_flags(&command).to_owned();
    if let Some(d) = dir
        && let Ok(t) = std::fs::read_to_string(d.join(&command))
    {
        text.push_str(&t);
    }
    for (flag, desc) in parse_flags(&text) {
        if !flag.starts_with(token) {
            continue;
        }
        let desc = (!desc.is_empty()).then_some(desc);
        match list.iter_mut().find(|s| s.value == flag) {
            Some(s) => {
                if s.description.is_none() {
                    s.description = desc;
                }
            }
            None => list.push(reedline::Suggestion {
                value: flag,
                description: desc,
                style: None,
                extra: None,
                span: reedline::Span { start: token_range.start, end: token_range.end },
                match_indices: None,
                display_override: None,
                append_whitespace: true,
            }),
        }
    }
}
