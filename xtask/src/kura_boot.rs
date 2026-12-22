//! Run one KuraFS guest script without scheduling the full boot suite.
//! Each attempt retains its own disposable files. A multi-boot script reuses
//! its disk internally to check persistence, exactly as in the suite.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::guest::Guest;
use crate::image::{self, Ramdisk};
use crate::kura::RunMode;
use crate::qemu::{self, Step};
use crate::{Console, GRAPHICAL_CMDLINE, Place, boot_files, boot_parent, guest_test_lock};

mod system;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Case {
    NormalNoPool,
    GraphicalNoPool,
    GraphicalInstall,
    NoAccounts,
    BadSystem(Ramdisk),
    LateDrain(Ramdisk),
    FirstBoot,
    FirstBootCut,
    Export,
    ExportPool,
    LoginPersist,
    Recovery(Ramdisk),
    Shift(Ramdisk),
    Missing,
    OrdinaryMissing,
}

const CASES: &[(&str, Case)] = &[
    ("normal-nopool", Case::NormalNoPool),
    ("graphical-nopool", Case::GraphicalNoPool),
    ("graphical-install", Case::GraphicalInstall),
    ("normal-noaccounts", Case::NoAccounts),
    ("normal-badsystem", Case::BadSystem(Ramdisk::Normal)),
    ("graphical-badsystem", Case::BadSystem(Ramdisk::Graphical)),
    ("normal-latedrain", Case::LateDrain(Ramdisk::Normal)),
    ("graphical-latedrain", Case::LateDrain(Ramdisk::Graphical)),
    ("normal-firstboot", Case::FirstBoot),
    ("normal-firstboot-cut", Case::FirstBootCut),
    ("rescue-export", Case::Export),
    ("rescue-export-pool", Case::ExportPool),
    ("login-persist", Case::LoginPersist),
    ("console-recovery", Case::Recovery(Ramdisk::Normal)),
    ("graphical-recovery", Case::Recovery(Ramdisk::Graphical)),
    ("recovery-no-disk", Case::Missing),
    ("graphical-no-disk", Case::OrdinaryMissing),
    ("console-shift", Case::Shift(Ramdisk::Normal)),
    ("graphical-shift", Case::Shift(Ramdisk::Graphical)),
];

/// Share the selector with the manual qualification inventory.
pub(crate) fn names() -> impl Iterator<Item = &'static str> {
    CASES.iter().map(|(name, _)| *name)
}

/// Only profiles using the shipped console configuration resolve the
/// host time zone. Fixed test profiles must leave local settings alone.
pub(crate) fn uses_host_zone(name: &str) -> bool {
    CASES.iter().any(|&(id, case)| {
        id == name
            && image::config_files(case.ramdisk(), case == Case::GraphicalInstall)
                .contains(&("etc/console.conf", "user/conf/console.conf"))
    })
}

/// Only an exact script name is valid. In particular there is no disk path,
/// automatic batch, prefix selection or fallback to an interactive launch.
fn select(args: &[String]) -> Result<(&'static str, Case), String> {
    if let [name] = args
        && let Some(&case) = CASES.iter().find(|(candidate, _)| candidate == name)
    {
        return Ok(case);
    }
    let names = CASES.iter().map(|(name, _)| *name).collect::<Vec<_>>();
    Err(format!(
        "kura-boot expects exactly one of {}",
        names.join(", ")
    ))
}

impl Case {
    fn ramdisk(self) -> Ramdisk {
        match self {
            Self::GraphicalNoPool | Self::GraphicalInstall => Ramdisk::Graphical,
            Self::LoginPersist => Ramdisk::Login,
            Self::Recovery(profile)
            | Self::Shift(profile)
            | Self::BadSystem(profile)
            | Self::LateDrain(profile) => profile,
            Self::Missing | Self::OrdinaryMissing => Ramdisk::Graphical,
            Self::NormalNoPool
            | Self::NoAccounts
            | Self::FirstBoot
            | Self::FirstBootCut
            | Self::Export
            | Self::ExportPool => Ramdisk::Normal,
        }
    }

