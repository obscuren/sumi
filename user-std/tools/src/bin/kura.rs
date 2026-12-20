//! Ordinary client. No block device, ambient administrator, or raw UID.
#![cfg_attr(target_os = "sumi", feature(sumi_ext))]
use std::process::ExitCode;
use sumi_args::Parsed;
use sumi_proto::kura::{Op, Request};
use tools::specs::KURA;

#[cfg(any(test, target_os = "sumi"))]
#[path = "kura/browser.rs"]
mod browser;
#[cfg(any(test, target_os = "sumi"))]
#[path = "kura/integrity.rs"]
mod integrity;
#[path = "kura/maintenance.rs"]
mod maintenance;
#[path = "kura/restore.rs"]
mod restore;
#[path = "kura/system.rs"]
mod system;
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
    /// `status PATH`: the caller's own file evidence.
    Integrity(String),
    /// `status`: the public pool state.
    Health,
}
/// What `kura` says in the recovery console (KuraFS 6J-7, invariant K-R5) to a command it does
/// not run there: `status` alone, as [`rescue_allows`] while `sumi_rescue::ADMIN_READS` is off.
/// Turning the switch on must add `status --details` and `check` here (the test pins it).
#[cfg(any(test, target_os = "sumi"))]
const RESCUE_ONLY: &str = "in the recovery console only `kura status` works (the public pool \
     state), and it changes nothing on the disk";
