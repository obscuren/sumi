//! Exercise the real game, menu, terminal borrow and clean return to the desktop.
//! The WAD and resulting screen capture stay in ignored local build directories.
use super::*;

pub(crate) fn check(place: &Place) -> Result<String, String> {
    let dir = place.root.join(place.files.esp.parent().unwrap());
    let monitor = dir.join(MONITOR_SOCKET);
    let mut cmd = qemu::headless_command(place.root, &place.files, qemu::CORES);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    let dump = dir.join("title.ppm");
    let title = format!("screendump {}", dump.display());
    let png = format!("screendump {} -f png", dir.join("desktop.png").display());
    let menu = format!("screendump {} -f png", dir.join("menu.png").display());
    let mut steps = vec![
        Await {
            tag: "dispd",
            text: "protected form Entry",
        },
        Pause(300),
        Type("shelltest\n"),
        Secret(qemu::Protected("sumi-test-password\n")),
        Expect {
            tag: "logind",
            text: "desktop session 1 verified",
        },
        Await {
            tag: "windowd",
            text: "desk presented",
        },
        Pause(900),
    ];
    steps.extend(std::iter::repeat_n("mouse_move -110 110", 18).map(Monitor));
    steps.extend([
        Monitor("mouse_move 25 -14"),
        Pause(150),
        Monitor("mouse_button 1"),
        Pause(100),
        Monitor("mouse_button 0"),
        Pause(400),
        Monitor(&menu),
        Monitor("sendkey down"),
        Pause(150),
        Monitor("sendkey ret"),
        Within(12),
        Expect {
            tag: "windowd",
            text: "size=720x440 serial=1",
        },
        Within(25),
        Expect {
            tag: "windowd",
            text: "client frame 70 pid ",
        },
        Monitor(&title),
        Monitor(&png),
        Monitor("sendkey esc"),
        Pause(350),
        Monitor("sendkey up"),
        Pause(200),
        Monitor("sendkey ret"),
        Pause(300),
        Monitor("sendkey y"),
        Within(12),
        Expect {
            tag: "windowd",
            text: "retired launch",
        },
        Monitor("sendkey meta_l-ret"),
        Expect {
            tag: "windowd",
            text: "size=720x440 serial=1",
        },
        Pause(600),
        Type("exit\n"),
        Expect {
            tag: "windowd",
            text: "retired launch",
        },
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
    ]);
    qemu::run_until(
        cmd,
        &steps,
        &fail_on(&[
            ("", KILLED),
            ("windowd", "desktop stopped"),
            ("logind", "desktop broker disconnected"),
            ("logind", "desktop component"),
            ("dispd", "desktop startup timed out"),
        ]),
        false,
        Duration::from_secs(85),
        Some(&monitor),
        &place.console,
    )?;
    let data = std::fs::read(dump).map_err(|e| e.to_string())?;
    let (w, h, pixels) = qemu::ppm(&data)?;
    // Examine the game surface, excluding the panel, background and window trim.
    if w < 320 || h < 200 {
        return Err("display too small for the title screen".into());
    }
    let mut colours = std::collections::BTreeSet::new();
    for y in h / 2 - 100..h / 2 + 100 {
        let start = 3 * (y * w + w / 2 - 160);
        colours.extend(pixels[start..start + 320 * 3].chunks_exact(3));
    }
    if colours.len() < 32 {
        return Err(format!(
            "expected game artwork, found only {} colours",
            colours.len()
        ));
    }
    Ok(format!("{} colours in the title area", colours.len()))
}
