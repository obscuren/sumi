//! Exercise post-assembly application installation on a fresh graphical test disk.
use crate::{
    MONITOR_SOCKET, boot_files, desktop::launcher_listed, guest::Guest, image, kura, qemu,
    std_toolchain,
};
use std::{fs, path::Path, time::Duration};

mod fault;
mod look;
pub(crate) mod open;
mod paste;
mod policy;
mod profile;
use look::{
    BACK, FACE, INK, LETTER, RED, RING, SELECTED, behind, front, name, pixel, row, searched, text,
};
pub(crate) use look::limited;
use profile::boot_checks;

static ENABLED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
pub(crate) fn enabled() -> bool {
    ENABLED.get().is_some()
}

/// An app of a check, made from a new project.
#[derive(Clone, Copy, Default)]
struct Fixture<'a> {
    name: &'a str,
    main: &'a str,
    /// Added to the project's Cargo.toml and app.toml.
    dependencies: &'a str,
    manifest: &'a str,
}

/// Build `fixture` in the folder `source`, for the folder `to` of the system volume.
fn bundle(
    root: &Path,
    guest: Guest,
    source: &Path,
    to: &str,
    fixture: Fixture<'_>,
) -> Result<Vec<image::SysFile>, String> {
    let Fixture {
        name,
        main,
        dependencies,
        manifest,
    } = fixture;
    let project = source.join(name);
    super::create(root, &project)?;
    fs::write(project.join("src/main.rs"), main).map_err(|e| e.to_string())?;
    for (file, from, more) in [
        ("Cargo.toml", "[dependencies]\n", dependencies),
        ("app.toml", "", manifest),
    ] {
        let path = project.join(file);
        let mut text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let at = match from {
            "" => text.len(),
            _ => text.find(from).ok_or("no place for more dependencies")? + from.len(),
        };
        text.insert_str(at, more);
        fs::write(path, text).map_err(|e| e.to_string())?;
    }
    let binary = build(root, guest, &project, name)?;
    Ok(super::package::collect(&project, name, &binary, guest)?
        .into_iter()
        .map(|(path, data)| image::SysFile {
            mode: if path.starts_with("bin/") {
                0o755
            } else {
                0o644
            },
            path: format!("{to}/{name}.app/{path}"),
            data,
        })
        .collect())
}

/// The app `name` with this `main.rs`, as files of `share/test/`.
pub(super) fn app(
    root: &Path,
    guest: Guest,
    name: &str,
    main: &str,
) -> Result<Vec<image::SysFile>, String> {
    let source = root
        .join(crate::boot_parent(guest))
        .join(format!("{name}-{}", std::process::id()));
    fs::create_dir_all(&source).map_err(|e| format!("{}: {e}", source.display()))?;
    let fixture = Fixture {
        name,
        main,
        ..Fixture::default()
    };
    let built = bundle(root, guest, &source, "share/test", fixture);
    // Also after a failed build, as with `signal`.
    fs::remove_dir_all(&source).map_err(|e| format!("{}: {e}", source.display()))?;
    built
}

/// Build the program `name` of a Kami project that [`super::create`] made, and return its path.
pub(super) fn build(
    root: &Path,
    guest: Guest,
    project: &Path,
    name: &str,
) -> Result<std::path::PathBuf, String> {
    build_with(root, guest, &project.join("Cargo.toml"), name, &[])
}

/// Build the program `name` of `manifest` with these `options` for a check, in a folder of its own that
/// no image is made from, and return its path.
pub(crate) fn build_with(
    root: &Path,
    guest: Guest,
    manifest: &Path,
    name: &str,
    options: &[&str],
) -> Result<std::path::PathBuf, String> {
    let tools = std_toolchain::ensure_for(root, guest)?;
    let out = root.join(crate::boot_parent(guest)).join("sketch-target");
    let status = std_toolchain::build_command(root, &tools, manifest, &out)?
        .args(["--bin", name])
        .args(options)
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("{name} build failed: {status}"));
    }
    Ok(out.join(format!("{}-unknown-sumi/release/{name}", guest.name())))
}

/// The checks of every boot, the sign-in of `shelltest` and a first terminal, in front. `capture` is
/// for the pictures that a step waits for, and `large` is the screen of 1920x1200.
pub(crate) fn signed_in(
    memory: crate::desktop_memory::Memory,
    capture: &Path,
    large: bool,
) -> Vec<qemu::Step<'_>> {
    signed_in_by(
        memory,
        "launcher shortcuts registered",
        look::terminal(capture, large).into(),
    )
}

/// The same on a desktop where Kokoro opens the programs. It has taken Super+Enter by then.
pub(crate) fn signed_in_with_runner(
    memory: crate::desktop_memory::Memory,
) -> Vec<qemu::Step<'static>> {
    let terminal = vec![qemu::Step::Monitor("sendkey meta_l-ret")];
    signed_in_by(memory, "sheet shortcuts registered", terminal)
}

fn signed_in_by<'a>(
    memory: crate::desktop_memory::Memory,
    ready: &'static str,
    terminal: Vec<qemu::Step<'a>>,
) -> Vec<qemu::Step<'a>> {
    use qemu::Step::*;
    let mut steps = boot_checks(memory, crate::gpu::enabled());
    steps.extend([
        Await {
            tag: "dispd",
            text: "protected form Entry",
        },
        Pause(300),
        Type("shelltest\n"),
        Secret(qemu::Protected("sumi-test-password\n")),
        Expect {
            tag: "logind",
            text: "desktop session 1 verified",
        },
        Await {
            tag: "windowd",
            text: ready,
        },
    ]);
    steps.extend(terminal);
    steps.extend([
        Await {
            tag: "windowd",
            text: "size=720x440 serial=1",
        },
        Pause(650),
    ]);
    steps
}

