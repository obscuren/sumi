//! End-to-end pixel validation on a disposable disk, in the same display
//! service and guest image as the desktop walkthrough.
use crate::{
    MEASURE_RESOLUTION, MONITOR_SOCKET, boot_files,
    guest::Guest,
    image,
    qemu::{self, Step::*},
};
use std::{
    path::Path,
    process::{Command, ExitCode},
    time::Duration,
};

/// Total user + kernel CPU of just the spawned QEMU, not cargo or other
/// guests. ps need not be available for functional acceptance.
pub fn sample(pid: u32, line: &str) {
    if let Ok(o) = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "time="])
        .output()
        && o.status.success()
    {
        eprintln!(
            "xtask: QEMU CPU {} at {}",
            String::from_utf8_lossy(&o.stdout).trim(),
            qemu::strip_ansi(line).trim()
        );
    }
}

pub fn run_check(root: &Path, guest: Guest, large: bool) -> Result<ExitCode, String> {
    let _lock = crate::guest_test_lock(root, guest)?;
    let image = image::test_image(root, guest, image::Ramdisk::Desktop)?;
    let files = boot_files(root, "gpu-check", &image)?;
    let resolution = large.then_some(MEASURE_RESOLUTION);
    image::assemble(root, &image, "", resolution, &files)?;
    let dir = root.join(files.esp.parent().unwrap());
    let monitor = dir.join(MONITOR_SOCKET);
    let mut cmd = qemu::headless_command(root, &files, qemu::CORES);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    let stamp = crate::kura::now_ns();
    let paths = [
        "patch",
        "mode",
        "restore",
        "fallback",
        "recovered",
        "cleared",
    ]
    .map(|s| dir.join(format!("{stamp}-{s}.ppm")));
    let shots: [_; 6] = std::array::from_fn(|i| {
        let head = if matches!(i, 3 | 5) {
            " bootdisplay"
        } else {
            ""
        };
        format!("screendump {}{head}", paths[i].display())
    });
    let mut script = vec![
        Expect {
            tag: "dispd",
            text: "scanout patch ready",
        },
        Monitor(&shots[0]),
    ];
    if super::enabled() {
        script.extend([
            Expect {
                tag: "dispd",
                text: "scanout 640x480 ready",
            },
            Monitor(&shots[1]),
            Expect {
                tag: "dispd",
                text: "scanout cursor and restore ready",
            },
            Monitor(&shots[2]),
            Expect {
                tag: "dispd",
                text: "scanout fallback ready",
            },
            Monitor(&shots[3]),
            Expect {
                tag: "dispd",
                text: "scanout recovered",
            },
            Monitor(&shots[4]),
            Monitor(&shots[5]),
        ]);
    }
    script.push(Expect {
        tag: "dispd",
        text: "scanout check passed",
    });
    qemu::run_until(
        cmd,
        &script,
        &crate::fail_on(&[("dispd", "scanout check failed"), ("devd", "gpu crashed")]),
        false,
        Duration::from_secs(120),
        Some(&monitor),
        &qemu::Console::live(),
    )?;
    for (i, p) in paths.iter().enumerate() {
        if i != 0 && !super::enabled() {
            break;
        }
        let bytes = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
        let (w, h, pixels) = qemu::ppm(&bytes)?;
        let expected = if i == 1 {
            (640, 480)
        } else if large {
            (1920, 1200)
        } else {
            (1280, 800)
        };
        if (w, h) != expected || pixels.len() != w * h * 3 {
            return Err(format!(
                "{}: expected {expected:?}, got {w}x{h}",
                p.display()
            ));
        }
        for (index, rgb) in pixels.as_chunks::<3>().0.iter().copied().enumerate() {
            let (x, y) = (index % w, index / w);
            let want = if matches!(i, 1 | 5) {
                [0, 0, 0]
            } else if x >= w - 93 && y >= h - 61 {
                [229, 53, 71]
            } else {
                [17, 34, 51]
            };
            if rgb != want {
                return Err(format!(
                    "{}: pixel {x},{y} {rgb:?}, expected {want:?}",
                    p.display()
                ));
            }
        }
        println!("xtask: checked {w}x{h} pixels in {}", p.display());
    }
    check_panic(root, guest, stamp)?;
    Ok(ExitCode::SUCCESS)
}

/// Trigger the existing deliberate panic in a second disposable guest. The
/// GPU is attached but no driver exists to service it in this boot.
fn check_panic(root: &Path, guest: Guest, stamp: u64) -> Result<(), String> {
    let args = format!(
        "ktest={} {} sumi.panic=halt",
        crate::PANIC_PAGE_TEST,
        crate::PANIC_TEST_WAIT
    );
    let dir = root.join(crate::boot_parent(guest)).join("gpu-panic");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut cmd = match guest {
        Guest::X86 => {
            let img = image::compile(root, true, image::Ramdisk::Normal)?;
            let files = boot_files(root, "gpu-panic", &img)?;
            image::assemble(root, &img, &args, None, &files)?;
            qemu::headless_command(root, &files, qemu::CORES)
        }
        Guest::Arm => {
            let (fixtures, initrd) = image::arm_ktest(root)?;
            let esp = crate::arm_boot::build_kernel(root, &dir, false, Some(&fixtures), false)?;
            image::write_initrd(&esp, &initrd)?;
            std::fs::write(
                esp.join("boot/limine/limine.conf"),
                image::limine_conf(&args, None),
            )
            .map_err(|e| e.to_string())?;
            let mut cmd = crate::arm_boot::machine(
                &dir,
                crate::arm_boot::launch_cpu(true)?,
                qemu::CORES,
                Some(crate::net::NetProfile::Check),
            )?;
            cmd.args(["-display", "none", "-no-reboot"]);
            cmd
        }
    };
    let socket = dir.join(MONITOR_SOCKET);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", socket.display()));
    let file = dir.join(format!("panic-{stamp}.ppm"));
    let head = if super::enabled() { " bootdisplay" } else { "" };
    let shot = format!("screendump {}{head}", file.display());
    qemu::run_until(
        cmd,
        &[
            Expect {
                tag: "pagetest",
                text: "record 3 of 3 before the panic",
            },
            Expect {
                tag: "panic",
                text: "page drawn, waiting for a key",
            },
            Monitor(&shot),
        ],
        &[],
        true,
        Duration::from_secs(90),
        Some(&socket),
        &qemu::Console::live(),
    )?;
    let data = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let (w, h, pixels) = qemu::ppm(&data)?;
    let count = |rgb: [u8; 3]| {
        pixels
            .as_chunks::<3>()
            .0
            .iter()
            .filter(|p| **p == rgb)
            .count()
    };
    // Require terminal and status-row backgrounds and the red Sumi seal.
    if count([0x32, 0x33, 0x32]) < w * h / 2
        || count([0xc9, 0xc8, 0xc3]) < w
        || count([0xb8, 0x43, 0x2e]) < 8
    {
        return Err(format!(
            "missing panic page pixels on the boot display {}",
            file.display()
        ));
    }
    println!("xtask: panic page verified on boot display {}x{}", w, h);
    Ok(())
}
