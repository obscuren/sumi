//! Exercises the argument and rights checks of `spawn`, above all that a failed spawn leaves
//! every listed handle with the caller (`spawn_moves_handles_atomically`). Its bootstrap
//! passes `debug_log`, `job`, `elf` (a frozen memory object holding a valid image, with
//! `VMO_FROZEN_RIGHTS`: handed over as code) and `code` (the code authority, to freeze an
//! object of its own: phase 7.8 Task 4). No spawn here succeeds; check 22 is a process name
//! with a control or bidi character; checks 41 to 45 are objects without `EXECUTE`, each
//! refusal logged by the kernel with the name `x`. Every check has its own number (not in
//! order: later checks took the numbers 23 to 45; a check in a loop repeats its number), and
//! so does every setup failure (31, 32, 34, 35, 36, 46, 47, then 100 and 101 before any
//! check), so an exit code names one. Exits with 0 if every check held, otherwise with the
//! number of the first that failed; logs `listed handles stayed` once the stale-handle case
//! has passed.
#![no_std]
#![no_main]

use sumi_abi::{MSG_MAX_BYTES, SPAWN_MAX_HANDLES, SPAWN_NAME_MAX, SpawnArgs};
use sumi_rt::{
    Error, Handle, SpawnIdentity, bootstrap, debug_write, handle_close, handle_duplicate, rights,
    spawn, spawn_raw, vmo_create, vmo_freeze, vmo_write,
};

macro_rules! check {
    ($n:expr, $cond:expr) => {
        if !$cond {
            return $n;
        }
    };
}

