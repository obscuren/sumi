//! Select one launch profile before building any guest images. The legacy
//! display stays attached even with a GPU, for firmware, panic and recovery.
use crate::guest::Guest;
use std::{process::Command, sync::OnceLock};
mod check;
pub use check::{run_check, sample};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Gpu {
    #[default]
    Auto,
    Virtio,
    Bochs,
    Vga,
}
impl Gpu {
    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "auto" => Ok(Self::Auto),
            "virtio" => Ok(Self::Virtio),
            "bochs" => Ok(Self::Bochs),
            "vga" => Ok(Self::Vga),
            _ => Err(format!(
                "invalid GPU {name:?}, expected auto, virtio, bochs or vga"
            )),
        }
    }
}

#[derive(Default)]
struct Profile {
    stress: Option<String>,
    gpu: Gpu,
    cursor: bool,
    check: bool,
    fault: Option<Fault>,
}
#[derive(Clone, Copy)]
enum Fault {
    Driver(sumi_proto::scanout::fault::Fault),
    NoRebind,
    Exhaust,
    Delay,
    Disconnect,
    Rollback,
    RefuseCursor,
}
static PROFILE: OnceLock<Profile> = OnceLock::new();
fn profile() -> &'static Profile {
    PROFILE.get_or_init(Profile::default)
}

pub fn stress_case() -> Option<&'static str> {
    profile().stress.as_deref()
}

// Only an explicit fixture launch can replace the desktop walkthrough.
// The same selection controls the guest's fault configuration.
fn stress_for(args: &[String], requested: Option<String>) -> Option<String> {
    requested.filter(|_| {
        args.first().is_some_and(|s| s == "desktop")
            && args.iter().any(|s| s == "--headless")
            && !args.iter().any(|s| {
                matches!(
                    s.as_str(),
                    "--login" | "--control" | "--terminal" | "--faults"
                )
            })
    })
}
pub fn inject_driver() -> bool {
    matches!(
        profile().fault,
        Some(Fault::Driver(_) | Fault::NoRebind | Fault::Exhaust)
    )
}
pub fn checking() -> bool {
    profile().check
}

// Called with the resolved GPU. With VirtIO, auto (or unset) selects the
// cursor plane; software keeps the pointer in the frames.
fn cursor_requested(gpu: Gpu, value: Option<&str>, case: Option<&str>) -> Result<bool, String> {
    let virtio = gpu == Gpu::Virtio;
    let hardware = match value {
        None | Some("auto") => virtio,
        Some("software") => false,
        Some("hardware") if virtio => true,
        Some("hardware") => {
            return Err("SUMI_CURSOR=hardware requires --gpu virtio or auto".into());
        }
        Some(_) => return Err("SUMI_CURSOR expects auto, software or hardware".into()),
    };
    if matches!(case, Some("cursor" | "cursor-fallback")) && !hardware {
        return Err(
            "cursor checks require the cursor plane: VirtIO without SUMI_CURSOR=software".into(),
        );
    }
    Ok(hardware)
}
pub fn cursor_plane() -> bool {
    profile().cursor
}

// Since 1.5.5, auto and an omitted --gpu select VirtIO on both guests.
// bochs and x86 vga stay available by name.
fn resolve(gpu: Gpu) -> Gpu {
    match gpu {
        Gpu::Auto => Gpu::Virtio,
        explicit => explicit,
    }
}

