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

#[derive(Default, Copy, Clone)]
struct Profile {
    gpu: Gpu,
    check: bool,
}
static PROFILE: OnceLock<Profile> = OnceLock::new();
fn profile() -> Profile {
    PROFILE.get().copied().unwrap_or_default()
}
pub fn checking() -> bool {
    profile().check
}

pub fn select(gpu: Gpu, selected: Option<Guest>, args: &[String]) -> Result<(), String> {
    if gpu != Gpu::Auto {
        let guest = match selected {
            Some(g) => g,
            None => Guest::native()?,
        };
        let needs_arm = match args.first().map(String::as_str) {
            Some("hvf-check" | "kura-exchange" | "boot-check") => true,
            Some("test") => args.iter().any(|a| a == "--all-arch"),
            _ => false,
        };
        if gpu == Gpu::Vga && (guest == Guest::Arm || needs_arm) {
            return Err(
                "--gpu vga requires --arch x86_64. ARM virt supports bochs and virtio".into(),
            );
        }
        // Fail before interactive startup or creation of a user disk.
        // Building an image alone must not require a local QEMU install.
        if args.first().is_some_and(|s| {
            matches!(
                s.as_str(),
                "run"
                    | "gpu-check"
                    | "desktop"
                    | "desktop-power"
                    | "desktop-pressure"
                    | "screenshot"
            )
        }) {
            preflight(guest, gpu)?;
        }
    }
    PROFILE
        .set(Profile {
            gpu,
            check: args.first().is_some_and(|s| s == "gpu-check"),
        })
        .map_err(|_| "GPU already selected".to_string())
}

fn preflight(guest: Guest, gpu: Gpu) -> Result<(), String> {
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
                "requested {gpu:?} display for {} requires {name}, missing in {}",
                guest.name(),
                program.display()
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
    if guest == Guest::X86 {
        match gpu {
            Gpu::Auto => return,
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
            *data = display_config(conf, virtio, checking())?.into_bytes();
        }
        _ => (),
    }
    Ok(())
}

// Only extend the dispd section. Keep existing arguments (particularly
// graphical, which must stay first) and all other service views intact.
pub(crate) fn display_config(text: &str, virtio: bool, check: bool) -> Result<String, String> {
    let mut out = String::new();
    let mut display = false;
    let mut args = false;
    let mut bound = false;
    let extra = match (virtio, check) {
        (true, true) => "virtio-gpu scanout-check",
        (true, false) => "virtio-gpu",
        (false, true) => "scanout-check",
        (false, false) => return Ok(text.to_owned()),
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
        assert_eq!(args(Guest::X86, Gpu::Auto), "");
        assert_eq!(args(Guest::X86, Gpu::Vga), "-vga std");
        assert_eq!(args(Guest::Arm, Gpu::Auto), args(Guest::Arm, Gpu::Bochs));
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
    fn only_display_gets_scanout() {
        let text = "[service dispd]\nns = /boot\n[service other]\nns = /boot\n";
        let data = display_config(text, true, false).unwrap();
        assert_eq!(
            data,
            "[service dispd]\nargs = virtio-gpu\nns = /boot /dev/gpu0\n[service other]\nns = /boot\n"
        );
        assert_eq!(display_config(text, false, false).unwrap(), text);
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
