//! The per-user limit of `ramfsd` (plan 7d Task 3, Review Focus 5 `ramfs_user_limit`,
//! invariant F2). The login boot runs it from `guest`'s session (`sessiontest`, plan 7d Task 4),
//! which answers each line it prints as `filler  …` (`checker` logs them).
//!
//! It writes `/tmp/fill` in 32 KiB pieces, then in pages, until a write is refused; the
//! refusal must be `StorageFull` (`NO_SPACE`), after at least 56 MiB: it prints `stopped at N
//! MiB` (the login boot checks N ≤ 61, a quarter of `ramfsd`'s 244 MiB there, ruling T6-NC1,
//! less what each page and node costs besides its bytes: about 59; `ramfsd` logs what the
//! machine has left then). A second file, `/tmp/fill2`, is then refused: its
//! node may still fit (a node costs far less than a page), but its first write is `StorageFull`
//! (it is removed again); or making it is `StorageFull` already. `/tmp/fill` then gives back
//! its last 64 KiB (`LEAVE`), so that what its caller prints still fits (`sessiontest` keeps
//! its output in `/tmp/sessiontest.guest.out`, `guest`'s quarter too), and stays: `stdfs after`
//! writes while `guest`'s quarter is all but used up. Any other outcome prints `FAILED: …` and
//! exits 1.

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::process::ExitCode;

const PIECE: usize = 32 << 10;
const PAGE: usize = 4096;
/// More than a quarter of `ramfsd`'s cap: a limit that never comes is a failure.
const MOST: u64 = 300 << 20;
/// Less than a quarter (`guest`'s home holds a page or two): a limit this early is a failure.
const LEAST: u64 = 56 << 20;
/// What `/tmp/fill` gives back once full: room for its caller's output.
const LEAVE: u64 = 64 << 10;

fn fill() -> Result<u64, String> {
    let mut f = File::create("/tmp/fill").map_err(|e| format!("create /tmp/fill: {e}"))?;
    let piece = vec![0x5a_u8; PIECE];
    let mut written = 0u64;
    // In pieces, then page by page: a refused piece may leave room for a few pages (a write is
    // whole or refused), which the second file's check below must not find.
    for size in [PIECE, PAGE] {
        loop {
            match f.write_all(&piece[..size]) {
                Ok(()) => written += size as u64,
                Err(e) if e.kind() == ErrorKind::StorageFull => break,
                Err(e) => return Err(format!("write at {written}: {e} ({:?})", e.kind())),
            }
            if written > MOST {
                return Err(format!("no limit after {} MiB", written >> 20));
            }
        }
    }
    if written < LEAST {
        return Err(format!("full at {} MiB already", written >> 20));
    }
    // Its node may still fit (or not: then making it is refused the same way).
    match File::create("/tmp/fill2") {
        Ok(mut second) => {
            match second.write_all(b"x") {
                Err(e) if e.kind() == ErrorKind::StorageFull => {}
                Ok(()) => return Err("a second file was written past the limit".into()),
                Err(e) => return Err(format!("write /tmp/fill2: {e} ({:?})", e.kind())),
            }
            drop(second);
            fs::remove_file("/tmp/fill2").map_err(|e| format!("remove /tmp/fill2: {e}"))?;
        }
        Err(e) if e.kind() == ErrorKind::StorageFull => {}
        Err(e) => return Err(format!("create /tmp/fill2: {e} ({:?})", e.kind())),
    }
    f.set_len(written - LEAVE)
        .map_err(|e| format!("set_len of /tmp/fill: {e}"))?;
    Ok(written)
}

fn main() -> ExitCode {
    match fill() {
        Ok(written) => {
            println!("stopped at {} MiB", written >> 20);
            ExitCode::SUCCESS
        }
        Err(why) => {
            println!("FAILED: {why}");
            ExitCode::FAILURE
        }
    }
}
