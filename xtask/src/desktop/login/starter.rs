//! `starter-check`: a login on a desktop with Kokoro in its place at the top of the screen, on one without
//! `Kokoro.app`, and on one whose Kokoro hangs. Whatever it does, the person has a launcher. The rule is in
//! `user-std/appd/src/starter.rs`.
use super::*;
use crate::{desktop_memory, guest::Guest, sdk::acceptance};

/// Seconds for one boot.
const LIMIT: u64 = 300;
/// How the reason in `retired launch N (…)` ends for a program that was not ready in time. Before its
/// hello `windowd` calls it [`NO_HELLO`], and after it [`NO_ANSWER`].
const LATE: &str = " in time)";
#[cfg(test)]
const NO_HELLO: &str = "said no hello in time";
#[cfg(test)]
const NO_ANSWER: &str = "no answer in time";

fn told(text: &str) -> qemu::Step<'_> {
    Expect {
        tag: "windowd",
        text,
    }
}
/// The launcher comes with its list, and goes again.
fn opens_launcher(capture: &Path) -> Vec<qemu::Step<'_>> {
    let mut steps = launcher_listed(capture).to_vec();
    steps.extend([Monitor("sendkey esc"), Pause(REST)]);
    steps
}
/// A new terminal from the launcher, and back.
fn starts_terminal(capture: &Path) -> Vec<qemu::Step<'_>> {
    let mut steps = launcher_listed(capture).to_vec();
    steps.extend([
        Type("suz"),
        Pause(900),
        Monitor("sendkey ret"),
        told("size=720x440 serial=1"),
        Pause(REST),
        Type("exit\n"),
        told("retired launch"),
        Pause(REST),
    ]);
    steps
}
/// A command that the launcher found is a line in a new terminal, for the person to read. If it had run
/// already, this shell in the shell would get the rest, which is no command, and the terminal would stay.
fn drafts_command(capture: &Path) -> Vec<qemu::Step<'_>> {
    let mut steps = launcher_listed(capture).to_vec();
    steps.extend([
        Type("fude"),
        Pause(900),
        Monitor("sendkey ret"),
        told("size=720x440 serial=1"),
        Pause(REST),
        Type(" -c true && exit\n"),
        told("retired launch"),
        Pause(REST),
    ]);
    steps
}
/// The same from the runner, before it can have drawn.
fn runs_terminal() -> [qemu::Step<'static>; 6] {
    [
        qemu::Step::Batch(&["meta_l-spc", "s", "u", "z", "ret"]),
        told("size=720x440 serial=1"),
        Pause(REST),
        Type("exit\n"),
        told("retired launch"),
        Pause(REST),
    ]
}
/// Kokoro ends, and the launcher comes in its place. `tell` finds only a Kokoro that `appd` knows was opened.
fn ends_kokoro() -> [qemu::Step<'static>; 6] {
    [
        qemu::Step::Batch(&["meta_l-spc", "s", "u", "z", "ret"]),
        told("size=720x440 serial=1"),
        Pause(REST),
        Type("tell Kokoro quit\n"),
        told("launcher shortcuts registered"),
        Pause(REST),
    ]
}
/// Kokoro at the top. There is no `models.toml` on this disk, so a line above the field says that there is no
/// model. One that opens for the first time has 65 lines at first, as it learns of that only then.
const PANEL: &str = "size=1280x87 serial=";
/// Kokoro comes down from the top, and Escape closes it.
fn opens_kokoro() -> [qemu::Step<'static>; 5] {
    [
        Monitor("sendkey meta_l-spc"),
        told(PANEL),
        Pause(REST),
        Monitor("sendkey esc"),
        Pause(REST),
    ]
}
/// Kokoro is closed until the person opens it, the lock leaves it alone, and one that nobody opened does
/// not hold up a log-out.
fn with_kokoro<'a>(processes: &'a str, capture: &'a Path) -> Vec<qemu::Step<'a>> {
    let mut steps = vec![
        // It is no window, and it was not ended for that.
        Forbid {
            tag: "windowd",
            text: "size=640x480",
        },
        Forbid {
            tag: "windowd",
            text: LATE,
        },
        // The launcher stands in for it, and does not come here.
        Forbid {
            tag: "windowd",
            text: "size=500x320",
        },
        Pause(10_000),
        // For the memory of `kokoro`, by eye. Without `-a` there is only what the shell started.
        Type("ps -a\n"),
        Expect {
            tag: "dispd",
            text: "prompt on 6",
        },
        Pause(300),
        Secret(qemu::Protected("sumi-test-password\n")),
        Expect {
            tag: "privd",
            text: "processes.list  for shelltest: granted (password)",
        },
        Pause(2000),
        Monitor(processes),
        Monitor("sendkey ctrl-alt-l"),
        Expect {
            tag: "dispd",
            text: "protected form Entry",
        },
        Pause(300),
        Secret(qemu::Protected("sumi-test-password\n")),
        Expect {
            tag: "logind",
            text: "desktop session 1 verified",
        },
        told("desk presented"),
        Pause(REST),
    ];
    steps.extend(opens_kokoro());
    // The same one opens again, and no new one. Pictures of a closed one are not in the log.
    steps.push(Forbid {
        tag: "windowd",
        text: "size=1280x65 serial=",
    });
    steps.extend(opens_kokoro());
    steps.extend(runs_terminal());
    steps.extend(ends_kokoro());
    steps.push(qemu::Step::Allow {
        tag: "windowd",
        text: "size=500x320",
    });
    // Closing the launcher starts a new Kokoro, which has the key before it can be opened.
    steps.extend(opens_launcher(capture));
    steps.extend([
        told(RUNNER_READY),
        Pause(REST),
        Monitor("sendkey ctrl-alt-q"),
        Expect {
            tag: "dispd",
            text: "protected form Confirm",
        },
        Monitor("sendkey ret"),
        Expect {
            tag: "logind",
            text: "desktop session 1 logout committed",
        },
        Expect {
            tag: "logind",
            text: "desktop session 1 ended, job empty",
        },
    ]);
    steps
}
fn without_kokoro(capture: &Path) -> Vec<qemu::Step<'_>> {
    let mut steps = starts_terminal(capture);
    steps.extend(drafts_command(capture));
    steps.extend(opens_launcher(capture));
    steps
}
/// Here Kokoro is to start the programs, so the launcher comes only because Kokoro hangs, after the 8 s
/// that a start may take. The sign-in opens and closes the launcher, so Kokoro gets its second and last
/// try.
const HANGS: [(&str, &str); 3] = [
    ("windowd", LATE),
    ("windowd", "launcher shortcuts registered"),
    ("windowd", LATE),
];
fn with_one_that_hangs(capture: &Path) -> Vec<qemu::Step<'_>> {
    let mut steps = vec![
        InOrder(&HANGS),
        // The second try is over by then.
        Pause(12_000),
    ];
    steps.extend(opens_launcher(capture));
    steps.extend([
        Forbid {
            tag: "windowd",
            text: LATE,
        },
        // Here a third one would end.
        Pause(12_000),
    ]);
    steps.extend(starts_terminal(capture));
    steps
}

