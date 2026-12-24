//! `sumi-args`: the command-line parser of Sumi's tools (consoles spec §14.1, §23; plan 7e
//! Task 5).
//!
//! A tool describes its flags once, as a `const` [`Spec`]; the same `Spec` parses its
//! arguments ([`Spec::parse`], or [`Spec::args`] for the process's own), prints its `--help`
//! ([`Spec::help`]) and writes Fude's completion file for it ([`Spec::completion`]), so the
//! completions can never offer a flag the tool refuses (Review Focus 5).
//!
//! The command line, as GNU tools read it:
//! - `-abc` is `-a -b -c`; a short flag that takes a value takes the rest of its word (`-n5`)
//!   or, if that is empty, the next word (`-n 5`), whatever it starts with;
//! - a spec with a [`Spec::number_flag`] reads `-5` as that flag with the value 5 (`head -5`);
//! - `--long=value` or `--long value`; long names are matched whole;
//! - `--` ends the flags: every word after it is an operand; `-` alone is an operand
//!   (standard input, by convention);
//! - flags and operands may come in any order (`ls /tmp -l`), except for a tool that runs a
//!   command (`env`, `sudo`): it reads its flags only up to its first operand, and that word
//!   and every one after it are the command's ([`Spec::parse_until_operand`]);
//! - `--help` is every tool's: [`Usage::Help`].

use std::fmt::Write as _;

/// One flag: `-n`, `--lines`, or both; with a value or without.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flag {
    /// The one-letter name (`-n`), if it has one.
    pub short: Option<char>,
    /// The long name without its dashes (`lines` for `--lines`); empty if it has none.
    pub long: &'static str,
    /// The value's name in the help (`NUM`), if it takes one.
    pub value: Option<&'static str>,
    /// What it does, in a few words (one line).
    pub about: &'static str,
}

impl Flag {
    /// Whether `name` is one of its names, without dashes (`n` or `lines`).
    fn is(&self, name: &str) -> bool {
        (!self.long.is_empty() && self.long == name)
            || self.short.is_some_and(|c| {
                let mut buf = [0u8; 4];
                c.encode_utf8(&mut buf) == name
            })
    }
}

/// A tool's command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spec {
    /// The tool's name.
    pub name: &'static str,
    /// What it does, in a sentence.
    pub about: &'static str,
    /// Command syntax and one description per row. With commands, operands include option placement.
    pub commands: &'static [(&'static str, &'static str)],
    /// Its flags (`--help` is every tool's and is not listed).
    pub flags: &'static [Flag],
    /// Its operands as the help shows them (`[FILE]...`).
    pub operands: &'static str,
    /// The long name of the flag a bare number stands for (`Some("lines")`: `head -5` is
    /// `head -n 5`), if the tool has one (phase 7.6 Task 6). A word of a dash and digits only
    /// (`-5`) is that flag's value; for a spec with none it is an unknown option, as before.
    pub number_flag: Option<&'static str>,
}

/// Why a command line was not parsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Usage {
    /// `--help` was given.
    Help,
    /// The command line is wrong: what is wrong with it. It holds words as they were given, so
    /// it is shown by [`Spec::usage_text`].
    Error(String),
}

/// A parsed command line: the flags given, in order, and the operands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Parsed {
    found: Vec<(&'static Flag, Option<String>)>,
    /// The operands, in order.
    pub operands: Vec<String>,
}

/// `--help`'s line in the help and the completion file.
const HELP_ABOUT: &str = "show this help";

impl Spec {
    /// Parses `args` (the arguments after the program's name).
    ///
    /// # Errors
    ///
    /// [`Usage::Help`] for `--help` (before any `--`), [`Usage::Error`] for anything the spec
    /// does not accept.
    pub fn parse(&self, args: impl Iterator<Item = String>) -> Result<Parsed, Usage> {
        self.parse_as(args, false)
    }

    /// Parses `args` as [`Spec::parse`] does up to the first operand, which ends the flags
    /// (ruling T5-C7): it and every word after it are operands, whatever they look like (`env
    /// FOO=1 ls -l`, `sudo ls --help`).
    ///
    /// # Errors
    ///
    /// As [`Spec::parse`], for the words before the first operand.
    pub fn parse_until_operand(&self, args: impl Iterator<Item = String>) -> Result<Parsed, Usage> {
        self.parse_as(args, true)
    }

    /// [`Spec::parse`], or with `until_operand` [`Spec::parse_until_operand`].
    fn parse_as(
        &self,
        mut args: impl Iterator<Item = String>,
        until_operand: bool,
    ) -> Result<Parsed, Usage> {
        let mut parsed = Parsed::default();
        let mut help = false;
        let mut error = None;
        while let Some(arg) = args.next() {
            if arg == "--" {
                parsed.operands.extend(args);
                break;
            }
            if arg == "-" || !arg.starts_with('-') {
                parsed.operands.push(arg);
                if until_operand {
                    parsed.operands.extend(args);
                    break;
                }
                continue;
            }
            // `--help` wins over any error, wherever it is.
            let step = if let Some(long) = arg.strip_prefix("--") {
                if long == "help" {
                    help = true;
                    Ok(())
                } else {
                    self.long(long, &mut args, &mut parsed)
                }
            } else if let Some((flag, digits)) = self.number_word(&arg[1..]) {
                parsed.found.push((flag, Some(digits.to_owned())));
                Ok(())
            } else {
                self.shorts(&arg[1..], &mut args, &mut parsed)
            };
            if let Err(e) = step {
                error.get_or_insert(e);
            }
        }
        if help {
            return Err(Usage::Help);
        }
        match error {
            Some(e) => Err(Usage::Error(e)),
            None => Ok(parsed),
        }
    }

