//! The stages of a command line: the simple commands between `|`, `&&`, `;`…

use std::ops::Range;

/// One stage: its byte range in the line and its words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stage {
    /// From its first word to the end of its last.
    pub range: Range<usize>,
    /// Its words, as written (quotes kept).
    pub words: Vec<String>,
}

fn is_separator(op: &str) -> bool {
    matches!(op, "|" | "|&" | "||" | "&&" | ";" | "&" | ";;" | "\n" | "(" | ")")
}

/// Splits `line` into stages. Unparseable input (an open quote) gives what
/// could be split so far.
#[must_use]
pub fn stages(line: &str) -> Vec<Stage> {
    let tokens = brush_parser::tokenize_str(line).unwrap_or_default();
    let mut out: Vec<Stage> = Vec::new();
    let mut cur: Option<Stage> = None;
    for token in tokens {
        match token {
            brush_parser::Token::Operator(op, _) if is_separator(&op) => {
                out.extend(cur.take());
            }
            brush_parser::Token::Operator(..) => {}
            brush_parser::Token::Word(_, loc) => {
                let (s, e) = (loc.start.byte_offset, loc.end.byte_offset);
                let word = line.get(s..e).unwrap_or_default().to_owned();
                match &mut cur {
                    Some(st) => {
                        st.range.end = e;
                        st.words.push(word);
                    }
                    None => cur = Some(Stage { range: s..e, words: vec![word] }),
                }
            }
        }
    }
    out.extend(cur);
    out
}
