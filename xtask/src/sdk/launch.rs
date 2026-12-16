use crate::{MONITOR_SOCKET, boot_files, boot_parent, guest::Guest, image, qemu};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

struct Disposable(PathBuf);
impl Drop for Disposable {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.0) {
            eprintln!("cannot clean {}: {e}", self.0.display());
        }
    }
}
pub(super) fn run(
    root: &Path,
    guest: Guest,
    name: &str,
    entries: Vec<(String, Vec<u8>)>,
    headless: bool,
) -> Result<(), String> {
    use qemu::Step::*;
    // image and runner paths in xtask are relative to the SDK checkout.
    std::env::set_current_dir(root).map_err(|e| e.to_string())?;
    let mut image = image::test_image(root, guest, image::Ramdisk::Terminal)?;
    image.sdk_bundle(name, entries)?;
    let parent = root.join(boot_parent(guest));
    fs::create_dir_all(&parent).map_err(|e| e.to_string())?;
    let label = format!("sdk-{}", std::process::id());
    let dir = parent.join(&label);
    fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let monitor = dir.join(MONITOR_SOCKET);
    let _cleanup = Disposable(dir);
    let files = boot_files(root, &label, &image)?;
    image::assemble(root, &image, "", None, &files)?;
    let mut cmd = qemu::base_command(root, &files, qemu::CORES);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    let mut steps = vec![
        Await {
            tag: "dispd",
            text: "keyboard open",
        },
        Await {
            tag: "init",
            text: "desktop waiting desk-f6",
        },
        Monitor("sendkey ctrl-alt-f6"),
        Expect {
            tag: "appd",
            text: "SDK launch handled",
        },
    ];
    if headless {
        cmd.args(["-display", "none"]);
        steps.extend([
            Pause(700),
            Monitor("sendkey meta_l-esc"),
            Pause(250),
            Monitor("sendkey c"),
        ]);
    } else {
        eprintln!("Close the application window to finish cargo sumi run.");
    }
    steps.push(Expect {
        tag: "appd",
        text: "SDK application exited",
    });
    let timeout = Duration::from_secs(if headless { 90 } else { 86400 });
    qemu::run_watched(
        cmd,
        &steps,
        &crate::fail_on(&[
            ("appd", "bundle check failed"),
            ("init", "appd crashed"),
            ("windowd", "desktop stopped"),
        ]),
        false,
        timeout,
        Some(&monitor),
        &qemu::Console::live(),
        qemu::Quiet {
            first: qemu::QUIET.first,
            between: timeout,
        },
    )
}