/// A kernel address: never user memory.
const KERNEL_PTR: u64 = 0xffff_8000_0000_0000;

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(job), Some(elf), Some(code)) = (
        boot.take("debug_log"),
        boot.take("job"),
        boot.take("elf"),
        boot.take("code"),
    ) else {
        return 100;
    };
    let send = || handle_duplicate(log, rights::WRITE | rights::TRANSFER);
    let (Ok(a), Ok(stale)) = (send(), send()) else {
        return 101;
    };
    check!(1, handle_close(stale) == Ok(()));

    // A stale handle in the list: BadHandle, and the other one is still ours.
    check!(
        2,
        spawn(job, elf, None, &[a, stale], b"a\0b\0", "x", None, &[]) == Err(Error::BadHandle)
    );
    check!(3, debug_write(a, "listed handles stayed") == Ok(()));
    // Listed twice: Invalid.
    check!(
        4,
        spawn(job, elf, None, &[a, a], b"a\0a\0", "x", None, &[]) == Err(Error::Invalid)
    );
    // Without TRANSFER: AccessDenied, and `a` stays.
    let Ok(stuck) = handle_duplicate(log, rights::WRITE) else {
        return 31;
    };
    check!(
        5,
        spawn(job, elf, None, &[a, stuck], b"a\0b\0", "x", None, &[]) == Err(Error::AccessDenied)
    );
    check!(
        30,
        debug_write(stuck, "") == Ok(()) && debug_write(a, "") == Ok(())
    );

    // Names must match the handles: one per handle, each followed by a NUL.
    for names in [&b"a"[..], b"a\0b\0", b"", b"\0\0"] {
        check!(
            6,
            spawn(job, elf, None, &[a], names, "x", None, &[]) == Err(Error::Invalid)
        );
    }
    // Two handles under one name: Invalid (`Bootstrap::take` could never take the second),
    // checked before anything moves, so both are still ours.
    let (Ok(first), Ok(second)) = (send(), send()) else {
        return 32;
    };
    check!(
        33,
        spawn(job, elf, None, &[first, second], b"a\0a\0", "x", None, &[]) == Err(Error::Invalid)
    );
    check!(
        23,
        handle_close(first) == Ok(()) && handle_close(second) == Ok(())
    );
    let long = [b'n'; SPAWN_NAME_MAX + 1];
    let mut long_names = [0u8; SPAWN_NAME_MAX + 2];
    long_names[..SPAWN_NAME_MAX + 1].copy_from_slice(&long);
    check!(
        7,
        spawn(job, elf, None, &[a], &long_names, "x", None, &[]) == Err(Error::Invalid)
    );
    // The process name: at most SPAWN_NAME_MAX bytes of UTF-8.
    let long_name = core::str::from_utf8(&long).unwrap_or("");
    check!(
        8,
        spawn(job, elf, None, &[], &[], long_name, None, &[]) == Err(Error::Invalid)
    );
    let mut process = 0u64;
    let mut args = SpawnArgs {
        job: job.0,
        elf_vmo: elf.0,
        handles: core::ptr::null(),
        nhandles: 0,
        names: core::ptr::null(),
        names_len: 0,
        identity: core::ptr::null(),
        name: b"\xff".as_ptr(),
        name_len: 1,
        out_process: &mut process,
        startup: core::ptr::null(),
        startup_len: 0,
        interp_vmo: 0,
        cmdline: core::ptr::null(),
        cmdline_len: 0,
    };
    check!(
        9,
        spawn_raw(&args as *const _ as u64) == Error::Invalid as i64
    );
    // Limits and pointers.
    args.name = b"x".as_ptr();
    args.nhandles = SPAWN_MAX_HANDLES as u32 + 1;
    check!(
        10,
        spawn_raw(&args as *const _ as u64) == Error::Invalid as i64
    );
    args.nhandles = 1;
    args.handles = KERNEL_PTR as *const u64;
    args.names = c"a".as_ptr().cast();
    args.names_len = 2;
    check!(
        11,
        spawn_raw(&args as *const _ as u64) == Error::Fault as i64
    );
    args.nhandles = 0;
    args.names_len = 0;
    args.out_process = KERNEL_PTR as *mut u64;
    check!(
        12,
        spawn_raw(&args as *const _ as u64) == Error::Fault as i64
    );
    // The start-up bytes: unreadable is `Fault`; names and start-up bytes past one message's
    // 64 KiB are `Invalid`, checked before any pointer.
    args.out_process = &mut process;
    args.startup = KERNEL_PTR as *const u8;
    args.startup_len = 16;
    check!(
        29,
        spawn_raw(&args as *const _ as u64) == Error::Fault as i64
    );
    args.startup_len = MSG_MAX_BYTES as u32 + 1;
    check!(
        24,
        spawn_raw(&args as *const _ as u64) == Error::Invalid as i64
    );
    args.nhandles = 1;
    args.names = c"a".as_ptr().cast();
    args.names_len = 2;
    args.startup_len = MSG_MAX_BYTES as u32 - 1;
    check!(
        25,
        spawn_raw(&args as *const _ as u64) == Error::Invalid as i64
    );
    args.startup_len = u32::MAX;
    check!(
        26,
        spawn_raw(&args as *const _ as u64) == Error::Invalid as i64
    );
    check!(13, spawn_raw(KERNEL_PTR) == Error::Fault as i64);
    check!(27, spawn_raw(0) == Error::Fault as i64);

    // Spawning as another identity needs the identity authority (`authority_rules` and
    // `spawn_as` check its rights); this program has none, and 0 names no handle.
    let identity = SpawnIdentity {
        uid: 1000,
        gid: 1000,
        ..SpawnIdentity::default()
    };
    check!(
        14,
        spawn(job, elf, None, &[a], b"a\0", "x", Some(&identity), &[]) == Err(Error::BadHandle)
    );

    // The job needs SPAWN, the image READ; each must be of its own type.
    let Ok(no_spawn) = handle_duplicate(job, rights::MANAGE | rights::DUPLICATE) else {
        return 34;
    };
    check!(
        15,
        spawn(no_spawn, elf, None, &[a], b"a\0", "x", None, &[]) == Err(Error::AccessDenied)
    );
    let Ok(no_read) = handle_duplicate(elf, rights::MAP) else {
        return 35;
    };
    check!(
        16,
        spawn(job, no_read, None, &[a], b"a\0", "x", None, &[]) == Err(Error::AccessDenied)
    );
    check!(
        17,
        spawn(elf, elf, None, &[], &[], "x", None, &[]) == Err(Error::WrongType)
    );
    check!(
        28,
        spawn(job, log, None, &[], &[], "x", None, &[]) == Err(Error::WrongType)
    );
    check!(
        18,
        spawn(Handle(0), elf, None, &[], &[], "x", None, &[]) == Err(Error::BadHandle)
    );
    // The run-time linker's object (phase 7.7), when one is named: a handle like the
    // image's, checked after it, whether or not the image's file names a linker.
    check!(
        37,
        spawn(job, elf, Some(stale), &[a], b"a\0", "x", None, &[]) == Err(Error::BadHandle)
    );
    check!(
        38,
        spawn(job, elf, Some(log), &[a], b"a\0", "x", None, &[]) == Err(Error::WrongType)
    );
    check!(
        39,
        spawn(job, elf, Some(no_read), &[a], b"a\0", "x", None, &[]) == Err(Error::AccessDenied)
    );
    check!(
        40,
        spawn(job, no_read, Some(log), &[a], b"a\0", "x", None, &[]) == Err(Error::AccessDenied)
    );
    // Only code runs (phase 7.8 Task 4): a handle without EXECUTE, for the program or for
    // its run-time linker, is `AccessDenied`, checked after every argument, so a bad name or
    // names that do not match the handles still win; `a` stays ours throughout.
    let Ok(no_execute) = handle_duplicate(
        elf,
        rights::READ | rights::MAP | rights::DUPLICATE | rights::TRANSFER,
    ) else {
        return 46;
    };
    check!(
        41,
        spawn(job, no_execute, None, &[a], b"a\0", "x", None, &[]) == Err(Error::AccessDenied)
    );
    check!(
        42,
        spawn(job, elf, Some(no_execute), &[a], b"a\0", "x", None, &[]) == Err(Error::AccessDenied)
    );
    check!(
        43,
        spawn(job, no_execute, None, &[a], b"a\0", "x\n", None, &[]) == Err(Error::Invalid)
    );
    check!(
        44,
        spawn(job, no_execute, None, &[a], b"", "x", None, &[]) == Err(Error::Invalid)
    );
    // A memory object that holds no executable: as this program made it, without EXECUTE
    // (refused as no code); frozen through the code authority, it is code, and refused as
    // no executable.
    let Ok(junk) = vmo_create(4096) else {
        return 36;
    };
    check!(19, vmo_write(junk, 0, b"\x7fELF").is_ok());
    check!(
        20,
        spawn(job, junk, None, &[a], b"a\0", "x", None, &[]) == Err(Error::AccessDenied)
    );
    let Ok(frozen) = vmo_freeze(code, junk) else {
        return 47;
    };
    check!(
        45,
        spawn(job, frozen, None, &[a], b"a\0", "x", None, &[]) == Err(Error::Invalid)
    );
    // A name with a control or bidi character (one of each kind): Invalid, and `a` stays
    // ours. A name tags every log line its process writes (invariant B10).
    for name in [
        "x\nkmain fake",
        "\u{1b}[2J",
        "del\u{7f}",
        "c1\u{85}",
        "\u{202e}gnp.exe",
        "iso\u{2067}",
    ] {
        check!(
            22,
            spawn(job, elf, None, &[a], b"a\0", name, None, &[]) == Err(Error::Invalid)
        );
    }
    // After all that, `a` is still ours.
    check!(21, debug_write(a, "") == Ok(()));
    0
}
