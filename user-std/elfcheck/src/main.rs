//! `elfcheck <dynamic|library|static> <file>` (phase 7.8 Task 8): checks that `<file>` is laid
//! out as Sumi's loader and start code need, by the rules the build uses for every file it makes
//! (`sumi_elf::layout::check`, invariant B16):
//!
//! - `dynamic`: a dynamic program, naming the one run-time linker ([`sumi_abi::INTERP_PATH`]):
//!   what `tcc` writes without `-static` (`Kind::Dynamic`);
//! - `library`: a shared library or the run-time linker itself (`Kind::Linker`);
//! - `static`: a fixed-address program, what `tcc -static` writes (`Kind::Fixed`).
//!
//! Prints `elfcheck: <file>: ok` and exits 0, or `elfcheck: <file>: <what is wrong>` (both on
//! the standard output: the verdict is the program's answer) and exits 1. A wrong command line,
//! a file that cannot be read, or a standard output that takes no verdict (closed: Task 8's
//! review, m9) exits 2; the first two say so on the standard error.

use std::io::Write;
use std::process::ExitCode;

use sumi_elf::layout::{self, Kind};

const USAGE: &str = "usage: elfcheck <dynamic|library|static> <file>";

/// The kind of file `word` names.
fn kind_of(word: &str) -> Option<Kind> {
    match word {
        "dynamic" => Some(Kind::Dynamic),
        "library" => Some(Kind::Linker),
        "static" => Some(Kind::Fixed),
        _ => None,
    }
}

/// The verdict on `elf`, a file called `name`: the line to print and the exit code.
fn verdict(name: &str, kind: Kind, elf: &[u8]) -> (String, u8) {
    match layout::check(elf, kind, sumi_abi::INTERP_PATH) {
        Ok(()) => (format!("elfcheck: {name}: ok"), 0),
        Err(why) => (format!("elfcheck: {name}: {why}"), 1),
    }
}

/// Writes the verdict `line` to `out` and gives its exit code `code`, or 2 if `out` did not
/// take it (`println!` would panic there).
fn say(out: &mut impl Write, line: &str, code: u8) -> u8 {
    match writeln!(out, "{line}").and_then(|()| out.flush()) {
        Ok(()) => code,
        Err(_) => 2,
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let [word, file] = args.as_slice() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let Some(kind) = kind_of(word) else {
        eprintln!("elfcheck: {word}: not a kind of file\n{USAGE}");
        return ExitCode::from(2);
    };
    let elf = match std::fs::read(file) {
        Ok(elf) => elf,
        Err(e) => {
            eprintln!("elfcheck: {file}: {e}");
            return ExitCode::from(2);
        }
    };
    let (line, code) = verdict(file, kind, &elf);
    ExitCode::from(say(&mut std::io::stdout().lock(), &line, code))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file of one `PT_LOAD` and nothing else: no rule passes it.
    fn one_segment() -> Vec<u8> {
        let mut b = vec![0u8; 64 + 56];
        b[0..4].copy_from_slice(b"\x7fELF");
        (b[4], b[5], b[6]) = (2, 1, 1);
        b[16..18].copy_from_slice(&3u16.to_le_bytes());
        b[18..20].copy_from_slice(&62u16.to_le_bytes());
        b[32..40].copy_from_slice(&64u64.to_le_bytes());
        b[54..56].copy_from_slice(&56u16.to_le_bytes());
        b[56..58].copy_from_slice(&1u16.to_le_bytes());
        b[64..68].copy_from_slice(&1u32.to_le_bytes());
        b[64 + 40..64 + 48].copy_from_slice(&0x1000u64.to_le_bytes());
        b
    }

    /// A standard output that is closed (`elfcheck … | head` after `head` ended).
    struct Closed;

    impl std::io::Write for Closed {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Task 8's review, m9: the verdict goes out with its code; an output that cannot take it
    /// is exit 2, never a panic.
    #[test]
    fn a_closed_output_is_exit_two() {
        let mut out = Vec::new();
        assert_eq!(say(&mut out, "elfcheck: x: ok", 0), 0);
        assert_eq!(out, b"elfcheck: x: ok\n");
        assert_eq!(say(&mut out, "elfcheck: x: is cut short", 1), 1);
        assert_eq!(say(&mut Closed, "elfcheck: x: ok", 0), 2);
        assert_eq!(say(&mut Closed, "elfcheck: x: is cut short", 1), 2);
    }

    #[test]
    fn the_three_kinds_are_the_layouts_kinds() {
        assert_eq!(kind_of("dynamic"), Some(Kind::Dynamic));
        assert_eq!(kind_of("library"), Some(Kind::Linker));
        assert_eq!(kind_of("static"), Some(Kind::Fixed));
        assert_eq!(kind_of("pie"), None);
    }

    #[test]
    fn a_verdict_is_the_rules_text_after_the_name() {
        let file = one_segment();
        let (line, code) = verdict("a.out", Kind::Fixed, &file);
        assert_eq!(
            line,
            "elfcheck: a.out: is not a fixed-address file (e_type 3, not ET_EXEC)"
        );
        assert_eq!(code, 1);
        let (line, code) = verdict("libx.so", Kind::Linker, &file);
        assert_eq!(code, 1);
        assert!(line.starts_with("elfcheck: libx.so: "), "{line}");
        assert_eq!(
            verdict("x", Kind::Dynamic, b"not an elf"),
            ("elfcheck: x: is no 64-bit little-endian ELF file".into(), 1)
        );
    }
}