pub(crate) fn check(root: &Path, guest: Guest) -> Result<(), String> {
    let manifest = root.join("user-std/Cargo.toml");
    let program = |name: &str, feature: &str| {
        let options = ["-p", name, "--locked", "--features", feature];
        let path = acceptance::build_with(root, guest, &manifest, name, &options)?;
        fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))
    };
    let image = || image::test_image(root, guest, image::Ramdisk::Graphical);
    for name in ["with", "without", "hangs"] {
        let mut image = image()?;
        match name {
            "without" => image.leave_kokoro_out()?,
            "hangs" => {
                let kokoro = program("kokoro", "guest-hang")?;
                image.use_hanging_kokoro(&kokoro)?;
            }
            _ => {}
        }
        let files = boot_files(root, &format!("starter-{name}"), &image)?;
        image::assemble(root, &image, "sumi.boot=graphical", None, &files)?;
        let dir = root.join(files.esp.parent().unwrap());
        let capture = dir.join("starter.ppm");
        let processes = format!("screendump {} -f png", dir.join("processes.png").display());
        let memory = desktop_memory::selected();
        let mut steps = match name {
            "with" => acceptance::signed_in(memory),
            _ => acceptance::signed_in_with_launcher(memory, &capture),
        };
        steps.extend(match name {
            "with" => with_kokoro(&processes, &capture),
            "without" => without_kokoro(&capture),
            _ => with_one_that_hangs(&capture),
        });
        println!(
            "xtask: starter-check, {name}: pictures in {}",
            dir.display()
        );
        acceptance::boot(root, &files, &acceptance::limited(steps), LIMIT, &[])
            .map_err(|e| format!("{name}: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAUNCHER_FRAME: &str = "9.1  windowd  client frame 1 pid 20 size=500x320 serial=1";
    const TERMINAL: &str = "9.2  windowd  client frame 1 pid 30 size=720x440 serial=1";
    const GONE: &str = "9.3  windowd  retired launch 9 (connection closed)";
    const REGISTERED: &str = "5.0  windowd  launcher shortcuts registered";
    const PROMPT: &str = "8.0  dispd  prompt on 6";
    const GRANTED: &str = "8.5  privd  processes.list  for shelltest: granted (password)";
    /// From a boot on x86. The program had said no hello.
    const HUNG: &str = "13.645  windowd  retired launch 4 (said no hello in time)";
    const HUNG_AGAIN: &str = "22.192  windowd  retired launch 6 (said no hello in time)";
    /// One that hangs later.
    const SILENT: &str = "13.0  windowd  retired launch 5 (no answer in time)";
    const ENTRY: &str = "10.0  dispd  protected form Entry";
    const VERIFIED: &str = "10.5  logind  desktop session 1 verified";
    const PRESENTED: &str = "10.6  windowd  desk presented";
    const LAST: &str = "99.0  init  nothing";
    const OPENED: &str = "14.0  windowd  client frame 2 pid 25 size=1280x87 serial=4";
    const WINDOW: &str = "14.0  windowd  client frame 2 pid 25 size=640x480 serial=3";

    /// Every line has to be there.
    fn needs(steps: Vec<qemu::Step<'_>>, lines: &[&str]) {
        let steps: Vec<_> = steps
            .into_iter()
            .filter(|step| !matches!(step, Within(_)))
            .collect();
        // The replay sees that a last key was sent only at the next line.
        let mut all = lines.to_vec();
        all.push(LAST);
        assert_eq!(qemu::replay(&steps, &[], &all), Ok(true));
        for missing in 0..lines.len() {
            let mut fewer = all.clone();
            fewer.remove(missing);
            assert_ne!(qemu::replay(&steps, &[], &fewer), Ok(true), "{missing}");
        }
    }

    #[test]
    fn a_closed_kokoro_shows_nothing_and_then_opens_programs() {
        let steps = || with_kokoro("screendump processes", Path::new("a.ppm"));
        let lines = [
            PROMPT,
            GRANTED,
            ENTRY,
            VERIFIED,
            PRESENTED,
            OPENED,
            OPENED,
            TERMINAL,
            GONE,
            TERMINAL,
            REGISTERED,
            LAUNCHER_FRAME,
            "19.0  windowd  sheet shortcuts registered",
            "20.0  dispd  protected form Confirm",
            "20.5  logind  desktop session 1 logout committed",
            "20.6  logind  desktop session 1 ended, job empty",
        ];
        needs(steps(), &lines);
        let mut steps = steps();
        steps.retain(|step| !matches!(step, Within(_)));
        // It was a window before, it was ended, or it is a new one.
        assert!(qemu::replay(&steps, &[], &[WINDOW]).is_err());
        assert!(qemu::replay(&steps, &[], &[LAUNCHER_FRAME]).is_err());
        assert!(qemu::replay(&steps, &[], &[HUNG]).is_err());
        assert!(qemu::replay(&steps, &[], &[SILENT]).is_err());
        // Somebody opened the last one.
        let mut used = lines.to_vec();
        used.insert(
            13,
            "19.5  windowd  client frame 1 pid 41 size=1280x65 serial=1",
        );
        assert!(qemu::replay(&steps, &[], &used).is_err());
        let mut new = lines;
        new[6] = "14.0  windowd  client frame 1 pid 40 size=1280x65 serial=3";
        assert!(qemu::replay(&steps, &[], &new).is_err());
    }

    #[test]
    fn without_kokoro_the_launcher_does_all() {
        let steps = without_kokoro(Path::new("a.ppm"));
        let program = [LAUNCHER_FRAME, TERMINAL, GONE];
        needs(steps, &[&program[..], &program, &[LAUNCHER_FRAME]].concat());
    }

    /// Every other check is of the desktop that a person has.
    #[test]
    fn no_other_check_boots_without_kokoro() {
        let mut folders = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
        let (mut read, mut found) = (0, Vec::new());
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                    continue;
                }
                if path.extension().is_none_or(|ending| ending != "rs") {
                    continue;
                }
                read += 1;
                let text = fs::read_to_string(&path).unwrap();
                let text = text.replace("fn ", "fn_");
                let uses = |call: &str| {
                    let call = format!("{call}(");
                    let mut calls = text.match_indices(&call);
                    calls.any(|(at, _)| !text[..at].ends_with("fn_"))
                };
                if [
                    "leave_kokoro_out",
                    "use_hanging_kokoro",
                    "signed_in_with_launcher",
                ]
                .into_iter()
                .any(uses)
                {
                    found.push(path.file_name().unwrap().to_str().unwrap().to_owned());
                }
            }
        }
        assert!(read > 50, "{read}");
        found.sort();
        // One is a test of the limits of the steps.
        assert_eq!(found, ["look.rs", "starter.rs"]);
    }

    #[test]
    fn a_kokoro_that_hangs_twice_is_not_started_again() {
        let lines = [
            HUNG,
            REGISTERED,
            HUNG_AGAIN,
            LAUNCHER_FRAME,
            LAUNCHER_FRAME,
            TERMINAL,
            GONE,
        ];
        let all = || {
            // The steps of the sign-in wait for the launcher, so the first two lines are over by then.
            let mut steps = vec![Await {
                tag: "windowd",
                text: "launcher shortcuts registered",
            }];
            steps.extend(with_one_that_hangs(Path::new("a.ppm")));
            steps
        };
        needs(all(), &lines);
        let mut steps = all();
        steps.retain(|step| !matches!(step, Within(_)));
        for again in [HUNG, SILENT] {
            for at in 4..=lines.len() {
                let mut third = lines.to_vec();
                third.insert(at, again);
                let e = qemu::replay(&steps, &[], &third).unwrap_err();
                assert!(e.contains(LATE), "{at}: {e}");
            }
        }
        // It hangs later than before its hello.
        let mut silent = lines.to_vec();
        (silent[0], silent[2]) = (SILENT, SILENT);
        silent.push(LAST);
        assert_eq!(qemu::replay(&steps, &[], &silent), Ok(true));
        // The launcher was there before Kokoro failed, so it did not start for that.
        let early = [
            REGISTERED,
            HUNG,
            HUNG,
            LAUNCHER_FRAME,
            LAUNCHER_FRAME,
            TERMINAL,
            GONE,
        ];
        assert_ne!(qemu::replay(&steps, &[], &early), Ok(true));
    }

    #[test]
    fn the_steps_name_real_lines_and_features() {
        let hub = include_str!("../../../../user-std/windowd/src/program/hub.rs");
        let leaving = include_str!("../../../../user-std/windowd/src/leaving.rs");
        assert!(hub.contains("\"retired launch {} ({why})\""));
        for (source, why) in [(hub, NO_ANSWER), (leaving, NO_HELLO)] {
            assert!(source.contains(&format!("\"{why}\"")));
            assert!(format!("({why})").ends_with(LATE));
        }
        assert!(
            HUNG.contains(NO_HELLO) && HUNG_AGAIN.contains(NO_HELLO) && SILENT.contains(NO_ANSWER)
        );
        let manifest = include_str!("../../../../user-std/kokoro/Cargo.toml");
        assert!(manifest.contains("\nguest-hang = []\n") && !manifest.contains("default ="));
    }
}
