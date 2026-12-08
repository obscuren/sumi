//! A fake login prompt (plan 7d Task 4, Review Focus 3 `fake_prompt_has_no_mark`):
//! `sessiontest`'s `fake` runs it in front of a session. It prints `sumi login: ` as `logind`
//! does and reads one line: whatever a session prints, the screen gets no mark (invariant D8),
//! which only `logind`'s own dialogue sets.

use std::io::{BufRead, Write};

fn main() {
    let mut out = std::io::stdout();
    let _ = out.write_all(b"sumi login: ");
    let _ = out.flush();
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
}
