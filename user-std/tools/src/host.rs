//! `host`'s command line and texts (phase 11 spec §5.6), BIND's. The lookup is `dnsd`'s.

use std::net::Ipv4Addr;

use sumi_net::NetError;
use sumi_proto::dns::Resolved;

/// The name to look up.
///
/// # Errors
///
/// What is wrong with the command line. An address is refused: BIND's `host` looks up its
/// name, which `dnsd` cannot (spec §5.5).
pub fn name(args: &sumi_args::Parsed) -> Result<String, String> {
    match args.operands.as_slice() {
        [name] if name.parse::<Ipv4Addr>().is_ok() => {
            Err(format!("{name}: only names are looked up, not addresses"))
        }
        [name] => Ok(name.clone()),
        [] => Err("missing name".into()),
        _ => Err("too many operands".into()),
    }
}

/// What `host` prints for `answer`, each line ended, and its exit code: the addresses of
/// `name`, or that there are none or no server said.
///
/// # Errors
///
/// Why the name was not looked up, for standard error.
pub fn show(name: &str, answer: &Result<Resolved, NetError>) -> Result<(String, u8), String> {
    let none = match answer {
        Ok(found) => {
            let name = name.strip_suffix('.').unwrap_or(name);
            let lines = found
                .addrs
                .iter()
                .map(|&a| format!("{name} has address {}\n", Ipv4Addr::from(a)));
            return Ok((lines.collect(), 0));
        }
        // `dnsd` does not tell a name with no IPv4 address from no such name.
        Err(NetError::NotFound) => format!("Host {name} not found: 3(NXDOMAIN)\n"),
        Err(NetError::TimedOut | NetError::Deadline) => {
            ";; connection timed out; no servers could be reached\n".into()
        }
        Err(NetError::Unreachable) => ";; no servers could be reached\n".into(),
        Err(NetError::Invalid) => return Err(format!("'{name}' is not a legal name")),
        Err(NetError::Busy) => return Err("too many lookups are waiting; try again".into()),
        Err(other) => return Err(format!("the name service: {other:?}")),
    };
    Ok((none, 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::specs;

    fn failed(name: &str, e: NetError) -> Result<(String, u8), String> {
        show(name, &Err(e))
    }

    #[test]
    fn host_prints_addresses() {
        let found = Ok(Resolved {
            ttl_s: 60,
            addrs: vec![[93, 184, 216, 34], [10, 0, 2, 2]],
        });
        let text = "example.com has address 93.184.216.34\n\
                    example.com has address 10.0.2.2\n";
        assert_eq!(show("example.com", &found), Ok((text.into(), 0)));
        // The dot that ends a full name is not shown, as BIND shows none.
        assert_eq!(show("example.com.", &found), Ok((text.into(), 0)));
    }

    #[test]
    fn host_not_found() {
        assert_eq!(
            failed("nope.test", NetError::NotFound),
            Ok(("Host nope.test not found: 3(NXDOMAIN)\n".into(), 1))
        );
        // `dnsd`'s verdict, and the tool's own wait running out at the same moment.
        for e in [NetError::TimedOut, NetError::Deadline] {
            assert_eq!(
                failed("nope.test", e),
                Ok((
                    ";; connection timed out; no servers could be reached\n".into(),
                    1
                ))
            );
        }
        assert_eq!(
            failed("nope.test", NetError::Unreachable),
            Ok((";; no servers could be reached\n".into(), 1))
        );
    }

    #[test]
    fn host_says_what_stopped_it() {
        assert_eq!(
            failed("a..b", NetError::Invalid),
            Err("'a..b' is not a legal name".into())
        );
        assert_eq!(
            failed("a.test", NetError::Busy),
            Err("too many lookups are waiting; try again".into())
        );
    }

    #[test]
    fn host_takes_one_name() {
        let ask = |line: &str| {
            let words = line.split_whitespace().map(String::from);
            name(&specs::HOST.parse(words).unwrap())
        };
        assert_eq!(ask("example.com"), Ok("example.com".into()));
        assert_eq!(ask(""), Err("missing name".into()));
        assert_eq!(ask("a.test 10.0.2.3"), Err("too many operands".into()));
        assert_eq!(
            ask("10.0.2.2"),
            Err("10.0.2.2: only names are looked up, not addresses".into())
        );
    }
}
