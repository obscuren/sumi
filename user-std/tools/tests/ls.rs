//! `ls`.

mod common;
use common::{Dir, ok, run};

const LS: &str = env!("CARGO_BIN_EXE_ls");

#[test]
fn ls_help_and_usage() {
    common::help_and_usage(LS, "ls");
}

#[test]
fn ls_lists_names_in_order_one_a_line() {
    let d = Dir::new();
    d.file("b", "");
    d.file("a", "");
    d.folder("c");
    // Standard output is no terminal: one name a line, with or without `-1`.
    assert_eq!(ok(LS, &d, &[], ""), "a\nb\nc\n");
    assert_eq!(ok(LS, &d, &["-1", "."], ""), "a\nb\nc\n");
    assert_eq!(ok(LS, &d, &["c"], ""), "");
}

#[test]
fn ls_dash_a_shows_dotfiles() {
    let d = Dir::new();
    d.file(".hidden", "");
    d.file("shown", "");
    assert_eq!(ok(LS, &d, &[], ""), "shown\n");
    assert_eq!(ok(LS, &d, &["-a"], ""), ".hidden\nshown\n");
    assert_eq!(ok(LS, &d, &["--all"], ""), ".hidden\nshown\n");
}

#[test]
fn ls_dash_d_lists_the_folder_itself() {
    let d = Dir::new();
    d.file("sub/x", "");
    assert_eq!(ok(LS, &d, &["sub"], ""), "x\n");
    assert_eq!(ok(LS, &d, &["-d", "sub"], ""), "sub\n");
}

#[test]
fn ls_several_operands_files_first_then_folders() {
    let d = Dir::new();
    d.file("f", "");
    d.file("sub/x", "");
    d.file("sub2/y", "");
    assert_eq!(
        ok(LS, &d, &["sub2", "f", "sub"], ""),
        "f\n\nsub:\nx\n\nsub2:\ny\n"
    );
}

#[test]
fn ls_missing_is_not_found() {
    let d = Dir::new();
    d.file("f", "");
    let r = run(LS, &d, &["nope", "f"], "");
    assert_eq!(r.code, 1, "{r:?}");
    assert_eq!(r.stderr, "ls: nope: not found\n");
    assert_eq!(r.stdout, "f\n");
}

#[test]
fn ls_dash_l_shows_mode_owner_size_and_time() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let d = Dir::new();
    let f = d.file("f", "hello");
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o640)).unwrap();
    d.folder("sub");
    let meta = std::fs::metadata(&f).unwrap();
    let out = ok(LS, &d, &["-l"], "");
    let rows: Vec<Vec<&str>> = out
        .lines()
        .map(|l| l.split_whitespace().collect())
        .collect();
    assert_eq!(rows.len(), 2, "{out}");
    // mode, owner, group (numbers on the Mac), size, date, time, name.
    let f_row = &rows[0];
    assert_eq!(f_row[0], "-rw-r-----", "{out}");
    assert_eq!(f_row[1], meta.uid().to_string());
    assert_eq!(f_row[2], meta.gid().to_string());
    assert_eq!(f_row[3], "5");
    let date: Vec<&str> = f_row[4].split('-').collect();
    assert!(
        date.len() == 3 && date[0].len() == 4 && date[0] >= "2025",
        "{out}"
    );
    assert!(
        f_row[5].len() == 5 && f_row[5].as_bytes()[2] == b':',
        "{out}"
    );
    assert_eq!(f_row[6], "f");
    assert!(rows[1][0].starts_with('d') && rows[1][6] == "sub", "{out}");
    // The columns line up: every name starts at one column.
    let at: Vec<usize> = out.lines().map(|l| l.rfind(' ').unwrap()).collect();
    assert_eq!(at[0], at[1], "{out}");
}

#[test]
fn ls_columns_on_a_terminal_fill_down_first() {
    let names = ["a", "bb", "c", "dddd", "e"];
    // Six characters a column (the widest name and two spaces): two across 14, three rows;
    // three across 18, two rows.
    assert_eq!(tools::columns(&names, 14), ["a     dddd", "bb    e", "c"]);
    assert_eq!(tools::columns(&names, 18), ["a     c     e", "bb    dddd"]);
    assert_eq!(tools::columns(&names, 5), ["a", "bb", "c", "dddd", "e"]);
    assert_eq!(tools::columns(&names, 80), ["a     bb    c     dddd  e"]);
    assert!(tools::columns(&[], 80).is_empty());
}

/// Phase 7.6 Task 3: `ls -l`'s time is in the zone of `TZ` (UTC when it is no rule).
#[test]
fn ls_dash_l_time_is_local() {
    use std::time::{Duration, UNIX_EPOCH};
    let d = Dir::new();
    let f = d.file("f", "x");
    // 2026-07-07 14:03:00 UTC: summer time in Amsterdam.
    let mtime = UNIX_EPOCH + Duration::from_secs(1_783_432_980);
    std::fs::File::options()
        .write(true)
        .open(&f)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    let time_in = |tz: &str| {
        let out = std::process::Command::new(LS)
            .arg("-l")
            .current_dir(d.path())
            .env("TZ", tz)
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let row: Vec<&str> = text.split_whitespace().collect();
        format!("{} {}", row[4], row[5])
    };
    assert_eq!(time_in("CET-1CEST,M3.5.0,M10.5.0/3"), "2026-07-07 16:03");
    assert_eq!(time_in("UTC0"), "2026-07-07 14:03");
    assert_eq!(time_in("Europe/Amsterdam"), "2026-07-07 14:03");
    assert_eq!(time_in("<-03>3"), "2026-07-07 11:03");
}

