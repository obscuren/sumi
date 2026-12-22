//! The start-up message check's child (the services boot, `selftest`'s `startup_message`): it
//! decodes its start-up message with `Bootstrap::startup` and sends it back, encoded again,
//! over `report` as one message, so `selftest` can compare it with what it passed.
//!
//! With the one argument `wall_clock` it is `selftest`'s `wall_clock` check's child instead: it
//! reads the wall clock once, with nothing but these two handles (no `ns`, so no view of any
//! kind), and sends what `wall_clock_get` gave: 8 bytes, little-endian, the nanoseconds since
//! 1970, 0 for no date, or the (negative) error's code.
//!
//! Bootstrap: `debug_log`, `report`.
//!
//! Exit codes: 0 it reported; 1 `report` is missing; 2 the report could not be encoded or
//! sent.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec;

use sumi_rt::{bootstrap, channel_write, handle_close, wall_clock_get};

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let _log = boot.take("debug_log");
    let Some(report) = boot.take("report") else {
        return 1;
    };
    let startup = boot.startup();
    if startup.args.get(1..) == Some(&[b"wall_clock".as_slice()]) {
        let read = match wall_clock_get() {
            Ok(ns) => ns.unwrap_or(0) as i64,
            Err(e) => e as i64,
        };
        let sent = channel_write(report, &read.to_le_bytes(), &[]);
        let _ = handle_close(report);
        return if sent.is_ok() { 0 } else { 2 };
    }
    let mut bytes = vec![0u8; startup.encoded_len()];
    let sent = startup
        .encode(&mut bytes)
        .ok()
        .and_then(|n| channel_write(report, &bytes[..n], &[]).ok());
    let _ = handle_close(report);
    if sent.is_some() { 0 } else { 2 }
}
