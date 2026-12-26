//! Power off and read back the unsynced file, or cancel and restart.
use super::*;
use qemu::Step::{self, *};

fn name(cancel: bool) -> &'static str {
    if cancel {
        "shutdown-cancel"
    } else {
        "shutdown"
    }
}
pub(super) fn task<'a>(
    root: &'a Path,
    live: bool,
    image: &'a image::Image,
    cancel: bool,
) -> BootTask<'a> {
    boot(
        root,
        live,
        name(cancel).into(),
        image,
        move |_, place, o| {
            check(place, image, cancel)?;
            o.pass(format!("xtask: {} boot passed", name(cancel)));
            Ok(())
        },
    )
}
pub(super) fn run(root: &Path, guest: guest::Guest) -> Result<ExitCode, String> {
    let image = image::test_image(root, guest, image::Ramdisk::Login)?;
    for cancel in [false, true] {
        let place = Place {
            root,
            files: boot_files(root, name(cancel), &image)?,
            console: Console::live(),
        };
        check(&place, &image, cancel)?;
        eprintln!("xtask: {} boot passed", name(cancel));
    }
    Ok(ExitCode::SUCCESS)
}

fn check(place: &Place, image: &image::Image, cancel: bool) -> Result<(), String> {
    let image = image.shutdown_test()?;
    let boot = |steps: &[Step]| {
        monitored_login_boot(
            place,
            &image,
            steps,
            &[
                ("init", "notice not shown"),
                ("kurafsd", "pool close failed"),
            ],
            180,
        )
    };
    let s = shutdown_script(cancel);
    boot(&s)?;
    if !cancel {
        let mut read = FUDE_LOGIN.to_vec();
        // This is the same disk. No new homes should have to be made.
        read.retain(|step| {
            !matches!(
                step,
                Seen {
                    tag: "kurafsd",
                    text: "homes made: 4"
                }
            )
        });
        read.push(Forbid {
            tag: "kurafsd",
            text: "homes made:",
        });
        read.extend([
            Type("cat ~/sd > /tmp/after.out\n"),
            Expect {
                tag: "checker",
                text: "after.out: kept",
            },
        ]);
        boot(&read)?;
    }
    let disk = place.root.join(&place.files.disk);
    let report = kura::check_image(&disk).map_err(|e| format!("{e:?}"))?;
    if !report.is_clean() {
        return Err(format!("unclean disk after shutdown: {report:?}"));
    }
    Ok(())
}

pub(super) fn desktop_run(
    root: &Path,
    pressure: bool,
    guest: guest::Guest,
) -> Result<ExitCode, String> {
    let (name, image) = if pressure {
        ("desktop-pressure", image::pressure_image(root, guest)?)
    } else {
        (
            "desktop-power",
            image::test_image(root, guest, image::Ramdisk::Graphical)?,
        )
    };
    let place = Place {
        root,
        files: boot_files(root, name, &image)?,
        console: Console::live(),
    };
    desktop_check(&place, &image, pressure)?;
    eprintln!("xtask: {name} boot passed");
    Ok(ExitCode::SUCCESS)
}
pub(super) fn desktop(place: &Place, image: &image::Image) -> Result<(), String> {
    desktop_check(place, image, false)
}

