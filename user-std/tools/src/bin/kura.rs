//! Ordinary client. No block device, ambient administrator, or raw UID.
#![cfg_attr(target_os = "sumi", feature(sumi_ext))]
use std::process::ExitCode;
use sumi_args::Parsed;
use sumi_proto::kura::{Op, Request};
use tools::specs::KURA;

#[cfg(any(test, target_os = "sumi"))]
#[path = "kura/browser.rs"]
mod browser;
#[path = "kura/restore.rs"]
mod restore;
fn size(s: &str) -> Option<u64> {
    let digits = s.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits
        .parse::<u64>()
        .ok()?
        .checked_mul(match s.strip_prefix(digits)? {
            "" => 1,
            "K" | "KiB" => 1024,
            "M" | "MiB" => 1 << 20,
            "G" | "GiB" => 1 << 30,
            "T" | "TiB" => 1 << 40,
            _ => return None,
        })
}
enum Command {
    Manage(Request),
    Paths(Vec<String>),
    Purge(String, bool),
    PurgeList(String),
    Versions(String),
}
fn managed(s: &str) -> String {
    if s.starts_with("data/") {
        s.into()
    } else {
        format!("data/{s}")
    }
}
fn parse(a: &Parsed) -> Option<Command> {
    let [cmd, tail @ ..] = a.operands.as_slice() else {
        return None;
    };
    if cmd == "purge" {
        let [path] = tail else { return None };
        if path.is_empty()
            || path.split('/').any(|s| s == ".." || s == ".versions")
            || ["info", "remove", "warn", "before", "snapshots"]
                .iter()
                .any(|k| a.has(k))
        {
            return None;
        }
        return match (a.has("list"), a.has("force")) {
            (true, false) => Some(Command::PurgeList(path.clone())),
            (false, f) => Some(Command::Purge(path.clone(), f)),
            _ => None,
        };
    }
    if a.has("force") {
        return None;
    }
    let flags = ["list", "info", "remove"]
        .iter()
        .filter(|s| a.has(s))
        .count();
    if flags > 1 || (flags != 0 && cmd != "snap") || (a.has("warn") && cmd != "quota") {
        return None;
    }
    if cmd == "clean" {
        if a.has("snapshots") {
            let [v] = tail else { return None };
            let mut q = Request::new(Op::Trim);
            q.volume = v.clone();
            if let Some(date) = a.value("before") {
                q.value = sumi_proto::kura::parse_date(date).ok()?;
            }
            return Some(Command::Manage(q));
        }
        if tail.is_empty() || a.has("before") {
            return None;
        }
        return Some(Command::Paths(tail.to_vec()));
    }
    if a.has("snapshots") || a.has("before") {
        return None;
    }
    let mut q = Request::new(Op::Usage);
    match (cmd.as_str(), tail) {
        ("usage", []) => {}
        ("usage", [vol]) => q.volume = vol.clone(),
        ("versions", [path]) => return Some(Command::Versions(path.clone())),
        ("volume", [sub]) if sub == "list" => q.op = Op::Volumes,
        ("volume", [sub, name]) => {
            q.op = match sub.as_str() {
                "create" => Op::Create,
                "remove" => Op::Remove,
                _ => return None,
            };
            q.volume = managed(name);
        }
        ("volume", [sub, name, n]) => {
            q.op = match sub.as_str() {
                "reserve" => Op::Reserve,
                "limit" => Op::Limit,
                _ => return None,
            };
            q.volume = managed(name);
            q.value = size(n)?;
        }
        ("quota", [name, n]) => {
            if !sumi_accounts::files::valid_name(name) {
                return None;
            }
            q.op = Op::Quota;
            q.volume = format!("home/{name}");
            q.value = size(n)?;
            q.warning = match a.value("warn") {
                Some(s) => size(s)?,
                None => 0,
            };
            if q.value != 0 && q.warning > q.value {
                return None;
            }
        }
        ("snap", args) if flags == 1 && args.len() <= 1 => {
            q.volume = args.first().cloned().unwrap_or_default();
            if a.has("list") {
                q.op = Op::Points;
            } else {
                q.op = if a.has("remove") { Op::Drop } else { Op::Info };
                q.value = a
                    .value("remove")
                    .or_else(|| a.value("info"))?
                    .parse()
                    .ok()?;
                if q.value == 0 {
                    return None;
                }
            }
        }
        ("snap", args) if flags == 0 => {
            q.op = Op::Save;
            match args {
                [] => {}
                [vol]
                    if vol.contains('/')
                        || matches!(
                            vol.as_str(),
                            "var" | "etc" | "usr" | "applications" | "sys"
                        ) =>
                {
                    q.volume = vol.clone()
                }
                [name] => q.label = name.clone(),
                [vol, name] => {
                    q.volume = vol.clone();
                    q.label = name.clone();
                }
                _ => return None,
            }
        }
        _ => return None,
    }
    Some(Command::Manage(q))
}
fn main() -> ExitCode {
    let mut raw = std::env::args().skip(1);
    if raw.next().as_deref() == Some("restore") {
        return restore::main(raw.collect());
    }
    let a = KURA.args();
    let cmd = parse(&a).unwrap_or_else(|| KURA.usage_error("invalid command, option or size"));
    #[cfg(target_os = "sumi")]
    match guest::run(cmd) {
        Ok(()) => ExitCode::SUCCESS,
        Err(s) => {
            eprintln!("kura: {}", sumi_rt::supervise::StatusName(s));
            ExitCode::FAILURE
        }
    }
    #[cfg(not(target_os = "sumi"))]
    {
        match cmd {
            Command::Manage(q) => drop(q),
            Command::Paths(paths) => drop(paths),
            Command::Purge(path, force) => drop((path, force)),
            Command::PurgeList(path) => drop(path),
            Command::Versions(path) => drop(path),
        }
        eprintln!("kura: requires a running Sumi system");
        ExitCode::FAILURE
    }
}
#[cfg(target_os = "sumi")]
mod guest {
    use super::*;
    use sumi_proto::{
        BAD_MESSAGE, BUSY, OK, Status, UNAVAILABLE, dir, from_error,
        header::Header,
        kura::{MAX, Page, Row, VersionPage, Versions},
    };
    use sumi_rt::{Handle, call, deadline_after, handle_close, ns, privilege, random_get};
    fn show(row: Row) {
        match row {
            Row::End => (),
            Row::Volume {
                name,
                uuid,
                logical,
                live,
                history,
                automatic,
                charged,
                limit,
                warning,
                reserve,
                jobs,
                total,
                free,
                pending,
                system,
            } => {
                println!(
                    "{name} {:032x}  logical {logical}  live {live}  history {history}  automatic {automatic}",
                    u128::from_be_bytes(uuid)
                );
                let state = if limit != 0 && charged > limit {
                    " OVER LIMIT"
                } else if warning != 0 && charged >= warning {
                    " WARNING"
                } else {
                    ""
                };
                println!(
                    "charged {charged}  limit {limit}  warning {warning}  reserve {reserve}  jobs {jobs}{state}"
                );
                println!("pool {total}  free {free}  pending {pending}  system reserve {system}");
            }
            Row::Point {
                name,
                guid,
                number,
                kind,
                cut,
                holds,
                unique,
                removed,
                trace,
            } => {
                let ty = match kind {
                    1 => "manual",
                    2 => "automatic",
                    3 => "protected",
                    _ => "unknown",
                };
                let state = if removed { " removing" } else { "" };
                println!(
                    "{number} {name} {ty} {:032x} cut {cut} holds {holds} unique {unique}{state}",
                    u128::from_be_bytes(guid)
                );
                if !trace.is_empty() {
                    println!("  {trace}");
                }
            }
            Row::Applied { id, commit } => {
                println!("committed {commit} {:032x}", u128::from_be_bytes(id))
            }
            Row::Version {
                name,
                guid,
                number,
                identity,
                size,
                mtime,
                ctime,
            } => println!(
                "{number} {name} {size} bytes modified {mtime} changed {ctime} {:032x} version {:032x}",
                u128::from_be_bytes(guid),
                u128::from_be_bytes(identity)
            ),
            Row::Report { text, .. } => println!("{text}"),
            Row::Health { state, read_only } => {
                let word = state.word();
                let warning = if read_only && !word.contains("read-only") {
                    "  READ-ONLY"
                } else {
                    ""
                };
                println!("pool {word}{warning}");
            }
        }
    }
    fn exchange(
        h: Handle,
        msg: &mut [u8],
        versions: bool,
        maintenance: bool,
    ) -> Result<Page, Status> {
        let mut b = [0; MAX];
        let reply = call(
            h,
            msg,
            &[],
            &mut b,
            &mut [],
            deadline_after(if maintenance {
                120_000_000_000
            } else {
                10_000_000_000
            }),
        );
        let _ = handle_close(h);
        let info = reply.map_err(|_| UNAVAILABLE)?;
        let bytes = b.get(..info.bytes as usize).ok_or(BAD_MESSAGE)?;
        let header = Header::decode(bytes)?;
        let req = Header::decode(msg)?;
        if header.ordinal != req.ordinal
            || header.txid != req.txid
            || header.flags != 0
            || info.handles != 0
        {
            return Err(BAD_MESSAGE);
        }
        if header.status != OK {
            return Err(header.status);
        }
        if versions {
            Ok(VersionPage::decode(bytes)?.0)
        } else {
            Page::decode(bytes)
        }
    }
    fn unprivileged(view: Handle, q: &Request) -> Result<Page, Status> {
        let mut b = [0; MAX];
        let n = q.encode(&mut b)?;
        let (h, _) = ns::open(view, "/home", dir::DIRECTORY, deadline_after(5_000_000_000))?;
        exchange(h, &mut b[..n], false, q.op == Op::Purge)
    }
    fn manage(view: Handle, q: &Request) -> Result<Page, Status> {
        let ordinary = unprivileged(view, q);
        if matches!(ordinary,Err(s) if s==from_error(sumi_rt::Error::AccessDenied)) {
            let mut b = [0; MAX];
            let n = q.encode(&mut b)?;
            let h = privilege::request(
                view,
                q.op.action(),
                &q.target(),
                deadline_after(if q.op == Op::Purge {
                    180_000_000_000
                } else {
                    120_000_000_000
                }),
            )?;
            return exchange(h, &mut b[..n], false, q.op == Op::Purge);
        }
        ordinary
    }
    pub fn run(cmd: Command) -> Result<(), Status> {
        let view = ns::root().ok_or(UNAVAILABLE)?;
        let result = run_on(view, cmd);
        let _ = handle_close(view);
        result
    }
    fn purge_names(path: &str) -> Result<(), Status> {
        let history = std::path::Path::new(path).join(".versions");
        let mut names = std::collections::BTreeSet::new();
        for point in std::fs::read_dir(history).map_err(|_| UNAVAILABLE)? {
            let dir = point.map_err(|_| UNAVAILABLE)?.path();
            for entry in std::fs::read_dir(dir).map_err(|_| UNAVAILABLE)? {
                let item = entry.map_err(|_| UNAVAILABLE)?;
                // Check the saved entry as this caller, even if its parent is public.
                if std::fs::File::open(item.path()).is_ok()
                    || std::fs::read_dir(item.path()).is_ok()
                {
                    names.insert(item.file_name());
                    if names.len() > 4096 {
                        return Err(BUSY);
                    }
                }
            }
        }
        for name in names {
            println!("{name:?}")
        }
        Ok(())
    }
    fn run_on(view: Handle, cmd: Command) -> Result<(), Status> {
        match cmd {
            Command::PurgeList(path) => return purge_names(&path),
            Command::Purge(path, force) => {
                use std::io::IsTerminal;
                let absolute = std::path::absolute(path).map_err(|_| BAD_MESSAGE)?;
                let mut q = Request::new(Op::Purge);
                q.volume = absolute
                    .to_str()
                    .ok_or(BAD_MESSAGE)?
                    .trim_end_matches('/')
                    .into();
                if !sumi_proto::kura::clean_path(&q.volume) {
                    return Err(BAD_MESSAGE);
                }
                if !force {
                    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
                        return Err(BAD_MESSAGE);
                    }
                    eprint!(
                        "Permanently remove {:?} from live and saved trees and discard the whole pool's recovery window? [y/N] ",
                        q.volume
                    );
                    let mut line = String::new();
                    std::io::stdin()
                        .read_line(&mut line)
                        .map_err(|_| UNAVAILABLE)?;
                    if !matches!(line.trim(), "y" | "Y" | "yes") {
                        return Err(from_error(sumi_rt::Error::AccessDenied));
                    }
                }
                return run_on(view, Command::Manage(q));
            }
            Command::Paths(paths) => {
                let mut failed = None;
                for path in paths {
                    let attempt = (|| {
                        if path.is_empty() || path.split('/').any(|s| s == "..") {
                            return Err(BAD_MESSAGE);
                        }
                        let p = std::path::absolute(&path).map_err(|_| BAD_MESSAGE)?;
                        let mut q = Request::new(Op::Clean);
                        q.volume = p.to_str().ok_or(BAD_MESSAGE)?.trim_end_matches('/').into();
                        if !sumi_proto::kura::clean_path(&q.volume) {
                            return Err(BAD_MESSAGE);
                        }
                        run_on(view, Command::Manage(q))
                    })();
                    match attempt {
                        Ok(()) => println!("cleaned {path:?}"),
                        Err(s) => {
                            eprintln!(
                                "kura clean {path:?} failed {}",
                                sumi_rt::supervise::StatusName(s)
                            );
                            failed = Some(s);
                        }
                    }
                }
                if let Some(s) = failed {
                    return Err(s);
                }
            }
            Command::Manage(mut q) => {
                if q.op.changes() {
                    let mut b = [0; 8];
                    random_get(&mut b).map_err(from_error)?;
                    q.nonce = u64::from_le_bytes(b).max(1);
                    q.revision = manage(view, &Request::new(Op::Volumes))?.revision;
                }
                loop {
                    let p = match manage(view, &q) {
                        Err(UNAVAILABLE) if q.op.changes() => manage(view, &q)?,
                        r => r?,
                    };
                    show(p.row);
                    if p.next == 0 {
                        break;
                    }
                    q.revision = p.revision;
                    q.cursor = p.next;
                }
                if q.op == Op::Quota || matches!(q.op, Op::Limit | Op::Reserve) {
                    let mut info = Request::new(Op::Usage);
                    info.volume = q.volume;
                    // A summary is optional. Do not request a second
                    // privilege to inspect another owner's private usage.
                    if let Ok(p) = unprivileged(view, &info) {
                        show(p.row);
                    }
                }
            }
            Command::Versions(path) => {
                let absolute = std::path::absolute(path).map_err(|_| BAD_MESSAGE)?;
                let dir = absolute
                    .parent()
                    .and_then(|d| d.to_str())
                    .ok_or(BAD_MESSAGE)?;
                let name = absolute
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or(BAD_MESSAGE)?;
                let mut v = Versions {
                    name: name.into(),
                    cursor: 0,
                };
                loop {
                    let mut b = [0; MAX];
                    let n = v.encode(&mut b)?;
                    let (h, _) =
                        ns::open(view, dir, dir::DIRECTORY, deadline_after(5_000_000_000))?;
                    let p = exchange(h, &mut b[..n], true, false)?;
                    show(p.row);
                    if p.next == 0 {
                        break;
                    }
                    v.cursor = p.next;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn q(args: &str) -> Option<Request> {
        let a = KURA
            .parse(args.split_whitespace().map(str::to_string))
            .ok()?;
        match parse(&a)? {
            Command::Manage(q) => Some(q),
            _ => None,
        }
    }
    #[test]
    fn purge_requires_one_explicit_path() {
        let parse_line = |s: &str| {
            KURA.parse(s.split_whitespace().map(str::to_string))
                .ok()
                .and_then(|a| parse(&a))
        };
        assert!(matches!(
            parse_line("purge old"),
            Some(Command::Purge(_, false))
        ));
        assert!(matches!(
            parse_line("purge -f old"),
            Some(Command::Purge(_, true))
        ));
        assert!(matches!(
            parse_line("purge --list ."),
            Some(Command::PurgeList(_))
        ));
        for args in [
            "purge",
            "purge -f --list x",
            "purge a b",
            "purge ../s",
            "purge --info 1 old",
            "clean -f old",
            "snap -f x",
        ] {
            assert!(parse_line(args).is_none(), "{args}");
        }
    }
    #[test]
    fn commands() {
        assert_eq!(
            q("clean --snapshots home/test --before 2024-02-29")
                .unwrap()
                .value,
            20240229
        );
        assert!(q("clean --snapshots home/test --before 2025-02-29").is_none());
        assert_eq!(q("snap checkpoint").unwrap().label, "checkpoint");
        assert_eq!(q("snap --remove 123").unwrap().value, 123);
        assert_eq!(q("quota test 5MiB --warn 2M").unwrap().warning, 2 << 20);
        assert_eq!(q("volume limit docs 2K").unwrap().volume, "data/docs");
        for bad in [
            "snap --remove 0",
            "snap --info 1 --list",
            "quota test 1M --warn 2M",
            "quota test 18446744073709551615G",
            "usage --list",
            "volume remove",
        ] {
            assert!(q(bad).is_none(), "{bad}");
        }
    }
}
