//! `sumi-args`: parsing, help and completion files (plan 7e Task 5), and Review Focus 5 for
//! every tool's spec.

use sumi_args::{Flag, Spec, Usage, safe};

/// Every tool's spec, as the tools and xtask see them.
mod specs {
    include!("../../tools/src/specs.rs");
}

const DEMO: Spec = Spec {
    name: "demo",
    about: "A demonstration.",
    flags: &[
        Flag {
            short: Some('a'),
            long: "all",
            value: None,
            about: "everything",
        },
        Flag {
            short: Some('b'),
            long: "",
            value: None,
            about: "only a short name",
        },
        Flag {
            short: Some('n'),
            long: "lines",
            value: Some("NUM"),
            about: "this many lines",
        },
        Flag {
            short: None,
            long: "dry-run",
            value: None,
            about: "change nothing",
        },
    ],
    operands: "[FILE]...",
    commands: &[],
    number_flag: None,
};

fn args(list: &[&str]) -> impl Iterator<Item = String> {
    list.iter()
        .map(|s| (*s).to_owned())
        .collect::<Vec<_>>()
        .into_iter()
}

fn parse(list: &[&str]) -> Result<sumi_args::Parsed, Usage> {
    DEMO.parse(args(list))
}

#[test]
fn bundled_shorts() {
    let p = parse(&["-ab", "x", "-n5", "-bn", "7"]).unwrap();
    assert!(p.has("a") && p.has("all") && p.has("b"));
    assert!(!p.has("dry-run"));
    // The last value wins; a value may follow its letter in the same word or in the next.
    assert_eq!(p.value("n"), Some("7"));
    assert_eq!(p.value("lines"), Some("7"));
    assert_eq!(p.values("n").collect::<Vec<_>>(), ["5", "7"]);
    assert_eq!(p.operands, ["x"]);
    // A letter the spec lacks is a usage error naming it.
    assert_eq!(
        parse(&["-az"]),
        Err(Usage::Error("unknown option -z".into()))
    );
}

#[test]
fn long_with_equals() {
    let p = parse(&["--lines=3", "--all", "--dry-run", "f"]).unwrap();
    assert_eq!(p.value("n"), Some("3"));
    assert!(p.has("a") && p.has("dry-run"));
    assert_eq!(p.operands, ["f"]);
    // Or the value in the next word; an empty value is a value.
    assert_eq!(parse(&["--lines", "4"]).unwrap().value("lines"), Some("4"));
    assert_eq!(parse(&["--lines="]).unwrap().value("lines"), Some(""));
    // A value for a flag without one, and an unknown long name, are usage errors.
    assert_eq!(
        parse(&["--all=yes"]),
        Err(Usage::Error("option --all takes no value".into()))
    );
    assert_eq!(
        parse(&["--colour"]),
        Err(Usage::Error("unknown option --colour".into()))
    );
    assert_eq!(parse(&["--help"]), Err(Usage::Help));
    assert_eq!(parse(&["x", "--help", "-z"]), Err(Usage::Help));
}

#[test]
fn double_dash_ends_flags() {
    let p = parse(&["-a", "--", "-b", "--lines=2", "--"]).unwrap();
    assert!(p.has("a") && !p.has("b") && p.value("n").is_none());
    assert_eq!(p.operands, ["-b", "--lines=2", "--"]);
    // `-` alone is an operand (standard input), anywhere; flags may follow operands.
    let p = parse(&["-", "x", "-b"]).unwrap();
    assert_eq!(p.operands, ["-", "x"]);
    assert!(p.has("b"));
    // A value may start with a dash: it is the value, not a flag.
    assert_eq!(parse(&["-n", "-a"]).unwrap().value("n"), Some("-a"));
    assert!(!parse(&["-n", "-a"]).unwrap().has("a"));
    assert_eq!(parse(&["--help", "--"]), Err(Usage::Help));
    assert_eq!(parse(&["--", "--help"]).unwrap().operands, ["--help"]);
}

