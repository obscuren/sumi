//! The shell's state as shell text, for an `&` list run in a Fude of its own (phase 7.6 Task
//! 5d, spec §5.5.3, invariant P3): Fude writes it ([`write`]), starts `fude --list` with it and
//! the list, and that Fude applies it ([`apply`]) before it runs the list. So `{ …; } &`,
//! `f &` and `a && b &` have a process, and a pid, from their first moment.
//!
//! **What it carries,** in this order, each a unit of its own ([`UNIT_END`] after each):
//!
//! 1. The options that change how text is read (`extglob`, `posix`), so the functions below
//!    parse as they did.
//! 2. The working directory (`builtin cd`).
//! 3. Every variable `declare -p` lists whose name is a shell name, with its attributes (readonly stays readonly,
//!    exported, integer, arrays with their keys, namerefs, case), as `declare -p` writes it
//!    (an associative array's keys as `$'…'`: brush reads `["]"]` back as another key); one
//!    declared without a value is unset first, and a variable a new shell sets itself
//!    ([`DEFAULT_VARIABLES`]) that this shell has unset is unset. A local of the function
//!    the list was started in becomes a global. Left out: what the new shell has of its own
//!    ([`OWN_VARIABLES`]: `$BASHPID`, `$PPID`, `$UID`, `$LINENO`, …) and the values a shell
//!    computes as they are read (`$RANDOM`, `$SECONDS`, …).
//! 4. The positional parameters (`set --`).
//! 5. The signals the shell ignores (`trap -- '' SIG`). Not its other traps: as bash's
//!    subshell, the list's Fude resets a caught signal (the shell's `EXIT` trap is not run
//!    again when the list ends).
//! 6. The functions, as `declare -f` writes them, each one exported again if it was.
//! 7. The aliases (`alias`), after the functions, so no alias changes a line above; each as
//!    one quoted word, name and value.
//! 8. Every `set -o` and `shopt` option, on or off, last, so `set -e`, `set -u`, `set -x` or
//!    `set -n` do not act on the prelude itself; not those only an interactive shell has
//!    ([`INTERACTIVE_OPTIONS`]).
//!
//! Fude's launcher puts its `profile`s and `always` rules before all of it ([`policy_text`]),
//! so a program the list starts is narrowed as one the shell starts would be; if one of them
//! fails in the list's Fude, the list does not run (status 126, [`POLICY_FAILED`]: the
//! narrowing fails closed; final fix wave, T5d m3).
//!
//! The new Fude has no function and no alias when the prelude starts (brush leaves the
//! exported functions out of its environment); after the functions, each line runs its builtin
//! with `builtin`, so a function named `alias`, `set` or `shopt` changes nothing; while a
//! function or an alias named `builtin` exists, which would run there instead, the list runs
//! inside the shell ([`Unsupported`]; final fix wave, T5d re-review). Not carried: the umask (a process's own: on Unix the new process inherits
//! it, and Sumi has none), the directory stack (`pushd`), `$0`, and the coprocesses.
//!
//! **Names are data** (review of Task 5d, I2): brush takes any name from its environment
//! (`x;cmd`, `$(cmd)`) and its `alias` any alias name, so a variable whose name is not a shell
//! name is left out (an exported one still reaches the new Fude through the environment), and
//! an alias is written as one quoted word. Values, keys, positional parameters and the
//! directory are quoted words (`$'…'` for control characters).
//!
//! **What cannot be carried** makes the list run as a task of the shell's own, as before 5d,
//! with a line saying why ([`Unsupported`]; a function's line the launcher shows once): an
//! open coprocess (its pipes are the shell's); a function or a list with a here-document
//! (brush-parser's `Display` writes its body where the line goes on, and its closing word
//! with its quotes), or with anything else the parser does not write back as it read it; and a
//! NUL anywhere in the state (brush reads `$'\0'` back as a string's end, and the units are
//! split at NULs). The check is a round trip of the text through the parser ([`comes_back`]):
//! it shows that the text is stable, not that it means what was typed (brush-parser's AST has
//! no equality outside its tests); the failures known are those that grow the text at each
//! pass. Brush patch 20 made a compound command's redirections (`{ …; } > log 2>&1`) and
//! quoted text over several lines come back.

