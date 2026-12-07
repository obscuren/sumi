//! Host tests of the configuration grammar: every key and kind, every error with its line
//! number, the checks across nodes, random input, and the configurations the ramdisks ship.

use super::*;
use alloc::string::ToString;
use alloc::vec;
use std::format;

/// Spec §12.3's example, verbatim.
const EXAMPLE: &str = r#"# A comment. Sections are "[kind name]"; keys are "key = value"; lists are space-separated.
[service fudebako]
parent = mizu
program = /boot/bin/fudebako
grants = job hardware_authority
ns = /boot
bind = /dev
publish = /svc/devices
limits = kernel_bytes:8M frames:8192 processes:16 threads:64 max_priority:24

[supervisor apps]
parent = mizu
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

/// A services.conf with one supervisor `s` below `mizu` (lines 1–4) and then `rest`.
fn under_supervisor(supervisor_keys: &str, rest: &str) -> String {
    format!("[supervisor s]\nparent = mizu\n{supervisor_keys}\n\n{rest}")
}

#[test]
fn example_parses_to_the_expected_nodes() {
    let config = parse(EXAMPLE).unwrap();
    let nodes: Vec<Node> = config.nodes.iter().map(bare).collect();
    let expected = vec![
        Node {
            parent: Some("mizu".into()),
            program: Some("/boot/bin/fudebako".into()),
            grants: vec![Grant::Job, Grant::HardwareAuthority],
            ns: strings(&["/boot"]),
            bind: Some("/dev".into()),
            publish: vec![(String::new(), "/svc/devices".into())],
            limits: Limits {
                kernel_bytes: Some(8 << 20),
                frames: Some(8192),
                processes: Some(16),
                threads: Some(64),
                max_priority: Some(24),
            },
            ..node(Kind::Service, "fudebako", 2)
        },
        Node {
            parent: Some("mizu".into()),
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

/// Ruling F34: `apps` lists `/boot` itself, so the implicit `/boot` is not added a second time,
/// and the spec's own example passes the check with `mizu`'s bind scope `/`.
#[test]
fn example_passes_check() {
    let config = load(EXAMPLE).unwrap();
    let apps = &config.nodes[1];
    assert_eq!(apps.view_keeps(), ["/boot", "/svc", "/dev"]);
}

#[test]
fn supervisor_view_keeps_boot_once() {
    let config = load(&under_supervisor("ns = /svc", "")).unwrap();
    assert_eq!(config.nodes[0].view_keeps(), ["/svc", "/boot"]);
    let config = load(&under_supervisor("", "")).unwrap();
    assert_eq!(config.nodes[0].view_keeps(), ["/boot"]);
    // `/` already covers `/boot`: adding it would nest two keep paths.
    let config = load(&under_supervisor("ns = /", "")).unwrap();
    assert_eq!(config.nodes[0].view_keeps(), ["/"]);
    // A service gets nothing it did not ask for.
    let config = load("[service a]\nparent = mizu\nprogram = /boot/bin/a\n").unwrap();
    assert!(config.nodes[0].view_keeps().is_empty());
}

#[test]
fn nested_keep_paths_are_refused() {
    // The implicit `/boot` would nest with `/boot/etc` (a `Derive` would be `BAD_PATH`).
    fails(load(&under_supervisor("ns = /boot/etc", "")), 3, "inside");
    fails(
        load("[service a]\nparent = mizu\nprogram = /boot/bin/a\nns = /svc /svc/x\n"),
        4,
        "inside",
    );
    fails(
        load("[service a]\nparent = mizu\nprogram = /boot/bin/a\nns = /dev /dev\n"),
        4,
        "inside",
    );
}

#[test]
fn children_in_file_order() {
    let config = load(EXAMPLE).unwrap();
    let names = |parent| {
        config
            .children_of(parent)
            .map(|n| n.name.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(names("mizu"), ["fudebako", "apps"]);
    assert_eq!(names("apps"), ["echo", "devdemo", "cores"]);
    assert!(names("echo").is_empty());
}

#[test]
fn limits_to_job_limits() {
    let config = parse(EXAMPLE).unwrap();
    assert_eq!(
        config.nodes[0].limits.to_job_limits(),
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
    assert_eq!(config.nodes[1].limits.to_job_limits(), JobLimits::UNLIMITED);
    let config = parse("[service a]\nlimits = kernel_bytes:12K\n").unwrap();
    assert_eq!(
        config.nodes[0].limits.to_job_limits(),
        JobLimits {
            kernel_bytes: 12 << 10,
            ..JobLimits::UNLIMITED
        }
    );
}

#[test]
fn comments_blank_lines_and_spaces_are_fine() {
    let text = "  # leading comment\n\n\t\n[ service   a ]\n  parent=mizu  \n\
                program   =\t/boot/bin/a\r\n# between\nrestart= never\n   \n";
    let config = load(text).unwrap();
    let a = &config.nodes[0];
    assert_eq!(a.line, 4);
    assert_eq!(a.parent.as_deref(), Some("mizu"));
    assert_eq!(a.program.as_deref(), Some("/boot/bin/a"));
    assert_eq!(a.restart, Restart::Never);
    assert_eq!(a.key_lines.program, 6);
    assert_eq!(parse("").unwrap(), Config::default());
    assert_eq!(parse("# only\n\n").unwrap(), Config::default());
}

#[test]
fn unknown_key() {
    let text = "[service a]\nparent = mizu\nprogram = /boot/bin/a\nrestrat = always\n";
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
    fails(parse("parent = mizu\n"), 1, "outside a section");
    fails(parse("[service a]\njust words\n"), 2, "expected");
    fails(parse("[service a]\n = mizu\n"), 2, "expected");
    fails(parse("[service a]\nparent =\n"), 2, "missing value");
    fails(
        parse("[service a]\nparent = mizu\nparent = mizu\n"),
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
        "one path",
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
    let text = "[service a]\nparent = mizu\nprogram = /boot/bin/a\n\n[service a]\nparent = mizu\n\
                program = /boot/bin/a\n";
    fails(load(text), 5, "duplicate name \"a\"");
}

#[test]
fn reserved_names() {
    fails(
        load("[service ma]\nparent = mizu\nprogram = /boot/bin/ma\n"),
        1,
        "reserved",
    );
    fails(load("[supervisor mizu]\nparent = mizu\n"), 1, "reserved");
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
    let text = "[service a]\nparent = s\nprogram = /boot/bin/a\n\n[supervisor s]\nparent = mizu\n";
    fails(load(text), 2, "later");
}

#[test]
fn parent_must_be_a_supervisor() {
    let text = "[service a]\nparent = mizu\nprogram = /boot/bin/a\n\n[service b]\nparent = a\n\
                program = /boot/bin/b\n";
    fails(load(text), 6, "not a supervisor");
}

#[test]
fn authority_grants_only_below_mizu() {
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\ngrants = job hardware_authority\n";
    fails(load(&under_supervisor("", child)), 8, "hardware_authority");
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\ngrants = identity_authority\n";
    fails(load(&under_supervisor("", child)), 8, "identity_authority");
    // `job` is fine anywhere.
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\ngrants = job\n";
    load(&under_supervisor("", child)).unwrap();
}

/// `app` (hardening §4.6) puts `APP` on the job handle `job` gives, so it means nothing alone:
/// refused without `job` in the same list, in either order, anywhere `job` is allowed.
#[test]
fn app_grant_needs_job() {
    fails(
        load("[service a]\nparent = mizu\nprogram = /boot/bin/a\ngrants = app\n"),
        4,
        "grant app needs job",
    );
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\ngrants = app hardware_authority\n";
    fails(load(&under_supervisor("", child)), 8, "grant app needs job");
    for grants in ["job app", "app job"] {
        let text =
            format!("[service a]\nparent = mizu\nprogram = /boot/bin/a\ngrants = {grants}\n");
        let config = load(&text).unwrap();
        assert_eq!(config.nodes[0].grants.len(), 2);
        assert!(config.nodes[0].grants.contains(&Grant::App));
        let child = format!("[service a]\nparent = s\nprogram = /boot/bin/a\ngrants = {grants}\n");
        load(&under_supervisor("", &child)).unwrap();
    }
    fails(
        load("[service a]\nparent = mizu\nprogram = /boot/bin/a\ngrants = job app app\n"),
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
    // `mizu`'s view is the whole system view.
    load("[service a]\nparent = mizu\nprogram = /boot/bin/a\nns = /dev /svc/x\n").unwrap();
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
    // Below `mizu`, the root scope is given to `check`.
    let config =
        parse("[service a]\nparent = mizu\nprogram = /boot/bin/a\npublish = /dev/a\n").unwrap();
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
        load("[service a]\nparent = mizu\nprogram = /svc/a\n"),
        3,
        "/boot/",
    );
    fails(
        load("[service a]\nparent = mizu\nprogram = /boot\n"),
        3,
        "/boot/",
    );
    fails(load("[service a]\nparent = mizu\n"), 1, "program");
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
    let text = "[driver d]\nparent = mizu\nmatch = isa:i8042\nprogram = /boot/bin/d\n";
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
    let normal = load(include_str!("../../../user/conf/services.conf")).unwrap();
    let names: Vec<&str> = normal.nodes.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["fudebako", "apps", "echo", "devdemo", "cores"]);
    // The device manager as spec §12.3 gives it, in both configurations.
    let test = load(include_str!("../../../user/testconf/services.conf")).unwrap();
    for config in [&normal, &test] {
        let fudebako = &config.nodes[0];
        assert_eq!(fudebako.name, "fudebako");
        assert_eq!(fudebako.parent.as_deref(), Some(ROOT));
        assert_eq!(fudebako.program.as_deref(), Some("/boot/bin/fudebako"));
        assert_eq!(fudebako.grants, [Grant::Job, Grant::HardwareAuthority]);
        assert_eq!(fudebako.ns, ["/boot"]);
        assert_eq!(fudebako.bind.as_deref(), Some("/dev"));
        assert_eq!(
            fudebako.publish,
            [(String::new(), "/svc/devices".to_string())]
        );
        assert_eq!(fudebako.limits.max_priority, Some(24), "ruling F42");
        assert_eq!(fudebako.limits.kernel_bytes, Some(8 << 20));
    }
    let apps = &normal.nodes[1];
    assert_eq!(apps.limits.max_priority, Some(16), "ruling F42");
    // The demo as spec §12.3 gives it: it sees the devices and echo, nothing else.
    let devdemo = &normal.nodes[3];
    assert_eq!(devdemo.parent.as_deref(), Some("apps"));
    assert_eq!(devdemo.program.as_deref(), Some("/boot/bin/devdemo"));
    assert_eq!(devdemo.restart, Restart::Never);
    assert_eq!(devdemo.ns, ["/dev", "/svc/echo"]);
    assert!(devdemo.publish.is_empty() && devdemo.bind.is_none() && devdemo.grants.is_empty());
    let top: Vec<&str> = test.children_of(ROOT).map(|n| n.name.as_str()).collect();
    assert_eq!(top, ["fudebako", "crashy", "tests", "flaky"]);
    for name in &top[1..] {
        let node = test.nodes.iter().find(|n| n.name == *name).unwrap();
        assert_eq!(node.limits.max_priority, Some(16), "{name}: ruling F42");
    }
    let crashy = &test.nodes[1];
    assert_eq!(
        (crashy.restart, crashy.max_restarts, crashy.window_s),
        (Restart::Always, 3, 60)
    );
    let tests: Vec<&str> = test.children_of("tests").map(|n| n.name.as_str()).collect();
    assert_eq!(tests, ["echo", "keeper", "selftest"]);
    // Its second child runs until `flaky` gives up on the first, so the escalation's `Stop`
    // path runs (final review I2).
    let flaky: Vec<&str> = test.children_of("flaky").map(|n| n.name.as_str()).collect();
    assert_eq!(flaky, ["alwayscrash", "echo2"]);
    // `flaky` keeps nothing itself, so its view is the implicit `/boot` alone.
    let flaky = test.nodes.iter().find(|n| n.name == "flaky").unwrap();
    assert_eq!(flaky.view_keeps(), ["/boot"]);
    for config in [&normal, &test] {
        caps_leave_room(config);
        // No shipped node may start apps of its own (hardening §4.6, decided: `selftest` and
        // `fudebako` included).
        for node in &config.nodes {
            assert!(!node.grants.contains(&Grant::App), "{} has app", node.name);
        }
    }
}

/// `ma`'s job limits (spec §11.5; `mizu`'s `MA_LIMITS`): frames, then kernel bytes.
const MA_CAPS: (u64, u64) = (8192, 8 << 20);
/// The root job's pools under QEMU's 512 MiB (the boot logs `root job: 56 MiB kernel heap,
/// 98562 frames`; the frames vary a little with the ramdisk's size), rounded down.
const ROOT_FRAMES: u64 = 98_000;
const ROOT_KERNEL_BYTES: u64 = 56 << 20;
/// What the caps must leave of the root's pools for `mizu` itself and the `system` job's own
/// charges (measured: about 520 frames and well under 1 MiB of kernel bytes).
const MIZU_ROOM: (u64, u64) = (8192, 8 << 20);

/// A job limit is a cap, not a reservation (final review I1, spec §12.3 as built): every
/// child of `mizu` has a frames and a kernel-bytes cap, and with `ma`'s the caps sum to less
/// than the root's pools, less room for `mizu`. Then no job filling its cap can take what `ma`
/// or `mizu`, which are never restarted, still need.
fn caps_leave_room(config: &Config) {
    let (mut frames, mut bytes) = MA_CAPS;
    for node in config.children_of(ROOT) {
        let (Some(f), Some(b)) = (node.limits.frames, node.limits.kernel_bytes) else {
            panic!("{}: no frames or kernel_bytes limit", node.name);
        };
        frames += f;
        bytes += b;
    }
    assert!(
        frames <= ROOT_FRAMES - MIZU_ROOM.0,
        "the caps sum to {frames} frames"
    );
    assert!(
        bytes <= ROOT_KERNEL_BYTES - MIZU_ROOM.1,
        "the caps sum to {bytes} kernel bytes"
    );
}

/// The shipped drivers.conf loads and gives the PS/2 driver as Task 12 needs it, and the
/// virtio disk's driver as Task 13 does.
#[test]
fn shipped_drivers_conf_loads() {
    let drivers = load_drivers(include_str!("../../../user/conf/drivers.conf")).unwrap();
    let names: Vec<&str> = drivers.nodes.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, ["i8042", "virtio-blk"]);
    let blk = &drivers.nodes[1];
    assert_eq!(
        blk.matches,
        Some(Match::Pci {
            vendor: 0x1af4,
            device: 0x1042
        })
    );
    assert_eq!(blk.program.as_deref(), Some("/boot/bin/virtio-blk"));
    assert_eq!(blk.publish, [("blk".to_string(), "/dev/blk0".to_string())]);
    assert_eq!(blk.limits.max_priority, Some(20));
    assert_eq!(blk.limits.frames, Some(1024));
    assert_eq!(blk.restart, Restart::Always);
    assert!(blk.view_keeps().is_empty());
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
    assert_eq!(i8042.restart, Restart::Always);
    // A driver gets an empty namespace.
    assert!(i8042.view_keeps().is_empty());
}

#[test]
fn overlapping_publish_paths_are_refused() {
    // Two nodes publishing one path: the second's `publish` line is named.
    let text = "[service a]\nparent = mizu\nprogram = /boot/bin/a\npublish = /svc/x\n\n\
                [service b]\nparent = mizu\nprogram = /boot/bin/b\npublish = /svc/x\n";
    fails(load(text), 9, "published by a");
    // Nested, either way round.
    let text = "[service a]\nparent = mizu\nprogram = /boot/bin/a\npublish = /svc/x\n\n\
                [service b]\nparent = mizu\nprogram = /boot/bin/b\npublish = /svc/x/y\n";
    fails(load(text), 9, "\"/svc/x\"");
    let text = "[service a]\nparent = mizu\nprogram = /boot/bin/a\npublish = /svc/x/y\n\n\
                [service b]\nparent = mizu\nprogram = /boot/bin/b\npublish = /svc/x\n";
    fails(load(text), 9, "\"/svc/x/y\"");
    // Siblings and look-alike prefixes are fine.
    let text = "[service a]\nparent = mizu\nprogram = /boot/bin/a\npublish = /svc/x\n\n\
                [service b]\nparent = mizu\nprogram = /boot/bin/b\npublish = /svc/xy\n";
    load(text).unwrap();
    // Across supervisors too.
    let child = "[service a]\nparent = s\nprogram = /boot/bin/a\npublish = /svc/e\n\n\
                 [service b]\nparent = mizu\nprogram = /boot/bin/b\npublish = /svc/e\n";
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
    let text = "[service a]\nparent = mizu\nprogram = /boot/bin/a\nns = /boot/bin\n";
    fails(load(text), 4, "inside /boot");
    // Strictly below a path the config publishes, whichever node publishes it (later ones too).
    let text = "[service a]\nparent = mizu\nprogram = /boot/bin/a\nns = /svc/b/inner\n\n\
                [service b]\nparent = mizu\nprogram = /boot/bin/b\npublish = /svc/b\n";
    fails(load(text), 4, "b publishes");
    // The mount itself, and what lies above it, are fine.
    let text = "[service a]\nparent = mizu\nprogram = /boot/bin/a\nns = /boot /svc/b\n\n\
                [service b]\nparent = mizu\nprogram = /boot/bin/b\npublish = /svc/b\n\n\
                [service c]\nparent = mizu\nprogram = /boot/bin/c\nns = /svc\n";
    load(text).unwrap();
}

#[test]
fn max_restarts_is_capped() {
    let text =
        |n: u32| format!("[service a]\nparent = mizu\nprogram = /boot/bin/a\nmax_restarts = {n}\n");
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
                let _ = n.limits.to_job_limits();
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
        "mizu",
        "ma",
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
        "kernel_bytes",
        "frames",
        "processes",
        "threads",
        "max_priority",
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