#[test]
fn missing_value_is_usage() {
    assert_eq!(
        parse(&["-n"]),
        Err(Usage::Error("option -n needs a value".into()))
    );
    assert_eq!(
        parse(&["-an"]),
        Err(Usage::Error("option -n needs a value".into()))
    );
    assert_eq!(
        parse(&["--lines"]),
        Err(Usage::Error("option --lines needs a value".into()))
    );
}

/// Ruling T5-C7: a tool that runs a command (`env`, `sudo`) reads its own flags only up to
/// its first operand; that word and every one after it are the command's, flags and `--`
/// included.
#[test]
fn until_operand_leaves_the_command_its_flags() {
    let p = DEMO
        .parse_until_operand(args(&["-a", "cmd", "-n", "5", "--help", "--"]))
        .unwrap();
    assert!(p.has("a"));
    assert_eq!(p.value("n"), None);
    assert_eq!(p.operands, ["cmd", "-n", "5", "--help", "--"]);
    // Before the first operand it reads as `parse` does: a value, `--`, help, errors.
    let p = DEMO
        .parse_until_operand(args(&["-n", "-x", "--", "-a"]))
        .unwrap();
    assert_eq!(p.value("n"), Some("-x"));
    assert_eq!(p.operands, ["-a"]);
    assert_eq!(
        DEMO.parse_until_operand(args(&["--help", "cmd"])),
        Err(Usage::Help)
    );
    assert_eq!(
        DEMO.parse_until_operand(args(&["-z", "cmd", "-z"])),
        Err(Usage::Error("unknown option -z".into()))
    );
    // `-` is an operand, so it ends the flags too; no operand at all is no error.
    assert_eq!(
        DEMO.parse_until_operand(args(&["-", "-a"]))
            .unwrap()
            .operands,
        ["-", "-a"]
    );
    assert!(DEMO.parse_until_operand(args(&["-b"])).unwrap().has("b"));
}

#[test]
fn command_help_has_sections_and_fits_the_console() {
    for spec in specs::ALL {
        let help = spec.help();
        for line in help.lines() {
            assert!(line.chars().count() < 80, "{}: {line}", spec.name);
        }
        assert_eq!(help.contains("\n\nCommands:\n"), !spec.commands.is_empty());
    }
    let help = specs::KURA.help();
    let (intro, rest) = help.split_once("\n\nCommands:\n").unwrap();
    assert_eq!(
        intro.lines().next(),
        Some("Usage: kura COMMAND [OPTIONS] [ARG]...")
    );
    let (commands, options) = rest.split_once("\n\nOptions:\n").unwrap();
    for command in [
        "restore PATH --list",
        "restore PATH --from ID",
        "restore PATH --result OP",
    ] {
        assert!(commands.contains(command));
    }
    for (label, about) in specs::KURA.commands {
        assert!(
            commands
                .lines()
                .any(|line| line.trim_start().starts_with(label) && line.ends_with(about)),
            "{label}"
        );
    }
    assert!(
        options
            .lines()
            .any(|line| line.starts_with("  -f, --force "))
    );
    assert!(
        options
            .lines()
            .any(|line| line.starts_with("      --list "))
    );
    assert!(options.lines().last().unwrap().starts_with("      --help "));
}