use std::fmt;
use std::io::Write as _;

use brush_core::env::EnvironmentLookup;
use brush_core::escape::{self, QuoteMode};
use brush_core::jobs::JobState;
use brush_core::namedoptions::{self, ShellOptionKind};
use brush_core::parser::ast;
use brush_core::variables::FormatStyle;
use brush_core::{Shell, ShellExtensions, ShellValue};

/// What ends each unit of a prelude: shell text cannot hold it (`declare -p` writes a NUL in a
/// value as `$'\0'`, a function's text has none).
pub const UNIT_END: char = '\0';

/// The variables a shell has of its own, which a prelude does not carry: the new shell's are
/// its own (`$BASHPID`, `$PPID`, `$UID`, `$EUID`), are set by the shell from its state
/// (`$SHELLOPTS`, `$BASHOPTS`), are read-only from its start (`$BASH_VERSINFO`), or tell where
/// the shell is in its text (`$LINENO`, `$_`).
pub const OWN_VARIABLES: [&str; 24] = [
    "_",
    "BASHOPTS",
    "BASHPID",
    "BASH_ALIASES",
    "BASH_ARGC",
    "BASH_ARGV",
    "BASH_ARGV0",
    "BASH_CMDS",
    "BASH_COMMAND",
    "BASH_LINENO",
    "BASH_SOURCE",
    "BASH_SUBSHELL",
    "BASH_VERSINFO",
    "DIRSTACK",
    "EPOCHREALTIME",
    "EPOCHSECONDS",
    "EUID",
    "FUNCNAME",
    "GROUPS",
    "HISTCMD",
    "LINENO",
    "PIPESTATUS",
    "PPID",
    "UID",
];

/// The variables a new shell sets itself that a prelude carries: one this shell has unset is
/// unset there too.
pub const DEFAULT_VARIABLES: [&str; 20] = [
    "BASH",
    "BASH_VERSION",
    "BRUSH_VERSION",
    "COMP_WORDBREAKS",
    "HISTFILE",
    "HOSTNAME",
    "HOSTTYPE",
    "IFS",
    "MACHTYPE",
    "OLDPWD",
    "OPTERR",
    "OPTIND",
    "OSTYPE",
    "PATH",
    "PS1",
    "PS2",
    "PS4",
    "PWD",
    "SHELL",
    "SHLVL",
];

/// The options only an interactive shell has, or that cannot be set: a list's Fude is not
/// interactive, as bash's subshell of an interactive shell is not (no job control, no history,
/// no line editing).
pub const INTERACTIVE_OPTIONS: [&str; 7] = [
    "emacs",
    "histexpand",
    "history",
    "monitor",
    "vi",
    "login_shell",
    "restricted_shell",
];

/// The options that change how text is read: set first, so the functions parse as they did.
const PARSER_OPTIONS: [(ShellOptionKind, &str); 2] = [
    (ShellOptionKind::Shopt, "extglob"),
    (ShellOptionKind::SetO, "posix"),
];

/// Why an `&` list runs inside the shell, as a task without a pid: the end of the line Fude
/// shows (`fude: the list runs inside this shell: a coprocess is open`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unsupported {
    /// Why.
    pub cause: String,
    /// The function it is about, if it is about one: the shell shows its line once.
    pub function: Option<String>,
}

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the list runs inside this shell: {}", self.cause)
    }
}

impl Unsupported {
    /// For `cause`.
    #[must_use]
    pub fn new(cause: impl Into<String>) -> Self {
        Self {
            cause: cause.into(),
            function: None,
        }
    }

