//! Host tests of the configuration grammar: every key and kind, every error with its line
//! number, the checks across nodes, random input, and the configurations the ramdisks ship.

use super::*;
use alloc::string::ToString;
use alloc::vec;
use std::format;

/// Spec §12.3's example, verbatim.
const EXAMPLE: &str = r#"# A comment. Sections are "[kind name]"; keys are "key = value"; lists are space-separated.
[service devd]
parent = init
program = /boot/bin/devd
grants = job hardware_authority
ns = /boot
bind = /dev
publish = /svc/devices
limits = kernel_bytes:8M frames:8192 processes:16 threads:64 max_priority:24

[supervisor apps]
parent = init
restart = on-crash
max_restarts = 3
window_s = 60
ns = /boot /svc /dev
bind = /svc

[service echo]
parent = apps
program = /boot/bin/echo
restart = always
publish = /svc/echo

[service devdemo]
parent = apps
program = /boot/bin/devdemo
restart = never
ns = /dev /svc/echo

[service cores]
parent = apps
program = /boot/bin/cores
restart = never
"#;

/// A drivers.conf as spec §13.1 describes it.
const DRIVERS: &str = "\
[driver i8042]
match = isa:i8042
program = /boot/bin/i8042
publish = kbd:/dev/kbd0 mouse:/dev/mouse0
limits = max_priority:24

[driver virtio-blk]
match = pci:1af4:1042
program = /boot/bin/virtio-blk
publish = blk:/dev/blk0
";

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

/// A node as parsed, with the defaults of spec §12.3 for its kind.
fn node(kind: Kind, name: &str, line: u32) -> Node {
    Node {
        kind,
        name: name.to_string(),
        line,
        restart: if kind == Kind::Driver {
            Restart::Always
        } else {
            Restart::OnCrash
        },
        max_restarts: 5,
        window_s: 60,
        backoff_min_ms: 100,
        backoff_max_ms: 5000,
        ..Node::default()
    }
}

/// `node` without its key lines, for comparing with [`node`]'s values.
fn bare(node: &Node) -> Node {
    Node {
        key_lines: KeyLines::default(),
        // The grammar tests below do not say it (the `stop_wait` tests do).
        stop_wait_s: 0,
        ..node.clone()
    }
}

/// Parses and checks a services.conf.
fn load(text: &str) -> Result<Config, ConfigError> {
    let config = parse(text)?;
    config.check("/")?;
    Ok(config)
}

/// Parses and checks a drivers.conf.
fn load_drivers(text: &str) -> Result<Config, ConfigError> {
    let config = parse(text)?;
    config.check_drivers()?;
    Ok(config)
}

/// Asserts that loading `text` fails at `line` with a reason containing `reason`.
#[track_caller]
fn fails(result: Result<Config, ConfigError>, line: u32, reason: &str) {
    match result {
        Ok(_) => panic!("loaded, expected line {line}: {reason}"),
        Err(e) => {
            assert_eq!(e.line, line, "{e:?}");
            assert!(e.reason.contains(reason), "{e:?} lacks {reason:?}");
        }
    }
}

/// A services.conf with one supervisor `s` below `init` (lines 1–4) and then `rest`.
fn under_supervisor(supervisor_keys: &str, rest: &str) -> String {
    format!("[supervisor s]\nparent = init\n{supervisor_keys}\n\n{rest}")
}

#[test]
fn example_parses_to_the_expected_nodes() {
    let config = parse(EXAMPLE).unwrap();
    let nodes: Vec<Node> = config.nodes.iter().map(bare).collect();
    let expected = vec![
        Node {
            parent: Some("init".into()),
            program: Some("/boot/bin/devd".into()),
            grants: vec![Grant::Job, Grant::HardwareAuthority],
            ns: strings(&["/boot"]),
            bind: Some("/dev".into()),
            publish: vec![(String::new(), "/svc/devices".into())],
            limits: Limits {
                kernel_bytes: Some(Amount::Exact(8 << 20)),
                frames: Some(Amount::Exact(8192)),
                processes: Some(16),
                threads: Some(64),
                max_priority: Some(24),
                ..Limits::default()
            },
            ..node(Kind::Service, "devd", 2)
        },
        Node {
            parent: Some("init".into()),
            restart: Restart::OnCrash,
            max_restarts: 3,
            window_s: 60,
            ns: strings(&["/boot", "/svc", "/dev"]),
            bind: Some("/svc".into()),
            ..node(Kind::Supervisor, "apps", 11)
        },
        Node {
            parent: Some("apps".into()),
            program: Some("/boot/bin/echo".into()),
            restart: Restart::Always,
            publish: vec![(String::new(), "/svc/echo".into())],
            ..node(Kind::Service, "echo", 19)
        },
        Node {
            parent: Some("apps".into()),
            program: Some("/boot/bin/devdemo".into()),
            restart: Restart::Never,
            ns: strings(&["/dev", "/svc/echo"]),
            ..node(Kind::Service, "devdemo", 25)
        },
        Node {
            parent: Some("apps".into()),
            program: Some("/boot/bin/cores".into()),
            restart: Restart::Never,
            ..node(Kind::Service, "cores", 31)
        },
    ];
    assert_eq!(nodes, expected);
    let lines = config.nodes[0].key_lines;
    assert_eq!(
        (
            lines.parent,
            lines.program,
            lines.grants,
            lines.ns,
            lines.bind,
            lines.publish
        ),
        (3, 4, 5, 6, 7, 8)
    );
}

/// The spec's example with `raw_disk = yes` on the two nodes that keep `/dev` whole (R85: the
/// example has no `kurafsd`, and its `devdemo` reads the disk).
fn example_with_raw_disk() -> String {
    EXAMPLE
        .replace(
            "[supervisor apps]\n",
            "[supervisor apps]\nraw_disk = yes\nraw_net = yes\n",
        )
        .replace(
            "[service devdemo]\n",
            "[service devdemo]\nraw_disk = yes\nraw_net = yes\n",
        )
}

/// Ruling F34: `apps` lists `/boot` itself, so the implicit `/boot` is not added a second time,
/// and the spec's own example passes the check with `init`'s bind scope `/`, once its two
/// `/dev` keepers say `raw_disk = yes` (R85; as written, `apps`'s `ns` line is refused).
#[test]
fn example_passes_check() {
    fails(load(EXAMPLE), 16, "raw disk");
    let config = load(&example_with_raw_disk()).unwrap();
    let apps = &config.nodes[1];
    assert_eq!(apps.view_keeps(), ["/boot", "/svc", "/dev"]);
}

#[test]
fn supervisor_view_keeps_boot_once() {
    let config = load(&under_supervisor("ns = /svc", "")).unwrap();
    assert_eq!(config.nodes[0].view_keeps(), ["/svc", "/boot"]);
    let config = load(&under_supervisor("", "")).unwrap();
    assert_eq!(config.nodes[0].view_keeps(), ["/boot"]);
    // `/` already covers `/boot`: adding it would nest two keep paths. (Parsed only: `check`
    // refuses a view that keeps `/`, which holds the storage node.)
    let config = parse(&under_supervisor("ns = /", "")).unwrap();
    assert_eq!(config.nodes[0].view_keeps(), ["/"]);
    // A service gets nothing it did not ask for.
    let config = load("[service a]\nparent = init\nprogram = /boot/bin/a\n").unwrap();
    assert!(config.nodes[0].view_keeps().is_empty());
}

#[test]
fn nested_keep_paths_are_refused() {
    // The implicit `/boot` would nest with `/boot/etc` (a `Derive` would be `BAD_PATH`).
    fails(load(&under_supervisor("ns = /boot/etc", "")), 3, "inside");
    fails(
        load("[service a]\nparent = init\nprogram = /boot/bin/a\nns = /svc /svc/x\n"),
        4,
        "inside",
    );
    fails(
        load("[service a]\nparent = init\nprogram = /boot/bin/a\nns = /dev /dev\n"),
        4,
        "inside",
    );
}

