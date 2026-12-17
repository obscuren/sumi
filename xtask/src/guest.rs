//! Guest selection is independent of the architecture that compiled xtask.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Guest {
    X86,
    Arm,
}

impl Guest {
    fn parse(name: &str) -> Result<Self, String> {
        match name {
            "x86_64" | "amd64" => Ok(Self::X86),
            "aarch64" | "arm64" => Ok(Self::Arm),
            _ => Err(format!(
                "unsupported architecture {name:?}, use --arch x86_64 or --arch aarch64"
            )),
        }
    }

    /// Cargo also puts host proc macros and build scripts outside the target
    /// triple. Keep those, and the directory locks, per guest as well.
    pub fn cargo_dir(self, base: &str) -> std::path::PathBuf {
        match self {
            Self::X86 => base.into(),
            Self::Arm => std::path::Path::new("target/sumi/aarch64/cargo").join(
                base.strip_prefix("target/")
                    .expect("Cargo output under target/"),
            ),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::X86 => "x86_64",
            Self::Arm => "aarch64",
        }
    }

    pub fn elf(self) -> sumi_elf::Machine {
        match self {
            Self::X86 => sumi_elf::Machine::X86_64,
            Self::Arm => sumi_elf::Machine::Aarch64,
        }
    }
    pub fn interpreter(self) -> &'static str {
        match self {
            Self::X86 => sumi_abi::INTERP_PATH,
            Self::Arm => "/sys/lib/ld-musl-aarch64.so.1",
        }
    }
    pub fn layout(self, bytes: &[u8], kind: sumi_elf::layout::Kind) -> Result<(), String> {
        sumi_elf::layout::check_for(bytes, kind, self.interpreter(), self.elf())
    }

    pub fn check_static(self, path: &std::path::Path) -> Result<(), String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let (machine, interp) = match self {
            Self::X86 => (sumi_elf::Machine::X86_64, sumi_abi::INTERP_PATH),
            Self::Arm => (sumi_elf::Machine::Aarch64, "/sys/lib/ld-musl-aarch64.so.1"),
        };
        sumi_elf::layout::check_for(&bytes, sumi_elf::layout::Kind::Static, interp, machine)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let parsed = sumi_elf::parse_headers_for(&bytes, bytes.len() as u64, machine);
        // The login test deliberately ships a 300 MiB stack fixture.
        if path
            .file_name()
            .is_some_and(|name| name == "bigstack" || name == "stack_big")
        {
            if !matches!(parsed, Err(sumi_elf::ElfError::StackTooLarge { asked }) if asked == 300 << 20)
            {
                return Err(format!(
                    "{}: wrong outcome for oversized stack",
                    path.display()
                ));
            }
        } else {
            parsed.map_err(|e| format!("{}: {e}", path.display()))?;
        }
        Ok(())
    }

    pub fn machine(self) -> u16 {
        match self {
            Self::X86 => 62,
            Self::Arm => 183,
        }
    }

    pub fn kernel(self) -> &'static str {
        match self {
            Self::X86 => "x86_64-unknown-none",
            Self::Arm => "aarch64-unknown-none-softfloat",
        }
    }

    pub fn c_target(self) -> &'static str {
        match self {
            Self::X86 => crate::doctor::C_TARGET,
            Self::Arm => "aarch64-unknown-linux-musl",
        }
    }

    fn host(process: &str, translated: bool) -> Result<Self, String> {
        Self::parse(if translated && process == "x86_64" {
            "aarch64"
        } else {
            process
        })
    }

    pub fn native() -> Result<Self, String> {
        #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
        let translated = std::process::Command::new("/usr/sbin/sysctl")
            .args(["-n", "sysctl.proc_translated"])
            .output()
            .is_ok_and(|o| o.status.success() && o.stdout.trim_ascii() == b"1");
        #[cfg(not(all(target_os = "macos", target_arch = "x86_64")))]
        let translated = false;
        Self::host(std::env::consts::ARCH, translated)
    }
}

/// Remove only top-level options. Subcommand option values can themselves be flags.
pub fn options(
    mut args: impl Iterator<Item = String>,
) -> Result<(Option<Guest>, crate::gpu::Gpu, Vec<String>), String> {
    let mut gpu = None;
    let mut guest = None;
    let mut rest = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--gpu" || arg.starts_with("--gpu=") {
            if gpu.is_some() {
                return Err("--gpu specified twice".into());
            }
            let value = match arg.strip_prefix("--gpu=") {
                Some(v) => v.to_owned(),
                None => args.next().ok_or("--gpu needs auto, virtio, bochs or vga")?,
            };
            gpu = Some(crate::gpu::Gpu::parse(&value)?);
            continue;
        }
        let value = if arg == "--arch" {
            args.next().ok_or("--arch needs a value")?
        } else if let Some(value) = arg.strip_prefix("--arch=") {
            value.to_owned()
        } else {
            let takes = matches!(
                arg.as_str(),
                "--cmdline"
                    | "--cpu"
                    | "--after"
                    | "--timeout"
                    | "--from"
                    | "--cores"
                    | "--repeat"
                    | "--jobs"
            );
            rest.push(arg);
            if takes {
                rest.extend(args.next());
            }
            continue;
        };
        if guest.is_some() {
            return Err("--arch specified twice".into());
        }
        guest = Some(Guest::parse(&value)?);
    }
    if rest.is_empty() {
        rest.push("run".into());
    }
    Ok((guest, gpu.unwrap_or_default(), rest))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(args: &str) -> Result<(Option<Guest>, Vec<String>), String> {
        options(args.split_whitespace().map(str::to_owned)).map(|(guest, _, args)| (guest, args))
    }
    #[test]
    fn host_probe() {
        assert_eq!(Guest::host("x86_64", true), Ok(Guest::Arm));
        assert_eq!(Guest::host("x86_64", false), Ok(Guest::X86));
        assert_eq!(Guest::host("aarch64", false), Ok(Guest::Arm));
        assert!(Guest::host("other", false).is_err());
    }
    #[test]
    fn preserves_payloads() {
        assert_eq!(parse("").unwrap(), (None, vec!["run".into()]));
        assert_eq!(
            parse("--arch arm64").unwrap(),
            (Some(Guest::Arm), vec!["run".into()])
        );
        assert_eq!(
            parse("--arch=amd64 test --jobs 1"),
            parse("test --jobs 1 --arch x86_64")
        );
        assert_eq!(
            parse("run --cmdline --arch=x --arch aarch64").unwrap(),
            (
                Some(Guest::Arm),
                vec!["run".into(), "--cmdline".into(), "--arch=x".into()]
            )
        );
        for a in [
            "--arch",
            "--arch=",
            "--arch x86",
            "--arch arm64 --arch=aarch64",
        ] {
            assert!(parse(a).is_err(), "{a}");
        }
    }
}