fn desktop_check(place: &Place, image: &image::Image, pressure: bool) -> Result<(), String> {
    image::assemble(place.root, image, "sumi.boot=graphical", None, &place.files)?;
    let dir = place.root.join(place.files.esp.parent().unwrap());
    let monitor = dir.join(MONITOR_SOCKET);
    let mut cmd = qemu::command_allowing_reset(place.root, &place.files, qemu::CORES);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    let menu = format!("screendump {} -f png", dir.join("session.png").display());
    let confirm = format!("screendump {} -f png", dir.join("confirm.png").display());
    // Phase 9.11 K1d: the warm restart's admin box, raised with the terminal open, must show
    // that desktop behind it (`desktop::check_backdrop`).
    let restart = format!("screendump {} -f png", dir.join("restart.png").display());
    let restart_ppm = dir.join("restart.ppm");
    let pass = Secret(qemu::Protected("sumi-test-password\n"));
    let mut script = vec![
        Await {
            tag: "dispd",
            text: "protected form Entry",
        },
        Pause(300),
        Type("shelltest\n"),
        pass,
        Expect {
            tag: "logind",
            text: "desktop session 1 verified",
        },
        Await {
            tag: "windowd",
            text: "desk presented",
        },
        Await {
            tag: "windowd",
            text: desktop::RUNNER_READY,
        },
        Pause(900),
    ];
    // Terminal and Launch… precede Lock, Log out and Shut down… in this test image.
    let select = |s: &mut Vec<Step>, index: u8| {
        s.extend(std::iter::repeat_n("mouse_move -110 110", 18).map(Monitor));
        s.extend([
            Monitor("mouse_move 25 -14"),
            Pause(160),
            Monitor("mouse_button 1"),
            Pause(100),
            Monitor("mouse_button 0"),
            Pause(360),
        ]);
        for _ in 0..index {
            s.extend([Monitor("sendkey down"), Pause(140)])
        }
    };
    let enter = Monitor("sendkey ret");
    let esc = Monitor("sendkey esc");
    select(&mut script, 2);
    script.extend([
        Monitor(&menu),
        enter,
        Within(8),
        Expect {
            tag: "dispd",
            text: "protected form Entry",
        },
        Pause(300),
        pass,
        Expect {
            tag: "logind",
            text: "desktop session 1 verified",
        },
        Pause(500),
    ]);
    select(&mut script, 3);
    script.extend([
        enter,
        Within(8),
        Expect {
            tag: "dispd",
            text: "protected form Confirm",
        },
        Pause(300),
        esc,
        Pause(500),
    ]);
    select(&mut script, 4);
    script.extend([enter, Pause(350), Monitor("sendkey down"), Pause(150)]);
    script.extend([
        enter,
        Within(8),
        Expect {
            tag: "dispd",
            text: "prompt on 6",
        },
        Pause(300),
        Monitor(&confirm),
        esc,
        Within(6),
        Expect {
            tag: "privd",
            text: "run-as-root reboot for shelltest: cancelled",
        },
        Pause(400),
        Monitor("sendkey meta_l-ret"),
        Within(10),
        Expect {
            tag: "windowd",
            text: "size=720x440 serial=1",
        },
        Pause(600),
    ]);
    let veto = format!("screendump {} -f png", dir.join("veto.png").display());
    let waiting = format!("screendump {} -f png", dir.join("held-up.png").display());
    let kept = format!("screendump {} -f png", dir.join("veto-kept.png").display());
    let scheduled = format!("screendump {} -f png", dir.join("scheduled.png").display());
    let narrow = format!("screendump {} -f png", dir.join("restore-narrow.png").display());
    let wide = format!("screendump {} -f png", dir.join("restore-wide.png").display());
    let saved = format!("screendump {} -f png", dir.join("restore-history.png").display());
    let diff = format!("screendump {} -f png", dir.join("restore-diff.png").display());
    let review = format!("screendump {} -f png", dir.join("restore-review.png").display());
    let cancel = format!("screendump {} -f png", dir.join("restore-confirm.png").display());
    script.extend([
        // Keep the published executable and recovered bytes in the same home
        // through a warm reset. Compare their results after real shutdown.
        Type("echo original > k5-note && kura snap qual && echo changed > k5-note\n"),
        Pause(850),
    ]);
    if pressure {
        // Exercise the same selection across two geometry changes. Cancel
        // inside a read-only preview, then prove Fude owns the terminal again.
        script.extend([
            Type("kura restore k5-note\n"),
            Pause(1100),
            Monitor("sendkey meta_l-left"),
            Pause(900),
            Monitor(&narrow),
            Monitor("sendkey meta_l-up"),
            Pause(900),
            Monitor(&wide),
            Monitor("sendkey meta_l-down"),
            Pause(700),
            enter,
            Pause(600),
            Monitor("sendkey ctrl-c"),
            Pause(850),
            Type("echo returned > m7-shell\n"),
            Pause(500),
        ]);
    }
    script.extend([
        // Drive the normal app in the desktop terminal. The offline oracle
        // checks the result and the exact pre-image after both power transitions.
        Type("kura restore k5-note\n"),
        Pause(1250),
        Monitor(&saved),
        Type("d"),
        Pause(600),
        Monitor(&diff),
        Type("r"),
        Pause(400),
        Monitor("sendkey down"),
        Pause(350),
        enter,
        Pause(1100),
        Monitor(&review),
        Type("l"),
        Pause(400),
        enter,
        Pause(500),
        Monitor(&cancel),
        Monitor("sendkey down"),
        Pause(350),
        enter,
        Pause(1300),
        Forbid {
            tag: "privd",
            text: "kura.usage usage home/guest",
        },
    ]);
    if pressure {
        // Wait on a real grant request after all four ordinary Fude
        // commands succeed. Keep the standard boot's deadlines intact.
        // Build before the pressure: right after it, deleted blocks are still
        // held by kept roots, and a program may not fit.
        script.extend([
            Type("kuraqual --before-restore && kura snap scale && kuraqual --check-restore && tcc -o k5-hello /sys/share/examples/hello.c && kuraqual --desktop-pressure && cp .versions/*-qual-*/k5-note k5-restored && kura quota guest 64KiB --warn 32KiB\n"),
            Within(220),
        ]);
    } else {
        script.extend([
            Type("cp .versions/*-qual-*/k5-note k5-restored\n"),
            Pause(500),
            Type("tcc -o k5-hello /sys/share/examples/hello.c\n"),
            Pause(1400),
            Type("kura quota guest 64KiB --warn 32KiB\n"),
            Within(12),
        ]);
    }
    script.extend([
        Expect {
            tag: "dispd",
            text: "prompt on 6",
        },
        Pause(300),
        pass,
        Expect {
            tag: "privd",
            text: "kura.quota quota home/guest 65536 bytes warning 32768 for shelltest: granted",
        },
        Pause(720),
        Monitor("sendkey ctrl-alt-f3"),
        Expect {
            tag: "dispd",
            text: "front 3 matches its buffer",
        },
        Pause(360),
        Type("guest\n"),
        pass,
        Expect {
            tag: "logind",
            text: "guest logged in on 3",
        },
        Pause(700),
        Type("kura restore /home/shelltest/k5-note --list >/tmp/denied; echo $? > denied\n"),
        Pause(650),
        Type("echo ready > probe; cp /bin/fude large || echo limited > probe\n"),
        Pause(1200),
        Type("exit\n"),
        Expect {
            tag: "logind",
            text: "session 2 ended",
        },
        Monitor("sendkey ctrl-alt-f6"),
        Expect {
            tag: "windowd",
            text: "desk presented",
        },
        Pause(500),
        Type("sudo shutdown +5\n"),
        Within(10),
        Expect {
            tag: "dispd",
            text: "prompt on 6",
        },
        Pause(280),
        pass,
        Within(10),
        Expect {
            tag: "dispd",
            text: "notice: scheduled power off at",
        },
        Pause(1500),
        Monitor(&scheduled),
        Type("sudo shutdown -c\n"),
        Within(10),
        Expect {
            tag: "dispd",
            text: "prompt on 6",
        },
        Pause(280),
        pass,
        Within(10),
        Expect {
            tag: "dispd",
            text: "notice: cancelled power off",
        },
        Pause(500),
    ]);
    // Exercise a real warm restart, including the second graphical login.
    // The console reboot test separately requires exit under -no-reboot.
    select(&mut script, 4);
    script.extend([enter, Pause(350), Monitor("sendkey down"), Pause(150)]);
    script.extend([
        enter,
        Within(8),
        Expect {
            tag: "dispd",
            text: "prompt on 6",
        },
        Pause(300),
        Monitor(&restart),
        Screendump {
            capture: &restart_ppm,
            wait_for: None,
        },
        pass,
        Within(10),
        Expect {
            tag: "init",
            text: "waiting for desktop applications",
        },
        // init may log its stop before logind logs completion on another CPU.
        // Require a fresh completion for each boot, in either order with init.
        SeenAfter {
            tag: "logind",
            text: "desktop session 1 ended, job empty",
        },
        Expect {
            tag: "init",
            text: "reboot: stopping the system",
        },
        Expect {
            tag: "kurafsd",
            text: "pool closed clean at commit",
        },
        Expect {
            tag: "power",
            text: "restarting through acpi reset register",
        },
        Within(35),
        Expect {
            tag: "dispd",
            text: "protected form Entry",
        },
        Pause(300),
        // Phase 9.11 K1c (decision 11): Shut down… on the greeter opens dispd's own box
        // (Tab to the button, Enter). The test administrator with a wrong password gets the
        // one refusal after the login delay and the machine stays up; Esc returns to the form.
        Monitor("sendkey tab"),
        Pause(150),
        Monitor("sendkey tab"),
        Pause(150),
        enter,
        Within(8),
        Expect {
            tag: "dispd",
            text: "protected form Power",
        },
        Pause(300),
        Type("shelltest\n"),
        Pause(200),
        Type("not-the-test-password\n"),
        Within(10),
        Expect {
            tag: "privd",
            text: "system.power shutdown before login: refused",
        },
        Expect {
            tag: "dispd",
            text: "protected form PowerRefused",
        },
        Pause(300),
        esc,
        Within(8),
        Expect {
            tag: "dispd",
            text: "protected form Entry",
        },
        Pause(300),
        Type("shelltest\n"),
        pass,
        Within(12),
        Expect {
            tag: "logind",
            text: "desktop session 1 verified",
        },
        Pause(900),
    ]);
    // Restart from the lock screen, over a locked session with nothing unsaved: it ends
    // without being unlocked.
    script.extend(restart_locked(pass));
    script.extend([
        Expect {
            tag: "init",
            text: "waiting for desktop applications",
        },
        SeenAfter {
            tag: "logind",
            text: "desktop session 1 ended, job empty",
        },
        Expect {
            tag: "init",
            text: "reboot: stopping the system",
        },
        Expect {
            tag: "kurafsd",
            text: "pool closed clean at commit",
        },
        Within(35),
        Expect {
            tag: "dispd",
            text: "protected form Entry",
        },
        Pause(300),
        Type("shelltest\n"),
        pass,
        Within(12),
        Expect {
            tag: "logind",
            text: "desktop session 1 verified",
        },
        // For Super+Enter, and from this start of the system.
        Expect {
            tag: "windowd",
            text: desktop::RUNNER_READY,
        },
        Pause(900),
        // Again with an application that refuses to quit, as one asking about unsaved work
        // does. Esc returns to the lock screen, and only F and Enter end the session.
        Monitor("sendkey meta_l-ret"),
        Within(10),
        Expect {
            tag: "windowd",
            text: "size=720x440 serial=1",
        },
        Pause(640),
        Type("echo '#include <sumi/application.h>' > k5-veto.c\n"),
        Type("echo '#include <sumi/window.h>' >> k5-veto.c\n"),
        Type("echo 'static void go(SumiApplication *a, void *c) { sumi_window_show(sumi_window_create(a, \"Veto\", 400, 200)); }' >> k5-veto.c\n"),
        Type("echo 'static int no(SumiApplication *a, uint64_t i, void *c) { return 1; }' >> k5-veto.c\n"),
        Type("echo 'int main(void) { SumiApplicationDelegate d = { .size = sizeof d, .version = SUMI_DELEGATE_V1, .did_finish_launching = go, .should_terminate = no }; return sumi_application_run(&d, NULL); }' >> k5-veto.c\n"),
        Pause(500),
        // Installed and opened by the desktop: a program the shell starts itself has no vote.
        Type("mkdir Veto.app; mkdir Veto.app/bin; tcc -o Veto.app/bin/veto k5-veto.c\n"),
        Pause(1500),
        Type("echo '[application]' > Veto.app/app.toml\n"),
        Type("echo 'id = \"local.sumi.veto\"' >> Veto.app/app.toml\n"),
        Type("echo 'name = \"Veto\"' >> Veto.app/app.toml\n"),
        Type("echo 'version = \"0.1.0\"' >> Veto.app/app.toml\n"),
        Type("echo 'executable = \"bin/veto\"' >> Veto.app/app.toml\n"),
        Pause(400),
        Type("cp -r Veto.app applications/ && open -a Veto\n"),
        Within(20),
        Expect {
            tag: "windowd",
            text: "size=400x200 serial=1",
        },
        Pause(450),
        Monitor(&veto),
    ]);
    script.extend(restart_locked(pass));
    script.extend([
        Within(10),
        Expect {
            tag: "dispd",
            text: "protected form PowerWaiting",
        },
        Pause(300),
        Monitor(&waiting),
        esc,
        ExpectFailure {
            tag: "init",
            text: "reboot cancelled by desktop",
        },
        Pause(600),
        // Still locked: only the password opens it, and the application is still there.
        pass,
        Within(12),
        Expect {
            tag: "logind",
            text: "desktop session 1 verified",
        },
        Pause(900),
        Monitor(&kept),
    ]);
    script.extend(restart_locked(pass));
    script.extend([
        Within(10),
        Expect {
            tag: "dispd",
            text: "protected form PowerWaiting",
        },
        Pause(300),
        Type("f"),
        Expect {
            tag: "dispd",
            text: "protected form PowerForce",
        },
        Pause(300),
        enter,
        Expect {
            tag: "logind",
            text: "desktop session 1 logout committed",
        },
        SeenAfter {
            tag: "logind",
            text: "desktop session 1 ended, job empty",
        },
        Expect {
            tag: "init",
            text: "reboot: stopping the system",
        },
        Expect {
            tag: "kurafsd",
            text: "pool closed clean at commit",
        },
        Within(35),
        Expect {
            tag: "dispd",
            text: "protected form Entry",
        },
        Pause(300),
        Type("shelltest\n"),
        pass,
        Within(12),
        Expect {
            tag: "logind",
            text: "desktop session 1 verified",
        },
        // For Super+Enter, and from this start of the system.
        Expect {
            tag: "windowd",
            text: desktop::RUNNER_READY,
        },
        Pause(900),
        Monitor("sendkey meta_l-ret"),
        Within(10),
        Expect {
            tag: "windowd",
            text: "size=720x440 serial=1",
        },
        Pause(640),
        Type("./k5-hello\n"),
        Within(12),
        Expect {
            tag: "windowd",
            text: "size=400x200 serial=1",
        },
        Pause(450),
    ]);
    select(&mut script, 4);
    script.extend([enter, Pause(350)]);
    script.extend([
        enter,
        Within(8),
        Expect {
            tag: "dispd",
            text: "prompt on 6",
        },
        Pause(300),
        pass,
        Seen {
            tag: "privd",
            text: "run-as-root shutdown for shelltest: granted (password)",
        },
        Expect {
            tag: "init",
            text: "waiting for desktop applications",
        },
        Expect {
            tag: "logind",
            text: "desktop session 1 ready to commit",
        },
        Expect {
            tag: "logind",
            text: "desktop session 1 logout committed",
        },
        // init may log its stop before logind logs completion on another CPU.
        // Require a fresh completion for each boot, in either order with init.
        SeenAfter {
            tag: "logind",
            text: "desktop session 1 ended, job empty",
        },
        Expect {
            tag: "init",
            text: "power off: stopping the system",
        },
        Expect {
            tag: "init",
            text: "stopped windowd (exited with 0)",
        },
        Expect {
            tag: "kurafsd",
            text: "pool closed clean at commit",
        },
        Expect {
            tag: "power",
            text: "powering off",
        },
        Ends { within_s: 90 },
    ]);
    qemu::run_until(
        cmd,
        &guest_steps(image.guest, &script),
        &[
            ("init", "did not stop within"),
            ("logind", "desktop broker disconnected"),
            ("init", "cancelled by desktop"),
            ("init", "notice not shown"),
        ],
        false,
        Duration::from_secs(if pressure { 510 } else { 360 }),
        Some(&monitor),
        &place.console,
    )?;
    let captured = fs::read(&restart_ppm).map_err(|e| e.to_string())?;
    let (w, h, _) = qemu::ppm(&captured)?;
    desktop::check_backdrop(&captured, (w as u32, h as u32))
        .map_err(|e| format!("restart box: {e}"))?;
    check_desktop_pool(&place.root.join(&place.files.disk), pressure)
}

