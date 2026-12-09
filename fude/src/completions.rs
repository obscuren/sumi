//! The tools' completion files in brush's own completion (plan 7e Task 5, ruling T5-I1).
//!
//! A completion file (`/boot/share/fude/completions/<command>`, which xtask writes from each
//! tool's argument parser, or the user's own in `~/.config/fude/completions`, which wins) lists
//! a command's flags, one line each: `-n --lines  description`. On the Mac Fude's editor reads
//! them with their descriptions ([`crate::editor::complete`]); on Sumi the editor is brush's own,
//! whose Tab is brush's completion, so an interactive Fude gives each command that has a file a
//! completion spec ([`register`]): the function [`FUNCTION`], which runs the builtin [`BUILTIN`].
//! On the first Tab after such a command it reads the file; from then on a word that starts with
//! `-` completes to its flags (without descriptions: the editor shows none). Any other word
//! completes as before, to file names (the spec's `-o default`), so `ls <Tab>` still offers
//! files. A user's own `complete` for the command, in the init file, replaces the spec.

use std::collections::{BTreeSet, HashMap};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use brush_core::builtins::{
    self, ContentOptions, ContentType, Invocation, Registration, UsageError,
};
use brush_core::completion::{CompleteOption, Spec, SpecName};
use brush_core::{ExecutionContext, ExecutionResult, Shell, ShellExtensions, env, variables};

/// The completion function each command with a file gets (`complete -o default -F`).
pub const FUNCTION: &str = "_fude_flags";

/// The builtin [`FUNCTION`] runs: `fude-flags COMMAND WORD` sets `COMPREPLY` to COMMAND's flags
/// that start with WORD.
pub const BUILTIN: &str = "fude-flags";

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
        let split = line
            .find('\t')
            .or_else(|| line.find("  "))
            .unwrap_or(line.len());
        let (names, desc) = line.split_at(split);
        for name in names.split_whitespace() {
            out.push((name.to_owned(), desc.trim().to_owned()));
        }
    }
    out
}

/// The completion folders, as `shell` has `FUDE_COMPLETIONS` ([`crate::config::completion_dirs`]).
#[must_use]
pub fn dirs<SE: ShellExtensions>(shell: &Shell<SE>) -> Vec<PathBuf> {
    let user = shell
        .env_str("FUDE_COMPLETIONS")
        .map(|d| PathBuf::from(d.as_ref()));
    crate::config::completion_dirs_with(user)
}

/// Gives each command with a completion file in [`dirs`] the spec `complete -o default -F
/// _fude_flags` (unless it has one), and defines [`FUNCTION`]. Only the folders are listed: the
/// files are read on the first Tab.
///
/// # Errors
///
/// If brush cannot define the function.
pub fn register<SE: ShellExtensions>(shell: &mut Shell<SE>) -> Result<(), brush_core::Error> {
    let mut names = BTreeSet::new();
    for dir in dirs(shell) {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if let Ok(name) = entry.file_name().into_string()
                && !name.starts_with('.')
            {
                names.insert(name);
            }
        }
    }
    if names.is_empty() {
        return Ok(());
    }
    shell.define_func_from_str(FUNCTION, &format!("() {{ {BUILTIN} \"$1\" \"$2\"; }}"))?;
    let config = shell.completion_config_mut();
    for name in &names {
        if config.get(SpecName::Command(name)).is_none() {
            let spec = Spec {
                options: [CompleteOption::Default].into_iter().collect(),
                function_name: Some(FUNCTION.to_owned()),
                ..Spec::default()
            };
            config.set(SpecName::Command(name), spec);
        }
    }
    Ok(())
}

/// The flags of each completion file read so far, by its path: a file is read once, on the
/// first Tab that needs it.
static READ: Mutex<Option<HashMap<PathBuf, Arc<[String]>>>> = Mutex::new(None);

/// `command`'s flags, from the first of `dirs` that has its file (none if none has).
fn flags(dirs: &[PathBuf], command: &str) -> Arc<[String]> {
    let Some(path) = dirs.iter().map(|d| d.join(command)).find(|p| p.is_file()) else {
        return Arc::from(Vec::new());
    };
    let mut read = READ
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    read.get_or_insert_with(HashMap::new)
        .entry(path)
        .or_insert_with_key(|path| {
            let text = std::fs::read_to_string(path).unwrap_or_default();
            parse_flags(&text)
                .into_iter()
                .map(|(flag, _)| flag)
                .collect()
        })
        .clone()
}

/// `fude-flags COMMAND WORD`: the builtin behind [`FUNCTION`].
pub struct FlagsCommand {
    args: Vec<String>,
}

impl builtins::ParseArgs for FlagsCommand {
    fn content(
        name: &str,
        content_type: ContentType,
        _options: &ContentOptions,
    ) -> Result<String, brush_core::Error> {
        let usage = format!("{name} COMMAND WORD");
        let short = "Complete WORD to COMMAND's flags from its completion file.";
        Ok(match content_type {
            ContentType::DetailedHelp | ContentType::ManPage => format!(
                "{usage}\n\nSets COMPREPLY to the flags in COMMAND's completion file that start \
                 with WORD (Fude's completion of a command's flags). Status 1 if WORD does not \
                 start with -.\n"
            ),
            ContentType::ShortUsage => format!("{usage}\n"),
            ContentType::ShortDescription => format!("{name} - {short}\n"),
        })
    }

    fn parse(invocation: Invocation<'_>) -> Result<Self, UsageError> {
        Ok(Self {
            args: invocation
                .into_args()
                .iter()
                .map(ToString::to_string)
                .collect(),
        })
    }
}

impl<SE: ShellExtensions> builtins::Builtin<SE> for FlagsCommand {
    type Error = brush_core::Error;

    async fn execute(
        self,
        context: ExecutionContext<'_, SE>,
    ) -> Result<ExecutionResult, Self::Error> {
        let [command, word] = self.args.as_slice() else {
            writeln!(context.stderr(), "usage: {BUILTIN} COMMAND WORD")?;
            return Ok(ExecutionResult::new(2));
        };
        if !word.starts_with('-') {
            return Ok(ExecutionResult::new(1));
        }
        // `/boot/bin/ls -` completes as `ls -`.
        let command = Path::new(command)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(command);
        let dirs = dirs(context.shell);
        let found: Vec<String> = flags(&dirs, command)
            .iter()
            .filter(|f| f.starts_with(word.as_str()))
            .cloned()
            .collect();
        context.shell.env_mut().update_or_add(
            "COMPREPLY",
            variables::ShellValueLiteral::from(found),
            |_| Ok(()),
            env::EnvironmentLookup::Anywhere,
            env::EnvironmentScope::Global,
        )?;
        Ok(ExecutionResult::new(0))
    }
}

/// The builtin's registration, for every Fude shell.
#[must_use]
pub fn registration<SE: ShellExtensions>() -> (String, Registration<SE>) {
    (BUILTIN.to_owned(), Registration::of::<FlagsCommand>())
}