#[test]
fn children_in_file_order() {
    let config = load(&example_with_raw_disk()).unwrap();
    let names = |parent| {
        config
            .children_of(parent)
            .map(|n| n.name.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(names("init"), ["devd", "apps"]);
    assert_eq!(names("apps"), ["echo", "devdemo", "cores"]);
    assert!(names("echo").is_empty());
}

#[test]
fn limits_to_job_limits() {
    let config = parse(EXAMPLE).unwrap();
    let in_force = JobLimits::UNLIMITED;
    assert_eq!(
        config.nodes[0].limits.to_job_limits(&in_force, None),
        JobLimits {
            kernel_bytes: 8 << 20,
            frames: 8192,
            processes: 16,
            threads: 64,
            max_priority: 24,
            reserve_kernel_bytes: 0,
            reserve_frames: 0,
        }
    );
    assert_eq!(
        config.nodes[1].limits.to_job_limits(&in_force, None),
        JobLimits::UNLIMITED
    );
    let config = parse("[service a]\nlimits = kernel_bytes:12K\n").unwrap();
    assert_eq!(
        config.nodes[0].limits.to_job_limits(&in_force, None),
        JobLimits {
            kernel_bytes: 12 << 10,
            ..JobLimits::UNLIMITED
        }
    );
}

#[test]
fn limits_take_percentages() {
    let config = parse("[service a]\nlimits = frames:75% kernel_bytes:50%\n").unwrap();
    let limits = config.nodes[0].limits;
    assert_eq!(limits.frames, Some(Amount::Percent(75)));
    assert_eq!(limits.kernel_bytes, Some(Amount::Percent(50)));
    let config = parse("[service a]\nlimits = frames:100% kernel_bytes:1%\n").unwrap();
    let limits = config.nodes[0].limits;
    assert_eq!(limits.frames, Some(Amount::Percent(100)));
    assert_eq!(limits.kernel_bytes, Some(Amount::Percent(1)));
    for item in [
        "frames:0%",
        "frames:101%",
        "frames:%",
        "frames:%%",
        "frames:50%%",
        "kernel_bytes:5M%",
        "kernel_bytes:50%M",
        "max_priority:50%",
        "processes:50%",
        "threads:50%",
        "frames:18446744073709551616%",
    ] {
        fails(parse(&format!("[service a]\n\nlimits = {item}\n")), 3, item);
    }
}

#[test]
fn reserve_items_parse() {
    let text = "[service a]\nlimits = reserve_frames:512 reserve_kernel_bytes:1M\n";
    let limits = parse(text).unwrap().nodes[0].limits;
    assert_eq!(limits.reserve_frames, Some(Amount::Exact(512)));
    assert_eq!(limits.reserve_kernel_bytes, Some(Amount::Exact(1 << 20)));
    assert_eq!(limits.frames, None);
    let text = "[service a]\nlimits = reserve_frames:10% reserve_kernel_bytes:256K\n";
    let limits = parse(text).unwrap().nodes[0].limits;
    assert_eq!(limits.reserve_frames, Some(Amount::Percent(10)));
    assert_eq!(limits.reserve_kernel_bytes, Some(Amount::Exact(256 << 10)));
    for (item, why) in [
        ("reserve_frames:8K", "reserve_frames:8K"),
        ("reserve_frames:0%", "reserve_frames:0%"),
        ("reserve_kernel_bytes:8G", "reserve_kernel_bytes:8G"),
        (
            "reserve_frames:1 reserve_frames:2",
            "duplicate limits item \"reserve_frames:2\"",
        ),
    ] {
        fails(parse(&format!("[service a]\nlimits = {item}\n")), 2, why);
    }
}

#[test]
fn keep_reserve_parses_and_needs_a_reserve() {
    let text = "[service a]\nkeep_reserve = yes\nlimits = reserve_frames:512\n";
    assert!(parse(text).unwrap().nodes[0].keep_reserve);
    let text = "[service a]\nkeep_reserve = yes\nlimits = reserve_kernel_bytes:1M\n";
    assert!(parse(text).unwrap().nodes[0].keep_reserve);
    let text = "[service a]\nkeep_reserve = no\nlimits = reserve_frames:512\n";
    assert!(!parse(text).unwrap().nodes[0].keep_reserve);
    assert!(!parse("[service a]\n").unwrap().nodes[0].keep_reserve);
    // A reserve to keep is needed, and a supervisor has none of its own to keep.
    let need = "keep_reserve needs reserve_frames or reserve_kernel_bytes";
    fails(parse("[service a]\nkeep_reserve = yes\n"), 2, need);
    fails(
        parse("[service a]\nkeep_reserve = yes\nlimits = frames:100\n"),
        2,
        need,
    );
    fails(
        parse("[supervisor s]\nkeep_reserve = yes\nlimits = reserve_frames:512\n"),
        2,
        "not allowed in a supervisor",
    );
    fails(
        parse("[service a]\nkeep_reserve = maybe\nlimits = reserve_frames:512\n"),
        2,
        "bad keep_reserve \"maybe\" (yes or no)",
    );
}

#[test]
fn held_and_instance_split_the_reserve() {
    let config = parse("[service a]\nlimits = frames:8192 reserve_frames:1024\n").unwrap();
    let in_force = JobLimits::UNLIMITED;
    let (held, instance) = config.nodes[0]
        .limits
        .held_and_instance(&in_force, Some(50));
    assert_eq!(held.frames, 8192);
    assert_eq!(held.reserve_frames, 1024);
    assert_eq!(instance.frames, 8192);
    assert_eq!(instance.reserve_frames, 0);
    // Everything else is the same, and the kernel-bytes reserve goes the same way.
    let config = parse("[service a]\nlimits = frames:8192 reserve_kernel_bytes:1M\n").unwrap();
    let (held, instance) = config.nodes[0].limits.held_and_instance(&in_force, None);
    assert_eq!(held.reserve_kernel_bytes, 1 << 20);
    assert_eq!(instance.reserve_kernel_bytes, 0);
    assert_eq!(
        JobLimits {
            reserve_kernel_bytes: 0,
            ..held
        },
        instance
    );
}

#[test]
fn exact_reserve_above_cap_is_refused() {
    // services.conf: the error names the `limits` line.
    for limits in [
        "frames:100 reserve_frames:101",
        "kernel_bytes:1M reserve_kernel_bytes:2M",
        "frames:10% reserve_frames:20%",
    ] {
        let text =
            format!("[service a]\nparent = init\nprogram = /boot/bin/a\nlimits = {limits}\n");
        fails(load(&text), 4, "above");
    }
    // drivers.conf too.
    let text = "[driver d]\nmatch = isa:i8042\nprogram = /boot/bin/d\n\
                limits = frames:64 reserve_frames:65\n";
    fails(load_drivers(text), 4, "above");
    // At the cap, without a cap, or not comparable before the job is made: accepted.
    for limits in [
        "frames:100 reserve_frames:100",
        "reserve_frames:100000 reserve_kernel_bytes:1M",
        "frames:50% reserve_frames:100",
        "frames:100 reserve_frames:50%",
        "kernel_bytes:20% reserve_kernel_bytes:20%",
    ] {
        let text =
            format!("[service a]\nparent = init\nprogram = /boot/bin/a\nlimits = {limits}\n");
        load(&text).unwrap();
    }
}

#[test]
fn kernel_cap_below_the_minimum_is_refused() {
    // The kernel refuses a job with a kernel-bytes cap below JOB_KERNEL_BYTES_MIN: so does
    // the config, naming the `limits` line.
    let text = "[service a]\nparent = init\nprogram = /boot/bin/a\nlimits = kernel_bytes:63K\n";
    fails(load(text), 4, "below the least");
    let text = "[driver d]\nmatch = isa:i8042\nprogram = /boot/bin/d\n\
                limits = kernel_bytes:12K\n";
    fails(load_drivers(text), 4, "below the least");
    // The least is fine, as is a share (known only once the job is made).
    for limits in ["kernel_bytes:64K", "kernel_bytes:1%"] {
        let text =
            format!("[service a]\nparent = init\nprogram = /boot/bin/a\nlimits = {limits}\n");
        load(&text).unwrap();
    }
}

/// Review Focus 5: a `%` resolves against the cap in force (what `job_info` reports, never
/// `u64::MAX`), a missing cap takes the default share of it, and a missing reserve is 0.
#[test]
fn percent_resolves_against_the_cap_in_force() {
    let in_force = JobLimits {
        frames: 1000,
        kernel_bytes: 4 << 20,
        ..JobLimits::UNLIMITED
    };
    let resolve = |limits: &str, share: Option<u8>| {
        parse(&format!("[service a]\nlimits = {limits}\n"))
            .unwrap()
            .nodes[0]
            .limits
            .to_job_limits(&in_force, share)
    };
    let got = resolve("frames:75% kernel_bytes:50%", None);
    assert_eq!((got.frames, got.kernel_bytes), (750, 2 << 20));
    assert_eq!(resolve("frames:100%", None).frames, 1000);
    assert_eq!(resolve("frames:1%", None).frames, 10);
    // Floored: 1000 × 33 / 100 = 330, and 4 MiB × 33 / 100 = 1 384 120.32.
    let got = resolve("frames:33% kernel_bytes:33%", None);
    assert_eq!((got.frames, got.kernel_bytes), (330, 1_384_120));
    // Missing: the default share when given, else no limit beyond the parent's.
    let got = resolve("processes:4", Some(DEFAULT_CHILD_SHARE));
    assert_eq!((got.frames, got.kernel_bytes), (500, 2 << 20));
    let got = resolve("processes:4", None);
    assert_eq!((got.frames, got.kernel_bytes), (u64::MAX, u64::MAX));
    // An exact cap is taken as it is, whatever the share.
    assert_eq!(resolve("frames:2000", Some(50)).frames, 2000);
    // Reserves: a share of the same kind's cap in force, or exact, or 0.
    let got = resolve("reserve_frames:10% reserve_kernel_bytes:256K", Some(50));
    assert_eq!(
        (got.reserve_frames, got.reserve_kernel_bytes),
        (100, 256 << 10)
    );
    let got = resolve("frames:10", Some(50));
    assert_eq!((got.reserve_frames, got.reserve_kernel_bytes), (0, 0));
    // The rest are not shares.
    let got = resolve("processes:4 threads:8 max_priority:16", Some(50));
    assert_eq!((got.processes, got.threads, got.max_priority), (4, 8, 16));
    // No overflow at the largest cap in force (in `u128`).
    let huge = JobLimits::UNLIMITED;
    let limits = Limits {
        frames: Some(Amount::Percent(100)),
        kernel_bytes: Some(Amount::Percent(99)),
        ..Limits::default()
    };
    let got = limits.to_job_limits(&huge, None);
    assert_eq!(got.frames, u64::MAX);
    assert_eq!(got.kernel_bytes, (u128::from(u64::MAX) * 99 / 100) as u64);
}

#[test]
fn comments_blank_lines_and_spaces_are_fine() {
    let text = "  # leading comment\n\n\t\n[ service   a ]\n  parent=init  \n\
                program   =\t/boot/bin/a\r\n# between\nrestart= never\n   \n";
    let config = load(text).unwrap();
    let a = &config.nodes[0];
    assert_eq!(a.line, 4);
    assert_eq!(a.parent.as_deref(), Some("init"));
    assert_eq!(a.program.as_deref(), Some("/boot/bin/a"));
    assert_eq!(a.restart, Restart::Never);
    assert_eq!(a.key_lines.program, 6);
    assert_eq!(parse("").unwrap(), Config::default());
    assert_eq!(parse("# only\n\n").unwrap(), Config::default());
}

#[test]
fn args_parse() {
    let config = parse("[service a]\nparent = init\nprogram = /boot/bin/a\nargs = 3 --log\n")
        .expect("it parses");
    assert_eq!(config.nodes[0].args, strings(&["3", "--log"]));
    // Words split on any run of blanks; `=` inside a word is the word's.
    let config = parse("[service a]\nargs =  one\t two=2   three \n").expect("it parses");
    assert_eq!(config.nodes[0].args, strings(&["one", "two=2", "three"]));
    // None given: no arguments.
    let config = parse("[service a]\nparent = init\n").expect("it parses");
    assert!(config.nodes[0].args.is_empty());
    // A supervisor takes them too (`supervisor` reads its test argument `stop_after_ms`,
    // shutdown Task 5), and since KuraFS 6K-1 a driver (the export disk's `end-on-change`).
    let config =
        parse("[supervisor s]\nparent = init\nargs = stop_after_ms 2000\n").expect("it parses");
    assert_eq!(config.nodes[0].args, strings(&["stop_after_ms", "2000"]));
    let config = parse("[driver d]\nargs = end-on-change\n").expect("it parses");
    assert_eq!(config.nodes[0].args, strings(&["end-on-change"]));
    fails(
        parse("[service a]\nargs = x\nargs = y\n"),
        3,
        "duplicate key",
    );
}

/// The limits, filled: 32 words of 255 bytes parse; a 33rd word, or a word of 256 bytes, is
/// refused.
#[test]
fn args_limits_refused() {
    let word = "w".repeat(ARG_LEN_MAX);
    let words = |n: usize| vec![word.as_str(); n].join(" ");
    let config = parse(&format!("[service a]\nargs = {}\n", words(ARGS_MAX))).expect("32 fit");
    assert_eq!(config.nodes[0].args.len(), ARGS_MAX);
    assert!(config.nodes[0].args.iter().all(|w| w.len() == ARG_LEN_MAX));
    fails(
        parse(&format!("[service a]\nargs = {}\n", words(ARGS_MAX + 1))),
        2,
        "at most 32",
    );
    fails(
        parse(&format!("[service a]\nargs = {}x\n", word)),
        2,
        "at most 255",
    );
}

#[test]
fn unknown_key() {
    let text = "[service a]\nparent = init\nprogram = /boot/bin/a\nrestrat = always\n";
    fails(load(text), 4, "unknown key \"restrat\"");
    // Keys of another kind.
    fails(
        parse("[supervisor s]\nprogram = /boot/bin/s\n").map(|_| Config::default()),
        2,
        "program",
    );
    fails(parse("[service a]\nmatch = isa:i8042\n"), 2, "match");
    fails(parse("[driver d]\nns = /dev\n"), 2, "ns");
}

#[test]
fn malformed_lines() {
    fails(parse("parent = init\n"), 1, "outside a section");
    fails(parse("[service a]\njust words\n"), 2, "expected");
    fails(parse("[service a]\n = init\n"), 2, "expected");
    fails(parse("[service a]\nparent =\n"), 2, "missing value");
    fails(
        parse("[service a]\nparent = init\nparent = init\n"),
        3,
        "duplicate key",
    );
    fails(parse("[service a\n"), 1, "section");
    fails(parse("[service]\n"), 1, "section");
    fails(parse("[service a b]\n"), 1, "section");
    fails(parse("[service a]\nrestart = sometimes\n"), 2, "restart");
    fails(parse("[service a]\nmax_restarts = -1\n"), 2, "max_restarts");
    fails(
        parse("[service a]\nmax_restarts = 4294967296\n"),
        2,
        "max_restarts",
    );
    fails(parse("[service a]\nwindow_s = 0\n"), 2, "window_s");
    fails(
        parse("[service a]\nbackoff_min_ms = 600\nbackoff_max_ms = 500\n"),
        1,
        "backoff",
    );
    fails(parse("[service a]\ngrants = job job\n"), 2, "grant");
    fails(parse("[service a]\ngrants = everything\n"), 2, "grant");
    fails(parse("[service a]\nprogram = boot/bin/a\n"), 2, "path");
    fails(parse("[service a]\nns = /svc/../boot\n"), 2, "path");
    fails(parse("[service a]\nns = /svc//x\n"), 2, "path");
    fails(parse("[service a]\nbind = /svc /dev\n"), 2, "one path");
    fails(
        parse("[service a]\npublish = /svc/a /svc/b\n"),
        2,
        "one bare path",
    );
    fails(parse("[driver d]\npublish = /dev/kbd0\n"), 2, "publish");
    fails(parse("[driver d]\npublish = :/dev/kbd0\n"), 2, "publish");
    fails(parse("[driver d]\npublish = kbd:dev\n"), 2, "path");
}

#[test]
fn unknown_kind() {
    fails(parse("[servise a]\n"), 1, "unknown kind \"servise\"");
}

#[test]
fn bad_name() {
    for name in ["Echo", "a_b", "a.b", "abcdefghijklmnopqrstuvwxyz0123456"] {
        fails(parse(&format!("[service {name}]\n")), 1, "bad name");
    }
    // 32 bytes of the alphabet are fine.
    parse("[service abcdefghijklmnopqrstuvwxyz-01234]\n").unwrap();
}

#[test]
fn duplicate_name() {
    let text = "[service a]\nparent = init\nprogram = /boot/bin/a\n\n[service a]\nparent = init\n\
                program = /boot/bin/a\n";
    fails(load(text), 5, "duplicate name \"a\"");
}

#[test]
fn reserved_names() {
    fails(
        load("[service nsd]\nparent = init\nprogram = /boot/bin/nsd\n"),
        1,
        "reserved",
    );
    fails(load("[supervisor init]\nparent = init\n"), 1, "reserved");
}

#[test]
fn unknown_parent() {
    let text = "[service a]\nparent = nobody\nprogram = /boot/bin/a\n";
    fails(load(text), 2, "unknown parent \"nobody\"");
    fails(load("[service a]\nprogram = /boot/bin/a\n"), 1, "parent");
    fails(load("[supervisor s]\nparent = s\n"), 2, "own parent");
}

#[test]
fn forward_parent() {
    let text = "[service a]\nparent = s\nprogram = /boot/bin/a\n\n[supervisor s]\nparent = init\n";
    fails(load(text), 2, "later");
}

#[test]
fn parent_must_be_a_supervisor() {
    let text = "[service a]\nparent = init\nprogram = /boot/bin/a\n\n[service b]\nparent = a\n\
                program = /boot/bin/b\n";
    fails(load(text), 6, "not a supervisor");
}

#[test]
fn authority_grants_only_below_init() {
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\ngrants = job hardware_authority\n";
    fails(load(&under_supervisor("", child)), 8, "hardware_authority");
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\ngrants = identity_authority\n";
    fails(load(&under_supervisor("", child)), 8, "identity_authority");
    // `job` is fine anywhere.
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\ngrants = job\n";
    load(&under_supervisor("", child)).unwrap();
}

/// `log_source` (plan 7a Task 4, invariant B11): the system log's source, from which log
/// readers are made, goes only to `init`'s direct children, like the authorities.
#[test]
fn log_source_only_for_init_children() {
    let config =
        load("[service a]\nparent = init\nprogram = /boot/bin/a\ngrants = log_source\n").unwrap();
    assert_eq!(config.nodes[0].grants, [Grant::LogSource]);
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\ngrants = log_source\n";
    fails(load(&under_supervisor("", child)), 8, "log_source");
    fails(
        load(&under_supervisor("", child)),
        8,
        "grant log_source is only for init's direct children",
    );
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\ngrants = job log_source\n";
    fails(load(&under_supervisor("", child)), 8, "log_source");
    fails(
        load("[service a]\nparent = init\nprogram = /boot/bin/a\ngrants = log_source log_source\n"),
        4,
        "duplicate grant log_source",
    );
}

/// `framebuffer` (plan 7a Task 5, invariant B12): the handle that claims the screen goes only
/// to `init`'s direct children, like the authorities and the log source.
#[test]
fn framebuffer_only_for_init_children() {
    let config =
        load("[service a]\nparent = init\nprogram = /boot/bin/a\ngrants = framebuffer\n").unwrap();
    assert_eq!(config.nodes[0].grants, [Grant::Framebuffer]);
    let both =
        "[service a]\nparent = init\nprogram = /boot/bin/a\ngrants = log_source framebuffer\n";
    assert_eq!(
        load(both).unwrap().nodes[0].grants,
        [Grant::LogSource, Grant::Framebuffer]
    );
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\ngrants = framebuffer\n";
    fails(
        load(&under_supervisor("", child)),
        8,
        "grant framebuffer is only for init's direct children",
    );
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\ngrants = job framebuffer\n";
    fails(load(&under_supervisor("", child)), 8, "framebuffer");
    fails(
        load(
            "[service a]\nparent = init\nprogram = /boot/bin/a\ngrants = framebuffer framebuffer\n",
        ),
        4,
        "duplicate grant framebuffer",
    );
}

/// `private` (plan 7d Task 2): `init` hands the node its private files (`private/<node>/`
/// in the ramdisk, never served under `/boot`), so it goes only to `init`'s direct children,
/// like the authorities.
#[test]
fn private_only_for_init_children() {
    let config =
        load("[service a]\nparent = init\nprogram = /boot/bin/a\ngrants = private\n").unwrap();
    assert_eq!(config.nodes[0].grants, [Grant::Private]);
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\ngrants = private\n";
    fails(
        load(&under_supervisor("", child)),
        8,
        "grant private is only for init's direct children",
    );
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\ngrants = job private\n";
    fails(load(&under_supervisor("", child)), 8, "private");
    fails(
        load("[service a]\nparent = init\nprogram = /boot/bin/a\ngrants = private private\n"),
        4,
        "duplicate grant private",
    );
}

/// Phase 10 stage 4, Task 10 (R95): the system image retired with its file service, and its
/// grant with it: `grants = system_image` is an unknown grant, alone or beside others.
#[test]
fn system_image_grant_unknown() {
    fails(
        load("[service a]\nparent = init\nprogram = /boot/bin/a\ngrants = system_image\n"),
        4,
        "unknown grant \"system_image\"",
    );
    fails(
        load("[service a]\nparent = init\nprogram = /boot/bin/a\ngrants = job system_image\n"),
        4,
        "unknown grant \"system_image\"",
    );
    assert!(grants("system_image").is_err());
}

/// `code_authority` (phase 7.8 Task 3; phase 10 stage 3 Task 10): the code authority, with
/// which a holder freezes a memory object into code (`vmo_freeze`), goes only to `init`'s
/// direct children, as the other authorities do, and only to the file
/// services that make snapshots, [`CODE_AUTHORITY_HOLDERS`] (`ramfsd` for `/tmp`, `kurafsd`
/// for the homes): a node of any other name is refused. In the shipped and the login
/// configuration exactly those two hold it, and the Kura boot's `kurafsd`; the other test
/// configurations grant it to none.
#[test]
fn code_authority_only_for_its_holders() {
    assert_eq!(CODE_AUTHORITY_HOLDERS, ["ramfsd", "kurafsd"]);
    for name in CODE_AUTHORITY_HOLDERS {
        let config = load(&format!(
            "[service {name}]\nparent = init\nprogram = /boot/bin/{name}\ngrants = code_authority\n"
        ))
        .unwrap();
        assert_eq!(config.nodes[0].grants, [Grant::CodeAuthority]);
    }
    fails(
        load(
            "[service other]\nparent = init\nprogram = /boot/bin/other\ngrants = code_authority\n",
        ),
        4,
        "grant code_authority is only for ramfsd and kurafsd",
    );
    fails(
        load(
            "[service other]\nparent = init\nprogram = /boot/bin/other\ngrants = job code_authority\n",
        ),
        4,
        "grant code_authority is only for ramfsd and kurafsd",
    );
    let child =
        "[service ramfsd]\nparent = s\nprogram = /boot/bin/ramfsd\ngrants = code_authority\n";
    fails(
        load(&under_supervisor("", child)),
        8,
        "grant code_authority is only for init's direct children",
    );
    let child =
        "[service kurafsd]\nparent = s\nprogram = /boot/bin/kurafsd\ngrants = job code_authority\n";
    fails(load(&under_supervisor("", child)), 8, "code_authority");
    fails(
        load(
            "[service ramfsd]\nparent = init\nprogram = /boot/bin/ramfsd\ngrants = code_authority code_authority\n",
        ),
        4,
        "duplicate grant code_authority",
    );
    for (name, text, holders) in [
        (
            "services.conf",
            include_str!("../../../user/conf/services.conf"),
            &["kurafsd", "ramfsd"][..],
        ),
        (
            "testconf/services.conf",
            include_str!("../../../user/testconf/services.conf"),
            &[],
        ),
        (
            "consoles.conf",
            include_str!("../../../user/testconf/consoles.conf"),
            &[],
        ),
        (
            "login.conf",
            include_str!("../../../user/testconf/login.conf"),
            &["kurafsd", "ramfsd"],
        ),
        (
            "kura.conf",
            include_str!("../../../user/testconf/kura.conf"),
            &["kurafsd"],
        ),
    ] {
        let config = whole(text);
        let got: Vec<&str> = config
            .nodes
            .iter()
            .filter(|n| n.grants.contains(&Grant::CodeAuthority))
            .map(|n| n.name.as_str())
            .collect();
        assert_eq!(got, holders, "{name}");
    }
}

/// The first stages that start `devd`, shipped and test, by file name.
const FIRST_STAGES: [(&str, &str); 7] = [
    (
        "services.conf",
        include_str!("../../../user/conf/services.conf"),
    ),
    (
        "testconf/services.conf",
        include_str!("../../../user/testconf/services.conf"),
    ),
    (
        "consoles.conf",
        include_str!("../../../user/testconf/consoles.conf"),
    ),
    (
        "login.conf",
        include_str!("../../../user/testconf/login.conf"),
    ),
    (
        "kura.conf",
        include_str!("../../../user/testconf/kura.conf"),
    ),
    (
        "desktop.conf",
        include_str!("../../../user/testconf/desktop.conf"),
    ),
    (
        "arm-boot-services.conf",
        include_str!("../../../user/testconf/arm-boot-services.conf"),
    ),
];

/// `clock_authority` (phase 12 part A): the right to set the wall clock goes to `clockd` alone,
/// a direct child of `init`: a node of any other name is refused, and so is a `clockd` below a
/// supervisor. No shipped or test configuration grants it to another node.
#[test]
fn only_clockd_takes_the_clock_authority() {
    assert_eq!(CLOCK_AUTHORITY_HOLDER, "clockd");
    let config = load(
        "[service clockd]\nparent = init\nprogram = /boot/bin/clockd\ngrants = clock_authority\n",
    )
    .unwrap();
    assert_eq!(config.nodes[0].grants, [Grant::ClockAuthority]);
    assert_eq!(Grant::ClockAuthority.word(), "clock_authority");
    for (name, grants) in [
        ("other", "clock_authority"),
        ("other", "job clock_authority"),
        ("privd", "identity_authority clock_authority"),
        ("clockd2", "clock_authority"),
    ] {
        fails(
            load(&format!(
                "[service {name}]\nparent = init\nprogram = /boot/bin/{name}\ngrants = {grants}\n"
            )),
            4,
            "grant clock_authority is only for clockd",
        );
    }
    let child =
        "[service clockd]\nparent = s\nprogram = /boot/bin/clockd\ngrants = clock_authority\n";
    fails(
        load(&under_supervisor("", child)),
        8,
        "grant clock_authority is only for init's direct children",
    );
    fails(
        load(
            "[service clockd]\nparent = init\nprogram = /boot/bin/clockd\ngrants = clock_authority clock_authority\n",
        ),
        4,
        "duplicate grant clock_authority",
    );
    for (name, text) in FIRST_STAGES {
        let config = whole(text);
        let holders: Vec<&str> = config
            .nodes
            .iter()
            .filter(|n| n.grants.contains(&Grant::ClockAuthority))
            .map(|n| n.name.as_str())
            .collect();
        assert_eq!(holders, [CLOCK_AUTHORITY_HOLDER], "{name}");
    }
}

/// `clockd` (phase 12 part A), the same in every first stage: right after `devd`, whose clock
/// it reads, and so before `dispd` and `kurafsd`, which want the date. It ends once the clock
/// is set, so only a crash starts it again; it starts without a clock device, publishes nothing
/// and holds no right but the clock's.
#[test]
fn clockd_is_configured() {
    for (name, text) in FIRST_STAGES {
        let config = load(text).unwrap();
        let at = |n: &str| config.nodes.iter().position(|x| x.name == n);
        assert_eq!((at("devd"), at("clockd")), (Some(0), Some(1)), "{name}");
        for after in ["dispd", "kurafsd"] {
            assert!(at(after).is_none_or(|i| i > 1), "{name}: {after}");
        }
        let c = &config.nodes[1];
        assert_eq!(c.kind, Kind::Service, "{name}");
        assert_eq!(c.parent.as_deref(), Some(ROOT), "{name}");
        assert_eq!(c.program.as_deref(), Some("/boot/bin/clockd"), "{name}");
        assert_eq!(c.restart, Restart::OnCrash, "{name}");
        assert_eq!(c.grants, [Grant::ClockAuthority], "{name}");
        assert_eq!(c.ns, [BOOT, CLOCK_DEVICE], "{name}");
        assert_eq!(c.ns_optional, [CLOCK_DEVICE], "{name}");
        assert!(c.args.is_empty() && c.publish.is_empty(), "{name}");
        assert!(c.bind.is_none() && c.storage.is_none(), "{name}");
        assert_eq!(
            c.limits,
            Limits {
                kernel_bytes: Some(Amount::Exact(2 << 20)),
                frames: Some(Amount::Exact(2048)),
                max_priority: Some(16),
                ..Limits::default()
            },
            "{name}"
        );
    }
}

/// Every configuration a boot may run, by file name: the first stages, each with its second
/// ([`whole`]), the three desktop images' and the rescue stage on each image that carries it.
fn every_configuration() -> Vec<(&'static str, Config)> {
    let mut all: Vec<(&str, Config)> = FIRST_STAGES.map(|(n, text)| (n, whole(text))).into();
    all.push(("desktop-window.conf", whole(DESKTOP_CONFIG)));
    all.push(("desktop-terminal.conf", whole(TERMINAL_CONFIG)));
    all.push(("desktop-login.conf", whole(GRAPHICAL_LOGIN_CONFIG)));
    for (name, first) in [
        ("rescue.conf", SHIPPED_FIRST),
        (
            "rescue.conf (desktop)",
            include_str!("../../../user/testconf/desktop.conf"),
        ),
    ] {
        let stage = rescue_stage(first, SHIPPED_RESCUE).unwrap();
        let mut config = stage.first;
        config.nodes.extend(stage.rescue.nodes);
        all.push((name, config));
    }
    all
}

/// The hardware clock is `clockd`'s alone (phase 12 part A): every other program reads the
/// date from the kernel, with no node in its view. So no other view holds the device, `/dev`
/// whole or `/`, and no view derived for a session, a root program or the desktop names it. In
/// the services boot alone the test programs that keep `/dev` whole have it too: `selftest`
/// checks the driver itself (`rtc_time`) and the kernel's clock against it (`wall_clock`).
#[test]
fn only_clockd_keeps_the_clock_device() {
    for (name, config) in every_configuration() {
        let holding = |scope: fn(&str) -> bool| -> Vec<&str> {
            let nodes = config.nodes.iter();
            nodes
                .filter(|n| n.view_keeps().into_iter().any(scope))
                .map(|n| n.name.as_str())
                .collect()
        };
        let by_name = holding(|k| inside(k, CLOCK_DEVICE));
        assert_eq!(by_name, [CLOCK_AUTHORITY_HOLDER], "{name}: by name");
        let above: &[&str] = match name {
            "testconf/services.conf" => &["tests", "devdemo", "selftest", "netraw"],
            _ => &[],
        };
        let whole = holding(|k| k != CLOCK_DEVICE && inside(CLOCK_DEVICE, k));
        assert_eq!(whole, above, "{name}: in a directory it keeps whole");
    }
    use session_view::{DESKTOP_VIEW, KEEP, OPTIONAL, ROOT_EXTRA};
    let looked_up = OPTIONAL.iter().map(|(_, path)| path);
    let kept = KEEP.iter().chain(DESKTOP_VIEW).chain(ROOT_EXTRA);
    for path in kept.chain(looked_up) {
        assert!(!inside(CLOCK_DEVICE, path), "a derived view keeps {path}");
    }
}

/// A machine without a clock starts fully (phase 12 part A, Review Focus 3): a start waits for
/// every path of its view but the `ns_optional` ones, and fails without it, so no node of any
/// configuration may need the clock. `clockd` itself starts without one, to say that there is
/// no date.
#[test]
fn no_start_needs_the_clock_device() {
    for (name, config) in every_configuration() {
        for node in &config.nodes {
            let mut needs = node.ns.iter().filter(|k| !node.ns_optional.contains(k));
            assert!(
                !needs.any(|k| inside(k, CLOCK_DEVICE)),
                "{name}: {} does not start without {CLOCK_DEVICE}",
                node.name
            );
        }
    }
}

/// Outside the rescue stage a start goes on without two devices alone: `netd`'s network card
/// (`netd_may_keep_net0_optionally`) and `clockd`'s clock (phase 12 part A), so that a machine
/// without a clock still has someone to say that there is no date. Not for another node, and
/// not for another path of `clockd`'s.
#[test]
fn only_the_network_card_and_the_clock_may_be_optional() {
    let svc = |name: &str, ns: &str, optional: &str| {
        format!(
            "[service {name}]\nparent = init\nprogram = /boot/bin/{name}\nns = {ns}\n\
             ns_optional = {optional}\n"
        )
    };
    let clockd = svc("clockd", "/boot /dev/rtc0", "/dev/rtc0");
    assert_eq!(load(&clockd).unwrap().nodes[0].ns_optional, [CLOCK_DEVICE]);
    load(&svc("netd", "/boot /dev/net0", "/dev/net0")).unwrap();
    let both = "ns_optional is for the rescue stage alone (and netd's /dev/net0 and clockd's \
                /dev/rtc0)";
    for text in [
        svc("other", "/boot /dev/rtc0", "/dev/rtc0"),
        svc("netd", "/boot /dev/rtc0", "/dev/rtc0"),
        svc("clockd", "/boot /dev/net0", "/dev/net0"),
        svc("clockd", "/boot /etc", "/etc"),
        svc("clockd", "/boot /etc /dev/rtc0", "/dev/rtc0 /etc"),
    ] {
        fails(load(&text), 5, both);
    }
    // Nor for any other node of the shipped first stage.
    for name in ["dispd", "kurafsd"] {
        let mut config = load(SHIPPED_FIRST).unwrap();
        let node = config.nodes.iter_mut().find(|n| n.name == name).unwrap();
        node.ns.push(CLOCK_DEVICE.to_string());
        node.ns_optional = vec![CLOCK_DEVICE.to_string()];
        let e = config.check("/").unwrap_err();
        assert!(e.reason.contains(both), "{name}: {e:?}");
    }
}

/// `process_list` (phase 7.6 Task 4c, spec §5.4): a `READ`-only duplicate of the root job,
/// with which its holder lists every process on the system. It goes to `privd` alone, which
/// answers `processes.list` with a snapshot and never hands the handle on: a node of any other
/// name is refused, and in the shipped and the login configuration exactly `privd` holds it
/// (the other test configurations have no `privd`).
#[test]
fn process_list_only_for_privd() {
    let config = load(
        "[service privd]\nparent = init\nprogram = /boot/bin/privd\ngrants = identity_authority process_list\n",
    )
    .unwrap();
    assert_eq!(
        config.nodes[0].grants,
        [Grant::IdentityAuthority, Grant::ProcessList]
    );
    assert_eq!(Grant::ProcessList.word(), "process_list");
    fails(
        load("[service a]\nparent = init\nprogram = /boot/bin/a\ngrants = process_list\n"),
        4,
        "grant process_list is only for privd",
    );
    let child = "[service privd]\nparent = s\nprogram = /boot/bin/privd\ngrants = process_list\n";
    fails(
        load(&under_supervisor("", child)),
        8,
        "grant process_list is only for init's direct children",
    );
    for (name, text, holders) in [
        (
            "services.conf",
            include_str!("../../../user/conf/services.conf"),
            &["privd"][..],
        ),
        (
            "testconf/services.conf",
            include_str!("../../../user/testconf/services.conf"),
            &[],
        ),
        (
            "consoles.conf",
            include_str!("../../../user/testconf/consoles.conf"),
            &[],
        ),
        (
            "login.conf",
            include_str!("../../../user/testconf/login.conf"),
            &["privd"],
        ),
    ] {
        let config = whole(text);
        let got: Vec<&str> = config
            .nodes
            .iter()
            .filter(|n| n.grants.contains(&Grant::ProcessList))
            .map(|n| n.name.as_str())
            .collect();
        assert_eq!(got, holders, "{name}");
    }
}

/// A configuration that grants the code authority parses, and the grant's word is
/// `code_authority`, beside the other grants of the same node and in any order.
#[test]
fn code_authority_grant_round_trips() {
    let config = load(
        "[service kurafsd]\nparent = init\nprogram = /boot/bin/kurafsd\ngrants = job code_authority private\n",
    )
    .unwrap();
    assert_eq!(
        config.nodes[0].grants,
        [Grant::Job, Grant::CodeAuthority, Grant::Private]
    );
    assert_eq!(Grant::CodeAuthority.word(), "code_authority");
    let words: Vec<&str> = config.nodes[0].grants.iter().map(|g| g.word()).collect();
    assert_eq!(words, ["job", "code_authority", "private"]);
    assert_eq!(grants(&words.join(" ")), Ok(config.nodes[0].grants.clone()));
}

/// `/sys` and `/bin` (phase 10 stage 4, Task 7; the system image's file service before, retired
/// in Task 10), the same in the normal and the login boots: `kurafsd` alone publishes them,
/// from the sealed volume `sys` (`/bin` is its directory `bin`). It starts before `ramfsd`,
/// `logind` and `privd`, whose views keep both paths as before (ruling H2: a view keeps only
/// what exists when it is derived). In the services and consoles boots nothing keeps either
/// path.
#[test]
fn sys_and_bin_are_kurafsds() {
    let normal = shipped_normal();
    let login = shipped_login();
    for config in [&normal, &login] {
        let at = |name: &str| config.nodes.iter().position(|n| n.name == name).unwrap();
        for path in ["/sys", "/bin"] {
            let publishers: Vec<&str> = config
                .nodes
                .iter()
                .filter(|n| n.publish.iter().any(|(_, p)| inside(p, path)))
                .map(|n| n.name.as_str())
                .collect();
            assert_eq!(publishers, ["kurafsd"], "{path}");
        }
        for name in ["ramfsd", "logind", "privd"] {
            assert!(at("kurafsd") < at(name), "{name}");
        }
        // The login service's view keeps both, for its sessions' views; and so does the
        // privilege service's, whose marked starts get `/sys` as `sys` (invariant A8).
        for name in ["logind", "privd"] {
            let n = config.nodes.iter().find(|n| n.name == name).unwrap();
            assert!(
                n.ns.iter().any(|p| p == "/sys") && n.ns.iter().any(|p| p == "/bin"),
                "{name}"
            );
        }
    }
    for text in [
        include_str!("../../../user/testconf/services.conf"),
        include_str!("../../../user/testconf/consoles.conf"),
    ] {
        let config = load(text).unwrap();
        for node in &config.nodes {
            assert!(
                !node
                    .view_keeps()
                    .iter()
                    .any(|k| inside(k, "/sys") || inside(k, "/bin")),
                "{} keeps a path of the image's",
                node.name
            );
        }
    }
}

/// `app` (hardening §4.6) puts `APP` on the job handle `job` gives, so it means nothing alone:
/// refused without `job` in the same list, in either order, anywhere `job` is allowed.
#[test]
fn app_grant_needs_job() {
    fails(
        load("[service a]\nparent = init\nprogram = /boot/bin/a\ngrants = app\n"),
        4,
        "grant app needs job",
    );
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\ngrants = app hardware_authority\n";
    fails(load(&under_supervisor("", child)), 8, "grant app needs job");
    for grants in ["job app", "app job"] {
        let text =
            format!("[service a]\nparent = init\nprogram = /boot/bin/a\ngrants = {grants}\n");
        let config = load(&text).unwrap();
        assert_eq!(config.nodes[0].grants.len(), 2);
        assert!(config.nodes[0].grants.contains(&Grant::App));
        let child = format!("[service a]\nparent = s\nprogram = /boot/bin/a\ngrants = {grants}\n");
        load(&under_supervisor("", &child)).unwrap();
    }
    fails(
        load("[service a]\nparent = init\nprogram = /boot/bin/a\ngrants = job app app\n"),
        4,
        "duplicate grant app",
    );
}

#[test]
fn ns_inside_the_parents_view() {
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\nns = /dev\n";
    fails(load(&under_supervisor("ns = /svc", child)), 8, "/dev");
    // Inside a kept path, or the implicit `/boot`, is fine.
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\nns = /svc/echo /boot\n";
    load(&under_supervisor("ns = /svc", child)).unwrap();
    // `/svc` does not cover `/svcx`.
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\nns = /svcx\n";
    fails(load(&under_supervisor("ns = /svc", child)), 8, "/svcx");
    // A supervisor below a supervisor: its own `ns` is checked the same way.
    let child = "[supervisor t]\nparent = s\nns = /dev\n";
    fails(load(&under_supervisor("ns = /svc", child)), 7, "/dev");
    // `init`'s view is the whole system view.
    load("[service a]\nparent = init\nprogram = /boot/bin/a\nns = /dev/rtc0 /svc/x\n").unwrap();
}

#[test]
fn publish_inside_the_parents_bind_scope() {
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\npublish = /dev/a\n";
    fails(
        load(&under_supervisor("bind = /svc", child)),
        8,
        "bind scope",
    );
    // At the scope itself is not below it.
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\npublish = /svc\n";
    fails(
        load(&under_supervisor("bind = /svc", child)),
        8,
        "bind scope",
    );
    // A parent without a bind scope.
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\npublish = /svc/a\n";
    fails(load(&under_supervisor("", child)), 8, "bind scope");
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\npublish = /svc/a\n";
    load(&under_supervisor("bind = /svc", child)).unwrap();
    // Below `init`, the root scope is given to `check`.
    let config =
        parse("[service a]\nparent = init\nprogram = /boot/bin/a\npublish = /dev/a\n").unwrap();
    config.check("/").unwrap();
    fails(
        config.check("/svc").map(|_| Config::default()),
        4,
        "bind scope",
    );
}

#[test]
fn bind_inside_the_parents_bind_scope() {
    let child = "[supervisor t]\nparent = s\nbind = /svc/t\n";
    load(&under_supervisor("bind = /svc", child)).unwrap();
    let child = "[supervisor t]\nparent = s\nbind = /svc\n";
    load(&under_supervisor("bind = /svc", child)).unwrap();
    let child = "[supervisor t]\nparent = s\nbind = /dev\n";
    fails(
        load(&under_supervisor("bind = /svc", child)),
        7,
        "bind scope",
    );
}

#[test]
fn program_under_boot() {
    fails(
        load("[service a]\nparent = init\nprogram = /svc/a\n"),
        3,
        "/boot/",
    );
    fails(
        load("[service a]\nparent = init\nprogram = /boot\n"),
        3,
        "/boot/",
    );
    fails(load("[service a]\nparent = init\n"), 1, "program");
}

#[test]
fn drivers_in_services_conf_are_refused() {
    fails(
        load("[driver d]\nmatch = isa:i8042\nprogram = /boot/bin/d\n"),
        1,
        "driver",
    );
}

#[test]
fn malformed_limits_item() {
    for (item, why) in [
        ("frames:x", "frames:x"),
        ("frames", "frames"),
        ("frames:", "frames:"),
        ("bogus:1", "bogus:1"),
        ("frames:8K", "frames:8K"),
        ("kernel_bytes:8G", "kernel_bytes:8G"),
        ("kernel_bytes:18446744073709551615K", "kernel_bytes"),
        ("frames:18446744073709551616", "frames"),
        ("max_priority:32", "max_priority:32"),
        ("frames:1 frames:2", "frames:2"),
    ] {
        fails(parse(&format!("[service a]\nlimits = {item}\n")), 2, why);
    }
}

#[test]
fn bad_match() {
    for m in [
        "pci:1af4",
        "pci:1af4:10422",
        "pci:1af:1042",
        "pci:zzzz:1042",
        "pci:+af4:1042",
        "usb:1",
        "isa:",
        "isa:I8042",
        "i8042",
    ] {
        fails(parse(&format!("[driver d]\nmatch = {m}\n")), 2, "match");
    }
    let config = parse("[driver d]\nmatch = pci:1AF4:1042\n").unwrap();
    assert_eq!(
        config.nodes[0].matches,
        Some(Match::Pci {
            vendor: 0x1af4,
            device: 0x1042
        })
    );
}

#[test]
fn drivers_conf_parses_and_checks() {
    let config = load_drivers(DRIVERS).unwrap();
    let i8042 = Node {
        matches: Some(Match::Isa("i8042".into())),
        program: Some("/boot/bin/i8042".into()),
        publish: vec![
            ("kbd".into(), "/dev/kbd0".into()),
            ("mouse".into(), "/dev/mouse0".into()),
        ],
        limits: Limits {
            max_priority: Some(24),
            ..Limits::default()
        },
        ..node(Kind::Driver, "i8042", 1)
    };
    let blk = Node {
        matches: Some(Match::Pci {
            vendor: 0x1af4,
            device: 0x1042,
        }),
        program: Some("/boot/bin/virtio-blk".into()),
        publish: vec![("blk".into(), "/dev/blk0".into())],
        ..node(Kind::Driver, "virtio-blk", 7)
    };
    let nodes: Vec<Node> = config.nodes.iter().map(bare).collect();
    assert_eq!(nodes, [i8042, blk]);
}

#[test]
fn driver_with_a_parent() {
    let text = "[driver d]\nparent = init\nmatch = isa:i8042\nprogram = /boot/bin/d\n";
    fails(load_drivers(text), 2, "parent");
}

#[test]
fn driver_publishing_outside_dev() {
    let text = "[driver d]\nmatch = isa:i8042\nprogram = /boot/bin/d\npublish = x:/svc/x\n";
    fails(load_drivers(text), 4, "/dev/");
    let text = "[driver d]\nmatch = isa:i8042\nprogram = /boot/bin/d\npublish = x:/dev\n";
    fails(load_drivers(text), 4, "/dev/");
}

#[test]
fn drivers_conf_rules() {
    fails(
        load_drivers("[driver d]\nprogram = /boot/bin/d\n"),
        1,
        "match",
    );
    fails(
        load_drivers("[driver d]\nmatch = isa:i8042\n"),
        1,
        "program",
    );
    fails(
        load_drivers("[driver d]\nmatch = isa:i8042\nprogram = /bin/d\n"),
        3,
        "/boot/",
    );
    fails(
        load_drivers("[service a]\nprogram = /boot/bin/a\n"),
        1,
        "driver",
    );
    let text = "[driver d]\nmatch = isa:i8042\nprogram = /boot/bin/d\n\n[driver d]\n\
                match = isa:i8042\nprogram = /boot/bin/d\n";
    fails(load_drivers(text), 5, "duplicate name");
}

#[test]
fn errors_far_down_name_their_line() {
    // Errors far down a file name their own line.
    let mut text = String::new();
    for _ in 0..999 {
        text.push_str("# padding\n");
    }
    text.push_str("[service a]\nwhat = ever\n");
    fails(parse(&text), 1001, "unknown key");
}

/// The configurations the ramdisks carry load, and say what the boots expect.
#[test]
fn shipped_configs_load() {
    let normal = shipped_normal();
    let names: Vec<&str> = normal.nodes.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "devd",
            "clockd",
            "dispd",
            "logscreen",
            "kurafsd",
            "accountd",
            "netd",
            "dnsd",
            "llmd",
            "ramfsd",
            "logind",
            "privd",
            "consoles",
            "console1",
            "console2",
            "console3",
            "console4",
            "console5"
        ]
    );
    // The device manager as spec §12.3 gives it, in both configurations.
    let test = load(include_str!("../../../user/testconf/services.conf")).unwrap();
    for config in [&normal, &test] {
        let devd = &config.nodes[0];
        assert_eq!(devd.name, "devd");
        assert_eq!(devd.parent.as_deref(), Some(ROOT));
        assert_eq!(devd.program.as_deref(), Some("/boot/bin/devd"));
        assert_eq!(devd.grants, [Grant::Job, Grant::HardwareAuthority]);
        assert_eq!(devd.ns, ["/boot"]);
        assert_eq!(devd.bind.as_deref(), Some("/dev"));
        assert_eq!(
            devd.publish,
            [
                (String::new(), "/svc/devices".to_string()),
                ("admin".to_string(), "/admin/devices".to_string())
            ]
        );
        assert_eq!(devd.limits.max_priority, Some(24), "ruling F42");
        assert_eq!(devd.limits.kernel_bytes, Some(Amount::Exact(8 << 20)));
        // Its own leaf's reserve and its drivers' (`devd_reserve_covers_its_drivers`).
        assert_eq!(devd.limits.reserve_frames, Some(Amount::Exact(2304)));
        assert_eq!(
            devd.limits.reserve_kernel_bytes,
            Some(Amount::Exact(4352 << 10))
        );
    }
    // The display manager (plan 7c Task 4), the same in the normal and consoles boots: after
    // `devd`, whose nodes it opens (and `clockd`, `clockd_is_configured`), and before anything
    // that attaches a screen (ruling H2).
    let consoles = load(include_str!("../../../user/testconf/consoles.conf")).unwrap();
    for config in [&normal, &consoles] {
        let dispd = &config.nodes[2];
        assert_eq!(dispd.name, "dispd");
        assert_eq!(dispd.parent.as_deref(), Some(ROOT));
        assert_eq!(dispd.program.as_deref(), Some("/boot/bin/dispd"));
        assert_eq!(dispd.restart, Restart::Always);
        assert_eq!(dispd.grants, [Grant::Framebuffer]);
        // Ruling H2 kept `/dev` whole for nodes bound after it starts; R85 names them (its
        // start waits until they are bound).
        assert_eq!(dispd.ns, ["/boot", "/dev/kbd0", "/dev/mouse0"], "R85");
        assert_eq!(
            dispd.publish,
            [
                (String::new(), "/svc/display".to_string()),
                ("marks".to_string(), "/admin/display/marks".to_string()),
                // The admin box (plan 7d Task 5).
                ("prompt".to_string(), "/admin/display/prompt".to_string()),
                ("notice".to_string(), NOTICE_NODE.to_string()),
                // `init`'s startup-key question (KuraFS 6J-3).
                ("startup-key".to_string(), STARTUP_KEY_NODE.to_string()),
            ]
        );
        assert_eq!(dispd.limits.max_priority, Some(24));
        assert_eq!(dispd.limits.reserve_frames, Some(Amount::Exact(4096)));
        assert_eq!(
            dispd.limits.reserve_kernel_bytes,
            Some(Amount::Exact(2 << 20))
        );
        // Six screens and two borrow buffers at 1920×1200 (ruling H1): 6 × 2194 + 2 × 2250
        // frames, and the program's own.
        assert_eq!(dispd.limits.frames, Some(Amount::Exact(20480)));
    }
    assert_eq!(consoles.nodes[0].name, "devd");
    let top: Vec<&str> = consoles
        .children_of(ROOT)
        .map(|n| n.name.as_str())
        .collect();
    // The login service's stand-in before the consoles, whose view keeps what it publishes
    // (ruling H2); it keeps the marks connection, as `logind` will (plan 7c Task 5).
    assert_eq!(
        top,
        [
            "devd",
            "clockd",
            "dispd",
            "logscreen",
            "warner",
            "warnerflood",
            "termtest",
            "consoles"
        ]
    );
    let termtest = consoles
        .nodes
        .iter()
        .find(|n| n.name == "termtest")
        .unwrap();
    assert_eq!(termtest.program.as_deref(), Some("/boot/bin/termtest"));
    assert_eq!(termtest.grants, [Grant::Job]);
    assert_eq!(termtest.ns, ["/boot", "/admin/display/marks", "/svc/log"]);
    assert_eq!(
        termtest.publish,
        [(String::new(), "/admin/login".to_string())]
    );
    // The log screen (plan 7c Task 6), in both boots: screen 12, after `dispd` (whose
    // `/svc/display` its view keeps) and before everything that reads `/svc/log`; the only
    // holder of the log source in the consoles (invariant B11), and the only publisher of
    // `/svc/log`.
    for config in [&normal, &consoles] {
        let logscreen = config.nodes.iter().find(|n| n.name == "logscreen").unwrap();
        assert_eq!(logscreen.parent.as_deref(), Some(ROOT));
        assert_eq!(logscreen.program.as_deref(), Some("/boot/bin/consoled"));
        assert_eq!(logscreen.args, ["log"]);
        assert_eq!(logscreen.restart, Restart::Always);
        assert_eq!(logscreen.grants, [Grant::LogSource]);
        assert_eq!(logscreen.ns, ["/boot", "/svc/display"]);
        assert_eq!(logscreen.publish, [(String::new(), "/svc/log".to_string())]);
        for node in &config.nodes {
            if node.name != "logscreen" && node.program.as_deref() == Some("/boot/bin/consoled") {
                assert!(
                    node.grants.is_empty() && node.publish.is_empty(),
                    "{} is a console: no log source, no /svc/log",
                    node.name
                );
            }
        }
    }
    let warner = consoles.nodes.iter().find(|n| n.name == "warner").unwrap();
    assert_eq!(warner.program.as_deref(), Some("/boot/bin/warner"));
    let flood = consoles
        .nodes
        .iter()
        .find(|n| n.name == "warnerflood")
        .unwrap();
    assert_eq!(flood.args, ["flood"]);
    // The consoles (plan 7c Task 5), in both boots: `consoled` 1–5, whose views keep the login
    // service (`logind` since plan 7d Task 4; the consoles boot's stand-in), published before
    // them (ruling H2). The shipped supervisor's view keeps `/sys` too: its children are in
    // the second stage, `/sys/etc/services.conf` (phase 10 stage 4, Task 9).
    let view = &["/boot", "/svc/display", "/admin/login"][..];
    for (config, supervisor_view) in [
        (
            &normal,
            &["/boot", "/sys", "/svc/display", "/admin/login"][..],
        ),
        (&consoles, view),
    ] {
        let supervisor = config.nodes.iter().find(|n| n.name == "consoles").unwrap();
        assert_eq!(supervisor.kind, Kind::Supervisor);
        assert_eq!(supervisor.parent.as_deref(), Some(ROOT));
        assert_eq!(supervisor.restart, Restart::Always);
        assert_eq!(supervisor.ns, supervisor_view);
        assert_eq!(supervisor.limits.max_priority, Some(16));
        let children: Vec<&str> = config
            .children_of("consoles")
            .map(|n| n.name.as_str())
            .collect();
        assert_eq!(
            children[..5],
            ["console1", "console2", "console3", "console4", "console5"]
        );
        for (i, name) in children[..5].iter().enumerate() {
            let node = config.nodes.iter().find(|n| n.name == *name).unwrap();
            assert_eq!(node.program.as_deref(), Some("/boot/bin/consoled"));
            assert_eq!(node.args, [(i + 1).to_string()]);
            assert_eq!(node.ns, view);
            assert_eq!(node.restart, Restart::Always);
        }
    }
    // The consoles boot's mark check (invariant D8), in the consoles' supervisor.
    let screens: Vec<&str> = consoles
        .children_of("consoles")
        .map(|n| n.name.as_str())
        .collect();
    assert_eq!(screens[5..], ["markcheck"]);
    let markcheck = consoles
        .nodes
        .iter()
        .find(|n| n.name == "markcheck")
        .unwrap();
    assert_eq!(markcheck.program.as_deref(), Some("/boot/bin/screentest"));
    assert_eq!(markcheck.ns, ["/svc/display"]);
    assert_eq!(markcheck.restart, Restart::Never);
    // The shipped image carries no demo or test program: no `apps` subtree and no `echo`.
    for name in ["apps", "echo", "devdemo", "cores"] {
        assert!(!normal.nodes.iter().any(|n| n.name == name), "{name}");
    }
    // The demo as spec §12.3 gives it, in the services boot: it sees the devices and echo,
    // nothing else; `tests`, its supervisor, keeps both and binds `/svc`, where `echo` (before
    // it) publishes `/svc/echo`.
    let devdemo = test.nodes.iter().find(|n| n.name == "devdemo").unwrap();
    assert_eq!(devdemo.parent.as_deref(), Some("tests"));
    assert_eq!(devdemo.program.as_deref(), Some("/boot/bin/devdemo"));
    assert_eq!(devdemo.restart, Restart::Never);
    assert_eq!(devdemo.ns, ["/dev", "/svc/echo"]);
    assert!(devdemo.publish.is_empty() && devdemo.bind.is_none() && devdemo.grants.is_empty());
    let cores = test.nodes.iter().find(|n| n.name == "cores").unwrap();
    assert_eq!(cores.parent.as_deref(), Some("tests"));
    assert_eq!(cores.program.as_deref(), Some("/boot/bin/cores"));
    assert_eq!(cores.restart, Restart::Never);
    assert!(cores.view_keeps().is_empty() && cores.grants.is_empty());
    let echo = test.nodes.iter().find(|n| n.name == "echo").unwrap();
    assert_eq!(echo.parent.as_deref(), Some("tests"));
    assert_eq!(echo.publish, [(String::new(), "/svc/echo".to_string())]);
    let top: Vec<&str> = test.children_of(ROOT).map(|n| n.name.as_str()).collect();
    assert_eq!(
        top,
        [
            "devd", "clockd", "crashy", "tests", "flaky", "hogs", "stoptest", "stopgone"
        ]
    );
    for name in &top[1..] {
        let node = test.nodes.iter().find(|n| n.name == *name).unwrap();
        assert_eq!(node.limits.max_priority, Some(16), "{name}: ruling F42");
    }
    let crashy = &test.nodes[2];
    assert_eq!(
        (crashy.restart, crashy.max_restarts, crashy.window_s),
        (Restart::Always, 3, 60)
    );
    let tests: Vec<&str> = test.children_of("tests").map(|n| n.name.as_str()).collect();
    // `hellostd` and `hellostd2`: a `std` program with and without arguments (plan 7b Task 4);
    // `stdrules`: `std`'s threads, locks and time (plan 7b Task 5); `adminprobe`: a second app
    // holding `/admin/devices` (plan 7d Task 1); `devdemo` and `cores`, the phase 6 and 5
    // demos, after `echo`, which `devdemo` calls.
    assert_eq!(
        tests,
        [
            "echo",
            "devdemo",
            "cores",
            "keeper",
            "hellostd",
            "hellostd2",
            "stdrules",
            "adminprobe",
            "selftest",
            "netraw"
        ]
    );
    // Its second child runs until `flaky` gives up on the first, so the escalation's `Stop`
    // path runs (final review I2).
    let flaky: Vec<&str> = test.children_of("flaky").map(|n| n.name.as_str()).collect();
    assert_eq!(flaky, ["alwayscrash", "echo2"]);
    // `flaky` keeps nothing itself, so its view is the implicit `/boot` alone.
    let flaky = test.nodes.iter().find(|n| n.name == "flaky").unwrap();
    assert_eq!(flaky.view_keeps(), ["/boot"]);
    // The attack "one app takes its supervisor down": `hog` may take all of `hogs`.
    let hogs: Vec<&Node> = test.children_of("hogs").collect();
    let names: Vec<&str> = hogs.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["hog", "hogcrash"]);
    assert_eq!(hogs[0].limits.frames, Some(Amount::Percent(100)));
    assert_eq!(hogs[0].limits.kernel_bytes, Some(Amount::Percent(100)));
    // The polite stop (shutdown Task 5): `stoptest` stops itself after 2 s; it started
    // `stopper-a`, `deaf` and `stopper-b` in that order, so it stops them the other way round.
    // Its `stop_wait` is worked out: 2 + 1 + 2, + 1. `stopgone`'s first child has ended on its
    // own before the stop. Neither supervisor comes back.
    for (name, children, stop_wait) in [
        ("stoptest", &["stopper-a", "deaf", "stopper-b"][..], 6),
        ("stopgone", &["gone-early", "still-up"][..], 5),
    ] {
        let node = test.nodes.iter().find(|n| n.name == name).unwrap();
        assert_eq!(node.args, ["stop_after_ms", "2000"], "{name}");
        assert_eq!(node.restart, Restart::Never, "{name}");
        assert_eq!(node.stop_wait_s, stop_wait, "{name}");
        let names: Vec<&str> = test.children_of(name).map(|n| n.name.as_str()).collect();
        assert_eq!(names, children, "{name}");
    }
    let deaf = test.nodes.iter().find(|n| n.name == "deaf").unwrap();
    assert_eq!(deaf.stop_wait_s, 1);
    let gone = test.nodes.iter().find(|n| n.name == "gone-early").unwrap();
    assert_eq!(gone.restart, Restart::Never);
    assert_eq!(gone.args, ["gone", "exit_after_ms", "500"]);
    // `selftest`'s `default_cap_and_frames_cap` reads the default share: no frames cap.
    let selftest = test.nodes.iter().find(|n| n.name == "selftest").unwrap();
    assert_eq!(selftest.limits.frames, None);
    let login = shipped_login();
    let consoles = load(include_str!("../../../user/testconf/consoles.conf")).unwrap();
    // The rescue start (KuraFS 6J-6): the first stage's nodes the rescue stage does not
    // replace, then the rescue stage's, as `init` runs them.
    let stage = rescue_stage(SHIPPED_FIRST, SHIPPED_RESCUE).unwrap();
    let rescue = Config {
        nodes: stage
            .first
            .nodes
            .iter()
            .filter(|n| !stage.held(&n.name))
            .chain(&stage.rescue.nodes)
            .cloned()
            .collect(),
    };
    assert!(rescue.nodes.iter().any(|n| n.name == RESCUE_LOGIN));
    for config in [&normal, &test, &login, &consoles, &rescue] {
        for drivers in every_drivers_conf() {
            reserves_fit(config, &drivers).unwrap();
        }
    }
    for config in [&normal, &test, &login, &consoles] {
        // No shipped node may start apps of its own (hardening §4.6, decided: `selftest` and
        // `devd` included) but the login service, whose sessions are apps (plan 7d Task 4).
        for node in &config.nodes {
            assert!(
                !node.grants.contains(&Grant::App) || node.name == "logind",
                "{} has app",
                node.name
            );
        }
    }
}