/// Locks the open desktop and answers Restart on its lock screen as the test administrator,
/// up to `init` asking the applications. One Tab reaches Shut down… (the User field is
/// skipped while locked).
fn restart_locked(pass: qemu::Step<'_>) -> [qemu::Step<'_>; 17] {
    use qemu::Step::*;
    [
        Monitor("sendkey ctrl-alt-l"),
        Within(10),
        Expect {
            tag: "dispd",
            text: "protected form Entry",
        },
        Pause(300),
        Monitor("sendkey tab"),
        Pause(150),
        Monitor("sendkey ret"),
        Within(8),
        Expect {
            tag: "dispd",
            text: "protected form Power",
        },
        Pause(300),
        Type("shelltest\n"),
        Pause(200),
        Monitor("sendkey left"),
        Pause(150),
        pass,
        Within(10),
        Expect {
            tag: "privd",
            text: "before login for shelltest: granted (password)",
        },
    ]
}

fn check_desktop_pool(path: &Path, pressure: bool) -> Result<(), String> {
    use sumi_kurafs::{Mode, ROOT_OBJ};
    let mut p = kura::open_pool(path, Mode::ReadOnly)?;
    let report = p.check().map_err(|e| format!("desktop check: {e:?}"))?;
    if !report.is_clean() {
        return Err(format!("desktop pool after shutdown: {report:?}"));
    }
    let mut files = vec![
        ("home/shelltest", "k5-note", "original\n"),
        ("home/guest", "denied", "3\n"),
        ("home/shelltest", "k5-restored", "original\n"),
        ("home/guest", "probe", "limited\n"),
    ];
    if pressure {
        files.push(("home/shelltest", "m7-shell", "returned\n"));
        files.push((
            "home/shelltest",
            "k5-pressure",
            "rescan matched, space exhausted and recovered\n",
        ));
        let v = p
            .volume("home/shelltest")
            .map_err(|e| format!("{e:?}"))?
            .ok_or("missing pressure home")?;
        let proof = p.lookup(v, ROOT_OBJ, b"m7-proof")
            .map_err(|e| format!("{e:?}"))?.ok_or("missing restore proof")?;
        let mut bytes = [0; 512];
        let n = p.read(v, proof, 0, &mut bytes).map_err(|e| format!("{e:?}"))?;
        let report = std::str::from_utf8(&bytes[..n]).map_err(|e| e.to_string())?;
        if !report.starts_with("m7-files first=") || !report.contains("\nm7-data first=") {
            return Err("incomplete restore evidence".into());
        }
        eprintln!("xtask: restore timings\n{report}");
        if p.limits(v).map_err(|e| format!("{e:?}"))?.limit != 0
            || p.lookup(v, ROOT_OBJ, b"k5-scratch")
                .map_err(|e| format!("{e:?}"))?
                .is_some()
        {
            return Err("pressure test needs an uncapped home and a removed scratch tree".into());
        }
    }
    let v = p.volume("home/shelltest").map_err(|e| format!("{e:?}"))?.ok_or("missing home")?;
    let points = p.snapshots(v).map_err(|e| format!("{e:?}"))?;
    let undo: Vec<_> = points.iter().filter(|s| s.label.starts_with(b"before-restore-")).collect();
    let [point] = undo.as_slice() else {
        return Err(format!("expected one restore point, found {}", undo.len()));
    };
    let r = p.open_snapshot(point.id).map_err(|e| format!("{e:?}"))?;
    let obj = p.snapshot_lookup(&r, ROOT_OBJ, b"k5-note")
        .map_err(|e| format!("{e:?}"))?.ok_or("missing restored file in undo point")?;
    let mut before = [0; 9];
    let n = p.snapshot_read(&r, obj, 0, &mut before).map_err(|e| format!("{e:?}"))?;
    if before.get(..n) != Some(b"changed\n".as_slice()) {
        return Err("undo point lost the last edit".into());
    }
    drop(r);
    for (home, name, want) in files {
        let v = p
            .volume(home)
            .map_err(|e| format!("{e:?}"))?
            .ok_or_else(|| format!("missing {home}"))?;
        let f = p
            .lookup(v, ROOT_OBJ, name.as_bytes())
            .map_err(|e| format!("{e:?}"))?
            .ok_or_else(|| format!("missing {home}/{name}"))?;
        let mut got = vec![0; want.len() + 1];
        let n = p.read(v, f, 0, &mut got).map_err(|e| format!("{e:?}"))?;
        if got.get(..n) != Some(want.as_bytes()) {
            return Err(format!("{home}/{name} differs after shutdown: {got:?}"));
        }
        if home == "home/guest" {
            let rev = p.last_commit();
            let usage = p.volume_usage(v, rev).map_err(|e| format!("{e:?}"))?;
            if usage.limits.limit != 64 << 10
                || usage.limits.warning != 32 << 10
                || usage.over_limit()
            {
                return Err(format!("guest accounting after shutdown: {usage:?}"));
            }
        }
    }
    Ok(())
}

