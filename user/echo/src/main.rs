//! Reads one message from `peer`, logs it with its stamp, and replies `pong`.
#![no_std]
#![no_main]

use sumi_rt::{MsgInfo, bootstrap, channel_read_blocking, channel_write, debug_format};

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let (Some(log), Some(peer)) = (boot.take("debug_log"), boot.take("peer")) else {
        return 1;
    };
    let mut buf = [0u8; 64];
    let mut info = MsgInfo::default();
    if channel_read_blocking(peer, &mut buf, &mut [], &mut info).is_err() {
        return 2;
    }
    let text = core::str::from_utf8(&buf[..info.bytes as usize]).unwrap_or("?");
    let _ = debug_format(
        log,
        format_args!(
            "message \"{text}\" from pid {} uid {}",
            info.stamp.pid, info.stamp.uid
        ),
    );
    if channel_write(peer, b"pong", &[]).is_err() {
        return 3;
    }
    0
}
