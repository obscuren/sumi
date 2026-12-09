//! The per-user limit of `ramfsd` (plan 7d Task 3, Review Focus 5 `ramfs_user_limit`,
//! invariant F2). The login boot runs it from `guest`'s session (`sessiontest`, plan 7d Task 4),
//! which answers each line it prints as `filler  …` (`checker` logs them).
//!
//! It writes `/tmp/fill` in 32 KiB pieces, then in pages, until a write is refused; the
//! refusal must be `StorageFull` (`NO_SPACE`), after at least 56 MiB (the login boot checks
//! N ≤ 61 of `stopped at N MiB`: a quarter of `ramfsd`'s 244 MiB there, less what each page and
//! node costs besides its bytes, about 59). At that moment it measures what the machine has
//! left (ruling T6-NC1): it makes 256 KiB memory objects until one is refused (or 32 MiB) and
//! gives them back. A second file, `/tmp/fill2`, is then refused: its node may still fit (a
//! node costs far less than a page), but its first write is `StorageFull` (it is removed
//! again); or making it is `StorageFull` already. `/tmp/fill` then gives back its last 64 KiB
//! (`LEAVE`), so that what its caller prints still fits (`sessiontest` keeps its output in
//! `/tmp/sessiontest.guest.out`, `guest`'s quarter too), and stays: `stdfs after` writes while
//! `guest`'s quarter is all but used up. Only then does it print `stopped at N MiB` and
//! `machine room N KiB`; less than 1 MiB of room is a failure, as the stop was then the
//! machine's end (`ramfsd`'s heap probe), not the quota. Any other outcome prints `FAILED: …`
//! and exits 1.

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::process::ExitCode;

const PIECE: usize = 32 << 10;
const PAGE: usize = 4096;
/// More than a quarter of `ramfsd`'s cap: a limit that never comes is a failure.
const MOST: u64 = 300 << 20;
/// Less than a quarter (`guest`'s home holds a page or two): a limit this early is a failure.
const LEAST: u64 = 56 << 20;
/// The memory objects the machine's room is measured in, and the most measured.
#[cfg(target_os = "sumi")]
const ROOM_STEP: u64 = 256 << 10;
const ROOM_MOST: u64 = 32 << 20;
/// Less room than this once the quarter is full is a failure.
const ROOM_LEAST: u64 = 1 << 20;
/// What `/tmp/fill` gives back once full: room for its caller's output.
const LEAVE: u64 = 64 << 10;

/// What was written, and the machine's room when the quarter was full.
fn fill() -> Result<(u64, u64), String> {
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
    // Measured now, at the stop; told once `LEAVE` is given back (its caller's output is in
    // `guest`'s quarter too).
    let room = machine_room();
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
    Ok((written, room))
}

/// What the machine has left for a job above its reserve (`ramfsd`'s heap past its own, too):
/// memory objects of [`ROOM_STEP`] made until one is refused or [`ROOM_MOST`] are held, then
/// given back. Their pages are taken at once, and the handles' room is taken first.
#[cfg(target_os = "sumi")]
fn machine_room() -> u64 {
    let mut held = Vec::with_capacity((ROOM_MOST / ROOM_STEP) as usize);
    let mut room = 0;
    while room < ROOM_MOST {
        match sumi_rt::vmo_create(ROOM_STEP) {
            Ok(h) => {
                held.push(h);
                room += ROOM_STEP;
            }
            Err(_) => break,
        }
    }
    for h in held {
        let _ = sumi_rt::handle_close(h);
    }
    room
}

/// Off Sumi there is no machine to measure: as much as is ever measured.
#[cfg(not(target_os = "sumi"))]
fn machine_room() -> u64 {
    ROOM_MOST
}

fn main() -> ExitCode {
    match fill() {
        Ok((written, room)) => {
            println!("stopped at {} MiB", written >> 20);
            println!("machine room {} KiB", room >> 10);
            if room < ROOM_LEAST {
                println!(
                    "FAILED: the machine had {} KiB left: it, not the quota, was full",
                    room >> 10
                );
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Err(why) => {
            println!("FAILED: {why}");
            ExitCode::FAILURE
        }
    }
}
