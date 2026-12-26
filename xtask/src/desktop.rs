//! Disposable desktop boots. Interactive login uses a separate local account seed.
use super::*;
pub(super) mod doom;
mod evidence;
mod extensions;
mod faults;
mod gallery;
mod graphics;
mod layers;
pub(super) mod login;
mod policy;
mod sheet;
pub(super) mod terminal;
pub(super) use faults::faults;
use image::Ramdisk;
use qemu::Step::*;

// Require fresh presentation on both seats after a shell job retires.
// Use ordered expectations since these markers recur throughout the walk.
fn check_console_return(steps: &mut Vec<qemu::Step<'_>>) {
    steps.extend([
        Monitor("sendkey ctrl-alt-f1"),
        Expect {
            tag: "dispd",
            text: "front 1 matches its buffer",
        },
        Monitor("sendkey ctrl-alt-f6"),
        Expect {
            tag: "windowd",
            text: "desk presented",
        },
    ]);
}

/// `windowd` writes this when Kokoro has taken Super+Space and Super+Enter, once in each session. Before
/// that, nothing opens a program.
pub(crate) const RUNNER_READY: &str = "sheet shortcuts registered";

/// Opens the app that the letters of `line` find, from Kokoro, as a person does who does not look:
/// Super+Space, the letters and Return, which ends `line`. It waits for nothing. Kokoro gets all of the
/// letters, in this order, and its Return waits for the list of apps. If they find no app, no window comes.
pub(crate) fn run(line: &'static str) -> [qemu::Step<'static>; 2] {
    assert!(
        line.len() > 1 && line.find('\n') == Some(line.len() - 1),
        "{line:?}"
    );
    [Monitor("sendkey meta_l-spc"), Type(line)]
}

/// Opens the old launcher, which comes only where there is no Kokoro or where Kokoro hangs, and waits for
/// its list. It shows its window before it has the list and keeps letters that come before it, but
/// Return before the list closes it and starts nothing.
///
/// The pause is for letters: it asks windowd for them only after its first picture, and nothing says
/// when it has. Letters before that are lost.
fn launcher_listed(capture: &Path) -> [qemu::Step<'_>; 6] {
    [
        Monitor("sendkey meta_l-spc"),
        Within(20),
        Expect {
            tag: "windowd",
            text: "size=500x320 serial=1",
        },
        Within(20),
        launcher_pixel(capture, false, LISTED),
        Pause(700),
    ]
}

/// Opens a terminal where the launcher opens the programs. While it looks for programs, it drops this
/// shortcut without a word. It shows its window before that, so wait for its list.
pub(crate) fn launcher_terminal(capture: &Path) -> [qemu::Step<'_>; 7] {
    let [open, within, window, within_list, list, _] = launcher_listed(capture);
    [
        open,
        within,
        window,
        within_list,
        list,
        Monitor("sendkey esc"),
        Monitor("sendkey meta_l-ret"),
    ]
}

/// A place in the launcher's right margin that it covers only with two rows or more. Without its
/// list it has the height of one row (`Launcher::height` in user-std/sumi-shell/src/launcher.rs).
/// Before anything is typed, the list has at least Suzuri and some commands. In the
/// `terminal` boot it has only one row, so this is not for there. No window that a check has open
/// then reaches that far to the right.
const LISTED: (usize, usize) = (495, 125);

/// A frame log can precede presentation. Wait for the exposed
/// top-left face of the variable-height launcher before sending it any input.
fn launcher_face(capture: &Path, large: bool) -> qemu::Step<'_> {
    launcher_pixel(capture, large, (4, 4))
}