    /// For the function `name`: `NAME: CAUSE`.
    #[must_use]
    pub fn function(name: &str, cause: &str) -> Self {
        Self {
            cause: format!("{name}: {cause}"),
            function: Some(name.to_owned()),
        }
    }

    /// The line Fude shows, without its newline: `fude: the list runs inside this shell: …`.
    #[must_use]
    pub fn line(&self) -> String {
        format!("fude: {self}")
    }
}

/// `s` as one shell word.
fn quoted(s: &str) -> String {
    escape::force_quote(s, QuoteMode::SingleQuote)
}

/// An associative array's key as one word brush reads back as that key: `$'…'`, every ASCII
/// character but a letter, a digit and `_` as `\xHH`.
fn key_word(key: &str) -> String {
    let mut word = String::from("$'");
    for c in key.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii() {
            word.push(c);
        } else {
            word.push_str(&format!("\\x{:02x}", u32::from(c)));
        }
    }
    word.push('\'');
    word
}

/// Whether `text`, read by `shell`'s parser and written again as `write_back` does, is the
/// same text: brush can then carry it as text (see the module's notes).
fn comes_back<SE: ShellExtensions>(
    shell: &Shell<SE>,
    text: &str,
    write_back: impl Fn(&ast::AndOrList) -> Option<String>,
) -> bool {
    let Ok(program) = shell.parse_string(text) else {
        return false;
    };
    let [command] = program.complete_commands.as_slice() else {
        return false;
    };
    let [ast::CompoundListItem(list, _)] = command.0.as_slice() else {
        return false;
    };
    write_back(list).is_some_and(|again| again == text)
}

/// Why brush cannot carry `text` (a function or a list as brush-parser's `Display` wrote it)
/// as text: a here-document (brush writes its body where the line goes on, and its closing
/// word with its quotes), or what else its `Display` does not write back.
fn cause(text: &str) -> &'static str {
    let here_document = match brush_parser::tokenize_str(text) {
        Ok(tokens) => tokens.iter().any(|token| {
            matches!(token, brush_parser::Token::Operator(op, _) if op == "<<" || op == "<<-")
        }),
        Err(e) => matches!(
            e,
            brush_parser::TokenizerError::UnterminatedHereDocuments(..)
                | brush_parser::TokenizerError::MissingHereTagForDocumentBody
                | brush_parser::TokenizerError::MissingHereTag(_)
                | brush_parser::TokenizerError::MissingHereTagAtEndOfInput
        ),
    };
    if here_document {
        "a here-document cannot be passed on yet"
    } else {
        "brush cannot write it back as shell text"
    }
}

/// Whether the `&` list `text` can run in a Fude of its own: brush writes it back as it read it.
///
/// # Errors
///
/// [`Unsupported`] when it cannot.
pub fn carries_list<SE: ShellExtensions>(shell: &Shell<SE>, text: &str) -> Result<(), Unsupported> {
    if comes_back(shell, text, |list| Some(list.to_string())) {
        Ok(())
    } else {
        Err(Unsupported::new(cause(text)))
    }
}

/// A function's text, as `declare -f` writes it, if brush reads it back as the same; else
/// why not, for the function `name`.
fn function_text<SE: ShellExtensions>(
    shell: &Shell<SE>,
    name: &str,
    definition: &ast::FunctionDefinition,
) -> Result<String, Unsupported> {
    let text = definition.to_string();
    if text.contains(UNIT_END) {
        return Err(Unsupported::function(name, "it holds a NUL"));
    }
    if comes_back(shell, &text, |list| match list.first.seq.as_slice() {
        [ast::Command::Function(again)] if list.additional.is_empty() => Some(again.to_string()),
        _ => None,
    }) {
        Ok(text)
    } else {
        Err(Unsupported::function(name, cause(&text)))
    }
}

