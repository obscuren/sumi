//! Observe the media used by each individual launch, including a second
//! boot after a simulated cut. Never serialize the guest transcript, a
//! typed key, a monitor argument or a matcher containing expected text.
use super::preflight::{directories, regular};
use crate::qemu::Step;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

type Hashes = BTreeMap<&'static str, String>;

pub(crate) struct BootTrace {
    dir: PathBuf,
    log: File,
    case: &'static str,
    cpu: String,
    unchanged: bool,
    check_pool: bool,
    boots: AtomicUsize,
}

fn step_kind(step: &Step<'_>) -> &'static str {
    match step {
        Step::Monitor(_) => "monitor",
        Step::Secret(_) | Step::Type(_) => "input-redacted",
        Step::Screendump { .. } => "pixels",
        Step::Pause(_) | Step::Within(_) | Step::NotWithin(_) => "time",
        Step::Ends { .. } => "exit",
        Step::ExpectFailure { .. } => "expected-failure",
        Step::Forbid { .. } | Step::Allow { .. } => "guard",
        _ => "expect",
    }
}

/// Read from an already checked descriptor so the reader cannot interpret
/// the path as an option or print a workspace path into evidence.
fn sha256(path: &Path) -> Result<String, String> {
    let out = Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .stdin(regular(path)?)
        .output()
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout);
    let hash = text.split_whitespace().next().unwrap_or_default();
    if !out.status.success() || hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("independent image digest failed".into());
    }
    Ok(hash.into())
}

impl BootTrace {
    pub(crate) fn new(
        dir: PathBuf,
        name: &'static str,
        mut log: &File,
        cpu: &str,
    ) -> Result<Self, String> {
        let id = dir
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("missing fixture name")?;
        writeln!(log, "fixture={id} origin=fresh-disposable").map_err(|e| e.to_string())?;
        Ok(Self {
            dir,
            log: log.try_clone().map_err(|e| e.to_string())?,
            case: name,
            cpu: cpu.into(),
            unchanged: matches!(
                name,
                "console-recovery"
                    | "graphical-recovery"
                    | "console-shift"
                    | "graphical-shift"
                    | "normal-nopool"
                    | "graphical-nopool"
                    | "recovery-no-disk"
                    | "graphical-no-disk"
                    | "graphical-install"
                    | "rescue-export"
            ),
            check_pool: matches!(
                name,
                "console-recovery"
                    | "graphical-recovery"
                    | "console-shift"
                    | "graphical-shift"
                    | "normal-firstboot"
                    | "normal-firstboot-cut"
                    | "login-persist"
            ),
            boots: AtomicUsize::new(0),
        })
    }

