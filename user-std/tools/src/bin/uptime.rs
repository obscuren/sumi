//! `uptime`: the wall time in the local zone (`TZ`, else `console.conf`'s `timezone`, else UTC:
//! [`tools::system::local_zone`]) and the time since boot ([`tools::system::uptime_line`]).
//! The wall time is `std`'s `SystemTime`: on Sumi `/dev/rtc0` read once, or, in a view without
//! it, the time since 1970 counted from boot (`std`'s fallback; plan 7e ruling L21). The time
//! since boot is the kernel's clock (`clock_get`).

use std::process::ExitCode;
use std::time::{Duration, SystemTime};

use tools::system::{local_zone, uptime_line};
use tools::{Out, no_operands, platform, specs};

fn main() -> ExitCode {
    let args = specs::UPTIME.args();
    no_operands(&specs::UPTIME, &args);
    let wall = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or(Duration::ZERO);
    let mut out = Out::new("uptime");
    out.line(uptime_line(wall, platform::since_boot(), &local_zone()).as_bytes());
    out.flush();
    ExitCode::SUCCESS
}
