//! Init (`mizu`), the first userspace program, started by the kernel from the ramdisk. For now
//! it does what phase 5's init did, with its programs read from the ramdisk: starts `echo` as
//! uid 1000 in a limited child job, exchanges a stamped message with it, and waits for it to
//! exit; then starts the `cores` demo in the same job, waits for it, and logs its exit code.
#![no_std]
#![no_main]

use sumi_initrd::Archive;
use sumi_rt::{
    Error, Handle, JobLimits, MsgInfo, SIG_EXITED, STATUS_EXITED, SpawnIdentity, WAIT_FOREVER,
    bootstrap, channel_create, channel_read_blocking, channel_write, debug_format, debug_write,
    handle_duplicate, job_create, process_status, rights, spawn, vmo_create, vmo_map, vmo_read,
    vmo_write, wait_one,
};

/// Where mizu maps the ramdisk (read-only): clear of the program, the heap, the thread stacks
/// and the stack.
const INITRD_BASE: u64 = 0x3000_0000_0000;

/// The most pages a ramdisk may have (1 GiB), which bounds the size search.
const INITRD_MAX_PAGES: u64 = 1 << 18;

const PAGE: u64 = 4096;

/// The size of the memory object `h` in bytes (a whole number of pages), found by reading one
/// byte at page boundaries: reading at or past the end is refused. Needs [`rights::READ`].
fn object_size(h: Handle) -> Result<u64, Error> {
    let past = |page: u64| vmo_read(h, page * PAGE, &mut [0u8; 1]).is_err();
    if past(0) {
        return Err(Error::Invalid);
    }
    // `lo` pages are known to lie inside, `hi` pages to reach past the end.
    let mut hi = 1;
    while !past(hi) {
        hi *= 2;
        if hi > INITRD_MAX_PAGES {
            return Err(Error::Invalid);
        }
    }
    let mut lo = hi / 2;
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if past(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    Ok(hi * PAGE)
}

/// Maps the ramdisk object `initrd` read-only at [`INITRD_BASE`] and returns its archive.
fn map_initrd(initrd: Handle) -> Result<Archive<'static>, Error> {
    let size = object_size(initrd)?;
    vmo_map(initrd, INITRD_BASE, 0)?;
    // SAFETY: the object's `size` bytes are mapped readable at INITRD_BASE from here on (mizu
    // never unmaps them), and the handle lacks WRITE, so no one changes them through it.
    let bytes = unsafe { core::slice::from_raw_parts(INITRD_BASE as *const u8, size as usize) };
    Ok(Archive::new(bytes))
}

/// A fresh memory object holding the ramdisk file `path`, to spawn from.
fn program(archive: &Archive, path: &str) -> Result<Handle, Error> {
    let elf = archive.find(path).ok_or(Error::Invalid)?;
    let vmo = vmo_create(elf.len() as u64)?;
    vmo_write(vmo, 0, elf)?;
    Ok(vmo)
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(root), Some(authority), Some(initrd)) = (
        boot.take("debug_log"),
        boot.take("root_job"),
        boot.take("identity_authority"),
        boot.take("initrd"),
    ) else {
        return 1;
    };
    let _ = debug_write(log, "hello from userspace");
    let Ok(archive) = map_initrd(initrd) else {
        return 14;
    };
    let (Ok(echo_elf), Ok(cores_elf)) = (
        program(&archive, "bin/echo"),
        program(&archive, "bin/cores"),
    ) else {
        return 15;
    };

    let limits = JobLimits {
        kernel_bytes: 1 << 20,
        frames: 256,
        processes: 4,
        ..JobLimits::UNLIMITED
    };
    let Ok(job) = job_create(root, &limits) else {
        return 2;
    };
    let Ok((ours, theirs)) = channel_create() else {
        return 3;
    };
    // The child gets its own debug-log handle; ours stays here.
    let Ok(child_log) = handle_duplicate(log, rights::WRITE | rights::TRANSFER) else {
        return 4;
    };
    let identity = SpawnIdentity {
        authority: authority.0,
        uid: 1000,
        gid: 1000,
        ..SpawnIdentity::default()
    };
    let Ok((_, echo)) = spawn(
        job,
        echo_elf,
        &[child_log, theirs],
        b"debug_log\0peer\0",
        "echo",
        Some(&identity),
    ) else {
        return 5;
    };

    if channel_write(ours, b"ping", &[]).is_err() {
        return 6;
    }
    let mut buf = [0u8; 64];
    let mut info = MsgInfo::default();
    if channel_read_blocking(ours, &mut buf, &mut [], &mut info).is_err() {
        return 7;
    }
    let text = core::str::from_utf8(&buf[..info.bytes as usize]).unwrap_or("?");
    let _ = debug_format(
        log,
        format_args!(
            "reply \"{text}\" from pid {} uid {}",
            info.stamp.pid, info.stamp.uid
        ),
    );

    if wait_one(echo, SIG_EXITED, WAIT_FOREVER).is_err() {
        return 8;
    }

    // The cores demo, as uid 1000 in the same job, with a debug-log handle of its own.
    let Ok(cores_log) = handle_duplicate(log, rights::WRITE | rights::TRANSFER) else {
        return 9;
    };
    let Ok((_, cores)) = spawn(
        job,
        cores_elf,
        &[cores_log],
        b"debug_log\0",
        "cores",
        Some(&identity),
    ) else {
        return 10;
    };
    if wait_one(cores, SIG_EXITED, WAIT_FOREVER).is_err() {
        return 11;
    }
    match process_status(cores) {
        Ok(s) if s.state == STATUS_EXITED => {
            let _ = debug_format(log, format_args!("cores exited with {}", s.code));
            0
        }
        Ok(s) => {
            let _ = debug_format(log, format_args!("cores killed by vector {}", s.vector));
            12
        }
        Err(_) => 13,
    }
}
