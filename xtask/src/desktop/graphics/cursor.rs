//! Observe the cursor plane independently of QEMU's cursor-free screendump.
//! Only enabled on the disposable, headless cursor fixtures.
use super::*;
use std::os::unix::fs::DirBuilderExt;
use std::process::{Child, Command, Stdio};

pub(super) fn steps<'a>(steps: &mut Vec<qemu::Step<'a>>, paths: &'a [PathBuf; 4], fallback: bool) {
    for (i, capture) in paths.iter().enumerate() {
        if i != 0 {
            steps.push(Monitor(
                ["", "mouse_move 30 16", "mouse_button 1", "mouse_button 0"][i],
            ));
            if i <= 2 || !fallback {
                steps.push(Expect {
                    tag: "dispd",
                    text: match i {
                        1 => "cursor plane move generation=",
                        2 if fallback => "cursor plane fallback",
                        _ => "cursor plane upload generation=",
                    },
                });
            }
        }
        if i == 1 {
            // Check QEMU's traced coordinates on both sides of an interval
            // in which no framebuffer or cursor backing may be transferred.
            steps.extend([
                Pause(250),
                Monitor("mouse_move 5 6"),
                Pause(250),
                Monitor("mouse_move -5 -6"),
            ]);
        }
        // Allow a separate host display refresh per shape. The observer
        // independently requires the complete press/release sequence.
        steps.extend([
            Pause(250),
            Screendump {
                capture,
                wait_for: None,
            },
        ]);
    }
    steps.push(Seen {
        tag: "dispd",
        text: "cursor plane hidden",
    });
}

pub(super) struct Observer {
    child: Option<Child>,
    dir: PathBuf,
}

impl Drop for Observer {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        for file in ["rfb", "trace", "keymaps"] {
            let _ = fs::remove_file(self.dir.join(file));
        }
        let _ = fs::remove_dir(&self.dir);
    }
}

impl Observer {
    pub(super) fn start(cmd: &mut Command, root: &Path, timeout: u64) -> Result<Self, String> {
        let dir = Path::new("/tmp").join(format!(
            "sumi-cursor-{}-{}",
            std::process::id(),
            crate::kura::now_ns()
        ));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| e.to_string())?;
        let mut observer = Self { dir, child: None };
        // The small local QEMU bundle can omit the VNC keyboard table.
        // Expose only keymaps from a host install, never its other firmware.
        for root in [
            "/opt/homebrew/share/qemu",
            "/usr/local/share/qemu",
            "/usr/share/qemu",
        ] {
            let keys = Path::new(root).join("keymaps");
            if keys.join("en-us").is_file() {
                std::os::unix::fs::symlink(keys, observer.dir.join("keymaps"))
                    .map_err(|e| e.to_string())?;
                cmd.arg("-L").arg(&observer.dir);
                break;
            }
        }
        let sock = observer.dir.join("rfb");
        cmd.arg("-vnc")
            .arg(format!("unix:{},display=scanout,head=0", sock.display()));
        cmd.args(["-trace", "enable=virtio_gpu_cmd_res_xfer_toh_2d"]);
        cmd.arg("-trace").arg(format!(
            "enable=virtio_gpu_update_cursor,file={}",
            observer.dir.join("trace").display()
        ));
        let mut probe = Command::new("python3");
        probe
            .arg("-B")
            .arg(root.join("xtask/scripts/cursor-report.py"))
            .arg(sock)
            .arg("--timeout")
            .arg(timeout.saturating_add(5).min(3600).to_string())
            .args(["--palette", "262624", "d8d7d2"])
            .stdin(Stdio::null());
        if crate::gpu::stress_case() == Some("cursor") {
            probe.arg("--exercise");
        }
        observer.child = Some(probe.spawn().map_err(|e| format!("cursor observer: {e}"))?);
        Ok(observer)
    }
    pub(super) fn check(
        mut self,
        paths: &[PathBuf; 4],
        native: image::Resolution,
        fallback: bool,
    ) -> Result<(), String> {
        let trace = fs::read_to_string(self.dir.join("trace")).map_err(|e| e.to_string())?;
        for line in trace
            .lines()
            .filter(|l| l.starts_with("virtio_gpu_update_cursor "))
        {
            println!("{line}");
        }
        validate(&trace, native, fallback)?;
        let status = self
            .child
            .as_mut()
            .unwrap()
            .wait()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!("cursor observer failed ({status})"));
        }
        for (i, path) in paths.iter().enumerate() {
            let (dx, dy) = if i == 0 { (0, 0) } else { (30, 16) };
            check_desk_pixels(
                &fs::read(path).map_err(|e| e.to_string())?,
                native,
                Some((
                    native.0 as usize / 2 + dx,
                    native.1 as usize / 2 + dy,
                    i == 2,
                    0,
                )),
                fallback && i >= 2,
            )
            .map_err(|e| format!("{}: {e}", path.display()))?;
        }
        Ok(())
    }
}