/// The accounts service (plan 7d Task 2) as the plan gives it, the same in the normal and the login
/// boots: no grant (since KuraFS 6M-2 no boot module holds its hash file, so it has no `private`:
/// its record is in its own storage alone, invariant K-R6), its three paths, and a cap that holds
/// one Argon2id check (19 MiB) with a reserve for its whole start (ruling K7; final review I1). In
/// the login boot (ruling K8) the order is the normal one (ruling K16) with the boot's checks after
/// it: `checker` and `verifytest`, which keeps the verify path, never the admin one, and holds no
/// grant (plan 7d Task 4).
#[test]
fn accountd_is_configured() {
    let normal = shipped_normal();
    let login = shipped_login();
    for config in [&normal, &login] {
        let a = config.nodes.iter().find(|n| n.name == "accountd").unwrap();
        assert_eq!(a.parent.as_deref(), Some(ROOT));
        assert_eq!(a.program.as_deref(), Some("/sys/services/accountd"));
        assert_eq!(a.restart, Restart::Always);
        assert!(a.grants.is_empty(), "{:?}", a.grants);
        // No shipped node holds `private` (KuraFS 6M-2; invariant A1), the desktop boots'
        // included, read as the system reads them.
        let desktop = whole(include_str!("../../../user/testconf/desktop.conf"));
        let terminal = whole(TERMINAL_CONFIG);
        for node in config
            .nodes
            .iter()
            .chain(&desktop.nodes)
            .chain(&terminal.nodes)
        {
            assert!(!node.grants.contains(&Grant::Private), "{}", node.name);
        }
        assert!(desktop.nodes.iter().any(|n| n.name == "accountd"));
        // Its own volume and `/etc` (phase 10 stage 3, Task 11; used from Task 12 on).
        assert_eq!(a.ns, ["/boot", "/etc"]);
        assert_eq!(a.storage, Some(Storage::Own));
        assert_eq!(
            a.publish,
            [
                (String::new(), "/svc/accounts".to_string()),
                ("verify".to_string(), "/admin/accounts/verify".to_string()),
                ("admin".to_string(), "/admin/accounts/admin".to_string()),
                ("setup".to_string(), SETUP_NODE.to_string())
            ]
        );
        assert_eq!(a.limits.frames, Some(Amount::Exact(16384)));
        assert_eq!(a.limits.max_priority, Some(16));
        // Its whole start, Argon2's working memory included (final review I1).
        assert_eq!(
            a.limits.reserve_frames,
            Some(Amount::Exact(sumi_accounts::ACCOUNTD_RESERVE_FRAMES))
        );
        assert_eq!(
            a.limits.reserve_kernel_bytes,
            Some(Amount::Exact(512 << 10))
        );
    }
    let names: Vec<&str> = login.nodes.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "devd",
            "clockd",
            "dispd",
            "logscreen",
            "kurafsd",
            "accountd",
            "netd",
            "dnsd",
            "llmd",
            "ramfsd",
            "logind",
            "privd",
            "consoles",
            "console1",
            "console2",
            "console3",
            "console4",
            "console5",
            "checker",
            "verifytest",
            "netcheck",
            "dnsfake",
            "dnscheck",
            "httpfake",
            "ncpeer",
            "stdnet",
            "stdnet-nonet",
            "tlsfake",
            "llmfake"
        ]
    );
    // `netd`'s guest check (phase 11 milestone 2, Task 10): `/svc/net` and its one listen
    // grant, nothing more.
    let n = login.nodes.iter().find(|n| n.name == "netcheck").unwrap();
    assert!(n.grants.is_empty());
    assert_eq!(n.ns, ["/boot", "/svc/net"]);
    assert_eq!(n.net_listen, [(Proto::Tcp, 7070)]);
    // `dnsd`'s guest check and its fake server (phase 11 milestone 3, Task 9): `/svc/net` (and
    // for the check `/svc/dns`), no grant, no listen grant (the fake server is on loopback).
    // The other sides of the network tools' checks (milestone 4, Task 12) likewise: `/svc/net`,
    // both on loopback.
    for (name, ns) in [
        ("dnsfake", &["/boot", "/svc/net"][..]),
        ("dnscheck", &["/boot", "/svc/net", "/svc/dns"][..]),
        ("httpfake", &["/boot", "/svc/net"][..]),
        ("ncpeer", &["/boot", "/svc/net"][..]),
        // The `https` server (phase 12 part B, Task 6), which has its certificates in itself.
        ("tlsfake", &["/boot", "/svc/net"][..]),
        // The language model that `llmd` asks (assistant design §4.1). Not `/svc/llm`: it is
        // the other end.
        ("llmfake", &["/boot", "/svc/net"][..]),
    ] {
        let n = login.nodes.iter().find(|n| n.name == name).unwrap();
        assert!(n.grants.is_empty(), "{name}");
        assert_eq!(n.ns, ns, "{name}");
        assert!(n.net_listen.is_empty(), "{name}");
        assert_eq!(n.restart, Restart::Never, "{name}");
        assert_eq!(n.parent.as_deref(), Some(ROOT), "{name}");
    }
    // The guest check of `std::net` (milestone 5, Task 4): the network, names and one listen
    // grant; and a second run of it, in whose view there is no network.
    for (name, args, ns, listen) in [
        (
            "stdnet",
            &[][..],
            &["/boot", "/svc/net", "/svc/dns"][..],
            &[(Proto::Tcp, 7072)][..],
        ),
        ("stdnet-nonet", &["nonet"][..], &["/boot"][..], &[][..]),
    ] {
        let n = login.nodes.iter().find(|n| n.name == name).unwrap();
        assert!(n.grants.is_empty(), "{name}");
        assert_eq!(n.program.as_deref(), Some("/boot/bin/stdnet"), "{name}");
        assert_eq!(n.args, args, "{name}");
        assert_eq!(n.ns, ns, "{name}");
        assert_eq!(n.net_listen, listen, "{name}");
        assert_eq!(n.restart, Restart::Never, "{name}");
        assert_eq!(n.parent.as_deref(), Some(ROOT), "{name}");
    }
    // None of them reads its `STOP`, so each is killed at every stop: after 1 s, not the usual 2.
    for name in ["httpfake", "ncpeer", "tlsfake", "llmfake"] {
        let n = login.nodes.iter().find(|n| n.name == name).unwrap();
        assert_eq!(n.stop_wait_s, 1, "{name}");
    }
    let v = login.nodes.iter().find(|n| n.name == "verifytest").unwrap();
    assert!(v.grants.is_empty());
    assert_eq!(v.ns, ["/boot", "/admin/accounts/verify"]);
    let c = login.nodes.iter().find(|n| n.name == "checker").unwrap();
    assert!(c.grants.is_empty());
    assert_eq!(c.ns, ["/boot", "/tmp", "/svc/log"]);
    // Only `accountd` publishes below /admin/accounts, and no view here but `privd`'s keeps
    // its admin path (plan 7d Task 5: the one-change connections it hands out).
    for config in [&normal, &login] {
        for node in &config.nodes {
            let admin = "/admin/accounts/admin";
            if node.name == "privd" {
                continue;
            }
            if let Some(k) = node.view_keeps().into_iter().find(|k| inside(admin, k)) {
                panic!("{}'s view keeps {k}, which holds {admin}", node.name);
            }
        }
    }
    let test = load(include_str!("../../../user/testconf/services.conf")).unwrap();
    for config in [&normal, &test, &login] {
        let publishers: Vec<&str> = config
            .nodes
            .iter()
            .filter(|n| n.publish.iter().any(|(_, p)| inside(p, "/admin/accounts")))
            .map(|n| n.name.as_str())
            .collect();
        assert!(publishers.is_empty() || publishers == ["accountd"]);
    }
}

/// `ramfsd` (plan 7d Task 3): the same in the normal and the login configs; its cap is the one
/// `sumi_ramfs` divides into each user's quarter (invariant F2); its view keeps `/boot` alone:
/// no clock (the files' times are the kernel's, phase 12 part A), and no `/svc/accounts`
/// (nothing it does waits on `accountd`). Since phase 10 stage 3 (Task 10) it publishes `/tmp` alone, and only it
/// does: the homes and their node `/admin/homes` are `kurafsd`'s. Its one grant is the code
/// authority (phase 7.8 Task 5): a program in `/tmp` runs from its snapshot.
#[test]
fn ramfsd_is_configured() {
    let normal = shipped_normal();
    let login = shipped_login();
    for config in [&normal, &login] {
        let r = config.nodes.iter().find(|n| n.name == "ramfsd").unwrap();
        assert_eq!(r.parent.as_deref(), Some(ROOT));
        assert_eq!(r.program.as_deref(), Some("/sys/services/ramfsd"));
        assert_eq!(r.restart, Restart::Always);
        // The code authority alone (phase 7.8 Task 5): snapshots of files with the bit.
        assert_eq!(r.grants, [Grant::CodeAuthority]);
        assert_eq!(r.ns, ["/boot"]);
        assert_eq!(r.publish, [("tmp".to_string(), "/tmp".to_string())]);
        // Ruling T6-NC1: the cap it is given (`frames N`) is its `frames`, and the normal
        // configuration's is the whole of `CAP_FRAMES`.
        let cap = sumi_ramfs::cap_from_args(r.args.iter().map(String::as_str)).unwrap();
        assert_eq!(r.limits.frames, Some(Amount::Exact(cap)));
        if std::ptr::eq(config, &normal) {
            assert_eq!(cap, sumi_ramfs::CAP_FRAMES);
            assert!(r.args.is_empty());
        }
        assert_eq!(r.limits.max_priority, Some(16));
        // Sized by `sumi_ramfs`'s `the_cap_holds_the_worst_case` (ruling T3-I2).
        assert_eq!(
            r.limits.reserve_frames,
            Some(Amount::Exact(sumi_ramfs::RESERVE_FRAMES))
        );
        assert_eq!(r.limits.reserve_kernel_bytes, Some(Amount::Exact(2 << 20)));
        let at = |name: &str| config.nodes.iter().position(|n| n.name == name).unwrap();
        assert!(at("devd") < at("ramfsd"));
        let publishers: Vec<&str> = config
            .nodes
            .iter()
            .filter(|n| n.publish.iter().any(|(_, p)| inside(p, "/tmp")))
            .map(|n| n.name.as_str())
            .collect();
        assert_eq!(publishers, ["ramfsd"]);
    }
}

/// Ruling T6-NC1 for every `ramfsd` node of every configuration in user/conf and
/// user/testconf (the rescue stage's too, KuraFS 6J-6): the cap it is given (`frames N`, or the
/// whole of `CAP_FRAMES` with no arguments) is its `frames`, so a full `/tmp` meets the cap it
/// serves before its job's limit.
#[test]
fn every_ramfsd_runs_with_its_frames() {
    // Every other `.conf` must parse: a new service file that does not is a failure here.
    const NOT_SERVICE_CONFS: &[&str] = &["console.conf", "policy.conf"];
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../user");
    let mut seen = Vec::new();
    for dir in ["conf", "testconf"] {
        let mut files: Vec<_> = std::fs::read_dir(root.join(dir))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "conf"))
            .collect();
        files.sort();
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            let name = file.file_name().unwrap().to_str().unwrap();
            // The configurations that are not service or driver files (other grammars).
            if NOT_SERVICE_CONFS.contains(&name) {
                assert!(parse(&text).is_err() || !text.contains("ramfsd"), "{name}");
                continue;
            }
            let config = parse(&text).unwrap_or_else(|e| panic!("{}: {e:?}", file.display()));
            for n in &config.nodes {
                if !n.program.as_deref().is_some_and(|p| p.ends_with("/ramfsd")) {
                    continue;
                }
                let at = format!("{} [{}]", file.display(), n.name);
                let cap = sumi_ramfs::cap_from_args(n.args.iter().map(String::as_str))
                    .unwrap_or_else(|e| panic!("{at}: {e}"));
                assert_eq!(n.limits.frames, Some(Amount::Exact(cap)), "{at}");
                seen.push(at);
            }
        }
    }
    // services-system.conf, rescue.conf, desktop-system.conf, login-system.conf.
    assert!(seen.len() >= 4, "{seen:?}");
    assert!(seen.iter().any(|s| s.contains("rescue.conf")), "{seen:?}");
}

/// `kurafsd` (phase 10 stage 3, Task 10), the same in the normal and the login configs: the
/// homes (one Kura volume each), `/etc` and `/var` from the Kura pool on `/dev/blk0` (or in
/// RAM without one), and the homes node `/admin/homes`, whose path and protocol stayed as
/// `ramfsd` had them (`privd`'s view and code unchanged). It holds the code authority (a
/// program copied into `~` runs from its snapshot), restarts always, keeps its reserve across
/// restarts, and starts after `devd` (`/dev/blk0`), before `accountd` and `ramfsd` (decision
/// C3). Only it publishes `/home`, `/etc` and `/var`, and `ramfsd` exactly `/tmp`. Since Task
/// 11 it publishes the storage node, `storage:/admin/kurafs-storage`; since stage 4 (Task 5)
/// the volumes `usr` and `applications` at `/usr` and `/applications`, and (Task 7) the sealed
/// volume `sys` at `/sys` and its directory `bin` at `/bin`: the `publish` line's final form.
#[test]
fn kurafsd_is_configured() {
    let normal = shipped_normal();
    let login = shipped_login();
    for config in [&normal, &login] {
        let k = config.nodes.iter().find(|n| n.name == "kurafsd").unwrap();
        assert_eq!(k.parent.as_deref(), Some(ROOT));
        assert_eq!(k.program.as_deref(), Some("/boot/bin/kurafsd"));
        assert!(k.args.is_empty());
        assert_eq!(k.restart, Restart::Always);
        assert!(k.keep_reserve);
        assert_eq!(k.grants, [Grant::CodeAuthority]);
        // The raw disk, which only its view keeps (R85).
        assert_eq!(k.ns, ["/boot", "/dev/blk0"]);
        assert_eq!(
            k.publish,
            [
                ("sys".to_string(), "/sys".to_string()),
                ("bin".to_string(), "/bin".to_string()),
                ("usr".to_string(), "/usr".to_string()),
                ("applications".to_string(), "/applications".to_string()),
                ("home".to_string(), "/home".to_string()),
                ("etc".to_string(), "/etc".to_string()),
                ("var".to_string(), "/var".to_string()),
                ("admin".to_string(), "/admin/homes".to_string()),
                ("control".to_string(), "/admin/kurafs".to_string()),
                ("storage".to_string(), STORAGE_NODE.to_string())
            ]
        );
        assert_eq!(k.limits.frames, Some(Amount::Exact(32768)));
        assert_eq!(k.limits.max_priority, Some(16));
        assert_eq!(k.limits.reserve_frames, Some(Amount::Exact(2048)));
        assert_eq!(k.limits.reserve_kernel_bytes, Some(Amount::Exact(2 << 20)));
        let at = |name: &str| config.nodes.iter().position(|n| n.name == name).unwrap();
        assert!(at("devd") < at("kurafsd"));
        assert!(at("kurafsd") < at("accountd") && at("accountd") < at("ramfsd"));
        // `netd` keeps Kura's /etc, and `privd`'s view must find /admin/net bound.
        assert!(at("kurafsd") < at("netd") && at("accountd") < at("netd"));
        assert!(at("netd") < at("privd"));
        // `dnsd` keeps `/svc/net`, so it starts once `netd` has published it.
        assert!(at("netd") < at("dnsd") && at("dnsd") < at("privd"));
        let r = config.nodes.iter().find(|n| n.name == "ramfsd").unwrap();
        assert_eq!(r.publish, [("tmp".to_string(), "/tmp".to_string())]);
        for path in [
            "/sys",
            "/bin",
            "/usr",
            "/applications",
            "/home",
            "/etc",
            "/var",
        ] {
            let publishers: Vec<&str> = config
                .nodes
                .iter()
                .filter(|n| n.publish.iter().any(|(_, p)| inside(p, path)))
                .map(|n| n.name.as_str())
                .collect();
            assert_eq!(publishers, ["kurafsd"], "{path}");
        }
    }
}

/// The root job's frames on QEMU's 1 GiB machine (the boot logs `root job: 56 MiB kernel heap,
/// N frames`). The reserves of every configuration are checked against half of this number,
/// though the desktops' boots can have fewer frames (235 466 in the graphical one on x86), and
/// the caps of the configurations without a desktop against all of it.
///
/// N shrinks as the ramdisk and the system image grow. Measured: 237 029 in the normal boot on
/// x86, the least of the boots without a desktop or Doom; 238 187 in the login boot there and
/// 238 559 on aarch64. The number is a round thousand that leaves about a thousand frames under
/// the least, for the images to grow.
///
/// The normal boot and the login boot fail if they have fewer (`ROOT_FRAMES_FLOOR` in
/// xtask/src/main.rs, kept equal: xtask's test `the_root_frames_floor_is_the_configs_number`
/// reads the line below). Then find out what took the memory. If an image grew and has to, lower
/// both numbers in the same way and run the tests of sumi-config and xtask: they say whether the
/// reserves and the caps still fit. If no image grew, the kernel holds more: do not lower them.
///
/// The Doom boot (the login image with Doom and a WAD added, never shared) has a floor of its
/// own: this number is not a bound for that boot.
const ROOT_FRAMES: u64 = 236_000;
const DESKTOP_SYSTEM: &str = include_str!("../../../user/testconf/desktop-system.conf");
const DESKTOP_TEST_SYSTEM: &str = concat!(
    include_str!("../../../user/testconf/desktop-system.conf"),
    "\n",
    include_str!("../../../user/testconf/desktop-clients.conf")
);
const TERMINAL_CONFIG: &str = concat!(
    include_str!("../../../user/testconf/desktop.conf"),
    "\n",
    include_str!("../../../user/testconf/desktop-terminal.conf")
);
const DESKTOP_CONFIG: &str = concat!(
    include_str!("../../../user/testconf/desktop.conf"),
    "\n",
    include_str!("../../../user/testconf/desktop-window.conf")
);
const GRAPHICAL_LOGIN_CONFIG: &str = concat!(
    include_str!("../../../user/testconf/desktop.conf"),
    "\n",
    include_str!("../../../user/testconf/desktop-login.conf")
);
#[test]
fn desktop_modes_belong_to_the_supervised_window_service() {
    for (name, mode) in [
        ("off", Desktop::Off),
        ("first-f6", Desktop::FirstF6),
        ("boot", Desktop::Boot),
    ] {
        let c = load(&TERMINAL_CONFIG.replace("first-f6", name)).unwrap();
        assert_eq!(c.nodes.iter().find(|n| n.name == "windowd").unwrap().desktop, Some(mode));
    }
    for bad in [
        TERMINAL_CONFIG.replace("first-f6", "yes"),
        TERMINAL_CONFIG.replace("first-f6", "boot\ndesktop = off"),
        TERMINAL_CONFIG.replace("[service windowd]", "[service renamed]"),
        TERMINAL_CONFIG.replace("[service dispd]", "[service different]"),
        TERMINAL_CONFIG.replace("bin/windowd", "bin/other"),
    ] {
        assert!(load(&bad).is_err());
    }
}

#[test]
fn desktop_is_optional_and_only_windowd_keeps_registration() {
    let drivers = load_drivers(include_str!("../../../user/conf/drivers.conf")).unwrap();
    let path = "/admin/display/desktop";
    for (text, live) in [
        (DESKTOP_CONFIG, true),
        (TERMINAL_CONFIG, true),
        (include_str!("../../../user/testconf/desktop.conf"), false),
        (include_str!("../../../user/conf/services.conf"), false),
    ] {
        let config = whole(text);
        reserves_fit(&config, &drivers).unwrap();
        let mut holders = 0;
        assert_eq!(config.nodes.iter().any(|n| n.name == "windowtest"), live && text != TERMINAL_CONFIG);
        for node in &config.nodes {
            if node.name == "windowtest" {
                assert_eq!(node.ns, ["/boot", "/test/window-control", "/test/window", "/test/review"]);
                // Shared launcher ceiling across both application jobs and the controller.
                assert_eq!(exact(node.limits.frames), 7424);
                assert_eq!(exact(node.limits.kernel_bytes), 20 << 20);
            } else if node.name == "appd" && text == TERMINAL_CONFIG {
                // The system image supplies TCC's headers and runtime.
                assert_eq!(node.ns, [
                    "/boot", "/bin", "/sys", "/tmp", "/admin/window/admission",
                    "/admin/display/consent",
                ]);
                // 8164 for two terminals, one over the whole screen, and room to grow: the sum is in
                // desktop-terminal.conf.
                assert_eq!(exact(node.limits.frames), 8164 + 340);
                assert_eq!(exact(node.limits.kernel_bytes), 28 << 20);
            } else if node.name == "appd" {
                assert!(live);
                // `/sys` has the system's table of file types.
                assert_eq!(node.ns, [
                    "/boot", "/bin", "/sys", "/tmp", "/admin/window/admission",
                    "/admin/display/consent",
                ]);
                // Room for the tray's start beside Meter and the panel (K2). The rule is in
                // desktop-clients.conf, and xtask checks it with the sizes in the image.
                assert_eq!(exact(node.limits.frames), 3584);
                assert_eq!(exact(node.limits.kernel_bytes), 11 << 20);
            } else {
                for keep in &node.ns {
                    assert!(!matches!(
                        keep.as_str(),
                        "/test" | "/test/window" | "/test/window-control" | "/test/review"
                    ));
                }
            }
            if node.name != "appd" {
                assert!(node.ns.iter().all(|p| !matches!(
                    p.as_str(), "/" | "/admin" | "/admin/window" | "/admin/window/admission"
                    | "/admin/display" | "/admin/display/consent"
                )));
            }
            if node.name == "windowd" {
                assert!(live);
                assert_eq!(node.ns, [path]);
                assert_eq!(node.parent.as_deref(), Some("init"));
                assert!(node.grants.is_empty());
                // Include two seat images, both retained families, copy credits and the sheet.
                assert_eq!(exact(node.limits.frames), 15_844);
                assert_eq!(exact(node.limits.kernel_bytes), 49 << 20);
                holders += 1;
            } else {
                for keep in &node.ns {
                    assert!(
                        keep != path && !path.starts_with(&format!("{keep}/")) && keep != "/",
                        "{} keeps {keep}",
                        node.name
                    );
                }
            }
        }
        assert_eq!(holders, usize::from(live));
    }
}
/// The root job's kernel heap: the kernel's 64 MiB less its reserve of 8, whatever the machine.
const ROOT_KERNEL_BYTES: u64 = 56 << 20;

/// The most of the root's pools the reserves may take together (final review I1): the rest is
/// what every job shares above its reserve (sessions, files, the display side; their caps
/// overcommit it by design, a follow-up). Phase 7d's reserves: 31 610 frames and 28 MiB of
/// kernel heap in the normal configuration, the largest; 39 010 frames with Fude's session
/// starts in `logind`'s (plan 7e ruling L29).
const RESERVES_MAX_FRAMES: u64 = ROOT_FRAMES / 2;
const RESERVES_MAX_KERNEL_BYTES: u64 = ROOT_KERNEL_BYTES / 4 * 3;

/// An amount when it is exact; a share is known only once the job is made.
fn exact(amount: Option<Amount>) -> u64 {
    match amount {
        Some(Amount::Exact(n)) => n,
        _ => 0,
    }
}

/// What a node's job claims at its parent at the least, `(frames, kernel bytes)`: the larger
/// of its own exact reserve and its leaf's reserve plus its children's floors (hardening spec
/// §4.2: a job claims the larger of its claim and its reserve at its parent).
fn floor(node: &Node, children: &[&Node], config: &Config, drivers: &Config) -> (u64, u64) {
    let (frames, bytes) = inner_floor(node, children, config, drivers);
    (
        frames.max(exact(node.limits.reserve_frames)),
        bytes.max(exact(node.limits.reserve_kernel_bytes)),
    )
}

/// What a node's own job claims inside itself at the least: its leaf's reserve and its
/// children's floors.
fn inner_floor(node: &Node, children: &[&Node], config: &Config, drivers: &Config) -> (u64, u64) {
    let (mut frames, mut bytes) = if node.runs_in_leaf() {
        (SELF_RESERVE_FRAMES, SELF_RESERVE_KERNEL_BYTES)
    } else {
        (0, 0)
    };
    for child in children {
        let grandchildren = children_of(child, config, drivers);
        let (f, b) = floor(child, &grandchildren, config, drivers);
        frames += f;
        bytes += b;
    }
    (frames, bytes)
}

/// A node's children: its config children, and for `devd` the drivers.
fn children_of<'a>(node: &Node, config: &'a Config, drivers: &'a Config) -> Vec<&'a Node> {
    if node.kind == Kind::Driver {
        return Vec::new();
    }
    let name = Some(node.name.as_str());
    let mut children: Vec<&Node> = config
        .nodes
        .iter()
        .filter(|n| n.parent.as_deref() == name)
        .collect();
    if node.name == "devd" {
        children.extend(&drivers.nodes);
    }
    children
}

/// The reserves fit (hardening spec §4.3; replaces the caps that had to sum below the root's
/// pools). At the root, on QEMU's 1 GiB machine: `nsd`'s reserve (`nsd_reserve()`, from its
/// budgets), `init`'s, every node's exact reserve, every supervisor's and `grants = job`
/// node's own leaf, and every driver's reserve, all summed (no nesting assumed), fit the
/// pools with a margin: at most half the frames and 3/4 of the kernel heap (final review I1). And for every node with an exact cap, its own leaf's reserve and its children's
/// floors fit that cap, else making the last child's job would be refused.
fn reserves_fit(config: &Config, drivers: &Config) -> Result<(), String> {
    let (nsd_frames, nsd_bytes) = sumi_ns::nsd_reserve();
    let (mut frames, mut bytes) = (
        nsd_frames + INIT_RESERVE_FRAMES,
        nsd_bytes + INIT_RESERVE_KERNEL_BYTES,
    );
    for node in config.nodes.iter().chain(&drivers.nodes) {
        frames += exact(node.limits.reserve_frames);
        bytes += exact(node.limits.reserve_kernel_bytes);
        if node.runs_in_leaf() {
            frames += SELF_RESERVE_FRAMES;
            bytes += SELF_RESERVE_KERNEL_BYTES;
        }
    }
    if frames > RESERVES_MAX_FRAMES {
        return Err(format!(
            "the reserves sum to {frames} frames, past half the root's {ROOT_FRAMES}"
        ));
    }
    if bytes > RESERVES_MAX_KERNEL_BYTES {
        return Err(format!(
            "the reserves sum to {bytes} kernel bytes, past 3/4 of the root's {ROOT_KERNEL_BYTES}"
        ));
    }
    for node in config.nodes.iter().chain(&drivers.nodes) {
        let children = children_of(node, config, drivers);
        let (f, b) = inner_floor(node, &children, config, drivers);
        if let Some(Amount::Exact(cap)) = node.limits.frames
            && f > cap
        {
            return Err(format!(
                "{}: {f} frames reserved inside a cap of {cap}",
                node.name
            ));
        }
        if let Some(Amount::Exact(cap)) = node.limits.kernel_bytes
            && b > cap
        {
            return Err(format!(
                "{}: {b} kernel bytes reserved inside a cap of {cap}",
                node.name
            ));
        }
    }
    Ok(())
}

/// The reserves of the test boots fit too, each with the drivers of the machines it runs on,
/// with and without the virtio GPU's: the Kura boot and the desktop (alone, with its terminal
/// and with its test clients) on both architectures, and the ARM boot test on ARM.
#[test]
fn test_boot_reserves_fit() {
    let every = every_drivers_conf();
    let arm: Vec<Config> = every_drivers_conf()
        .into_iter()
        .filter(|drivers| drivers.nodes.iter().any(|n| n.name == "keyboard"))
        .collect();
    assert_eq!((every.len(), arm.len()), (4, 2));
    for (name, text, machines) in [
        (
            "kura.conf",
            include_str!("../../../user/testconf/kura.conf"),
            &every,
        ),
        (
            "desktop.conf",
            include_str!("../../../user/testconf/desktop.conf"),
            &every,
        ),
        ("the terminal's desktop", TERMINAL_CONFIG, &every),
        ("the test clients' desktop", DESKTOP_CONFIG, &every),
        (
            "arm-boot-services.conf",
            include_str!("../../../user/testconf/arm-boot-services.conf"),
            &arm,
        ),
    ] {
        let config = whole(text);
        assert!(config.nodes.iter().any(|n| n.name == "devd"), "{name}");
        for drivers in machines {
            let fits = reserves_fit(&config, drivers);
            assert_eq!(fits, Ok(()), "{name}");
        }
    }
}

/// `reserves_fit` catches what it is for: a reserve sum past the pools, and a cap that cannot
/// hold its children's reserves.
#[test]
fn reserves_fit_catches_what_does_not() {
    let drivers = load_drivers(DRIVERS).unwrap();
    let fits = |text: &str| reserves_fit(&load(text).unwrap(), &drivers).is_ok();
    assert!(fits(
        "[supervisor s]\nparent = init\nlimits = frames:1024 kernel_bytes:2M\n"
    ));
    // The leaf alone does not fit the cap.
    assert!(!fits(
        "[supervisor s]\nparent = init\nlimits = frames:511\n"
    ));
    assert!(!fits(
        "[supervisor s]\nparent = init\nlimits = kernel_bytes:1023K\n"
    ));
    // A child's reserve and the leaf do not fit.
    assert!(!fits(
        "[supervisor s]\nparent = init\nlimits = frames:1024\n\n\
         [service a]\nparent = s\nprogram = /boot/bin/a\nlimits = reserve_frames:513\n"
    ));
    // A child supervisor's leaf counts at its parent.
    assert!(!fits(
        "[supervisor s]\nparent = init\nlimits = frames:1023\n\n\
         [supervisor t]\nparent = s\n"
    ));
    // Past the pools.
    assert!(!fits(
        "[service a]\nparent = init\nprogram = /boot/bin/a\nlimits = reserve_frames:240000\n"
    ));
    // Within the pools, but past the margin (final review I1).
    assert!(fits(
        "[service a]\nparent = init\nprogram = /boot/bin/a\nlimits = reserve_frames:30000\n"
    ));
    assert!(!fits(
        "[service a]\nparent = init\nprogram = /boot/bin/a\nlimits = reserve_frames:130000\n"
    ));
    assert!(!fits(
        "[service a]\nparent = init\nprogram = /boot/bin/a\nlimits = reserve_kernel_bytes:40M\n"
    ));
}

/// The shipped drivers.conf loads and gives the PS/2 driver as Task 12 needs it, the virtio
/// disk's driver as Task 13 does, and the network card's (phase 11).
#[test]
fn shipped_drivers_conf_loads() {
    let drivers = load_drivers(include_str!("../../../user/conf/drivers.conf")).unwrap();
    let names: Vec<&str> = drivers.nodes.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["i8042", "rtc", "virtio-blk", "virtio-blk1", "virtio-net"]);
    let blk = &drivers.nodes[2];
    // KuraFS 6K-1: at the function xtask attaches the system disk to.
    assert_eq!(
        blk.matches,
        Some(Match::PciAt {
            vendor: 0x1af4,
            device: 0x1042,
            bdf: 3 << 3,
        })
    );
    assert!(
        blk.args.is_empty(),
        "the system disk's clients never end on a change"
    );
    assert_eq!(blk.program.as_deref(), Some("/boot/bin/virtio-blk"));
    assert_eq!(blk.publish, [("blk".to_string(), "/dev/blk0".to_string())]);
    assert_eq!(blk.limits.max_priority, Some(20));
    assert_eq!(blk.limits.frames, Some(Amount::Exact(1024)));
    assert_eq!(blk.limits.reserve_frames, Some(Amount::Exact(512)));
    assert_eq!(
        blk.limits.reserve_kernel_bytes,
        Some(Amount::Exact(1 << 20))
    );
    assert_eq!(blk.restart, Restart::Always);
    assert!(blk.view_keeps().is_empty());
    // The network card (phase 11 networking spec §5.1).
    let net = &drivers.nodes[4];
    assert_eq!(
        net.matches,
        Some(Match::Pci {
            vendor: 0x1af4,
            device: 0x1041
        })
    );
    assert_eq!(net.program.as_deref(), Some("/boot/bin/virtio-net"));
    assert_eq!(net.publish, [("net".to_string(), "/dev/net0".to_string())]);
    assert_eq!(net.limits.reserve_frames, Some(Amount::Exact(256)));
    assert_eq!(net.limits.reserve_kernel_bytes, Some(Amount::Exact(256 << 10)));
    assert_eq!(net.stop_wait_s, 1);
    assert_eq!(net.restart, Restart::Always);
    assert!(net.view_keeps().is_empty());
    let i8042 = &drivers.nodes[0];
    assert_eq!(i8042.matches, Some(Match::Isa("i8042".to_string())));
    assert_eq!(i8042.program.as_deref(), Some("/boot/bin/i8042"));
    assert_eq!(
        i8042.publish,
        [
            ("kbd".to_string(), "/dev/kbd0".to_string()),
            ("mouse".to_string(), "/dev/mouse0".to_string())
        ]
    );
    assert_eq!(i8042.limits.max_priority, Some(24), "ruling F42");
    assert_eq!(i8042.limits.reserve_frames, Some(Amount::Exact(64)));
    assert_eq!(
        i8042.limits.reserve_kernel_bytes,
        Some(Amount::Exact(256 << 10))
    );
    assert_eq!(i8042.restart, Restart::Always);
    // A driver gets an empty namespace.
    assert!(i8042.view_keeps().is_empty());
    // The clock driver (plan 7c Task 1): the CMOS ports, no interrupt, one node.
    let rtc = &drivers.nodes[1];
    assert_eq!(rtc.matches, Some(Match::Isa("rtc".to_string())));
    assert_eq!(rtc.program.as_deref(), Some("/boot/bin/rtc"));
    assert_eq!(rtc.publish, [("rtc".to_string(), "/dev/rtc0".to_string())]);
    assert_eq!(rtc.limits.max_priority, Some(20));
    assert_eq!(rtc.limits.reserve_frames, Some(Amount::Exact(32)));
    assert_eq!(
        rtc.limits.reserve_kernel_bytes,
        Some(Amount::Exact(128 << 10))
    );
    assert_eq!(rtc.restart, Restart::Always);
    assert!(rtc.view_keeps().is_empty());
}

