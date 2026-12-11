//! `ps` (phase 7.6 Task 4c, spec §5.4): the rows of §5.4's example from fixed `ProcessInfo`s,
//! with the widths [`tools::ps::table`] gives them; a process that declared no command line
//! shows its name in brackets, a uid with no name shows its number. `--help` says what MEM
//! leaves out and what `ps` lists under `sudo fude` (ruling 76-C8 m2, m8).

mod common;
use common::{Dir, ok};
use sumi_abi::ProcessInfo;
use tools::ps::{NO_SESSION, mem, table, time};

const PS: &str = env!("CARGO_BIN_EXE_ps");
const MIB_PAGES: u64 = 256;

/// A process as `process_info` gives it: `cmdline` empty for one whose starter declared none.
fn info(pid: u64, uid: u32, pages: u64, cpu_ns: u64, name: &str, cmdline: &str) -> ProcessInfo {
    let mut info = ProcessInfo::EMPTY;
    info.pid = pid;
    info.uid = uid;
    info.gid = uid;
    info.resident_pages = pages;
    info.cpu_ns = cpu_ns;
    info.name[..name.len()].copy_from_slice(name.as_bytes());
    info.name_len = name.len() as u32;
    info.cmdline[..cmdline.len()].copy_from_slice(cmdline.as_bytes());
    info.cmdline_len = cmdline.len() as u32;
    info
}

fn user(uid: u32) -> Option<String> {
    match uid {
        0 => Some("root".into()),
        1000 => Some("test".into()),
        _ => None,
    }
}

#[test]
fn ps_formats_rows() {
    // §5.4's `ps`: the session's processes, in pid order whatever order they came in.
    let fude = info(41, 1000, 538, 840_000_000, "fude", "fude");
    let ps = info(57, 1000, 333, 20_000_000, "ps", "ps");
    assert_eq!(
        table(&[ps, fude], None),
        [
            "  PID    MEM     TIME  COMMAND",
            "   41   2.1M  0:00.84  fude",
            "   57   1.3M  0:00.02  ps",
        ]
    );
    // §5.4's `ps -a`: the user first; the services, which declared no command line, by name
    // in brackets; a uid with no name as its number.
    let init = info(2, 0, MIB_PAGES, 110_000_000, "init", "");
    let dispd = info(9, 0, 1229, 1_920_000_000, "dispd", "");
    let stray = info(60, 4321, 100, 75_500_000_000, "env", "env A=b sleep 2");
    let mut names = user;
    assert_eq!(
        table(&[fude, dispd, stray, init], Some(&mut names)),
        [
            "USER    PID    MEM     TIME  COMMAND",
            "root      2   1.0M  0:00.11  [init]",
            "root      9   4.8M  0:01.92  [dispd]",
            "test     41   2.1M  0:00.84  fude",
            "4321     60   400K  1:15.50  env A=b sleep 2",
        ]
    );
    // A column widens to its widest value, the header with it.
    let long = info(123_456, 1000, 300 * MIB_PAGES, 0, "sleep", "sleep 1");
    assert_eq!(
        table(&[long], None),
        [
            "   PID    MEM     TIME  COMMAND",
            "123456   300M  0:00.00  sleep 1",
        ]
    );
    // Nothing to list: the header alone.
    assert_eq!(table(&[], None), ["  PID    MEM     TIME  COMMAND"]);
}

/// MEM: 4 KiB pages in K below a MiB, in M with a tenth (rounded down) below 100 MiB, whole M
/// above. TIME: `M:SS.hh`, the minutes unbounded.
#[test]
fn ps_columns() {
    assert_eq!(mem(0), "0K");
    assert_eq!(mem(255), "1020K");
    assert_eq!(mem(256), "1.0M");
    assert_eq!(mem(25_599), "99.9M");
    assert_eq!(mem(25_600), "100M");
    assert_eq!(time(0), "0:00.00");
    assert_eq!(time(9_999_999), "0:00.00");
    assert_eq!(time(59_990_000_000), "0:59.99");
    assert_eq!(time(60_000_000_000), "1:00.00");
    assert_eq!(time(6_000_000_000_000), "100:00.00");
}

#[test]
fn ps_help_says_what_it_leaves_out() {
    common::help_and_usage(PS, "ps");
    let d = Dir::new();
    let help = ok(PS, &d, &["--help"], "");
    assert!(help.contains("device memory"), "{help}");
    assert!(help.contains("sudo fude"), "{help}");
    assert!(help.contains("-a"), "{help}");
}

/// Ruling 76-T4c-sudo: `sudo ps` (a root program has neither `session` nor `job`) says where
/// to look instead; `reason` keeps the line as it is.
#[test]
fn ps_without_a_session_points_to_dash_a() {
    assert_eq!(
        NO_SESSION,
        "no session here; use ps -a to list every process"
    );
    assert_eq!(
        tools::reason(&std::io::Error::other(NO_SESSION)),
        NO_SESSION
    );
}