// The host cursor plane is excluded from screendump. Check the actual QEMU
// queue trace, including the clear during the protected console transition.
fn validate(trace: &str, (w, h): image::Resolution, fallback: bool) -> Result<(), String> {
    let (x, y) = (w / 2, h / 2);
    let at =
        |x, y, op: &str| format!("virtio_gpu_update_cursor scanout 0, x {x}, y {y}, {op}, res 0x2");
    let hide = "virtio_gpu_update_cursor scanout 0, x 0, y 0, update, res 0x0".to_string();
    let moved = at(x + 30, y + 16, "move");
    let update = at(x + 30, y + 16, "update");
    let mut expected = vec![
        at(x, y, "update"),
        moved.clone(),
        at(x + 35, y + 22, "move"),
        moved,
        hide.clone(),
    ];
    if !fallback {
        expected.extend([update.clone(), hide.clone(), update.clone(), hide]);
    }
    expected.push(update);
    let mut n = 0;
    let mut transfers = 0;
    for line in trace.lines() {
        if line.starts_with("virtio_gpu_cmd_res_xfer_toh_2d ") {
            transfers += 1;
            if (1..=4).contains(&n) {
                return Err("unnecessary pixel transfer during pointer motion".into());
            }
        }
        if line.starts_with("virtio_gpu_update_cursor ") {
            if expected.get(n).map(String::as_str) != Some(line) {
                return Err(format!(
                    "cursor command {n} expected {:?}, got {line}",
                    expected.get(n)
                ));
            }
            n += 1;
        }
    }
    if n != expected.len() || transfers == 0 {
        return Err(format!(
            "incomplete QEMU trace ({n} cursor commands, {transfers} transfers)"
        ));
    }
    println!("graphics cursor verified {n} commands, 3 moves without pixel transfers");
    Ok(())
}

#[test]
fn rejects_motion_with_pixels_or_missing_handoff() {
    let transfer = "virtio_gpu_cmd_res_xfer_toh_2d resource";
    let at =
        |x, y, op: &str| format!("virtio_gpu_update_cursor scanout 0, x {x}, y {y}, {op}, res 0x2");
    let events = [
        transfer.to_owned(),
        at(640, 400, "update"),
        at(670, 416, "move"),
        at(675, 422, "move"),
        at(670, 416, "move"),
        "virtio_gpu_update_cursor scanout 0, x 0, y 0, update, res 0x0".to_owned(),
        at(670, 416, "update"),
    ];
    let trace = events.join("\n");
    assert!(validate(&trace, (1280, 800), true).is_ok());
    assert!(validate(&trace, (1280, 800), false).is_err());
    assert!(validate(&trace.replace(&events[3], transfer), (1280, 800), true).is_err());
    assert!(validate(&trace.replace(&events[5], ""), (1280, 800), true).is_err());
}
