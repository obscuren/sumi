//! The first userspace program: starts `echo` as uid 1000 in a limited child job, exchanges a
//! stamped message with it, and waits for it to exit; then starts the `cores` demo in the same
//! job, waits for it, and logs its exit code.
#![no_std]
#![no_main]

use sumi_rt::{
    JobLimits, MsgInfo, SIG_EXITED, STATUS_EXITED, SpawnIdentity, WAIT_FOREVER, bootstrap,
    channel_create, channel_read_blocking, channel_write, debug_format, debug_write,
    handle_duplicate, job_create, process_status, rights, spawn, wait_one,
};

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(root), Some(authority), Some(echo_elf), Some(cores_elf)) = (
        boot.take("debug_log"),
        boot.take("root_job"),
        boot.take("identity_authority"),
        boot.take("echo_elf"),
        boot.take("cores_elf"),
    ) else {
        return 1;
    };
    let _ = debug_write(log, "hello from userspace");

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
