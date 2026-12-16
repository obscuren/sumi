//! A small line lexer. Feed successive lines and cache the incoming state
//! for visible ranges. Spans are UTF-8 byte ranges relative to each line.
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Plain,
    Rust,
    C,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Comment,
    String,
    Number,
    Keyword,
    Directive,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    block: usize,
}

pub fn spans(line: &str, lang: Language, state: &mut State) -> Vec<(Range<usize>, Kind)> {
    if lang == Language::Plain {
        *state = State::default();
        return vec![];
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < line.len() {
        let start = i;
        let rest = &line[i..];
        let first = rest.chars().next().unwrap();
        let kind = if state.block > 0 || rest.starts_with("/*") {
            if state.block == 0 {
                state.block = 1;
                i += 2;
            }
            while i < line.len() {
                if line[i..].starts_with("*/") {
                    i += 2;
                    state.block -= 1;
                    if state.block == 0 {
                        break;
                    }
                } else if lang == Language::Rust && line[i..].starts_with("/*") {
                    state.block += 1;
                    i += 2;
                } else {
                    i += line[i..].chars().next().unwrap().len_utf8();
                }
            }
            Kind::Comment
        } else if rest.starts_with("//") {
            i = line.len();
            Kind::Comment
        } else if first == '"' || (first == '\'' && lang == Language::C) {
            i += 1;
            let mut escaped = false;
            for c in line[i..].chars() {
                i += c.len_utf8();
                if !escaped && c == first {
                    break;
                }
                escaped = !escaped && c == '\\';
            }
            Kind::String
        } else if first == '#' && lang == Language::C {
            i += 1 + rest[1..]
                .bytes()
                .take_while(u8::is_ascii_alphabetic)
                .count();
            Kind::Directive
        } else if first.is_ascii_digit() {
            i += rest
                .bytes()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.'))
                .count();
            Kind::Number
        } else if first.is_alphabetic() || first == '_' {
            i += rest
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            if !keyword(lang, &line[start..i]) {
                continue;
            }
            Kind::Keyword
        } else {
            i += first.len_utf8();
            continue;
        };
        out.push((start..i, kind));
    }
    out
}

fn keyword(lang: Language, s: &str) -> bool {
    match s {
        "if" | "else" | "while" | "for" | "return" | "break" | "continue" | "struct" | "enum"
        | "const" | "static" | "extern" | "union" | "true" | "false" => true,
        "as" | "async" | "await" | "crate" | "dyn" | "fn" | "impl" | "in" | "let" | "loop"
        | "match" | "mod" | "move" | "mut" | "pub" | "ref" | "self" | "Self" | "super"
        | "trait" | "type" | "unsafe" | "use" | "where" => lang == Language::Rust,
        "auto" | "case" | "char" | "default" | "do" | "double" | "float" | "goto" | "inline"
        | "int" | "long" | "register" | "restrict" | "short" | "signed" | "sizeof" | "switch"
        | "typedef" | "unsigned" | "void" | "volatile" => lang == Language::C,
        _ => false,
    }
}
