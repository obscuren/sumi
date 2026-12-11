//! `date [-u]`: the date and time, `Fri 11 Dec 2026 14:03:07 CET`, in the zone of `TZ` or, without
//! one, the system's (`console.conf`'s `timezone`: [`tools::system::local_zone`]); `-u` prints UTC.
//! It cannot set the clock. The time is `std`'s `SystemTime`, as `uptime`'s is.

use std::process::ExitCode;
use std::time::{Duration, SystemTime};

use tools::system::{date_line, local_zone};
use tools::{Out, no_operands, specs};

fn main() -> ExitCode {
    let args = specs::DATE.args();
    no_operands(&specs::DATE, &args);
    let wall = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or(Duration::ZERO);
    let zone = if args.has("u") {
        sumi_tz::Rule::UTC
    } else {
        local_zone()
    };
    let unix = i64::try_from(wall.as_secs()).unwrap_or(i64::MAX);
    let mut out = Out::new("date");
    out.line(date_line(unix, &zone).as_bytes());
    out.flush();
    ExitCode::SUCCESS
}
