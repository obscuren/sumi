//! The stages of a command line: the simple commands between `|`, `&&`, `;`…

use std::ops::Range;

/// One stage: its byte range in the line and its words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stage {
    /// From its first word to the end of its last.
    pub range: Range<usize>,
    /// Its words, as written (quotes kept).
    pub words: Vec<String>,
    /// Each word's byte range in the line.
    pub spans: Vec<Range<usize>>,
}

fn is_separator(op: &str) -> bool {
    matches!(
        op,
        "|" | "|&" | "||" | "&&" | ";" | "&" | ";;" | "\n" | "(" | ")"
    )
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
                        st.spans.push(s..e);
                    }
                    None => {
                        cur = Some(Stage {
                            range: s..e,
                            words: vec![word],
                            spans: std::iter::once(s..e).collect(),
                        })
                    }
                }
            }
        }
    }
    out.extend(cur);
    out
}

/// Where Alt+→ goes from `cursor`: the start of the next stage, or the end.
#[must_use]
pub fn next_stage(line: &str, cursor: usize) -> usize {
    stages(line)
        .iter()
        .map(|s| s.range.start)
        .find(|&start| start > cursor)
        .unwrap_or(line.len())
}

/// Where Alt+← goes from `cursor`: the start of this stage, or of the one
/// before if already there.
#[must_use]
pub fn previous_stage(line: &str, cursor: usize) -> usize {
    stages(line)
        .iter()
        .map(|s| s.range.start)
        .rfind(|&start| start < cursor)
        .unwrap_or(0)
}

/// The stage the cursor is in (or right after), if any.
#[must_use]
pub fn stage_at(line: &str, cursor: usize) -> Option<Stage> {
    stages(line)
        .into_iter()
        .rfind(|s| s.range.start <= cursor)
        .filter(|s| cursor <= s.range.end || line[s.range.end..cursor].trim().is_empty())
}