/// The shell's state as shell text (see the module's notes): the units, each ended by
/// [`UNIT_END`].
///
/// # Errors
///
/// [`Unsupported`] while a coprocess is open, or for a function brush cannot write as text.
pub fn write<SE: ShellExtensions>(shell: &Shell<SE>) -> Result<String, Unsupported> {
    let coprocess_open =
        shell.jobs().jobs.iter().any(|job| {
            job.command_line.starts_with("coproc ") && !matches!(job.state, JobState::Done)
        });
    if coprocess_open {
        return Err(Unsupported::new("a coprocess is open"));
    }
    // After the functions each unit runs its builtin as `builtin …`: one named `builtin`
    // would run there instead, and an alias so named once `expand_aliases` is set (final fix
    // wave, T5d re-review).
    if shell.funcs().get("builtin").is_some() {
        return Err(Unsupported::function(
            "builtin",
            "a function named builtin would run in the prelude's place",
        ));
    }
    if shell.aliases().contains_key("builtin") {
        return Err(Unsupported::new(
            "an alias named builtin would run in the prelude's place",
        ));
    }
    let mut units: Vec<String> = Vec::new();
    let options = shell.options();

    // 1. How text is read.
    for (kind, name) in PARSER_OPTIONS {
        if let Some(option) = namedoptions::options(kind).get(name) {
            units.push(option_line(kind, name, option.get(options)));
        }
    }

    // 2. The working directory.
    units.push(format!(
        "builtin cd -- {}",
        quoted(&shell.working_dir().to_string_lossy())
    ));

    // 3. The variables, as `declare -p` writes them.
    let mut variables: Vec<_> = shell
        .env()
        .iter_using_policy(EnvironmentLookup::Anywhere)
        .filter(|(name, variable)| {
            // A name that is not a shell name is data, never written as code: brush takes any
            // name from its environment (`x;cmd`, `$(cmd)`), bash none of them. An exported one
            // still reaches the list's Fude through the environment.
            brush_core::env::valid_variable_name(name)
                && variable.is_enumerable()
                && !OWN_VARIABLES.contains(&name.as_str())
                && !matches!(variable.value(), ShellValue::Dynamic { .. })
        })
        .collect();
    variables.sort_by(|a, b| a.0.cmp(b.0));
    for (name, variable) in variables {
        // brush keeps a NUL in a value (`printf -v`), but reads `$'\0'` back as the end of
        // the string, as bash does.
        let holds_nul = match variable.value() {
            ShellValue::String(s) => s.contains(UNIT_END),
            ShellValue::IndexedArray(values) => values.values().any(|v| v.contains(UNIT_END)),
            ShellValue::AssociativeArray(pairs) => pairs
                .iter()
                .any(|(k, v)| k.contains(UNIT_END) || v.contains(UNIT_END)),
            _ => false,
        };
        if holds_nul {
            return Err(Unsupported::new(format!("the variable {name} holds a NUL")));
        }
        let mut flags = variable.attribute_flags(shell);
        if flags.is_empty() {
            flags.push('-');
        }
        units.push(match variable.value() {
            // Declared without a value: whatever the new shell has under the name goes first
            // (`cd` above set `OLDPWD`).
            ShellValue::Unset(_) => format!("builtin unset -v {name}; declare -{flags} {name}"),
            // brush reads `["]"]=…` back as another key: every key as `$'…'`, its signs as
            // `\xHH`.
            ShellValue::AssociativeArray(pairs) => {
                let pairs: Vec<String> = pairs
                    .iter()
                    .map(|(key, value)| format!("[{}]={}", key_word(key), quoted(value)))
                    .collect();
                format!("declare -{flags} {name}=({})", pairs.join(" "))
            }
            value => format!(
                "declare -{flags} {name}={}",
                value
                    .format(FormatStyle::DeclarePrint, shell)
                    .map_err(|e| Unsupported::new(format!("the variable {name}: {e}")))?
            ),
        });
    }
    // The shell's own defaults that this shell has unset.
    for name in DEFAULT_VARIABLES {
        if shell.env().get(name).is_none() {
            units.push(format!("builtin unset -v {name}"));
        }
    }

    // 4. The positional parameters.
    if shell
        .current_shell_args()
        .iter()
        .any(|a| a.contains(UNIT_END))
    {
        return Err(Unsupported::new("a positional parameter holds a NUL"));
    }
    let args: Vec<String> = shell
        .current_shell_args()
        .iter()
        .map(|a| quoted(a))
        .collect();
    units.push(
        format!("builtin set -- {}", args.join(" "))
            .trim_end()
            .to_owned(),
    );

    // 5. The ignored signals: bash's subshell keeps a signal ignored, and resets a caught one
    // (an `EXIT` trap is the shell's, not the list's).
    let mut ignored: Vec<String> = shell
        .traps()
        .iter_handlers()
        .filter(|(_, handler)| handler.command.is_empty())
        .map(|(signal, _)| signal.to_string())
        .collect();
    ignored.sort();
    for signal in ignored {
        units.push(format!("builtin trap -- '' {signal}"));
    }

    // 6. The functions, each exported again if it was.
    let mut functions: Vec<_> = shell.funcs().iter().collect();
    functions.sort_by(|a, b| a.0.cmp(b.0));
    for (name, registration) in functions {
        units.push(function_text(shell, name, registration.definition())?);
        if registration.is_exported() {
            units.push(format!("builtin declare -fx -- {}", quoted(name)));
        }
    }

    // 7. The aliases.
    let mut aliases: Vec<_> = shell.aliases().iter().collect();
    aliases.sort();
    for (name, value) in aliases {
        if name.contains(UNIT_END) || value.contains(UNIT_END) {
            return Err(Unsupported::new(format!(
                "the alias {} holds a NUL",
                name.replace(UNIT_END, "\\0")
            )));
        }
        // One quoted word, name and value: brush's `alias` takes any name (`a;cmd`, `$(cmd)`).
        units.push(format!(
            "builtin alias -- {}",
            quoted(&format!("{name}={value}"))
        ));
    }

    // 8. The options, last.
    for kind in [ShellOptionKind::SetO, ShellOptionKind::Shopt] {
        let mut all: Vec<_> = namedoptions::options(kind)
            .iter()
            .filter(|o| !INTERACTIVE_OPTIONS.contains(&o.name))
            .collect();
        all.sort_by_key(|o| o.name);
        for option in all {
            units.push(option_line(
                kind,
                option.name,
                option.definition.get(options),
            ));
        }
    }

    joined(&units)
}