fn shutdown_script(cancel: bool) -> Vec<Step<'static>> {
    let mut s = FUDE_LOGIN.to_vec();
    s.push(Seen {
        tag: "init",
        text: "verifytest ended (exited with 0)",
    });
    let prompt = [
        Expect {
            tag: "dispd",
            text: "prompt on 2",
        },
        Type("sumi-test-password\n"),
    ];
    if cancel {
        s.extend([
            Type("shutdown now 2> /tmp/no.out\n"),
            Expect {
                tag: "checker",
                text: "no.out: shutdown: run it with sudo",
            },
            Type("sudo shutdown +5 test message\n"),
        ]);
        s.extend(prompt);
        s.extend([
            Expect {
                tag: "init",
                text: "power off in 300 s",
            },
            Expect {
                tag: "dispd",
                text: "notice: scheduled power off at",
            },
            Seen {
                tag: "dispd",
                text: "to 5 screens",
            },
            Seen {
                tag: "console2",
                text: "console 2: broadcast shown",
            },
            Type("sudo shutdown -c\n"),
        ]);
        s.extend(prompt);
        s.extend([
            Expect {
                tag: "init",
                text: "power off cancelled",
            },
            Expect {
                tag: "dispd",
                text: "notice: cancelled power off",
            },
            Type("sudo shutdown -c 2> /tmp/again.out\n"),
        ]);
        s.extend(prompt);
        s.extend([
            Expect {
                tag: "checker",
                text: "again.out: shutdown: no shutdown is pending",
            },
            Type("sudo reboot\n"),
        ]);
    } else {
        s.push(Type("echo kept > ~/sd; sudo shutdown now\n"));
    }
    s.extend(prompt);
    s.push(Expect {
        tag: "privd",
        text: if cancel {
            "run-as-root reboot for shelltest: granted"
        } else {
            "run-as-root shutdown for shelltest: granted"
        },
    });
    s.push(Allow {
        tag: "logind",
        text: "session 1 ended",
    });
    s.push(Expect {
        tag: "init",
        text: if cancel {
            "reboot: stopping the system"
        } else {
            "power off: stopping the system"
        },
    });
    for text in [
        "checker did not stop within 2 s; killed",
        "stopped consoles",
        "stopped privd",
        "stopped logind",
        "stopped ramfsd",
        "stopped accountd",
    ] {
        s.push(Expect { tag: "init", text });
    }
    s.push(Expect {
        tag: "kurafsd",
        text: "pool closed clean at commit",
    });
    for text in [
        "stopped kurafsd",
        "stopped logscreen",
        "stopped dispd",
        "stopped devd",
    ] {
        s.push(Expect { tag: "init", text });
    }
    s.extend([
        Expect {
            tag: "power",
            text: if cancel {
                "restarting through acpi reset register"
            } else {
                "powering off"
            },
        },
        Ends { within_s: 90 },
    ]);
    s
}

