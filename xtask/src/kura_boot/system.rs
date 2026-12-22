//! S01 fallback from an unusable installed configuration, with and without
//! proof that the ordinary writer has drained (K-R3).

use crate::image::{self, Ramdisk};
use crate::kura;
use crate::qemu::{self, Step};
use crate::{GRAPHICAL_CMDLINE, Place};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Drain {
    /// Normal shutdown leaves the driver ready to admit a reader.
    Clean,
    /// A blocked write outlives the writer and the driver's probe window.
    Late,
}

const LATE_RESTART: &str = "boot: restart holding Shift to open the recovery menu \
    (the disk driver did not confirm the disk is free)";

/// K-R3 permits writes during normal startup. The read-only admission must
/// follow both a clean exit and the driver's confirmation that it drained.
/// Only the exact second-stage configuration error is expected. Another
/// services.conf error, including one in the boot module, still fails.
fn script(profile: Ramdisk, drain: Drain) -> Vec<Step<'static>> {
    let mut steps = Vec::new();
    if drain == Drain::Late {
        // Limit writes on our disposable disk only. Reads stay unthrottled.
        // On this fresh pool kurafsd creates homes. Its final commit times
        // out while a write is still in flight, so init cannot claim a drain.
        steps.extend([
            Step::Monitor("block_set_io_throttle disk0 0 0 128 0 0 0"),
            Step::Seen {
                tag: "kurafsd",
                text: "homes made:",
            },
        ]);
    }
    steps.extend([
        crate::KURAFSD_SERVING,
        Step::Forbid {
            tag: "kurafsd",
            text: "rescue",
        },
        Step::Forbid {
            tag: "console1",
            text: "attached 1",
        },
        Step::Expect {
            tag: "init",
            text: "boot: normal storage Healthy",
        },
        Step::ExpectFailure {
            tag: "init",
            text: "services.conf: /sys/etc/services.conf is not UTF-8",
        },
        Step::Expect {
            tag: "init",
            text: "boot: rescue (BadSystemConfig)",
        },
        Step::Expect {
            tag: "init",
            text: "boot: stopping the normal start",
        },
    ]);
    match drain {
        Drain::Clean => steps.extend([
            Step::Expect {
                tag: "kurafsd",
                text: "pool closed clean at commit",
            },
            Step::Expect {
                tag: "init",
                text: "stopped kurafsd (exited with 0)",
            },
            Step::Expect {
                tag: "init",
                text: "boot: rescue in place (drained)",
            },
            Step::Allow {
                tag: "kurafsd",
                text: "rescue",
            },
            Step::Allow {
                tag: "console1",
                text: "attached 1",
            },
            Step::SeenAfter {
                tag: "init",
                text: "boot: rescue storage Healthy",
            },
            Step::SeenAfter {
                tag: "kurafsd",
                text: ", read-only",
            },
            // The console can attach on either side of the report.
            crate::RECOVERY_CONSOLE_ATTACHED,
            Step::Forbid {
                tag: "console1",
                text: "attached 1",
            },
            Step::Await {
                tag: "kurafsd",
                text: "rescue admission: no source writes or flushes attempted",
            },
            Step::Await {
                tag: "kurafsd",
                text: "rescue: pool on blk0 at commit",
            },
            crate::KURAFSD_NO_EXPORT,
            Step::Await {
                tag: "init",
                text: "boot: rescue for BadSystemConfig, access Admitted",
            },
            Step::Await {
                tag: "rescued",
                text: "rescue for BadSystemConfig, access Admitted",
            },
        ]),
        Drain::Late => steps.extend([
            Step::Seen {
                tag: "logscreen",
                text: "attached 12",
            },
            Step::Expect {
                tag: "kurafsd",
                text: "closing the pool failed: IO",
            },
            // The driver retains kurafsd's one 1 MiB I/O object until the
            // pending request finishes (Blk::closed). Require that exact
            // charge once here. Keep the general leak check everywhere else.
            Step::ExpectFailure {
                tag: "init",
                text: "kurafsd's job still holds 0 processes, 0 threads, 256 frames \
                    (28672 kernel bytes) after exit",
            },
            Step::Expect {
                tag: "init",
                text: "stopped kurafsd (exited with 5)",
            },
            Step::ExpectFailure {
                tag: "init",
                text: LATE_RESTART,
            },
            // Let the old request finish. A late completion must not start
            // rescue behind the restart message.
            Step::Monitor("block_set_io_throttle disk0 0 0 0 0 0 0"),
            Step::Await {
                tag: "init",
                text: "boot: recovery log selected",
            },
        ]),
    }
    if profile == Ramdisk::Graphical {
        steps.push(Step::Await {
            tag: "dispd",
            text: "no system, leaving boot log visible",
        });
        if drain == Drain::Clean {
            steps.push(Step::Await {
                tag: "dispd",
                text: "front 1 matches its buffer",
            });
        }
    }
    // Keep checking for a stray console or a late login through the same
    // quiet window as the blank-disk boots.
    steps.extend([
        Step::Pause(crate::NORMAL_NOPOOL_QUIET_MS),
        Step::Monitor("info status"),
    ]);
    steps
}