/// A service's `publish` may hold node pairs beside at most one bare path (hardening spec §5:
/// the device manager's control node).
#[test]
fn service_publish_takes_node_pairs() {
    let text = "[service devd]\nparent = init\nprogram = /boot/bin/devd\n\
                publish = /svc/devices admin:/admin/devices\n";
    let config = load(text).unwrap();
    assert_eq!(
        config.nodes[0].publish,
        [
            (String::new(), "/svc/devices".to_string()),
            ("admin".to_string(), "/admin/devices".to_string())
        ]
    );
    // Node pairs alone, and the bare path anywhere in the list.
    let text = "[service a]\nparent = init\nprogram = /boot/bin/a\npublish = n:/svc/n m:/svc/m\n";
    assert_eq!(
        load(text).unwrap().nodes[0].publish,
        [
            ("n".to_string(), "/svc/n".to_string()),
            ("m".to_string(), "/svc/m".to_string())
        ]
    );
    let text = "[service a]\nparent = init\nprogram = /boot/bin/a\npublish = n:/svc/n /svc/a\n";
    assert_eq!(
        load(text).unwrap().nodes[0].publish,
        [
            ("n".to_string(), "/svc/n".to_string()),
            (String::new(), "/svc/a".to_string())
        ]
    );
    // Two bare paths are refused.
    let text = "[service a]\nparent = init\nprogram = /boot/bin/a\npublish = /svc/a /svc/b\n";
    fails(load(text), 4, "one bare path");
    let text =
        "[service a]\nparent = init\nprogram = /boot/bin/a\npublish = /svc/a n:/svc/n /svc/b\n";
    fails(load(text), 4, "one bare path");
    // A bad pair or path, and an empty list.
    for value in [":/svc/n", "n:svc/n", "a/b:/svc/n", "n:", "svc/a", ""] {
        let text =
            format!("[service a]\nparent = init\nprogram = /boot/bin/a\npublish = {value}\n");
        assert!(load(&text).is_err(), "{value:?} loaded");
    }
    // A supervisor still publishes one path.
    fails(
        load("[supervisor s]\nparent = init\npublish = /svc/s n:/svc/n\n"),
        3,
        "publish takes one path",
    );
    // Each path lies below the parent's bind scope, and none overlaps another.
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\npublish = /svc/a n:/dev/n\n";
    fails(
        load(&under_supervisor("bind = /svc", child)),
        8,
        "bind scope",
    );
    let text = "[service a]\nparent = init\nprogram = /boot/bin/a\npublish = /svc/a n:/svc/a/n\n";
    fails(load(text), 4, "overlap");
}

/// The control connection (`/admin/devices`, hardening spec §5) is in no view of the normal
/// and login configurations but `privd`'s (plan 7d Task 5: it hands out one-restart grants):
/// no other node keeps `/`, `/admin` or the path itself, and only `devd` publishes it.
#[test]
fn admin_devices_only_in_privds_view() {
    const ADMIN: &str = "/admin/devices";
    let normal = shipped_normal();
    let login = shipped_login();
    for config in [&normal, &login] {
        let holders: Vec<&str> = config
            .nodes
            .iter()
            .filter(|n| n.view_keeps().into_iter().any(|k| inside(ADMIN, k)))
            .map(|n| n.name.as_str())
            .collect();
        assert_eq!(holders, ["privd"]);
    }
    let publishers: Vec<&str> = normal
        .nodes
        .iter()
        .filter(|n| n.publish.iter().any(|(_, p)| inside(p, ADMIN)))
        .map(|n| n.name.as_str())
        .collect();
    assert_eq!(publishers, ["devd"]);
    // The test configuration gives it to `tests`, `selftest` and `selftest`'s second app
    // (plan 7d Task 1, ruling K3) only.
    let test = load(include_str!("../../../user/testconf/services.conf")).unwrap();
    let holders: Vec<&str> = test
        .nodes
        .iter()
        .filter(|n| n.view_keeps().into_iter().any(|k| inside(ADMIN, k)))
        .map(|n| n.name.as_str())
        .collect();
    // `netraw` (phase 11): the network card driver's guest check restarts the driver.
    assert_eq!(holders, ["tests", "adminprobe", "selftest", "netraw"]);
}

/// The homes node (phase 7.6 spec §5.2, invariant F1; `kurafsd`'s since phase 10 stage 3, Task
/// 10, at the same path): in the shipped and the login configurations, `privd`'s view keeps
/// `/admin/homes` and no other view keeps it (nor `/admin` or `/`), and only `kurafsd`
/// publishes it; no other configuration publishes or keeps it.
#[test]
fn admin_homes_only_in_privds_view() {
    const HOMES: &str = "/admin/homes";
    let normal = shipped_normal();
    let login = shipped_login();
    for config in [&normal, &login] {
        let holders: Vec<&str> = config
            .nodes
            .iter()
            .filter(|n| n.view_keeps().into_iter().any(|k| inside(HOMES, k)))
            .map(|n| n.name.as_str())
            .collect();
        assert_eq!(holders, ["privd"]);
        let p = config.nodes.iter().find(|n| n.name == "privd").unwrap();
        assert!(p.ns.iter().any(|k| k == HOMES));
        let publishers: Vec<(&str, &str)> = config
            .nodes
            .iter()
            .flat_map(|n| {
                n.publish
                    .iter()
                    .filter(|(_, path)| inside(path, HOMES))
                    .map(|(node, _)| (n.name.as_str(), node.as_str()))
            })
            .collect();
        assert_eq!(publishers, [("kurafsd", "admin")]);
        // `kurafsd` comes before `privd`, whose view keeps its node.
        let at = |name: &str| config.nodes.iter().position(|n| n.name == name).unwrap();
        assert!(at("kurafsd") < at("privd"));
    }
    for text in [
        include_str!("../../../user/testconf/services.conf"),
        include_str!("../../../user/testconf/consoles.conf"),
    ] {
        let config = load(text).unwrap();
        for node in &config.nodes {
            assert!(
                !node.publish.iter().any(|(_, p)| inside(p, HOMES)),
                "{}",
                node.name
            );
            assert!(
                !node.view_keeps().into_iter().any(|k| inside(HOMES, k)),
                "{}",
                node.name
            );
        }
    }
}

/// The login service (plan 7d Task 4) as the plan gives it, the same in the normal and the
/// login boots: its grants, its view (ruling K15: `/svc` whole), its two paths, and its caps
/// (ruling K18), which its sessions share.
#[test]
fn logind_is_configured() {
    let normal = shipped_normal();
    let login = shipped_login();
    for config in [&normal, &login] {
        let l = config.nodes.iter().find(|n| n.name == "logind").unwrap();
        assert_eq!(l.parent.as_deref(), Some(ROOT));
        assert_eq!(l.program.as_deref(), Some("/sys/services/logind"));
        assert_eq!(l.restart, Restart::Always);
        assert_eq!(l.grants, [Grant::Job, Grant::App, Grant::IdentityAuthority]);
        assert_eq!(
            l.ns,
            [
                "/boot",
                "/sys",
                "/bin",
                "/usr",
                "/applications",
                "/svc",
                "/tmp",
                "/home",
                "/etc",
                "/var",
                "/admin/accounts/verify",
                SETUP_NODE,
                "/admin/display/marks"
            ]
        );
        assert_eq!(
            l.publish,
            [
                (String::new(), "/admin/login".to_string()),
                ("sessions".to_string(), "/admin/sessions".to_string())
            ]
        );
        assert_eq!(l.limits.kernel_bytes, Some(Amount::Exact(24 << 20)));
        assert_eq!(l.limits.frames, Some(Amount::Exact(65536)));
        // Above its sessions' 16 (ruling K18), at the consoles' 20.
        assert_eq!(l.limits.max_priority, Some(20));
        // After the paths its view keeps, before the views that keep its own (ruling K16).
        let at = |name: &str| config.nodes.iter().position(|n| n.name == name).unwrap();
        assert!(at("accountd") < at("logind") && at("ramfsd") < at("logind"));
        assert!(at("logind") < at("consoles"));
    }
}

/// The privilege service (plan 7d Task 5), the same in the normal and the login boots: the
/// identity authority (A3) and the process list (phase 7.6 Task 4c, spec §5.4), a view of `/boot`, the paths it decides with, and since phase 7.6
/// Task 1 what a session's view keeps (`/svc` whole, `/tmp`, `/home`: it derives
/// each root program's view from its own; it still hands out nothing it opened, carried note
/// O1), `/svc/privilege`, and its place after `logind` (whose `/admin/sessions` it keeps) and
/// before the consoles (ruling K16). The prompt connection is in its view only, in
/// every configuration, and only `dispd` publishes it.
#[test]
fn privd_is_configured() {
    const PROMPT: &str = "/admin/display/prompt";
    let normal = shipped_normal();
    let login = shipped_login();
    for config in [&normal, &login] {
        let p = config.nodes.iter().find(|n| n.name == "privd").unwrap();
        assert_eq!(p.parent.as_deref(), Some(ROOT));
        assert_eq!(p.program.as_deref(), Some("/sys/services/privd"));
        assert_eq!(p.restart, Restart::Always);
        assert_eq!(p.grants, [Grant::IdentityAuthority, Grant::ProcessList]);
        assert_eq!(
            p.ns,
            [
                "/boot",
                "/sys",
                "/bin",
                "/usr",
                "/applications",
                "/svc",
                "/tmp",
                "/home",
                "/etc",
                "/var",
                "/admin/devices",
                "/admin/net",
                "/admin/accounts/verify",
                "/admin/accounts/admin",
                "/admin/homes",
                "/admin/kurafs",
                "/admin/sessions",
                PROMPT,
                POWER_NODE
            ]
        );
        assert_eq!(p.publish, [(String::new(), "/svc/privilege".to_string())]);
        let at = |name: &str| config.nodes.iter().position(|n| n.name == name).unwrap();
        assert!(at("logind") < at("privd") && at("privd") < at("consoles"));
        assert!(at("dispd") < at("privd") && at("devd") < at("privd"));
        let d = config.nodes.iter().find(|n| n.name == "dispd").unwrap();
        assert!(
            d.publish
                .contains(&("prompt".to_string(), PROMPT.to_string()))
        );
    }
    for text in [
        include_str!("../../../user/conf/services.conf"),
        include_str!("../../../user/testconf/services.conf"),
        include_str!("../../../user/testconf/consoles.conf"),
        include_str!("../../../user/testconf/login.conf"),
    ] {
        let config = whole(text);
        for node in &config.nodes {
            if node.name == "privd" {
                continue;
            }
            if let Some(k) = node.view_keeps().into_iter().find(|k| inside(PROMPT, k)) {
                panic!("{}'s view keeps {k}, which holds {PROMPT}", node.name);
            }
            if node.name != "dispd" {
                assert!(!node.publish.iter().any(|(_, p)| inside(p, PROMPT)));
            }
        }
    }
}

/// A3: only the login service and `privd` (plan 7d Task 5) hold the identity authority, in
/// every shipped and test configuration: nothing else can start a process as another user.
#[test]
fn identity_authority_only_logind_privd() {
    for (name, text) in [
        (
            "services.conf",
            include_str!("../../../user/conf/services.conf"),
        ),
        (
            "testconf/services.conf",
            include_str!("../../../user/testconf/services.conf"),
        ),
        (
            "consoles.conf",
            include_str!("../../../user/testconf/consoles.conf"),
        ),
        (
            "login.conf",
            include_str!("../../../user/testconf/login.conf"),
        ),
    ] {
        let config = whole(text);
        for node in &config.nodes {
            if node.grants.contains(&Grant::IdentityAuthority) {
                assert!(
                    ["logind", "privd"].contains(&node.name.as_str()),
                    "{name}: {} holds the identity authority",
                    node.name
                );
            }
        }
    }
}

/// D8: the marks connection is in no view of the shipped or test configurations but the login
/// service's (`logind`, plan 7d Task 4) and the consoles boot's `termtest`, its stand-in: no
/// console, no screen program, no supervisor can set a screen's mark. `privd` does not keep it
/// (plan 7d Task 5): `dispd` shows `■ admin` itself while its admin box is up.
#[test]
fn display_marks_is_in_no_view() {
    const MARKS: &str = "/admin/display/marks";
    for (name, text) in [
        (
            "services.conf",
            include_str!("../../../user/conf/services.conf"),
        ),
        (
            "testconf/services.conf",
            include_str!("../../../user/testconf/services.conf"),
        ),
        (
            "consoles.conf",
            include_str!("../../../user/testconf/consoles.conf"),
        ),
        (
            "login.conf",
            include_str!("../../../user/testconf/login.conf"),
        ),
    ] {
        let config = whole(text);
        for node in &config.nodes {
            // The consoles boot's stand-in for `logind` (plan 7c Task 5), a service of its own
            // under `init`, keeps it as `logind` will.
            if name == "consoles.conf" && node.name == "termtest" {
                continue;
            }
            // The login service (plan 7d Task 4), in the normal and the login boots.
            if node.name == "logind" && node.parent.as_deref() == Some(ROOT) {
                assert_ne!(name, "consoles.conf");
                continue;
            }
            if let Some(k) = node.view_keeps().into_iter().find(|k| inside(MARKS, k)) {
                panic!(
                    "{name}: {}'s view keeps {k}, which holds {MARKS}",
                    node.name
                );
            }
        }
    }
}

/// D8 and B11 (new-1): the screen service and the system log reach only the nodes listed
/// here, in every shipped and test configuration. A node's view holds a path when one of its
/// `ns` entries is the path, inside it or above it. `/svc/display` gives a screen and its
/// input (`dispd`'s consoles and screen programs); `/svc/log` reads the whole system log, so
/// a new reader must be added here on purpose. `logind` keeps `/svc` whole (ruling K15: a
/// session's view keeps `/svc/privilege` once it is bound), so it holds both; it attaches no
/// screen and reads no log, and its sessions' views keep neither `/svc/display` nor more of
/// `/svc` than they name. Since phase 7.6 Task 1 `privd` keeps `/svc` whole too, for the same
/// reason (it derives each root program's view with the session keep list): it attaches no
/// screen and reads no log either, and the views it derives keep what a session's does.
#[test]
fn display_and_log_reach_only_these_nodes() {
    let holders = |text: &str, path: &str| -> Vec<String> {
        let config = whole(text);
        config
            .nodes
            .iter()
            .filter(|n| {
                n.view_keeps()
                    .iter()
                    .any(|k| inside(path, k) || inside(k, path))
            })
            .map(|n| n.name.clone())
            .collect()
    };
    let normal = include_str!("../../../user/conf/services.conf");
    let test = include_str!("../../../user/testconf/services.conf");
    let consoles = include_str!("../../../user/testconf/consoles.conf");
    let screens = [
        "logscreen",
        "consoles",
        "console1",
        "console2",
        "console3",
        "console4",
        "console5",
    ];
    // (The `apps` supervisor, which kept `/svc` whole to bind it for its children, is no
    // longer shipped.)
    let mut with_logind = screens.to_vec();
    with_logind.insert(1, "logind");
    with_logind.insert(2, "privd");
    assert_eq!(holders(normal, "/svc/display"), with_logind);
    assert_eq!(holders(normal, "/svc/log"), ["logind", "privd"]);
    // The test boot: its supervisor and `selftest`, which keep `/svc` for their checks.
    assert_eq!(holders(test, "/svc/display"), ["tests", "selftest"]);
    assert_eq!(holders(test, "/svc/log"), ["tests", "selftest"]);
    // The consoles boot: the consoles and `markcheck`, a screen program that checks D8; the
    // system log only to `termtest`, the login service's stand-in (ruling H2).
    let mut with_markcheck = screens.to_vec();
    with_markcheck.push("markcheck");
    assert_eq!(holders(consoles, "/svc/display"), with_markcheck);
    assert_eq!(holders(consoles, "/svc/log"), ["termtest"]);
    // The login boot (ruling K8; plan 7d Task 4): as the normal one, and `checker`, which reads
    // the log for the sessions' records.
    let login = include_str!("../../../user/testconf/login.conf");
    assert_eq!(holders(login, "/svc/display"), with_logind);
    assert_eq!(holders(login, "/svc/log"), ["logind", "privd", "checker"]);
}

#[test]
fn overlapping_publish_paths_are_refused() {
    // Two nodes publishing one path: the second's `publish` line is named.
    let text = "[service a]\nparent = init\nprogram = /boot/bin/a\npublish = /svc/x\n\n\
                [service b]\nparent = init\nprogram = /boot/bin/b\npublish = /svc/x\n";
    fails(load(text), 9, "published by a");
    // Nested, either way round.
    let text = "[service a]\nparent = init\nprogram = /boot/bin/a\npublish = /svc/x\n\n\
                [service b]\nparent = init\nprogram = /boot/bin/b\npublish = /svc/x/y\n";
    fails(load(text), 9, "\"/svc/x\"");
    let text = "[service a]\nparent = init\nprogram = /boot/bin/a\npublish = /svc/x/y\n\n\
                [service b]\nparent = init\nprogram = /boot/bin/b\npublish = /svc/x\n";
    fails(load(text), 9, "\"/svc/x/y\"");
    // Siblings and look-alike prefixes are fine.
    let text = "[service a]\nparent = init\nprogram = /boot/bin/a\npublish = /svc/x\n\n\
                [service b]\nparent = init\nprogram = /boot/bin/b\npublish = /svc/xy\n";
    load(text).unwrap();
    // Across supervisors too.
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\npublish = /svc/e\n\n\
                 [service b]\nparent = init\nprogram = /boot/bin/b\npublish = /svc/e\n";
    fails(
        load(&under_supervisor("bind = /svc", child)),
        13,
        "published by a",
    );
}

#[test]
fn overlapping_driver_publish_paths_are_refused() {
    let text = "[driver d]\nmatch = isa:i8042\nprogram = /boot/bin/d\npublish = k:/dev/k\n\n\
                [driver e]\nmatch = isa:other\nprogram = /boot/bin/e\npublish = x:/dev/x k:/dev/k/0\n";
    fails(load_drivers(text), 9, "published by d");
    // Within one driver.
    let text =
        "[driver d]\nmatch = isa:i8042\nprogram = /boot/bin/d\npublish = a:/dev/a b:/dev/a\n";
    fails(load_drivers(text), 4, "overlap");
    load_drivers(DRIVERS).unwrap();
}

#[test]
fn keeps_inside_mounts_are_refused() {
    // Strictly below `/boot`: a mount of init's server.
    let text = "[service a]\nparent = init\nprogram = /boot/bin/a\nns = /boot/bin\n";
    fails(load(text), 4, "inside /boot");
    // Strictly below a path the config publishes, whichever node publishes it (later ones too).
    let text = "[service a]\nparent = init\nprogram = /boot/bin/a\nns = /svc/b/inner\n\n\
                [service b]\nparent = init\nprogram = /boot/bin/b\npublish = /svc/b\n";
    fails(load(text), 4, "b publishes");
    // The mount itself, and what lies above it, are fine.
    let text = "[service a]\nparent = init\nprogram = /boot/bin/a\nns = /boot /svc/b\n\n\
                [service b]\nparent = init\nprogram = /boot/bin/b\npublish = /svc/b\n\n\
                [service c]\nparent = init\nprogram = /boot/bin/c\nns = /svc\n";
    load(text).unwrap();
}

#[test]
fn max_restarts_is_capped() {
    let text =
        |n: u32| format!("[service a]\nparent = init\nprogram = /boot/bin/a\nmax_restarts = {n}\n");
    assert_eq!(load(&text(1000)).unwrap().nodes[0].max_restarts, 1000);
    fails(load(&text(1001)), 4, "at most 1000");
    fails(load(&text(u32::MAX)), 4, "at most 1000");
}

/// xorshift64*: deterministic, so a failure reproduces.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Runs everything a consumer would on `text`; none of it may panic.
fn exercise(text: &str) -> bool {
    match parse(text) {
        Ok(config) => {
            let _ = config.check("/");
            let _ = config.check("/svc");
            let _ = config.check_drivers();
            for n in &config.nodes {
                let _ = config.children_of(&n.name).count();
                let _ = n.view_keeps();
                let _ = n
                    .limits
                    .to_job_limits(&JobLimits::UNLIMITED, Some(DEFAULT_CHILD_SHARE));
            }
            true
        }
        Err(e) => {
            assert!(e.line >= 1, "{e:?}");
            assert!(!e.reason.is_empty());
            false
        }
    }
}

/// 10 000 seeded random texts (global constraints: every decoder of untrusted bytes): random
/// bytes, random grammar tokens, and the example and drivers.conf mutated. None panics.
#[test]
fn random_texts_never_panic() {
    const TOKENS: &[&str] = &[
        "[",
        "]",
        "=",
        ":",
        " ",
        "\t",
        "\n",
        "\r\n",
        "#",
        "/",
        "//",
        "..",
        ".",
        "service",
        "supervisor",
        "driver",
        "init",
        "nsd",
        "apps",
        "a",
        "s",
        "parent",
        "program",
        "restart",
        "max_restarts",
        "window_s",
        "backoff_min_ms",
        "backoff_max_ms",
        "ns",
        "bind",
        "publish",
        "grants",
        "limits",
        "match",
        "always",
        "on-crash",
        "never",
        "job",
        "hardware_authority",
        "identity_authority",
        "log_source",
        "framebuffer",
        "kernel_bytes",
        "frames",
        "processes",
        "threads",
        "max_priority",
        "reserve_frames",
        "reserve_kernel_bytes",
        "50%",
        "%",
        "8M",
        "12K",
        "0",
        "1",
        "60",
        "99999999999999999999",
        "/boot",
        "/boot/bin/a",
        "/svc",
        "/svc/x",
        "/dev",
        "/dev/kbd0",
        "kbd:/dev/kbd0",
        "pci",
        "isa",
        "1af4",
        "i8042",
        "é",
        "\0",
    ];
    let mut rng = Rng(0x5EED_C0F1);
    let mut parsed = 0;
    for round in 0..10_000 {
        let text = match round % 3 {
            0 => {
                let len = rng.below(400);
                let bytes: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
                String::from_utf8_lossy(&bytes).into_owned()
            }
            1 => {
                let mut text = String::new();
                for _ in 0..rng.below(120) {
                    text.push_str(TOKENS[rng.below(TOKENS.len())]);
                }
                text
            }
            _ => {
                let base = if rng.below(2) == 0 { EXAMPLE } else { DRIVERS };
                let mut lines: Vec<String> = base.lines().map(String::from).collect();
                for _ in 0..1 + rng.below(4) {
                    let at = rng.below(lines.len());
                    match rng.below(4) {
                        0 => {
                            lines.remove(at);
                            if lines.is_empty() {
                                lines.push(String::new());
                            }
                        }
                        1 => {
                            let other = rng.below(lines.len());
                            lines.swap(at, other);
                        }
                        2 => {
                            let token = TOKENS[rng.below(TOKENS.len())];
                            let line = &mut lines[at];
                            let cut = rng.below(line.len() + 1);
                            if line.is_char_boundary(cut) {
                                line.insert_str(cut, token);
                            }
                        }
                        _ => {
                            let line = &mut lines[at];
                            let cut = rng.below(line.len() + 1);
                            if line.is_char_boundary(cut) {
                                line.truncate(cut);
                            }
                        }
                    }
                }
                lines.join("\n")
            }
        };
        if exercise(&text) {
            parsed += 1;
        }
    }
    // The mutations must reach past the parser often enough to exercise the checks.
    assert!(parsed > 500, "only {parsed} texts parsed");
}

/// Phase 10 stage 3 (Task 13): the settings are read from `/etc/console.conf` first, and from
/// the image's `/boot/etc/console.conf` when that cannot be read.
#[test]
fn read_conf_prefers_etc() {
    use crate::console::{ETC_PATH, PATH, read_conf};
    assert_eq!(
        (ETC_PATH, PATH),
        ("/etc/console.conf", "/boot/etc/console.conf")
    );
    let both = |p: &str| match p {
        ETC_PATH => Ok(b"hostname = etc\n".to_vec()),
        PATH => Ok(b"hostname = boot\n".to_vec()),
        _ => Err("no".to_string()),
    };
    assert_eq!(read_conf(both), Ok(b"hostname = etc\n".to_vec()));
    let boot_only = |p: &str| match p {
        PATH => Ok(b"hostname = boot\n".to_vec()),
        _ => Err(format!("{p}: not found")),
    };
    assert_eq!(read_conf(boot_only), Ok(b"hostname = boot\n".to_vec()));
    let neither = |p: &str| Err(format!("{p}: not found"));
    assert_eq!(read_conf(neither), Err(format!("{PATH}: not found")));
}

/// The console settings file (`/boot/etc/console.conf`, plan 7c ruling H22): every key, the
/// defaults, and the files the ramdisks carry.
#[test]
fn console_settings_parse() {
    use crate::console::{CrashKey, Settings, parse};
    use sumi_tz::Rule;
    let defaults = Settings::default();
    assert_eq!(defaults.hostname, "sumi");
    assert_eq!(defaults.keyboard, "us");
    assert_eq!(defaults.timezone, Rule::UTC);
    assert!(!defaults.test_log_frames);
    assert_eq!(defaults.test_crash_key, None);
    assert_eq!(parse(""), (Settings::default(), vec![]));
    let text = "# The consoles.\nhostname = nostromo\n\n  keyboard=us  \n\
                timezone = CET-1CEST,M3.5.0,M10.5.0/3\n\
                test_log_frames = yes\ntest_crash_key = f11\n";
    let (s, errors) = parse(text);
    assert_eq!(errors, vec![]);
    assert_eq!(s.hostname, "nostromo");
    assert_eq!(s.keyboard, "us");
    assert_eq!(
        s.timezone,
        Rule::parse("CET-1CEST,M3.5.0,M10.5.0/3").unwrap()
    );
    assert!(s.test_log_frames);
    assert_eq!(s.test_crash_key, Some(CrashKey::F11));
    // Phase 7.6 Task 3: `timezone` is a POSIX rule; `UTC` alone is `UTC0`.
    for zone in [
        "UTC",
        "UTC0",
        "<+0530>-5:30",
        "<-0800>8",
        "EST5EDT,M3.2.0,M11.1.0",
        "AEST-10AEDT,M10.1.0,M4.1.0/3",
        "<+05>-5",
        "GMT0BST,M3.5.0/1,M10.5.0",
    ] {
        let (s, errors) = parse(&format!("timezone = {zone}\n"));
        assert_eq!(errors, vec![], "{zone}");
        assert_eq!(s.timezone, Rule::parse(zone).unwrap(), "{zone}");
    }
    let (s, _) = parse("test_log_frames = no\ntest_crash_key = none\n");
    assert!(!s.test_log_frames);
    assert_eq!(s.test_crash_key, None);
}

/// Phase 7.6 Task 3 (spec §5.3, 76-D16, 76-C8 m8): `host` exists at build time only (xtask
/// replaces it with `resolve_host`); the run-time parser refuses it like any bad rule. The old
/// `UTC+HH:MM` and `UTC-HH:MM` are refused with a message naming the POSIX form, since their
/// sign is the opposite of POSIX's (`UTC+05:30` as POSIX is five and a half hours *west*).
#[test]
fn timezone_host_and_old_forms_are_refused() {
    use crate::console::{Settings, parse, resolve_host};
    use sumi_tz::Rule;
    let (s, errors) = parse("timezone = host\n");
    assert_eq!(s, Settings::default());
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].reason.contains("host"), "{:?}", errors[0]);
    for (old, new) in [
        ("UTC+05:30", "<+0530>-5:30"),
        ("UTC-08:00", "<-0800>8"),
        ("UTC+09:45", "<+0945>-9:45"),
        ("UTC+14:00", "<+1400>-14"),
        ("UTC+00:00", "UTC0"),
    ] {
        let (s, errors) = parse(&format!("timezone = {old}\n"));
        assert_eq!(s.timezone, Rule::UTC, "{old}");
        assert_eq!(errors.len(), 1, "{old}: {errors:?}");
        let want = format!("timezone: {old} is no longer read; write a POSIX rule such as {new}");
        assert!(
            errors[0].reason.contains(&want),
            "{old}: {:?} lacks {want:?}",
            errors[0].reason
        );
        // What the message suggests is itself good, and means what the old form did: the
        // offset east of UTC is the old form's.
        let rule = Rule::parse(new).unwrap();
        let minutes = {
            let sign = if old.as_bytes()[3] == b'-' { -1 } else { 1 };
            let digits = |a: usize| i32::from(old.as_bytes()[a] - b'0');
            sign * ((digits(4) * 10 + digits(5)) * 60 + digits(7) * 10 + digits(8))
        };
        assert_eq!(rule.local(0).offset_seconds, minutes * 60, "{old} -> {new}");
    }
    // Review m4: `UTC` or `GMT` as the standard name with an offset is POSIX's opposite sign
    // (`UTC+5` is five hours *behind* UTC) and prints a time labelled UTC that is not: refused
    // in the file, with the rule for the same offset *ahead* of UTC (`TZ` itself stays POSIX).
    for (bad, new) in [
        ("UTC+5", "<+05>-5"),
        ("UTC+5:30", "<+0530>-5:30"),
        ("UTC-8", "<-08>8"),
        ("GMT-1", "<-01>1"),
        ("UTC+05", "<+05>-5"),
        ("UTC-3CEST,M3.5.0,M10.5.0/3", "<-03>3"),
    ] {
        let (s, errors) = parse(&format!("timezone = {bad}\n"));
        assert_eq!(s.timezone, Rule::UTC, "{bad}");
        assert_eq!(errors.len(), 1, "{bad}: {errors:?}");
        let r = &errors[0].reason;
        assert!(
            r.contains(&format!("timezone: {bad} ")) && r.contains(&format!("such as {new}")),
            "{bad}: {r}"
        );
    }
    // The same offsets under another name, and UTC or GMT with none, are fine.
    for good in ["UTC0", "GMT0", "<+05>-5", "CET-1", "UTC"] {
        assert_eq!(parse(&format!("timezone = {good}\n")).1, vec![], "{good}");
    }
    // `resolve_host` replaces the value of `timezone = host`, and nothing else.
    let text = "# c\nhostname = sumi\ntimezone = host\nkeyboard = us\n";
    assert_eq!(
        resolve_host(text, "CET-1CEST,M3.5.0,M10.5.0/3"),
        "# c\nhostname = sumi\ntimezone = CET-1CEST,M3.5.0,M10.5.0/3\nkeyboard = us\n"
    );
    assert_eq!(resolve_host("  timezone=host  ", "UTC0"), "timezone = UTC0");
    let other = "# timezone = host\ntimezone = UTC\nhostname = host\n";
    assert_eq!(resolve_host(other, "UTC0"), other);
    // The shipped file says `host`, and is good once resolved.
    let shipped = include_str!("../../../user/conf/console.conf");
    assert!(parse(shipped).1.iter().any(|e| e.reason.contains("host")));
    let (s, errors) = parse(&resolve_host(shipped, "CET-1CEST,M3.5.0,M10.5.0/3"));
    assert_eq!(errors, vec![]);
    assert_eq!(
        s.timezone,
        Rule::parse("CET-1CEST,M3.5.0,M10.5.0/3").unwrap()
    );
}

/// `scrollback` (the final fix wave, ruled (b)): the bytes of a console's history, with `K` or
/// `M`, from 1 MiB to 256 MiB; the default 8 MiB. Out of range or malformed is an error
/// naming its line, and the default stands.
#[test]
fn console_scrollback_key() {
    use crate::console::{SCROLLBACK_DEFAULT, SCROLLBACK_MAX, SCROLLBACK_MIN, Settings, parse};
    assert_eq!(SCROLLBACK_DEFAULT, 8 << 20);
    assert_eq!((SCROLLBACK_MIN, SCROLLBACK_MAX), (1 << 20, 256 << 20));
    assert_eq!(Settings::default().scrollback, SCROLLBACK_DEFAULT);
    for (value, bytes) in [
        ("8M", 8 << 20),
        ("20M", 20 << 20),
        ("1M", 1 << 20),
        ("256M", 256 << 20),
        ("1024K", 1 << 20),
        ("64M", 64 << 20),
        ("1048576", 1 << 20),
    ] {
        let (s, errors) = parse(&format!("scrollback = {value}\n"));
        assert_eq!(errors, vec![], "{value}");
        assert_eq!(s.scrollback, bytes, "{value}");
    }
    for value in [
        "1023K",
        "257M",
        "0",
        "0M",
        "20 M",
        "20m",
        "M",
        "20G",
        "-1M",
        "99999999999999999999M",
        "1.5M",
    ] {
        let (s, errors) = parse(&format!("scrollback = {value}\n"));
        assert_eq!(errors.len(), 1, "{value}: {errors:?}");
        assert!(
            errors[0].reason.contains("scrollback"),
            "{value}: {:?}",
            errors[0].reason
        );
        assert_eq!(s.scrollback, SCROLLBACK_DEFAULT, "{value}");
    }
}