/// Exchange just the offline Kura disk. The ESP, firmware variables and
/// monitor are private to each boot. Refresh sealed binaries for the new ISA
/// without copying user files through the host.
pub(super) fn exchange(root: &Path) -> Result<(), String> {
    let _x86 = lock_esp(root)?;
    let _arm = lock_dir(root.join("target/sumi/aarch64"))?;
    let x86 = image::test_image(root, guest::Guest::X86, image::Ramdisk::Login)?.shutdown_test()?;
    let arm = image::test_image(root, guest::Guest::Arm, image::Ramdisk::Login)?.shutdown_test()?;
    let mut previous: Option<PathBuf> = None;
    for (n, image) in [&x86, &arm, &x86].into_iter().enumerate() {
        let name = format!("exchange-{n}");
        let files = boot_files(root, &name, image)?;
        let disk = root.join(&files.disk);
        let sys = image.sys().ok_or("exchange image lacks sealed system")?;
        if let Some(from) = previous {
            fs::copy(&from, &disk).map_err(|e| format!("copying detached Kura disk: {e}"))?;
            kura::sync_sys(&disk, sys, kura::now_ns())?;
        }
        kura::check_sys_files(&disk, sys)?;
        let place = Place {
            root,
            files,
            console: Console::live(),
        };
        let mut steps = shutdown_script(false);
        if n != 0 {
            steps.retain(|step| {
                !matches!(
                    step,
                    Seen {
                        tag: "kurafsd",
                        text: "homes made: 4"
                    }
                )
            });
            steps.insert(
                0,
                Forbid {
                    tag: "kurafsd",
                    text: "homes made:",
                },
            );
        }
        let write = steps
            .iter()
            .position(|s| matches!(s, Type("echo kept > ~/sd; sudo shutdown now\n")))
            .ok_or("missing shutdown write")?;
        steps[write] = Type(match n {
            0 => "echo x86 > ~/sd; sudo shutdown now\n",
            1 => "echo arm >> ~/sd; sudo shutdown now\n",
            _ => "sudo shutdown now\n",
        });
        if n != 0 {
            let mut read = vec![
                Type("cat ~/sd > /tmp/after.out\n"),
                Expect {
                    tag: "checker",
                    text: "after.out: x86",
                },
            ];
            if n == 2 {
                read.push(Expect {
                    tag: "checker",
                    text: "after.out: arm",
                });
            }
            steps.splice(write..write, read);
        }
        monitored_login_boot(
            &place,
            image,
            &steps,
            &[
                ("init", "notice not shown"),
                ("kurafsd", "pool close failed"),
            ],
            180,
        )?;
        let report = kura::check_image(&disk)?;
        if !report.is_clean() {
            return Err(format!("exchange {n}: {report:?}"));
        }
        kura::check_sys_files(&disk, sys)?;
        previous = Some(disk);
    }
    println!("xtask: Kura x86 → ARM → x86 exchange passed");
    Ok(())
}
