//! Standalone login boot using production binaries and disposable accounts.
use super::*;

pub(crate) fn launch(
    root: &Path,
    headless: bool,
    large: bool,
    timeout: Option<u64>,
    cmdline: &str,
) -> Result<ExitCode, String> {
    let image = image::compile(root, false, Ramdisk::Graphical)?;
    let name = if large { "graphical-hd" } else { "graphical" };
    let files = boot_files(root, name, &image)?;
    let place = Place {
        root,
        files,
        console: Console::live(),
    };
    let cmdline = if cmdline.is_empty() {
        "sumi.boot=graphical"
    } else {
        cmdline
    };
    image::assemble(
        root,
        &image,
        cmdline,
        large.then_some(MEASURE_RESOLUTION),
        &place.files,
    )?;
    if !headless {
        return Ok(if qemu::run(root, &place.files, false, timeout)? {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }
    check(&place, timeout.unwrap_or(90), cmdline)?;
    eprintln!("xtask: {name} passed");
    Ok(ExitCode::SUCCESS)
}

pub(crate) fn check(place: &Place, timeout: u64, cmdline: &str) -> Result<(), String> {
    let dir = place.root.join(place.files.esp.parent().unwrap());
    let monitor = dir.join(MONITOR_SOCKET);
    let mut cmd = qemu::headless_command(place.root, &place.files, qemu::CORES);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    let initial = if cmdline == "sumi.boot=graphical" {
        "desktop waiting desk-splash"
    } else {
        "desktop waiting desk-boot"
    };
    let shot = |label: &str| {
        format!(
            "screendump {} -f png",
            dir.join(format!("{label}.png")).display()
        )
    };
    let (entry, locked, refused, active) = (
        shot("greeter"),
        shot("locked"),
        shot("refused"),
        shot("active"),
    );
    let pass = Secret(qemu::Protected("sumi-test-password\n"));
    let terminal = shot("suzuri");
    let original = format!("screendump {}", dir.join("original.ppm").display());
    let copied = format!("screendump {}", dir.join("copied.ppm").display());
    let second = shot("second");
    let pixels = dir.join("session.ppm");
    let capture = format!("screendump {}", pixels.display());
    let mut steps = vec![
        ExpectAtLeast {
            tag: "job",
            text: "kernel heap,",
            min: 91_008,
            warn: None,
        },
        Await {
            tag: "init",
            text: initial,
        },
        Await {
            tag: "init",
            text: "desktop start requested",
        },
        Await {
            tag: "dispd",
            text: "desktop registration complete",
        },
        Seen {
            tag: "logind",
            text: "5 session slots reserved",
        },
        Await {
            tag: "dispd",
            text: "protected form Entry",
        },
        Monitor(&entry),
        Type("shelltest\n"),
        Secret(qemu::Protected("wrong\n")),
        Await {
            tag: "dispd",
            text: "protected form Refused",
        },
        Monitor(&refused),
        Type("shelltest\n"),
        Secret(qemu::Protected("unfinished")),
        Monitor("sendkey ctrl-alt-f1"),
        Expect {
            tag: "dispd",
            text: "front 1 matches its buffer",
        },
        Monitor("sendkey ctrl-alt-f6"),
        Pause(300),
        Type("shelltest\n"),
        pass,
        Expect {
            tag: "logind",
            text: "desktop session 1 verified",
        },
        Pause(360),
        Monitor(&active),
        Monitor(&capture),
        Monitor("sendkey meta_l-ret"),
        Await {
            tag: "windowd",
            text: "size=720x440 serial=1",
        },
        Pause(300),
        Type("echo desktop\n"),
        Pause(250),
        Monitor(&terminal),
        Type("printf '\\033[2J\\033[Hsuminine\\n'\n"),
        Pause(450),
        Monitor(&original),
        Monitor("mouse_move -110 -110"),
        Monitor("mouse_move -110 -110"),
        Monitor("mouse_move -110 -110"),
        Monitor("mouse_move -110 -110"),
        Monitor("mouse_move -110 -110"),
        Monitor("mouse_move -110 -110"),
        Monitor("mouse_move 110 110"),
        Monitor("mouse_move 0 12"),
        Monitor("mouse_button 1"),
        Monitor("mouse_move 56 0"),
        Monitor("mouse_button 0"),
        Monitor("sendkey meta_l-c"),
        Pause(300),
        Monitor("sendkey meta_l-spc"),
        Pause(460),
        Type("suz"),
        Pause(300),
        Monitor("sendkey ret"),
        Expect {
            tag: "windowd",
            text: "size=720x440 serial=1",
        },
        Pause(480),
        Type("echo "),
        Monitor("sendkey meta_l-v"),
        Pause(330),
        Monitor("sendkey ret"),
        Pause(350),
        Monitor(&copied),
        Monitor(&second),
        Type("exit\n"),
        Pause(550),
    ];
    // Open a third terminal from the panel after the search result has exited.
    steps.extend(std::iter::repeat_n("mouse_move -110 110", 18).map(Monitor));
    steps.extend([
        Monitor("mouse_move 25 -14"),
        Pause(150),
        Monitor("mouse_button 1"),
        Pause(100),
        Monitor("mouse_button 0"),
        Pause(380),
        Monitor("sendkey ret"),
        Expect {
            tag: "windowd",
            text: "size=720x440 serial=1",
        },
        Pause(480),
        Monitor("sendkey ctrl-alt-l"),
        Expect {
            tag: "dispd",
            text: "protected form Entry",
        },
        Monitor(&locked),
        pass,
        Expect {
            tag: "logind",
            text: "desktop session 1 verified",
        },
        Pause(250),
        Monitor("sendkey ctrl-alt-q"),
        Expect {
            tag: "dispd",
            text: "protected form Confirm",
        },
        Monitor("sendkey ret"),
        Expect {
            tag: "logind",
            text: "desktop session 1 ready to commit",
        },
        Expect {
            tag: "logind",
            text: "desktop session 1 logout committed",
        },
        Expect {
            tag: "logind",
            text: "desktop session 1 ended",
        },
        Expect {
            tag: "dispd",
            text: "protected form Entry",
        },
        Monitor("sendkey ctrl-alt-f12"),
        Expect {
            tag: "dispd",
            text: "front 12 matches its buffer",
        },
        Monitor("sendkey ctrl-alt-f1"),
        Expect {
            tag: "dispd",
            text: "front 1 matches its buffer",
        },
    ]);
    qemu::run_until(
        cmd,
        &steps,
        &fail_on(&[
            ("dispd", "does not match"),
            ("windowd", "desktop stopped"),
            ("init", "cannot start windowd"),
            ("init", "logind crashed"),
            ("init", "cannot start logind"),
            ("init", "cannot start consoles"),
            ("init", "cannot start privd"),
            ("init", "cannot supply desktop view"),
            ("logind", "cannot start desktop broker"),
            ("logind", "desktop component"),
            ("logind", "desktop broker disconnected"),
            ("init", "dispd crashed"),
            ("dispd", "desktop startup timed out"),
        ]),
        false,
        Duration::from_secs(timeout),
        Some(&monitor),
        &place.console,
    )?;
    let data = std::fs::read(pixels).map_err(|e| e.to_string())?;
    let (w, h, p) = qemu::ppm(&data)?;
    if !matches!((w, h), (1280, 800) | (1920, 1200)) {
        return Err("unexpected session size".into());
    }
    let at = |x: usize, y: usize| &p[((h - 30 + y) * w + x) * 3..][..3];
    if at(26, 21) != [184, 67, 46] || at(81, 7) != [38, 38, 36] {
        return Err("no live desktop panel".into());
    }
    // The second Fude prompt renders the pasted word after "echo ".
    // Check all eight cells, away from the mouse cursor, and reject blank cells.
    let cells = |name: &str, x: usize| -> Result<Vec<u8>, String> {
        let bytes = std::fs::read(dir.join(name)).map_err(|e| e.to_string())?;
        let (width, height, pix) = qemu::ppm(&bytes)?;
        if (width, height) != (w, h) {
            return Err("clipboard capture size".into());
        }
        let mut out = Vec::new();
        for row in 116..135 {
            let start = 3 * (w * row + x);
            out.extend_from_slice(&pix[start..start + 64 * 3]);
        }
        Ok(out)
    };
    let word = cells("original.ppm", 108)?;
    if word.iter().all(|v| *v == word[0]) || word != cells("copied.ppm", 300)? {
        return Err("clipboard text did not reach second shell".into());
    }
    Ok(())
}