pub(super) fn fail_on(drain: Drain) -> Vec<(&'static str, &'static str)> {
    let mut fail = crate::normal_nopool_fail_on();
    fail.retain(|&line| line != ("kurafsd", "pool on blk0 at commit"));
    fail.extend([
        crate::KURAFSD_NO_POOL,
        ("init", "boot: explicit recovery"),
        ("accountd", ""),
        ("logind", ""),
    ]);
    if drain == Drain::Late {
        fail.extend([
            ("init", "boot: cannot show recovery log"),
            ("kurafsd", "pool closed clean"),
            ("init", "boot: rescue in place"),
            ("init", "boot: rescue storage"),
            ("init", "boot: rescue for"),
            ("ramfsd", ""),
            ("rescued", ""),
            ("console1", ""),
        ]);
    }
    fail
}

/// Inject the fault after the ordinary system sync. Boot that disk directly
/// so another host refresh cannot silently repair the fixture before init
/// reads it. Neither setup nor the final check takes a user-supplied path.
pub(super) fn check(
    place: &Place,
    image: &image::Image,
    profile: Ramdisk,
    drain: Drain,
) -> Result<(), String> {
    let disk = place.root.join(&place.files.disk);
    let files = kura::bad_system_disk(place.root, &disk, image.sys().ok_or("missing /sys")?)?;
    let args = if profile == Ramdisk::Graphical {
        GRAPHICAL_CMDLINE
    } else {
        ""
    };
    image::assemble(place.root, image, args, None, &place.files)?;
    let monitor = disk.with_file_name(crate::MONITOR_SOCKET);
    let mut cmd = qemu::headless_command(place.root, &place.files, qemu::CORES);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    let steps = script(profile, drain);
    qemu::run_until(
        cmd,
        &steps,
        &fail_on(drain),
        false,
        crate::rescue_timeout(&steps),
        Some(&monitor),
        &place.console,
    )?;
    kura::check_sys_files(&disk, &files)
}

#[cfg(test)]
mod tests {
    use super::*;

    // replay reports completion on the line after the last monitor command.
    fn replay(steps: &[Step], fail: &[(&str, &str)], log: &[&str]) -> Result<bool, String> {
        let mut lines = log.to_vec();
        lines.push("xtask: VM status: running");
        qemu::replay(steps, fail, &lines)
    }

    const BAD_SYSTEM: &[&str] = &[
        "2.020  kurafsd  serving /sys /bin /usr /applications",
        "2.045  init  boot: normal storage Healthy",
        "2.047  init  services.conf: /sys/etc/services.conf is not UTF-8",
        "2.048  init  boot: rescue (BadSystemConfig)",
        "2.049  init  boot: stopping the normal start",
    ];

    #[test]
    fn a_bad_system_requires_a_drained_writer_and_one_independent_console() {
        let fail = fail_on(Drain::Clean);
        let mut log = BAD_SYSTEM.to_vec();
        log.extend([
            "2.050  kurafsd  pool closed clean at commit 13",
            "2.051  init  stopped kurafsd (exited with 0) in 2 ms",
            "2.052  init  boot: rescue in place (drained)",
            "7.125  kurafsd  rescue admission: no source writes or flushes attempted",
            "7.126  kurafsd  rescue: pool on blk0 at commit 13, read-only",
            "7.127  kurafsd  rescue: no export disk",
            "7.130  init  boot: rescue storage Healthy",
            "7.131  init  boot: rescue for BadSystemConfig, access Admitted",
            "7.132  rescued  rescue for BadSystemConfig, access Admitted",
            "7.145  console1  attached 1",
        ]);
        let normal = script(Ramdisk::Normal, Drain::Clean);
        let graphical = script(Ramdisk::Graphical, Drain::Clean);
        assert_eq!(replay(&normal, &fail, &log), Ok(true));
        assert_eq!(replay(&graphical, &fail, &log), Ok(false));
        log.extend([
            "7.150  dispd  no system, leaving boot log visible",
            "7.153  dispd  front 1 matches its buffer",
        ]);
        assert_eq!(replay(&graphical, &fail, &log), Ok(true));
        for i in 0..log.len() {
            let mut missing = log.clone();
            let line = missing.remove(i);
            assert_ne!(replay(&graphical, &fail, &missing), Ok(true), "{line}");
        }
        for forbidden in [
            "8.000  init  services.conf: /sys/etc/services.conf is not UTF-8",
            "8.000  init  services.conf: invalid first stage",
            "8.000  init  second stage: 6 services from /sys/etc/services.conf",
            "8.000  accountd  1 users, 2 groups (from storage)",
            "8.000  logind  ready",
            "8.000  console1  attached 1",
            "8.000  init  boot: restart holding Shift",
        ] {
            let mut extra = log.clone();
            extra.push(forbidden);
            assert!(replay(&graphical, &fail, &extra).is_err(), "{forbidden}");
        }
        // The console can attach before either handoff report, but never
        // while the first writer still owns the disk.
        let at = |text: &str| log.iter().position(|line| line.contains(text)).unwrap();
        let drained = at("rescue in place");
        let console = at("console1");
        let attached = log.remove(console);
        log.insert(drained + 1, attached);
        assert_eq!(replay(&graphical, &fail, &log), Ok(true));
        log.insert(drained, attached);
        assert!(replay(&graphical, &fail, &log).is_err());
    }

