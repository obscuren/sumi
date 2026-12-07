//! The first userspace program: starts `echo` as uid 1000 in a limited child job, exchanges a
//! stamped message with it, and waits for it to exit.
#![no_std]
#![no_main]

use sumi_rt::{
    JobLimits, MsgInfo, SIG_EXITED, SpawnIdentity, WAIT_FOREVER, bootstrap, channel_create,
    channel_read_blocking, channel_write, debug_format, debug_write, handle_duplicate, job_create,
    rights, spawn, wait_one,
};

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(root), Some(authority), Some(echo_elf)) = (
        boot.take("debug_log"),
        boot.take("root_job"),
        boot.take("identity_authority"),
        boot.take("echo_elf"),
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

    match wait_one(echo, SIG_EXITED, WAIT_FOREVER) {
        Ok(_) => 0,
        Err(_) => 8,
    }
}