/// `dialog_row` (phase 9.11 K1e): `bottom` by default, `top` moves `dispd`'s status row to
/// the top of the output while an F6 dialog is up; anything else is an error naming the key,
/// and the default stands.
#[test]
fn console_dialog_row_key() {
    use crate::console::{DialogRow, Settings, parse};
    assert_eq!(Settings::default().dialog_row, DialogRow::Bottom);
    for (value, row) in [("bottom", DialogRow::Bottom), ("top", DialogRow::Top)] {
        let (s, errors) = parse(&format!("dialog_row = {value}\n"));
        assert_eq!(errors, vec![], "{value}");
        assert_eq!(s.dialog_row, row, "{value}");
    }
    for value in ["Top", "middle", "yes", "1"] {
        let (s, errors) = parse(&format!("dialog_row = {value}\n"));
        assert_eq!(errors.len(), 1, "{value}");
        assert!(errors[0].reason.contains("dialog_row"), "{value}");
        assert_eq!(s.dialog_row, DialogRow::Bottom, "{value}");
    }
}

/// Every error names its line, and the setting keeps its default (or the value before it):
/// unknown keys, bad values, a key given twice, a line without `=`. Errors never stop the
/// rest of the file.
#[test]
fn console_settings_errors_keep_defaults() {
    use crate::console::{Settings, parse};
    let cases: &[(&str, &str)] = &[
        ("colour = blue", "unknown key `colour`"),
        ("hostname = ", "no value"),
        ("hostname = two words", "hostname"),
        ("hostname = ünï", "hostname"),
        ("hostname = abcdefghijklmnopqrstuvwxyz0123456", "hostname"),
        ("keyboard = US!", "keyboard"),
        ("timezone = Europe/Amsterdam", "timezone"),
        ("timezone = CET", "timezone"),
        ("timezone = CET-1CEST,M13.1.0", "timezone"),
        ("timezone = UTC+05:30", "no longer read"),
        ("timezone = UTC-12:00", "no longer read"),
        ("timezone = UTC+5", "timezone: UTC+5"),
        ("timezone = UTC+0a:00", "timezone"),
        ("timezone = host", "timezone"),
        ("test_log_frames = maybe", "test_log_frames"),
        ("test_crash_key = f12", "test_crash_key"),
        ("dialog_row = left", "dialog_row"),
        ("just words", "`key = value`"),
        ("= yes", "`key = value`"),
    ];
    for &(line, reason) in cases {
        // A good line after the bad one (of another key).
        let (after, good) = if line.starts_with("keyboard") {
            (
                "hostname = nostromo",
                Settings {
                    hostname: "nostromo".into(),
                    ..Settings::default()
                },
            )
        } else {
            (
                "keyboard = de",
                Settings {
                    keyboard: "de".into(),
                    ..Settings::default()
                },
            )
        };
        let text = format!("# first\n{line}\n{after}\n");
        let (s, errors) = parse(&text);
        assert_eq!(errors.len(), 1, "{line}: {errors:?}");
        assert_eq!(errors[0].line, 2, "{line}");
        assert!(
            errors[0].reason.contains(reason),
            "{line}: {:?} lacks {reason:?}",
            errors[0].reason
        );
        // The line after the error still counts; everything else keeps its default.
        assert_eq!(s, good, "{line}");
    }
    // Twice: the first stands, the second is the error.
    let (s, errors) = parse("hostname = a\nhostname = b\n");
    assert_eq!(s.hostname, "a");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].line, 2);
    assert!(errors[0].reason.contains("twice"), "{:?}", errors[0]);
    // 10 000 seeded inputs made of the grammar's own characters never panic.
    const ALPHABET: &[u8] = b"ab=\n #+-:UTC09yesf1 \t";
    let mut rng = 0x1234_5678_9abc_def0u64;
    for _ in 0..10_000 {
        let len = (rng % 200) as usize;
        let bytes: Vec<u8> = (0..len)
            .map(|_| {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                ALPHABET[(rng % ALPHABET.len() as u64) as usize]
            })
            .collect();
        let _ = parse(&String::from_utf8_lossy(&bytes));
    }
}

/// The console settings each ramdisk carries load without an error, and only the consoles
/// boot's turns the test settings on (desktop spec §8.1; plan 7c Global Constraints).
#[test]
fn shipped_console_conf_loads() {
    use crate::console::{CrashKey, parse, resolve_host};
    // The shipped file says `timezone = host`, which xtask resolves when it builds an image.
    let shipped = include_str!("../../../user/conf/console.conf");
    let (normal, errors) = parse(&resolve_host(shipped, "UTC0"));
    assert_eq!(errors, vec![]);
    assert_eq!(
        (normal.hostname.as_str(), normal.keyboard.as_str()),
        ("sumi", "us")
    );
    assert_eq!(normal.timezone, sumi_tz::Rule::UTC);
    assert!(!normal.test_log_frames);
    assert_eq!(normal.test_crash_key, None);
    assert_eq!(normal.scrollback, 8 << 20);
    // Phase 9.11 K1e: the switch ships off (its line commented out).
    assert_eq!(normal.dialog_row, crate::console::DialogRow::Bottom);
    let (test, errors) = parse(include_str!("../../../user/testconf/console.conf"));
    assert_eq!(errors, vec![]);
    assert_eq!(test.scrollback, 8 << 20);
    // The test configuration names its own rule, so a test image does not depend on the
    // machine that builds it.
    assert_eq!(
        test.timezone,
        sumi_tz::Rule::parse("CET-1CEST,M3.5.0,M10.5.0/3").unwrap()
    );
    assert!(test.test_log_frames);
    assert_eq!(test.test_crash_key, Some(CrashKey::F11));
}

/// The file's bytes, or why they could not be read, give the settings and the lines to log:
/// one per problem, or one for a file that is missing, too long or not UTF-8 (ruling H22:
/// `dispd` and `consoled` read the file the same way).
#[test]
fn console_load_reports_each_problem_once() {
    use crate::console::{CrashKey, FILE_MAX, PATH, Settings, load};
    let (s, lines) = load(Ok(b"hostname = nostromo\ntest_log_frames = yes\n".to_vec()));
    assert_eq!(s.hostname, "nostromo");
    assert!(s.test_log_frames);
    assert!(lines.is_empty());
    let (s, lines) = load(Ok(
        b"hostname = a b\nbogus = 1\ntest_crash_key = f11\n".to_vec()
    ));
    assert_eq!(s.hostname, "sumi");
    assert_eq!(s.test_crash_key, Some(CrashKey::F11));
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].starts_with("console.conf:1: "), "{lines:?}");
    assert!(
        lines[1].starts_with("console.conf:2: unknown key"),
        "{lines:?}"
    );
    for (read, why) in [
        (Err("not found".to_string()), "not found"),
        (Ok(vec![b'#'; FILE_MAX + 1]), "longer than 4096 bytes"),
        (Ok(vec![0xFF, b'\n']), "not UTF-8"),
    ] {
        let (s, lines) = load(read);
        assert_eq!(s, Settings::default());
        assert_eq!(
            lines,
            [format!("{PATH}: {why}; the defaults stand")],
            "{why}"
        );
    }
}

/// Every `consoled` has a frames cap of its own that holds its history budget and the rest of
/// it (plan 7c Task 5 fix round 1; 8 MiB of history by default since plan 7d): 5120 frames for a
/// console, 7168 for the log screen (its kept records too). The consoles' supervisor holds its
/// five and 2048 frames for itself, and all six with `dispd` and
/// `devd` at their caps leave at least 64 MiB of the root's frames to everything else.
#[test]
fn consoles_fit_the_memory() {
    const CONSOLE_FRAMES: u64 = 5120;
    const LOG_SCREEN_FRAMES: u64 = 7168;
    const SUPERVISOR_FRAMES: u64 = 5 * CONSOLE_FRAMES + 2048;
    const OTHERS_MIN: u64 = 16384;
    // xtask's DesktopBudget::floor for the small scripted profiles without
    // VirtIO GPU: 32,768 console frames, 4,096 devd, 16,384 dispd, 15,844
    // windowd, 11,008 for the larger client set (desktop), and 16,384 spare.
    // It is what the caps ask for, well under what the small machine has.
    // The runner checks the generated profiles and the actual boot's floor.
    const SCRIPTED_DESKTOP_FRAMES: u64 = 96_484;
    for (name, text) in [
        ("desktop.conf", DESKTOP_CONFIG),
        ("terminal.conf", TERMINAL_CONFIG),
        (
            "services.conf",
            include_str!("../../../user/conf/services.conf"),
        ),
        (
            "consoles.conf",
            include_str!("../../../user/testconf/consoles.conf"),
        ),
        (
            "login.conf",
            include_str!("../../../user/testconf/login.conf"),
        ),
    ] {
        let config = whole(text);
        let mut sum = 0;
        let mut consoles = 0;
        for node in &config.nodes {
            if node.program.as_deref() != Some("/boot/bin/consoled") {
                continue;
            }
            let want = if node.args == ["log"] {
                LOG_SCREEN_FRAMES
            } else {
                consoles += CONSOLE_FRAMES;
                CONSOLE_FRAMES
            };
            assert_eq!(
                node.limits.frames,
                Some(Amount::Exact(want)),
                "{name}: {}",
                node.name
            );
            sum += want;
        }
        assert_eq!(sum, 5 * CONSOLE_FRAMES + LOG_SCREEN_FRAMES, "{name}");
        let cap = |n: &str| {
            exact(
                config
                    .nodes
                    .iter()
                    .find(|x| x.name == n)
                    .unwrap()
                    .limits
                    .frames,
            )
        };
        assert!(
            cap("consoles") >= consoles,
            "{name}: the supervisor holds its consoles"
        );
        assert_eq!(cap("consoles"), SUPERVISOR_FRAMES, "{name}");
        if matches!(name, "desktop.conf" | "terminal.conf") {
            // Six 1920 × 1170 screens plus service overhead. Borrowed
            // VMOs are charged against the borrower's quota. The separate
            // VirtIO backing is checked in xtask's generated profiles.
            assert!(cap("dispd") >= 6 * 2194 + 1792);
            assert!(cap("devd") >= 4096);
        }
        let taken = sum
            + cap("dispd")
            + cap("devd")
            + if matches!(name, "desktop.conf" | "terminal.conf") {
                cap("windowd") + cap("appd") + if name == "desktop.conf" { cap("windowtest") } else { 0 }
            } else {
                0
            };
        // Both scripted desktop and terminal boots require the same floor.
        let floor = if matches!(name, "desktop.conf" | "terminal.conf") {
            SCRIPTED_DESKTOP_FRAMES
        } else {
            ROOT_FRAMES
        };
        assert!(
            taken + OTHERS_MIN <= floor,
            "{name}: {taken} frames of {floor}"
        );
    }
}

/// Phase 7.7 Task 3 (moved from `logind` in phase 7.6 Task 1, ruling 76-D1, assertions
/// unchanged): every session's view keeps the system image: `/sys` (the libraries its
/// programs are linked to, and the loader) and `/bin` (the image's programs), whatever else
/// is bound. Both are in `logind`'s own view in the shipped configurations (a view keeps only
/// what the one it is derived from has), and no two kept paths overlap (`nsd` refuses a
/// derive whose keeps do).
#[test]
fn session_keeps_sys_and_bin() {
    use session_view::{KEEP, OPTIONAL, keeps};
    assert!(KEEP.contains(&"/sys") && KEEP.contains(&"/bin"), "{KEEP:?}");
    // Neither is optional: with nothing bound in `/svc`, and with everything.
    let (bare, missing) = keeps(&[]);
    assert_eq!(
        bare,
        [
            "/boot",
            "/sys",
            "/bin",
            "/usr",
            "/applications",
            "/svc/accounts",
            "/tmp",
            "/home",
            "/etc",
            "/var"
        ]
    );
    assert_eq!(
        missing,
        [
            "/svc/privilege",
            "/svc/devices",
            "/svc/log",
            "/svc/net",
            "/svc/dns",
            "/svc/llm"
        ]
    );
    let names = [
        "accounts",
        "privilege",
        "devices",
        "log",
        "net",
        "dns",
        "llm",
    ];
    let (all, missing) = keeps(&names.map(String::from));
    assert_eq!(all, KEEP);
    assert!(missing.is_empty());
    for (i, a) in KEEP.iter().enumerate() {
        for b in &KEEP[i + 1..] {
            assert!(!inside(a, b) && !inside(b, a), "{a} and {b} overlap");
        }
    }
    for &(_, path) in OPTIONAL {
        assert!(KEEP.contains(&path), "{path}");
    }
    for text in [
        include_str!("../../../user/conf/services.conf"),
        include_str!("../../../user/testconf/login.conf"),
    ] {
        let config = whole(text);
        let logind = config.nodes.iter().find(|n| n.name == "logind").unwrap();
        for keep in KEEP {
            assert!(
                logind.ns.iter().any(|scope| inside(keep, scope)),
                "{keep} is not in logind's view: {:?}",
                logind.ns
            );
        }
    }
}

/// `appd`'s view, path by path: what a console session keeps, but for the drivers' list, the log
/// and `/var`, and with two `/admin` nodes of its own. Both kinds of session keep the network
/// services (phase 11) and the model service (assistant design §4.1), and no two kept paths overlap (`nsd` would refuse the derive).
#[test]
fn the_desktop_view_is_a_sessions_and_two_nodes_more() {
    use session_view::{DESKTOP_VIEW, KEEP};
    let own = ["/admin/window/admission", "/admin/display/consent"];
    assert_eq!(
        DESKTOP_VIEW,
        [
            "/boot",
            "/bin",
            "/usr",
            "/applications",
            "/sys",
            "/tmp",
            "/etc",
            "/home",
            "/svc/accounts",
            "/svc/privilege",
            "/svc/net",
            "/svc/dns",
            "/svc/llm",
            own[0],
            own[1],
        ]
    );
    for path in DESKTOP_VIEW {
        assert_ne!(KEEP.contains(path), own.contains(path), "{path}");
    }
    let left: Vec<_> = KEEP.iter().filter(|p| !DESKTOP_VIEW.contains(p)).collect();
    assert_eq!(left, [&"/svc/devices", &"/svc/log", &"/var"]);
    for service in ["/svc/net", "/svc/dns", "/svc/llm"] {
        assert!(DESKTOP_VIEW.contains(&service), "graphical: {service}");
        assert!(KEEP.contains(&service), "console: {service}");
    }
    for (i, a) in DESKTOP_VIEW.iter().enumerate() {
        for b in &DESKTOP_VIEW[i + 1..] {
            assert!(!inside(a, b) && !inside(b, a), "{a} and {b} overlap");
        }
    }
}

/// Assistant plan, decision 8: a path of `/svc` that is not bound is left out of the desktop's
/// view, as it is of a console session's, so a service that is missing or down costs a session
/// that service and no more. A path that is not optional stays: without it the derive fails.
#[test]
fn a_path_that_is_not_bound_is_left_out() {
    use session_view::{DESKTOP_VIEW, OPTIONAL, bound};
    let optional = |path: &&str| OPTIONAL.iter().any(|(_, optional)| optional == path);
    let (kept, missing) = bound(DESKTOP_VIEW, &[]);
    let (left_out, stay): (Vec<_>, Vec<_>) = DESKTOP_VIEW.iter().copied().partition(optional);
    assert_eq!(kept, stay);
    // In the order of `OPTIONAL`, and only what this view would keep.
    assert_eq!(missing, left_out);
    assert_eq!(
        missing,
        ["/svc/privilege", "/svc/net", "/svc/dns", "/svc/llm"]
    );
    // One service down: that one alone.
    let names = ["net", "dns", "privilege"].map(String::from);
    let (kept, missing) = bound(DESKTOP_VIEW, &names);
    assert_eq!(missing, ["/svc/llm"]);
    assert_eq!(kept.len(), DESKTOP_VIEW.len() - 1);
    // Nothing optional, nothing left out.
    assert_eq!(bound(&["/home"], &[]), (vec!["/home"], vec![]));
}

/// Phase 10 stage 3 (Task 13, decision C8): a session keeps `/etc` and `/var` (`kurafsd`'s)
/// whatever else is bound, neither is optional, and both are in `logind`'s and `privd`'s views
/// in the shipped and login configurations (`session_keeps_sys_and_bin` and
/// `privd_view_covers_the_session_keep_list` check the rest of the list).
#[test]
fn session_keeps_etc_and_var() {
    use session_view::{KEEP, OPTIONAL, keeps};
    for path in ["/etc", "/var"] {
        assert!(KEEP.contains(&path), "{path}");
        assert!(!OPTIONAL.iter().any(|&(_, p)| p == path), "{path}");
        assert!(keeps(&[]).0.contains(&path), "{path}");
    }
    for text in [
        include_str!("../../../user/conf/services.conf"),
        include_str!("../../../user/testconf/login.conf"),
    ] {
        let config = whole(text);
        for name in ["logind", "privd"] {
            let node = config.nodes.iter().find(|n| n.name == name).unwrap();
            for path in ["/etc", "/var"] {
                assert!(node.ns.iter().any(|p| p == path), "{name}: {:?}", node.ns);
            }
        }
    }
}

/// Phase 7.6 Task 1 (spec §5.1, ruling 76-D1): `privd` derives the view of every program it
/// starts as root from its own view with the session keep list, so its own view must hold
/// every path of [`session_view::KEEP`], in both configurations that start it. `/svc` is kept
/// whole (a whole-directory keep follows later binds: `/svc/privilege` is `privd`'s own node,
/// bound after its view is made).
#[test]
fn privd_view_covers_the_session_keep_list() {
    for text in [
        include_str!("../../../user/conf/services.conf"),
        include_str!("../../../user/testconf/login.conf"),
    ] {
        let config = whole(text);
        let privd = config.nodes.iter().find(|n| n.name == "privd").unwrap();
        for keep in session_view::KEEP {
            assert!(
                privd.ns.iter().any(|scope| inside(keep, scope)),
                "{keep} is not in privd's view: {:?}",
                privd.ns
            );
        }
        assert!(privd.ns.iter().any(|p| p == "/svc"), "{:?}", privd.ns);
    }
}

/// The storage publisher every storage test starts with (lines 1–4): a service below `init`
/// that publishes `storage:` at [`STORAGE_NODE`].
const STORAGE_PUBLISHER: &str = "[service kurafsd]\nparent = init\nprogram = /boot/bin/kurafsd\n\
                                 publish = storage:/admin/kurafs-storage\n";

/// Service storage (phase 10 stage 3, Task 11, decision C2): `storage = own` parses to
/// [`Storage::Own`], and only `init`'s direct children take it; a service below a supervisor
/// is refused at its `storage` line, and supervisors and drivers do not take the key at all.
#[test]
fn persistent_storage_cap() {
    let parse_storage = |x: &str| {
        load(&format!(
            "{STORAGE_PUBLISHER}\n[service a]\nparent = init\nprogram = /boot/bin/a\nstorage = {x}\n"
        ))
    };
    for (x, n) in [
        ("own 8192", 8192),
        ("own 8K", 8192),
        ("own 8MiB", 8 << 20),
        ("own 8GiB", 8 << 30),
    ] {
        assert_eq!(
            parse_storage(x).unwrap().nodes[1].storage,
            Some(Storage::OwnLimited(n))
        );
    }
    for x in [
        "own 8191",
        "own -9K",
        "own 0",
        "own 50%",
        "own 8M 9M",
        "own 18446744073709551615G",
        "own 4MB",
    ] {
        assert!(parse_storage(x).is_err(), "{x}");
    }
}

#[test]
fn storage_only_for_inits_children() {
    let text = format!(
        "{STORAGE_PUBLISHER}\n[service a]\nparent = init\nprogram = /boot/bin/a\nstorage = own\n"
    );
    let config = load(&text).unwrap();
    assert_eq!(config.nodes[1].storage, Some(Storage::Own));
    assert_eq!(config.nodes[0].storage, None);
    let text = format!(
        "{STORAGE_PUBLISHER}\n[supervisor s]\nparent = init\n\n\
         [service a]\nparent = s\nprogram = /boot/bin/a\nstorage = own\n"
    );
    fails(
        load(&text),
        12,
        "storage is only for init's direct children",
    );
    fails(
        parse("[supervisor s]\nparent = init\nstorage = own\n"),
        3,
        "key \"storage\" is not allowed in a supervisor",
    );
    fails(
        parse("[driver d]\nmatch = isa:d\nprogram = /boot/bin/d\nstorage = own\n"),
        4,
        "key \"storage\" is not allowed in a driver",
    );
}

/// C2: a node with `storage` needs an earlier node that publishes the node `storage` at
/// [`STORAGE_NODE`]: none, a later one, another node name there, or `storage:` elsewhere is
/// refused.
#[test]
fn storage_needs_a_storage_publisher() {
    let user = "[service a]\nparent = init\nprogram = /boot/bin/a\nstorage = own\n";
    let need = "storage needs an earlier node that publishes storage:/admin/kurafs-storage";
    fails(load(user), 4, need);
    fails(load(&format!("{user}\n{STORAGE_PUBLISHER}")), 4, need);
    let other = "[service k]\nparent = init\nprogram = /boot/bin/k\n\
                 publish = admin:/admin/kurafs-storage\n";
    fails(load(&format!("{other}\n{user}")), 9, need);
    let elsewhere = "[service k]\nparent = init\nprogram = /boot/bin/k\n\
                     publish = storage:/admin/storage\n";
    fails(load(&format!("{elsewhere}\n{user}")), 9, need);
    assert!(load(&format!("{STORAGE_PUBLISHER}\n{user}")).is_ok());
}

/// Reject unknown storage modes and invalid size syntax.
#[test]
fn storage_takes_only_own() {
    for bad in ["own 16MB", "shared", "own own", "yes", "Own"] {
        let text = format!("[service a]\nparent = init\nprogram = /boot/bin/a\nstorage = {bad}\n");
        fails(parse(&text), 4, &format!("bad storage \"{bad}\" (own)"));
    }
    let text = "[service a]\nstorage = own\nstorage = own\n";
    fails(parse(text), 3, "duplicate key \"storage\"");
}

/// C2: no node's view keeps [`STORAGE_NODE`], `/admin` (above it) or `/`, whether or not any
/// node publishes it, and whatever the node is: only `init`'s view reaches the storage node.
#[test]
fn nobody_keeps_the_storage_node() {
    for keep in ["/admin", "/", "/admin/kurafs-storage"] {
        let text = format!(
            "{STORAGE_PUBLISHER}\n[service a]\nparent = init\nprogram = /boot/bin/a\nns = {keep}\n"
        );
        fails(load(&text), 9, "holds /admin/kurafs-storage");
        let text =
            format!("[service a]\nparent = init\nprogram = /boot/bin/a\nns = /boot {keep}\n");
        fails(load(&text), 4, "holds /admin/kurafs-storage");
        let text = format!("[supervisor s]\nparent = init\nns = {keep}\n");
        fails(load(&text), 3, "holds /admin/kurafs-storage");
    }
    // The management endpoint is a sibling, reserved for privd.
    let text = format!(
        "{STORAGE_PUBLISHER}\n[service a]\nparent = init\nprogram = /boot/bin/a\n\
         ns = /admin/homes /admin/kurafs\n"
    );
    fails(load(&text), 9, "only privd may keep /admin/kurafs");
    assert!(load(&text.replace(" /admin/kurafs", " /admin/other")).is_ok());
}

/// KuraFS 6M-3b: only `logind`'s view keeps the setup node, and only as itself; no view keeps
/// `/admin/accounts` whole (which holds it) or a path inside it, `logind`'s neither. Every
/// shipped system configuration publishes it from `accountd` and lets `logind` alone keep it.
#[test]
fn only_logind_keeps_the_setup_node() {
    let publisher = "[service accountd]\nparent = init\nprogram = /boot/bin/accountd\n\
                     publish = /svc/accounts setup:/admin/accounts/setup\n";
    for (name, keep, ok) in [
        ("logind", "/admin/accounts/setup", true),
        ("logind", "/admin/accounts", false),
        ("logind", "/admin/accounts/setup/x", false),
        ("privd", "/admin/accounts/setup", false),
        ("privd", "/admin/accounts", false),
        ("sshd", "/admin/accounts/setup", false),
        ("privd", "/admin/accounts/admin", true),
    ] {
        let text = format!(
            "{publisher}\n[service {name}]\nparent = init\nprogram = /boot/bin/x\nns = {keep}\n"
        );
        if ok {
            assert!(load(&text).is_ok(), "{name} {keep}");
        } else {
            fails(load(&text), 9, "which only logind's view keeps");
        }
    }
    // Only accountd publishes it, exactly; nobody publishes inside or above it.
    for (name, publish) in [
        ("impostor", "setup:/admin/accounts/setup"),
        ("impostor", "/admin/accounts"),
        ("accountd", "/admin/accounts"),
        ("accountd", "x:/admin/accounts/setup/x"),
    ] {
        let text = format!(
            "[service {name}]\nparent = init\nprogram = /boot/bin/x\npublish = {publish}\n"
        );
        fails(load(&text), 4, "which only accountd publishes");
    }
    // A keep of the node with nobody publishing it is refused, logind's too.
    let text =
        "[service logind]\nparent = init\nprogram = /boot/bin/x\nns = /admin/accounts/setup\n";
    fails(load(text), 4, "accountd does not publish it");
    // KuraFS 6M-3b-2: no bind scope at, inside or above it, accountd's included.
    for (name, bind) in [
        ("s", "/admin/accounts/setup"),
        ("s", "/admin/accounts/setup/x"),
        ("s", "/admin/accounts"),
        ("accountd", "/admin/accounts"),
    ] {
        let text = format!("[supervisor {name}]\nparent = init\nbind = {bind}\n");
        fails(load(&text), 3, "overlaps /admin/accounts/setup");
    }
    // A sibling scope is not refused by this rule.
    let sibling = load("[supervisor s]\nparent = init\nbind = /admin/accountsx\n");
    assert!(
        sibling
            .as_ref()
            .err()
            .is_none_or(|e| !e.reason.contains("overlaps")),
        "{sibling:?}"
    );
    for config in [shipped_normal(), shipped_login(), whole(TERMINAL_CONFIG)] {
        let keepers: Vec<&str> = config
            .nodes
            .iter()
            .filter(|n| n.view_keeps().iter().any(|k| inside(SETUP_NODE, k)))
            .map(|n| n.name.as_str())
            .collect();
        assert_eq!(keepers, [SETUP_NODE_HOLDER]);
        let a = config.nodes.iter().find(|n| n.name == "accountd").unwrap();
        assert!(a.publish.iter().any(|(_, p)| p == SETUP_NODE));
    }
}

/// C2: a node with `storage` keeps neither `/var` nor a path inside it: the add at
/// `/var/private/NAME` would be inside a kept path, which Derive refuses (`BAD_PATH`). A node
/// without `storage` may keep them.
#[test]
fn storage_and_var_do_not_mix() {
    for keep in ["/var", "/var/log", "/var/private", "/var/private/a"] {
        let text = format!(
            "{STORAGE_PUBLISHER}\n[service a]\nparent = init\nprogram = /boot/bin/a\n\
             storage = own\nns = /boot {keep}\n"
        );
        fails(load(&text), 10, "storage and an ns path in /var");
        let text = format!(
            "{STORAGE_PUBLISHER}\n[service a]\nparent = init\nprogram = /boot/bin/a\n\
             ns = /boot {keep}\n"
        );
        assert!(load(&text).is_ok(), "{keep}");
    }
    let text = format!(
        "{STORAGE_PUBLISHER}\n[service a]\nparent = init\nprogram = /boot/bin/a\n\
         storage = own\nns = /boot /etc /varx\n"
    );
    assert!(load(&text).is_ok());
    assert_eq!(STORAGE_VIEW_PREFIX, "/var/private/");
    assert_eq!(STORAGE_NODE, "/admin/kurafs-storage");
}

/// A service `name` below `init` (lines `at`..`at + 3`) whose view keeps `ns`.
fn keeper(name: &str, ns: &str) -> String {
    format!("[service {name}]\nparent = init\nprogram = /boot/bin/{name}\nns = {ns}\n")
}

/// R81 (R85): only [`DISK_HOLDER`]'s view keeps [`RAW_DISK`], and only that exact path. Any
/// other node keeping it, a path below it, `/dev` whole or `/` is refused at its `ns` line.
/// (`/` is refused first by the storage-node rule, with its own message: P9.)
#[test]
fn raw_disk_kept_only_by_kurafsd() {
    assert_eq!(RAW_DISK, "/dev/blk0");
    assert_eq!(DISK_HOLDER, "kurafsd");
    for keep in ["/dev/blk0", "/dev", "/dev/blk0/p1"] {
        fails(
            load(&keeper("dispd", &format!("/boot {keep}"))),
            4,
            "raw disk",
        );
        let text = format!("[supervisor s]\nparent = init\nns = {keep}\n");
        fails(load(&text), 3, "raw disk");
    }
    assert!(load(&keeper("dispd", "/")).is_err());
    assert!(load(&keeper("dispd", "/boot /")).is_err());
    // Beside it is fine: the other devices, and a name that only starts like it.
    load(&keeper(
        "dispd",
        "/boot /dev/kbd0 /dev/mouse0 /dev/rtc0 /dev/blk01",
    ))
    .unwrap();
    // `kurafsd` keeps it, exactly.
    let config = load(&keeper("kurafsd", "/boot /dev/blk0 /dev/rtc0")).unwrap();
    assert_eq!(config.nodes[0].ns, ["/boot", "/dev/blk0", "/dev/rtc0"]);
    fails(
        load(&keeper("kurafsd", "/boot /dev/blk0/p1")),
        4,
        "raw disk",
    );
    assert!(load(&keeper("kurafsd", "/")).is_err());
}

/// R85: `kurafsd` itself may not keep `/dev` whole: its view keeps the disk and nothing else
/// of `/dev` that it does not name.
#[test]
fn kurafsd_may_not_keep_dev_whole() {
    fails(load(&keeper("kurafsd", "/boot /dev")), 4, "raw disk");
}

/// KuraFS 6K-1 (invariant K10): the export disk is kept by no view of a configuration, the
/// normal `kurafsd`'s included: not exactly, not a path below it, not `/dev` whole; a path
/// that only starts like it is another device. A `raw_disk = yes` node, in a configuration
/// without `kurafsd`, may keep it (as `/dev` whole already holds it).
#[test]
fn export_disk_kept_by_no_view_of_one_stage() {
    assert_eq!(EXPORT_DISK, "/dev/blk1");
    for keep in ["/dev/blk1", "/dev/blk1/p1"] {
        for name in ["dispd", "kurafsd"] {
            let e = load(&keeper(name, &format!("/boot {keep}"))).unwrap_err();
            assert_eq!(e.line, 4, "{name} {keep}");
            assert!(
                e.reason.contains("export disk /dev/blk1"),
                "{name} {keep}: {e:?}"
            );
        }
        let text = format!("[supervisor s]\nparent = init\nns = {keep}\n");
        fails(load(&text), 3, "export disk");
    }
    let e = load(&keeper("kurafsd", "/boot /dev/blk0 /dev/blk1 /dev/rtc0")).unwrap_err();
    assert!(
        e.reason.contains("only the rescue stage's kurafsd"),
        "{e:?}"
    );
    load(&keeper("dispd", "/boot /dev/blk10 /dev/rtc0")).unwrap();
    // Not through a second stage either (R93).
    let e = two_stage(
        STAGE_ONE,
        "[service probe]\nparent = init\nprogram = /sys/services/probe\nns = /dev/blk1\n",
    )
    .unwrap_err();
    assert!(e.reason.contains("export disk"), "{e:?}");
    let alone = "[service devdemo]\nparent = init\nprogram = /boot/bin/devdemo\nraw_disk = yes\n\
                 ns = /dev/blk1\n";
    assert!(load(alone).unwrap().nodes[0].raw_disk);
}

/// R85: `raw_disk = yes` lifts the rule for a node in a configuration without `kurafsd` (the
/// services boot's tests, which read `blk0` with no pool on it). It is refused in a
/// configuration that has a `kurafsd`, wherever that node stands, and on `kurafsd` itself.
#[test]
fn raw_disk_yes_only_without_kurafsd() {
    // (`raw_net = yes` too: `/dev` holds the network device, NET1.)
    let tree = "[supervisor tests]\nparent = init\nns = /boot /svc /dev\nbind = /svc\nraw_disk = yes\n\
                raw_net = yes\n\n\
                [service devdemo]\nparent = tests\nprogram = /boot/bin/devdemo\nraw_disk = yes\n\
                raw_net = yes\nns = /dev /svc/echo\n";
    let config = load(tree).unwrap();
    assert!(config.nodes.iter().all(|n| n.raw_disk));
    assert_eq!(config.nodes[0].key_lines.raw_disk, 5);
    let alone = "[service devdemo]\nparent = init\nprogram = /boot/bin/devdemo\nraw_disk = yes\n\
                 raw_net = yes\nns = /dev\n";
    assert!(load(alone).unwrap().nodes[0].raw_disk);
    // Without the key, the child is refused even below a supervisor that has it.
    let child_without = "[supervisor tests]\nparent = init\nns = /boot /dev\nraw_disk = yes\n\
                         raw_net = yes\n\n\
                         [service devdemo]\nparent = tests\nprogram = /boot/bin/devdemo\nns = /dev\n";
    fails(load(child_without), 10, "raw disk");
    // `no` is the default.
    let no = "[service a]\nparent = init\nprogram = /boot/bin/a\nraw_disk = no\n";
    assert!(!load(no).unwrap().nodes[0].raw_disk);
    fails(
        parse("[service a]\nraw_disk = maybe\n"),
        2,
        "bad raw_disk \"maybe\" (yes or no)",
    );
    // With a `kurafsd` before or after it.
    let kurafsd = keeper("kurafsd", "/boot /dev/blk0");
    fails(load(&format!("{kurafsd}\n{alone}")), 9, "raw disk");
    fails(load(&format!("{alone}\n{kurafsd}")), 4, "raw disk");
    // On `kurafsd` itself.
    let text = "[service kurafsd]\nparent = init\nprogram = /boot/bin/kurafsd\nraw_disk = yes\n\
                ns = /boot /dev/blk0\n";
    fails(load(text), 4, "raw disk");
}

