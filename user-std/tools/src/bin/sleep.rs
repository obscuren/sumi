//! `sleep NUMBER[s|m|h]...`: waits for the sum of the times ([`tools::system::duration`]).
//! Ctrl+C ends it (it does not handle interrupts, so its pipeline is killed).

use std::process::ExitCode;
use std::time::Duration;

use tools::specs;
use tools::system::duration;

fn main() -> ExitCode {
    let args = specs::SLEEP.args();
    if args.operands.is_empty() {
        specs::SLEEP.usage_error("missing operand");
    }
    let mut total = Duration::ZERO;
    for operand in &args.operands {
        let time = duration(operand).unwrap_or_else(|e| specs::SLEEP.usage_error(&e));
        total = total.checked_add(time).unwrap_or_else(|| {
            specs::SLEEP.usage_error(&format!("invalid time interval '{operand}'"))
        });
    }
    std::thread::sleep(total);
    ExitCode::SUCCESS
}
