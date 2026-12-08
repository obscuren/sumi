//! Sumi's first `std` program (plan 7b Task 4): prints its arguments (as UTF-8, lossily) and
//! working directory, from the start-up message, then the length of a `HashMap` of three
//! entries (its keys come from the kernel's random source), then a last line with no newline
//! and `process::exit(0)` (which must still log it). The services boot
//! runs it as `hellostd` (`args = one two`), `hellostd2` (no `args`) and, from `selftest`
//! with no start-up bytes at all, `hellostd0`.

use std::collections::HashMap;

fn main() {
    let args: Vec<String> = std::env::args_os()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let cwd = match std::env::current_dir() {
        Ok(dir) => dir.display().to_string(),
        Err(e) => format!("unknown ({e})"),
    };
    println!("hello from std: args {args:?}, cwd {cwd}");
    let map: HashMap<&str, u32> = [("one", 1), ("two", 2), ("three", 3)].into_iter().collect();
    println!("a HashMap of {} entries", map.len());
    // A last line with no newline, then `process::exit`: `exit` must send what the stream
    // still holds to the log (xtask checks the line).
    print!("goodbye from std");
    std::process::exit(0);
}