    #[test]
    fn an_unconfirmed_drain_requires_a_restart_even_after_writes_resume() {
        let normal = script(Ramdisk::Normal, Drain::Late);
        let graphical = script(Ramdisk::Graphical, Drain::Late);
        let fail = fail_on(Drain::Late);
        for steps in [&normal, &graphical] {
            assert_eq!(
                steps[0],
                Step::Monitor("block_set_io_throttle disk0 0 0 128 0 0 0")
            );
            let ask = steps
                .iter()
                .position(|s| {
                    matches!(
                        s,
                        Step::ExpectFailure {
                            tag: "init",
                            text: LATE_RESTART
                        }
                    )
                })
                .unwrap();
            assert_eq!(
                steps[ask + 1],
                Step::Monitor("block_set_io_throttle disk0 0 0 0 0 0 0")
            );
            assert!(steps.ends_with(&[
                Step::Pause(crate::NORMAL_NOPOOL_QUIET_MS),
                Step::Monitor("info status")
            ]));
        }
        let mut log = vec![
            "0.290  logscreen  attached 12",
            "2.010  kurafsd  homes made: 1",
        ];
        log.extend_from_slice(BAD_SYSTEM);
        log.extend([
            "7.054  kurafsd  closing the pool failed: IO",
            "8.055  init  kurafsd's job still holds 0 processes, 0 threads, 256 frames \
                (28672 kernel bytes) after exit",
            "8.060  init  stopped kurafsd (exited with 5) in 5010 ms",
            "10.050  init  boot: restart holding Shift to open the recovery menu \
                (the disk driver did not confirm the disk is free)",
        ]);
        assert_eq!(replay(&normal, &fail, &log), Ok(false));
        log.push("10.051  init  boot: recovery log selected");
        assert_eq!(replay(&normal, &fail, &log), Ok(true));
        assert_eq!(replay(&graphical, &fail, &log), Ok(false));
        log.push("10.051  dispd  no system, leaving boot log visible");
        assert_eq!(replay(&graphical, &fail, &log), Ok(true));
        for i in 0..log.len() {
            let mut missing = log.clone();
            let line = missing.remove(i);
            assert_ne!(replay(&graphical, &fail, &missing), Ok(true), "{line}");
        }
        for forbidden in [
            "11.000  init  boot: cannot show recovery log, use Ctrl+Alt+F12",
            "11.000  init  boot: rescue in place (drained)",
            "11.000  init  boot: rescue storage Healthy",
            "11.000  kurafsd  rescue: pool on blk0 at commit 13, read-only",
            "11.000  rescued  rescue for BadSystemConfig, access Admitted",
            "11.000  console1  attached 1",
        ] {
            let mut extra = log.clone();
            extra.push(forbidden);
            assert!(replay(&graphical, &fail, &extra).is_err(), "{forbidden}");
        }
        let charge = log.iter().position(|s| s.contains("still holds")).unwrap();
        let exact = log[charge];
        for (from, to) in [
            ("init", "supervisor"),
            ("kurafsd", "dispd"),
            ("0 processes", "1 processes"),
            ("0 threads", "1 threads"),
            ("256 frames", "257 frames"),
            ("28672", "32768"),
        ] {
            let unexpected = exact.replace(from, to);
            let mut altered = log.clone();
            altered[charge] = &unexpected;
            assert!(replay(&normal, &fail, &altered).is_err(), "{unexpected}");
        }
        for position in [0, charge + 1] {
            let mut extra = log.clone();
            extra.insert(position, exact);
            assert!(replay(&normal, &fail, &extra).is_err());
        }
        log.insert(
            0,
            "0.001  init  boot: restart holding Shift to open the recovery menu \
            (the storage service did not stop in time)",
        );
        assert!(replay(&graphical, &fail, &log).is_err());
    }
}
