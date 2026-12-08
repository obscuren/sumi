//! The per-user limit of `ramfsd` (plan 7d Task 3, Review Focus 5 `ramfs_user_limit`,
//! invariant F2). The login boot's `verifytest` starts it as `guest`; its output goes to the
//! log (it has no `fd:1`), as `filler  …`.
//!
//! It writes `/tmp/fill` in 32 KiB pieces until a write is refused; the refusal must be
//! `StorageFull` (`NO_SPACE`), after at least 60 MiB: it prints `stopped at N MiB` (the login
//! boot checks N ≤ 64, a quarter of `ramfsd`'s 256 MiB). A second file, `/tmp/fill2`, is made (a node costs no
//! page) but its first write is `StorageFull` too; it is removed. `/tmp/fill` stays, so
//! `stdfs after` writes while `guest`'s quarter is used up. Any other outcome prints
//! `FAILED: …` and exits 1.

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::process::ExitCode;

const PIECE: usize = 32 << 10;
/// More than a quarter of `ramfsd`'s cap: a limit that never comes is a failure.
const MOST: u64 = 300 << 20;
/// Less than a quarter (`guest`'s home holds a page or two): a limit this early is a failure.
const LEAST: u64 = 60 << 20;

fn fill() -> Result<u64, String> {
    let mut f = File::create("/tmp/fill").map_err(|e| format!("create /tmp/fill: {e}"))?;
    let piece = vec![0x5a_u8; PIECE];
    let mut written = 0u64;
    loop {
        match f.write_all(&piece) {
            Ok(()) => written += PIECE as u64,
            Err(e) if e.kind() == ErrorKind::StorageFull => break,
            Err(e) => return Err(format!("write at {written}: {e} ({:?})", e.kind())),
        }
        if written > MOST {
            return Err(format!("no limit after {} MiB", written >> 20));
        }
    }
    if written < LEAST {
        return Err(format!("full at {} MiB already", written >> 20));
    }
    let mut second = File::create("/tmp/fill2").map_err(|e| format!("create /tmp/fill2: {e}"))?;
    match second.write_all(b"x") {
        Err(e) if e.kind() == ErrorKind::StorageFull => {}
        Ok(()) => return Err("a second file was written past the limit".into()),
        Err(e) => return Err(format!("write /tmp/fill2: {e} ({:?})", e.kind())),
    }
    drop(second);
    fs::remove_file("/tmp/fill2").map_err(|e| format!("remove /tmp/fill2: {e}"))?;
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