/// Waits until the launcher's face shows at `at`, counted from the launcher's top left corner.
fn launcher_pixel(capture: &Path, large: bool, at: (usize, usize)) -> qemu::Step<'_> {
    let origin = if large { (710, 220) } else { (390, 147) };
    Screendump {
        capture,
        wait_for: Some(qemu::PixelMatch {
            reference: qemu::PixelSource::Solid([0xc9, 0xc8, 0xc3]),
            from: (0, 0),
            to: (origin.0 + at.0, origin.1 + at.1),
            alternate: None,
            size: (1, 1),
        }),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn launch(
    guest: guest::Guest,
    root: &Path,
    headless: bool,
    large: bool,
    control: bool,
    fault: bool,
    terminal: bool,
    timeout: Option<u64>,
) -> Result<ExitCode, String> {
    if fault && (!headless || control || large) {
        return Err("use desktop --headless --faults alone".into());
    }
    if terminal && (fault || control) {
        return Err("use desktop --terminal without --control or --faults".into());
    }
    let disk = if terminal {
        Ramdisk::Terminal
    } else if control {
        Ramdisk::DesktopControl
    } else {
        Ramdisk::Desktop
    };
    let image = image::test_image(root, guest, disk)?;
    let name = if terminal {
        if large { "terminal-hd" } else { "terminal" }
    } else if fault {
        "desk-faults"
    } else if control {
        "desk-off"
    } else if large {
        "desk-hd"
    } else {
        "desk"
    };
    let mut files = boot_files(root, &format!("single-{name}"), &image)?;
    if guest == guest::Guest::Arm && !headless {
        files.cpu = arm_boot::launch_cpu(false)?;
    }
    let place = Place {
        root,
        files,
        console: Console::live(),
    };
    if fault {
        faults(&place, &image, timeout.unwrap_or(120))?;
        eprintln!("xtask: desk-faults passed");
        return Ok(ExitCode::SUCCESS);
    }
    if terminal && headless {
        terminal::check(&place, &image, large, timeout.unwrap_or(WALKTHROUGH_TIMEOUT))?;
        eprintln!("xtask: {name} passed");
        return Ok(ExitCode::SUCCESS);
    }
    if headless {
        check(
            &place,
            &image,
            large,
            control,
            timeout.unwrap_or(if control { 120 } else { WALKTHROUGH_TIMEOUT }),
        )?;
        eprintln!("xtask: {name} passed");
        return Ok(ExitCode::SUCCESS);
    }
    image::assemble(
        root,
        &image,
        "",
        large.then_some(MEASURE_RESOLUTION),
        &place.files,
    )?;
    Ok(if qemu::run(root, &place.files, false, timeout)? {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

// This client has presented its first frame. Compare the same two
// geometries in the same process, then leave diagnostics off until exit.
fn frame_samples(steps: &mut Vec<qemu::Step<'_>>) {
    let client = |text| Expect {
        tag: "windowtest",
        text,
    };
    steps.push(client("presented 1"));
    for quiet in [false, true] {
        if quiet {
            steps.extend([
                Monitor("sendkey u"),
                Expect {
                    tag: "windowd",
                    text: "client frame timings disabled",
                },
                Forbid {
                    tag: "windowd",
                    text: "client frame ",
                },
            ]);
        }
        steps.extend([
            Monitor("sendkey r"),
            client("redraw 32 callbacks 480x300"),
            Monitor("sendkey meta_l-left"),
            client("resize callback 632x768"),
            Monitor("sendkey r"),
            client("redraw 32 callbacks 632x768"),
            Monitor("sendkey meta_l-down"),
            client("resize callback 480x300"),
        ]);
    }
    steps.push(Allow {
        tag: "windowd",
        text: "client frame ",
    });
}

// The wall-clock limit of one boot of a multi-application walkthrough. It
// guards against a boot that goes on printing lines but never gets to its
// end. One that falls silent ends sooner (`qemu::QUIET`), and per-step,
// reboot and fault deadlines are independent. All of them end the run with
// the last lines and a picture of the screen. The limit leaves room for a
// busy Mac: at a load of 30 to 40 `desk-hd` on ARM was not done after 240 s
// and still made progress. About 15 s of that are the runner's own waits
// (`qemu::after_line`), and they cannot be shorter.
// Since the walk slides the desktop too, `desk-hd` on ARM needs about 310 s
// alone, and three boots at once were not done after 360 s.
pub(super) const WALKTHROUGH_TIMEOUT: u64 = 480;
pub(super) fn check(
    place: &Place,
    image: &image::Image,
    large: bool,
    control: bool,
    timeout: u64,
) -> Result<(), String> {
    image::assemble(
        place.root,
        image,
        "",
        large.then_some(MEASURE_RESOLUTION),
        &place.files,
    )?;
    let dir = place.root.join(place.files.esp.parent().unwrap());
    let monitor = dir.join(MONITOR_SOCKET);
    let mut cmd = qemu::headless_command(place.root, &place.files, qemu::CORES);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    let mut steps = vec![
        Forbid {
            tag: "",
            text: "sumi-test-password",
        },
        ExpectAtLeast {
            tag: "job",
            text: "kernel heap,",
            // The caps in the configuration are checked against this floor too.
            min: image::desktop_floor(false, image.guest),
            warn: None,
        },
        Seen {
            tag: "logind",
            text: "5 session slots reserved",
        },
        Await {
            tag: "dispd",
            text: if large {
                "claimed the screen 1920x1200"
            } else {
                "claimed the screen 1280x800"
            },
        },
        Await {
            tag: "dispd",
            text: "keyboard open",
        },
        Await {
            tag: "dispd",
            text: "screen 1 mark login",
        },
        Await {
            tag: "logscreen",
            text: "attached 12",
        },
    ];
    let ppm = dir.join("desk.ppm");
    let recovery = dir.join("recovered.ppm");
    let capture = format!("screendump {}", ppm.display());
    let recapture = format!("screendump {}", recovery.display());
    let png = format!("screendump {} -f png", dir.join("desk.png").display());
    let login = format!("screendump {} -f png", dir.join("console.png").display());
    let log = format!("screendump {} -f png", dir.join("log.png").display());
    let editor = format!("screendump {} -f png", dir.join("editor.png").display());
    let watch_path = dir.join("capture.ppm");
    let watch_ppm = format!("screendump {}", watch_path.display());
    let watch_png = format!("screendump {} -f png", dir.join("capture.png").display());
    let bar_path = dir.join("bar.ppm");
    let context_png = format!(
        "screendump {} -f png",
        dir.join("window-actions.png").display()
    );
    let switcher_png = format!("screendump {} -f png", dir.join("switcher.png").display());
    let programs_png = format!("screendump {} -f png", dir.join("programs.png").display());
    let filtered_png = format!("screendump {} -f png", dir.join("filtered.png").display());
    let icon_png = format!("screendump {} -f png", dir.join("tray-icon.png").display());
    let tray_png = format!("screendump {} -f png", dir.join("tray.png").display());
    let quiet_png = format!("screendump {} -f png", dir.join("quiet.png").display());
    let notice_png = format!("screendump {} -f png", dir.join("notice.png").display());
    let bar_png = format!("screendump {} -f png", dir.join("bar.png").display());
    let bar_ppm = format!("screendump {}", bar_path.display());
    let trusted = dir.join("consent.ppm");
    let trusted_shot = format!("screendump {}", trusted.display());
    let review = format!("screendump {} -f png", dir.join("consent.png").display());
    let restored = format!("screendump {} -f png", dir.join("restored.png").display());
    let app_paths =
        ["app", "changed", "resumed", "empty", "replacement"].map(|n| dir.join(format!("{n}.ppm")));
    let app_shots = app_paths
        .each_ref()
        .map(|p| format!("screendump {}", p.display()));
    let drag_paths = ["drag", "enlarge", "shrink", "cancel"].map(|n| dir.join(format!("{n}.ppm")));
    let drag_shots = drag_paths
        .each_ref()
        .map(|p| format!("screendump {}", p.display()));
    let resized_png = format!("screendump {} -f png", dir.join("resized.png").display());
    let delegate_paths = app_paths
        .each_ref()
        .map(|p| p.with_extension("delegate.ppm"));
    let delegate_moves = drag_paths
        .each_ref()
        .map(|p| p.with_extension("delegate.ppm"));
    let delegate_shots = delegate_paths
        .each_ref()
        .map(|p| format!("screendump {}", p.display()));
    let delegate_drags = delegate_moves
        .each_ref()
        .map(|p| format!("screendump {}", p.display()));
    let policy_paths = ["parked", "snapped", "fullscreen", "restored-window"]
        .map(|s| dir.join(format!("{s}.ppm")));
    let menu = format!(
        "screendump {} -f png",
        dir.join("window-menu.png").display()
    );
    let dutch = format!(
        "screendump {} -f png",
        dir.join("gallery-buttons-nl.png").display()
    );
    let rtl = format!(
        "screendump {} -f png",
        dir.join("gallery-rtl.png").display()
    );
    let controls_2x = format!(
        "screendump {} -f png",
        dir.join("controls-2x.png").display()
    );
    let controls = format!("screendump {} -f png", dir.join("controls.png").display());
    let gallery_paths =
        ["gallery", "gallery-nl", "gallery-2x"].map(|s| dir.join(format!("{s}.ppm")));
    let gallery_shots = gallery_paths
        .each_ref()
        .map(|p| format!("screendump {}", p.display()));
    let gallery_png = gallery_paths
        .each_ref()
        .map(|p| format!("screendump {} -f png", p.with_extension("png").display()));
    let extension_paths = ["perch", "perch-right", "tile"].map(|s| dir.join(format!("{s}.ppm")));
    let sheet_paths = sheet::paths(&dir);
    let dimensions = if large {
        MEASURE_RESOLUTION
    } else {
        (1280, 800)
    };
    let policy_shots = policy_paths
        .each_ref()
        .map(|p| format!("screendump {}", p.display()));
    let layer_paths = ["blend", "tint", "raise", "expose"].map(|s| dir.join(format!("{s}.ppm")));
    let layer_shots = layer_paths
        .each_ref()
        .map(|p| format!("screendump {}", p.display()));
    let unmapped = dir.join("unmapped.ppm");
    let slow = dir.join("slow.ppm");
    let unmapped_shot = format!("screendump {}", unmapped.display());
    let slow_shot = format!("screendump {}", slow.display());
    let app_png = format!("screendump {} -f png", dir.join("app.png").display());
    let changed_png = format!("screendump {} -f png", dir.join("changed.png").display());
    let samples = ["moved", "pressed", "returned", "reopened", "released"];
    let paths = samples.map(|n| dir.join(format!("{n}.ppm")));
    let shots = paths
        .each_ref()
        .map(|p| format!("screendump {}", p.display()));
    let pressed = format!("screendump {} -f png", dir.join("pressed.png").display());
    if control {
        steps.extend([
            Forbid {
                tag: "windowd",
                text: "desk ready",
            },
            Monitor("sendkey ctrl-alt-f6"),
            Monitor("sendkey meta_l-f6"),
        ]);
    } else {
        // Refuse to accept a stale capture if HMP cannot write a new one.
        for path in [&ppm, &recovery]
            .into_iter()
            .chain(&paths)
            .chain(&app_paths)
            .chain(&drag_paths)
            .chain(&delegate_paths)
            .chain(&delegate_moves)
            .chain(&layer_paths)
            .chain(&sheet_paths)
            .chain([&unmapped, &slow])
        {
            if path.exists() {
                fs::remove_file(path).map_err(|e| e.to_string())?;
            }
        }
        steps.push(Await {
            tag: "dispd",
            text: "desktop registration rolled back",
        });
        steps.push(Await {
            tag: "windowd",
            text: "private seat checks passed",
        });
        // The standard profiles must actually negotiate the two-image
        // attachment. A silent compatibility fallback is a regression here.
        steps.push(Await {
            tag: "windowd",
            text: "pages slots=2",
        });
    }
    steps.extend([
        Type("shelltest\n"),
        Secret(qemu::Protected("sumi-test-password\n")),
        Expect {
            tag: "logind",
            text: "shelltest logged in on 1",
        },
        Await {
            tag: "dispd",
            text: "screen 1 user shelltest",
        },
        Pause(400),
        Monitor(&login),
    ]);
    if let Some(case) = crate::gpu::stress_case() {
        return graphics::stress(place, image, &steps, large, timeout, case);
    }
    if !control {
        steps.extend([
            Monitor("sendkey ctrl-alt-f6"),
            Expect {
                tag: "windowd",
                text: "desk presented",
            },
            Monitor(&capture),
            Monitor(&png),
            Pause(500),
            Monitor("sendkey f7"),
            Expect {
                tag: "windowd",
                text: "completed frames=1 intervening wakes=",
            },
            Monitor("sendkey f9"),
            Expect {
                tag: "windowd",
                text: "bench complete",
            },
            Pause(200),
            Monitor("sendkey f8"),
            Expect {
                tag: "windowd",
                text: "bench complete",
            },
            Pause(200),
            Await {
                tag: "dispd",
                text: if crate::gpu::enabled() {
                    "slot=0 read=0 wrote=0"
                } else {
                    "seat copy read=1848 wrote=1848"
                },
            },
            Monitor("mouse_move 80 36"),
            Expect {
                tag: "windowd",
                text: if crate::gpu::enabled() {
                    "mouse receipt to ready"
                } else {
                    "mouse receipt to copy"
                },
            },
            Expect {
                tag: "windowd",
                text: "mouse receipt to backend",
            },
            Monitor(&shots[0]),
            Monitor("sendkey f6"),
            Monitor("mouse_button 1"),
            Monitor(&shots[1]),
            Monitor(&pressed),
        ]);
    }
    steps.extend([
        Monitor("sendkey ctrl-alt-f12"),
        Expect {
            tag: "dispd",
            text: "front 12 matches its buffer",
        },
        Monitor(&log),
    ]);
    if !control {
        steps.extend([
            Monitor("sendkey meta_l-f6"),
            Expect {
                tag: "windowd",
                text: "desk presented",
            },
            Monitor(&shots[2]),
        ]);
    }
    steps.extend([
        Monitor("sendkey ctrl-alt-f1"),
        Expect {
            tag: "dispd",
            text: "front 1 matches its buffer",
        },
        Monitor(&restored),
    ]);
    if crate::gpu::enabled() {
        steps.extend([
            Seen {
                tag: "gpu",
                text: "presented 1 bytes",
            },
            Type("devctl restart gpu\n"),
            Expect {
                tag: "dispd",
                text: "prompt on 1",
            },
            Secret(qemu::Protected("sumi-test-password\n")),
            Expect {
                tag: "privd",
                text: "devices.restart gpu for shelltest: granted (password)",
            },
            Await {
                tag: "dispd",
                text: "using boot display",
            },
            Await {
                tag: "dispd",
                text: "GPU reopened, restoring scanout",
            },
            Expect {
                tag: "gpu",
                text: "presented 1 bytes",
            },
            Expect {
                tag: "dispd",
                text: "GPU recovery verified",
            },
        ]);
    }
    if !control {
        steps.extend([
            // The mouse is still physically down across both switches and
            // the actual driver restart. It must not latch on first motion.
            Type("devctl restart i8042\n"),
            Expect {
                tag: "dispd",
                text: "prompt on 1",
            },
            Secret(qemu::Protected("sumi-test-password\n")),
            Expect {
                tag: "privd",
                text: "devices.restart i8042 for shelltest: granted (password)",
            },
            Await {
                tag: "dispd",
                text: "keyboard open again",
            },
        ]);
        // On virt these are two PCI functions with independent IRQs and
        // driver processes. Exercise death and rebind for both devices.
        if image.guest == guest::Guest::Arm {
            steps.extend([
                Type("devctl restart mouse\n"),
                Expect {
                    tag: "dispd",
                    text: "prompt on 1",
                },
                Secret(qemu::Protected("sumi-test-password\n")),
                Expect {
                    tag: "privd",
                    text: "devices.restart mouse for shelltest: granted (password)",
                },
            ]);
        }
        steps.extend([
            Await {
                tag: "dispd",
                text: "mouse open again",
            },
            Monitor("sendkey ctrl-alt-f6"),
            Expect {
                tag: "windowd",
                text: "desk presented",
            },
            Monitor("mouse_move -10 8"),
            Monitor(&shots[3]),
            Monitor("mouse_button 0"),
            Monitor("sendkey spc"),
            Monitor(&shots[4]),
            Await {
                tag: "windowtest",
                text: "controller ready",
            },
            Await {
                tag: "appd",
                text: "application without its icon refused",
            },
            Await {
                tag: "appd",
                text: "bundle replacement and both entry points passed",
            },
        ]);
        for (start, ready, images, drags, hidden) in [
            (
                "sendkey f5",
                "loop ready generation=",
                &app_shots,
                &drag_shots,
                ["hidden worker complete loop 1", "hidden worker complete loop 2"],
            ),
            (
                "sendkey d",
                "delegate ready generation=",
                &delegate_shots,
                &delegate_drags,
                ["hidden worker complete delegate 1", "hidden worker complete delegate 2"],
            ),
        ] {
            steps.extend([
                Monitor(start),
                Expect {
                    tag: "windowtest",
                    text: "unauthorised first Hello refused",
                },
                Expect {
                    tag: "windowtest",
                    text: ready,
                },
                Expect {
                    tag: "windowd",
                    text: "client frame 1 pid",
                },
                Monitor(&images[0]),
                Monitor(&app_png),
                Monitor("sendkey a 300"),
                Expect {
                    tag: "windowd",
                    text: "client frame 2 pid",
                },
                Pause(500),
                Monitor(&images[1]),
                Monitor(&changed_png),
                Monitor("sendkey ctrl-alt-f12"),
                Expect {
                    tag: "dispd",
                    text: "front 12 matches its buffer",
                },
                Await {
                    tag: "windowtest",
                    text: hidden[0],
                },
                Monitor("sendkey meta_l-f6"),
                Expect {
                    tag: "windowd",
                    text: "client frame 3 pid",
                },
                Monitor(&images[2]),
                Monitor("mouse_button 1"),
                Expect {
                    tag: "windowd",
                    text: "at 340,92 buttons=1",
                },
                Monitor("mouse_move 80 36"),
                Expect {
                    tag: "windowd",
                    text: "shown 176,116 488x332 at 420,128 buttons=1",
                },
                Monitor("mouse_button 0"),
                Expect {
                    tag: "windowd",
                    text: "at 420,128 buttons=0",
                },
                Monitor(&drags[0]),
                Monitor("mouse_move 118 104"),
                Monitor("mouse_move 118 104"),
                Monitor("mouse_move 6 110"),
                Expect {
                    tag: "windowd",
                    text: "at 662,446 buttons=0",
                },
                Monitor("mouse_button 1"),
                Monitor("mouse_move 64 48"),
                Within(5),
                Expect {
                    tag: "windowd",
                    text: "size=544x348 serial=",
                },
                Monitor("mouse_button 0"),
                Expect {
                    tag: "windowd",
                    text: "at 726,494 buttons=0",
                },
                Monitor(&drags[1]),
                Monitor("mouse_button 1"),
                Monitor("mouse_move -96 -72"),
                Within(5),
                Expect {
                    tag: "windowd",
                    text: "size=448x276 serial=",
                },
                Monitor("mouse_button 0"),
                Expect {
                    tag: "windowd",
                    text: "at 630,422 buttons=0",
                },
                Monitor(&drags[2]),
                Monitor(&resized_png),
                Monitor("mouse_move -110 -96"),
                Monitor("mouse_move -110 -96"),
                Monitor("mouse_move -6 -102"),
                Expect {
                    tag: "windowd",
                    text: "at 404,128 buttons=0",
                },
                Monitor("mouse_button 1"),
                Expect {
                    tag: "windowd",
                    text: "at 404,128 buttons=1",
                },
                Monitor("sendkey ctrl-alt-f1"),
                Expect {
                    tag: "dispd",
                    text: "front 1 matches its buffer",
                },
                Monitor("mouse_button 0"),
                Monitor("sendkey ctrl-alt-f12"),
                Expect {
                    tag: "dispd",
                    text: "front 12 matches its buffer",
                },
                Await {
                    tag: "windowtest",
                    text: hidden[1],
                },
                Monitor("sendkey meta_l-f6"),
                Expect {
                    tag: "windowd",
                    text: "size=448x276 serial=",
                },
                Monitor("mouse_move 106 2"),
                Monitor("mouse_move 106 2"),
                Expect {
                    tag: "windowd",
                    text: "shown 176,116 456x308 at 616,132 buttons=0",
                },
                Monitor(&drags[3]),
                Monitor("mouse_button 1"),
                Expect {
                    tag: "windowd",
                    text: "at 616,132 buttons=1",
                },
                Monitor("mouse_button 0"),
                Expect {
                    tag: "windowtest",
                    text: "close allowed last-window quit",
                },
                Expect {
                    tag: "windowtest",
                    text: "success=true frames=0",
                },
                Pause(200),
                Monitor(&images[3]),
            ]);
        }
        steps.extend([
            Monitor("sendkey s"),
            Expect {
                tag: "windowtest",
                text: "hold first",
            },
            Monitor("mouse_move -20 -10"),
            Monitor(&unmapped_shot),
            Within(8),
            Expect {
                tag: "windowd",
                text: "client frame 1 pid",
            },
            Monitor("mouse_button 1"),
            Monitor("mouse_move 80 36"),
            Monitor("mouse_button 0"),
            Expect {
                tag: "windowd",
                text: "shown 176,116 488x332 at 420,128 buttons=0",
            },
            Monitor("mouse_move 118 104"),
            Monitor("mouse_move 118 104"),
            Monitor("mouse_move 6 110"),
            Expect {
                tag: "windowd",
                text: "at 662,446 buttons=0",
            },
            Monitor("mouse_button 1"),
            Monitor("mouse_move 64 48"),
            Expect {
                tag: "windowtest",
                text: "hold resize",
            },
            Monitor("mouse_move -96 -72"),
            Monitor("mouse_button 0"),
            Monitor("sendkey f7"),
            Expect {
                tag: "windowd",
                text: "client pressure reset owed",
            },
            Within(6),
            Expect {
                tag: "windowtest",
                text: "obsolete frame refused",
            },
            Expect {
                tag: "windowd",
                text: "size=448x276 serial=",
            },
            Await {
                tag: "windowd",
                text: "client pressure reset sent",
            },
            Await {
                tag: "windowtest",
                text: "pressure epoch observed",
            },
            Monitor(&slow_shot),
            // The full channel can have lost a key, so the next one counts after a pause (D7e).
            Pause(login::REST),
            Monitor("sendkey a"),
            Expect {
                tag: "windowd",
                text: "client frame 3 pid",
            },
            Monitor("sendkey f4"),
            Expect {
                tag: "windowtest",
                text: "success=true frames=0",
            },
            Pause(250),
            Monitor("sendkey f5"),
            Expect {
                tag: "windowd",
                text: "client frame 1 pid",
            },
            Monitor(&app_shots[4]),
        ]);
        if !large {
            frame_samples(&mut steps);
        }
        steps.extend([
            Monitor("sendkey f4"),
            Expect {
                tag: "windowtest",
                text: "success=true frames=0",
            },
            Pause(300),
            Monitor("sendkey f1"),
            Expect {
                tag: "windowtest",
                text: "pre-registration exit cleared",
            },
            Monitor("sendkey f2"),
            Expect {
                tag: "windowtest",
                text: "death revoked both held endpoints",
            },
            Monitor("sendkey f3"),
            Expect {
                tag: "windowtest",
                text: "transferred helper refused with owner alive",
            },
            Expect {
                tag: "windowtest",
                text: "success=true frames=0",
            },
        ]);
        layers::steps(&mut steps, &layer_shots);
        policy::steps(&mut steps, &policy_shots, large, &menu);
        extensions::steps(&mut steps, &extension_paths, dimensions);
        steps.extend([
            Monitor("sendkey b"),
            Expect {
                tag: "appd",
                text: "gallery panel ready",
            },
        ]);
        sheet::steps(&mut steps, &sheet_paths, large);
        gallery::steps(
            &mut steps,
            &gallery_shots,
            &gallery_png,
            &controls,
            &controls_2x,
            &dutch,
            &rtl,
        );
        steps.extend([
            Await {
                tag: "appd",
                text: "bundle replacement and both entry points passed",
            },
            Monitor("sendkey b"),
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Monitor(&review),
            Monitor(&trusted_shot),
            // These normally launch a client and toggle a desktop shortcut.
            // Neither must reach the compositor during exclusive consent.
            Monitor("sendkey f5"),
            Monitor("sendkey meta_l-2"),
            Monitor("sendkey d"),
            // appd can answer before the protected view is replaced.
            // Wait for both signals before sending ordinary input.
            Expect {
                tag: "windowd",
                text: "desk presented",
            },
            Await {
                tag: "appd",
                text: "protected review Deny",
            },
            Pause(200),
            Monitor("sendkey b"),
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Monitor("mouse_move 65 38"),
            Monitor("mouse_button 1"),
            Monitor("mouse_button 0"),
            Expect {
                tag: "windowd",
                text: "desk presented",
            },
            Await {
                tag: "appd",
                text: "protected review Once",
            },
            Pause(200),
            Monitor("sendkey b"),
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Monitor("sendkey ctrl-alt-f1"),
            Await {
                tag: "appd",
                text: "protected review Cancel",
            },
            Monitor("sendkey ctrl-alt-f6"),
            Expect {
                tag: "windowd",
                text: "desk presented",
            },
            Pause(200),
            Monitor("sendkey b"),
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Monitor("sendkey r"),
            Expect {
                tag: "appd",
                text: "approved overlay twice across session restart",
            },
            Expect {
                tag: "windowd",
                text: "size=320x200 serial=1",
            },
            Pause(200),
            // Map asks appd to open Notes from an unmodified Enter press.
            Monitor("sendkey ret"),
            // Notes handles New without presenting a frame. Map validates
            // the reply and rejects replay before processing the next key.
            Pause(500),
            Monitor("sendkey j"),
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Monitor("sendkey o"),
            Expect {
                tag: "appd",
                text: "application open handled and replay denied",
            },
            Expect {
                tag: "appd",
                text: "optional geometry accepted and gesture replay refused",
            },
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Pause(150),
            Monitor("sendkey esc"),
            Expect {
                tag: "appd",
                text: "picker cancellation passed",
            },
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Pause(150),
            Monitor("sendkey 2"),
            // Approve two more files separately before starting the client.
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Pause(150),
            Monitor("sendkey 2"),
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Pause(150),
            Monitor("sendkey 2"),
            Expect {
                tag: "appd",
                text: "first two documents handled by one instance",
            },
            Expect {
                tag: "appd",
                text: "third document and reopen handled by same instance",
            },
            Expect {
                tag: "appd",
                text: "selected object survived name replacement",
            },
            Expect {
                tag: "appd",
                text: "selected file delivered without its parent",
            },
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Pause(150),
            Monitor("sendkey s"),
            Expect {
                tag: "appd",
                text: "incomplete save unpublished",
            },
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Pause(150),
            Monitor("sendkey s"),
            Expect {
                tag: "appd",
                text: "new document published",
            },
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Pause(150),
            Monitor("sendkey esc"),
            Expect {
                tag: "appd",
                text: "replacement cancelled",
            },
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Pause(150),
            Monitor("sendkey r"),
            Expect {
                tag: "appd",
                text: "replacement conflict preserved other writer",
            },
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Pause(150),
            Monitor("sendkey r"),
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Pause(150),
            Monitor("sendkey n"),
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Pause(150),
            Monitor("sendkey 1"),
            Expect {
                tag: "appd",
                text: "second page selected without sibling access",
            },
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Pause(150),
            Monitor("sendkey r"),
            Expect {
                tag: "appd",
                text: "abandoned transfer and 96 KiB replacement passed",
            },
            Expect {
                tag: "appd",
                text: "confirmed replacement passed",
            },
            Expect {
                tag: "appd",
                text: "editor ready",
            },
            Monitor("sendkey tab"),
            Expect {
                tag: "appd",
                text: "editor tab focused Open",
            },
            Monitor("sendkey shift-tab"),
            Expect {
                tag: "appd",
                text: "editor field focused",
            },
            Monitor("sendkey meta_l-o"),
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Pause(150),
            Monitor("sendkey 1"),
            Expect {
                tag: "appd",
                text: "editor published 4 bytes",
            },
            Monitor("sendkey meta_l-a"),
            Pause(180),
            Monitor("sendkey meta_l-c"),
            Expect {
                tag: "appd",
                text: "editor offered text lazily",
            },
            Pause(150),
            Monitor("sendkey right"),
            Pause(180),
            Monitor("sendkey meta_l-v"),
            Expect {
                tag: "appd",
                text: "editor pasted and refused replay",
            },
            Expect {
                tag: "appd",
                text: "editor published 8 bytes",
            },
            Monitor("sendkey meta_l-a"),
            Pause(150),
            Monitor("sendkey i"),
            Pause(150),
            Monitor("sendkey n"),
            Pause(150),
            Monitor("sendkey k"),
            Expect {
                tag: "appd",
                text: "editor published 3 bytes",
            },
            Monitor(&editor),
            Monitor("sendkey meta_l-s"),
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Pause(150),
            Monitor("sendkey s"),
            Expect {
                tag: "appd",
                text: "keyboard save verified on Kura",
            },
            Pause(300),
            Monitor("sendkey dot"),
            Expect {
                tag: "appd",
                text: "scoped reader invoked Save without input access",
            },
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Pause(150),
            Monitor("sendkey r"),
            Expect {
                tag: "appd",
                text: "semantic save verified on Kura",
            },
            Pause(200),
            Monitor("sendkey f4"),
            Expect {
                tag: "appd",
                text: "editor and reader jobs drained",
            },
            Expect {
                tag: "appd",
                text: "two watch clients mapped without shell",
            },
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Pause(150),
            Monitor("sendkey d"),
            Expect {
                tag: "appd",
                text: "capture denied",
            },
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Pause(150),
            Monitor("sendkey o"),
            Expect {
                tag: "appd",
                text: "isolated capture verified",
            },
            Pause(250),
            Monitor(&watch_ppm),
            Monitor(&watch_png),
            Monitor("sendkey ctrl-alt-esc"),
            Expect {
                tag: "appd",
                text: "capture stopped and stale tile refused",
            },
            Expect {
                tag: "dispd",
                text: "protected review shown",
            },
            Pause(250),
            Monitor("sendkey o"),
            Expect {
                tag: "appd",
                text: "synthetic command delivered without gesture",
            },
            Expect {
                tag: "appd",
                text: "broker loss stopped automation",
            },
            Expect {
                tag: "appd",
                text: "component queues and three lease lifetimes verified",
            },
            Expect {
                tag: "appd",
                text: "bar ready on empty desktop",
            },
            Monitor("sendkey f5"),
            Expect {
                tag: "appd",
                text: "bar replaced with application intact",
            },
            Expect {
                tag: "appd",
                text: "switcher registered",
            },
        ]);
        check_console_return(&mut steps);
        steps.extend([
            // The lone app redraws once on return. A further frame must
            // follow keyboard input to the restored focus.
            Expect {
                tag: "windowtest",
                text: "presented 2",
            },
            Monitor(&bar_png),
            Monitor(&bar_ppm),
            Monitor("sendkey a"),
            Expect {
                tag: "windowtest",
                text: "presented 3",
            },
            // Follow one client's configure serials. Its frame consumes
            // 8×32 pixels and the mapped panel reserves 30 more rows.
            Monitor("sendkey meta_l-left"),
            Expect {
                tag: "windowd",
                text: if large {
                    "size=952x1138 serial=2"
                } else {
                    "size=632x738 serial=2"
                },
            },
            Monitor("sendkey d"),
            Expect {
                tag: "appd",
                text: "two live window buttons",
            },
            Pause(160),
            Monitor("sendkey meta_l-tab 800"),
            Expect {
                tag: "appd",
                text: "switcher preview shown",
            },
            Expect {
                tag: "appd",
                text: "switcher replaced while cycling",
            },
            Expect {
                tag: "windowd",
                text: if large {
                    "size=952x1168 serial=3"
                } else {
                    "size=632x768 serial=3"
                },
            },
            Pause(920),
            Monitor("sendkey meta_l-tab 1250"),
            Expect {
                tag: "appd",
                text: "switcher repeated preview",
            },
            Monitor(&switcher_png),
            Expect {
                tag: "appd",
                text: "switcher activated preview on modifier release",
            },
            Expect {
                tag: "windowd",
                text: if large {
                    "size=952x1138 serial=4"
                } else {
                    "size=632x738 serial=4"
                },
            },
            // Panel FrameDone can race the resized client's commit.
            Await {
                tag: "appd",
                text: "bar rebound with active application",
            },
            Monitor("sendkey meta_l-down"),
            Expect {
                tag: "windowd",
                text: "size=480x300 serial=5",
            },
            Pause(150),
            Monitor("sendkey f4"),
            Expect {
                tag: "appd",
                text: "one live window button after switch",
            },
        ]);
        check_console_return(&mut steps);
        // Physical input, including a clamped move to the bottom-left.
        for _ in 0..12 {
            steps.push(Monitor("mouse_move -110 110"));
        }
        steps.extend([
            Pause(160),
            Monitor("mouse_move 115 -14"),
            Pause(120),
            Monitor("mouse_button 1"),
            Pause(100),
            Monitor("mouse_button 0"),
            Expect {
                tag: "appd",
                text: "bar switched to second desktop",
            },
            // This stand-alone panel has no launcher. login.rs exercises
            // the start menu with a live broker and an ordinary user.
            Monitor("mouse_move -24 0"),
            Pause(110),
            Monitor("mouse_button 1"),
            Pause(100),
            Monitor("mouse_button 0"),
            Expect {
                tag: "appd",
                text: "bar restored first desktop",
            },
            Monitor("mouse_move 105 0"),
            Pause(110),
            Monitor("mouse_button 1"),
            Pause(100),
            Monitor("mouse_button 0"),
            Expect {
                tag: "appd",
                text: "bar minimized active window",
            },
            Monitor("mouse_button 1"),
            Pause(100),
            Monitor("mouse_button 0"),
            Expect {
                tag: "appd",
                text: "bar reactivated window",
            },
            Monitor("mouse_button 2"),
            Pause(100),
            Monitor("mouse_button 0"),
            Expect {
                tag: "windowd",
                text: "size=268x164 serial=1",
            },
            Pause(160),
            Monitor("sendkey up"),
            Pause(150),
            Monitor(&context_png),
            Monitor("sendkey ret"),
            Expect {
                tag: "appd",
                text: "bar jobs retired",
            },
            Expect {
                tag: "appd",
                text: "launcher bound",
            },
            Monitor("sendkey meta_l-spc"),
            Expect {
                tag: "appd",
                text: "programs visible",
            },
            Monitor(&programs_png),
            Monitor("sendkey n"),
            Monitor("sendkey o"),
            Monitor("sendkey t"),
            Expect {
                tag: "appd",
                text: "programs filtered",
            },
            Monitor(&filtered_png),
            Monitor("sendkey ret"),
            Expect {
                tag: "appd",
                text: "launcher cold launch handled",
            },
            Monitor("sendkey meta_l-spc"),
            Expect {
                tag: "appd",
                text: "programs reopened",
            },
            Expect {
                tag: "appd",
                text: "replacement launcher bound",
            },
        ]);
        check_console_return(&mut steps);
        steps.extend([
            Monitor("sendkey meta_l-spc"),
            Expect {
                tag: "appd",
                text: "replacement programs visible",
            },
            Monitor("sendkey n"),
            Monitor("sendkey o"),
            Monitor("sendkey t"),
            Expect {
                tag: "appd",
                text: "programs filtered again",
            },
            Monitor("sendkey ret"),
            Expect {
                tag: "appd",
                text: "launcher Reopen handled",
            },
            Expect {
                tag: "appd",
                text: "tray owner running without a window",
            },
            Expect {
                tag: "appd",
                text: "real panel joined tray exercise",
            },
            Expect {
                tag: "appd",
                text: "tray host presented item",
            },
            Expect {
                tag: "appd",
                text: "replacement tray host rediscovered item",
            },
            Pause(160),
            Monitor(&icon_png),
        ]);
        for _ in 0..18 {
            steps.push(Monitor("mouse_move 110 110"));
        }
        steps.extend([
            Pause(140),
            // The one-item tray is anchored immediately left of the clock.
            Monitor("mouse_move -7 -14"),
            Monitor("mouse_move -110 0"),
            Monitor("mouse_move -110 0"),
            Expect {
                tag: "appd",
                text: "tray tooltip shown",
            },
            Monitor(&tray_png),
            Monitor("mouse_button 1"),
            Pause(100),
            Monitor("mouse_button 0"),
            Expect {
                tag: "appd",
                text: "tray owner reopened and replaced item",
            },
            Expect {
                tag: "appd",
                text: "notice replaced with completed progress",
            },
            Monitor(&notice_png),
            Monitor("mouse_button 4"),
            Pause(100),
            Monitor("mouse_button 0"),
            Expect {
                tag: "appd",
                text: "quiet mode hid completed notice",
            },
            Monitor(&quiet_png),
            Monitor("mouse_button 4"),
            Pause(100),
            Monitor("mouse_button 0"),
            Expect {
                tag: "appd",
                text: "leaving quiet mode restored completed notice",
            },
            Monitor("mouse_button 1"),
            Pause(100),
            Monitor("mouse_button 0"),
            Expect {
                tag: "appd",
                text: "notice invoked live action",
            },
            Monitor("mouse_button 2"),
            Pause(100),
            Monitor("mouse_button 0"),
            Expect {
                tag: "appd",
                text: "tray quit confirmation shown",
            },
            Monitor("mouse_button 1"),
            Pause(100),
            Monitor("mouse_button 0"),
            Expect {
                tag: "appd",
                text: "tray item withdrawn after owner exit",
            },
            Expect {
                tag: "appd",
                text: "live private action denied, background quit and stale target passed",
            },
            Expect {
                tag: "appd",
                text: "listed, described, sent, reset and quit through sumi-apps",
            },
            Expect {
                tag: "appd",
                text: "only the tell that Fude offered is permitted",
            },
            Expect {
                tag: "appd",
                text: "typed exports, cold action and quit passed",
            },
            Expect {
                tag: "appd",
                text: "logout cancelled and both windows reopened",
            },
            Expect {
                tag: "appd",
                text: "peer cancelled pending save and both drafts survived stale votes",
            },
            Expect {
                tag: "appd",
                text: "saved revision and committed both participants",
            },
            Expect {
                tag: "appd",
                text: "ending jobs drained to zero after force",
            },
            Expect {
                tag: "appd",
                text: "forced exit drained blocked participant",
            },
            Pause(200),
        ]);
        if large {
            // Console 1 is already authenticated. Keep the two largest legal
            // mappings and the compositor's retained copy alive across the
            // remaining starts. Require a live shell and a redraw on return.
            steps.extend([
                Pause(250),
                Monitor("sendkey p"),
                Expect {
                    tag: "windowtest",
                    text: "pressure checks passed",
                },
                Expect {
                    tag: "windowd",
                    text: "size=800x600 serial=",
                },
                Monitor("sendkey meta_l-shift-f"),
                Expect {
                    tag: "windowd",
                    text: "size=1920x1200 serial=2",
                },
            ]);
            for (switch, front, logged, console, user) in [
                (
                    "sendkey ctrl-alt-f2",
                    "front 2 matches",
                    "shelltest logged in on 2",
                    "console2",
                    "screen 2 user shelltest",
                ),
                (
                    "sendkey ctrl-alt-f3",
                    "front 3 matches",
                    "shelltest logged in on 3",
                    "console3",
                    "screen 3 user shelltest",
                ),
                (
                    "sendkey ctrl-alt-f4",
                    "front 4 matches",
                    "shelltest logged in on 4",
                    "console4",
                    "screen 4 user shelltest",
                ),
                (
                    "sendkey ctrl-alt-f5",
                    "front 5 matches",
                    "shelltest logged in on 5",
                    "console5",
                    "screen 5 user shelltest",
                ),
            ] {
                steps.extend([
                    Monitor(switch),
                    Expect {
                        tag: "dispd",
                        text: front,
                    },
                    Type("shelltest\n"),
                    Expect {
                        tag: console,
                        text: "echo off",
                    },
                    Secret(qemu::Protected("sumi-test-password\n")),
                    Within(10),
                    Expect {
                        tag: "logind",
                        text: logged,
                    },
                    Await {
                        tag: "dispd",
                        text: user,
                    },
                ]);
            }
            steps.extend([
                Monitor("sendkey ctrl-alt-f6"),
                Expect {
                    tag: "windowd",
                    text: "client frame 3 pid",
                },
                Monitor("sendkey a"),
                Expect {
                    tag: "windowd",
                    text: "client frame 4 pid",
                },
                Monitor("sendkey f4"),
                Expect {
                    tag: "windowtest",
                    text: "success=true frames=0",
                },
            ]);
        }
        steps.extend([
            Monitor("sendkey f10"),
            Expect {
                tag: "windowd",
                text: "test detach",
            },
            Expect {
                tag: "dispd",
                text: "desktop retired",
            },
            // Recovery restores the last selected console. The pressure
            // case visited all five immediately before returning to F6.
            Expect {
                tag: "dispd",
                text: if large {
                    "front 5 matches its buffer"
                } else {
                    "front 1 matches its buffer"
                },
            },
            Expect {
                tag: "windowd",
                text: "desk ready",
            },
            Monitor("sendkey ctrl-alt-f6"),
            Expect {
                tag: "windowd",
                text: "desk presented",
            },
            Monitor(&recapture),
            Monitor("sendkey ctrl-alt-f1"),
            Expect {
                tag: "dispd",
                text: "front 1 matches its buffer",
            },
        ]);
    }
    let outcome = qemu::run_until(
        cmd,
        &guest_steps(image.guest, &steps),
        &fail_on(&[
            ("dispd", "does not match"),
            ("windowd", "desktop stopped"),
            ("init", "cannot start windowd"),
            ("init", "windowtest crashed"),
            ("windowtest", "controller stopped"),
            ("appd", "bundle check failed"),
        ]),
        false,
        Duration::from_secs(timeout),
        Some(&monitor),
        &place.console,
    );
    let evidence = evidence::write(&dir, &place.console)?;
    outcome?;
    if !control {
        evidence::verify(&evidence)?;
        // A fresh QEMU process must recover the policy from the original
        // disk. Do not assemble or reseed the image between these boots.
        let mut reboot = qemu::headless_command(place.root, &place.files, qemu::CORES);
        reboot
            .arg("-monitor")
            .arg(format!("unix:{},server,nowait", monitor.display()));
        qemu::run_until(
            reboot,
            &[
                Forbid {
                    tag: "dispd",
                    text: "protected review shown",
                },
                Await {
                    tag: "appd",
                    text: "checkpoint revalidated after reboot",
                },
                Await {
                    tag: "appd",
                    text: "Kura policy recovered for verified overlay",
                },
                Await {
                    tag: "windowtest",
                    text: "controller ready",
                },
                Await {
                    tag: "dispd",
                    text: "keyboard open",
                },
                Monitor("sendkey ctrl-alt-f6"),
                Expect {
                    tag: "windowd",
                    text: "desk presented",
                },
                Pause(200),
                Monitor("sendkey b"),
                Expect {
                    tag: "appd",
                    text: "installed Snow subscribed to geometry",
                },
                Monitor("sendkey f5"),
                Expect {
                    tag: "appd",
                    text: "private bookmark rejected replacement after reboot",
                },
                Expect {
                    tag: "appd",
                    text: "running overlay lost only the reset permission",
                },
            ],
            &fail_on(&[("appd", "bundle check failed")]),
            false,
            Duration::from_secs(timeout.min(30)),
            Some(&monitor),
            &place.console,
        )?;
        check_trusted_row(
            &fs::read(watch_path).map_err(|e| e.to_string())?,
            dimensions,
        )?;
        check_bar(&fs::read(bar_path).map_err(|e| e.to_string())?, dimensions)?;
        let consent = fs::read(trusted).map_err(|e| e.to_string())?;
        check_trusted_row(&consent, dimensions)?;
        check_sheet(&consent, dimensions)?;
        layers::check(&layer_paths, dimensions)?;
        policy::check(&policy_paths, dimensions)?;
        extensions::check(&extension_paths, dimensions)?;
        sheet::check(&sheet_paths, dimensions)?;
        gallery::check(&gallery_paths, dimensions)?;
        for path in &gallery_paths {
            check_bar(&fs::read(path).map_err(|e| e.to_string())?, dimensions)?;
        }
        check_desk(
            &fs::read(unmapped).map_err(|e| e.to_string())?,
            dimensions,
            Some((596, 122, false, 0)),
        )?;
        check_application(
            &fs::read(slow).map_err(|e| e.to_string())?,
            dimensions,
            false,
            (176, 116, 448, 276, 630, 422),
        )?;
        for (app_paths, drag_paths) in [
            (&app_paths, &drag_paths),
            (&delegate_paths, &delegate_moves),
        ] {
            for (index, path) in app_paths.iter().enumerate() {
                if index == 4 && path == &delegate_paths[4] {
                    continue;
                }
                let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
                if index == 3 {
                    check_desk(&bytes, dimensions, Some((616, 132, false, 0)))?;
                } else {
                    check_application(
                        &bytes,
                        dimensions,
                        index == 1 || index == 2,
                        (96, 80, 480, 300, 340, 92),
                    )
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                }
            }
            for (path, geometry) in drag_paths.iter().zip([
                (176, 116, 480, 300, 420, 128),
                (176, 116, 544, 348, 726, 494),
                (176, 116, 448, 276, 630, 422),
                (176, 116, 448, 276, 616, 132),
            ]) {
                check_application(
                    &fs::read(path).map_err(|e| e.to_string())?,
                    dimensions,
                    true,
                    geometry,
                )
                .map_err(|e| format!("{}: {e}", path.display()))?;
            }
        }
        let center = (0, 0, false, 0);
        let mut captures = vec![(ppm, center), (recovery, center)];
        captures.extend(paths.into_iter().zip([
            (80, 36, false, 0),
            (80, 36, true, 1),
            (80, 36, false, 1),
            (70, 44, false, 1),
            (70, 44, false, 2),
        ]));
        for (path, scene) in captures {
            let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            check_desk(
                &bytes,
                if large {
                    MEASURE_RESOLUTION
                } else {
                    (1280, 800)
                },
                Some((
                    dimensions.0 as usize / 2 + scene.0,
                    dimensions.1 as usize / 2 + scene.1,
                    scene.2,
                    scene.3,
                )),
            )
            .map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    Ok(())
}

// Compare the real client's entire content and the surrounding desk. The
// cursor begins over the title. All four content corners belong to the client.
fn check_application(
    bytes: &[u8],
    expected: image::Resolution,
    changed: bool,
    (left, top, w, h, cx, cy): (usize, usize, usize, usize, usize, usize),
) -> Result<(), String> {
    let (width, height, rgb) = qemu::ppm(bytes)?;
    if (width, height) != (expected.0 as usize, expected.1 as usize)
        || width < left + w + 8
        || height < top + h + 32
    {
        return Err("invalid app capture".into());
    }
    let plane = crate::gpu::cursor_plane();
    for (i, p) in rgb
        .as_chunks::<3>()
        .0
        .iter()
        .take(width * height)
        .enumerate()
    {
        let (x, y) = (i % width, i / width);
        let (a, b) = (x.wrapping_sub(left), y.wrapping_sub(top));
        let (u, v) = (a.wrapping_sub(4), b.wrapping_sub(28));
        let want = if !plane && (x, y) == (cx, cy) {
            [216, 215, 210]
        } else if !plane && x.wrapping_sub(cx) < 14 && y.wrapping_sub(cy) < 21 {
            continue;
        } else if a >= w + 8 || b >= h + 32 {
            [143, 142, 137]
        } else if a == 0 || b == 0 || a == w + 7 || b == h + 31 {
            [94, 94, 90]
        } else if (a, b) == (2, 2) {
            [201, 200, 195]
        } else if (a, b) == (34, 4) {
            [74, 74, 71]
        } else if u >= w || v >= h {
            continue;
        } else if u == 0 || v == 0 || u == w - 1 || v == h - 1 {
            [36, 37, 33]
        } else if (36..116).contains(&u) && (36..116).contains(&v) {
            if changed {
                [36, 59, 66]
            } else {
                [255, 239, 191]
            }
        } else if u < w * 3 / 5 {
            if v < h * 2 / 3 {
                [198, 92, 66]
            } else {
                [231, 190, 112]
            }
        } else if v < h / 3 {
            [233, 225, 203]
        } else {
            [60, 105, 108]
        };
        if *p != want {
            return Err(format!("app pixel {x},{y} {p:?}, expected {want:?}"));
        }
    }
    Ok(())
}

// Independently pin the design palette and geometry. Check the entire desk,
// including the final scanline normally occupied by the console row.
fn check_desk(
    bytes: &[u8],
    expected: image::Resolution,
    scene: Option<(usize, usize, bool, u8)>,
) -> Result<(), String> {
    check_desk_pixels(bytes, expected, scene, !crate::gpu::cursor_plane())
}

fn check_desk_pixels(
    bytes: &[u8],
    expected: image::Resolution,
    scene: Option<(usize, usize, bool, u8)>,
    software: bool,
) -> Result<(), String> {
    let (w, h, rgb) = qemu::ppm(bytes)?;
    if (w, h) != (expected.0 as usize, expected.1 as usize) || h <= 30 {
        return Err(format!("unexpected screen {w}x{h}"));
    }
    let desk = rgb;
    // Independent golden masks, one pair of paper / ink bitsets per row.
    const MASK: [[u16; 2]; 21] = [
        [1, 0],
        [3, 0],
        [5, 2],
        [9, 6],
        [17, 14],
        [33, 30],
        [65, 62],
        [129, 126],
        [257, 254],
        [513, 510],
        [1025, 1022],
        [2049, 2046],
        [4097, 4094],
        [16129, 254],
        [305, 206],
        [553, 454],
        [581, 386],
        [1091, 896],
        [1153, 768],
        [896, 0],
        [256, 0],
    ];
    for (i, p) in desk.as_chunks::<3>().0.iter().enumerate() {
        let (x, y) = (i % w, i / w);
        let mut want = [0x8f, 0x8e, 0x89];
        if let Some((dx, dy, down, marker)) = scene {
            if (24..56).contains(&x) && (24..56).contains(&y) {
                want = match marker {
                    1 => [0x37, 0x5d, 0x28],
                    2 => [0x6b, 0x4f, 0x10],
                    _ => want,
                };
            }
            let col = x.wrapping_sub(dx);
            let line = y.wrapping_sub(dy);
            if software && col < 14 && line < MASK.len() {
                for (k, mask) in MASK[line].iter().enumerate() {
                    if mask & (1 << col) != 0 {
                        want = if (k == 0) ^ down {
                            [0xd8, 0xd7, 0xd2]
                        } else {
                            [0x26, 0x26, 0x24]
                        };
                    }
                }
            }
        }
        if *p != want {
            return Err(format!("pixel {x},{y} {p:?}, expected {want:?}"));
        }
    }
    Ok(())
}

/// The bar with the button of its first window pressed.
fn check_bar(bytes: &[u8], expected: image::Resolution) -> Result<(), String> {
    check_bar_with(bytes, expected, &[(187, 5, [189, 188, 183])])
}
/// The parts of the bar that never change, and these pixels in it.
fn check_bar_with(
    bytes: &[u8],
    expected: image::Resolution,
    more: &[(usize, usize, [u8; 3])],
) -> Result<(), String> {
    let (w, h, p) = qemu::ppm(bytes)?;
    if (w, h) != (expected.0 as usize, expected.1 as usize) || w < 640 || h < 30 {
        return Err("unexpected bar size".into());
    }
    let at = |x: usize, y: usize| &p[((h - 30 + y) * w + x) * 3..][..3];
    let fixed = [
        (0, 29, [201, 200, 195]),
        (26, 21, [184, 67, 46]),
        (81, 7, [38, 38, 36]),
    ];
    for &(x, y, want) in fixed.iter().chain(more) {
        if at(x, y) != want {
            return Err(format!(
                "bar pixel {x},{y} {:?} expected {want:?}",
                at(x, y)
            ));
        }
    }
    Ok(())
}

fn check_trusted_row(bytes: &[u8], expected: image::Resolution) -> Result<(), String> {
    let (w, h, rgb) = qemu::ppm(bytes)?;
    if (w, h) != (expected.0 as usize, expected.1 as usize) || h <= 30 {
        return Err("unexpected protected output".into());
    }
    let row = &rgb[w * (h - 30) * 3..];
    for (name, c) in [
        ("face", [0xc9, 0xc8, 0xc3]),
        ("seal", [0xb8, 0x43, 0x2e]),
        ("selection", [0xd3, 0xd2, 0xcd]),
    ] {
        if !row.as_chunks::<3>().0.contains(&c) {
            return Err(format!("missing {name} in trusted row"));
        }
    }
    Ok(())
}

/// Phase 9.11 K1 (V13-4): the consent sheet is on the screen, not only its rim and row:
/// somewhere above the row, a title bar (`TITLE_ACTIVE`, at least 300 px) centred on the
/// screen, with the seal at its left end (`dispd`'s `Page::window`: the bar starts 4 px into
/// the frame and the seal 7 px into the bar, 7 rows down).
fn check_sheet(bytes: &[u8], expected: image::Resolution) -> Result<(), String> {
    const BAR: [u8; 3] = [0x4a, 0x4a, 0x47];
    const SEAL: [u8; 3] = [0xb8, 0x43, 0x2e];
    let (w, h, rgb) = qemu::ppm(bytes)?;
    if (w, h) != (expected.0 as usize, expected.1 as usize) || h <= 30 {
        return Err("unexpected protected output".into());
    }
    let px = |x: usize, y: usize| -> [u8; 3] {
        let i = (y * w + x) * 3;
        [rgb[i], rgb[i + 1], rgb[i + 2]]
    };
    for y in 0..h - 30 - 8 {
        let mut x = 0;
        while x < w {
            if px(x, y) != BAR {
                x += 1;
                continue;
            }
            let start = x;
            while x < w && px(x, y) == BAR {
                x += 1;
            }
            let centre = (start + x) / 2;
            if x - start >= 300 && centre.abs_diff(w / 2) <= 6 && px(start + 9, y + 8) == SEAL {
                return Ok(());
            }
        }
    }
    Err("no consent sheet on the protected screen".into())
}

/// Phase 9.11 K1d (A7, D7j): `bytes` captures one of `dispd`'s dialogs on F6, raised while
/// the desktop showed windows. Behind it must be the desktop that raised it (the frozen copy
/// of its frame), not the bare desk: outside the rim, the trusted row's band at the bottom and
/// at the top (where `dialog_row = top` puts it, phase 9.11 K1e) and the middle of the screen,
/// where the dialog is drawn, at least one pixel in a hundred differs from the desk.
pub(crate) fn check_backdrop(bytes: &[u8], expected: image::Resolution) -> Result<(), String> {
    const DESK: [u8; 3] = [0x8f, 0x8e, 0x89];
    const RIM: usize = 4;
    const ROW: usize = 30;
    let (w, h, rgb) = qemu::ppm(bytes)?;
    if (w, h) != (expected.0 as usize, expected.1 as usize) || h <= ROW + 2 * RIM || w <= 2 * RIM {
        return Err("unexpected dialog capture".into());
    }
    let (mut seen, mut other) = (0usize, 0usize);
    for y in ROW..h - ROW {
        for x in RIM..w - RIM {
            if (w / 4..3 * w / 4).contains(&x) && (h / 4..3 * h / 4).contains(&y) {
                continue;
            }
            seen += 1;
            let i = (y * w + x) * 3;
            other += usize::from(rgb[i..i + 3] != DESK);
        }
    }
    if other * 100 < seen {
        return Err(format!(
            "bare desk behind the dialog: {other} of {seen} pixels differ from the desk, \
             so the desktop that raised it is not shown"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A desk with the rim and row, and the same with a centred sheet's title bar and seal.
    #[test]
    fn the_consent_sheet_must_be_on_screen() {
        let (w, h) = (640usize, 400usize);
        let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
        let start = ppm.len();
        ppm.extend([0x8f, 0x8e, 0x89].repeat(w * h));
        let set = |ppm: &mut Vec<u8>, x: usize, y: usize, c: [u8; 3]| {
            let i = start + (y * w + x) * 3;
            ppm[i..i + 3].copy_from_slice(&c);
        };
        for x in 0..w {
            set(&mut ppm, x, 0, [0xb8, 0x43, 0x2e]);
        }
        assert!(check_sheet(&ppm, (w as u32, h as u32)).is_err());
        // An off-centre bar (a window of the desktop's frame) is not the sheet.
        let (x0, y0, len) = (20, 100, 400);
        for x in x0..x0 + len {
            for y in y0 + 200..y0 + 222 {
                set(&mut ppm, x, y, [0x4a, 0x4a, 0x47]);
            }
        }
        assert!(check_sheet(&ppm, (w as u32, h as u32)).is_err());
        let x0 = (w - len) / 2;
        for x in x0..x0 + len {
            for y in y0..y0 + 22 {
                set(&mut ppm, x, y, [0x4a, 0x4a, 0x47]);
            }
        }
        assert!(check_sheet(&ppm, (w as u32, h as u32)).is_err(), "no seal");
        for x in x0 + 7..x0 + 16 {
            for y in y0 + 7..y0 + 16 {
                set(&mut ppm, x, y, [0xb8, 0x43, 0x2e]);
            }
        }
        assert!(check_sheet(&ppm, (w as u32, h as u32)).is_ok());
    }

    /// Phase 9.11 K1d: a dialog over the bare desk fails, also with a window hidden under the
    /// dialog in the middle; a window beside it (the desktop that raised it) passes.
    #[test]
    fn the_desktop_must_show_behind_a_dialog() {
        let (w, h) = (640usize, 400usize);
        let mut ppm = format!("P6\n{w} {h}\n255\n").into_bytes();
        let start = ppm.len();
        ppm.extend([0x8f, 0x8e, 0x89].repeat(w * h));
        let fill = |ppm: &mut Vec<u8>, xs: std::ops::Range<usize>, ys: std::ops::Range<usize>| {
            for y in ys {
                for x in xs.clone() {
                    let i = start + (y * w + x) * 3;
                    ppm[i..i + 3].copy_from_slice(&[0x33, 0x33, 0x33]);
                }
            }
        };
        // The rim, the row and the dialog only.
        fill(&mut ppm, 0..w, 0..4);
        fill(&mut ppm, 0..w, h - 30..h);
        fill(&mut ppm, 0..4, 0..h);
        fill(&mut ppm, w - 4..w, 0..h);
        fill(&mut ppm, 220..420, 140..260);
        let dims = (w as u32, h as u32);
        assert!(check_backdrop(&ppm, dims).is_err());
        // A window under the dialog only: still the bare desk around it.
        fill(&mut ppm, 170..470, 110..290);
        assert!(check_backdrop(&ppm, dims).is_err());
        // A terminal window at the top left, as in the scripted captures.
        fill(&mut ppm, 4..320, 4..200);
        assert!(check_backdrop(&ppm, dims).is_ok());
        assert!(check_backdrop(&ppm, (w as u32, h as u32 + 1)).is_err());
    }

    #[test]
    fn requires_the_last_scanline_and_reclaims_the_trusted_row_for_consent() {
        let mut ppm = b"P6\n4 32\n255\n".to_vec();
        let start = ppm.len();
        ppm.extend([0x8f, 0x8e, 0x89].repeat(4 * 32));
        assert!(check_desk(&ppm, (4, 32), None).is_ok());
        assert!(check_trusted_row(&ppm, (4, 32)).is_err());
        let last = ppm.len() - 1;
        ppm[last] ^= 1;
        assert!(check_desk(&ppm, (4, 32), None).is_err());
        ppm[last] ^= 1;
        ppm[start + 24..start + 33]
            .copy_from_slice(&[0xc9, 0xc8, 0xc3, 0xb8, 0x43, 0x2e, 0xd3, 0xd2, 0xcd]);
        assert!(check_trusted_row(&ppm, (4, 32)).is_ok());
        assert!(check_desk(&ppm, (4, 32), None).is_err());
        ppm[start + 23] ^= 1;
        assert!(check_desk(&ppm, (4, 32), None).is_err());
    }
}
