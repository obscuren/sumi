//! Exercise one live desktop after the unlinked console check, then
//! optionally alternate accounts on the same display after logout.
use super::*;
const CYCLES: usize = 6;
const DRAINED: &str = concat!(
    "capacity drained Usage { roots: 0, children: 0, mapped: 0, ",
    "handles: 0, queued: 0, pixels: 0, buffer_pages: 0, copy_pages: 0 }",
);

fn snap(large: bool) -> &'static str {
    if large {
        "size=952x1138 serial=2"
    } else {
        "size=632x738 serial=2"
    }
}

fn frame(text: &'static str) -> qemu::Step<'static> {
    Expect {
        tag: "windowd",
        text,
    }
}

// The console used session 3. Keep the numbered expectations alive for
// the entire script so a previous login cannot satisfy a later one.
pub(super) fn account_sessions() -> Vec<(String, String)> {
    (4..=15)
        .map(|n| {
            (
                format!(
                    "desktop session {n} verified (uid {})",
                    if n % 2 == 0 { 1001 } else { 1002 }
                ),
                format!("desktop session {n} ended, job empty"),
            )
        })
        .collect()
}

pub(super) fn account_changes(sessions: &[(String, String)], large: bool) -> Vec<qemu::Step<'_>> {
    let mut steps = Vec::new();
    for (i, (verified, ended)) in sessions.iter().enumerate() {
        steps.extend([
            Expect {
                tag: "dispd",
                text: "protected form Entry",
            },
            // A shortcut at the greeter must not launch anything in the
            // next account. Also catch a delayed second terminal at logout.
            Forbid {
                tag: "windowd",
                text: "capacity peak Usage { roots: 1,",
            },
            Forbid {
                tag: "windowd",
                text: "capacity peak Usage { roots: 2,",
            },
            Monitor("sendkey meta_l-ret"),
            Type(if i % 2 == 0 { "guest\n" } else { "shelltest\n" }),
            Secret(qemu::Protected("sumi-test-password\n")),
            Expect {
                tag: "logind",
                text: verified,
            },
            frame(RUNNER_READY),
            Pause(460),
            // Drain fresh serial evidence through a seat round trip. A
            // pause by itself does not consume output under the guard.
            Monitor("sendkey ctrl-alt-f12"),
            Expect {
                tag: "dispd",
                text: "front 12 matches its buffer",
            },
            Monitor("sendkey ctrl-alt-f6"),
            frame("desk presented"),
            Allow {
                tag: "windowd",
                text: "capacity peak Usage { roots: 1,",
            },
            Pause(200),
            Monitor("sendkey meta_l-ret"),
            frame("capacity peak Usage { roots: 1, children: 0, mapped: 1,"),
            frame("size=720x440 serial=1"),
            Pause(460),
            Type("soak"),
            frame("size=720x440 serial=1 edit_to_shown="),
            Monitor("sendkey meta_l-left"),
            frame(snap(large)),
            Pause(230),
            Monitor("sendkey meta_l-down"),
            frame("size=720x440 serial=3"),
            Pause(250),
            // Leave Suzuri running through confirmation.
            Monitor("sendkey ctrl-alt-q"),
            Expect {
                tag: "dispd",
                text: "protected form Confirm",
            },
            Monitor("sendkey ret"),
            frame(DRAINED),
            Expect {
                tag: "logind",
                text: ended,
            },
            Allow {
                tag: "windowd",
                text: "capacity peak Usage { roots: 2,",
            },
        ]);
    }
    steps
}