/// NET1 (phase 11 spec §5.1): only [`NET_HOLDER`]'s view keeps [`RAW_NET`], and only that exact
/// path. Any other node keeping it, a path below it, `/dev` whole or `/` is refused at its `ns`
/// line, in a configuration with or without `netd`.
#[test]
fn only_netd_keeps_dev_net0() {
    let netd = keeper("netd", "/boot /dev/net0");
    assert_eq!(
        load(&netd).unwrap().nodes[0].view_keeps(),
        ["/boot", "/dev/net0"]
    );
    for (ns, why) in [
        ("/boot /dev/net0", "network device"),
        ("/boot /dev/net0/x", "network device"),
        // `/dev` whole is refused by the disk's rule first (see below for the network one).
        ("/boot /dev", "raw disk"),
    ] {
        let text = format!("{netd}\n{}", keeper("other", ns));
        fails(load(&text), 9, why);
    }
    // Below `netd`'s own node is not the node.
    fails(
        load(&keeper("netd", "/boot /dev/net0/rx")),
        4,
        "network device",
    );
    // A keep beside the device is not a keep of it.
    let text = format!("{netd}\n{}", keeper("clock", "/boot /dev/rtc0 /dev/net1"));
    assert!(load(&text).is_ok());
}

/// NET1's test exception: `raw_net = yes` lifts the rule for a node in a configuration without
/// `netd`, as `raw_disk` does for the disk. It is refused in a configuration that has a
/// `netd`, wherever that node stands, and on `netd` itself.
#[test]
fn raw_net_only_without_netd() {
    let alone = "[service netraw]\nparent = init\nprogram = /boot/bin/netraw\nraw_net = yes\n\
                 ns = /dev/net0 /admin/devices\n";
    let config = load(alone).unwrap();
    assert!(config.nodes[0].raw_net);
    assert_eq!(config.nodes[0].key_lines.raw_net, 4);
    let no = "[service a]\nparent = init\nprogram = /boot/bin/a\nraw_net = no\n";
    assert!(!load(no).unwrap().nodes[0].raw_net);
    fails(
        parse("[service a]\nraw_net = maybe\n"),
        2,
        "bad raw_net \"maybe\" (yes or no)",
    );
    let netd = keeper("netd", "/boot /dev/net0");
    fails(load(&format!("{netd}\n{alone}")), 9, "network device");
    fails(load(&format!("{alone}\n{netd}")), 4, "network device");
    let on_netd = "[service netd]\nparent = init\nprogram = /boot/bin/netd\nraw_net = yes\n\
                   ns = /boot /dev/net0\n";
    fails(load(on_netd), 4, "network device");
}

/// The keep rule holds without `netd` too: a node keeping `/dev` whole needs `raw_net = yes`
/// (and `raw_disk = yes`, whose check comes first), as does a supervisor above it.
#[test]
fn dev_keep_needs_raw_net_even_without_netd() {
    let disk_only = "[service devdemo]\nparent = init\nprogram = /boot/bin/devdemo\nraw_disk = yes\n\
                     ns = /dev\n";
    fails(load(disk_only), 5, "network device");
    let both = disk_only.replace("raw_disk = yes\n", "raw_disk = yes\nraw_net = yes\n");
    assert!(load(&both).is_ok());
    // Without `raw_disk`, the disk's message comes first.
    let net_only = "[service devdemo]\nparent = init\nprogram = /boot/bin/devdemo\nraw_net = yes\n\
                    ns = /dev\n";
    fails(load(net_only), 5, "raw disk");
    // A device node only: no `raw_disk` needed.
    let dev_net0 = keeper("netraw", "/dev/net0");
    fails(load(&dev_net0), 4, "network device");
}

/// Phase 11 milestone 2 (Task 6): `netd` may name exactly [`RAW_NET`] as `ns_optional`, in
/// one stage or in the second, so a machine without a network card starts it after the keep
/// wait; the path is still a keep of `ns`, so NET1 still refuses any other view keeping it.
#[test]
fn netd_may_keep_net0_optionally() {
    let one = "[service netd]\nparent = init\nprogram = /boot/bin/netd\nns = /boot /dev/net0\n\
               ns_optional = /dev/net0\n";
    let config = load(one).unwrap();
    assert_eq!(config.nodes[0].ns_optional, [RAW_NET]);
    assert_eq!(config.nodes[0].view_keeps(), ["/boot", RAW_NET]);
    let second = "[service netd]\nparent = init\nprogram = /sys/services/netd\n\
                  ns = /boot /etc /dev/net0\nns_optional = /dev/net0\n";
    let (_, second) = two_stage(SHIPPED_FIRST, second).unwrap();
    assert_eq!(second.nodes[0].ns_optional, [RAW_NET]);
    // NET1 is unchanged: another view keeping the device is refused.
    fails(
        load(&format!("{one}\n{}", keeper("other", "/boot /dev/net0"))),
        10,
        "network device",
    );
}

/// The allowance is that one case alone: another node naming `/dev/net0`, or `netd` naming
/// any other path (with or beside the device), is still refused outside the rescue stage, in
/// one stage and in the second; and the path must be one of `ns`.
#[test]
fn ns_optional_elsewhere_is_still_refused() {
    let svc = |name: &str, ns: &str, optional: &str| {
        format!(
            "[service {name}]\nparent = init\nprogram = /boot/bin/{name}\nns = {ns}\n\
             ns_optional = {optional}\n"
        )
    };
    let alone = "ns_optional is for the rescue stage alone";
    for text in [
        svc("other", "/boot /dev/net0", "/dev/net0"),
        svc("netd", "/boot /etc /dev/net0", "/etc"),
        svc("netd", "/boot /etc /dev/net0", "/etc /dev/net0"),
        svc("netd", "/boot /dev/rtc0 /dev/net0", "/dev/rtc0"),
    ] {
        fails(load(&text), 5, alone);
    }
    let second =
        svc("other", "/boot /dev/net0", "/dev/net0").replace("/boot/bin/", "/sys/services/");
    let e = two_stage(SHIPPED_FIRST, &second).unwrap_err();
    assert!(e.reason.contains(alone), "{e:?}");
    let e = parse(&svc("netd", "/boot", "/dev/net0")).unwrap_err();
    assert!(e.reason.contains("is not one of ns"), "{e:?}");
}

/// Phase 11 milestone 2 (Task 6): `netd` in the shipped and test second stages, as the plan
/// gives it: from `/sys/services`, restarted always, its view `/boot`, `/etc` and the network
/// device (optional), publishing `/svc/net` and `/admin/net`.
#[test]
fn netd_is_configured() {
    for config in [shipped_normal(), shipped_login(), whole(DESKTOP_CONFIG)] {
        let n = config.nodes.iter().find(|n| n.name == NET_HOLDER).unwrap();
        assert_eq!(n.parent.as_deref(), Some(ROOT));
        assert_eq!(n.program.as_deref(), Some("/sys/services/netd"));
        assert_eq!(n.restart, Restart::Always);
        assert!(n.grants.is_empty());
        assert_eq!(n.ns, ["/boot", "/etc", RAW_NET]);
        assert_eq!(n.ns_optional, [RAW_NET]);
        assert_eq!(
            n.publish,
            [
                (String::new(), "/svc/net".to_string()),
                ("admin".to_string(), "/admin/net".to_string())
            ]
        );
        assert_eq!(n.limits.frames, Some(Amount::Exact(12288)));
        assert_eq!(n.limits.reserve_frames, Some(Amount::Exact(2048)));
        assert_eq!(n.limits.reserve_kernel_bytes, Some(Amount::Exact(1 << 20)));
        // NET1: no other view keeps the device.
        for other in config.nodes.iter().filter(|o| o.name != NET_HOLDER) {
            assert!(
                !other
                    .view_keeps()
                    .iter()
                    .any(|k| inside(RAW_NET, k) || inside(k, RAW_NET)),
                "{}",
                other.name
            );
        }
    }
}

/// Phase 11 milestone 3 (Task 4): `dnsd` in the shipped and test second stages, as the plan
/// gives it: from `/sys/services`, restarted always, an ordinary `netd` client with no grant
/// (its view `/boot`, `/etc` for `/etc/hosts`, and `/svc/net`), publishing `/svc/dns`, after
/// `netd`.
#[test]
fn dnsd_is_configured() {
    for config in [shipped_normal(), shipped_login(), whole(DESKTOP_CONFIG)] {
        let n = config.nodes.iter().find(|n| n.name == "dnsd").unwrap();
        assert_eq!(n.parent.as_deref(), Some(ROOT));
        assert_eq!(n.program.as_deref(), Some("/sys/services/dnsd"));
        assert_eq!(n.restart, Restart::Always);
        assert!(n.grants.is_empty());
        assert!(n.net_listen.is_empty());
        assert_eq!(n.ns, ["/boot", "/etc", "/svc/net"]);
        assert!(n.ns_optional.is_empty());
        assert_eq!(n.publish, [(String::new(), "/svc/dns".to_string())]);
        assert_eq!(n.limits.frames, Some(Amount::Exact(2048)));
        assert_eq!(n.limits.max_priority, Some(16));
        assert_eq!(n.limits.reserve_frames, None);
        let at = |name: &str| config.nodes.iter().position(|n| n.name == name).unwrap();
        assert!(at(NET_HOLDER) < at("dnsd"));
    }
}

/// Assistant design §4.1: `llmd` in the shipped and test second stages, as the plan gives it:
/// from `/sys/services`, restarted always, with no grant, its view the certificates and its list
/// of models (`/sys`, `/etc`) and the two network services, publishing `/svc/llm`, after `dnsd`
/// and before `logind`. No service that the system starts may ask a model: only `logind` and
/// `privd`, which keep `/svc` whole for the sessions and programs they start, have it at all.
#[test]
fn llmd_is_configured() {
    for config in [shipped_normal(), shipped_login(), whole(DESKTOP_CONFIG)] {
        let n = config.nodes.iter().find(|n| n.name == "llmd").unwrap();
        assert_eq!(n.parent.as_deref(), Some(ROOT));
        assert_eq!(n.program.as_deref(), Some("/sys/services/llmd"));
        assert_eq!(n.restart, Restart::Always);
        assert!(n.grants.is_empty());
        assert!(n.net_listen.is_empty());
        assert_eq!(n.ns, ["/boot", "/sys", "/etc", "/svc/net", "/svc/dns"]);
        assert!(n.ns_optional.is_empty());
        assert_eq!(n.publish, [(String::new(), "/svc/llm".to_string())]);
        assert_eq!(n.limits.frames, Some(Amount::Exact(16384)));
        assert_eq!(n.limits.max_priority, Some(16));
        assert_eq!(n.limits.reserve_frames, None);
        let at = |name: &str| config.nodes.iter().position(|n| n.name == name).unwrap();
        assert!(at("dnsd") < at("llmd") && at("llmd") < at("logind"));
        let holders: Vec<&str> = config
            .nodes
            .iter()
            .filter(|n| n.view_keeps().iter().any(|k| inside("/svc/llm", k)))
            .map(|n| n.name.as_str())
            .collect();
        assert_eq!(holders, ["logind", "privd"]);
    }
}

/// Assistant design §4.8: the model gets what a person sends it and nothing else. `llmd`, which
/// talks to it, has no way to the desktop: no path of `windowd`, `appd` or the display is in its
/// view, and it has no grant.
#[test]
fn llmd_can_reach_no_window() {
    use session_view::DESKTOP_VIEW;
    for config in [shipped_normal(), shipped_login(), whole(DESKTOP_CONFIG)] {
        let node = |name: &str| config.nodes.iter().find(|n| n.name == name);
        let llmd = node("llmd").unwrap();
        assert_eq!(llmd.ns, ["/boot", "/sys", "/etc", "/svc/net", "/svc/dns"]);
        assert!(llmd.ns_optional.is_empty() && llmd.grants.is_empty());
        let served = ["windowd", "appd", "dispd"].into_iter().filter_map(node);
        let served = served.flat_map(|n| n.publish.iter().map(|(_, path)| path.as_str()));
        let desktop = DESKTOP_VIEW.iter().copied();
        let paths: Vec<&str> = desktop
            .filter(|path| path.starts_with("/admin"))
            .chain(served)
            .collect();
        assert!(paths.contains(&"/admin/window/admission"));
        assert!(paths.contains(&"/svc/display"));
        for path in paths {
            for keep in &llmd.ns {
                assert!(!inside(path, keep) && !inside(keep, path), "{path}: {keep}");
            }
        }
    }
}

/// R81 (R85), P11: every shipped and test configuration checks, and the `/dev` keeps are the
/// stage 4 table: `clockd` the clock (phase 12 part A), `dispd` the keyboard and the mouse,
/// `kurafsd` the disk, `netd` the network device (phase 11, NET1); only the services boot's
/// `tests`, `devdemo`, `selftest` and `netraw` keep `/dev` whole, with `raw_disk = yes`, in a
/// configuration without `kurafsd`.
#[test]
fn shipped_views_keep_no_raw_disk() {
    let dispd = ("dispd", vec!["/dev/kbd0", "/dev/mouse0"]);
    let kurafsd = ("kurafsd", vec!["/dev/blk0"]);
    // Phase 11 milestone 2 (Task 6): the network service, in the second stages.
    let net0 = ("netd", vec!["/dev/net0"]);
    let clockd = ("clockd", vec!["/dev/rtc0"]);
    let dev_whole = |name| (name, vec!["/dev"]);
    for (name, text, want, raw) in [
        (
            "services.conf",
            include_str!("../../../user/conf/services.conf"),
            vec![clockd.clone(), dispd.clone(), kurafsd.clone(), net0.clone()],
            &[][..],
        ),
        (
            "testconf/services.conf",
            include_str!("../../../user/testconf/services.conf"),
            vec![
                clockd.clone(),
                dev_whole("tests"),
                dev_whole("devdemo"),
                dev_whole("selftest"),
                // Phase 11: the network card driver's guest check.
                dev_whole("netraw"),
            ],
            &["tests", "devdemo", "selftest", "netraw"][..],
        ),
        (
            "consoles.conf",
            include_str!("../../../user/testconf/consoles.conf"),
            vec![clockd.clone(), dispd.clone()],
            &[],
        ),
        (
            "login.conf",
            include_str!("../../../user/testconf/login.conf"),
            vec![clockd.clone(), dispd.clone(), kurafsd.clone(), net0.clone()],
            &[],
        ),
        (
            "kura.conf",
            include_str!("../../../user/testconf/kura.conf"),
            vec![clockd.clone(), kurafsd.clone()],
            &[],
        ),
    ] {
        let config = whole(text);
        let got: Vec<(&str, Vec<&str>)> = config
            .nodes
            .iter()
            .map(|n| {
                let dev: Vec<&str> = n
                    .view_keeps()
                    .into_iter()
                    .filter(|k| inside(k, DEV) || inside(DEV, k))
                    .collect();
                (n.name.as_str(), dev)
            })
            .filter(|(_, dev)| !dev.is_empty())
            .collect();
        assert_eq!(got, want, "{name}");
        let got_raw: Vec<&str> = config
            .nodes
            .iter()
            .filter(|n| n.raw_disk)
            .map(|n| n.name.as_str())
            .collect();
        assert_eq!(got_raw, raw, "{name}");
        // NET1: the same nodes say `raw_net = yes` (their `/dev` holds the network device), and
        // only the configurations with a second stage have a `netd` (phase 11 milestone 2,
        // Task 6), never one with a `raw_net` node.
        let got_raw_net: Vec<&str> = config
            .nodes
            .iter()
            .filter(|n| n.raw_net)
            .map(|n| n.name.as_str())
            .collect();
        assert_eq!(got_raw_net, raw, "{name}");
        assert_eq!(
            config.nodes.iter().any(|n| n.name == NET_HOLDER),
            name == "services.conf" || name == "login.conf",
            "{name}"
        );
        assert_eq!(
            config.nodes.iter().any(|n| n.name == DISK_HOLDER),
            raw.is_empty() && name != "consoles.conf",
            "{name}"
        );
    }
}

/// A first stage (R93): `devd` and `kurafsd`, which publishes `/sys` (lines 1–10).
const STAGE_ONE: &str = "[service devd]\nparent = init\nprogram = /boot/bin/devd\nbind = /dev\n\
                         publish = /svc/devices\n\n\
                         [service kurafsd]\nparent = init\nprogram = /boot/bin/kurafsd\n\
                         publish = sys:/sys bin:/bin\n";

/// A second stage's service `name` below `parent`, run from `/sys/services/NAME` (lines
/// 1–3), then `rest`.
fn stage_two(name: &str, parent: &str, rest: &str) -> String {
    format!("[service {name}]\nparent = {parent}\nprogram = /sys/services/{name}\n{rest}")
}

/// Asserts that `result` is an error at `line` whose reason contains `reason`.
#[track_caller]
fn two_fails(result: Result<(Config, Config), ConfigError>, line: u32, reason: &str) {
    match result {
        Ok(_) => panic!("loaded, expected line {line}: {reason}"),
        Err(e) => {
            assert_eq!(e.line, line, "{e:?}");
            assert!(e.reason.contains(reason), "{e:?} lacks {reason:?}");
        }
    }
}

/// R93: the two stages are checked as one configuration and come back apart; a stage-2
/// program may lie below `/sys` (or `/boot`), and a stage-2 node's parent may be `init`.
#[test]
fn two_stage_merges_and_checks() {
    assert_eq!(BOOT_CONFIG, "/boot/etc/services.conf");
    assert_eq!(SYSTEM_CONFIG, "/sys/etc/services.conf");
    assert_eq!(SYS, "/sys");
    let (first, second) = two_stage(STAGE_ONE, &stage_two("accountd", "init", "")).unwrap();
    let names = |c: &Config| c.nodes.iter().map(|n| n.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&first), ["devd", "kurafsd"]);
    assert_eq!(names(&second), ["accountd"]);
    assert_eq!(
        second.nodes[0].program.as_deref(),
        Some("/sys/services/accountd")
    );
    assert_eq!(second.children_of(ROOT).count(), 1);
    assert!(first.publishes(SYS));
    assert!(!first.publishes("/bin/x"));
    assert!(!second.publishes(SYS));
    // A stage-2 supervisor is a parent of stage 2, and `/boot` programs are fine there too.
    let tree = "[supervisor consoles]\nparent = init\nns = /boot /sys\n\n\
                [service console1]\nparent = consoles\nprogram = /boot/bin/consoled\n\n\
                [service shell]\nparent = consoles\nprogram = /sys/bin/fude\n";
    let (_, second) = two_stage(STAGE_ONE, tree).unwrap();
    assert_eq!(second.children_of("consoles").count(), 2);
    // An empty second stage (the shipped one until Task 9).
    let (first, second) = two_stage(STAGE_ONE, "# nothing yet\n").unwrap();
    assert_eq!((first.nodes.len(), second.nodes.len()), (2, 0));
    // Below `/sys` means below it: not `/sys` itself, nor a name that only starts like it.
    two_fails(
        two_stage(
            STAGE_ONE,
            &stage_two("a", "init", "").replace("/sys/services/a", "/sys"),
        ),
        3,
        "is not under /boot/ or /sys/",
    );
    two_fails(
        two_stage(
            STAGE_ONE,
            &stage_two("a", "init", "").replace("/sys/services/a", "/system/a"),
        ),
        3,
        "is not under /boot/ or /sys/",
    );
}

/// R93: a name is taken once across both stages.
#[test]
fn two_stage_refuses_a_name_twice() {
    two_fails(
        two_stage(STAGE_ONE, &stage_two("devd", "init", "")),
        1,
        "duplicate name \"devd\"",
    );
    two_fails(
        two_stage(
            STAGE_ONE,
            &format!(
                "{}\n{}",
                stage_two("a", "init", ""),
                stage_two("a", "init", "")
            ),
        ),
        5,
        "duplicate name \"a\"",
    );
}

/// R93: stage 1 runs before `/sys` is served, so its programs lie below `/boot` alone.
#[test]
fn two_stage_refuses_sys_program_in_stage_one() {
    let first = format!("{STAGE_ONE}\n{}", stage_two("early", "init", ""));
    two_fails(
        two_stage(&first, ""),
        14,
        "program \"/sys/services/early\" is not under /boot/",
    );
}

/// R93: a stage-2 node's parent is `init` or a stage-2 supervisor: a stage-1 supervisor has
/// read its children already when stage 2 is read.
#[test]
fn two_stage_refuses_stage_one_parent_of_stage_two() {
    let first = format!("{STAGE_ONE}\n[supervisor early]\nparent = init\n");
    two_fails(
        two_stage(&first, &stage_two("late", "early", "")),
        2,
        "parent \"early\" is a supervisor of the first stage",
    );
    // A stage-1 node's parent cannot be a stage-2 supervisor either: it is defined later.
    let first = format!(
        "{STAGE_ONE}\n{}",
        "[service x]\nparent = late\nprogram = /boot/bin/x\n"
    );
    two_fails(
        two_stage(&first, "[supervisor late]\nparent = init\n"),
        13,
        "parent \"late\" is defined later",
    );
}

/// R85, R93: one check over both stages keeps the raw-disk rule global: `raw_disk = yes` in
/// stage 2 is refused when `kurafsd` is in stage 1.
#[test]
fn two_stage_raw_disk_across_stages() {
    two_fails(
        two_stage(
            STAGE_ONE,
            &stage_two("probe", "init", "raw_disk = yes\nns = /dev\n"),
        ),
        4,
        "raw disk",
    );
    // And a stage-2 view keeping what stage 1 serves is fine: `/sys` is `kurafsd`'s mount.
    two_stage(STAGE_ONE, &stage_two("reader", "init", "ns = /boot /sys\n")).unwrap();
}

/// The two shipped stages, `first` and `second`, checked as one ([`two_stage`]) and merged
/// into one list (stage 1's nodes first): what a test of the whole shipped configuration reads
/// since the services moved to `/sys/etc/services.conf` (phase 10 stage 4, Task 9).
fn shipped(first: &str, second: &str) -> Config {
    let (first, second) = two_stage(first, second).unwrap();
    Config {
        nodes: first.nodes.into_iter().chain(second.nodes).collect(),
    }
}

/// A configuration file of `user/conf` or `user/testconf` as the system reads it (phase 10
/// stage 4, Task 9): a first stage that has a second stage on `/sys` (the shipped one, and
/// the login boot's, which the Doom boot shares) merged with it ([`shipped`]); any other file
/// alone.
fn whole(text: &str) -> Config {
    const PAIRS: [(&str, &str); 6] = [
        (DESKTOP_CONFIG, DESKTOP_TEST_SYSTEM),
        (TERMINAL_CONFIG, DESKTOP_SYSTEM),
        (GRAPHICAL_LOGIN_CONFIG, DESKTOP_SYSTEM),
        (include_str!("../../../user/testconf/desktop.conf"), DESKTOP_SYSTEM),
        (
            include_str!("../../../user/conf/services.conf"),
            include_str!("../../../user/conf/services-system.conf"),
        ),
        (
            include_str!("../../../user/testconf/login.conf"),
            include_str!("../../../user/testconf/login-system.conf"),
        ),
    ];
    match PAIRS.iter().find(|(first, _)| *first == text) {
        Some((first, second)) => shipped(first, second),
        None => load(text).unwrap(),
    }
}

/// The shipped pair: `user/conf/services.conf` and `user/conf/services-system.conf`.
fn shipped_normal() -> Config {
    shipped(
        include_str!("../../../user/conf/services.conf"),
        include_str!("../../../user/conf/services-system.conf"),
    )
}

/// The login boot's pair: `user/testconf/login.conf` and `user/testconf/login-system.conf`.
fn shipped_login() -> Config {
    shipped(
        include_str!("../../../user/testconf/login.conf"),
        include_str!("../../../user/testconf/login-system.conf"),
    )
}

/// P2 (Task 8), Task 9 (R94): the shipped second stages, `user/conf/services-system.conf` and
/// `user/testconf/login-system.conf`, load with their first stages. Stage 1 is the early set
/// (`devd`, `clockd`, `dispd`, `logscreen`, `kurafsd`, which publishes `/sys`); stage 2 holds the rest,
/// its services run from `/sys/services/NAME`, and `consoled` from `/boot`.
#[test]
fn shipped_two_stages_check() {
    let names = |c: &Config| c.nodes.iter().map(|n| n.name.clone()).collect::<Vec<_>>();
    let roots = |c: &Config| {
        c.children_of(ROOT)
            .map(|n| n.name.clone())
            .collect::<Vec<_>>()
    };
    let consoles = ["console1", "console2", "console3", "console4", "console5"];
    for (first, second, extra) in [
        (
            include_str!("../../../user/conf/services.conf"),
            include_str!("../../../user/conf/services-system.conf"),
            &[][..],
        ),
        (
            include_str!("../../../user/testconf/login.conf"),
            include_str!("../../../user/testconf/login-system.conf"),
            &[
                "checker",
                "verifytest",
                "netcheck",
                "dnsfake",
                "dnscheck",
                "httpfake",
                "ncpeer",
                "stdnet",
                "stdnet-nonet",
                "tlsfake",
                "llmfake",
            ][..],
        ),
    ] {
        let (first, second) = two_stage(first, second).unwrap();
        assert!(first.publishes(SYS));
        assert_eq!(
            names(&first),
            ["devd", "clockd", "dispd", "logscreen", "kurafsd"]
        );
        let mut want_roots = vec![
            "accountd", "netd", "dnsd", "llmd", "ramfsd", "logind", "privd", "consoles",
        ];
        want_roots.extend(extra);
        assert_eq!(roots(&second), want_roots);
        assert_eq!(
            second
                .children_of("consoles")
                .map(|n| n.name.clone())
                .collect::<Vec<_>>(),
            consoles
        );
        for node in &second.nodes {
            let program = node.program.as_deref();
            match node.name.as_str() {
                // `tlsfake` and `llmfake` too, a test's: their size stays out of the memory a boot
                // holds for good.
                "accountd" | "netd" | "dnsd" | "llmd" | "ramfsd" | "logind" | "privd"
                | "tlsfake" | "llmfake" => {
                    assert_eq!(
                        program,
                        Some(format!("/sys/services/{}", node.name).as_str())
                    )
                }
                "consoles" => {
                    assert_eq!(program, None);
                    // It reads its children from `/sys/etc/services.conf`.
                    assert!(node.view_keeps().contains(&SYS), "{:?}", node.ns);
                }
                name if consoles.contains(&name) => {
                    assert_eq!(program, Some("/boot/bin/consoled"));
                    assert!(!node.view_keeps().contains(&SYS), "{name}");
                }
                // `stdnet` again, without the network.
                "stdnet-nonet" => assert_eq!(program, Some("/boot/bin/stdnet")),
                name => assert_eq!(program, Some(format!("/boot/bin/{name}").as_str())),
            }
        }
    }
}

/// `stop_wait` (shutdown spec §6.4.1): absent it is [`DEFAULT_STOP_WAIT_S`]; written it is 1
/// to 120 seconds, and anything else is refused at its line.
#[test]
fn stop_wait_parsed() {
    let svc = |keys: &str| format!("[service a]\nparent = init\nprogram = /boot/bin/a\n{keys}\n");
    assert_eq!(DEFAULT_STOP_WAIT_S, 2);
    assert_eq!(load(&svc("")).unwrap().nodes[0].stop_wait_s, 2);
    let config = load(&svc("stop_wait = 20")).unwrap();
    assert_eq!(config.nodes[0].stop_wait_s, 20);
    assert_eq!(config.nodes[0].key_lines.stop_wait, 4);
    assert_eq!(load(&svc("stop_wait = 1")).unwrap().nodes[0].stop_wait_s, 1);
    assert_eq!(
        load(&svc("stop_wait = 120")).unwrap().nodes[0].stop_wait_s,
        120
    );
    for bad in ["0", "121", "x", "-3", "2s", "99999999999"] {
        fails(
            load(&svc(&format!("stop_wait = {bad}"))),
            4,
            "bad stop_wait",
        );
    }
    fails(
        load(&svc("stop_wait = 2\nstop_wait = 3")),
        5,
        "duplicate key",
    );
    // A driver takes it too, from drivers.conf.
    let drivers = "[driver d]\nmatch = isa:rtc\nprogram = /boot/bin/rtc\nstop_wait = 3\n";
    assert_eq!(load_drivers(drivers).unwrap().nodes[0].stop_wait_s, 3);
    fails(
        load_drivers(&drivers.replace("= 3", "= 0")),
        4,
        "bad stop_wait",
    );
    let plain = "[driver d]\nmatch = isa:rtc\nprogram = /boot/bin/rtc\n";
    assert_eq!(load_drivers(plain).unwrap().nodes[0].stop_wait_s, 2);
}

/// `n` services of the supervisor `s`, named `c0`...
fn children(n: usize) -> String {
    (0..n)
        .map(|i| format!("[service c{i}]\nparent = s\nprogram = /boot/bin/a\n\n"))
        .collect()
}

/// A supervisor that writes no `stop_wait` gets one more than the sum of its children's,
/// children first: a nested supervisor counts its own worked-out value.
#[test]
fn supervisor_stop_wait_worked_out() {
    let config = load(&under_supervisor("", &children(5))).unwrap();
    assert_eq!(config.nodes[0].stop_wait_s, 11);
    // A child that writes one counts as written.
    let text = under_supervisor(
        "",
        &children(5).replace("/a\n\n[service c4", "/a\nstop_wait = 5\n\n[service c4"),
    );
    assert_eq!(load(&text).unwrap().nodes[0].stop_wait_s, 14);
    // `t` is `s`'s child, with two children of its own (5) and a service of 4: 5 + 4 + 1.
    let text = "[supervisor s]\nparent = init\n\n\
        [supervisor t]\nparent = s\n\n\
        [service a]\nparent = t\nprogram = /boot/bin/a\n\n\
        [service b]\nparent = t\nprogram = /boot/bin/a\n\n\
        [service c]\nparent = s\nprogram = /boot/bin/a\nstop_wait = 4\n";
    let config = load(text).unwrap();
    assert_eq!(config.nodes[1].stop_wait_s, 5);
    assert_eq!(config.nodes[0].stop_wait_s, 10);
    // No children: 1.
    assert_eq!(
        load("[supervisor e]\nparent = init\n").unwrap().nodes[0].stop_wait_s,
        1
    );
}

/// A written supervisor `stop_wait` must cover its children's: 11 for five of 2, so 10 is
/// refused at its line and 12 accepted; and one over 120 is refused.
#[test]
fn supervisor_stop_wait_covers_children() {
    fails(
        load(&under_supervisor("stop_wait = 10", &children(5))),
        3,
        "stop_wait 10 is below 11",
    );
    for ok in [11, 12] {
        let text = under_supervisor(&format!("stop_wait = {ok}"), &children(5));
        assert_eq!(load(&text).unwrap().nodes[0].stop_wait_s, ok);
    }
    // Worked out above the most a wait may be.
    let big = (0..7)
        .map(|i| format!("[service c{i}]\nparent = s\nprogram = /boot/bin/a\nstop_wait = 20\n\n"))
        .collect::<String>();
    fails(load(&under_supervisor("", &big)), 1, "outside 1 to 120");
    // A nested supervisor's written value is checked against its children's too.
    let text = "[supervisor s]\nparent = init\n\n\
        [supervisor t]\nparent = s\nstop_wait = 2\n\n\
        [service a]\nparent = t\nprogram = /boot/bin/a\n";
    fails(load(text), 6, "below 3");
}

/// The drivers `devd` may start: each architecture's file, without the virtio GPU's section
/// (`gpu.conf`, appended when the profile asks for it) and with it.
fn every_drivers_conf() -> Vec<Config> {
    let gpu = include_str!("../../../user/conf/gpu.conf");
    [
        include_str!("../../../user/conf/drivers.conf"),
        include_str!("../../../user/conf/drivers-arm.conf"),
    ]
    .into_iter()
    .flat_map(|text| [text.to_string(), format!("{text}\n{gpu}")])
    .map(|text| load_drivers(&text).unwrap())
    .collect()
}

/// `devd`'s children are in drivers.conf, which `Config::check` cannot see: its written
/// `stop_wait` covers its drivers' (the sum and 1) in every configuration that runs the
/// shipped drivers.conf, and the other shipped waits are as the spec says.
#[test]
fn devd_covers_its_drivers() {
    let drivers = load_drivers(include_str!("../../../user/conf/drivers.conf")).unwrap();
    let need: u32 = drivers.nodes.iter().map(|d| d.stop_wait_s).sum::<u32>() + 1;
    // 2 s for each of the four, 1 for `virtio-net` (phase 11), and 1 more.
    assert_eq!(need, 10);
    // KuraFS 6K-1: every architecture's drivers, with the virtio GPU's: the most is ARM's seven
    // (six of 2 s and `virtio-net`'s 1 s; x86 with the GPU: 12).
    let most = every_drivers_conf()
        .iter()
        .map(|d| d.nodes.iter().map(|d| d.stop_wait_s).sum::<u32>() + 1)
        .max()
        .unwrap();
    assert_eq!(most, 14);
    for (name, text) in [
        (
            "services.conf",
            include_str!("../../../user/conf/services.conf"),
        ),
        (
            "desktop.conf",
            include_str!("../../../user/testconf/desktop.conf"),
        ),
        (
            "arm-boot-services.conf",
            include_str!("../../../user/testconf/arm-boot-services.conf"),
        ),
        (
            "login.conf",
            include_str!("../../../user/testconf/login.conf"),
        ),
        (
            "kura.conf",
            include_str!("../../../user/testconf/kura.conf"),
        ),
    ] {
        let config = load(text).unwrap();
        let wait = |n: &str| {
            config
                .nodes
                .iter()
                .find(|x| x.name == n)
                .unwrap()
                .stop_wait_s
        };
        assert!(wait("devd") >= most, "{name}");
        assert_eq!(wait("devd"), 14, "{name}");
        assert_eq!(wait("kurafsd"), 20, "{name}");
    }
    let normal = shipped_normal();
    let consoles = normal.nodes.iter().find(|n| n.name == "consoles").unwrap();
    assert_eq!(consoles.stop_wait_s, 11);
}

