//! Remount the original disk in a second VM. This sequence never types
//! a launch shortcut, a command, or an application name before capture.
use super::soak;
use super::*;

/// The prompt of whichever of the two terminals is in front. The prompt of the snapped window stays
/// in sight above the normal one, whose frame begins at y=80, and its shell can be ready first. So
/// the lines below the prompt count too: they are empty in the front window, and the frame of the
/// other one runs through them in the window behind.
///
/// The part begins after five letters of the prompt. `original` was taken with the pointer at
/// (134, 143), and a screen without a cursor plane has the pointer in its pictures.
fn front_prompt(original: &Path) -> qemu::PixelMatch<'_> {
    qemu::PixelMatch {
        reference: qemu::PixelSource::Screenshot(original),
        from: (148, 116),
        to: (148, 116),
        alternate: Some((52, 36)),
        size: (104, 60),
    }
}

pub(super) fn check(
    mut cmd: std::process::Command,
    dir: &Path,
    console: &Console,
    timeout: u64,
    large: bool,
    seat: &str,
) -> Result<(), String> {
    let monitor = dir.join(MONITOR_SOCKET);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    let shot = |f: &str| format!("screendump {}", dir.join(f).display());
    let choice = format!("{} -f png", shot("console-access.png"));
    let direct = format!("{} -f png", shot("console-client.png"));
    let source = dir.join("hello-source.ppm");
    let sent = dir.join("hello-sent.ppm");
    let moved = dir.join("hello-moved.ppm");
    let reset = dir.join("default-appearance.ppm");
    let boot_log = format!("{} -f png", shot("boot-log.png"));
    let first = dir.join("restored.ppm");
    let other = dir.join("switched.ppm");
    let original = dir.join("separate.ppm");
    // Process startup order is unconstrained on remount. A submitted
    // window can still be blank while its shell starts. Wait for the
    // prompt pixels before switching, then verify both distinct positions.
    let prompt = front_prompt(&original);
    let image = format!("{} -f png", shot("restored.png"));
    let mut steps = Vec::new();
    steps.extend([
        Await {
            tag: "init",
            text: "desktop start requested",
        },
        Monitor("sendkey esc"),
        Expect {
            tag: "dispd",
            text: "boot log selected",
        },
        Await {
            tag: "console1",
            text: "session handed to /admin/login",
        },
        Await {
            tag: "windowd",
            text: seat,
        },
        Pause(460),
        Monitor(&boot_log),
        Monitor("sendkey ctrl-alt-f6"),
        Expect {
            tag: "dispd",
            text: "protected form Entry",
        },
        Type("shelltest\n"),
        Secret(qemu::Protected("sumi-test-password\n")),
        Await {
            tag: "kurafsd",
            text: "storage for desktop opened",
        },
        Await {
            tag: "logind",
            text: "desktop session 1 verified",
        },
        Await {
            tag: "windowd",
            text: if large {
                "size=952x1138"
            } else {
                "size=632x738"
            },
        },
        // The snapped window can cover the normal one before its first
        // presentation. Require both mappings before switching between them.
        Await {
            tag: "windowd",
            text: "capacity peak Usage { roots: 2, children: 0, mapped: 2,",
        },
        Pause(900),
        Within(6),
        Screendump {
            capture: &first,
            wait_for: Some(prompt),
        },
        Monitor(&image),
        Monitor("sendkey meta_l-tab"),
        // Await also remembers a normal frame shown before the switch.
        Within(6),
        Await {
            tag: "windowd",
            text: "size=720x440",
        },
        Pause(650),
        Within(6),
        Screendump {
            capture: &other,
            wait_for: Some(qemu::PixelMatch {
                reference: qemu::PixelSource::Complement {
                    reference: &original,
                    previous: &first,
                },
                ..prompt
            }),
        },
        Type("echo reopen=off > .sumi-desktop\n"),
        Pause(300),
        Type("echo invalid > .sumi-appearance\n"),
        Pause(450),
        Monitor("sendkey ctrl-alt-q"),
        Expect {
            tag: "dispd",
            text: "protected form Confirm",
        },
        Monitor("sendkey ret"),
        Expect {
            tag: "logind",
            text: "desktop session 1 ended, job empty",
        },
        Expect {
            tag: "dispd",
            text: "protected form Entry",
        },
        Type("shelltest\n"),
        Secret(qemu::Protected("sumi-test-password\n")),
        Expect {
            tag: "logind",
            text: "desktop session 2 verified",
        },
        // The steps of `soak::exercise` need Super+Enter.
        Expect {
            tag: "windowd",
            text: RUNNER_READY,
        },
        Forbid {
            tag: "windowd",
            text: "size=720x440",
        },
        Forbid {
            tag: "windowd",
            text: "size=952x",
        },
        Forbid {
            tag: "windowd",
            text: "size=632x",
        },
        Pause(1300),
        snapshot(&reset),
        // A console with no authenticated user cannot be selected.
        Monitor("sendkey ctrl-alt-g"),
        Expect {
            tag: "dispd",
            text: "protected form Link",
        },
        Pause(220),
        Monitor(&choice),
        Monitor("sendkey 1"),
        Expect {
            tag: "dispd",
            text: "protected form LinkFailed",
        },
        Monitor("sendkey esc"),
        Expect {
            tag: "windowd",
            text: "desk presented",
        },
        Monitor("sendkey ctrl-alt-f1"),
        Pause(350),
        Type("shelltest\n"),
        Secret(qemu::Protected("sumi-test-password\n")),
        Expect {
            tag: "logind",
            text: "shelltest logged in on 1 (session 3)",
        },
        Pause(620),
        Forbid {
            tag: "windowd",
            text: "size=400x200",
        },
        Type("tcc -o hello /sys/share/examples/hello.c && ./hello\n"),
        Pause(1150),
        Monitor("sendkey ctrl-alt-f6"),
        Expect {
            tag: "windowd",
            text: "desk presented",
        },
        Pause(300),
        Monitor("sendkey ctrl-alt-g"),
        Expect {
            tag: "dispd",
            text: "protected form Link",
        },
        Pause(220),
        Monitor("sendkey 1"),
        Expect {
            tag: "logind",
            text: "desktop console access updated",
        },
        Expect {
            tag: "windowd",
            text: "desk presented",
        },
        Monitor("sendkey ctrl-alt-f1"),
        Pause(360),
        Allow {
            tag: "windowd",
            text: "size=400x200",
        },
        Type("./hello\n"),
        Pause(200),
        Monitor("sendkey ctrl-alt-f6"),
        Await {
            tag: "windowd",
            text: "size=400x200 serial=1",
        },
        Pause(600),
        Monitor(&direct),
        snapshot(&source),
        Monitor("sendkey meta_l-shift-2"),
        Pause(450),
        snapshot(&sent),
        Monitor("sendkey meta_l-2"),
        Pause(450),
        snapshot(&moved),
        Monitor("sendkey meta_l-shift-1"),
        Pause(250),
        Monitor("sendkey meta_l-1"),
        Pause(450),
        Monitor("sendkey ctrl-alt-g"),
        Expect {
            tag: "dispd",
            text: "protected form Link",
        },
        Pause(220),
        Monitor("sendkey 0"),
        Expect {
            tag: "logind",
            text: "desktop console access updated",
        },
        Expect {
            tag: "windowd",
            text: "desk presented",
        },
        Pause(400),
        Monitor("sendkey ctrl-alt-g"),
        Expect {
            tag: "dispd",
            text: "protected form Link",
        },
        Pause(220),
        Monitor("sendkey 1"),
        Expect {
            tag: "logind",
            text: "desktop console access updated",
        },
        Expect {
            tag: "windowd",
            text: "desk presented",
        },
        Pause(250),
        Monitor("sendkey ctrl-alt-l"),
        Expect {
            tag: "dispd",
            text: "protected form Entry",
        },
        Secret(qemu::Protected("sumi-test-password\n")),
        Expect {
            tag: "logind",
            text: "desktop session 2 verified",
        },
        Expect {
            tag: "windowd",
            text: "desk presented",
        },
        Forbid {
            tag: "windowd",
            text: "size=400x200",
        },
        Monitor("sendkey ctrl-alt-f1"),
        Pause(350),
        Type("./hello\n"),
        Pause(650),
        Type("exit\n"),
        Expect {
            tag: "logind",
            text: "session 3 ended",
        },
        Monitor("sendkey ctrl-alt-f6"),
        Expect {
            tag: "windowd",
            text: "desk presented",
        },
        Pause(350),
    ]);
    steps.extend(soak::exercise(large));
    steps.extend([
        Monitor("sendkey ctrl-alt-q"),
        Expect {
            tag: "dispd",
            text: "protected form Confirm",
        },
        Monitor("sendkey ret"),
        Expect {
            tag: "logind",
            text: "desktop session 2 ended, job empty",
        },
    ]);
    let sessions;
    let timeout = if std::env::var("SUMI_LOGIN_SOAK").as_deref() == Ok("1") {
        sessions = soak::account_sessions();
        steps.extend(soak::account_changes(&sessions, large));
        timeout
    } else {
        // The limit of this boot. Its steps take about 70 to 90 s on a quiet Mac and took up to 116 s on
        // a busy one, where 105 s ended four boots a moment after their last key (24 December
        // 2026, x86_64 at 1920x1200).
        timeout.min(180)
    };
    qemu::run_until(
        cmd,
        &steps,
        &fail_on(&[
            ("dispd", "does not match"),
            ("windowd", "desktop stopped"),
            ("init", "logind crashed"),
            ("logind", "desktop broker disconnected"),
            ("init", "desktop state unavailable"),
        ]),
        false,
        Duration::from_secs(timeout),
        Some(&monitor),
        console,
    )?;
    let load = |name: &str| std::fs::read(dir.join(name)).map_err(|e| e.to_string());
    let before = load("separate.ppm")?;
    let (w, h, p) = qemu::ppm(&before)?;
    let seal = |px: &[u8]| {
        let at = 3 * ((h - 30 + 21) * w + 26);
        [px[at], px[at + 1], px[at + 2]]
    };
    let default = load("default-appearance.ppm")?;
    let (dw, dh, frame) = qemu::ppm(&default)?;
    if (dw, dh) != (w, h) || seal(frame) != seal(p) || seal(frame) == [0x97, 0x29, 0x21] {
        return Err("invalid appearance did not restore the system seal".into());
    }
    // The linked console's Hello is the only window. Compare a patch
    // inside its content against the empty workspace captured at login.
    let sample = |px: &[u8]| {
        (150..214)
            .flat_map(|y| {
                let at = 3 * (w * y + 160);
                px[at..at + 192].iter().copied()
            })
            .collect::<Vec<_>>()
    };
    let patch = |name| -> Result<Vec<u8>, String> {
        let data = load(name)?;
        let (width, height, px) = qemu::ppm(&data)?;
        if (width, height) != (w, h) {
            return Err("workspace resolution changed".into());
        }
        Ok(sample(px))
    };
    let source = patch("hello-source.ppm")?;
    let empty = sample(frame);
    if source == empty || patch("hello-sent.ppm")? != empty || patch("hello-moved.ppm")? != source {
        return Err("direct C window did not move to desktop two".into());
    }
    let mut normal = false;
    let mut snapped = false;
    for name in ["restored.ppm", "switched.ppm"] {
        let data = load(name)?;
        let (width, height, px) = qemu::ppm(&data)?;
        if (width, height) != (w, h) {
            return Err("restore resolution changed".into());
        }
        if seal(px) != [0x97, 0x29, 0x21] {
            return Err(format!("session seal was {:?}", seal(px)));
        }
        let prompt = |x: usize, y: usize| {
            (0..19).all(|row| {
                let a = 3 * ((116 + row) * w + 108);
                let b = 3 * ((y + row) * w + x);
                px[b..b + 144 * 3] == p[a..a + 144 * 3]
                    && px[b + 160 * 3..b + 320 * 3]
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .copied()
                        .all(|p| p == [50, 51, 50])
            })
        };
        normal |= prompt(108, 116);
        snapped |= prompt(12, 36);
    }
    if !normal || !snapped {
        return Err(format!(
            "fresh terminal prompts normal={normal}, snapped={snapped}"
        ));
    }
    Ok(())
}