pub(super) fn exercise(large: bool) -> Vec<qemu::Step<'static>> {
    let mut steps = Vec::new();
    for text in ["size=720x440", "size=952x", "size=632x"] {
        steps.push(Allow {
            tag: "windowd",
            text,
        });
    }
    let start = [
        Monitor("sendkey meta_l-ret"),
        frame("size=720x440 serial=1"),
        Pause(460),
    ];
    let close = [Type("exit\n"), frame("retired launch"), Pause(REST)];
    for _ in 0..CYCLES {
        steps.extend(start);
        steps.extend([
            Monitor("sendkey meta_l-shift-2"),
            Pause(220),
            Monitor("sendkey meta_l-2"),
            Pause(260),
            Monitor("sendkey meta_l-left"),
            frame(snap(large)),
            Pause(230),
            Monitor("sendkey meta_l-down"),
            frame("size=720x440 serial=3"),
            Pause(250),
            Monitor("sendkey meta_l-shift-1"),
            Pause(220),
            Monitor("sendkey meta_l-1"),
            Pause(300),
        ]);
        steps.extend(close);
    }
    // Fill every ordinary app slot. The next request must leave each
    // existing client intact. Drain all slots before measuring idle use.
    let capacity = match crate::desktop_memory::selected() {
        crate::desktop_memory::Memory::Low => 2,
        crate::desktop_memory::Memory::EightGiB => 5,
    };
    // Every existing terminal can redraw at 720×440. A repaint must not
    // trigger another shortcut before the new client has its own mapping.
    // Only the first terminal has no sibling that can supply this repaint.
    const MAPPED: [&str; 4] = [
        "capacity peak Usage { roots: 2, children: 0, mapped: 2,",
        "capacity peak Usage { roots: 3, children: 0, mapped: 3,",
        "capacity peak Usage { roots: 4, children: 0, mapped: 4,",
        "capacity peak Usage { roots: 5, children: 0, mapped: 5,",
    ];
    steps.extend(start);
    for count in 2..=capacity {
        steps.extend([
            Monitor("sendkey meta_l-ret"),
            Within(12),
            frame(MAPPED[count - 2]),
        ]);
        if count == capacity {
            steps.extend([frame("client frame 1 pid"), Pause(700)]);
        } else {
            steps.extend([frame("size=720x440 serial=1"), Pause(460)]);
        }
    }
    overflow(&mut steps);
    for _ in 2..capacity {
        steps.extend(close);
    }
    steps.extend([
        Type("ps -a\n"),
        Expect {
            tag: "dispd",
            text: "prompt on 6",
        },
        Pause(200),
        Monitor("sendkey esc"),
        frame("desk presented"),
        Pause(380),
    ]);
    steps.extend(close);
    steps.push(frame(DRAINED));
    // A session without Kokoro had 1940 pages here on x86. A closed Kokoro takes about 1000 more, 900 of them
    // for its program. While it kept the picture of its panel, there were 3020 on x86, 3080 there on the
    // large screen, and 2938 on ARM, of which the picture was 82, 122 and 82. Kami gives that back.
    // A heap grows by 16 pages at a time and never shrinks, so one such step can come late.
    // A terminal that survives has more than 2000, and is found.
    steps.extend([
        Monitor("sendkey ctrl-alt-l"),
        ExpectAtMost {
            tag: "logind",
            text: "desktop session 2 at lock uses ",
            max: 3072,
            warn: Some(3008),
        },
        Expect {
            tag: "dispd",
            text: "protected form Entry",
        },
        Secret(qemu::Protected("sumi-test-password\n")),
        Expect {
            tag: "logind",
            text: "desktop session 2 verified",
        },
        frame("desk presented"),
        Pause(340),
    ]);
    steps
}

fn overflow(steps: &mut Vec<qemu::Step<'static>>) {
    steps.extend([
        Forbid {
            tag: "windowd",
            text: "client frame 1 pid",
        },
        Forbid {
            tag: "windowd",
            text: "retired launch",
        },
        Monitor("sendkey meta_l-ret"),
        // What is typed before the window shows goes nowhere (D7e).
        Pause(REST),
        // A pause delays the next key but consumes no serial output. Keep
        // both guards open through an edit before allowing the first exit.
        Type("exit"),
        Within(12),
        Expect {
            tag: "windowd",
            text: "edit_to_shown=",
        },
        Allow {
            tag: "windowd",
            text: "retired launch",
        },
        Type("\n"),
        Expect {
            tag: "windowd",
            text: "retired launch",
        },
        Pause(REST),
        Allow {
            tag: "windowd",
            text: "client frame 1 pid",
        },
    ]);
}