/// KuraFS 6K-1b: `devd`'s reserve covers its own leaf job's (512 frames, 1 MiB) and every
/// driver's it starts, on both architectures, with and without the virtio GPU's (`gpu.conf`),
/// in every configuration that runs it. The most is ARM's seven with the GPU: 1696 frames and
/// 3.125 MiB of drivers, 2208 frames and 4.125 MiB in all, of 2304 and 4.25 MiB. x86's six with
/// the GPU come to 2016 frames and 3.875 MiB.
#[test]
fn devd_reserve_covers_its_drivers() {
    const OWN_FRAMES: u64 = 512;
    const OWN_BYTES: u64 = 1 << 20;
    let exact = |a: Option<Amount>| match a {
        Some(Amount::Exact(n)) => n,
        other => panic!("not an exact reserve: {other:?}"),
    };
    let mut most = (0, 0);
    for drivers in every_drivers_conf() {
        let sum = |f: fn(&Limits) -> Option<Amount>| -> u64 {
            drivers.nodes.iter().map(|d| exact(f(&d.limits))).sum()
        };
        let frames = sum(|l| l.reserve_frames) + OWN_FRAMES;
        let bytes = sum(|l| l.reserve_kernel_bytes) + OWN_BYTES;
        most = (most.0.max(frames), most.1.max(bytes));
    }
    assert_eq!(most, (2208, 4 * (1 << 20) + (1 << 17)));
    for text in [
        include_str!("../../../user/conf/services.conf"),
        include_str!("../../../user/testconf/desktop.conf"),
        include_str!("../../../user/testconf/arm-boot-services.conf"),
        include_str!("../../../user/testconf/login.conf"),
        include_str!("../../../user/testconf/kura.conf"),
        include_str!("../../../user/testconf/consoles.conf"),
        include_str!("../../../user/testconf/services.conf"),
    ] {
        let config = load(text).unwrap();
        let devd = config.nodes.iter().find(|x| x.name == "devd").unwrap();
        assert!(exact(devd.limits.reserve_frames) >= most.0);
        assert!(exact(devd.limits.reserve_kernel_bytes) >= most.1);
    }
}

/// A configuration with `privd`-like and other nodes, for the power node's rules.
fn with_ns(name: &str, ns: &str) -> String {
    format!("[service {name}]\nparent = init\nprogram = /boot/bin/a\nns = {ns}\n")
}

/// `/admin/power` is `init`'s: no node publishes at, inside or above it; only `privd` keeps it,
/// and no node keeps `/admin` or `/`, which would hold it.
#[test]
fn power_node_rules() {
    assert_eq!(POWER_NODE, "/admin/power");
    assert_eq!(POWER_NODE_HOLDER, "privd");
    for publish in [
        "/admin/power",
        "/admin/power/x",
        "p:/admin/power",
        "p:/admin/power/x/y",
        "/admin",
    ] {
        let text =
            format!("[service a]\nparent = init\nprogram = /boot/bin/a\npublish = {publish}\n");
        fails(load(&text), 4, "overlaps /admin/power");
    }
    assert!(
        load("[service a]\nparent = init\nprogram = /boot/bin/a\npublish = p:/admin/powers\n")
            .is_ok()
    );
    // KuraFS 6M-3b-2: no bind scope at, inside or above it either.
    for bind in ["/admin/power", "/admin/power/x", "/admin"] {
        let text = format!("[supervisor s]\nparent = init\nbind = {bind}\n");
        fails(load(&text), 3, "overlaps /admin/power");
    }
    // `privd` keeps it, and what lies inside it.
    assert!(load(&with_ns("privd", "/boot /admin/power")).is_ok());
    assert!(load(&with_ns("privd", "/admin/power/x")).is_ok());
    // No other node does.
    fails(
        load(&with_ns("logind", "/boot /admin/power")),
        4,
        "only privd's view keeps",
    );
    fails(
        load(&with_ns("logind", "/admin/power/x")),
        4,
        "/admin/power",
    );
    // `/admin` and `/` hold it, for any node (as for the storage node).
    for name in ["privd", "logind"] {
        for ns in ["/admin", "/"] {
            // (`/admin` and `/` also hold the storage node, which is refused first.)
            fails(load(&with_ns(name, ns)), 4, "which only");
        }
    }
    // A supervisor below `init` that lists none is fine; one that keeps `/` is not.
    fails(
        load("[supervisor s]\nparent = init\nns = /\n"),
        3,
        "which only",
    );
}

/// `/admin/display/notice` is reached from `init`'s view alone: no `ns` keep at, inside or
/// above it, for any node, `privd` included.
#[test]
fn notice_node_kept_by_none() {
    assert_eq!(NOTICE_NODE, "/admin/display/notice");
    for name in ["privd", "dispd", "logind"] {
        for ns in [
            "/admin/display/notice",
            "/admin/display/notice/x",
            "/admin/display",
            "/admin",
            "/",
        ] {
            let result = load(&with_ns(name, ns));
            assert!(result.is_err(), "{name} {ns}");
        }
    }
    fails(
        load(&with_ns("dispd", "/admin/display/notice")),
        4,
        "overlaps /admin/display/notice",
    );
    // The paths beside it stay as they were.
    assert!(load(&with_ns("privd", "/admin/display/prompt")).is_ok());
    assert!(load(&with_ns("logind", "/admin/display/marks")).is_ok());
}

/// `/admin/display/startup-key` (KuraFS 6J-3) is reached from `init`'s view alone, as the
/// notice node: no `ns` keep at, inside or above it, for any node, `dispd` and `privd`
/// included; the shipped configurations that start `dispd` publish it and pass.
#[test]
fn startup_key_node_kept_by_none() {
    assert_eq!(STARTUP_KEY_NODE, "/admin/display/startup-key");
    for name in ["privd", "dispd", "logind", "kurafsd"] {
        for ns in [
            "/admin/display/startup-key",
            "/admin/display/startup-key/x",
            "/admin/display",
            "/admin",
            "/",
        ] {
            let result = load(&with_ns(name, ns));
            assert!(result.is_err(), "{name} {ns}");
        }
    }
    fails(
        load(&with_ns("logind", "/admin/display/startup-key")),
        4,
        "overlaps /admin/display/startup-key",
    );
    // A name that only starts the same is another path.
    assert!(load(&with_ns("logind", "/admin/display/startup-keys")).is_ok());
    assert!(load(&with_ns("privd", "/admin/display/prompt")).is_ok());
    for (file, text) in [
        (
            "services.conf",
            include_str!("../../../user/conf/services.conf"),
        ),
        (
            "consoles.conf",
            include_str!("../../../user/testconf/consoles.conf"),
        ),
        (
            "login.conf",
            include_str!("../../../user/testconf/login.conf"),
        ),
        (
            "desktop.conf",
            include_str!("../../../user/testconf/desktop.conf"),
        ),
        (
            "arm-boot-services.conf",
            include_str!("../../../user/testconf/arm-boot-services.conf"),
        ),
    ] {
        let config = load(text).unwrap_or_else(|e| panic!("{file}: {e:?}"));
        let publishers: Vec<_> = config
            .nodes
            .iter()
            .filter(|n| n.publish.iter().any(|(_, p)| p == STARTUP_KEY_NODE))
            .map(|n| {
                (
                    n.name.as_str(),
                    n.publish.iter().any(|p| p.0 == "startup-key"),
                )
            })
            .collect();
        assert_eq!(publishers, [("dispd", true)], "{file}");
    }
}

/// A session's view does not keep the power node; the root programs' view adds it.
#[test]
fn session_keep_lacks_power() {
    for k in session_view::KEEP {
        assert!(!inside(k, POWER_NODE) && !inside(POWER_NODE, k), "{k}");
    }
    assert_eq!(session_view::ROOT_EXTRA, [POWER_NODE]);
}

/// KuraFS 6M-3b-2: no session's view, nor a root program's (`privd` derives both from the
/// session keep list), ever holds the setup node: only `logind`'s view keeps it.
#[test]
fn session_keep_lacks_the_setup_node() {
    for k in session_view::KEEP
        .iter()
        .chain(session_view::ROOT_EXTRA.iter())
    {
        assert!(!inside(k, SETUP_NODE) && !inside(SETUP_NODE, k), "{k}");
    }
}

/// Shutdown Task 8 (pre-flight PF1, Task 4's m19): in both configurations that start `privd`,
/// its view keeps the power node (bound by `init` before any child starts, so it is there when
/// `privd`'s view is made), and the configuration still passes its checks (the keep is
/// `POWER_NODE_HOLDER`'s alone).
#[test]
fn privd_keeps_the_power_node() {
    for text in [
        include_str!("../../../user/conf/services.conf"),
        include_str!("../../../user/testconf/login.conf"),
    ] {
        let config = whole(text);
        let privd = config.nodes.iter().find(|n| n.name == "privd").unwrap();
        assert!(privd.ns.iter().any(|p| p == POWER_NODE), "{:?}", privd.ns);
        for node in config.nodes.iter().filter(|n| n.name != POWER_NODE_HOLDER) {
            assert!(
                !node.ns.iter().any(|p| inside(POWER_NODE, p)),
                "{}: {:?}",
                node.name,
                node.ns
            );
        }
    }
}

/// The network card is the same on both architectures but for the address ARM's file gives
/// every function.
#[test]
fn both_architectures_drive_the_network_card_alike() {
    let net = |text: &str| {
        let drivers = load_drivers(text).unwrap();
        let mut found = drivers.nodes.into_iter().filter(|n| n.name == "virtio-net");
        let net = found.next().expect("a virtio-net section");
        (net.program, net.publish, net.limits, net.stop_wait_s)
    };
    assert_eq!(
        net(include_str!("../../../user/conf/drivers-arm.conf")),
        net(include_str!("../../../user/conf/drivers.conf"))
    );
}

#[test]
fn arm_drivers_select_pci_roles_independently_of_enumeration() {
    let source = include_str!("../../../user/conf/drivers-arm.conf");
    let config = load_drivers(source).unwrap();
    let devices = [
        (0x38, 0x1041), (0x28, 0x1052), (0x18, 0x1042), (0x20, 0x1052), (0x10, 0x1042),
    ];
    for (name, expected) in [
        ("keyboard", 0x20), ("mouse", 0x28), ("virtio-blk", 0x10), ("virtio-net", 0x38),
    ] {
        let selector = config.nodes.iter().find(|n| n.name == name).unwrap().matches.as_ref().unwrap();
        let hits: Vec<_> = devices.iter().filter_map(|&(id, dev)| {
            selector.accepts_pci(0x1af4, dev, id).then_some(id)
        }).collect();
        assert_eq!(hits, [expected]);
        assert!(!selector.accepts_pci(0xffff, 0x1052, expected));
        assert!(!selector.accepts_pci(0x1af4, 0x1042, 0x18));
    }
    for bad in ["00:04.0", "00:20.0", "00:01.8", "000:01.0", "00:01", "+0:00.0"] {
        assert!(load_drivers(&source.replace("00:05.0", bad)).is_err(), "{bad}");
    }
}
/// A first stage for the rescue stage (6J-5): `devd`, `dispd` answering the startup key, and
/// `kurafsd` with the storage node (lines 1–14).
const RESCUE_FIRST: &str = "[service devd]\nparent = init\nprogram = /boot/bin/devd\nbind = /dev\n\
                            publish = /svc/devices\n\n\
                            [service dispd]\nparent = init\nprogram = /boot/bin/dispd\n\
                            publish = /svc/display startup-key:/admin/display/startup-key\n\n\
                            [service kurafsd]\nparent = init\nprogram = /boot/bin/kurafsd\n\
                            publish = sys:/sys bin:/bin storage:/admin/kurafs-storage\n\
                            ns = /boot /dev/blk0\n";

/// A rescue-stage `kurafsd` (lines 1–6) with `args`, then `rest`.
fn rescue_kurafsd(args: &str, rest: &str) -> String {
    format!(
        "[service kurafsd]\nparent = init\nprogram = /boot/bin/kurafsd\n{args}\n\
         publish = sys:/pool/sys home:/pool/home storage:/admin/kurafs-storage\nns = /boot /dev/blk0\n{rest}"
    )
}

/// Asserts that `result` is an error at `line` whose reason contains `reason`.
#[track_caller]
fn rescue_fails(result: Result<Rescue, ConfigError>, line: u32, reason: &str) {
    match result {
        Ok(_) => panic!("loaded, expected line {line}: {reason}"),
        Err(e) => {
            assert_eq!(e.line, line, "{e:?}");
            assert!(e.reason.contains(reason), "{e:?} lacks {reason:?}");
        }
    }
}