    fn check(self, place: &Place, image: &image::Image) -> Result<(), String> {
        match self {
            Self::NormalNoPool => crate::no_pool_boot_check(place, image, ""),
            Self::GraphicalNoPool => crate::no_pool_boot_check(place, image, GRAPHICAL_CMDLINE),
            Self::GraphicalInstall => graphical_install(place, image),
            Self::NoAccounts => crate::no_accounts_boot_check(place, image),
            Self::BadSystem(profile) => system::check(place, image, profile, system::Drain::Clean),
            Self::LateDrain(profile) => system::check(place, image, profile, system::Drain::Late),
            Self::FirstBoot => crate::first_boot_check(place, image),
            Self::FirstBootCut => crate::first_boot_cut_check(place, image),
            Self::Export => crate::rescue_export_boot_check(place, image),
            Self::ExportPool => crate::rescue_export_pool_boot_check(place, image),
            Self::LoginPersist => crate::login_persist_boot_check(place, image),
            Self::OrdinaryMissing => ordinary_missing(place, image),
            Self::Recovery(_) | Self::Shift(_) | Self::Missing => {
                requested_recovery(place, image, self)
            }
        }
    }
}

/// S07/S09. Retain the credential-free ordinary and recovery boot modules,
/// their exact read-only payload and an empty disposable target. This boot
/// proves discovery only. It never submits confirmation or continues an
/// interrupted installation. A stopped guest must have left the entire
/// target zero, including the partition table and any installer guard.
fn graphical_install(place: &Place, image: &image::Image) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt;
    const SIZE: u64 = 320 << 20;
    let path = place.root.join(&place.files.disk);
    let kit = path
        .parent()
        .ok_or("missing installation fixture directory")?;
    let media = image.install_media(kit, Ramdisk::Graphical)?;
    image::assemble(place.root, image, GRAPHICAL_CMDLINE, None, &place.files)?;
    // No disk was ever prepared at this path, even briefly. In particular
    // do not truncate a local pool to simulate an unused installation disk.
    fs::File::options()
        .create_new(true)
        .mode(0o600)
        .write(true)
        .open(&path)
        .and_then(|f| f.set_len(SIZE))
        .map_err(|e| format!("cannot prepare {}: {e}", path.display()))?;
    let (_lock, selected) = RunMode::InstallMedia.attach(image.guest, &path, image.sys())?;
    let mut cmd = qemu::recovery_check(place.root, &place.files, None);
    qemu::attach_run_disks(&mut cmd, image.guest, selected, Some(&media))?;

    let steps = [
        Step::Expect {
            tag: "init",
            text: "boot: explicit recovery",
        },
        Step::Expect {
            tag: "init",
            text: "boot: rescue (Asked)",
        },
        Step::Seen {
            tag: "devd",
            text: "virtio-blk1 → /dev/blk1",
        },
        Step::Seen {
            tag: "kurafsd",
            text: "rescue admission: no source writes or flushes attempted",
        },
        Step::Seen {
            tag: "init",
            text: "boot: rescue storage Blank",
        },
        crate::RECOVERY_CONSOLE_ATTACHED,
        crate::RESCUED_TOLD,
    ];
    let mut fail = crate::normal_nopool_fail_on();
    fail.extend([
        ("init", "boot: normal storage"),
        ("init", "boot: Shift"),
        ("kurafsd", "serving /sys"),
        ("kurafsd", "rescue: no export disk"),
    ]);
    let result = qemu::run_until(
        cmd,
        &steps,
        &fail,
        false,
        crate::rescue_timeout(&steps),
        None,
        &place.console,
    );
    if fs::metadata(&path).map_err(|e| e.to_string())?.len() != SIZE
        || !crate::kura::all_zero(&path)?
    {
        return Err("installation discovery changed the target".into());
    }
    result
}

