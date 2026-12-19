//! Opt-in tests for the disposable, empty test seat. Keep the release
//! walkthrough and its application checks independent of this workload.
use super::*;
use sumi_proto::scanout::fault::Fault;
mod cursor;

pub(super) fn stress(
    place: &Place,
    image: &image::Image,
    prefix: &[qemu::Step<'_>],
    large: bool,
    timeout: u64,
    case: &str,
) -> Result<(), String> {
    let dir = place.root.join(place.files.esp.parent().unwrap());
    let monitor = dir.join(MONITOR_SOCKET);
    let mut cmd = qemu::headless_command(place.root, &place.files, qemu::CORES);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    let native = if large {
        MEASURE_RESOLUTION
    } else {
        (1280, 800)
    };
    let direct = crate::gpu::enabled();
    let plane = crate::gpu::cursor_plane();
    if crate::gpu::inject_driver()
        && matches!(
            case,
            "power-stuck" | "power-crash" | "power-rebind" | "exhaust"
        )
    {
        return shutdown_or_exhaust(place, image, prefix, timeout, case);
    }
    let fault = Fault::named(case);
    let teardown = matches!(fault, Some(Fault::Detach | Fault::Unref | Fault::Unpin));
    let lost = fault.is_some_and(|f| f != Fault::LostIrq);
    let modes = match case {
        _ if direct && fault.is_some() && crate::gpu::inject_driver() => 0,
        "modes" if direct => 100,
        "rollback" if direct => 1,
        "smoke" if direct => 2,
        "overlap" | "loss" | "disconnect" if direct => 0,
        "cursor" | "cursor-fallback" if plane => 0,
        "mixed" | "bench" | "pipeline" | "paced" => 0,
        _ => {
            return Err(
                "SUMI_GRAPHICS_STRESS expects bench, mixed, pipeline, paced, cursor, cursor-fallback, smoke, modes, rollback, overlap, disconnect, loss or a named fail-*, power-* or exhaust test with --gpu virtio"
                    .into(),
            );
        }
    };
    let samples = (0..modes)
        .map(|i| dir.join(format!("mode-{i}.ppm")))
        .collect::<Vec<_>>();
    let last = dir.join("stress.ppm");
    let mut steps = Vec::new();
    if !lost && !matches!(case, "loss" | "disconnect") {
        steps.push(Forbid {
            tag: "dispd",
            text: "using boot display",
        });
    }
    steps.extend_from_slice(prefix);
    steps.extend([
        Await {
            tag: "appd",
            text: "bundle replacement and both entry points passed",
        },
        Await {
            tag: "windowtest",
            text: "controller ready",
        },
        Monitor("sendkey ctrl-alt-f6"),
    ]);
    let mut failures = fail_on(&[
        ("dispd", "does not match"),
        ("windowd", "desktop stopped"),
        ("dispd", "desktop retired"),
        ("dispd", "GPU import unsupported"),
        ("windowtest", "controller stopped"),
        ("appd", "bundle check failed"),
    ]);
    if plane && case != "cursor-fallback" {
        failures.push(("dispd", "cursor plane fallback"));
    }
    let injection;
    if let Some(f) = fault {
        injection = format!("injected GPU fault {f:?}");
        if teardown {
            steps.push(Seen {
                tag: "gpu",
                text: &injection,
            });
        } else {
            steps.extend([
                Within(6),
                Expect {
                    tag: "gpu",
                    text: &injection,
                },
            ]);
        }
        if f == Fault::Stuck {
            // Occupy both images before the ordinary command deadline.
            steps.extend([
                Monitor(if plane {
                    "sendkey f6"
                } else {
                    "mouse_move 30 16"
                }),
                Within(2),
                Expect {
                    tag: "dispd",
                    text: "accepted second image before driver reply",
                },
            ]);
        }
        if matches!(f, Fault::Stuck | Fault::StaleFence) {
            failures.retain(|pair| *pair != ("gpu", "scanout failed"));
            if f == Fault::StaleFence {
                steps.push(Expect {
                    tag: "gpu",
                    text: "invalid GPU completion queue 0",
                });
            }
            steps.extend([
                Within(4),
                Expect {
                    tag: "gpu",
                    text: if f == Fault::Stuck {
                        "scanout failed TimedOut, resetting"
                    } else {
                        "scanout failed Invalid, resetting"
                    },
                },
                Forbid {
                    tag: "gpu",
                    text: "scanout failed",
                },
            ]);
        }
        if f == Fault::LostIrq {
            steps.push(Seen {
                tag: "gpu",
                text: "GPU lost IRQ recovered on timed recheck",
            });
        } else {
            steps.extend([
                Seen {
                    tag: "dispd",
                    text: "using boot display",
                },
                Seen {
                    tag: "dispd",
                    text: "GPU reopened, restoring scanout",
                },
                Seen {
                    tag: "dispd",
                    text: "GPU recovery verified",
                },
            ]);
        }
    }
    if case == "overlap" {
        steps.extend([
            Forbid {
                tag: "windowd",
                text: "desk presented",
            },
            Within(5),
            Expect {
                tag: "dispd",
                text: "holding first driver reply",
            },
            Monitor(if plane {
                "sendkey f6"
            } else {
                "mouse_move 30 16"
            }),
            Within(2),
            Expect {
                tag: "dispd",
                text: "accepted second image before driver reply",
            },
            Monitor("sendkey ctrl-alt-f1"),
            Within(5),
            Expect {
                tag: "dispd",
                text: "front 1 matches its buffer",
            },
            Allow {
                tag: "windowd",
                text: "desk presented",
            },
            Monitor("sendkey ctrl-alt-f6"),
        ]);
    }
    steps.push(Expect {
        tag: "windowd",
        text: "desk presented",
    });
    if case == "disconnect" || (lost && !teardown) {
        steps.push(Await {
            tag: "dispd",
            text: "GPU reader retired after recovery",
        });
    }
    if direct {
        steps.push(Await {
            tag: "dispd",
            text: "read=0 wrote=0",
        });
    }
    if plane {
        steps.push(Await {
            tag: "dispd",
            text: "cursor plane upload generation=",
        });
    }
    let probes = ["before", "moved", "pressed", "released"]
        .map(|name| dir.join(format!("pointer-{name}.ppm")));
    let observe = matches!(case, "cursor" | "cursor-fallback");
    if observe {
        cursor::steps(&mut steps, &probes, case == "cursor-fallback");
    }
    if case == "bench" {
        for command in ["sendkey f9", "sendkey f8"] {
            steps.extend([
                Monitor(command),
                Expect {
                    tag: "windowd",
                    text: "bench complete",
                },
                Pause(200),
            ]);
        }
    }
    if case == "pipeline" {
        // Images only, made as soon as a slot is free: two can be with the
        // display at once (Stage 1.5.3).
        steps.extend([
            Monitor("sendkey ctrl-f11"),
            Expect {
                tag: "windowd",
                text: "pipeline begin",
            },
            // Two images with the display at once, or double buffering is gone.
            Expect {
                tag: "windowd",
                text: "high=2 made_to_backend",
            },
            Expect {
                tag: "windowd",
                text: "pipeline complete",
            },
        ]);
    }
    if case == "paced" {
        // The same changes under the desktop's frame pace (Stage 1.5.4):
        // about sixty frames a second, usually one image in flight.
        steps.extend([
            Forbid {
                tag: "windowd",
                text: "pipeline pace lost",
            },
            Monitor("sendkey ctrl-shift-f11"),
            Expect {
                tag: "windowd",
                text: "pipeline begin",
            },
            Expect {
                tag: "windowd",
                text: "pipeline paced frames=600 fps=",
            },
            // At most 65 frames a second: the pace held.
            Expect {
                tag: "windowd",
                text: "pipeline pace kept",
            },
            Expect {
                tag: "windowd",
                text: "pipeline complete",
            },
        ]);
    }
    if case == "mixed" || case == "smoke" {
        steps.extend([
            Monitor("sendkey f11"),
            Expect {
                tag: "windowd",
                text: if plane {
                    "stress mixed updates=1000"
                } else {
                    "stress mixed frames=1000"
                },
            },
            Expect {
                tag: "windowd",
                text: "stress complete",
            },
        ]);
    }
    let restored = format!("mode ready {}x{} slots=2", native.0, native.1);
    if case == "rollback" {
        steps.push(Seen {
            tag: "dispd",
            text: "GPU mode rollback after allocation refusal",
        });
        steps.push(Seen {
            tag: "windowd",
            text: "mode retired pages=0",
        });
    }
    for (i, path) in samples.iter().enumerate() {
        steps.extend([
            Monitor("sendkey f12"),
            Expect {
                tag: "windowd",
                text: if i % 2 == 0 && case != "rollback" {
                    "mode ready 640x480 slots=2"
                } else {
                    &restored
                },
            },
            Screendump {
                capture: path,
                wait_for: None,
            },
        ]);
    }
    for _ in 0..if case == "modes" { 50 } else { 1 } {
        steps.extend([
            Monitor("sendkey ctrl-alt-f1"),
            Expect {
                tag: "dispd",
                text: "front 1 matches its buffer",
            },
        ]);
        if teardown {
            steps.push(Await {
                tag: "dispd",
                text: "GPU recovery verified",
            });
        }
        if case == "loss" {
            steps.extend([
                Type("devctl restart gpu\n"),
                Within(12),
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
        steps.extend([
            Monitor("sendkey ctrl-alt-f6"),
            Expect {
                tag: "windowd",
                text: "desk presented",
            },
        ]);
    }
    let boot = dir.join(format!("inactive-{}.ppm", crate::kura::now_ns()));
    let inactive = format!("screendump {} bootdisplay", boot.display());
    if direct {
        steps.push(Monitor(&inactive));
    }
    steps.push(Screendump {
        capture: &last,
        wait_for: None,
    });
    let observer = observe
        .then(|| cursor::Observer::start(&mut cmd, place.root, timeout))
        .transpose()?;
    qemu::run_until(
        cmd,
        &guest_steps(image.guest, &steps),
        &failures,
        false,
        Duration::from_secs(timeout),
        Some(&monitor),
        &place.console,
    )?;
    if let Some(observer) = observer {
        observer.check(&probes, native, case == "cursor-fallback")?;
    }
    if direct {
        let bytes = fs::read(&boot).map_err(|e| format!("{}: {e}", boot.display()))?;
        let (w, h, pixels) = qemu::ppm(&bytes)?;
        if (w, h) != (native.0 as usize, native.1 as usize) || pixels.iter().any(|&v| v != 0) {
            return Err("inactive boot display was not completely cleared".into());
        }
        println!("graphics inactive head verified {w}x{h}");
    }
    for (i, path) in samples.iter().chain([&last]).enumerate() {
        let (w, h) = if i < modes && i % 2 == 0 && case != "rollback" {
            (640, 480)
        } else {
            native
        };
        let pixels = fs::read(path).map_err(|e| e.to_string())?;
        let (dx, dy) = if matches!(case, "overlap" | "fail-stuck") {
            (30, 16)
        } else {
            (0, 0)
        };
        check_desk(
            &pixels,
            (w, h),
            if plane {
                // In the overlap fixture F6 produces the second real image.
                Some((0, 0, false, u8::from(dx != 0)))
            } else {
                Some((w as usize / 2 + dx, h as usize / 2 + dy, false, 0))
            },
        )
        .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    println!(
        "graphics stress {case} verified {} full captures",
        modes + 1
    );
    Ok(())
}

/// Only the disposable console fixture has these driver hooks. Request a
/// real supervised shutdown while the desktop owns the display. The guest
/// shell runs the command after the protected prompt has been acknowledged.
fn shutdown_or_exhaust(
    place: &Place,
    image: &image::Image,
    prefix: &[qemu::Step<'_>],
    timeout: u64,
    case: &str,
) -> Result<(), String> {
    let dir = place.root.join(place.files.esp.parent().unwrap());
    let monitor = dir.join(MONITOR_SOCKET);
    let mut cmd = qemu::command_allowing_reset(place.root, &place.files, qemu::CORES);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    let exhaust = case == "exhaust";
    let mut steps = prefix.to_vec();
    let mut failures = fail_on(&[
        ("dispd", "does not match"),
        ("init", "notice not shown"),
        ("init", "cancelled by desktop"),
        ("dispd", "GPU import unsupported"),
    ]);
    steps.push(Await {
        tag: "windowtest",
        text: "controller ready",
    });
    if exhaust {
        steps.push(Monitor("sendkey ctrl-alt-f6"));
        for _ in 0..6 {
            steps.extend([
                Within(9),
                Expect {
                    tag: "gpu",
                    text: "injected GPU fault Transfer",
                },
            ]);
        }
        steps.extend([
            Expect {
                tag: "devd",
                text: "gave up on gpu",
            },
            Forbid {
                tag: "dispd",
                text: "GPU recovery verified",
            },
            Forbid {
                tag: "dispd",
                text: "GPU reader retired after recovery",
            },
            Forbid {
                tag: "windowd",
                text: "desk presented",
            },
            Within(9),
            Expect {
                tag: "dispd",
                text: "desktop retired",
            },
            Monitor("sendkey ctrl-alt-f12"),
            Within(6),
            Expect {
                tag: "dispd",
                text: "front 12 matches its buffer",
            },
        ]);
    } else {
        failures.extend([
            ("init", "windowd did not stop"),
            ("init", "dispd did not stop"),
            ("devd", "gpu did not stop"),
            ("windowd", "desktop stopped"),
        ]);
        let delay = if case == "power-rebind" {
            "sudo fude -c 'sleep 3; shutdown now'\n"
        } else {
            "sudo fude -c 'sleep 1; shutdown now'\n"
        };
        steps.extend([
            Type(delay),
            Within(8),
            Expect {
                tag: "dispd",
                text: "prompt on 1",
            },
            Secret(qemu::Protected("sumi-test-password\n")),
            Expect {
                tag: "privd",
                text: "run-as-root fude for shelltest: granted (password)",
            },
            Monitor("sendkey ctrl-alt-f6"),
        ]);
        if case == "power-stuck" {
            failures.retain(|pair| *pair != ("gpu", "scanout failed"));
            steps.extend([
                Expect {
                    tag: "gpu",
                    text: "injected GPU fault Stuck",
                },
                Forbid {
                    tag: "gpu",
                    text: "scanout failed",
                },
            ]);
        } else {
            steps.extend([
                Expect {
                    tag: "gpu",
                    text: "injected GPU fault Transfer",
                },
                Await {
                    tag: "dispd",
                    text: "using boot display",
                },
            ]);
            if case == "power-rebind" {
                steps.extend([
                    Forbid {
                        tag: "dispd",
                        text: "GPU reopened",
                    },
                    Expect {
                        tag: "dispd",
                        text: "testing unavailable GPU node",
                    },
                ]);
            }
        }
        steps.extend([
            Within(8),
            Expect {
                tag: "init",
                text: "power off: stopping the system",
            },
        ]);
        if case == "power-stuck" {
            steps.extend([
                Allow {
                    tag: "gpu",
                    text: "scanout failed",
                },
                Seen {
                    tag: "gpu",
                    text: "scanout failed TimedOut, resetting",
                },
            ]);
        }
        steps.extend([
            Expect {
                tag: "init",
                text: "stopped windowd (exited with 0)",
            },
            Expect {
                tag: "kurafsd",
                text: "pool closed clean at commit",
            },
            Expect {
                tag: "init",
                text: "stopped dispd (exited with 0)",
            },
            Expect {
                tag: "devd",
                text: "stopped gpu (exited with 0)",
            },
            Expect {
                tag: "power",
                text: "powering off",
            },
            Ends { within_s: 90 },
        ]);
    }
    qemu::run_until(
        cmd,
        &guest_steps(image.guest, &steps),
        &failures,
        false,
        Duration::from_secs(timeout),
        Some(&monitor),
        &place.console,
    )?;
    if !exhaust {
        let report = crate::kura::check_image(&place.root.join(&place.files.disk))?;
        if !report.is_clean() {
            return Err(format!("unclean pool after GPU fault: {report:?}"));
        }
    }
    println!("graphics stress {case} verified");
    Ok(())
}
