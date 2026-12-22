//! The clock service (`clockd`, phase 12 part A), a direct child of `init`: it reads the
//! hardware clock once, sets the kernel's clock with it and ends. After that every program
//! reads the time from the kernel (`wall_clock_get`).
//!
//! Bootstrap: `debug_log`; `ns` (its view: `/boot` and, if the machine has a clock,
//! `/dev/rtc0`); `clock_authority` (`SET_CLOCK`: the right to set the clock, which `init` gives
//! to this service alone, so that this small program is all that can).
//!
//! It always tells the kernel something. A clock that is missing, does not answer or has lost
//! its time (`sumi_rtc::date`: before 2026) makes it say that the system has no date: until
//! somebody has spoken, the programs that want the date wait for it. It logs one line, the
//! date or why there is none (`sumi_rtc::Answer`).
//!
//! It serves nothing, so it does not read its `lifecycle`: it has ended long before a shutdown
//! asks it to, and at worst is killed while it waits for a clock that does not answer.
//!
//! Exit codes: 0 the kernel was told, a date or none; 1 a bootstrap handle is missing; 2 the
//! kernel refused the call.
#![no_std]
#![no_main]

use sumi_proto::header::HEADER_LEN;
use sumi_proto::rtc::{GetTime, Time};
use sumi_proto::{NOT_FOUND, Status, UNAVAILABLE, from_error};
use sumi_rt::supervise::sleep;
use sumi_rt::{
    Handle, bootstrap, call, clock_get, deadline_after, debug_format, debug_write, handle_close,
    ns, wall_clock_set,
};
use sumi_rtc::Answer;

/// Where `devd` binds the hardware clock.
const CLOCK: &str = "/dev/rtc0";
/// How often the clock is asked, and how long each time may take, the open included.
const TRIES: u32 = 3;
const TRY_NS: u64 = 1_000_000_000;
/// The pause before asking again: a torn reading is over by then. Short, as the start of the
/// system may be waiting for the date.
const PAUSE_NS: u64 = 100_000_000;
/// The pause between two opens within one try, while the driver restarts.
const RETRY_NS: u64 = 50_000_000;

/// Opens the clock through `view`. A driver that has just crashed leaves a dead mount, which
/// answers `UNAVAILABLE` at once until `devd` has started the driver again: that is waited for
/// until `deadline`, or all the tries would be over before it is back. A clock that is not
/// there (`NOT_FOUND`, for which [`ns::open_wait`] would wait too) is said at once: the start
/// has waited for it already, and the view does not change.
fn open(view: Handle, deadline: u64) -> Result<Handle, Status> {
    loop {
        match ns::open(view, CLOCK, 0, deadline) {
            Err(UNAVAILABLE) if clock_get().saturating_add(RETRY_NS) < deadline => sleep(RETRY_NS),
            opened => return opened.map(|(clock, _)| clock),
        }
    }
}

/// One reading of the clock through the view `view`, in Unix seconds.
fn read(view: Handle) -> Result<i64, Status> {
    let deadline = deadline_after(TRY_NS);
    let clock = open(view, deadline)?;
    let mut request = [0u8; HEADER_LEN];
    let mut reply = [0u8; 64];
    let time = GetTime.encode(&mut request).and_then(|n| {
        let info = call(clock, &mut request[..n], &[], &mut reply, &mut [], deadline)
            .map_err(from_error)?;
        Time::decode(&reply[..(info.bytes as usize).min(reply.len())])
    });
    let _ = handle_close(clock);
    time.map(|t| t.unix_seconds)
}

/// Asks the clock up to [`TRIES`] times. There is no device only if no try found one: a driver
/// that goes away while it is asked is a clock that does not answer.
fn ask(view: Handle) -> Answer {
    let mut answer = Answer::NoDevice;
    for n in 0..TRIES {
        if n > 0 {
            sleep(PAUSE_NS);
        }
        match read(view) {
            Ok(seconds) => return Answer::Seconds(seconds),
            Err(NOT_FOUND) => {}
            Err(_) => answer = Answer::Silent,
        }
    }
    answer
}

#[unsafe(no_mangle)]
fn main() -> i64 {
    let mut boot = bootstrap();
    let Some(log) = boot.take("debug_log") else {
        return 1;
    };
    let (Some(view), Some(authority)) = (boot.take("ns"), boot.take("clock_authority")) else {
        let _ = debug_write(log, "missing ns or clock_authority");
        return 1;
    };
    let answer = ask(view);
    // Set first, then logged: each moment since the reading is a moment the clock is behind.
    if let Err(e) = wall_clock_set(authority, answer.date()) {
        let _ = debug_format(log, format_args!("cannot set the clock: {e:?}"));
        return 2;
    }
    let _ = debug_format(log, format_args!("{answer}"));
    0
}