/// Whether `cmd` runs in the recovery console (6J-7): the public state, which `kurafsd rescue`
/// answers read-only on its tree connections with no approval; the administrator's report and
/// a check only with `sumi_rescue::ADMIN_READS` (off pending the owner: ruling 20 lets the
/// passwordless console read only what is open to everyone). Everything else needs the
/// installed system's `privd`, `/home` or a writable pool, none of which rescue has.
#[cfg(any(test, target_os = "sumi"))]
fn rescue_allows(cmd: &Command) -> bool {
    match cmd {
        Command::Health => true,
        Command::Manage(q) => {
            sumi_rescue::ADMIN_READS && matches!(q.op, Op::PoolStatus | Op::Check)
        }
        _ => false,
    }
}
/// Whether `s` names a volume rather than a bare data volume or a snapshot
/// label: a name with a `/` (`home/USER`, `data/NAME`) or one of the system
/// volumes a new pool has (`SYSTEM_VOLUMES` in xtask). `snap` and the
/// maintenance commands share this rule.
fn named_volume(s: &str) -> bool {
    s.contains('/') || matches!(s, "sys" | "usr" | "applications" | "etc" | "var")
}
/// A volume as `snap`, `set` and `protect` take it: a [`named_volume`] as
/// given, any other bare NAME as `data/NAME`.
fn volume_name(s: &str) -> String {
    if named_volume(s) {
        s.into()
    } else {
        managed(s)
    }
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
    if a.has("force") || a.has("details") && (cmd != "status" || !tail.is_empty()) {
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
        ("status", []) if a.has("details") => q.op = Op::PoolStatus,
        ("status", []) => return Some(Command::Health),
        ("status", [path])
            if !path.is_empty() && path.len() < sumi_proto::PATH_MAX && !path.contains('\0') =>
        {
            return Some(Command::Integrity(path.clone()));
        }
        ("usage", []) => {}
        ("usage", [vol]) => q.volume = vol.clone(),
        ("versions", [path]) => return Some(Command::Versions(path.clone())),
        ("system", args) => return system::parse(args).map(Command::Manage),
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
                [vol] if named_volume(vol) => q.volume = vol.clone(),
                [name] => q.label = name.clone(),
                [vol, name] => {
                    q.volume = vol.clone();
                    q.label = name.clone();
                }
                _ => return None,
            }
        }
        _ => return maintenance::parse(cmd, tail).map(Command::Manage),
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
            Command::Versions(path) | Command::Integrity(path) => drop(path),
            Command::Health => {}
        }
        eprintln!("kura: requires a running Sumi system");
        ExitCode::FAILURE
    }
}
#[cfg(target_os = "sumi")]
#[path = "kura/online.rs"]
mod online;
#[cfg(target_os = "sumi")]
mod guest {
    use super::online::{exchange, nonce, show, unprivileged};
    use super::*;
    use sumi_proto::{
        BAD_MESSAGE, BUSY, Status, UNAVAILABLE, dir, from_error,
        kura::{MAX, Page, Versions},
    };
    use sumi_rt::{Handle, deadline_after, handle_close, ns};
    fn manage(view: Handle, q: &Request) -> Result<Page, maintenance::Failure> {
        maintenance::ask_own_then_approved(
            || unprivileged(view, q),
            from_error(sumi_rt::Error::AccessDenied),
            || super::online::approval(view, q),
        )
    }
    pub fn run(cmd: Command) -> Result<(), Status> {
        let view = ns::root().ok_or(UNAVAILABLE)?;
        // In the recovery console (6J-7) there is no `/home`; the rescue tree answers.
        let result = match super::online::rescue_tree(view) {
            Some(tree) => {
                let r = if rescue_allows(&cmd) {
                    rescue(tree, cmd)
                } else {
                    eprintln!("kura: {RESCUE_ONLY}");
                    Err(from_error(sumi_rt::Error::AccessDenied))
                };
                let _ = handle_close(tree);
                r
            }
            None => run_on(view, cmd),
        };
        let _ = handle_close(view);
        result
    }
    /// A [`rescue_allows`] command on the rescue tree connection `tree`.
    fn rescue(tree: Handle, cmd: Command) -> Result<(), Status> {
        match cmd {
            Command::Health => super::online::health_on(tree),
            Command::Manage(q) => super::online::maintain(None, q, Some(tree)),
            _ => Err(BAD_MESSAGE),
        }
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
            Command::Integrity(path) => return super::online::file_status(view, path),
            Command::Health => return super::online::health(view),
            Command::Manage(q) if q.op.maintenance() => {
                return super::online::maintain(Some(view), q, None);
            }
            Command::Manage(mut q) => {
                if q.op.changes() {
                    q.nonce = nonce()?;
                }
                loop {
                    let bind = q.op.changes() && q.cursor == 0;
                    let p = maintenance::ask_ordinary(
                        &mut q,
                        bind,
                        || std::thread::sleep(super::online::PREPARE_PACE),
                        || {
                            let list = Request::new(Op::Volumes);
                            Ok(manage(view, &list)
                                .map_err(maintenance::Failure::status)?
                                .revision)
                        },
                        |q| manage(view, q),
                    )
                    .map_err(|f| {
                        if let Some(line) = f.ordinary_line(&q) {
                            eprintln!("kura: {line}");
                        }
                        f.status()
                    })?;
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
    /// 6J-7: in the recovery console `kura` runs only the public state (the administrator's
    /// report and a check wait for the owner, `sumi_rescue::ADMIN_READS`); every other command
    /// is refused before anything is sent.
    #[test]
    fn the_recovery_console_runs_only_the_public_status() {
        let cmd = |s: &str| {
            KURA.parse(s.split_whitespace().map(str::to_string))
                .ok()
                .and_then(|a| parse(&a))
                .unwrap()
        };
        assert!(rescue_allows(&cmd("status")));
        for admin in ["status --details", "check"] {
            assert_eq!(
                rescue_allows(&cmd(admin)),
                sumi_rescue::ADMIN_READS,
                "{admin}"
            );
        }
        for refused in [
            "usage",
            "volumes",
            "snapshots",
            "scrub",
            "scrub start",
            "system",
            "system keep",
            "system discard",
            "status /etc/motd",
            "versions /etc/motd",
            "purge --list /etc",
            "clean /etc",
            "protect home/alice",
            "copies home/alice",
        ] {
            let Some(a) = KURA
                .parse(refused.split_whitespace().map(str::to_string))
                .ok()
            else {
                continue;
            };
            if let Some(c) = parse(&a) {
                assert!(!rescue_allows(&c), "{refused}");
            }
        }
        assert!(RESCUE_ONLY.contains("`kura status`") && RESCUE_ONLY.contains("changes nothing"));
        assert_eq!(RESCUE_ONLY.contains("--details"), sumi_rescue::ADMIN_READS);
    }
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

#[cfg(test)]
#[path = "kura/maintenance/parse_tests.rs"]
mod maintenance_parse_tests;