/// Boot the disk in `files` without a window and run `steps` on it. A desktop that ends fails the
/// boot, and so does a line of `also`.
pub(crate) fn boot(
    root: &Path,
    files: &qemu::Files,
    steps: &[qemu::Step<'_>],
    seconds: u64,
    also: &[(&'static str, &'static str)],
) -> Result<(), String> {
    let monitor = root.join(files.esp.parent().unwrap()).join(MONITOR_SOCKET);
    let mut cmd = qemu::headless_command(root, files, qemu::CORES);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    let mut fail_on = crate::fail_on(&[
        ("windowd", "desktop stopped"),
        ("logind", "desktop broker disconnected"),
        ("init", "appd crashed"),
    ]);
    fail_on.extend(also);
    qemu::run_until(
        cmd,
        steps,
        &fail_on,
        false,
        Duration::from_secs(seconds),
        Some(&monitor),
        &qemu::Console::live(),
    )
}

fn fixtures(root: &Path, guest: Guest, dir: &Path, sketch_only: bool) -> Result<Vec<image::SysFile>, String> {
    let source = dir.join(format!("Sketch-{}", std::process::id()));
    fs::create_dir(&source).map_err(|e| e.to_string())?;
    let mut files = Vec::new();
    for (name, main) in [
        ("Sketch", include_str!("fixtures/sketch.rs")),
        ("Paper", include_str!("fixtures/paper.rs")),
        ("Full", include_str!("fixtures/full.rs")),
    ] {
        if sketch_only && name != "Sketch" {
            continue;
        }
        let manifest = match name {
            "Sketch" => {
                r#"
[actions.double]
description="Double an integer"
arguments=["integer"]
result="integer"
caller="user"
"#
            }
            _ => "",
        };
        // Full takes memory from the kernel directly. `std` has no call for that.
        let dependencies = match name {
            "Full" => {
                let rt = root.join("user/sumi-rt");
                format!("sumi-rt = {{ path = {rt:?}, features = [\"std\"] }}\n")
            }
            _ => String::new(),
        };
        let app = Fixture {
            name,
            main,
            dependencies: &dependencies,
            manifest,
        };
        files.extend(bundle(root, guest, &source, "share/test", app)?);
    }
    fs::remove_dir_all(source).map_err(|e| e.to_string())?;
    if sketch_only {
        return Ok(files);
    }
    files.push(image::SysFile {
        path: "share/test/glaze.toml".into(),
        mode: 0o644,
        data: br#"[application]
id = "local.sumi.glaze"
name = "Glaze"
version = "0.1.0"
executable = "bin/glaze"
"#
        .to_vec(),
    });
    files.push(image::SysFile {
        path: "share/test/glaze.c".into(),
        mode: 0o644,
        data: concat!(
            "#define SUMI_CHECK_ORDER 1\n",
            include_str!("../../../user/c/window/check.c")
        )
        .replace("400, 200", "380, 190")
        .replace("\"Hello\"", "\"Glaze\"")
        .into_bytes(),
    });
    Ok(files)
}

pub(crate) fn check(root: &Path, guest: Guest, editor: bool) -> Result<(), String> {
    use qemu::Step::*;
    ENABLED
        .set(())
        .map_err(|_| "duplicate applications-check")?;
    let image = image::test_image(root, guest, image::Ramdisk::Graphical)?.with_launcher()?;
    let files = boot_files(root, &format!("apps-{}", std::process::id()), &image)?;
    image::assemble(root, &image, "sumi.boot=graphical", None, &files)?;
    let dir = root.join(files.esp.parent().unwrap());
    // Supply sources and a packaged app as ordinary files, outside both catalogue roots.
    let mut sys = image.sys().ok_or("missing test sys volume")?.to_vec();
    let memory = crate::desktop_memory::selected();
    let slow = editor && std::env::var("SUMI_EDIT_SLOW_IO").as_deref() == Ok("1");
    if editor {
        let mut files = super::editor_files(root, guest, slow)?;
        for file in &mut files {
            file.path.insert_str(0, "share/test/");
        }
        sys.extend(files);
    }
    if !editor || memory == crate::desktop_memory::Memory::EightGiB {
        sys.extend(fixtures(root, guest, &dir, editor)?);
    }
    let disk = root.join(&files.disk);
    kura::sync_sys(&disk, &sys, kura::now_ns())?;
    if editor {
        paste::check(root, &files)?;
    }
    let shot = |label: &str| {
        format!(
            "screendump {} -f png",
            dir.join(format!("{label}.png")).display()
        )
    };
    let launcher = dir.join("launcher.ppm");
    // For the pictures that a step waits for.
    let now = &dir.join("now.ppm");
    let small = (1280, 800);
    let installed = shot("installed");
    let ready = shot("compiled");
    let peak = shot("peak");
    let action = shot("action");
    let system = shot("system");
    let filled = shot("filled");
    let filled_second = shot("filled-second");
    let captures = ["rust-fude", "c-fude", "rust-launcher", "c-launcher"].map(shot);
    let mut steps = signed_in(memory, &launcher, false);
    let before = shot("before-watch");
    let after = shot("after-watch");
    let maximized = shot("maximized");
    let normal_frame = shot("normal-frame");
    let frame_menu = shot("frame-menu");
    let pointer_menu = shot("pointer-menu");
    let range_menu = shot("range-menu");
    let outside = shot("outside-dismissal");
    let row_menu = shot("row-menu");
    let tab_menu = shot("inactive-tab");
    let closed_tab = shot("inactive-closed");
    let typed = shot("edited");
    let save = shot("save");
    let saved = shot("saved");
    let changed = shot("changed");
    let second = shot("second");
    let waiting = shot("dirty-logout");
    let resumed = shot("dirty-resumed");
    let selection = shot("open-selection");
    let context = shot("open-context");
    let click = shot("click");
    let external = shot("external");
    let details = shot("details");
    let picked = shot("picked");
    // Either restored process can finish mapping last. Click Edit right of
    // Suzuri at (835, 550), then move to the document end with Ctrl+End.
    let focus_editor = |steps: &mut Vec<_>| {
        steps.extend((0..12).map(|_| Monitor("mouse_move -110 -110")));
        steps.extend((0..5).map(|_| Monitor("mouse_move 110 110")));
        steps.extend([
            Monitor("mouse_move 110 0"),
            Monitor("mouse_move 110 0"),
            Monitor("mouse_move 65 0"),
            Monitor("mouse_button 1"),
            Pause(150),
            Monitor("mouse_button 0"),
            // The terminal is there too, and does not take the focus later.
            behind(now, 0),
            text(now),
        ]);
    };
    let restored = shot("restored");
    if editor {
        steps.extend([
            Seen { tag: "windowd", text: "desk ready 1280x800" },
            // One line, so that nothing is typed while a command runs. At its end is a red mark in
            // the first row, if all of it went well.
            Type("mkdir documents; echo picked > documents/one.txt"),
            Type(" && echo reopen=on > .sumi-desktop && echo documents=on >> .sumi-desktop"),
            Type(" && cp -r /sys/share/test/Edit.app applications/"),
            Type(" && cd applications && mv Edit.app incoming"),
            Type(" && ls && printf '\\033[s\\033[1;60H\\033[41m  \\033[0m\\033[u'\n"),
            pixel(now, RED, (584, 118), None),
            Monitor(&installed),
            // Copy an actual Suzuri selection into the new editor job. The word is on a red ground,
            // so that a pixel tells when it is there and when it is selected.
            Part("the word in the terminal is selected"),
            Type("printf '\\033[2J\\033[H\\033[41msuminine\\033[0m\\n'\n"),
            pixel(now, RED, (110, 118), None),
            // The prompt below it, up to its `$`, so that the shell has written all of it.
            pixel(now, LETTER, (352, 148), None),
            Monitor("mouse_move -110 -110"),
            Monitor("mouse_move -110 -110"),
            Monitor("mouse_move -110 -110"),
            Monitor("mouse_move -110 -110"),
            Monitor("mouse_move -110 -110"),
            Monitor("mouse_move -110 -110"),
            Monitor("mouse_move 110 110"),
            Monitor("mouse_move 0 12"),
            Monitor("mouse_button 1"),
            Monitor("mouse_move 56 0"),
            Monitor("mouse_button 0"),
            // Selected cells have the opposite colour. The first and the last letter.
            pixel(now, SELECTED, (110, 118), None),
            pixel(now, SELECTED, (170, 118), None),
            // Nothing says that a copy went well. So the terminal pastes the word itself: if Edit
            // gets no text later, its own paste failed and not this copy.
            Part("the word is copied, and pasted in the same terminal"),
            Monitor("sendkey meta_l-c"),
            Type("echo "),
            Monitor("sendkey meta_l-v"),
            // The first `i`, after the prompt and `echo `.
            pixel(now, LETTER, (432, 144), None),
            Part("the editor"),
            Type(" && sleep 4 && mv incoming Edit.app &\n"),
            Pause(450),
        ]);
        steps.extend(launcher_listed(&launcher, false));
        steps.extend([
            Type("edit"),
            Pause(450),
            Monitor(&before),
            // The program comes while the launcher is open.
            row(now),
            Monitor(&after),
            Monitor("sendkey shift-f10"),
            pixel(now, FACE, (600, 204), None),
            Monitor(&details),
            Monitor("sendkey shift-f10"),
            row(now),
            Monitor("sendkey ret"),
            Expect {
                tag: "windowd",
                text: "size=800x600 serial=1",
            },
            text(now),
            // Exercise the same placement path as the keyboard using the
            // actual frame buttons. Edit opens 32 pixels right of and below
            // Suzuri. For M1 leave the pointer that much further on, too.
            Monitor("mouse_move 110 6"),
        ]);
        steps.extend((0..5).map(|_| Monitor("mouse_move 110 0")));
        steps.extend([
            Monitor("mouse_move 74 0"),
            Monitor("mouse_button 1"),
            Pause(150),
            Monitor("mouse_button 0"),
            Expect { tag: "windowd", text: "size=1272x738 serial=2" },
            Pause(450),
            Monitor(&maximized),
            Monitor("mouse_move 78 -112"),
        ]);
        steps.extend((0..2).map(|_| Monitor("mouse_move 110 0")));
        steps.extend([
            Monitor("mouse_move 46 0"),
            Monitor("mouse_button 1"),
            Pause(150),
            Monitor("mouse_button 0"),
            Expect { tag: "windowd", text: "size=800x600 serial=3" },
            // The large window had no ring at this point.
            text(now),
            Monitor(&normal_frame),
            Monitor("mouse_move -78 112"),
        ]);
        steps.extend((0..8).map(|_| Monitor("mouse_move -110 0")));
        steps.extend([
            Monitor("mouse_move -88 26"),
            // Start at (198,154), as far into Edit as (166,122) is into
            // Suzuri. Select the temporary marker through the editor's
            // context menu. A failed command or lost range leaves the
            // marker in the remounted file.
            Type("remove me"),
            Pause(500),
            Monitor("mouse_move 110 110"),
            Monitor("mouse_button 2"),
            Pause(160),
            Monitor("mouse_button 0"),
            Pause(400),
            Monitor(&pointer_menu),
            // Escape cancels the accent. Without text mode this closes
            // the menu and the marker survives in the saved document.
            Monitor("sendkey alt-apostrophe"),
            Pause(300),
            Monitor("sendkey esc"),
            Pause(300),
            Type("se"),
            Pause(300),
            Monitor("sendkey ret"),
            Pause(500),
            // Inside the selected line, preserve both endpoints.
            Monitor("mouse_move -110 -48"),
            Monitor("mouse_button 2"),
            Pause(160),
            Monitor("mouse_button 0"),
            Pause(400),
            Monitor(&range_menu),
            Monitor("sendkey esc"),
            Pause(300),
            Monitor("sendkey shift-f10"),
            Pause(400),
            // Dismiss on New View. This first click must not reach it.
            Forbid { tag:"windowd", text:"size=600x400 serial=1" },
            Monitor("mouse_move 110 -58"),
            Monitor("mouse_move 110 0"),
            Monitor("mouse_move 110 0"),
            Monitor("mouse_move 28 0"),
            Monitor("mouse_button 1"),
            Pause(200),
            Monitor("mouse_button 0"),
            Pause(500),
            Monitor(&outside),
            Type("fn main() {\n    // hello from "),
            Part("the word is pasted in Edit, after the terminal has pasted it"),
            Monitor("sendkey meta_l-v"),
            // The first `i` of the word.
            pixel(now, INK, (342, 236), None),
            Part("the editor, after the paste"),
            Type("\n}\n"),
            Pause(700),
            Monitor(&typed),
            Monitor("sendkey ctrl-s"),
            name(now),
            Monitor(&save),
            Type("hello.rs\n"),
            // The slow disk is to be still at work when the next letters come.
            if slow { Pause(150) } else { text(now) },
            Monitor(&saved),
            Type("// saved twice\n"),
            Pause(500),
            Monitor("sendkey ctrl-s"),
            Pause(1100),
            Monitor(&changed),
            // The same toolbar click now opens a second view.
            Monitor(&click),
            Allow {tag:"windowd",text:"size=600x400 serial=1"},
            Monitor("mouse_button 1"),
            Pause(200),
            Monitor("mouse_button 0"),
            Expect{tag:"windowd",text:"size=600x400 serial=1"},
            front(now, 2),
            Type("// other view\n"),
            Pause(600),
            Monitor(&second),
            // Both views share an unsaved buffer. The protected logout must
            // wait for the participant. Cancel and edit in the same view.
            Monitor("sendkey ctrl-alt-q"),
            Expect{tag:"dispd",text:"protected form Confirm"},
            Monitor("sendkey ret"),
            Expect{tag:"dispd",text:"protected form Waiting"},
            Pause(500),
            Monitor(&waiting),
            Monitor("sendkey esc"),
            BACK,
            front(now, 2),
            Type("// after cancel\n"),
            Pause(600),
            Monitor(&resumed),
        ]);
        steps.extend(look::close(now, small));
        steps.extend([
            text(now),
            Monitor("sendkey ctrl-s"),
            Pause(1000),
            // The same by keyboard, from the text back to "New View". A key does something at its
            // press, before Kami has the proof that the desktop wants for another window.
            Monitor("sendkey shift-tab"),
            Monitor("sendkey shift-tab"),
            Monitor("sendkey shift-tab"),
            // The ring around the button.
            pixel(now, RING, (540, 146), None),
            Monitor("sendkey ret"),
            Expect {
                tag: "windowd",
                text: "size=600x400 serial=1",
            },
            front(now, 2),
        ]);
        steps.extend(look::close(now, small));
        steps.push(front(now, 1));
        steps.extend(look::close(now, small));
        steps.extend([
            front(now, 0),
            // Mapping alone does not establish that the issuer got Handled.
            // Only a successful cold New lets the shell send the quit.
            // Each `open` reads the folders itself, so none waits for the
            // launcher. Fail a pin without removing the installation. Recovery must
            // keep both saves in the same private directory on remount.
            Type("mv Edit.app/bin/Edit held && ! open -a Edit 2> why && grep 'missing its executable' why && mv held Edit.app/bin/Edit && open -a Edit && sleep 1 && tell Edit activate && tell Edit quit\n"),
            Expect {
                tag: "windowd",
                text: "size=800x600 serial=1",
            },
            Expect {
                tag: "windowd",
                text: "retired launch",
            },
            front(now, 0),
            Type("open -a Edit /sys/share/test/Edit.app/app.toml && sleep 1 && tell Edit quit\n"),
            Expect{tag:"windowd",text:"size=800x600 serial=1"},
            Expect{tag:"windowd",text:"retired launch"},
            front(now, 0),
            Type("open -a Edit /sys/share/test/Edit.app/app.toml\n"),
            Expect {
                tag: "windowd",
                text: "size=800x600 serial=1",
            },
            // A letter in the second line of the document.
            pixel(now, INK, (173, 208), None),
            Monitor(&external),
            look::COUNTS,
            Monitor("sendkey ctrl-s"),
            name(now),
            Type("copy.toml\n"),
            text(now),
            Pause(500),
            Monitor("sendkey meta_l-o"),
            Expect{tag:"dispd",text:"protected review shown"},
            Pause(400),
            Monitor("sendkey esc"),
            BACK,
            // Edit hears of it a little later, and nothing says when.
            Pause(800),
            Monitor("sendkey meta_l-o"),
            Expect{tag:"dispd",text:"protected review shown"},
            Pause(400),
            Monitor("sendkey 1"),
            BACK,
            // A letter of "picked", where the document before it had none.
            pixel(now, INK, (216, 210), None),
            Monitor(&picked),
            Monitor("sendkey ctrl-s"),
            name(now),
            Type("picked.txt\n"),
            text(now),
            Pause(500),
            Monitor("sendkey ctrl-o"),
            name(now),
            Monitor("sendkey shift-down"),
            Pause(400),
            Monitor(&selection),
            Monitor("sendkey shift-f10"),
            Pause(400),
            Monitor(&context),
            Monitor("sendkey esc"),
            Pause(350),
            // Secondary click on the first selected file while the
            // second is the keyboard lead. Preserve the group.
            Monitor("mouse_move -110 88"),
            Monitor("mouse_move -110 0"),
            Monitor("mouse_move -110 0"),
            Monitor("mouse_move -28 0"),
            Monitor("mouse_button 2"),
            Pause(160),
            Monitor("mouse_button 0"),
            Pause(450),
            Monitor(&row_menu),
            Monitor("sendkey esc"),
            Pause(350),
            Monitor("sendkey esc"),
            text(now),
            // Close copy.toml via its inactive tab. Export below must
            // still publish the contents of picked.txt.
            Monitor("mouse_move 0 -57"),
            Monitor("mouse_button 2"),
            Pause(160),
            Monitor("mouse_button 0"),
            Pause(450),
            Monitor(&tab_menu),
            Type("c"),
            Pause(300),
            Monitor("sendkey ret"),
            Pause(600),
            Monitor(&closed_tab),
            Monitor("sendkey ctrl-shift-s"),
            name(now),
            Type("export.txt"),
            Pause(400),
            Monitor("sendkey meta_l-s"),
            Expect{tag:"dispd",text:"protected review shown"},
            Pause(400),
            Monitor("sendkey esc"),
            BACK,
            Pause(750),
            Monitor("sendkey meta_l-s"),
            Expect{tag:"dispd",text:"protected review shown"},
            Pause(400),
            Monitor("sendkey s"),
            BACK,
            Pause(1400),
        ]);
        steps.extend(look::close(now, small));
        steps.extend([
            front(now, 0),
            // A valid but different manifest must select a fresh generation.
            Type("grep ^picked$ ../documents/export.txt && echo >> Edit.app/app.toml && open -a Edit\n"),
            Expect { tag: "windowd", text: "size=800x600 serial=1" },
            text(now),
            look::COUNTS,
            Type("new generation\n"),
            Monitor("sendkey ctrl-s"),
            name(now),
            Type("new.txt\n"),
            text(now),
            Pause(1000),
        ]);
        if memory == crate::desktop_memory::Memory::EightGiB {
            steps.extend([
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
                Expect {
                    tag: "dispd",
                    text: "protected form Entry",
                },
                Type("shelltest\n"),
                Secret(qemu::Protected("sumi-test-password\n")),
                Expect {
                    tag: "logind",
                    text: "desktop session 2 verified",
                },
                Expect {
                    tag: "windowd",
                    text: "size=800x600 serial=1",
                },
                Pause(1300),
            ]);
            focus_editor(&mut steps);
            steps.extend([
                Monitor(&restored),
                Monitor("sendkey ctrl-end"),
                Pause(300),
                Type("restored after logout\n"),
                Pause(500),
                Monitor("sendkey ctrl-s"),
                Pause(1300),
                Monitor("sendkey ctrl-alt-q"),
                Expect {
                    tag: "dispd",
                    text: "protected form Confirm",
                },
                Monitor("sendkey ret"),
                Expect {
                    tag: "logind",
                    text: "desktop session 2 logout committed",
                },
                Expect {
                    tag: "logind",
                    text: "desktop session 2 ended, job empty",
                },
                Expect {
                    tag: "dispd",
                    text: "protected form Entry",
                },
            ]);
        } else {
            steps.extend(look::close(now, small));
        }
    } else {
        steps.extend([
            Type("cp -r /sys/share/test/Sketch.app applications/\n"),
            Pause(1200),
            Type("ls applications\n"),
            Pause(700),
            Monitor(&installed),
            Type("mkdir Glaze.app; mkdir Glaze.app/bin\n"),
            Pause(350),
            Type("cp /sys/share/test/glaze.toml Glaze.app/app.toml\n"),
            Pause(350),
            Type("tcc -o Glaze.app/bin/glaze /sys/share/test/glaze.c\n"),
            Pause(1800),
            Type("cp -r Glaze.app applications/\n"),
            Pause(800),
            Type("ls applications\n"),
            Pause(900),
            Monitor(&ready),
        ]);
        for (i, capture) in captures.iter().enumerate() {
            let rust = i % 2 == 0;
            if i < 2 {
                steps.push(Type(if rust {
                    "open -a Sketch\n"
                } else {
                    "open -a Glaze\n"
                }));
            } else {
                steps.extend(launcher_listed(&launcher, false));
                let word = if rust { "sketch" } else { "glaze" };
                steps.extend([
                    Type(word),
                    // The rows are those for the whole word by then, and not all programs.
                    searched(now, word),
                    row(now),
                    Monitor("sendkey ret"),
                ]);
            }
            steps.extend([
                Expect {
                    tag: "windowd",
                    text: if rust {
                        "size=400x200 serial=1"
                    } else {
                        "size=380x190 serial=1"
                    },
                },
                Pause(600),
                Monitor(capture),
            ]);
            steps.extend(look::close(now, small));
            steps.push(front(now, 0));
        }
        // A window gets no memory for a bigger picture, and the app hears nothing when there is
        // some again. The picture has to come all the same.
        steps.extend([
            Type("cp -r /sys/share/test/Full.app applications/ && open -a Full\n"),
            Expect {
                tag: "windowd",
                text: "size=400x200 serial=1",
            },
            Pause(700),
            Monitor("sendkey meta_l-up"),
            Expect {
                tag: "windowd",
                text: "got no memory for a picture of 1272x738",
            },
            // The app gives the memory back 8 s after its first picture (`HELD` in
            // fixtures/full.rs). No key and no click until then. The guest's clock can run at
            // half speed on a busy host, so the limit is wide. An app that does not ask by
            // itself waits for ever.
            Within(30),
            Expect {
                tag: "windowd",
                text: "size=1272x738 serial=2",
            },
            Pause(300),
            Monitor(&filled),
            // The same with a second window. The first one is small again, so that only the second
            // can write these lines.
            Monitor("sendkey meta_l-down"),
            Expect {
                tag: "windowd",
                text: "size=400x200 serial=3",
            },
            front(now, 1),
        ]);
        // From the corner to the button "Second", which is all of the window's lower edge.
        steps.extend([Monitor("mouse_move -110 -110"); 12]);
        steps.extend([
            Monitor("mouse_move 110 110"),
            Monitor("mouse_move 60 110"),
            Monitor("mouse_move 0 110"),
            Monitor("mouse_button 1"),
            Pause(150),
            Monitor("mouse_button 0"),
            // The first time that three windows are open. The line comes only once.
            Expect {
                tag: "windowd",
                text: "roots: 3, children: 0, mapped: 3",
            },
            Expect {
                tag: "windowd",
                text: "size=600x400 serial=1",
            },
            front(now, 2),
            Monitor("sendkey meta_l-up"),
            Expect {
                tag: "windowd",
                text: "got no memory for a picture of 1272x738",
            },
            Within(30),
            Expect {
                tag: "windowd",
                text: "size=1272x738 serial=2",
            },
            Monitor(&filled_second),
        ]);
        steps.extend(look::close(now, small));
        steps.push(front(now, 1));
        steps.extend(look::close(now, small));
        // The window covered all of the terminal, which takes no keys until it is on screen again.
        steps.push(front(now, 0));
        // The test broker checks every exit status. A final launch proves
        // the last client passed its lifecycle assertions and released its slot.
        steps.extend([
            Type("open -a ~/applications/Sketch.app\n"),
            Expect {
                tag: "windowd",
                text: "size=400x200 serial=1",
            },
        ]);
        if memory == crate::desktop_memory::Memory::EightGiB {
            // A frame of the previous terminal can have the same size.
            // Wait for each window before issuing the next shortcut.
            for (window, mapped) in [
                // There were three before.
                (2, None),
                (3, Some("roots: 4, children: 0, mapped: 4")),
                (4, Some("roots: 5, children: 0, mapped: 5")),
            ] {
                steps.extend([Pause(750), Monitor("sendkey meta_l-ret")]);
                steps.extend(mapped.map(|text| Expect {
                    tag: "windowd",
                    text,
                }));
                steps.extend([
                    // Mapping precedes the first acknowledged frame. Sending
                    // another shortcut before that acknowledgement can race
                    // the outstanding request on the launcher connection.
                    Expect {
                        tag: "windowd",
                        text: "client frame 1 pid ",
                    },
                    front(now, window),
                ]);
            }
            steps.extend([
                Monitor(&peak),
                Type("open -a Glaze || exit\n"),
                Expect {
                    tag: "windowd",
                    text: "retired launch",
                },
                front(now, 3),
                look::COUNTS,
                Type("tell Sketch && tell Sketch double 21 && security apps reset Sketch geometry\n"),
                Pause(1300),
                Monitor(&action),
                // The row is only the name if one Sketch runs, in the
                // foreground and ready. A result can be used by the shell.
                Type("tell > live && grep '^Sketch$' live && x=$(tell Sketch double 21) && test $x = 42 && security apps reset Sketch geometry && open -a Glaze\n"),
                Expect {
                    tag: "windowd",
                    text: "size=380x190 serial=1",
                },
                Pause(500),
            ]);
            steps.extend(look::close(now, small));
            steps.extend([
                // The text console has no desktop, so the three programs are
                // refused there, and sudo asks only after that. It can install
                // system-wide only via a separate administrator decision.
                Monitor("sendkey ctrl-alt-f1"),
                Expect {tag:"dispd",text:"front 1 matches its buffer"},
                Type("shelltest\n"),
                Secret(qemu::Protected("sumi-test-password\n")),
                Expect {tag:"logind",text:"shelltest logged in on 1 (session 2)"},
                Pause(700),
                Type("! open -a Sketch 2> why && ! tell 2>> why && ! security apps 2>> why && test $(grep -c 'has no connection to the desktop' why) = 3 && sudo cp -r /sys/share/test/Sketch.app /applications/\n"),
                Expect {tag:"dispd",text:"prompt on 1"},
                Pause(300),
                Secret(qemu::Protected("sumi-test-password\n")),
                Expect {tag:"privd",text:"run-as-root cp for shelltest: granted (password)"},
                Pause(1900),
                Monitor("sendkey ctrl-alt-f6"),
                BACK,
                front(now, 3),
                Type("ls applications /applications\n"),
                Pause(900),
                Monitor(&system),
                // Both copies exist. Removing the running installation
                // does not redirect an ambiguous bare name or kill its job.
                Type("! open -a Sketch 2> both && grep 'in both folders' both && rm -r applications/Sketch.app && open -a /applications/Sketch.app\n"),
                Expect {tag:"windowd",text:"size=400x200 serial=1"},
                Pause(600),
            ]);
        }
    }
    boot(
        root,
        &files,
        &limited(steps),
        // All times here are the host's, as the limit is. The guest's clock, which the log has, can
        // be far behind it on a busy host. Part of a walk is fixed by its steps: the pauses, 50 ms a
        // key and 200 ms a monitor command. The rest is the guest's work, estimated from the log. On
        // a busy host it takes up to twice as long. On 25 December 2026 the editor had about 118 s
        // and 31 s, so 180 s then. The applications had about 89 s and 31 s, so 151 s. What is left
        // is reserve. A step that never comes does not use this up, it has its own limit
        // (`limited`). If a walk still needs more, look for what is slow first.
        if editor { 200 } else { 220 },
        &[(
            "logind",
            if editor {
                "desktop session 3 ended"
            } else {
                "desktop session 1 ended"
            },
        )],
    )?;
    if editor {
        if memory == crate::desktop_memory::Memory::EightGiB {
            // Change the firmware display mode on the disposable ESP only.
            // Reuse the same Kura disk, account records and saved placements.
            image::assemble(root, &image, "sumi.boot=graphical", Some((1920, 1200)), &files)?;
            let after_reboot = shot("after-reboot");
            let guest_edit = shot("guest-edit");
            let alongside = shot("alongside");
            let idle_before = shot("idle-before");
            let idle_after = shot("idle-after");
            let large = (1920, 1200);
            let mut resume = boot_checks(memory, crate::gpu::enabled());
            resume.extend([
                Seen { tag: "windowd", text: "desk ready 1920x1200" },
                Await {
                    tag: "dispd",
                    text: "protected form Entry",
                },
                Pause(400),
                Type("shelltest\n"),
                Secret(qemu::Protected("sumi-test-password\n")),
                Expect {
                    tag: "logind",
                    text: "desktop session 1 verified",
                },
                Expect {
                    tag: "windowd",
                    text: "size=800x600 serial=1",
                },
                Pause(1400),
            ]);
            focus_editor(&mut resume);
            resume.extend([
                Monitor(&after_reboot),
                // The compositor owns title-bar context menus in both modes.
                // From (835,550) to (308,128) on the restored title bar.
                Monitor("mouse_move -110 -110"),
                Monitor("mouse_move -110 -110"),
                Monitor("mouse_move -110 -110"),
                Monitor("mouse_move -110 -110"),
                Monitor("mouse_move -110 0"),
                Monitor("mouse_move 23 18"),
                Monitor("mouse_button 2"),
                Pause(160),
                Monitor("mouse_button 0"),
                Pause(450),
                Monitor(&frame_menu),
                Monitor("sendkey m"),
                Expect {
                    tag: "windowd",
                    text: "size=1912x1138 serial=2",
                },
                Pause(450),
                Monitor("mouse_move 0 -112"),
                Monitor("mouse_button 2"),
                Pause(160),
                Monitor("mouse_button 0"),
                Pause(450),
                Monitor("sendkey r"),
                Expect {
                    tag: "windowd",
                    text: "size=800x600 serial=3",
                },
                text(now),
                Monitor("sendkey ctrl-end"),
                Pause(300),
                Type("restored after reboot\n"),
                Pause(500),
                Monitor("sendkey ctrl-s"),
                // Race the first delayed write with a window close.
                Pause(if slow { 150 } else { 1300 }),
            ]);
            resume.extend(look::close(now, large));
            resume.extend([
                front(now, 0),
                Type("open -a Edit /sys/share/test/Edit.app/app.toml\n"),
                Expect {
                    tag: "windowd",
                    text: "size=800x600 serial=1",
                },
                Pause(1000),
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
                Expect {
                    tag: "dispd",
                    text: "protected form Entry",
                },
                Type("guest\n"),
                Secret(qemu::Protected("sumi-test-password\n")),
                Expect {
                    tag: "logind",
                    text: "desktop session 2 verified",
                },
                Expect {
                    tag: "windowd",
                    text: "launcher shortcuts registered",
                },
            ]);
            resume.extend(look::terminal(&launcher, true));
            resume.extend([
                    Expect {
                        tag: "windowd",
                        text: "size=720x440 serial=1",
                    },
                    front(now, 0),
                    // This account starts with neither the home installation
                    // nor anything else of the previous user's. It can install its own.
                    Type(
                        "! ls applications/Edit.app && cp -r /sys/share/test/Edit.app applications/ && open -a Edit\n",
                    ),
                    Expect {
                        tag: "windowd",
                        text: "size=800x600 serial=1",
                    },
                    text(now),
                    look::COUNTS,
                    Type("guest only\n"),
                    Monitor("sendkey ctrl-s"),
                    name(now),
                    Type("hello.rs\n"),
                    text(now),
                    Pause(1000),
                    Monitor(&guest_edit),
                    // Run a separately packaged SDK project beside Edit and
                    // Suzuri. A stale terminal repaint cannot satisfy both
                    // the third mapping and Sketch's distinct frame size.
                    Monitor("sendkey meta_l-tab"),
                    front(now, 0),
                    Type("cp -r /sys/share/test/Sketch.app applications/ && open -a Sketch\n"),
                    Await {
                        tag: "windowd",
                        text: "capacity peak Usage { roots: 3, children: 0, mapped: 3,",
                    },
                    Expect {
                        tag: "windowd",
                        text: "size=400x200 serial=1",
                    },
                    Pause(500),
                    Monitor(&alongside),
            ]);
            resume.extend(look::close(now, large));
            resume.extend([
                front(now, 0),
                // Require fresh input on Suzuri after the close. A
                // retirement and a terminal repaint alone are ambiguous.
                Type("echo ready\n"),
                Expect {
                    tag: "windowd",
                    text: "size=720x440 serial=1 edit_to_shown=",
                },
                // Ask the administrator on an independent console for
                // two snapshots of the quiescent, hidden guest editor.
                Monitor("sendkey ctrl-alt-f1"),
                Expect {
                    tag: "dispd",
                    text: "front 1 matches its buffer",
                },
                Type("shelltest\n"),
                Secret(qemu::Protected("sumi-test-password\n")),
                Expect {
                    tag: "logind",
                    text: "shelltest logged in on 1 (session 3)",
                },
                Pause(800),
                Type("ps -a > first; grep Edit first\n"),
                Expect {
                    tag: "dispd",
                    text: "prompt on 1",
                },
                Pause(300),
                Secret(qemu::Protected("sumi-test-password\n")),
                Expect {
                    tag: "privd",
                    text: "processes.list  for shelltest: granted (password)",
                },
                Pause(1000),
                Monitor(&idle_before),
                Pause(6000),
                Type("ps -a > second; grep Edit second\n"),
                Expect {
                    tag: "dispd",
                    text: "prompt on 1",
                },
                Pause(300),
                Secret(qemu::Protected("sumi-test-password\n")),
                Expect {
                    tag: "privd",
                    text: "processes.list  for shelltest: granted (password)",
                },
                Pause(1000),
                Monitor(&idle_after),
                Monitor("sendkey ctrl-alt-f6"),
                BACK,
                Monitor("sendkey ctrl-alt-q"),
                Expect {
                    tag: "dispd",
                    text: "protected form Confirm",
                },
                Monitor("sendkey ret"),
                Expect {
                    tag: "logind",
                    text: "desktop session 2 logout committed",
                },
                Expect {
                    tag: "logind",
                    text: "desktop session 2 ended, job empty",
                },
            ]);
            // As above: about 54 s of the steps and 27 s of the guest, so 108 s.
            boot(root, &files, &limited(resume), 150, &[])?;
        }
        if memory == crate::desktop_memory::Memory::EightGiB {
            saved_for(&disk, 1001, b"hello.rs", b"guest only\n")?;
        }
        let original = verify_saved(
            &disk,
            b"hello.rs",
            b"// other view\n// after cancel\nfn main() {\n    // hello from suminine\n}\n// saved twice\n",
        )?;
        if slow && verify_saved(&disk, b".edit-overlap", b"edited")? != original {
            return Err("typing during save was not observed in the original installation".into());
        }
        let recovered = verify_saved(
            &disk,
            b"copy.toml",
            include_bytes!("../../../apps/Edit/app.toml"),
        )?;
        let expected: &[u8] = if memory == crate::desktop_memory::Memory::EightGiB {
            b"new generation\nrestored after logout\nrestored after reboot\n"
        } else {
            b"new generation\n"
        };
        let replacement = verify_saved(&disk, b"new.txt", expected)?;
        let picked = verify_saved(&disk, b"picked.txt", b"picked\n")?;
        if original != recovered || original != picked || original == replacement {
            return Err("incorrect private storage identity after retry or replacement".into());
        }
    }
    if !editor && memory == crate::desktop_memory::Memory::EightGiB {
        // A fresh job and the same disk. The system installation survived
        // removal of the identically named home installation.
        let received = shot("rich-received");
        let reply = shot("plain-received");
        let verified = shot("rich-verified");
        let dropped = shot("drag-confirmed");
        let copied = shot("launcher-copied");
        let mut relay = vec![
            Await {
                tag: "dispd",
                text: "protected form Entry",
            },
            Pause(500),
            Type("shelltest\n"),
            Secret(qemu::Protected("sumi-test-password\n")),
            Expect {
                tag: "logind",
                text: "desktop session 1 verified",
            },
            Pause(700),
            Await {
                tag: "windowd",
                text: "launcher shortcuts registered",
            },
            Monitor("sendkey meta_l-ret"),
            Expect {
                tag: "windowd",
                text: "size=720x440 serial=1",
            },
            front(now, 0),
            Type(
                "security apps && cp -r /sys/share/test/Paper.app applications/ && open -a /applications/Sketch.app\n",
            ),
            Expect {
                tag: "windowd",
                text: "size=400x200 serial=1",
            },
            look::COUNTS,
            Monitor("sendkey meta_l-c"),
            Pause(600),
        ];
        // This list comes late, as it is the first to read all of a bundle that `cp` filled.
        relay.extend(launcher_listed(&launcher, false));
        relay.extend([
            Type("paper"),
            searched(now, "paper"),
            row(now),
            Monitor(&copied),
            Monitor("sendkey shift-f10"),
            Pause(400),
            Monitor("sendkey f2"),
            Pause(400),
            Monitor("sendkey shift-f10"),
            Pause(400),
            Monitor("sendkey ret"),
            Expect {
                tag: "windowd",
                text: "size=600x360 serial=1",
            },
            front(now, 2),
            Pause(500),
            Monitor("sendkey meta_l-v"),
            Pause(750),
            Monitor(&received),
            Monitor("sendkey meta_l-c"),
            Pause(600),
            Monitor("sendkey meta_l-tab"),
            front(now, 1),
            Monitor("sendkey meta_l-v"),
            Pause(750),
            Monitor(&reply),
            Monitor("sendkey meta_l-c"),
            Pause(600),
            Monitor("sendkey meta_l-tab"),
            front(now, 2),
            Monitor("sendkey meta_l-v"),
            Pause(750),
            Monitor(&verified),
            Monitor("sendkey meta_l-tab"),
            Pause(800),
        ]);
        // Sketch is in front. Press in its left (copy) or right (move)
        // half. First try a move over the exposed strip of Suzuri,
        // which only understands copies. Its shell must survive to run
        // Glaze. Interrupt a drag over Paper with a seat switch before
        // the copy, refused move, successful move and removal proof.
        for (i, moving) in [true, true, false, true, true, false]
            .into_iter()
            .enumerate()
        {
            let reset = if i == 0 { 12 } else { 8 };
            relay.extend((0..reset).map(|_| Monitor("mouse_move -110 -110")));
            relay.extend([
                Monitor("mouse_move 110 110"),
                Monitor("mouse_move 40 110"),
                Monitor("mouse_move 0 45"),
            ]);
            if moving {
                relay.extend([Monitor("mouse_move 110 0"), Monitor("mouse_move 110 0")]);
            }
            relay.extend([
                Pause(300),
                Monitor("mouse_button 1"),
                Pause(550),
                Monitor("mouse_move 110 0"),
                Monitor("mouse_move 110 0"),
            ]);
            if !moving {
                relay.extend([Monitor("mouse_move 110 0"), Monitor("mouse_move 110 0")]);
            }
            if i == 0 {
                // Suzuri shows from x=768 on, right of the cascaded Paper.
                relay.extend([Monitor("mouse_move 110 0"), Monitor("mouse_move 90 0")]);
            }
            if i == 1 {
                relay.extend([
                    Pause(550),
                    Monitor("sendkey ctrl-alt-f1"),
                    Expect {
                        tag: "dispd",
                        text: "front 1 matches its buffer",
                    },
                    Monitor("mouse_button 0"),
                    Pause(450),
                    Monitor("sendkey ctrl-alt-f6"),
                    Expect {
                        tag: "windowd",
                        text: "desk presented",
                    },
                    Pause(950),
                ]);
            } else {
                relay.extend([Pause(550), Monitor("mouse_button 0"), Pause(850)]);
            }
        }
        relay.extend([Monitor("sendkey meta_l-tab"), Pause(750), Monitor(&dropped)]);
        relay.extend(look::close(now, small));
        relay.push(front(now, 1));
        relay.extend(look::close(now, small));
        relay.extend([
            front(now, 0),
            // Failed receipt assertions kill the fixture broker. Require an
            // independently installed dynamic client to start afterwards.
            Type("open -a Glaze\n"),
            Expect {
                tag: "windowd",
                text: "size=380x190 serial=1",
            },
            Pause(600),
        ]);
        relay.extend(look::close(now, small));
        relay.extend([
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
        let (denied, live) = (shot("policy-denied"), shot("policy-live"));
        let (saved, replaced) = (shot("policy-saved"), shot("policy-replaced"));
        let [review, guest_policy, restore] = policy::steps(&denied, &live, &saved, &replaced);
        let run = |steps: &[qemu::Step<'_>], timeout| {
            let mut verified = boot_checks(memory, crate::gpu::enabled());
            verified.extend_from_slice(steps);
            boot(root, &files, &limited(verified), timeout, &[])
        };
        // As above: by the host's clock, the time that the steps fix, and the guest's, which can
        // double. Each step that waits has its own limit.
        let runs = [
            // About 62 s and 6 s, so 74 s.
            (relay, 160),
            // About 48 s and 21 s, so 90 s.
            (review, 200),
            // About 97 s and 24 s, so 145 s.
            (guest_policy, 200),
            // About 76 s and 39 s, so 154 s. The guest has needed 59 s too, so 194 s.
            (restore, 220),
        ];
        for (steps, timeout) in runs {
            run(&steps, timeout)?;
        }
        fault::check(&disk, |steps| run(steps, 100))?;
    }
    kura::check_sys_files(&disk, &sys)
}

// Inspect only the isolated test user's private installation on a read-only remount.
fn verify_saved(disk: &Path, name: &[u8], expected: &[u8]) -> Result<Vec<u8>, String> {
    saved_for(disk, 1002, name, expected)
}

fn saved_for(disk: &Path, user: u32, name: &[u8], expected: &[u8]) -> Result<Vec<u8>, String> {
    let file = String::from_utf8_lossy(name);
    let (dir, saved) = find_saved(disk, user, name)?
        .ok_or_else(|| format!("missing {file} after editor close; {}", pictures(disk)))?;
    if saved != expected {
        return Err(format!(
            "{file} has {:?} and not {:?}; {}",
            String::from_utf8_lossy(&saved),
            String::from_utf8_lossy(expected),
            pictures(disk)
        ));
    }
    Ok(dir)
}

/// Where a text went wrong can be seen in the pictures of the boot. They are beside its disk.
fn pictures(disk: &Path) -> String {
    let dir = disk.parent().unwrap_or(disk);
    format!("the pictures of this boot are in {}", dir.display())
}

/// The installation of `user` that has the file `name`, and the first 64 KiB of the file.
fn find_saved(disk: &Path, user: u32, name: &[u8]) -> Result<Option<(Vec<u8>, Vec<u8>)>, String> {
    use sumi_kurafs::{Mode, ObjKind, ROOT_OBJ};
    let mut pool = kura::open_pool(disk, Mode::ReadOnly)?;
    let v = pool
        .volume("desktop/state")
        .map_err(|e| format!("{e:?}"))?
        .ok_or("missing desktop state")?;
    let mut dir = ROOT_OBJ;
    for name in [format!("user-{user}"), user.to_string()] {
        dir = pool
            .lookup(v, dir, name.as_bytes())
            .map_err(|e| format!("{e:?}"))?
            .ok_or_else(|| format!("missing {name}"))?;
    }
    let entries = pool
        .read_dir(v, dir, 0, 256)
        .map_err(|e| format!("{e:?}"))?;
    for e in entries.entries {
        if e.kind != ObjKind::Dir || !e.name.starts_with(b"state-") {
            continue;
        }
        if let Some(obj) = pool.lookup(v, e.obj, name).map_err(|e| format!("{e:?}"))? {
            let mut buf = vec![0; 64 << 10];
            let n = pool
                .read(v, obj, 0, &mut buf)
                .map_err(|e| format!("{e:?}"))?;
            buf.truncate(n);
            return Ok(Some((e.name.to_vec(), buf)));
        }
    }
    Ok(None)
}