/// 6J-5: the rescue stage replaces the first stage's `kurafsd` with `kurafsd rescue`, holds it
/// back, and adds nodes of its own; the first stage comes back as parsed.
#[test]
fn rescue_stage_replaces_the_storage_service() {
    assert_eq!(RESCUE_CONFIG, "/boot/etc/rescue.conf");
    assert_eq!(RESCUE_ARG, "rescue");
    let added = "\n[service probe]\nparent = init\nprogram = /boot/bin/probe\n";
    let stage = rescue_stage_with(
        RESCUE_FIRST,
        &rescue_kurafsd("args = rescue", added),
        &["probe"],
    )
    .unwrap();
    let names = |c: &Config| c.nodes.iter().map(|n| n.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&stage.first), ["devd", "dispd", "kurafsd"]);
    assert_eq!(names(&stage.rescue), ["kurafsd", "probe"]);
    assert!(stage.held("kurafsd"));
    assert!(!stage.held("devd") && !stage.held("dispd") && !stage.held("probe2"));
    assert_eq!(stage.rescue.nodes[0].args, ["rescue"]);
    assert!(stage.first.nodes[2].args.is_empty());
    // Every node the rescue `kurafsd` may publish, and the storage node is one of them.
    let all = RESCUE_NODES
        .iter()
        .map(|n| {
            if *n == "storage" {
                "storage:/admin/kurafs-storage".to_string()
            } else {
                format!("{n}:/pool/{n}")
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    let text = format!(
        "[service kurafsd]\nparent = init\nprogram = /boot/bin/kurafsd\nargs = rescue\n\
         publish = {all}\nns = /boot /dev/blk0\n"
    );
    rescue_stage(RESCUE_FIRST, &text).unwrap();
}

/// 6J-5: the shipped rescue stage loads with the shipped first stage: it replaces `kurafsd`
/// alone, with `kurafsd rescue`, its nodes the normal one's but `admin` and `control`; since
/// 6J-6 it adds the one local console's pieces, `ramfsd`, `rescued` and `console1`.
#[test]
fn the_shipped_rescue_stage_loads() {
    let stage = rescue_stage(
        include_str!("../../../user/conf/services.conf"),
        include_str!("../../../user/conf/rescue.conf"),
    )
    .unwrap();
    let names: Vec<&str> = stage.rescue.nodes.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(
        names,
        ["kurafsd", "ramfsd", "rescued", "console1", "account-check"]
    );
    let rescue = &stage.rescue.nodes[0];
    assert_eq!(rescue.name, DISK_HOLDER);
    assert_eq!(rescue.args, [RESCUE_ARG]);
    assert!(!rescue.grants.contains(&Grant::CodeAuthority));
    let normal = stage
        .first
        .nodes
        .iter()
        .find(|n| n.name == DISK_HOLDER)
        .unwrap();
    let nodes = |n: &Node| n.publish.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>();
    let mut expect = nodes(normal);
    expect.retain(|k| k != "admin" && k != "control");
    assert_eq!(nodes(rescue), expect);
    for (name, path) in &rescue.publish {
        if name != "storage" {
            assert_eq!(*path, format!("/pool/{name}"));
        }
    }
    // Both disks may be absent at recovery startup. The normal writer still
    // requires the pool disk and never keeps the export disk.
    let mut ns = normal.ns.clone();
    ns.insert(2, EXPORT_DISK.to_string());
    assert_eq!(rescue.ns, ns);
    assert_eq!(rescue.ns_optional, [RAW_DISK, EXPORT_DISK]);
    assert!(normal.ns_optional.is_empty());
    assert!(!normal.ns.iter().any(|k| k == EXPORT_DISK));
    assert_eq!(rescue.stop_wait_s, normal.stop_wait_s);
    assert!(stage.held(DISK_HOLDER));
    for kept in ["devd", "clockd", "dispd", "logscreen"] {
        assert!(!stage.held(kept), "{kept}");
    }
    // `clockd` sets the clock in rescue too (phase 12 part A): the first stage's own, as the
    // rescue stage neither replaces nor names it.
    assert!(
        stage
            .first
            .nodes
            .iter()
            .any(|n| n.name == CLOCK_AUTHORITY_HOLDER)
    );
    assert!(!names.contains(&CLOCK_AUTHORITY_HOLDER));
}

/// 6J-5: the rescue stage's `kurafsd` is `kurafsd rescue`, word for word, publishing only its
/// tree's nodes and the storage node, which it must publish.
#[test]
fn rescue_stage_kurafsd_is_rescue_mode_only() {
    for args in ["", "args = rescue now", "args = other", "args = RESCUE"] {
        rescue_fails(
            rescue_stage(RESCUE_FIRST, &rescue_kurafsd(args, "")),
            1,
            "takes exactly args = rescue",
        );
    }
    for extra in ["admin:/admin/homes", "control:/admin/kurafs", "/svc/kura"] {
        let text = rescue_kurafsd("args = rescue", "").replace(
            "storage:/admin/kurafs-storage",
            &format!("storage:/admin/kurafs-storage {extra}"),
        );
        rescue_fails(rescue_stage(RESCUE_FIRST, &text), 5, "publishes");
    }
    // Below /pool too: the homes and control nodes are not the tree's.
    for extra in ["admin:/pool/admin", "control:/pool/control", "/pool/svc"] {
        let text = rescue_kurafsd("args = rescue", "").replace(
            "storage:/admin/kurafs-storage",
            &format!("storage:/admin/kurafs-storage {extra}"),
        );
        rescue_fails(
            rescue_stage(RESCUE_FIRST, &text),
            5,
            "only its tree's nodes and storage",
        );
    }
    let text = rescue_kurafsd("args = rescue", "").replace(" storage:/admin/kurafs-storage", "");
    rescue_fails(
        rescue_stage(RESCUE_FIRST, &text),
        5,
        "must publish storage:",
    );
    // The tree's nodes below /pool alone: never where the installed system stands.
    for (from, to) in [
        ("sys:/pool/sys", "sys:/sys"),
        ("home:/pool/home", "home:/home"),
        ("sys:/pool/sys", "sys:/pool"),
        ("sys:/pool/sys", "sys:/poolx/sys"),
    ] {
        let text = rescue_kurafsd("args = rescue", "").replace(from, to);
        rescue_fails(rescue_stage(RESCUE_FIRST, &text), 5, "below /pool");
    }
    rescue_fails(
        rescue_stage(
            RESCUE_FIRST,
            "[service probe]\nparent = init\nprogram = /boot/bin/probe\n",
        ),
        1,
        "the rescue stage has no kurafsd",
    );
    // 6J-5b: no code authority (nothing on /pool runs).
    let text = rescue_kurafsd("args = rescue\ngrants = code_authority", "");
    rescue_fails(
        rescue_stage(RESCUE_FIRST, &text),
        5,
        "takes no code_authority",
    );
    // 6J-5b: a tree node under /admin (where only init's view reaches) is refused too.
    for to in ["sys:/admin/sys", "home:/admin/kurafs-home"] {
        let from = to.split(':').next().unwrap();
        let text = rescue_kurafsd("args = rescue", "").replace(&format!("{from}:/pool/{from}"), to);
        rescue_fails(rescue_stage(RESCUE_FIRST, &text), 5, "below /pool");
    }
}

/// 6J-5b: the rescue stage starts only what the recovery contract lists: a node that replaces
/// nothing is refused unless `RESCUE_ADDED` names it (6J-6: the console's pieces, and never
/// `logind`, `accountd` or a desktop or network service).
#[test]
fn rescue_stage_adds_only_listed_nodes() {
    assert_eq!(
        RESCUE_ADDED,
        ["ramfsd", "rescued", "console1", "account-check"]
    );
    for never in ["logind", "accountd", "privd", "windowd", "appd", "netd"] {
        assert!(!RESCUE_ADDED.contains(&never), "{never}");
    }
    let added = "\n[service probe]\nparent = init\nprogram = /boot/bin/probe\n";
    let text = rescue_kurafsd("args = rescue", added);
    rescue_fails(
        rescue_stage(RESCUE_FIRST, &text),
        8,
        "\"probe\" replaces no first-stage node",
    );
    rescue_fails(
        rescue_stage_with(RESCUE_FIRST, &text, &["other"]),
        8,
        "RESCUE_ADDED: other",
    );
    let stage = rescue_stage_with(RESCUE_FIRST, &text, &["probe"]).unwrap();
    assert_eq!(stage.rescue.nodes.len(), 2);
    // A replacing node needs no listing.
    rescue_stage(RESCUE_FIRST, &rescue_kurafsd("args = rescue", "")).unwrap();
}

/// 6J-5: a rescue stage needs a first stage with `kurafsd` and its storage node, and a first
/// stage that loads alone.
#[test]
fn rescue_stage_needs_the_first_storage_service() {
    let without = RESCUE_FIRST.replace(" storage:/admin/kurafs-storage", "");
    rescue_fails(
        rescue_stage(&without, &rescue_kurafsd("args = rescue", "")),
        1,
        "needs kurafsd in the first stage",
    );
    let first = &RESCUE_FIRST[..RESCUE_FIRST.find("[service kurafsd]").unwrap()];
    rescue_fails(
        rescue_stage(first, &rescue_kurafsd("args = rescue", "")),
        1,
        "needs kurafsd in the first stage",
    );
    rescue_fails(
        rescue_stage(
            "[service a]\nparent = nobody\n",
            &rescue_kurafsd("args = rescue", ""),
        ),
        2,
        "unknown parent",
    );
}

/// 6J-5: the replaced nodes are direct children of `init`, the first stage's last, and never
/// the startup key's server; the rescue stage opens no service's own storage and runs from
/// `/boot` alone.
#[test]
fn rescue_stage_replaces_only_the_last_direct_children() {
    let rescue = rescue_kurafsd("args = rescue", "");
    // A first-stage node after `kurafsd` that the rescue stage keeps.
    let first =
        format!("{RESCUE_FIRST}\n[service late]\nparent = init\nprogram = /boot/bin/late\n");
    rescue_fails(
        rescue_stage(&first, &rescue),
        1,
        "first-stage node \"late\" comes after \"kurafsd\"",
    );
    // Replacing it too is fine.
    let both = format!("{rescue}\n[service late]\nparent = init\nprogram = /boot/bin/late\n");
    let stage = rescue_stage(&first, &both).unwrap();
    assert!(stage.held("late") && stage.held("kurafsd"));
    // The startup key's server cannot be held back: the decision waits for it.
    let dispd = format!(
        "{rescue}\n[service dispd]\nparent = init\nprogram = /boot/bin/dispd\npublish = /svc/display\n"
    );
    rescue_fails(rescue_stage(RESCUE_FIRST, &dispd), 8, "cannot be replaced");
    // A replacement below a supervisor, or of a node below one.
    let sup = format!("{rescue}\n[service devd]\nparent = s\nprogram = /boot/bin/devd\n");
    rescue_fails(
        rescue_stage(RESCUE_FIRST, &sup),
        8,
        "both must be direct children of init",
    );
    // No supervisor in the rescue stage.
    let sup = format!("{rescue}\n[supervisor s]\nparent = init\n");
    rescue_fails(rescue_stage(RESCUE_FIRST, &sup), 8, "services only");
    let nested = RESCUE_FIRST.replace(
        "[service kurafsd]",
        "[supervisor s]\nparent = init\n\n[service x]\nparent = s\nprogram = /boot/bin/x\n\n[service kurafsd]",
    );
    let x = format!("{rescue}\n[service x]\nparent = init\nprogram = /boot/bin/x\n");
    rescue_fails(
        rescue_stage(&nested, &x),
        8,
        "both must be direct children of init",
    );
    // No service storage in rescue.
    let storage = format!(
        "{rescue}\n[service accountd]\nparent = init\nprogram = /boot/bin/accountd\nstorage = own\n"
    );
    rescue_fails(
        rescue_stage(RESCUE_FIRST, &storage),
        11,
        "no service's own storage",
    );
    // Programs below `/boot` alone.
    let sys = format!("{rescue}\n[service x]\nparent = init\nprogram = /sys/services/x\n");
    rescue_fails(rescue_stage(RESCUE_FIRST, &sys), 10, "is not under /boot/");
}

/// 6J-5: the kept first stage and the rescue stage are checked as one: names, publish paths
/// and parents across them.
#[test]
fn rescue_stage_is_checked_with_the_kept_first_stage() {
    let rescue = rescue_kurafsd("args = rescue", "");
    let overlap = format!(
        "{rescue}\n[service x]\nparent = init\nprogram = /boot/bin/x\npublish = /svc/devices\n"
    );
    rescue_fails(rescue_stage(RESCUE_FIRST, &overlap), 11, "publish");
    let first = format!("{RESCUE_FIRST}\n[supervisor s]\nparent = init\n");
    // `s` comes after `kurafsd` and is kept: refused for the order first.
    rescue_fails(rescue_stage(&first, &rescue), 1, "comes after");
    let first = RESCUE_FIRST.replace(
        "[service kurafsd]",
        "[supervisor s]\nparent = init\n\n[service kurafsd]",
    );
    let child = format!("{rescue}\n[service x]\nparent = s\nprogram = /boot/bin/x\n");
    rescue_fails(
        rescue_stage(&first, &child),
        9,
        "parent \"s\" is a supervisor of the first stage",
    );
    let child = format!("{rescue}\n[service x]\nparent = nobody\nprogram = /boot/bin/x\n");
    rescue_fails(rescue_stage(RESCUE_FIRST, &child), 9, "unknown parent");
    let twice = format!(
        "{rescue}\n[service probe]\nparent = init\nprogram = /boot/bin/p\n\n[service probe]\nparent = init\nprogram = /boot/bin/p\n"
    );
    rescue_fails(
        rescue_stage(RESCUE_FIRST, &twice),
        12,
        "duplicate name \"probe\"",
    );
}

/// The shipped first stage and rescue stage (6J-6 tests).
const SHIPPED_FIRST: &str = include_str!("../../../user/conf/services.conf");
const SHIPPED_RESCUE: &str = include_str!("../../../user/conf/rescue.conf");

/// D21. Both system profiles use the same trusted request. No normal writer
/// may reach the supervisor, even as a child waiting to be started later.
#[test]
fn explicit_recovery_excludes_the_normal_storage_service() {
    assert_eq!(RECOVERY_CONFIG, "/boot/etc/recovery-v1.conf");
    let drivers = load_drivers(include_str!("../../../user/conf/drivers.conf")).unwrap();
    for first in [
        SHIPPED_FIRST,
        include_str!("../../../user/testconf/desktop.conf"),
    ] {
        let stage = boot::load(
            None,
            Some(first.as_bytes()),
            Some(SHIPPED_RESCUE.as_bytes()),
            |warning| panic!("{warning}"),
        )
        .unwrap();
        assert_eq!(stage.entry, boot::Entry::ExplicitRecovery);
        assert!(!stage.first.publishes(SYS));
        assert_eq!(
            stage
                .first
                .children_of(ROOT)
                .map(|n| n.name.as_str())
                .collect::<Vec<_>>(),
            ["devd", "clockd", "dispd", "logscreen"]
        );
        let rescue = stage.rescue.unwrap();
        let disk = rescue
            .children_of(ROOT)
            .find(|n| n.name == DISK_HOLDER)
            .unwrap();
        assert_eq!(disk.program.as_deref(), Some("/boot/bin/kurafsd"));
        assert_eq!(disk.args, [RESCUE_ARG]);
        assert!(!disk.grants.contains(&Grant::CodeAuthority));

        // Check the graph as it actually starts, with drivers, console and
        // recovery storage together, and no held writer reserving memory.
        let mut running = stage.first;
        running.nodes.extend(rescue.nodes);
        reserves_fit(&running, &drivers).unwrap();
    }
}

/// A malformed direct launch must never degrade to an ordinary boot.
#[test]
fn explicit_recovery_requires_unambiguous_complete_stages() {
    let first = Some(SHIPPED_FIRST.as_bytes());
    let rescue = Some(SHIPPED_RESCUE.as_bytes());
    let malformed: &[u8] = b"\xff";
    let invalid: &[u8] = b"[service";
    let writer = SHIPPED_RESCUE.replace("args = rescue\n", "");
    let wrong_program =
        SHIPPED_RESCUE.replace("program = /boot/bin/kurafsd", "program = /boot/bin/fude");
    let wrong_login =
        SHIPPED_RESCUE.replace("program = /boot/bin/rescued", "program = /boot/bin/fude");
    let incomplete = rescue_kurafsd("args = rescue", "");
    for (normal, direct, console) in [
        (None, None, rescue),
        (first, first, rescue),
        (first, Some(malformed), rescue),
        (None, Some(malformed), rescue),
        (None, Some(invalid), rescue),
        (None, first, None),
        (None, first, Some(malformed)),
        (None, first, Some(invalid)),
        (None, first, Some(writer.as_bytes())),
        (None, first, Some(wrong_program.as_bytes())),
        (None, first, Some(wrong_login.as_bytes())),
        (None, first, Some(incomplete.as_bytes())),
    ] {
        assert!(boot::load(normal, direct, console, |warning| panic!("{warning}")).is_err());
    }
}

#[test]
fn ordinary_boot_keeps_the_storage_service_and_optional_rescue() {
    let first = Some(SHIPPED_FIRST.as_bytes());
    for console in [
        None,
        Some(SHIPPED_RESCUE.as_bytes()),
        Some(b"bad".as_slice()),
    ] {
        let mut warned = false;
        let stage = boot::load(first, None, console, |_| warned = true).unwrap();
        assert_eq!(stage.entry, boot::Entry::Ordinary);
        assert_eq!(stage.text, SHIPPED_FIRST);
        assert!(stage.first.publishes(SYS));
        assert_eq!(
            stage.rescue.is_some(),
            console == Some(SHIPPED_RESCUE.as_bytes())
        );
        assert_eq!(warned, console == Some(b"bad".as_slice()));
    }
}

/// The shipped rescue stage with `from` replaced by `to` (exactly once).
fn shipped_rescue_with(from: &str, to: &str) -> String {
    assert_eq!(SHIPPED_RESCUE.matches(from).count(), 1, "{from:?}");
    SHIPPED_RESCUE.replace(from, to)
}

/// 6J-6 (invariant K-R4): the shipped console's pieces. `rescued` publishes `/admin/login`
/// alone, takes `job` alone, runs from the boot module, and its view keeps the boot module,
/// `/tmp` and the pool's tree below `/pool`, and no device; `console1` hands its
/// session over there; `ramfsd` serves `/tmp` without the code authority. No node of the rescue
/// stage but `kurafsd rescue` keeps the raw disk, and none takes the code authority.
#[test]
fn the_shipped_rescue_console() {
    assert_eq!(
        (RESCUE_LOGIN, RESCUE_HANDOFF, LOGIN_NODE),
        ("rescued", "rescue", "/admin/login")
    );
    let stage = rescue_stage(SHIPPED_FIRST, SHIPPED_RESCUE).unwrap();
    let node = |name: &str| stage.rescue.nodes.iter().find(|n| n.name == name).unwrap();
    let rescued = node(RESCUE_LOGIN);
    assert_eq!(rescued.program.as_deref(), Some("/boot/bin/rescued"));
    assert_eq!(rescued.publish, [(String::new(), LOGIN_NODE.to_string())]);
    assert_eq!(rescued.grants, [Grant::Job]);
    assert_eq!(rescued.parent.as_deref(), Some(ROOT));
    // 6J-6b: spawned as the recovery console's own identity, which owns nothing on the pool.
    assert_eq!(rescued.identity, Some(NodeIdentity::Rescue));
    let mut keeps = vec!["/boot", "/tmp"];
    let pool: Vec<String> = RESCUE_NODES
        .iter()
        .filter(|n| **n != STORAGE_NODE_NAME)
        .map(|n| format!("{RESCUE_POOL}/{n}"))
        .collect();
    keeps.extend(pool.iter().map(String::as_str));
    assert_eq!(rescued.ns, keeps);
    // Its start waits for the boot module alone (the console appears when storage fails).
    assert_eq!(rescued.ns_optional, keeps[1..]);
    let console = node("console1");
    assert_eq!(console.program.as_deref(), Some("/boot/bin/consoled"));
    assert_eq!(console.args, ["1"]);
    assert_eq!(console.ns, ["/boot", "/svc/display", LOGIN_NODE]);
    assert!(console.ns_optional.is_empty());
    assert_eq!(console.restart, Restart::Always);
    assert_eq!(console.limits.kernel_bytes, Some(Amount::Exact(9 << 20)));
    assert_eq!(console.limits.frames, Some(Amount::Exact(5120)));
    assert!(console.grants.is_empty());
    let ramfsd = node("ramfsd");
    assert_eq!(ramfsd.program.as_deref(), Some("/boot/bin/ramfsd"));
    // Its cap is its `frames` (ruling T6-NC1; `every_ramfsd_runs_with_its_frames`).
    assert_eq!(ramfsd.args, ["frames", "16384"]);
    let cap = sumi_ramfs::cap_from_args(ramfsd.args.iter().map(String::as_str)).unwrap();
    assert_eq!(ramfsd.limits.frames, Some(Amount::Exact(cap)));
    assert_eq!(ramfsd.publish, [("tmp".to_string(), "/tmp".to_string())]);
    assert!(ramfsd.grants.is_empty());
    for n in stage.first.nodes.iter().chain(&stage.rescue.nodes) {
        assert_eq!(n.identity.is_some(), n.name == RESCUE_LOGIN, "{}", n.name);
    }
    for n in &stage.rescue.nodes {
        assert!(!n.grants.contains(&Grant::CodeAuthority), "{}", n.name);
        assert!(!n.grants.contains(&Grant::IdentityAuthority), "{}", n.name);
        assert!(
            n.program
                .as_deref()
                .is_some_and(|p| p.starts_with("/boot/bin/")),
            "{}",
            n.name
        );
        let raw =
            n.ns.iter()
                .any(|k| inside(RAW_DISK, k) || inside(k, RAW_DISK));
        assert_eq!(raw, n.name == DISK_HOLDER, "{}", n.name);
    }
}

/// 6J-6 (K10 in rescue): a rescue-stage node other than `kurafsd` that keeps the raw disk, a
/// path below it or above it is refused, `rescued` and the console included.
#[test]
fn rescue_stage_keeps_the_raw_disk_from_the_console() {
    let ns = "ns = /boot /tmp /pool/sys";
    // (`/` is refused before that: it holds the storage node too.)
    for keeps in [
        "/boot /tmp /dev/blk0 /pool/sys",
        "/boot /tmp /dev/blk0/x",
        "/dev",
    ] {
        let text = shipped_rescue_with(ns, &format!("ns = {keeps}\n#"));
        // `ns_optional` follows (each of its paths is one of `ns`).
        let optional: Vec<&str> = keeps.split(' ').filter(|k| *k != "/boot").collect();
        let text = text.replace(
            "ns_optional = /tmp /pool/sys",
            &format!("ns_optional = {}\n#", optional.join(" ")),
        );
        let e = rescue_stage(SHIPPED_FIRST, &text).unwrap_err();
        assert!(e.reason.contains("holds the raw disk"), "{keeps}: {e:?}");
    }
    let text = shipped_rescue_with(
        "ns = /boot /svc/display /admin/login",
        "ns = /boot /svc/display /admin/login /dev/blk0",
    );
    let e = rescue_stage(SHIPPED_FIRST, &text).unwrap_err();
    assert!(e.reason.contains("holds the raw disk"), "{e:?}");
}

/// KuraFS 7B. Recovery has to start and report NoDevice when the source
/// never binds. Making that keep optional must grant no new paths and must
/// never let a normal writer start without its source.
#[test]
fn only_rescue_storage_can_start_without_the_source_disk() {
    let optional = "ns_optional = /dev/blk0\n";
    let rescue = rescue_kurafsd("args = rescue", optional);
    let stage = rescue_stage(RESCUE_FIRST, &rescue).unwrap();
    assert_eq!(stage.rescue.nodes[0].ns_optional, [RAW_DISK]);
    assert_eq!(stage.rescue.nodes[0].ns, [BOOT, RAW_DISK]);
    let first = format!("{RESCUE_FIRST}{optional}");
    assert!(load(&first).unwrap_err().reason.contains("ns_optional"));
    assert!(
        rescue_stage(&first, &rescue)
            .unwrap_err()
            .reason
            .contains("ns_optional")
    );

    // The shipped service drops either or both names after the same
    // bounded keep wait. The boot module remains mandatory.
    fn disk(c: &Config) -> &Node {
        c.nodes.iter().find(|n| n.name == DISK_HOLDER).unwrap()
    }
    for first in [
        SHIPPED_FIRST,
        include_str!("../../../user/testconf/desktop.conf"),
    ] {
        let stage = rescue_stage(first, SHIPPED_RESCUE).unwrap();
        assert!(disk(&stage.first).ns_optional.is_empty());
        let storage = disk(&stage.rescue);
        assert_eq!(storage.ns, [BOOT, RAW_DISK, EXPORT_DISK]);
        assert_eq!(storage.ns_optional, [RAW_DISK, EXPORT_DISK]);
    }
}

/// KuraFS 6K-1 (invariants K10 and K-R3): only the rescue stage's
/// `kurafsd` may keep the export disk, exactly and as `ns_optional`.
/// KuraFS 7B also permits the exact pool disk as an optional keep.
#[test]
fn only_the_rescue_kurafsd_keeps_the_export_disk() {
    let with = |ns: &str, rest: &str| {
        rescue_kurafsd("args = rescue", rest).replace("ns = /boot /dev/blk0\n", &format!("{ns}\n"))
    };
    let stage = rescue_stage(
        RESCUE_FIRST,
        &with(
            "ns = /boot /dev/blk0 /dev/blk1",
            "ns_optional = /dev/blk1\n",
        ),
    )
    .unwrap();
    assert_eq!(stage.rescue.nodes[0].ns_optional, [EXPORT_DISK]);
    rescue_fails(
        rescue_stage(RESCUE_FIRST, &with("ns = /boot /dev/blk0 /dev/blk1", "")),
        6,
        "keeps /dev/blk1 only as ns_optional",
    );
    for (ns, optional) in [
        ("ns = /boot /dev/blk0 /dev/rtc0", "/dev/rtc0"),
        (
            "ns = /boot /dev/blk0 /dev/blk1 /dev/rtc0",
            "/dev/blk0 /dev/blk1 /dev/rtc0",
        ),
        ("ns = /boot /dev/blk0/x", "/dev/blk0/x"),
        ("ns = /boot /dev/blk01", "/dev/blk01"),
    ] {
        rescue_fails(
            rescue_stage(
                RESCUE_FIRST,
                &with(ns, &format!("ns_optional = {optional}\n")),
            ),
            7,
            "only /dev/blk0 and /dev/blk1 may be missing",
        );
    }
    // M7 (6K-1b): a path below the export disk, kept as a plain `ns` path, is refused too.
    let e = rescue_stage(RESCUE_FIRST, &with("ns = /boot /dev/blk0 /dev/blk1/x", "")).unwrap_err();
    assert!(e.reason.contains("disk"), "{e:?}");
    for keep in ["/dev/blk1/x", "/dev"] {
        let e = rescue_stage(
            RESCUE_FIRST,
            &with(
                &format!("ns = /boot /dev/blk0 {keep}"),
                &format!("ns_optional = {keep}\n"),
            ),
        )
        .unwrap_err();
        assert!(
            e.reason.contains("only /dev/blk0 and /dev/blk1") || e.reason.contains("disk"),
            "{keep}: {e:?}"
        );
    }
    // The console: not in `rescued`'s view, nor in `console1`'s.
    let text = shipped_rescue_with(
        "ns = /boot /tmp /pool/sys",
        "ns = /boot /tmp /dev/blk1 /pool/sys",
    )
    .replace("ns_optional = /tmp", "ns_optional = /tmp /dev/blk1");
    let e = rescue_stage(SHIPPED_FIRST, &text).unwrap_err();
    assert!(e.reason.contains("export disk"), "{e:?}");
    let text = shipped_rescue_with(
        "ns = /boot /svc/display /admin/login",
        "ns = /boot /svc/display /admin/login /dev/blk1",
    );
    let e = rescue_stage(SHIPPED_FIRST, &text).unwrap_err();
    assert!(e.reason.contains("export disk"), "{e:?}");
}

/// KuraFS 6K-1: drivers.conf names every function of a vendor and device id by address once
/// one is: an id-only selector beside an addressed one (in either order) is refused, so the
/// export disk can never be found first and published as the system disk. The shipped files
/// name both disks by address, on both architectures, and only the export disk's driver takes
/// `end-on-change`.
#[test]
fn every_disk_is_named_by_address() {
    let sec = |name: &str, m: &str| {
        format!(
            "[driver {name}]\nmatch = {m}\nprogram = /boot/bin/virtio-blk\npublish = blk:/dev/{name}\n"
        )
    };
    let plain = sec("blk0", "pci:1af4:1042");
    let at = sec("blk1", "pci:1af4:1042@00:08.0");
    for text in [format!("{plain}\n{at}"), format!("{at}\n{plain}")] {
        let e = load_drivers(&text).unwrap_err();
        assert_eq!(e.line, 6, "{e:?}");
        assert!(
            e.reason
                .contains("\"blk0\" matches pci:1af4:1042 by ids alone"),
            "{e:?}"
        );
    }
    // Other ids beside an addressed one, and two addressed ones, are fine.
    load_drivers(&format!("{}\n{at}", sec("blk0", "pci:1af4:1050"))).unwrap();
    load_drivers(&format!("{}\n{at}", sec("blk0", "pci:1af4:1042@00:03.0"))).unwrap();
    // 6K-1b: two by the same ids alone are refused too (other ids are fine).
    let e = load_drivers(&format!("{plain}\n{}", sec("blk1", "pci:1af4:1042"))).unwrap_err();
    assert_eq!(e.line, 6, "{e:?}");
    assert!(
        e.reason
            .contains("\"blk0\" and \"blk1\" both match pci:1af4:1042 by ids alone"),
        "{e:?}"
    );
    load_drivers(&format!("{plain}\n{}", sec("blk1", "pci:1af4:1050"))).unwrap();
    for (text, blk0) in [
        (include_str!("../../../user/conf/drivers.conf"), 3u16),
        (include_str!("../../../user/conf/drivers-arm.conf"), 2),
    ] {
        let drivers = load_drivers(text).unwrap();
        let disk = |path: &str| {
            drivers
                .nodes
                .iter()
                .find(|n| n.publish.iter().any(|(_, p)| p == path))
                .unwrap()
        };
        let (system, export) = (disk(RAW_DISK), disk(EXPORT_DISK));
        assert_eq!(
            system.matches,
            Some(Match::PciAt {
                vendor: 0x1af4,
                device: 0x1042,
                bdf: blk0 << 3
            })
        );
        assert_eq!(
            export.matches,
            Some(Match::PciAt {
                vendor: 0x1af4,
                device: 0x1042,
                bdf: 8 << 3
            })
        );
        assert_eq!(export.name, "virtio-blk1");
        assert_eq!(export.program, system.program);
        assert!(system.args.is_empty());
        assert_eq!(export.args, ["end-on-change"]);
        assert_eq!(export.limits, system.limits);
    }
}

/// KuraFS 6K-1b: a driver's `args` are empty or exactly `end-on-change`, and only for
/// `/boot/bin/virtio-blk`: another word, a second one, or the word on another driver is
/// refused at the section's line.
#[test]
fn only_virtio_blk_takes_end_on_change() {
    let sec = |program: &str, args: &str| {
        format!(
            "[driver blk1]\nmatch = pci:1af4:1042@00:08.0\nprogram = {program}\n{args}\
             publish = blk:/dev/blk1\n"
        )
    };
    let drivers = load_drivers(&sec(VIRTIO_BLK, "args = end-on-change\n")).unwrap();
    assert_eq!(drivers.nodes[0].args, [END_ON_CHANGE]);
    load_drivers(&sec(VIRTIO_BLK, "")).unwrap();
    for (program, args) in [
        (VIRTIO_BLK, "args = end-on-chang\n"),
        (VIRTIO_BLK, "args = end-on-change end-on-change\n"),
        (VIRTIO_BLK, "args = end-on-change x\n"),
        ("/boot/bin/virtio-gpu", "args = end-on-change\n"),
        ("/boot/bin/virtio-gpu", "args = x\n"),
    ] {
        let e = load_drivers(&sec(program, args)).unwrap_err();
        assert_eq!(e.line, 1, "{program} {args}: {e:?}");
        assert!(
            e.reason
                .contains("a driver's only args are \"end-on-change\", for /boot/bin/virtio-blk"),
            "{program} {args}: {e:?}"
        );
        let words = args.trim_end().trim_start_matches("args = ");
        assert!(
            e.reason.starts_with(&format!(
                "\"blk1\" has args \"{words}\" and program {program}: "
            )),
            "{program} {args}: {e:?}"
        );
    }
    assert_eq!(VIRTIO_BLK, "/boot/bin/virtio-blk");
}

/// 6J-6 (invariant K-R4): the code authority is refused on a rescue node that replaces a
/// first-stage node too, not only on added nodes and `kurafsd`: a first stage ending in a
/// `ramfsd` that holds it, replaced by one that keeps it, is refused; without it, it loads.
#[test]
fn rescue_stage_refuses_the_code_authority_on_a_replacing_node() {
    let late = "\n[service ramfsd]\nparent = init\nprogram = /boot/bin/ramfsd\n\
                grants = code_authority\npublish = tmp:/tmp\n";
    let first = format!("{RESCUE_FIRST}{late}");
    parse(&first).unwrap().check("/").unwrap();
    let rescue = format!("{}{late}", rescue_kurafsd("args = rescue", ""));
    let e = rescue_stage(&first, &rescue).unwrap_err();
    assert!(
        e.reason
            .contains("\"ramfsd\" in the rescue stage takes no code_authority"),
        "{e:?}"
    );
    let plain = late.replace("grants = code_authority\n", "");
    let stage = rescue_stage(
        &first,
        &format!("{}{plain}", rescue_kurafsd("args = rescue", "")),
    )
    .unwrap();
    assert!(stage.held("ramfsd"));
}

/// 6J-6: `ns_optional` names paths of the node's `ns` alone, never `/boot`, in services of the
/// rescue stage alone (`Config::check`, `two_stage` and a first stage refuse it); the shipped
/// `rescued` must name every keep but `/boot` in it.
#[test]
fn ns_optional_rules() {
    let service = |ns: &str, optional: &str| {
        parse(&format!(
            "[service a]\nparent = init\nprogram = /boot/bin/a\nns = {ns}\nns_optional = {optional}\n"
        ))
    };
    let c = service("/boot /tmp /dev/rtc0", "/tmp /dev/rtc0").unwrap();
    assert_eq!(c.nodes[0].ns_optional, ["/tmp", "/dev/rtc0"]);
    let e = service("/boot /tmp", "/tmp /pool/sys").unwrap_err();
    assert!(
        e.reason
            .contains("ns_optional path \"/pool/sys\" is not one of ns"),
        "{e:?}"
    );
    assert_eq!(e.line, 5);
    // No `ns` at all: nothing is optional.
    let e = parse("[service a]\nparent = init\nprogram = /boot/bin/a\nns_optional = /tmp\n")
        .unwrap_err();
    assert!(e.reason.contains("is not one of ns"), "{e:?}");
    let e = parse("[supervisor s]\nparent = init\nns = /boot\nns_optional = /boot\n").unwrap_err();
    assert!(e.reason.contains("not allowed in a supervisor"), "{e:?}");
    // Never the boot module, a path in it or one holding it.
    for (ns, optional) in [
        ("/boot /tmp", "/boot"),
        ("/boot/etc /tmp", "/boot/etc"),
        ("/", "/"),
    ] {
        let e = service(ns, optional).unwrap_err();
        assert!(
            e.reason.contains("ns_optional holds /boot"),
            "{optional}: {e:?}"
        );
    }
    // Outside the rescue stage: refused by every check.
    let e = c.check("/").unwrap_err();
    assert!(
        e.reason
            .contains("ns_optional is for the rescue stage alone"),
        "{e:?}"
    );
    assert_eq!(e.line, 5);
    let second = "[service a]\nparent = init\nprogram = /sys/services/a\nns = /boot /tmp\n\
                  ns_optional = /tmp\n";
    let e = two_stage(SHIPPED_FIRST, second).unwrap_err();
    assert!(
        e.reason
            .contains("ns_optional is for the rescue stage alone"),
        "{e:?}"
    );
    let first = SHIPPED_FIRST.replacen(
        "[service devd]",
        "[service early]\nparent = init\nprogram = /boot/bin/early\nns = /boot /tmp\n\
         ns_optional = /tmp\n\n[service devd]",
        1,
    );
    assert_ne!(first, SHIPPED_FIRST);
    let e = rescue_stage(&first, SHIPPED_RESCUE).unwrap_err();
    assert!(
        e.reason
            .contains("ns_optional is for the rescue stage alone"),
        "{e:?}"
    );
    // `rescued` without one of its keeps in `ns_optional`.
    for missing in ["/tmp ", "/pool/var"] {
        let text = shipped_rescue_with(
            "ns_optional = /tmp /pool/sys /pool/bin /pool/usr /pool/applications /pool/home \
             /pool/etc /pool/var",
            &format!(
                "ns_optional = {}",
                "/tmp /pool/sys /pool/bin /pool/usr /pool/applications /pool/home /pool/etc \
                 /pool/var"
                    .replace(missing, "")
            ),
        );
        let e = rescue_stage(SHIPPED_FIRST, &text).unwrap_err();
        assert!(e.reason.contains("rescued needs"), "{missing}: {e:?}");
        assert!(e.reason.contains("in ns_optional"), "{missing}: {e:?}");
    }
    let text = shipped_rescue_with("ns_optional = /tmp", "# ns_optional = /tmp");
    let e = rescue_stage(SHIPPED_FIRST, &text).unwrap_err();
    assert!(
        e.reason.contains("rescued needs \"/tmp\" in ns_optional"),
        "{e:?}"
    );
}

/// 6J-6 (invariant K-R4): no rescue-stage node takes the code authority, a node the rescue
/// stage adds takes `job` alone, and `/admin/login` is `rescued`'s alone, its only publish.
#[test]
fn rescue_stage_console_rules() {
    // The code authority, on any node: `ramfsd` would run what is written to /tmp.
    let text = shipped_rescue_with(
        "program = /boot/bin/ramfsd\nrestart = always\n",
        "program = /boot/bin/ramfsd\nrestart = always\ngrants = code_authority\n",
    );
    let e = rescue_stage(SHIPPED_FIRST, &text).unwrap_err();
    assert!(
        e.reason
            .contains("\"ramfsd\" in the rescue stage takes no code_authority"),
        "{e:?}"
    );
    // Any grant but `job` on an added node.
    for grant in [
        "identity_authority",
        "private",
        "log_source",
        "framebuffer",
        "job app",
    ] {
        let text = shipped_rescue_with("grants = job\n", &format!("grants = {grant}\n"));
        let e = rescue_stage(SHIPPED_FIRST, &text).unwrap_err();
        assert!(
            e.reason
                .contains("a node the rescue stage adds takes job alone"),
            "{grant}: {e:?}"
        );
    }
    // A replacing node keeps the replaced node's grants (the first stage's rules stand).
    let first = RESCUE_FIRST.replace(
        "ns = /boot /dev/blk0\n",
        "ns = /boot /dev/blk0\ngrants = job\n",
    );
    rescue_stage(&first, &rescue_kurafsd("args = rescue\ngrants = job", "")).unwrap();
    // Grants an added node may not take, too: a replacing node is held to the first stage's
    // rules, not to "job alone".
    for grant in ["private", "job app", "log_source"] {
        let first = RESCUE_FIRST.replace(
            "ns = /boot /dev/blk0\n",
            &format!("ns = /boot /dev/blk0\ngrants = {grant}\n"),
        );
        let rescue = rescue_kurafsd(&format!("args = rescue\ngrants = {grant}"), "");
        let stage = rescue_stage(&first, &rescue).unwrap_or_else(|e| panic!("{grant}: {e:?}"));
        assert!(stage.held(DISK_HOLDER), "{grant}");
    }
    // `rescued` publishes /admin/login and nothing else.
    for publish in ["/svc/rescue", "/admin/login other:/svc/other"] {
        let text = shipped_rescue_with(
            "publish = /admin/login\n",
            &format!("publish = {publish}\n"),
        );
        let e = rescue_stage(SHIPPED_FIRST, &text).unwrap_err();
        assert!(
            e.reason
                .contains("rescued publishes /admin/login and nothing else"),
            "{e:?}"
        );
    }
    let text = shipped_rescue_with("publish = /admin/login\n", "");
    let e = rescue_stage(SHIPPED_FIRST, &text).unwrap_err();
    assert!(e.reason.contains("rescued publishes /admin/login"), "{e:?}");
    // Nobody else publishes /admin/login.
    let text = shipped_rescue_with("publish = tmp:/tmp\n", "publish = tmp:/tmp /admin/login\n");
    let e = rescue_stage(SHIPPED_FIRST, &text).unwrap_err();
    assert!(
        e.reason.contains("only rescued publishes /admin/login"),
        "{e:?}"
    );
    // `logind` is not one of the rescue stage's nodes, by name or by its node.
    let text = shipped_rescue_with("[service rescued]", "[service logind]");
    let e = rescue_stage(SHIPPED_FIRST, &text).unwrap_err();
    assert!(
        e.reason.contains("only rescued publishes /admin/login"),
        "{e:?}"
    );
    let text =
        format!("{SHIPPED_RESCUE}\n[service logind]\nparent = init\nprogram = /boot/bin/logind\n");
    let e = rescue_stage(SHIPPED_FIRST, &text).unwrap_err();
    assert!(
        e.reason.contains("\"logind\" replaces no first-stage node"),
        "{e:?}"
    );
}

/// 6J-6b (owner ruling of 2026-12-19, invariant K-R4): `identity = rescue` is the one value of
/// the key, a service's alone; only `rescued` in the rescue stage takes it, and it must; every
/// other check refuses it; a node with it takes no grant but `job` (a replacing one included),
/// and `rescued` keeps nothing of `/admin`. The identity is the recovery console's fixed one:
/// not root, a system uid that no account may have.
#[test]
fn rescue_identity_rules() {
    use sumi_proto::rescue::{RESCUE_GID, RESCUE_UID};
    let id = NodeIdentity::Rescue;
    assert_eq!(
        (id.word(), id.uid(), id.gid(), id.groups()),
        ("rescue", RESCUE_UID, RESCUE_GID, &[][..])
    );
    assert_ne!(id.uid(), 0);
    assert_ne!(id.gid(), 0);
    assert!(sumi_accounts::system_account(id.uid()) && id.uid() != sumi_accounts::NOBODY);
    assert!(id.uid() < sumi_accounts::FIRST_PERSON);
    assert!(sumi_accounts::files::reserved(id.uid()) && sumi_accounts::files::reserved(id.gid()));
    assert_ne!(id.uid(), sumi_ramfs::NOBODY);
    let service = |value: &str| {
        parse(&format!(
            "[service a]\nparent = init\nprogram = /boot/bin/a\nidentity = {value}\n"
        ))
    };
    assert_eq!(service("rescue").unwrap().nodes[0].identity, Some(id));
    for bad in [
        "root",
        "0",
        "90",
        "1000",
        "rescue rescue",
        "Rescue",
        "nobody",
    ] {
        let e = service(bad).unwrap_err();
        assert!(e.reason.contains("bad identity"), "{bad}: {e:?}");
        assert_eq!(e.line, 4, "{bad}");
    }
    for kind in [
        "[supervisor s]\nparent = init\n",
        "[driver d]\nprogram = /boot/bin/d\n",
    ] {
        let e = parse(&format!("{kind}identity = rescue\n")).unwrap_err();
        assert!(
            e.reason.contains("\"identity\" is not allowed"),
            "{kind}: {e:?}"
        );
    }
    // Outside the rescue stage: refused by every check.
    let e = service("rescue").unwrap().check("/").unwrap_err();
    assert!(
        e.reason.contains("identity is for the rescue stage alone"),
        "{e:?}"
    );
    assert_eq!(e.line, 4);
    let second = "[service a]\nparent = init\nprogram = /sys/services/a\nidentity = rescue\n";
    let e = two_stage(SHIPPED_FIRST, second).unwrap_err();
    assert!(
        e.reason.contains("identity is for the rescue stage alone"),
        "{e:?}"
    );
    let first = SHIPPED_FIRST.replacen(
        "[service devd]",
        "[service early]\nparent = init\nprogram = /boot/bin/early\nidentity = rescue\n\n\
         [service devd]",
        1,
    );
    assert_ne!(first, SHIPPED_FIRST);
    let e = rescue_stage(&first, SHIPPED_RESCUE).unwrap_err();
    assert!(
        e.reason.contains("identity is for the rescue stage alone"),
        "{e:?}"
    );
    // `rescued` without it: never as init's identity.
    let text = shipped_rescue_with("identity = rescue\n", "");
    let e = rescue_stage(SHIPPED_FIRST, &text).unwrap_err();
    assert!(
        e.reason.contains("rescued takes identity = rescue"),
        "{e:?}"
    );
    // Any other rescue node with it.
    for (from, to) in [
        (
            "program = /boot/bin/ramfsd\n",
            "program = /boot/bin/ramfsd\nidentity = rescue\n",
        ),
        (
            "program = /boot/bin/consoled\n",
            "program = /boot/bin/consoled\nidentity = rescue\n",
        ),
        ("args = rescue\n", "args = rescue\nidentity = rescue\n"),
    ] {
        let text = shipped_rescue_with(from, to);
        let e = rescue_stage(SHIPPED_FIRST, &text).unwrap_err();
        assert!(
            e.reason
                .contains("takes identity: in the rescue stage only rescued does"),
            "{to}: {e:?}"
        );
    }
    // With an identity, no grant but `job`, even on a node that replaces a first-stage one.
    let late = "\n[service rescued]\nparent = init\nprogram = /boot/bin/rescued\nns = /boot\n\
                publish = /admin/login\n";
    let first = format!("{RESCUE_FIRST}{late}grants = private\n");
    parse(&first).unwrap().check("/").unwrap();
    for (grants, ok) in [
        ("grants = private\n", false),
        ("grants = job\n", true),
        ("", true),
    ] {
        let rescue = format!(
            "{}{late}identity = rescue\n{grants}",
            rescue_kurafsd("args = rescue", "")
        );
        match rescue_stage(&first, &rescue) {
            Ok(stage) => {
                assert!(ok, "{grants:?}");
                assert!(stage.held(RESCUE_LOGIN));
            }
            Err(e) => {
                assert!(!ok, "{grants:?}: {e:?}");
                assert!(
                    e.reason.contains("takes identity and grant private"),
                    "{e:?}"
                );
            }
        }
    }
    // `rescued` keeps nothing at, in or above /admin (its programs' views derive from it).
    for keep in ["/admin/login", "/admin/display", "/admin/accounts/verify"] {
        let text = shipped_rescue_with("ns = /boot /tmp ", &format!("ns = /boot {keep} /tmp "));
        let text = text.replace(
            "ns_optional = /tmp ",
            &format!("ns_optional = {keep} /tmp "),
        );
        let e = rescue_stage(SHIPPED_FIRST, &text).unwrap_err();
        assert!(
            e.reason.contains(&format!(
                "rescued keeps \"{keep}\": its view holds nothing of /admin"
            )),
            "{keep}: {e:?}"
        );
    }
}

/// The `/admin/net` publisher every `net_listen` test starts with (lines 1–4): `netd` below
/// `init`, publishing its administration node at [`NET_ADMIN_NODE`].
const NET_ADMIN_PUBLISHER: &str = "[service netd]\nparent = init\nprogram = /boot/bin/netd\n\
                                   publish = /svc/net admin:/admin/net\n";

/// Phase 11 milestone 2 (Task 9, spec §5.4, NET4): `net_listen` lists `tcp:N` and `udp:N`
/// items in one key, in order, ports 1 to 65535; a bad protocol or port, a duplicate, too
/// many items or the key given twice is refused at its line.
#[test]
fn net_listen_parses() {
    let with = |x: &str| {
        format!(
            "{NET_ADMIN_PUBLISHER}\n[service a]\nparent = init\nprogram = /boot/bin/a\n\
             net_listen = {x}\n"
        )
    };
    let config = load(&with("tcp:22 udp:53 tcp:65535 udp:1 tcp:53")).unwrap();
    assert_eq!(
        config.nodes[1].net_listen,
        [
            (Proto::Tcp, 22),
            (Proto::Udp, 53),
            (Proto::Tcp, 65535),
            (Proto::Udp, 1),
            (Proto::Tcp, 53)
        ]
    );
    assert_eq!(config.nodes[1].key_lines.net_listen, 9);
    assert!(config.nodes[0].net_listen.is_empty());
    for bad in [
        "tcp:0",
        "tcp:65536",
        "tcp:70000",
        "udp:-1",
        "udp:+53",
        "tcp:0x16",
        "tcp:",
        "tcp",
        ":22",
        "sctp:1",
        "TCP:22",
        "tcp:22:1",
        "tcp: 22",
        "tcp:022",
        "udp:053",
        "tcp:00",
        "tcp:065535",
    ] {
        let e = parse(&with(bad)).unwrap_err();
        assert_eq!(e.line, 9, "{bad}: {e:?}");
        assert!(e.reason.contains("bad net_listen item"), "{bad}: {e:?}");
    }
    // No item at all is a missing value, however much space stands after the `=`.
    for empty in ["", "   ", "\t"] {
        fails(parse(&with(empty)), 9, "missing value for \"net_listen\"");
    }
    fails(
        parse(&with("tcp:22 udp:22 tcp:22")),
        9,
        "net_listen lists tcp:22 twice",
    );
    let nine = "tcp:1 tcp:2 tcp:3 tcp:4 tcp:5 tcp:6 tcp:7 tcp:8 tcp:9";
    fails(parse(&with(nine)), 9, "net_listen lists at most 8 ports");
    assert_eq!(
        load(&with(&nine.replace(" tcp:9", ""))).unwrap().nodes[1]
            .net_listen
            .len(),
        NET_LISTEN_MAX
    );
    fails(
        parse("[service a]\nnet_listen = tcp:1\nnet_listen = tcp:2\n"),
        3,
        "duplicate key \"net_listen\"",
    );
}

/// Decision 5: `net_listen` only for `init`'s direct children (as `storage`), with an earlier
/// node publishing [`NET_ADMIN_NODE`]; supervisors and drivers do not take the key.
#[test]
fn net_listen_only_below_init() {
    let text = format!(
        "{NET_ADMIN_PUBLISHER}\n[supervisor s]\nparent = init\n\n\
         [service a]\nparent = s\nprogram = /boot/bin/a\nnet_listen = tcp:7070\n"
    );
    fails(
        load(&text),
        12,
        "net_listen is only for init's direct children",
    );
    fails(
        parse("[supervisor s]\nparent = init\nnet_listen = tcp:1\n"),
        3,
        "key \"net_listen\" is not allowed in a supervisor",
    );
    fails(
        parse("[driver d]\nmatch = isa:d\nprogram = /boot/bin/d\nnet_listen = tcp:1\n"),
        4,
        "key \"net_listen\" is not allowed in a driver",
    );
    let user = "[service a]\nparent = init\nprogram = /boot/bin/a\nnet_listen = tcp:7070\n";
    let need = "net_listen needs netd, an earlier child of init, publishing /admin/net";
    fails(load(user), 4, need);
    fails(load(&format!("{user}\n{NET_ADMIN_PUBLISHER}")), 4, need);
    let elsewhere = "[service k]\nparent = init\nprogram = /boot/bin/k\n\
                     publish = admin:/admin/network\n";
    fails(load(&format!("{elsewhere}\n{user}")), 9, need);
    // Another node publishing /admin/net is not netd: init would ask it for the grants.
    let impostor = NET_ADMIN_PUBLISHER.replace("[service netd]", "[service other]");
    fails(load(&format!("{impostor}\n{user}")), 9, need);
    assert!(load(&format!("{NET_ADMIN_PUBLISHER}\n{user}")).is_ok());
}

/// Decision 5 (NET4): no view but `privd`'s keeps [`NET_ADMIN_NODE`], and `privd`'s only as
/// itself; none keeps a path inside it. `/admin` and `/`, above it, are refused already (they
/// hold the storage node). Every shipped and test configuration that publishes it lets
/// `privd` alone keep it.
#[test]
fn admin_net_kept_only_by_privd() {
    for (name, keep, ok) in [
        ("privd", "/admin/net", true),
        ("privd", "/admin/net/x", false),
        ("a", "/admin/net", false),
        ("a", "/admin/net/x", false),
        ("netd", "/admin/net", false),
    ] {
        let program = if name == "netd" { "netd2" } else { name };
        let node = if name == "netd" { "netd2" } else { name };
        let text = format!(
            "{NET_ADMIN_PUBLISHER}\n[service {node}]\nparent = init\n\
             program = /boot/bin/{program}\nns = /boot {keep}\n"
        );
        let result = load(&text);
        if ok {
            assert!(result.is_ok(), "{name} {keep}: {result:?}");
        } else {
            let e = result.unwrap_err();
            assert_eq!(e.line, 9, "{name} {keep}: {e:?}");
            assert!(
                e.reason.contains("which only privd's view keeps"),
                "{name} {keep}: {e:?}"
            );
        }
    }
    // A supervisor's view neither.
    let text = format!("{NET_ADMIN_PUBLISHER}\n[supervisor s]\nparent = init\nns = /admin/net\n");
    fails(load(&text), 8, "which only privd's view keeps");
    // The shipped and test configurations.
    for config in [shipped_normal(), shipped_login(), whole(DESKTOP_CONFIG)] {
        for n in &config.nodes {
            let keeps = n
                .view_keeps()
                .iter()
                .any(|k| inside(k, NET_ADMIN_NODE) || inside(NET_ADMIN_NODE, k));
            assert_eq!(keeps, n.name == NET_ADMIN_HOLDER, "{}", n.name);
        }
    }
}

/// Phase 11 milestone 2 (Task 9): the rescue stage starts no listening service, as it opens no
/// service's own storage: `init` asks `netd` for no grant there (`netd` is not in the rescue
/// stage), so a rescue node with `net_listen` is refused at that line.
#[test]
fn rescue_stage_refuses_net_listen() {
    let rescue = rescue_kurafsd("args = rescue", "");
    let listen = format!(
        "{rescue}\n[service accountd]\nparent = init\nprogram = /boot/bin/accountd\n\
         net_listen = tcp:22\n"
    );
    rescue_fails(
        rescue_stage(RESCUE_FIRST, &listen),
        11,
        "the rescue stage starts no listening service",
    );
}

/// A verifier that restarted on demand could reset per-name delays.
/// Neither its channel nor a private record may be reachable by path.
#[test]
fn the_rescue_verifier_has_no_published_node_or_extra_authority() {
    let conf = include_str!("../../../user/conf/rescue.conf");
    let first = include_str!("../../../user/conf/services.conf");
    assert!(rescue_stage(first, conf).is_ok());
    for extra in [
        "program = /boot/bin/other",
        "program = /boot/bin/account-check\npublish = /svc/verify",
        "program = /boot/bin/account-check\ngrants = job",
        "program = /boot/bin/account-check\nargs = login",
    ] {
        let changed = conf.replace("program = /boot/bin/account-check", extra);
        assert!(rescue_stage(first, &changed).is_err(), "{extra}");
    }
    assert!(rescue_stage(first, &conf.replace("restart = never", "restart = always")).is_err());
}