#[test]
fn help_lists_flags() {
    let help = DEMO.help();
    let lines: Vec<&str> = help.lines().collect();
    assert_eq!(lines[0], "Usage: demo [OPTION]... [FILE]...");
    assert_eq!(lines[1], "A demonstration.");
    assert_eq!(lines[2], "");
    assert_eq!(lines[3], "Options:");
    assert_eq!(
        &lines[4..],
        [
            "  -a, --all        everything",
            "  -b               only a short name",
            "  -n, --lines=NUM  this many lines",
            "      --dry-run    change nothing",
            "      --help       show this help",
        ]
    );
    assert!(help.ends_with('\n'));
    // Without flags: the usage line still says how to get help.
    let bare = Spec {
        flags: &[],
        operands: "",
        ..DEMO
    };
    assert_eq!(
        bare.help(),
        "Usage: demo [OPTION]...\nA demonstration.\n\nOptions:\n  --help  show this help\n"
    );
    // The completion file: names, two spaces, the description; `--help` too.
    assert_eq!(
        DEMO.completion(),
        "-a --all  everything\n-b  only a short name\n-n --lines  this many lines\n--dry-run  change nothing\n--help  show this help\n"
    );
}

#[test]
fn a_usage_error_has_its_text() {
    assert_eq!(
        DEMO.usage_text("no"),
        format!("demo: no\n{}\nTry 'demo --help' for more.", DEMO.usage())
    );
}

/// Review Focus 5: a tool's completion file and what the tool accepts come from one spec, and
/// agree: every name in the file parses as that flag (with a value if it takes one), and every
/// flag of the spec is in the file under each of its names.
#[test]
fn completion_matches_parser() {
    assert_eq!(specs::ALL.len(), 47);
    for command in [
        "shutdown", "poweroff", "reboot", "kura", "net", "ifconfig", "ping", "host", "nc", "fetch",
        "ask", "open", "tell", "security",
    ] {
        assert_eq!(specs::ALL.iter().filter(|s| s.name == command).count(), 1);
    }
    for spec in specs::ALL {
        let file = spec.completion();
        let mut named = Vec::new();
        for line in file.lines() {
            // Fude's reading (`fude::editor::complete::parse_flags`): the names up to the first
            // tab or two spaces, then the description.
            let (names, about) = line.split_once("  ").unwrap_or_else(|| panic!("{line:?}"));
            assert!(!line.contains('\t') && !about.trim().is_empty(), "{line:?}");
            for name in names.split_whitespace() {
                assert!(name.starts_with('-'), "{}: {name}", spec.name);
                let flag = spec.flags.iter().find(|f| {
                    name.strip_prefix("--") == Some(f.long)
                        || (name.len() == 2
                            && f.short.map(|c| format!("-{c}")).as_deref() == Some(name))
                });
                if name == "--help" {
                    assert_eq!(spec.parse(args(&[name])), Err(Usage::Help));
                    named.push(name.to_owned());
                    continue;
                }
                let flag = flag.unwrap_or_else(|| panic!("{}: {name} is no flag", spec.name));
                let mut words = vec![name];
                if flag.value.is_some() {
                    words.push("1");
                }
                let parsed = spec
                    .parse(args(&words))
                    .unwrap_or_else(|e| panic!("{}: {name}: {e:?}", spec.name));
                let key = name.trim_start_matches('-');
                assert!(parsed.has(key), "{}: {name}", spec.name);
                assert_eq!(parsed.operands, Vec::<String>::new());
                named.push(name.to_owned());
            }
        }
        for flag in spec.flags {
            if let Some(c) = flag.short {
                assert!(named.contains(&format!("-{c}")), "{}: -{c}", spec.name);
            }
            if !flag.long.is_empty() {
                assert!(named.contains(&format!("--{}", flag.long)), "{}", spec.name);
            }
        }
        assert!(named.iter().any(|n| n == "--help"), "{}", spec.name);
        // The help lists every flag too.
        let help = spec.help();
        for flag in spec.flags {
            if let Some(c) = flag.short {
                assert!(help.contains(&format!("-{c}")), "{}: -{c}", spec.name);
            }
            assert!(
                help.split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .contains(&flag.about.split_whitespace().collect::<Vec<_>>().join(" ")),
                "{}",
                spec.name
            );
        }
    }
}