    fn capture(&self, phase: &str) -> Result<Hashes, String> {
        directories(&self.dir, Path::new("esp/boot"))?;
        let mut hashes = Hashes::new();
        for name in [
            "disk.img",
            "esp/boot/sumi.initrd",
            "esp/boot/sumi-kernel",
            "install.img",
            "export.img",
        ] {
            let path = self.dir.join(name);
            if matches!(name, "export.img" | "install.img")
                && path
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                continue;
            }
            let hash = sha256(&path)?;
            writeln!(&self.log, "{phase} {name} sha256={hash}").map_err(|e| e.to_string())?;
            hashes.insert(name, hash);
        }
        Ok(hashes)
    }

    /// Check the final arguments of every launch. In auto mode HVF can
    /// fail only at launch, leaving identical probes on either side.
    /// Never log the full command, which includes private fixture paths.
    fn check_launch(&self, cmd: &Command) -> Result<(), String> {
        let accel = match self.cpu.as_str() {
            "host" => "hvf",
            "max" => "tcg,thread=multi",
            _ => return Err("unknown guest CPU".into()),
        };
        let single = |option: &str, expected: &str| {
            let mut args = cmd.get_args();
            args.any(|arg| arg == option)
                && args.next().is_some_and(|arg| arg == expected)
                && !args.any(|arg| arg == option)
        };
        if !single("-cpu", &self.cpu) || !single("-accel", accel) {
            writeln!(&self.log, "launch refused due to CPU or accelerator change")
                .map_err(|e| e.to_string())?;
            return Err("guest launch differs from preflight".into());
        }
        writeln!(&self.log, "launch cpu={} accel={accel}", self.cpu).map_err(|e| e.to_string())
    }

    pub(crate) fn before(&self, script: &[Step<'_>], cmd: &Command) -> Result<Hashes, String> {
        self.check_launch(cmd)?;
        let kinds: Vec<_> = script.iter().map(step_kind).collect();
        writeln!(&self.log, "planned steps {}", kinds.join(" ")).map_err(|e| e.to_string())?;
        self.capture("before")
    }

    pub(crate) fn stopped(&self, before: Hashes, ok: bool) -> Result<(), String> {
        let after = self.capture("stopped")?;
        writeln!(&self.log, "script_passed={ok}").map_err(|e| e.to_string())?;
        self.compare(&before, &after)?;
        self.boots.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn compare(&self, before: &Hashes, after: &Hashes) -> Result<(), String> {
        // Both export scripts require an attached target. Only the monitor
        // medium-change script grows it. Discovery on a pool is read-only
        // with respect to the export target.
        if matches!(self.case, "rescue-export" | "rescue-export-pool")
            && !(before.contains_key("export.img") && after.contains_key("export.img"))
        {
            return Err("missing export disk observation".into());
        }
        for key in [
            "disk.img",
            "install.img",
            "export.img",
            "esp/boot/sumi.initrd",
            "esp/boot/sumi-kernel",
        ] {
            let protected = match key {
                "disk.img" => self.unchanged,
                "export.img" => self.case != "rescue-export",
                _ => true,
            };
            if protected && before.get(key) != after.get(key) {
                return Err("protected fixture changed".into());
            }
        }
        Ok(())
    }

    pub(crate) fn finish(&self) -> Result<(), String> {
        if self.boots.load(Ordering::Relaxed) == 0 {
            return Err("no stopped guest observations".into());
        }
        // This is the engine's checker. It supplements the independent
        // hashes and cannot stand in for an external semantic inspection.
        if self.check_pool {
            if !crate::kura::check_image(&self.dir.join("disk.img"))?.is_clean() {
                return Err("stopped pool check failed".into());
            }
            writeln!(&self.log, "stopped Kura check clean").map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_medium_change_script_may_resize_the_export_disk() {
        let log = tempfile::tempfile().unwrap();
        let before = Hashes::from([("export.img", "first".into())]);
        let after = Hashes::from([("export.img", "changed".into())]);
        for name in ["rescue-export-pool", "rescue-export"] {
            let trace = BootTrace::new("fixture".into(), name, &log, "max").unwrap();
            assert!(trace.compare(&before, &before).is_ok());
            assert_eq!(
                trace.compare(&before, &after).is_ok(),
                name == "rescue-export"
            );
            assert!(trace.compare(&before, &Hashes::new()).is_err());
        }
    }

    #[test]
    fn automatic_acceleration_cannot_switch_between_probes() {
        let log = tempfile::tempfile().unwrap();
        let trace = BootTrace::new("fixture".into(), "console-recovery", &log, "host").unwrap();
        let mut hvf = Command::new("never-started");
        hvf.args(["-cpu", "host", "-accel", "hvf"]);
        let mut fallback = Command::new("never-started");
        fallback.args(["-cpu", "max", "-accel", "tcg,thread=multi"]);
        // Only the middle probe fails. A post-run probe alone would miss this.
        trace.check_launch(&hvf).unwrap();
        assert_eq!(
            trace.before(&[], &fallback).unwrap_err(),
            "guest launch differs from preflight"
        );
        trace.check_launch(&hvf).unwrap();
        let mut mixed = Command::new("never-started");
        mixed.args(["-cpu", "host", "-accel", "tcg,thread=multi"]);
        assert!(trace.check_launch(&mixed).is_err());
        hvf.args(["-cpu", "max"]);
        assert!(trace.check_launch(&hvf).is_err());
    }

    #[test]
    fn step_evidence_does_not_format_arguments_or_matchers() {
        for step in [
            Step::Monitor("private"),
            Step::Secret(crate::qemu::Protected("private")),
            Step::Type("private"),
            Step::Expect {
                tag: "private",
                text: "private",
            },
        ] {
            assert!(!step_kind(&step).contains("private"));
        }
    }
}