/// Leave the fixture disk in place as a decoy. The ordinary first stage
/// requires the source. Its failed start must lead to teardown and a fresh
/// device probe before the independent console can report the missing disk.
fn ordinary_missing(place: &Place, image: &image::Image) -> Result<(), String> {
    image::assemble(place.root, image, GRAPHICAL_CMDLINE, None, &place.files)?;
    let source = place.root.join(&place.files.disk).with_extension("absent");
    let (_lock, selected) = RunMode::Ordinary.attach(image.guest, &source, image.sys())?;
    if selected.is_some() {
        return Err("ordinary boot unexpectedly selected a source".into());
    }
    let mut fail = crate::normal_nopool_fail_on();
    fail.push(("init", "boot: explicit recovery"));
    let steps = [
        Step::ExpectFailure {
            tag: "init",
            text: "cannot start kurafsd: /dev/blk0 not bound after 5 s",
        },
        Step::ExpectFailure {
            tag: "init",
            text: "kurafsd crashed (not started); restart 1 of 5 in 100 ms",
        },
        Step::Expect {
            tag: "init",
            text: "boot: rescue (ServiceFailed)",
        },
        Step::Expect {
            tag: "init",
            text: "boot: stopping the normal start",
        },
        Step::Expect {
            tag: "init",
            text: "boot: rescue in place (no device)",
        },
        crate::KURAFSD_NO_EXPORT,
        crate::RECOVERY_CONSOLE_ATTACHED,
        Step::Seen {
            tag: "init",
            text: "boot: rescue storage NoDevice",
        },
        Step::Seen {
            tag: "init",
            text: "rescue for ServiceFailed, access Unavailable",
        },
        Step::Seen {
            tag: "rescued",
            text: "rescue for ServiceFailed, access Unavailable",
        },
        Step::Seen {
            tag: "dispd",
            text: "front 1 matches its buffer",
        },
    ];
    let result = qemu::run_until(
        qemu::recovery_check(place.root, &place.files, selected),
        &steps,
        &fail,
        false,
        crate::rescue_timeout(&steps),
        None,
        &place.console,
    );
    if source.try_exists().map_err(|e| e.to_string())? {
        return Err("ordinary boot created the missing source".into());
    }
    result
}

/// Neither a successful handoff nor an unchanged disk alone proves direct
/// entry. Require both, and fail if init even tries the normal boot decision.
/// The byte comparison cannot detect a refused write or an empty flush.
fn requested_recovery(place: &Place, image: &image::Image, case: Case) -> Result<(), String> {
    let graphical = case.ramdisk() == Ramdisk::Graphical;
    let missing = case == Case::Missing;
    let shift = matches!(case, Case::Shift(_));
    let args = if graphical { GRAPHICAL_CMDLINE } else { "" };
    image::assemble(place.root, image, args, None, &place.files)?;
    let disk = place.root.join(&place.files.disk);
    // Keep the prepared fixture as a decoy on the absent-device check.
    // Falling back to the usual test path would incorrectly find a pool.
    let source = if missing {
        disk.with_extension("absent")
    } else {
        disk
    };
    let read = || fs::read(&source).map_err(|e| format!("{}: {e}", source.display()));
    // Shift can only protect the guest phase. The ordinary launcher is
    // allowed to refresh first. Explicit recovery protects both phases.
    let mode = if shift {
        RunMode::Ordinary
    } else {
        RunMode::Recovery
    };
    let mut before = (!shift && !missing).then(read).transpose()?;
    let (_lock, selected) = mode.attach(image.guest, &source, image.sys())?;
    if selected.is_some() == missing {
        return Err("unexpected recovery source selection".into());
    }
    let mut cmd = qemu::recovery_check(place.root, &place.files, selected);
    let mut steps = Vec::new();
    let mut fail = crate::normal_nopool_fail_on();
    let mut monitor = None;
    if shift {
        before = Some(read()?);
        let socket = source.with_file_name(crate::MONITOR_SOCKET);
        cmd.args([
            "-monitor",
            &format!("unix:{},server,nowait", socket.display()),
        ]);
        monitor = Some(socket);
        // The driver discards pre-attach events. Hold through the 1.5 s
        // sample window and require the answer from init's actual request.
        steps.extend([
            Step::Expect {
                tag: "dispd",
                text: "keyboard open",
            },
            Step::Monitor("sendkey shift 3000"),
            Step::Expect {
                tag: "init",
                text: "boot: Shift held",
            },
        ]);
        fail.retain(|&line| line != ("init", "boot: Shift held"));
        fail.push(("init", "boot: explicit recovery"));
    } else {
        steps.push(Step::Expect {
            tag: "init",
            text: "boot: explicit recovery",
        });
        fail.push(("init", "boot: Shift"));
    }
    steps.extend([
        Step::Expect {
            tag: "init",
            text: "boot: rescue (Asked)",
        },
        crate::KURAFSD_NO_EXPORT,
        crate::RECOVERY_CONSOLE_ATTACHED,
    ]);
    let report = if missing {
        steps.push(Step::Seen {
            tag: "init",
            text: "boot: rescue storage NoDevice",
        });
        "rescue for NoDevice, access Unavailable"
    } else {
        steps.push(Step::Seen {
            tag: "kurafsd",
            text: "rescue admission: no source writes or flushes attempted",
        });
        steps.push(Step::Seen {
            tag: "kurafsd",
            text: "rescue: pool on blk0 at commit",
        });
        "rescue for Asked, access Admitted"
    };
    steps.push(Step::Seen {
        tag: "init",
        text: report,
    });
    steps.push(Step::Seen {
        tag: "rescued",
        text: report,
    });
    if graphical {
        steps.push(Step::Seen {
            tag: "dispd",
            text: "front 1 matches its buffer",
        });
    }
    fail.extend([
        ("init", "boot: normal storage"),
        ("init", "boot: stopping the normal start"),
        ("kurafsd", "serving /sys"),
    ]);
    // The automatic fallback's fail list rejects a pool. This fixture
    // deliberately has one, opened by the read-only storage service.
    fail.retain(|&line| line != ("kurafsd", "pool on blk0 at commit"));
    let outcome = qemu::run_until(
        cmd,
        &steps,
        &fail,
        false,
        crate::rescue_timeout(&steps),
        monitor.as_deref(),
        &place.console,
    );
    if let Some(before) = before {
        if read()? != before {
            return Err("recovery changed source bytes".into());
        }
    } else if source.try_exists().map_err(|e| e.to_string())? {
        return Err("recovery created the missing source".into());
    }
    outcome
}