/// Phase 7.6 Task 6: a spec that names a number flag reads `-5` as `-n 5`; `-n5` and `-n 5`
/// are as they were; a spec that names none has `-5` as an unknown option.
#[test]
fn number_flag_stands_for_its_flag() {
    const LINES: Spec = Spec {
        number_flag: Some("lines"),
        ..DEMO
    };
    let p = LINES.parse(args(&["-5", "f"])).unwrap();
    assert_eq!(p.value("n"), Some("5"));
    assert_eq!(p.operands, ["f"]);
    assert_eq!(LINES.parse(args(&["-n5"])).unwrap().value("n"), Some("5"));
    assert_eq!(
        LINES.parse(args(&["-n", "5"])).unwrap().value("n"),
        Some("5")
    );
    // Only digits: `-5a` is bundled shorts as before (5 is no flag).
    assert_eq!(
        LINES.parse(args(&["-5a"])),
        Err(Usage::Error("unknown option -5".into()))
    );
    // A spec naming none: an unknown flag.
    assert_eq!(
        parse(&["-5"]),
        Err(Usage::Error("unknown option -5".into()))
    );
    // `head` and `tail` name `lines`; the others none.
    assert_eq!(specs::HEAD.number_flag, Some("lines"));
    assert_eq!(specs::TAIL.number_flag, Some("lines"));
    assert_eq!(
        specs::ALL
            .iter()
            .filter(|s| s.number_flag.is_some())
            .count(),
        2
    );
}

/// A name from an app or a file cannot control the terminal, or make a text read as another.
#[test]
fn safe_shows_what_could_control_the_terminal() {
    for (raw, shown) in [
        ("\x1b[2J", r"\u{1b}[2J"),
        ("a\nb\tc\rd", r"a\nb\tc\rd"),
        ("\0\x07\x08\x7f", r"\u{0}\u{7}\u{8}\u{7f}"),
        // The one-character forms of escape sequences.
        ("\u{9b}2J\u{9d}", r"\u{9b}2J\u{9d}"),
        // What turns the direction of text around, or ends a line.
        ("a\u{202e}txt.exe", r"a\u{202e}txt.exe"),
        ("\u{202a}\u{2066}\u{2069}", r"\u{202a}\u{2066}\u{2069}"),
        ("\u{200e}\u{200f}\u{61c}", r"\u{200e}\u{200f}\u{61c}"),
        ("\u{2028}\u{2029}", r"\u{2028}\u{2029}"),
    ] {
        assert_eq!(safe(raw), shown);
        assert_eq!(safe(shown), shown);
    }
    let plain = "a b.txt 墨 café 🖋 שלום \\u{1b} \u{200d}\u{2027}\u{202f}\u{2065}\u{206a}";
    assert_eq!(safe(plain), plain);
}

/// `open *` in a folder with a file called `--ESC[2J`: whatever word is wrong, its text does
/// not control the terminal.
#[test]
fn a_usage_error_shows_words_safely() {
    for (words, shown) in [
        (&["--\x1b[2J"][..], r"unknown option --\u{1b}[2J"),
        (&["--\x1b]0;x\x07=1"], r"unknown option --\u{1b}]0;x\u{7}"),
        (&["-\x1b"], r"unknown option -\u{1b}"),
        (&["--two\nlines"], r"unknown option --two\nlines"),
        (&["-\u{202e}"], r"unknown option -\u{202e}"),
    ] {
        let words = words.iter().map(|w| (*w).to_owned());
        let Err(Usage::Error(what)) = DEMO.parse(words) else {
            panic!("{shown}");
        };
        assert_eq!(
            DEMO.usage_text(&what),
            format!(
                "demo: {shown}\n{}\nTry 'demo --help' for more.",
                DEMO.usage()
            )
        );
    }
    // Anything else reads as before.
    let text = DEMO.usage_text("invalid number: 5 é");
    assert!(text.starts_with("demo: invalid number: 5 é\nUsage: demo "));
}