/// `units`, each ended by [`UNIT_END`].
///
/// # Errors
///
/// [`Unsupported`] if one holds a NUL: it would be cut in two where the units are split, and
/// what follows the NUL run as a unit of its own.
fn joined(units: &[String]) -> Result<String, Unsupported> {
    let mut text = String::new();
    for unit in units {
        if unit.contains(UNIT_END) {
            return Err(Unsupported::new("the shell's state holds a NUL"));
        }
        text.push_str(unit);
        text.push(UNIT_END);
    }
    Ok(text)
}

/// The line that sets option `name` of `kind` on or off.
fn option_line(kind: ShellOptionKind, name: &str, on: bool) -> String {
    match kind {
        ShellOptionKind::Shopt => format!("builtin shopt {} {name}", if on { "-s" } else { "-u" }),
        _ => format!("builtin set {} {name}", if on { "-o" } else { "+o" }),
    }
}

/// Fude's `profile`s and `always` rules as units, which Fude's launcher
/// ([`crate::launcher::FudeLauncher`]) puts before a prelude: they run before any function or
/// alias of the shell's is defined, and before its options are set.
///
/// # Errors
///
/// [`Unsupported`] if a word holds a NUL.
pub fn policy_text(policy: &crate::narrow::Policy) -> Result<String, Unsupported> {
    let words = |items: &[String]| {
        items
            .iter()
            .map(|w| crate::narrow::quote(w))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut units = Vec::new();
    for (name, items) in policy.profiles() {
        units.push(format!(
            "builtin profile {} = {}",
            crate::narrow::quote(name),
            words(items)
        ));
    }
    for rule in policy.rules() {
        units.push(format!(
            "builtin always {} = {}",
            words(&rule.commands),
            words(&rule.items)
        ));
    }
    joined(&units)
}

/// What the launcher of a shell gives brush for an `&` list (`list_prelude`): the prelude, or
/// why the list stays in the shell.
///
/// # Errors
///
/// [`Unsupported`], from [`write`] or [`carries_list`].
pub fn for_list<SE: ShellExtensions>(shell: &Shell<SE>, list: &str) -> Result<String, Unsupported> {
    carries_list(shell, list)?;
    write(shell)
}

/// The line `fude --list` shows when a policy unit failed: the list does not run (status
/// [`POLICY_FAILED_STATUS`]).
pub const POLICY_FAILED: &str = "fude: --list: the policy could not be set; the list does not run";

/// The status of a list whose policy could not be set (bash's "cannot execute").
pub const POLICY_FAILED_STATUS: u8 = 126;

/// Whether `unit` is one of the policy's ([`policy_text`]).
fn is_policy_unit(unit: &str) -> bool {
    unit.starts_with("builtin profile ") || unit.starts_with("builtin always ")
}

/// Applies `text` (the policy, then a prelude [`write`] wrote) to `shell`: runs each unit in
/// turn, so the options of the first are set before the functions are read. A unit that fails
/// says so on the shell's stderr, and the next one runs; but a policy unit ([`policy_text`])
/// that fails or ends with a status other than 0 stops it, so that no program of the list
/// runs un-narrowed (final fix wave, T5d m3; the narrowing fails closed).
///
/// # Errors
///
/// [`POLICY_FAILED`] when a policy unit failed.
pub async fn apply<SE: ShellExtensions>(
    shell: &mut Shell<SE>,
    text: &str,
) -> Result<(), &'static str> {
    let source = brush_core::SourceInfo::from("prelude");
    for unit in text.split_terminator(UNIT_END) {
        let params = shell.default_exec_params();
        let ran = shell.run_string(unit.to_owned(), &source, &params).await;
        let failed = match &ran {
            Ok(result) => u8::from(result.exit_code) != 0,
            Err(e) => {
                let _ = shell.display_error(&mut params.stderr(shell), e);
                true
            }
        };
        if failed && is_policy_unit(unit) {
            return Err(POLICY_FAILED);
        }
    }
    Ok(())
}

