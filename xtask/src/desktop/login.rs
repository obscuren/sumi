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
    let steps = [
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
    ];
    qemu::run_until(
        cmd,
        &steps,
        &fail_on(&[
            ("dispd", "does not match"),
            ("windowd", "desktop stopped"),
            ("init", "cannot start windowd"),
            ("init", "logind crashed"),
            ("init", "dispd crashed"),
            ("dispd", "desktop startup timed out"),
        ]),
        false,
        Duration::from_secs(timeout),
        Some(&monitor),
        &place.console,
    )?;
    Ok(())
}
