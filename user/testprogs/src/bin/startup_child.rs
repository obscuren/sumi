//! The start-up message check's child (the services boot, `selftest`'s `startup_message`): it
//! decodes its start-up message with `Bootstrap::startup` and sends it back, encoded again,
//! over `report` as one message, so `selftest` can compare it with what it passed.
//!
//! Bootstrap: `debug_log`, `report`.
//!
//! Exit codes: 0 it reported; 1 `report` is missing; 2 the report could not be encoded or
//! sent.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec;

use sumi_rt::{bootstrap, channel_write, handle_close};

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let _log = boot.take("debug_log");
    let Some(report) = boot.take("report") else {
        return 1;
    };
    let startup = boot.startup();
    let mut bytes = vec![0u8; startup.encoded_len()];
    let sent = startup
        .encode(&mut bytes)
        .ok()
        .and_then(|n| channel_write(report, &bytes[..n], &[]).ok());
    let _ = handle_close(report);
    if sent.is_some() { 0 } else { 2 }
}