pub fn select(requested: Gpu, selected: Option<Guest>, args: &[String]) -> Result<(), String> {
    let gpu = resolve(requested);
    let guest = || selected.map_or_else(Guest::native, Ok);
    let needs_arm = match args.first().map(String::as_str) {
        Some("hvf-check" | "kura-exchange" | "boot-check") => true,
        Some("test") => args.iter().any(|a| a == "--all-arch"),
        _ => false,
    };
    if gpu == Gpu::Vga && (needs_arm || guest()? == Guest::Arm) {
        return Err("--gpu vga requires --arch x86_64. ARM virt supports bochs and virtio".into());
    }
    // Fail before interactive startup or creation of a user disk.
    // Building an image alone must not require a local QEMU install.
    if args.first().is_some_and(|s| {
        matches!(
            s.as_str(),
            "run"
                | "gpu-check"
                | "desktop"
                | "applications-check"
                | "editor-check"
                | "open-check"
                | "elements-check"
                | "kokoro-check"
                | "starter-check"
                | "desktop-power"
                | "desktop-pressure"
                | "screenshot"
        )
    }) {
        preflight(guest()?, gpu)?;
    }
    let stress = stress_for(args, std::env::var("SUMI_GRAPHICS_STRESS").ok());
    let cursor = std::env::var_os("SUMI_CURSOR");
    let cursor = cursor_requested(
        gpu,
        cursor.as_ref().map(|s| s.to_str().unwrap_or("")),
        stress.as_deref(),
    )?;
    PROFILE
        .set(Profile {
            gpu,
            cursor,
            check: args.first().is_some_and(|s| s == "gpu-check"),
            fault: if gpu == Gpu::Virtio {
                match stress.as_deref() {
                    Some("power-stuck") => {
                        Some(Fault::Driver(sumi_proto::scanout::fault::Fault::Stuck))
                    }
                    Some("power-crash") => {
                        Some(Fault::Driver(sumi_proto::scanout::fault::Fault::Transfer))
                    }
                    Some("power-rebind") => Some(Fault::NoRebind),
                    Some("exhaust") => Some(Fault::Exhaust),
                    Some("disconnect") => Some(Fault::Disconnect),
                    Some("cursor-fallback") => Some(Fault::RefuseCursor),
                    Some("overlap") => Some(Fault::Delay),
                    Some("rollback") => Some(Fault::Rollback),
                    Some(name) => sumi_proto::scanout::fault::Fault::named(name).map(Fault::Driver),
                    _ => None,
                }
            } else {
                None
            },
            stress,
        })
        .map_err(|_| "GPU already selected".to_string())
}

pub(crate) fn preflight(guest: Guest, gpu: Gpu) -> Result<(), String> {
    let program = crate::qemu::emulator(guest);
    let list = Command::new(&program)
        .args(["-device", "help"])
        .output()
        .map_err(|e| format!("{} -device help: {e}", program.display()))?;
    if !list.status.success() {
        return Err(format!("{} -device help failed", program.display()));
    }
    let devices = String::from_utf8_lossy(&list.stdout);
    let boot = if guest == Guest::Arm || gpu == Gpu::Bochs {
        "bochs-display"
    } else {
        "VGA"
    };
    for name in std::iter::once(boot).chain((gpu == Gpu::Virtio).then_some("virtio-gpu-pci")) {
        let prefix = format!("name \"{name}\"");
        if !devices.lines().any(|line| line.starts_with(&prefix)) {
            return Err(format!(
                "requested {gpu:?} display for {} requires {name}, missing in {}{}",
                guest.name(),
                program.display(),
                if gpu == Gpu::Virtio {
                    ". Select --gpu bochs (or vga on x86_64) for the legacy display"
                } else {
                    ""
                }
            ));
        }
    }
    Ok(())
}

pub fn enabled() -> bool {
    profile().gpu == Gpu::Virtio
}

pub fn devices(cmd: &mut Command, guest: Guest) {
    add_devices(cmd, guest, profile().gpu);
}
fn add_devices(cmd: &mut Command, guest: Guest, gpu: Gpu) {
    let gpu = resolve(gpu);
    if guest == Guest::X86 {
        match gpu {
            Gpu::Vga => {
                cmd.args(["-vga", "std"]);
                return;
            }
            _ => {
                cmd.args(["-vga", "none"]);
            }
        }
    }
    // QEMU's first console is the desktop. Keep the firmware framebuffer
    // independently addressable even when the GPU driver is stopped.
    if gpu == Gpu::Virtio {
        cmd.args([
            "-device",
            "virtio-gpu-pci,id=scanout,addr=0x6,disable-legacy=on,rombar=0,max_outputs=1",
        ]);
    }
    if guest == Guest::Arm || gpu == Gpu::Bochs {
        cmd.args([
            "-device",
            if guest == Guest::Arm {
                "bochs-display,id=bootdisplay,addr=0x1"
            } else {
                "bochs-display,id=bootdisplay,addr=0x2"
            },
        ]);
    } else {
        cmd.args(["-device", "VGA,id=bootdisplay,addr=0x2"]);
    }
}

pub fn configure(path: &str, data: &mut Vec<u8>) -> Result<(), String> {
    let virtio = enabled();
    match path {
        "etc/drivers.conf" if virtio => {
            data.extend_from_slice(include_bytes!("../../user/conf/gpu.conf"))
        }
        "etc/services.conf" if virtio || checking() => {
            let conf = std::str::from_utf8(data).map_err(|e| e.to_string())?;
            *data = configure_display(conf, virtio, checking(), profile().fault, cursor_plane())?
                .into_bytes();
        }
        _ => (),
    }
    Ok(())
}

