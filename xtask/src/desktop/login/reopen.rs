//! Remount the original disk in a second VM. This sequence never types
//! a launch shortcut, a command, or an application name before capture.
use super::*;
pub(super) fn check(place: &Place, timeout: u64, large: bool) -> Result<(), String> {
    let dir = place.root.join(place.files.esp.parent().unwrap());
    let monitor = dir.join(MONITOR_SOCKET);
    let mut cmd = qemu::headless_command(place.root, &place.files, qemu::CORES);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    let shot = |f: &str| format!("screendump {}", dir.join(f).display());
    let first = shot("restored.ppm");
    let other = shot("switched.ppm");
    let image = format!("{} -f png", shot("restored.png"));
    qemu::run_until(
        cmd,
        &[
            Await {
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
            Await {
                tag: "windowd",
                text: "size=720x440",
            },
            Pause(900),
            Monitor(&first),
            Monitor(&image),
            Monitor("sendkey meta_l-tab"),
            Pause(650),
            Monitor(&other),
            Type("echo reopen=off > .sumi-desktop\n"),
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
        ],
        &fail_on(&[
            ("dispd", "does not match"),
            ("windowd", "desktop stopped"),
            ("init", "logind crashed"),
            ("logind", "desktop broker disconnected"),
            ("init", "desktop state unavailable"),
        ]),
        false,
        Duration::from_secs(timeout.min(45)),
        Some(&monitor),
        &place.console,
    )?;
    let load = |name: &str| std::fs::read(dir.join(name)).map_err(|e| e.to_string());
    let before = load("separate.ppm")?;
    let (w, h, p) = qemu::ppm(&before)?;
    let mut normal = false;
    let mut snapped = false;
    for name in ["restored.ppm", "switched.ppm"] {
        let data = load(name)?;
        let (width, height, px) = qemu::ppm(&data)?;
        if (width, height) != (w, h) {
            return Err("restore resolution changed".into());
        }
        let prompt = |x: usize, y: usize| {
            (0..19).all(|row| {
                let a = 3 * ((116 + row) * w + 108);
                let b = 3 * ((y + row) * w + x);
                px[b..b + 144 * 3] == p[a..a + 144 * 3]
                    && px[b + 160 * 3..b + 320 * 3]
                        .chunks_exact(3)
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