/// A folder with a name of each kind the Mac can make: `docs/`, `link` (its target gone),
/// `notes`, `run` (executable) and the socket `sock`.
fn kinds() -> (Dir, std::os::unix::net::UnixListener) {
    use std::os::unix::fs::PermissionsExt;
    let d = Dir::new();
    d.folder("docs");
    d.file("notes", "");
    let run = d.file("run", "");
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink("gone", d.path().join("link")).unwrap();
    // Bound under a short name and moved: a socket's path may not be long.
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let short = std::env::temp_dir().join(format!("ls{}-{n}", std::process::id()));
    let sock = std::os::unix::net::UnixListener::bind(&short).unwrap();
    std::fs::rename(&short, d.path().join("sock")).unwrap();
    (d, sock)
}

/// `ls` in `d` with `args` and no colour settings but `env`: its status, stdout and stderr.
fn ls_with(d: &Dir, args: &[&str], env: &[(&str, &str)]) -> (i32, String, String) {
    let out = std::process::Command::new(LS)
        .args(args)
        .current_dir(d.path())
        .env_remove("LS_COLORS")
        .env_remove("NO_COLOR")
        .env_remove("COLUMNS")
        .envs(env.iter().copied())
        .output()
        .unwrap();
    (
        out.status.code().unwrap(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

const BARE: &str = "docs\nlink\nnotes\nrun\nsock\n";

#[test]
fn ls_bare_is_unchanged() {
    let (d, _sock) = kinds();
    assert_eq!(ls_with(&d, &[], &[]), (0, BARE.into(), String::new()));
    // The variable alone turns nothing on.
    assert_eq!(ls_with(&d, &[], &[("LS_COLORS", "di=31")]).1, BARE);
}

#[test]
fn ls_dash_f_marks_each_kind() {
    let (d, _sock) = kinds();
    let marked = "docs/\nlink@\nnotes\nrun*\nsock=\n";
    assert_eq!(ls_with(&d, &["-F"], &[]), (0, marked.into(), String::new()));
    assert_eq!(ls_with(&d, &["--classify"], &[]).1, marked);
}

#[test]
fn ls_color_always_colours_the_name_only() {
    let (d, _sock) = kinds();
    let args = ["--color=always", "-F", "-d", "docs", "run", "notes"];
    assert_eq!(
        ls_with(&d, &args, &[]).1,
        "\x1b[01;34mdocs\x1b[0m/\nnotes\n\x1b[01;32mrun\x1b[0m*\n"
    );
    assert_eq!(
        ls_with(
            &d,
            &["--color=always", "-d", "docs"],
            &[("LS_COLORS", "di=4")]
        )
        .1,
        "\x1b[4mdocs\x1b[0m\n"
    );
}

#[test]
fn ls_color_auto_is_plain_without_a_terminal() {
    let (d, _sock) = kinds();
    assert_eq!(ls_with(&d, &["--color=auto"], &[]).1, BARE);
    assert_eq!(ls_with(&d, &["--color=never"], &[]).1, BARE);
}

#[test]
fn ls_color_always_ignores_no_color() {
    let (d, _sock) = kinds();
    assert_eq!(
        ls_with(&d, &["--color=always", "-d", "docs"], &[("NO_COLOR", "1")]).1,
        "\x1b[01;34mdocs\x1b[0m\n"
    );
}

#[test]
fn ls_does_not_double_a_slash() {
    let (d, _sock) = kinds();
    assert_eq!(ls_with(&d, &["-dF", "docs/"], &[]).1, "docs/\n");
}

#[test]
fn ls_dash_l_marks_the_name_only() {
    let (d, _sock) = kinds();
    let plain = ls_with(&d, &["-l", "run"], &[]).1;
    let marked = ls_with(&d, &["-lF", "run"], &[]).1;
    assert!(plain.ends_with(" run\n"), "{plain}");
    assert_eq!(marked, plain.replace(" run\n", " run*\n"));
}

/// An entry that cannot be looked up is shown by its name alone, and is no error.
#[test]
fn ls_shows_what_it_cannot_look_up_bare() {
    use std::os::unix::fs::PermissionsExt;
    let (d, _sock) = kinds();
    let locked = d.path().join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::create_dir(locked.join("sub")).unwrap();
    // Its names may be read, but nothing in it reached.
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o444)).unwrap();
    let ran = ls_with(&d, &["-F", "--color=always", "locked"], &[]);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(ran, (0, "sub\n".into(), String::new()));
}

#[test]
fn ls_color_needs_a_known_value() {
    let (d, _sock) = kinds();
    for args in [&["--color", "docs"][..], &["--color=yes"]] {
        let (code, out, err) = ls_with(&d, args, &[]);
        assert_eq!((code, out.as_str()), (2, ""), "{err}");
        assert!(err.contains("auto, always or never"), "{err}");
    }
}