/// The test disk guards in `kura` require paths under the guest's boot parent.
/// Walk that fixed path one directory at a time so an existing symlink cannot
/// redirect creation through a different tree. Reserve a new private directory
/// atomically, even after a cut left the previous run's files in place.
fn fresh_name(root: &Path, guest: Guest) -> Result<String, String> {
    let mut parent = root.to_path_buf();
    for component in Path::new(boot_parent(guest)) {
        parent.push(component);
        match fs::create_dir(&parent) {
            Ok(()) => {}
            Err(e)
                if e.kind() == std::io::ErrorKind::AlreadyExists
                    && parent.symlink_metadata().is_ok_and(|m| m.is_dir()) => {}
            Err(e) => return Err(format!("cannot prepare {}: {e}", parent.display())),
        }
    }
    // Keep names short for QEMU's Unix monitor socket. Preserve both failed
    // and successful attempts for inspection until the operator removes them.
    let dir = tempfile::Builder::new()
        .prefix("kura-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(&parent)
        .map_err(|e| format!("cannot reserve a boot under {}: {e}", parent.display()))?
        .keep();
    dir.file_name()
        .and_then(|name| name.to_str())
        .map(String::from)
        .ok_or_else(|| format!("invalid boot directory {}", dir.display()))
}

/// Reserve the same private, symlink-free output layout for an interactive
/// install disk. No existing image or caller-supplied path can be selected.
pub(super) fn media_dir(root: &Path, guest: Guest) -> Result<std::path::PathBuf, String> {
    Ok(root.join(boot_parent(guest)).join(fresh_name(root, guest)?))
}

/// Run one headless check after parsing the global guest options. Refuse bad
/// arguments before creating any files. Hold the suite's guest lock across
/// build and execution because the compiled kernel path is shared.
pub(super) fn run(root: &Path, guest: Guest, args: &[String]) -> Result<(), String> {
    let dir = prepare(root, guest, args)?;
    run_in(root, guest, args, &dir, Console::live())
}

/// Reserve a fresh directory even when resuming an interrupted check.
/// The observer never supplies a disk, directory or alternate script.
fn prepare(root: &Path, guest: Guest, args: &[String]) -> Result<String, String> {
    select(args)?;
    fresh_name(root, guest)
}

pub(crate) fn record(
    root: &Path,
    guest: Guest,
    name: &'static str,
    log: &fs::File,
    cpu: &str,
) -> Result<(), String> {
    let args = [name.to_owned()];
    let dir = prepare(root, guest, &args)?;
    let path = root.join(boot_parent(guest)).join(&dir);
    let trace = std::sync::Arc::new(crate::runner::qualification::BootTrace::new(
        path, name, log, cpu,
    )?);
    run_in(root, guest, &args, &dir, Console::recording(trace.clone()))?;
    trace.finish()
}

fn run_in(
    root: &Path,
    guest: Guest,
    args: &[String],
    dir: &str,
    console: Console,
) -> Result<(), String> {
    let (name, case) = select(args)?;
    println!(
        "xtask: {name} for {} in {}/{dir}",
        guest.name(),
        boot_parent(guest)
    );
    let _lock = guest_test_lock(root, guest)?;
    // The install fixture uses a real desktop, with no prepared system
    // disk and no host credentials. Keep all other test builds minimal.
    let install = case == Case::GraphicalInstall;
    let mut image = if install {
        image::installation_fixture(root, guest, &root.join(boot_parent(guest)).join(dir))?
    } else {
        image::test_image(root, guest, case.ramdisk())?
    };
    if matches!(case, Case::Recovery(_) | Case::Missing) {
        image.request_recovery()?;
    }
    let place = Place {
        root,
        files: if install {
            crate::boot_paths(root, dir, guest)?
        } else {
            boot_files(root, dir, &image)?
        },
        console,
    };
    // Keep an exact second-disk fixture alongside this build for S08.
    // The entry check itself must still exercise the missing blk1 path.
    if case == Case::Recovery(Ramdisk::Graphical) {
        image.install_media(&root.join(boot_parent(guest)).join(dir), case.ramdisk())?;
    }
    case.check(&place, &image)
        .map_err(|e| format!("{name} failed for {}: {e}", guest.name()))?;
    println!("xtask: {name} passed for {}", guest.name());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_write_fails_every_recovery_boot_even_if_a_retry_succeeds() {
        let admitted = "  2.200  kurafsd  rescue admission: no source writes or flushes attempted";
        let refused = "  2.100  kurafsd  rescue admission: source write or flush refused";
        let late = "  2.120  kurafsd  rescue close: source write or flush refused";
        let steps = [Step::Await {
            tag: "kurafsd",
            text: "rescue admission: no source writes or flushes attempted",
        }];
        // Explicit and Shift boots inherit the no-pool list. The export
        // checks derive from different lists for blank and populated media.
        for fail in [
            crate::normal_nopool_fail_on(),
            system::fail_on(system::Drain::Clean),
            crate::rescue_export_fail_on(),
            crate::normal_noaccounts_fail_on(),
            crate::rescue_export_pool_fail_on(),
        ] {
            assert_eq!(qemu::replay(&steps, &fail, &[admitted]), Ok(true));
            assert!(qemu::replay(&steps, &fail, &[refused, admitted]).is_err());
            assert!(qemu::replay(&steps, &fail, &[late, admitted]).is_err());
        }
    }
    use crate::accounts::{Source, source};
    use crate::guest;

    #[test]
    fn selects_one_script_and_its_test_image_on_each_guest() {
        let expected = [
            ("normal-nopool", Case::NormalNoPool, Ramdisk::Normal),
            (
                "graphical-install",
                Case::GraphicalInstall,
                Ramdisk::Graphical,
            ),
            (
                "graphical-nopool",
                Case::GraphicalNoPool,
                Ramdisk::Graphical,
            ),
            ("normal-noaccounts", Case::NoAccounts, Ramdisk::Normal),
            (
                "normal-badsystem",
                Case::BadSystem(Ramdisk::Normal),
                Ramdisk::Normal,
            ),
            (
                "graphical-badsystem",
                Case::BadSystem(Ramdisk::Graphical),
                Ramdisk::Graphical,
            ),
            (
                "normal-latedrain",
                Case::LateDrain(Ramdisk::Normal),
                Ramdisk::Normal,
            ),
            (
                "graphical-latedrain",
                Case::LateDrain(Ramdisk::Graphical),
                Ramdisk::Graphical,
            ),
            ("normal-firstboot", Case::FirstBoot, Ramdisk::Normal),
            ("normal-firstboot-cut", Case::FirstBootCut, Ramdisk::Normal),
            ("rescue-export", Case::Export, Ramdisk::Normal),
            ("rescue-export-pool", Case::ExportPool, Ramdisk::Normal),
            ("login-persist", Case::LoginPersist, Ramdisk::Login),
            (
                "console-recovery",
                Case::Recovery(Ramdisk::Normal),
                Ramdisk::Normal,
            ),
            (
                "graphical-recovery",
                Case::Recovery(Ramdisk::Graphical),
                Ramdisk::Graphical,
            ),
            ("recovery-no-disk", Case::Missing, Ramdisk::Graphical),
            (
                "graphical-no-disk",
                Case::OrdinaryMissing,
                Ramdisk::Graphical,
            ),
            (
                "console-shift",
                Case::Shift(Ramdisk::Normal),
                Ramdisk::Normal,
            ),
            (
                "graphical-shift",
                Case::Shift(Ramdisk::Graphical),
                Ramdisk::Graphical,
            ),
        ];
        assert_eq!(CASES.len(), expected.len());
        for guest in [Guest::X86, Guest::Arm] {
            for (name, script, image) in expected {
                let args = ["kura-boot", name, "--arch", guest.name()];
                let (arch, _, rest) = guest::options(args.into_iter().map(String::from)).unwrap();
                assert_eq!(arch, Some(guest));
                let selected = select(&rest[1..]).unwrap();
                assert_eq!(selected, (name, script));
                assert_eq!(script.ramdisk(), image);
                assert!(matches!(
                    source(image, false),
                    Source::RootOnly | Source::Test | Source::GraphicalTest
                ));
            }
        }
    }

    #[test]
    fn refuses_missing_unknown_and_multiple_cases_or_disk_options() {
        for args in [
            "",
            "all",
            "normal",
            "normal-firstboot normal-firstboot-cut",
            "../normal-nopool",
            "normal-nopool --run",
            "login-persist target/sumi/run-disk.img",
            "rescue-export --disk /tmp/export.img",
            "rescue-export-pool --all-arch",
            "normal-noaccounts --jobs 2",
            "normal-badsystem --disk /tmp/disk.img",
            "graphical-badsystem --run",
            "normal-latedrain --disk /tmp/disk.img",
            "graphical-latedrain --run",
        ] {
            let args: Vec<_> = args.split_whitespace().map(String::from).collect();
            assert!(select(&args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn reruns_keep_separate_disks_under_the_selected_guest() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        for guest in [Guest::X86, Guest::Arm] {
            let parent = root.join(boot_parent(guest));
            let first = fresh_name(root, guest).unwrap();
            let mode = parent.join(&first).metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "boot files must stay private");
            let disk = parent.join(&first).join("disk.img");
            fs::write(&disk, b"prior attempt").unwrap();
            let next = fresh_name(root, guest).unwrap();
            assert_ne!(first, next);
            assert_eq!(Path::new(&next).components().count(), 1);
            assert!(parent.join(&next).read_dir().unwrap().next().is_none());
            assert_eq!(fs::read(disk).unwrap(), b"prior attempt");
        }
    }

    #[test]
    fn refuses_redirected_boot_directories_before_creating_a_fixture() {
        for (guest, link) in [
            (Guest::X86, "target"),
            (Guest::X86, "target/sumi"),
            (Guest::X86, boot_parent(Guest::X86)),
            (Guest::Arm, boot_parent(Guest::Arm)),
        ] {
            let scratch = tempfile::tempdir().unwrap();
            let root = scratch.path();
            let link = root.join(link);
            let outside = root.join("other");
            fs::create_dir(&outside).unwrap();
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert!(fresh_name(root, guest).is_err());
            assert!(outside.read_dir().unwrap().next().is_none());
        }
    }
}
