//! `date [-u] [-d @SECONDS]`: the date and time, `Fri 11 Dec 2026 14:03:07 CET`, in the zone of `TZ` or, without
//! one, the system's (`console.conf`'s `timezone`: [`tools::system::local_zone`]); `-u` prints UTC, `-d @N` the instant N seconds since 1970 (negative: before).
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
    let unix = match args.value("d") {
        None => i64::try_from(wall.as_secs()).unwrap_or(i64::MAX),
        Some(at) => at
            .strip_prefix('@')
            .and_then(|n| n.parse::<i64>().ok())
            .unwrap_or_else(|| {
                specs::DATE.usage_error(&format!("-d: `{at}` is not @SECONDS since 1970"))
            }),
    };
    let mut out = Out::new("date");
    out.line(date_line(unix, &zone).as_bytes());
    out.flush();
    ExitCode::SUCCESS
}
