//! Restore has its own strict grammar. Parse every option before opening
//! a namespace connection or changing terminal modes.
use std::{
    io::{self, IsTerminal, Write},
    process::ExitCode,
};
use sumi_proto::kura::recovery::{AS_COPY, COMBINE, EXACT};
use sumi_recovery::{Id, hex, parse_id, text::safe};
const HELP: &str = "Usage: kura restore PATH [OPTIONS]

Commands:
  PATH                           Browse saved versions in a terminal
  PATH --list                    List every accessible snapshot ID
  PATH --from ID --preview       Show saved text, bytes or folder entries
  PATH --from ID --diff          Compare saved to current
  PATH --from ID --copy          Restore beside the original
  PATH --from ID --replace       Restore in place with undo
  PATH --from ID --merge         Add missing items, keep conflicts
  PATH --result OP               Check a previously submitted operation

Options:
  --to PATH       Choose an unused copy name
  --expect HASH   Require the reviewed replace or merge plan
  --yes           Approve replacement, merge or creating missing parents
  --json          Emit kura.restore.v1 JSON lines and never prompt
  --              End options, including before a path beginning with '-'";

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Action {
    Browser,
    List,
    Preview,
    Diff,
    Write(u8),
    Result,
}
#[derive(Debug, PartialEq, Eq)]
struct Args {
    path: String,
    action: Action,
    id: Option<Id>,
    to: Option<String>,
    expect: Option<String>,
    yes: bool,
    json: bool,
}
fn path_ok(s: &str) -> bool {
    !s.is_empty()
        && !s.split('/').any(|p| p == ".versions")
        && s.len() < sumi_proto::PATH_MAX
        && !s.contains('\0')
}
fn parse(args: &[String], terminal: bool) -> Option<Args> {
    let mut i = args.iter();
    let mut end = false;
    let mut path = None;
    let mut action = None;
    let mut id = None;
    let mut to = None;
    let mut expect = None;
    let mut json = false;
    let mut yes = false;
    while let Some(word) = i.next() {
        if end || !word.starts_with('-') {
            if path.replace(word.clone()).is_some() || !path_ok(word) {
                return None;
            }
            continue;
        }
        let a = match word.as_str() {
            "--" => {
                end = true;
                continue;
            }
            "--list" => Action::List,
            "--preview" => Action::Preview,
            "--diff" => Action::Diff,
            "--copy" => Action::Write(AS_COPY),
            "--replace" => Action::Write(EXACT),
            "--merge" => Action::Write(COMBINE),
            "--from" if id.is_none() => {
                id = Some(parse_id(i.next()?).ok()?);
                continue;
            }
            "--result" if id.is_none() => {
                id = Some(parse_id(i.next()?).ok()?);
                Action::Result
            }
            "--json" if !json => {
                json = true;
                continue;
            }
            "--yes" if !yes => {
                yes = true;
                continue;
            }
            "--to" if to.is_none() => {
                let p = i.next()?;
                if !path_ok(p) || p.starts_with('-') {
                    return None;
                }
                to = Some(p.clone());
                continue;
            }
            "--expect" if expect.is_none() => {
                let s = i.next()?;
                if s.len() != 64
                    || !s
                        .bytes()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
                {
                    return None;
                }
                expect = Some(s.clone());
                continue;
            }
            _ => return None,
        };
        if action.replace(a).is_some() {
            return None;
        }
    }
    let action = action.unwrap_or(Action::Browser);
    if id.is_none() != matches!(action, Action::List | Action::Browser)
        || action == Action::Browser && (!terminal || json)
        || yes && !matches!(action, Action::Write(_))
        || to.is_some() && action != Action::Write(AS_COPY)
        || expect.is_some() && !matches!(action, Action::Write(EXACT | COMBINE))
        || matches!(action, Action::Write(EXACT | COMBINE)) && !yes && (!terminal || json)
    {
        return None;
    }
    Some(Args {
        path: path?,
        action,
        id,
        to,
        expect,
        yes,
        json,
    })
}
fn quote(s: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c)
            }
            ' '..='~' => out.push(c),
            _ => {
                for u in c.encode_utf16(&mut [0; 2]) {
                    let _ = write!(out, "\\u{u:04x}");
                }
            }
        }
    }
    out.push('"');
    out
}
#[cfg(any(test, target_os = "sumi"))]
fn number(n: Option<u64>) -> String {
    n.map(|n| quote(&n.to_string())).unwrap_or("null".into())
}
fn identifier(id: Option<Id>) -> String {
    id.filter(|v| *v != [0; 16])
        .map(|v| quote(&hex(v)))
        .unwrap_or("null".into())
}
fn code(c: u8) -> &'static str {
    match c {
        2 => "usage_or_consent",
        3 => "unavailable",
        4 => "conflict",
        5 => "insufficient_space_or_undo",
        6 => "incomplete_or_unsupported",
        7 => "io",
        8 => "indeterminate",
        130 => "cancelled",
        _ => "unknown",
    }
}
struct Output<W> {
    out: W,
    json: bool,
    op: Option<Id>,
    hashes: [Option<String>; 2],
}
type R<T> = Result<T, u8>;
impl<W: Write> Output<W> {
    fn new(out: W, json: bool) -> Self {
        Self {
            out,
            json,
            op: None,
            hashes: [None, None],
        }
    }
    fn row(&mut self, typ: &str, fields: String, human: String) -> R<()> {
        let r = if self.json {
            writeln!(
                self.out,
                "{{\"schema\":\"kura.restore.v1\",\"type\":{}{}}}",
                quote(typ),
                fields
            )
        } else {
            writeln!(self.out, "{}", safe(&human))
        };
        r.map_err(|_| 7)
    }
    fn finish(&mut self, result: R<()>) -> R<()> {
        if self.json {
            match result {
                Err(c) => self.row(
                    "error",
                    format!(
                        ",\"complete\":false,\"code\":{},\"exit\":{c},\"operation\":{}",
                        quote(code(c)),
                        identifier(self.op)
                    ),
                    String::new(),
                )?,
                Ok(()) => {
                    let [a, b] = self
                        .hashes
                        .each_ref()
                        .map(|h| h.as_deref().map(quote).unwrap_or("null".into()));
                    self.row("end",format!(",\"complete\":true,\"replace_hash\":{a},\"merge_hash\":{b},\"operation\":{}",identifier(self.op)),String::new())?
                }
            }
        }
        self.out.flush().map_err(|_| 7)?;
        result
    }
}
pub fn main(args: Vec<String>) -> ExitCode {
    if args == ["--help"] || args == ["-h"] {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    let tty = io::stdin().is_terminal() && io::stdout().is_terminal();
    let opts = parse(&args, tty);
    let mut out = Output::new(
        io::stdout(),
        opts.as_ref().map_or_else(
            || {
                args.iter()
                    .take_while(|a| *a != "--")
                    .any(|a| a == "--json")
            },
            |o| o.json,
        ),
    );
    let r = match opts {
        None => Err(2),
        #[cfg(target_os = "sumi")]
        Some(opts) => client::execute(&mut out, opts, tty),
        #[cfg(not(target_os = "sumi"))]
        Some(_) => Err(6),
    };
    match out.finish(r) {
        Ok(()) => ExitCode::SUCCESS,
        Err(c) => {
            if !out.json {
                if c == 2 {
                    eprintln!("{HELP}")
                } else {
                    eprintln!("kura restore: {}", code(c));
                }
            }
            ExitCode::from(c)
        }
    }
}
#[cfg(target_os = "sumi")]
#[path = "client.rs"]
mod client;
#[cfg(test)]
mod tests {
    use super::*;
    fn check(s: &str, tty: bool) -> Option<Args> {
        parse(
            &s.replace("ID", "00000000000000000000000000000001")
                .replace("HASH", &"a".repeat(64))
                .split_whitespace()
                .map(str::to_string)
                .collect::<Vec<_>>(),
            tty,
        )
    }
    #[test]
    fn invalid_forms_never_open_a_transport() {
        for s in [
            "p",
            "p --json",
            "p --yes",
            "p --copy",
            "--from ID --copy",
            "p --from ID",
            "p --list --yes",
            "p --result ID --yes",
            "p --from ID --replace",
            "p --from ID --merge --json",
            "p --list --list",
            "p --from ID --from ID --copy",
            "p --from ID --copy --to --yes",
            "p --from ID --preview --to f",
            "p --from ID --preview --yes",
            "p --from ID --replace --merge --yes",
            "p --from ID --copy --expect HASH",
            "p --result ID --from ID",
            "p --result ID --preview",
            "p --from 123 --copy",
            "p --force",
            "p --list --json --json",
            "p/.versions/z --list",
            "p --from ID --diff --expect HASH",
        ] {
            assert!(check(s, false).is_none(), "{s}")
        }
        assert!(check("p --from ID --replace --json", true).is_none());
    }
    #[test]
    fn scripts_select_exactly_one_action() {
        for s in [
            "p --list",
            "--list --json -- -p",
            "p --from ID --copy --to f",
            "p --from ID --replace --yes --json",
            "p --from ID --merge --yes --expect HASH",
            "p --from ID --preview",
            "p --from ID --diff",
            "p --result ID --json",
        ] {
            assert!(check(s, false).is_some(), "{s}")
        }
        assert_eq!(check("p", true).unwrap().action, Action::Browser);
        assert!(check("p --from ID --merge", true).is_some());
    }
    #[test]
    fn single_line_and_lossless() {
        let mut o = Output::new(vec![], true);
        let name = "a\"\\\n\u{1b}\u{202e}🙂";
        o.row(
            "entry",
            format!(
                ",\"name\":{},\"time\":{},\"size\":{}",
                quote(name),
                number(None),
                number(Some(u64::MAX))
            ),
            String::new(),
        )
        .unwrap();
        o.finish(Ok(())).unwrap();
        let s = String::from_utf8(o.out).unwrap();
        assert_eq!(s.lines().count(), 2);
        assert!(
            s.contains("\\u001b\\u202e\\ud83d\\ude42")
                && s.contains("\"18446744073709551615\"")
                && s.contains("\"time\":null")
                && s.contains("\"type\":\"end\"")
        );
    }
    #[test]
    fn truncated_stream_is_not_a_success() {
        let mut o = Output::new(io::Cursor::new([0u8; 2]), true);
        assert_eq!(o.finish(Ok(())), Err(7));
        let mut o = Output::new(vec![], true);
        assert_eq!(o.finish(Err(4)), Err(4));
        assert!(
            String::from_utf8(o.out)
                .unwrap()
                .contains("\"complete\":false")
        );
    }
}