/// A picture with the two terminals, the front one last, and the pointer. `ready` tells for each
/// whether its shell has written the prompt.
#[cfg(test)]
fn terminals(windows: &[(&str, bool)], pointer: (usize, usize)) -> Vec<u8> {
    let (w, h) = (900, 800);
    let mut px = vec![[0x8c, 0x8b, 0x85]; w * h];
    let mut fill = |x: usize, y: usize, width: usize, height: usize, color| {
        for row in px.chunks_mut(w).skip(y).take(height) {
            row[x..x + width].fill(color);
        }
    };
    for &(name, ready) in windows {
        let (x, y, width, height) = match name {
            "normal" => (100, 108, 720, 440),
            _ => (4, 28, 632, 738),
        };
        fill(x - 4, y - 28, width + 8, height + 32, [0xb3, 0xb2, 0xad]);
        fill(x, y, width, height, [50, 51, 50]);
        if ready {
            fill(x + 8, y + 12, 140, 10, [0x8f, 0xa8, 0xc4]);
        }
    }
    fill(pointer.0, pointer.1, 12, 21, [0, 0, 0]);
    let mut picture = format!("P6\n{w} {h}\n255\n").into_bytes();
    picture.extend(px.into_iter().flatten());
    picture
}

#[test]
fn only_the_prompt_of_the_front_terminal_lets_the_check_go_on() {
    // The first boot leaves the pointer in the reference. The next one has it in the middle.
    let original = terminals(&[("normal", true)], (134, 143));
    let terminals = |windows: &[(&str, bool)]| terminals(windows, (450, 400));
    let path = Path::new("");
    let seen = |windows: &[(&str, bool)]| {
        let picture = terminals(windows);
        front_prompt(path).matches(&original, &picture).unwrap()
    };
    // The shell behind is ready and in sight. Super+Tab now would hide the one that is not.
    assert!(!seen(&[("snapped", true), ("normal", false)]));
    assert!(seen(&[("snapped", true), ("normal", true)]));
    assert!(seen(&[("snapped", false), ("normal", true)]));
    assert!(!seen(&[("normal", true), ("snapped", false)]));
    assert!(seen(&[("normal", false), ("snapped", true)]));

    // After Super+Tab the other one has to be in front with its prompt.
    let switched = |before: &[(&str, bool)], after: &[(&str, bool)]| {
        let (before, after) = (terminals(before), terminals(after));
        let prompt = front_prompt(path);
        prompt.complements(&original, &before, &after).unwrap()
    };
    let normal = [("snapped", true), ("normal", true)];
    let snapped = [("normal", true), ("snapped", true)];
    assert!(switched(&normal, &snapped) && switched(&snapped, &normal));
    assert!(!switched(&normal, &normal) && !switched(&snapped, &snapped));
    assert!(!switched(&normal, &[("normal", true), ("snapped", false)]));
}