// Only extend the dispd section. Keep existing arguments (particularly
// graphical, which must stay first) and all other service views intact.
#[cfg(test)]
pub(crate) fn display_config(text: &str, virtio: bool, check: bool) -> Result<String, String> {
    configure_display(text, virtio, check, None, false)
}
fn configure_display(
    text: &str,
    virtio: bool,
    check: bool,
    fault: Option<Fault>,
    cursor: bool,
) -> Result<String, String> {
    let mut out = String::new();
    let mut display = false;
    let mut args = false;
    let mut bound = false;
    let driver;
    let extra = match (virtio, check) {
        (true, true) => "virtio-gpu scanout-check",
        (true, false) => match fault {
            Some(Fault::Driver(f)) => {
                driver = format!("virtio-gpu {}", f.name());
                &driver
            }
            Some(Fault::NoRebind) => "virtio-gpu fail-transfer no-rebind",
            Some(Fault::Exhaust) => "virtio-gpu fail-transfer exhaust-restarts",
            Some(Fault::Delay) => "virtio-gpu delay-scanout",
            Some(Fault::RefuseCursor) => "virtio-gpu refuse-cursor",
            Some(Fault::Rollback) => "virtio-gpu rollback-scanout",
            Some(Fault::Disconnect) => "virtio-gpu disconnect-scanout",
            None => "virtio-gpu",
        },
        (false, true) => "scanout-check",
        (false, false) => return Ok(text.to_owned()),
    };
    let with_cursor;
    let extra = if virtio && !check && cursor {
        with_cursor = format!("{extra} cursor-plane");
        &with_cursor
    } else {
        extra
    };
    for line in text.lines() {
        if line.starts_with('[') {
            display = line == "[service dispd]";
        }
        if display && line.starts_with("args = ") {
            args = true;
            out.push_str(line);
            out.push(' ');
            out.push_str(extra);
        } else if display && line.starts_with("ns = ") {
            if !args {
                out.push_str("args = ");
                out.push_str(extra);
                out.push('\n');
            }
            out.push_str(line);
            if virtio {
                out.push_str(" /dev/gpu0");
            }
            bound = true;
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    if !bound {
        return Err("GPU profile requires a display service".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(s: &str) -> Result<(Gpu, Vec<String>), String> {
        crate::guest::options(s.split_whitespace().map(str::to_owned))
            .map(|(_, gpu, args)| (gpu, args))
    }
    #[test]
    fn inherited_stress_cannot_replace_the_walkthrough_in_the_suite() {
        for name in ["bench", "mixed", "fail-stuck"] {
            let case = |line: &str| stress_for(&parse(line).unwrap().1, Some(name.to_string()));
            assert_eq!(
                case("desktop --headless --gpu virtio").as_deref(),
                Some(name)
            );
            for cmd in [
                "test --all-arch",
                "test --arch x86_64",
                "desktop",
                "desktop --headless --control",
                "desktop --headless --terminal",
                "desktop --headless --faults",
                "desktop --headless --login",
            ] {
                assert_eq!(case(cmd), None, "{cmd}");
            }
        }
    }

    #[test]
    fn selection() {
        assert_eq!(
            parse("desktop --gpu=virtio").unwrap(),
            (Gpu::Virtio, vec!["desktop".into()])
        );
        assert_eq!(parse("--gpu bochs --arch aarch64").unwrap().0, Gpu::Bochs);
        assert_eq!(parse("run --cmdline --gpu=vga").unwrap().0, Gpu::Auto);
        for bad in ["--gpu", "--gpu vga --gpu auto", "--gpu=3d"] {
            assert!(parse(bad).is_err());
        }
    }
    #[test]
    fn machine_profiles() {
        let args = |guest, gpu| {
            let mut cmd = Command::new("qemu");
            add_devices(&mut cmd, guest, gpu);
            cmd.get_args()
                .map(|s| s.to_str().unwrap())
                .collect::<Vec<_>>()
                .join(" ")
        };
        // auto and an omitted option launch VirtIO with the legacy boot head.
        assert_eq!(resolve(Gpu::Auto), Gpu::Virtio);
        for gpu in [Gpu::Virtio, Gpu::Bochs, Gpu::Vga] {
            assert_eq!(resolve(gpu), gpu);
        }
        assert_eq!(args(Guest::X86, Gpu::Auto), args(Guest::X86, Gpu::Virtio));
        assert_eq!(args(Guest::Arm, Gpu::Auto), args(Guest::Arm, Gpu::Virtio));
        assert_eq!(args(Guest::X86, Gpu::Vga), "-vga std");
        assert_eq!(
            args(Guest::Arm, Gpu::Bochs),
            "-device bochs-display,id=bootdisplay,addr=0x1"
        );
        assert!(args(Guest::X86, Gpu::Bochs).contains("bochs-display"));
        assert!(select(Gpu::Vga, Some(Guest::Arm), &[]).is_err());
        for (guest, boot) in [(Guest::X86, "VGA"), (Guest::Arm, "bochs-display")] {
            let launch = args(guest, Gpu::Virtio);
            assert!(launch.contains("virtio-gpu-pci,id=scanout,addr=0x6"));
            assert!(launch.contains(&format!("{boot},id=bootdisplay")));
            assert!(launch.find("scanout").unwrap() < launch.find("bootdisplay").unwrap());
        }
    }
    #[test]
    fn cursor_plane_follows_virtio_unless_software() {
        // select passes the resolved GPU, so auto arrives as VirtIO.
        let virtio = resolve(Gpu::Auto);
        for mode in [None, Some("auto"), Some("hardware")] {
            assert!(cursor_requested(virtio, mode, None).unwrap());
            assert!(cursor_requested(virtio, mode, Some("cursor")).unwrap());
        }
        assert!(!cursor_requested(virtio, Some("software"), None).unwrap());
        assert!(cursor_requested(virtio, Some("software"), Some("cursor-fallback")).is_err());
        for gpu in [Gpu::Bochs, Gpu::Vga] {
            for mode in [None, Some("auto"), Some("software")] {
                assert!(!cursor_requested(gpu, mode, None).unwrap());
                assert!(cursor_requested(gpu, mode, Some("cursor")).is_err());
            }
            assert!(cursor_requested(gpu, Some("hardware"), None).is_err());
        }
        for gpu in [Gpu::Virtio, Gpu::Bochs, Gpu::Vga] {
            assert!(cursor_requested(gpu, Some("hw"), None).is_err());
        }
        let conf = "[service dispd]\nargs = graphical\nns = /boot\n[service example]\nargs = foo\nns = /boot\n";
        let selected = configure_display(conf, true, false, None, true).unwrap();
        assert_eq!(
            selected,
            conf.replacen("graphical", "graphical virtio-gpu cursor-plane", 1)
                .replacen("/boot", "/boot /dev/gpu0", 1)
        );
        assert!(
            !configure_display(conf, true, true, None, true)
                .unwrap()
                .contains("cursor-plane")
        );
    }

    #[test]
    fn only_display_gets_scanout() {
        let text = "[service dispd]\nns = /boot\n[service other]\nns = /boot\n";
        let data = display_config(text, true, false).unwrap();
        assert_eq!(
            data,
            "[service dispd]\nargs = virtio-gpu\nns = /boot /dev/gpu0\n[service other]\nns = /boot\n"
        );
        assert_eq!(display_config(text, false, false).unwrap(), text);
        let dropped = configure_display(text, true, false, Some(Fault::Disconnect), false).unwrap();
        assert_eq!(dropped.matches("disconnect-scanout").count(), 1);
        assert!(dropped.contains("args = virtio-gpu disconnect-scanout\n"));
        assert!(!data.contains("disconnect-scanout"));
        for f in sumi_proto::scanout::fault::Fault::ALL {
            let fault = Some(Fault::Driver(f));
            let armed = configure_display(text, true, false, fault, false).unwrap();
            assert!(armed.contains(&format!("args = virtio-gpu {}\n", f.name())));
            assert_eq!(armed.matches(f.name()).count(), 1);
            assert_eq!(
                configure_display(text, false, false, fault, false).unwrap(),
                text
            );
            assert!(!data.contains(f.name()));
        }
        assert!(display_config("[service devd]\nns = /boot\n", true, false).is_err());
        let graphical = "[service dispd]\nargs = graphical\nns = /boot\n";
        assert!(
            display_config(graphical, true, false)
                .unwrap()
                .contains("args = graphical virtio-gpu\n")
        );
        assert!(
            !display_config(text, false, true)
                .unwrap()
                .contains("/dev/gpu0")
        );
    }
}