    /// The flag `body` (a word without its dash) stands for, and its value, if the spec has a
    /// [`Spec::number_flag`] and `body` is digits only (`5` of `-5`).
    fn number_word<'b>(&self, body: &'b str) -> Option<(&'static Flag, &'b str)> {
        let name = self.number_flag?;
        if body.is_empty() || !body.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let flag = self.flags.iter().find(|f| f.long == name)?;
        Some((flag, body))
    }

    /// One `--name` or `--name=value` word (`long`, without its dashes).
    fn long(
        &self,
        long: &str,
        args: &mut impl Iterator<Item = String>,
        parsed: &mut Parsed,
    ) -> Result<(), String> {
        let (name, inline) = match long.split_once('=') {
            Some((n, v)) => (n, Some(v.to_owned())),
            None => (long, None),
        };
        let flag = self
            .flags
            .iter()
            .find(|f| !f.long.is_empty() && f.long == name)
            .ok_or_else(|| format!("unknown option --{name}"))?;
        let value = match (flag.value, inline) {
            (None, None) => None,
            (None, Some(_)) => return Err(format!("option --{name} takes no value")),
            (Some(_), Some(v)) => Some(v),
            (Some(_), None) => Some(
                args.next()
                    .ok_or_else(|| format!("option --{name} needs a value"))?,
            ),
        };
        parsed.found.push((flag, value));
        Ok(())
    }

    /// One word of short flags (`body`, without its dash).
    fn shorts(
        &self,
        body: &str,
        args: &mut impl Iterator<Item = String>,
        parsed: &mut Parsed,
    ) -> Result<(), String> {
        for (i, c) in body.char_indices() {
            let flag = self
                .flags
                .iter()
                .find(|f| f.short == Some(c))
                .ok_or_else(|| format!("unknown option -{c}"))?;
            if flag.value.is_none() {
                parsed.found.push((flag, None));
                continue;
            }
            let rest = &body[i + c.len_utf8()..];
            let value = if rest.is_empty() {
                args.next()
                    .ok_or_else(|| format!("option -{c} needs a value"))?
            } else {
                rest.to_owned()
            };
            parsed.found.push((flag, Some(value)));
            return Ok(());
        }
        Ok(())
    }

    /// The help's left column for `flag`: `-n, --lines=NUM`, `-b`, `    --dry-run`.
    fn left(flag: &Flag) -> String {
        let mut s = String::new();
        match flag.short {
            Some(c) => s.push_str(&format!("-{c}")),
            None => s.push_str("  "),
        }
        if flag.long.is_empty() {
            if let Some(v) = flag.value {
                let _ = write!(s, " {v}");
            }
            return s;
        }
        s.push_str(if flag.short.is_some() { ", " } else { "  " });
        let _ = write!(s, "--{}", flag.long);
        if let Some(v) = flag.value {
            let _ = write!(s, "={v}");
        }
        s
    }

    /// The usage line: `Usage: head [OPTION]... [FILE]...`.
    #[must_use]
    pub fn usage(&self) -> String {
        let mut s = format!("Usage: {}", self.name);
        if self.commands.is_empty() {
            s.push_str(" [OPTION]...");
        }
        if !self.operands.is_empty() {
            let _ = write!(s, " {}", self.operands);
        }
        s
    }

    // Wrap at word boundaries, keeping continuation lines under the description.
    fn paragraph(out: &mut String, text: &str, indent: usize) {
        for line in text.lines() {
            let mut column = indent;
            for word in line.split_whitespace() {
                let len = word.chars().count();
                if column > indent {
                    if column + 1 + len > 79 {
                        let _ = write!(out, "\n{:indent$}", "");
                        column = indent;
                    } else {
                        out.push(' ');
                        column += 1;
                    }
                }
                out.push_str(word);
                column += len;
            }
            out.push('\n');
        }
    }

    fn table(out: &mut String, title: &str, rows: &[(&str, &str)]) {
        let width = rows
            .iter()
            .map(|(key, _)| key.chars().count())
            .max()
            .unwrap_or_default();
        let _ = writeln!(out, "\n{title}:");
        for (key, description) in rows {
            let _ = write!(out, "  {key:<width$}  ");
            Self::paragraph(out, description, width + 4);
        }
    }

    /// Help and completions share flag definitions. Only help wraps descriptions.
    #[must_use]
    pub fn help(&self) -> String {
        const HELP: Flag = Flag {
            short: None,
            long: "help",
            value: None,
            about: HELP_ABOUT,
        };
        let mut s = format!("{}\n", self.usage());
        Self::paragraph(&mut s, self.about, 0);
        if !self.commands.is_empty() {
            Self::table(&mut s, "Commands", self.commands);
        }
        let labels: Vec<_> = self.flags.iter().chain([&HELP]).map(Self::left).collect();
        let has_short = self.flags.iter().any(|f| f.short.is_some());
        let rows: Vec<_> = labels
            .iter()
            .zip(self.flags.iter().chain([&HELP]))
            .map(|(label, f)| {
                (
                    if has_short {
                        label.as_str()
                    } else {
                        label.trim_start()
                    },
                    f.about,
                )
            })
            .collect();
        Self::table(&mut s, "Options", &rows);
        s
    }

    /// Fude's completion file for the tool (Fude host notes §6): a line a flag, its names
    /// (`-n --lines`), two spaces, what it does; `--help` last.
    #[must_use]
    pub fn completion(&self) -> String {
        let mut s = String::new();
        for f in self.flags {
            let mut names = Vec::new();
            if let Some(c) = f.short {
                names.push(format!("-{c}"));
            }
            if !f.long.is_empty() {
                names.push(format!("--{}", f.long));
            }
            let _ = writeln!(s, "{}  {}", names.join(" "), f.about);
        }
        let _ = writeln!(s, "--help  {HELP_ABOUT}");
        s
    }

    /// The process's own arguments, parsed. On `--help` it prints the help and exits 0; on a
    /// usage error (an argument that is not UTF-8 included) it prints `<tool>: <what>`, the usage line and a pointer to `--help` on
    /// standard error and exits 2.
    #[must_use]
    pub fn args(&self) -> Parsed {
        self.own_args(false)
    }

    /// The process's own arguments, parsed as [`Spec::parse_until_operand`] does; `--help`
    /// and usage errors as in [`Spec::args`].
    #[must_use]
    pub fn args_until_operand(&self) -> Parsed {
        self.own_args(true)
    }

    /// [`Spec::args`], or with `until_operand` [`Spec::args_until_operand`].
    fn own_args(&self, until_operand: bool) -> Parsed {
        let mut args = Vec::new();
        for arg in std::env::args_os().skip(1) {
            match arg.into_string() {
                Ok(a) => args.push(a),
                Err(a) => self.usage_error(&format!("not UTF-8: {}", a.to_string_lossy())),
            }
        }
        match self.parse_as(args.into_iter(), until_operand) {
            Ok(p) => p,
            Err(Usage::Help) => {
                print!("{}", self.help());
                std::process::exit(0);
            }
            Err(Usage::Error(e)) => self.usage_error(&e),
        }
    }

    /// Prints [`Spec::usage_text`] on standard error and exits 2: for a command line the spec
    /// accepts but the tool cannot use (a missing operand, a value that is not a number).
    pub fn usage_error(&self, what: &str) -> ! {
        eprintln!("{}", self.usage_text(what));
        std::process::exit(2);
    }

    /// `<tool>: <what>`, the usage line and a pointer to `--help`. `what` may hold words of the
    /// command line: it is shown through [`safe`], as one line. There is no newline at the end.
    #[must_use]
    pub fn usage_text(&self, what: &str) -> String {
        self.with_usage(&safe(what))
    }

    /// [`Spec::usage_error`] for a `what` that has lines of its own, as `grep`'s from its regex
    /// parser: they stay lines.
    pub fn usage_error_lines(&self, what: &str) -> ! {
        let lines: Vec<String> = what.split('\n').map(safe).collect();
        eprintln!("{}", self.with_usage(&lines.join("\n")));
        std::process::exit(2);
    }

    fn with_usage(&self, what: &str) -> String {
        format!(
            "{}: {what}\n{}\nTry '{} --help' for more.",
            self.name,
            self.usage(),
            self.name
        )
    }
}

/// `s` with every character that could control a terminal, end the line or change the direction
/// of the text written as its code: for words of the command line, and names and texts from a
/// file or another program.
#[must_use]
pub fn safe(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            // Marks, line ends, embeddings and overrides, isolates.
            '\u{61c}'
            | '\u{200e}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => out.extend(c.escape_default()),
            _ if c.is_control() => out.extend(c.escape_default()),
            _ => out.push(c),
        }
    }
    out
}

impl Parsed {
    /// Whether the flag `name` (its short or long name, without dashes) was given.
    #[must_use]
    pub fn has(&self, name: &str) -> bool {
        self.found.iter().any(|(f, _)| f.is(name))
    }

    /// The values of every `name` given, in order.
    pub fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.found
            .iter()
            .filter(move |(f, _)| f.is(name))
            .filter_map(|(_, v)| v.as_deref())
    }

    /// The value of the last `name` given.
    #[must_use]
    pub fn value(&self, name: &str) -> Option<&str> {
        self.found
            .iter()
            .rev()
            .find(|(f, _)| f.is(name))
            .and_then(|(_, v)| v.as_deref())
    }
}
