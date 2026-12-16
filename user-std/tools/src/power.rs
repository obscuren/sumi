//! Commands submitted to init through the privileged power mount.
use std::process::ExitCode;
use sumi_args::{Parsed, Spec};
use sumi_proto::power::{ACTION_POWER_OFF, ACTION_REBOOT, DELAY_MAX_S, MESSAGE_MAX};
use sumi_tz::Rule;

#[derive(Debug, PartialEq, Eq)]
enum Request {
    Schedule {
        action: u8,
        delay_s: u32,
        message: String,
    },
    Cancel {
        message: String,
    },
}

fn delay(text: &str, now: i64, zone: &Rule) -> Option<u32> {
    if text == "now" {
        return Some(0);
    }
    if let Some(minutes) = text.strip_prefix('+') {
        if !minutes.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        return minutes
            .parse::<u32>()
            .ok()?
            .checked_mul(60)
            .filter(|n| *n <= DELAY_MAX_S);
    }
    let (h, m) = text.split_once(':')?;
    if h.len() != 2 || m.len() != 2 || !h.bytes().chain(m.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (hour, minute) = (h.parse::<u8>().ok()?, m.parse::<u8>().ok()?);
    if hour >= 24 || minute >= 60 {
        return None;
    }
    // Find the next real occurrence. A repeated hour may have another
    // occurrence today, and the spring transition can skip a minute.
    let first = 60 - u32::from(zone.calendar(now).second);
    (first..=DELAY_MAX_S).step_by(60).find(|s| {
        let Some(t) = now.checked_add(i64::from(*s)) else {
            return false;
        };
        let c = zone.calendar(t);
        (c.hour, c.minute, c.second) == (hour, minute, 0)
    })
}

fn parse(cmd: &Spec, args: &Parsed, now: i64, zone: &Rule) -> Result<Request, String> {
    if cmd.name != "shutdown" {
        if !args.operands.is_empty() {
            return Err("unexpected operand".into());
        }
        return Ok(Request::Schedule {
            action: if cmd.name == "reboot" {
                ACTION_REBOOT
            } else {
                ACTION_POWER_OFF
            },
            delay_s: 0,
            message: String::new(),
        });
    }
    let off = args.has("P") || args.has("h");
    if (args.has("r") && off) || (args.has("c") && (off || args.has("r"))) {
        return Err("select only one action".into());
    }
    let mut operands = args.operands.iter();
    let time = if args.has("c") {
        None
    } else {
        Some(operands.next().map_or("+1", String::as_str))
    };
    let message = operands.as_slice().join(" ");
    if message.len() > MESSAGE_MAX {
        return Err(format!("message exceeds {MESSAGE_MAX} bytes"));
    }
    let Some(time) = time else {
        return Ok(Request::Cancel { message });
    };
    let delay_s = delay(time, now, zone).ok_or_else(|| format!("invalid time: {time}"))?;
    Ok(Request::Schedule {
        action: if args.has("r") {
            ACTION_REBOOT
        } else {
            ACTION_POWER_OFF
        },
        delay_s,
        message,
    })
}

pub fn run(cmd: &Spec) -> ExitCode {
    let args = cmd.args_until_operand();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let zone = crate::system::zone_of(
        None,
        std::fs::read("/etc/console.conf").map_err(|e| e.to_string()),
    );
    let request = parse(cmd, &args, now, &zone).unwrap_or_else(|e| cmd.usage_error(&e));
    #[cfg(not(target_os = "sumi"))]
    {
        let _ = request;
        crate::only_on_sumi(cmd.name)
    }
    #[cfg(target_os = "sumi")]
    {
        if let Err((code, why)) = submit(&request) {
            eprintln!("{}: {why}", cmd.name);
            return ExitCode::from(code);
        }
        if let Request::Schedule {
            action, delay_s, ..
        } = request
            && delay_s != 0
        {
            let action = if action == ACTION_REBOOT {
                "Reboot"
            } else {
                "Power-off"
            };
            let date = crate::system::date_line(now + i64::from(delay_s), &zone);
            println!("{action} scheduled for {date}. Cancel with sudo shutdown -c.");
        }
        ExitCode::SUCCESS
    }
}

#[cfg(target_os = "sumi")]
fn submit(request: &Request) -> Result<(), (u8, String)> {
    use sumi_proto::{BUSY, NOT_FOUND, OK, UNAVAILABLE, from_error, header::Header, power};
    use sumi_rt::{call, deadline_after, handle_close, ns, supervise::StatusName};
    let mut out = [0; 512];
    let mut reply = [0; 64];
    let failure = |s| (3, format!("{}", StatusName(s)));
    let n = match request {
        Request::Schedule {
            action,
            delay_s,
            message,
        } => power::Schedule {
            action: *action,
            delay_s: *delay_s,
            message,
        }
        .encode(&mut out),
        Request::Cancel { message } => power::Cancel { message }.encode(&mut out),
    }
    .map_err(failure)?;
    let view = ns::root().ok_or((3, "no namespace".into()))?;
    let until = deadline_after(5_000_000_000);
    let (c, _) = ns::open(view, sumi_config::POWER_NODE, 0, until).map_err(|s| match s {
        NOT_FOUND | UNAVAILABLE => (1, "run it with sudo".into()),
        _ => failure(s),
    })?;
    let result = call(c, &mut out[..n], &[], &mut reply, &mut [], until);
    let _ = handle_close(c);
    let info = result.map_err(from_error).map_err(failure)?;
    let h = Header::decode(&reply[..info.bytes as usize]).map_err(failure)?;
    match h.status {
        OK => Ok(()),
        NOT_FOUND => Err((1, "no shutdown is pending".into())),
        BUSY => Err((1, "the system is already going down".into())),
        s => Err(failure(s)),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::specs::*;

    fn request(words: &[&str], now: i64, zone: &Rule) -> Result<Request, String> {
        let args = SHUTDOWN
            .parse_until_operand(words.iter().map(|s| s.to_string()))
            .map_err(|e| format!("{e:?}"))?;
        parse(&SHUTDOWN, &args, now, zone)
    }
    #[test]
    fn relative_and_immediate() {
        for (words, delay, action) in [
            (&[][..], 60, ACTION_POWER_OFF),
            (&["now"], 0, ACTION_POWER_OFF),
            (&["-h", "now"], 0, ACTION_POWER_OFF),
            (&["-P", "+10080"], 604800, ACTION_POWER_OFF),
            (&["-r", "+5"], 300, ACTION_REBOOT),
        ] {
            assert_eq!(
                request(words, 0, &Rule::UTC),
                Ok(Request::Schedule {
                    action,
                    delay_s: delay,
                    message: String::new()
                })
            );
        }
    }
    #[test]
    fn wall_clock_tracks_the_next_real_local_minute() {
        let zone = Rule::parse("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
        for (now, time, delay) in [
            (13 * 3600, "14:05", 300),
            (13 * 3600 + 330, "14:05", 86370),
            (1774742400, "03:30", 5400),
        ] {
            assert_eq!(
                request(&[time], now, &zone),
                Ok(Request::Schedule {
                    action: ACTION_POWER_OFF,
                    delay_s: delay,
                    message: String::new()
                })
            );
        }
    }
    #[test]
    fn invalid_and_cancel() {
        for arg in ["+10081", "-k", "24:00", "10:60", "+", "bye", "-rc"] {
            assert!(request(&[arg], 0, &Rule::UTC).is_err());
        }
        assert!(request(&["now", &"x".repeat(201)], 0, &Rule::UTC).is_err());
        assert_eq!(
            request(&["-c", "never", "mind"], 0, &Rule::UTC),
            Ok(Request::Cancel {
                message: "never mind".into()
            })
        );
        assert_eq!(
            request(&["+5", "bye", "-now"], 0, &Rule::UTC),
            Ok(Request::Schedule {
                action: ACTION_POWER_OFF,
                delay_s: 300,
                message: "bye -now".into()
            })
        );
    }
    #[test]
    fn aliases_are_immediate_and_reject_operands() {
        for (cmd, action) in [(&REBOOT, ACTION_REBOOT), (&POWEROFF, ACTION_POWER_OFF)] {
            let args = cmd.parse(["now".into()].into_iter()).unwrap();
            assert!(parse(cmd, &args, 0, &Rule::UTC).is_err());
            assert_eq!(
                parse(cmd, &Default::default(), 0, &Rule::UTC),
                Ok(Request::Schedule {
                    action,
                    delay_s: 0,
                    message: String::new()
                })
            );
        }
    }
}