/// What `fude --list` reads on its `list` (phase 7.6 Task 5d): `LEN\n`, a prelude of `LEN`
/// bytes and the list ([`super::launcher::Launcher::launch_list`]). Applies the prelude to
/// `shell` and runs the list as `fude -c` runs its commands (its `EXIT` trap included): the
/// list's status.
///
/// # Errors
///
/// The line to show when `text` is not whole (the shell that wrote it is gone, or it is not
/// such a text).
pub async fn run_list<SE: ShellExtensions>(
    shell: &mut Shell<SE>,
    text: &str,
) -> Result<u8, String> {
    let torn = || String::from("fude: --list: the list did not come whole");
    let (len, rest) = text.split_once('\n').ok_or_else(torn)?;
    let len: usize = len.parse().map_err(|_| torn())?;
    if len > rest.len() || !rest.is_char_boundary(len) {
        return Err(torn());
    }
    let (prelude, list) = rest.split_at(len);
    if let Err(line) = apply(shell, prelude).await {
        let params = shell.default_exec_params();
        let _ = writeln!(params.stderr(shell), "{line}");
        return Ok(POLICY_FAILED_STATUS);
    }
    match shell.run_dash_c_command(list).await {
        Ok(result) => Ok(u8::from(result.exit_code)),
        Err(e) => {
            let params = shell.default_exec_params();
            let _ = shell.display_error(&mut params.stderr(shell), &e);
            Ok(1)
        }
    }
}