#[test]
fn kokoro_has_the_keys_first() {
    let client = include_str!("../../../../user-std/windowd/src/client.rs");
    assert!(client.contains(&format!("{RUNNER_READY:?}")));
    let [open, line] = run("suz\n");
    assert_eq!((open, line), (Monitor("sendkey meta_l-spc"), Type("suz\n")));
    for wrong in ["", "\n", "suz", "s\nz\n"] {
        assert!(
            std::panic::catch_unwind(|| run(wrong)).is_err(),
            "{wrong:?}"
        );
    }
}

#[test]
fn overflow_guards_stay_active_until_a_surviving_terminal_answers() {
    let mut steps = Vec::new();
    overflow(&mut steps);
    // The live runner consumes timing directives without feeding serial lines.
    steps.retain(|step| !matches!(step, Pause(_) | Within(_)));
    let edited = "  1.100 windowd client frame 9 pid 61 edit_to_shown=140us";
    let retired = "  1.200 windowd retired launch 26";
    for unexpected in ["  1.050 windowd client frame 1 pid 65", retired] {
        assert!(qemu::replay(&steps, &[], &[unexpected, edited, retired]).is_err());
    }
    assert!(
        qemu::replay(
            &steps,
            &[],
            &[edited, "  1.150 windowd client frame 1 pid 65", retired]
        )
        .is_err()
    );
    assert_eq!(qemu::replay(&steps, &[], &[edited]), Ok(false));
    assert_eq!(qemu::replay(&steps, &[], &[edited, retired]), Ok(true));
}

#[test]
fn alternating_accounts_require_fresh_frames_and_a_full_drain_each_time() {
    let sessions = account_sessions();
    let mut steps = account_changes(&sessions, false);
    steps.retain(|step| !matches!(step, Pause(_) | Within(_)));
    let users: Vec<_> = steps
        .iter()
        .filter_map(|step| match step {
            Type(user) if user.ends_with('\n') => Some(*user),
            _ => None,
        })
        .collect();
    assert_eq!(users, ["guest\n", "shelltest\n"].repeat(6));
    let mut log = Vec::new();
    for n in 4..=15 {
        log.extend([
            "dispd protected form Entry".to_string(),
            format!(
                "logind desktop session {n} verified (uid {})",
                if n % 2 == 0 { 1001 } else { 1002 }
            ),
            format!("windowd {RUNNER_READY}"),
            "dispd front 12 matches its buffer".into(),
            "windowd desk presented".into(),
            "windowd capacity peak Usage { roots: 1, children: 0, mapped: 1,".into(),
            "windowd size=720x440 serial=1".into(),
            "windowd size=720x440 serial=1 edit_to_shown=200us".into(),
            "windowd size=632x738 serial=2".into(),
            "windowd size=720x440 serial=3".into(),
            "dispd protected form Confirm".into(),
            concat!(
                "windowd capacity drained Usage { roots: 0, children: 0, mapped: 0, ",
                "handles: 0, queued: 0, pixels: 0, buffer_pages: 0, copy_pages: 0 }"
            )
            .into(),
            format!("logind desktop session {n} ended, job empty"),
        ]);
    }
    let lines: Vec<_> = log.iter().map(|line| format!("  1.100 {line}")).collect();
    let mut lines: Vec<_> = lines.iter().map(String::as_str).collect();
    assert_eq!(qemu::replay(&steps, &[], &lines), Ok(true));
    // A delayed greeter shortcut must fail before the deliberate launch,
    // or when a second root appears alongside the real terminal.
    for (index, extra) in [
        (3, "  1.100 windowd capacity peak Usage { roots: 1,"),
        (7, "  1.100 windowd capacity peak Usage { roots: 2,"),
    ] {
        lines.insert(index, extra);
        assert!(qemu::replay(&steps, &[], &lines).is_err());
        lines.remove(index);
    }
    let saved = lines[1];
    lines[1] = "  1.100 logind desktop session 4 verified (uid 1002)";
    assert_ne!(qemu::replay(&steps, &[], &lines), Ok(true));
    lines[1] = saved;
    // Removing any event in the first session must stall the script.
    for i in 0..lines.len() / sessions.len() {
        let line = lines.remove(i);
        assert_ne!(qemu::replay(&steps, &[], &lines), Ok(true), "{line}");
        lines.insert(i, line);
    }
}
