//! Disposable desktop boots. The interactive run uses the same disk seeding as CI.
use super::*;
use image::Ramdisk;
use qemu::Step::*;

pub(super) fn launch(
    root: &Path,
    headless: bool,
    large: bool,
    control: bool,
    timeout: Option<u64>,
) -> Result<ExitCode, String> {
    let disk = if control {
        Ramdisk::DesktopControl
    } else {
        Ramdisk::Desktop
    };
    let image = image::compile(root, false, disk)?;
    let name = if control {
        "desk-off"
    } else if large {
        "desk-hd"
    } else {
        "desk"
    };
    let files = boot_files(root, name, &image)?;
    let place = Place {
        root,
        files,
        console: Console::live(),
    };
    if headless {
        check(&place, &image, large, control, timeout.unwrap_or(120))?;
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
    let restored = format!("screendump {} -f png", dir.join("restored.png").display());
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
        for path in [&ppm, &recovery].into_iter().chain(&paths) {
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
        steps.push(Await {
            tag: "windowd",
            text: "desk ready",
        });
    }
    steps.extend([
        Type("shelltest\n"),
        Type("sumi-test-password\n"),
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
                text: "completed frames=1",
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
                text: "seat copy read=1848 wrote=1848",
            },
            Monitor("mouse_move 80 36"),
            Expect {
                tag: "windowd",
                text: "mouse receipt to copy",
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
    if !control {
        steps.extend([
            // The mouse is still physically down across both switches and
            // the actual driver restart. It must not latch on first motion.
            Type("devctl restart i8042\n"),
            Expect {
                tag: "dispd",
                text: "prompt on 1",
            },
            Type("sumi-test-password\n"),
            Expect {
                tag: "privd",
                text: "devices.restart i8042 for shelltest: granted (password)",
            },
            Await {
                tag: "dispd",
                text: "keyboard open again",
            },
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
            Monitor("sendkey f10"),
            Expect {
                tag: "windowd",
                text: "test detach",
            },
            Expect {
                tag: "dispd",
                text: "desktop retired",
            },
            Expect {
                tag: "dispd",
                text: "front 1 matches its buffer",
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
    qemu::run_until(
        cmd,
        &steps,
        &fail_on(&[
            ("dispd", "does not match"),
            ("windowd", "desktop stopped"),
            ("init", "cannot start windowd"),
        ]),
        false,
        Duration::from_secs(timeout),
        Some(&monitor),
        &place.console,
    )?;
    if !control {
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
                Some(scene),
            )
            .map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    Ok(())
}

// Independently pin the design palette and geometry. Check the entire desk,
// including the final scanline. The row needs both a face and the trusted seal.
fn check_desk(
    bytes: &[u8],
    expected: image::Resolution,
    scene: Option<(usize, usize, bool, u8)>,
) -> Result<(), String> {
    let (w, h, rgb) = qemu::ppm(bytes)?;
    if (w, h) != (expected.0 as usize, expected.1 as usize) || h <= 30 {
        return Err(format!("unexpected screen {w}x{h}"));
    }
    let (desk, row) = rgb.split_at(w * (h - 30) * 3);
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
            let col = x.wrapping_sub(w / 2 + dx);
            let line = y.wrapping_sub((h - 30) / 2 + dy);
            if col < 14 && line < MASK.len() {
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detects_missing_row_and_one_bad_desk_pixel() {
        let mut ppm = b"P6\n4 32\n255\n".to_vec();
        let start = ppm.len();
        ppm.extend([0x8f, 0x8e, 0x89].repeat(4 * 32));
        assert!(check_desk(&ppm, (4, 32), None).is_err());
        ppm[start + 24..start + 33]
            .copy_from_slice(&[0xc9, 0xc8, 0xc3, 0xb8, 0x43, 0x2e, 0xd3, 0xd2, 0xcd]);
        assert!(check_desk(&ppm, (4, 32), None).is_ok());
        ppm[start + 23] ^= 1;
        assert!(check_desk(&ppm, (4, 32), None).is_err());
    }
}
