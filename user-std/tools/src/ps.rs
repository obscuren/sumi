//! `ps`'s rows (phase 7.6 spec §5.4): what the kernel tells of each process
//! (`process_info`'s [`ProcessInfo`]) as `PID MEM TIME COMMAND`, with `USER` first for `ps -a`.
//!
//! - **MEM** is the process's own resident memory (76-D23): its pages mapped present, device
//!   memory (a driver's or `dispd`'s framebuffer) not counted; a page it shares with others
//!   (its program's code, a library) counts in each, as Linux's RSS does.
//! - **TIME** is the CPU time its threads used, live and ended.
//! - **COMMAND** is the command line its starter declared (`std`'s `Command` passes its
//!   arguments joined by spaces, cut at 256 bytes with `…` last), else its name in brackets
//!   (the services, which `init` starts with none; a shell `logind` starts shows its path,
//!   `/bin/fude`).
//!
//! Every column but the last is as wide as its widest value, its header included, and never
//! narrower than §5.4's example shows it (`PID` and `MEM` 5, `TIME` 7, `USER` 4): `USER` is
//! left-aligned, `PID`, `MEM` and `TIME` right-aligned, `COMMAND` as it is. The columns are two
//! spaces apart; the rows go in pid order.

use sumi_abi::ProcessInfo;

/// What `ps` says, and exits 1 with, when it has neither a `session` nor a `job` handle: a
/// root program `sudo` starts (`sudo ps`) gets neither (ruling 76-T4c-sudo).
pub const NO_SESSION: &str = "no session here; use ps -a to list every process";

/// The space between two columns.
const GAP: &str = "  ";
/// The narrowest each column is: as wide as §5.4's example shows it.
const PID_MIN: usize = 5;
const MEM_MIN: usize = 5;
const TIME_MIN: usize = 7;
const USER_MIN: usize = 4;

/// MEM: `pages` of 4 KiB, in K below a MiB (`400K`), in M with a tenth (rounded down) below
/// 100 MiB (`2.1M`), in whole M above (`300M`).
#[must_use]
pub fn mem(pages: u64) -> String {
    let kib = pages.saturating_mul(4);
    if kib < 1024 {
        format!("{kib}K")
    } else if kib < 100 * 1024 {
        let tenths = kib * 10 / 1024;
        format!("{}.{}M", tenths / 10, tenths % 10)
    } else {
        format!("{}M", kib / 1024)
    }
}

/// TIME: `cpu_ns` as `M:SS.hh` (minutes, seconds, hundredths; the minutes unbounded).
#[must_use]
pub fn time(cpu_ns: u64) -> String {
    let hundredths = cpu_ns / 10_000_000;
    format!(
        "{}:{:02}.{:02}",
        hundredths / 6000,
        hundredths / 100 % 60,
        hundredths % 100
    )
}

/// COMMAND: the command line, or the name in brackets for a process that declared none.
#[must_use]
pub fn command(info: &ProcessInfo) -> String {
    if info.cmdline().is_empty() {
        format!("[{}]", String::from_utf8_lossy(info.name()))
    } else {
        String::from_utf8_lossy(info.cmdline()).into_owned()
    }
}

/// The lines `ps` writes for `infos`: the header, then a row a process in pid order. With
/// `users` (`ps -a`) the first column is the user, by the name `users` gives for the uid, or
/// the number when it gives none.
#[must_use]
pub fn table(
    infos: &[ProcessInfo],
    users: Option<&mut dyn FnMut(u32) -> Option<String>>,
) -> Vec<String> {
    let mut sorted: Vec<&ProcessInfo> = infos.iter().collect();
    sorted.sort_by_key(|info| info.pid);
    let mut rows: Vec<[String; 5]> = Vec::with_capacity(sorted.len() + 1);
    rows.push(["USER", "PID", "MEM", "TIME", "COMMAND"].map(String::from));
    let mut users = users;
    for info in sorted {
        let user = users.as_mut().map_or_else(String::new, |name| {
            name(info.uid).unwrap_or_else(|| info.uid.to_string())
        });
        rows.push([
            user,
            info.pid.to_string(),
            mem(info.resident_pages),
            time(info.cpu_ns),
            command(info),
        ]);
    }
    let width = |column: usize, least: usize| {
        rows.iter()
            .map(|row| row[column].chars().count())
            .fold(least, usize::max)
    };
    let (user_w, pid_w, mem_w, time_w) = (
        width(0, USER_MIN),
        width(1, PID_MIN),
        width(2, MEM_MIN),
        width(3, TIME_MIN),
    );
    rows.iter()
        .map(|[user, pid, mem, time, command]| {
            let rest = format!("{pid:>pid_w$}{GAP}{mem:>mem_w$}{GAP}{time:>time_w$}{GAP}{command}");
            if users.is_some() {
                format!("{user:<user_w$}{GAP}{rest}")
            } else {
                rest
            }
        })
        .collect()
}
