//! Exercise post-assembly application installation on a fresh graphical test disk.
use crate::{MONITOR_SOCKET, boot_files, guest::Guest, image, kura, qemu, std_toolchain};
use std::{fs, path::Path, time::Duration};

mod fault;
pub(crate) mod open;
mod policy;
mod profile;
use profile::boot_checks;

/// Opens the launcher and waits until it is on screen. Letters that are typed before that go to the
/// window below, and on a busy host it can take longer than any fixed pause.
/// The launcher shows its window before it has its list, and keeps letters that come before the
/// list. Return does nothing until the list is there, so a check waits again before it.
const LAUNCHER: [qemu::Step<'static>; 4] = [
    qemu::Step::Monitor("sendkey meta_l-spc"),
    qemu::Step::Within(20),
    qemu::Step::Expect {
        tag: "windowd",
        text: "size=500x320 serial=1",
    },
    qemu::Step::Pause(700),
];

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
    let tools = std_toolchain::ensure_for(root, guest)?;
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
    let out = root.join(crate::boot_parent(guest)).join("sketch-target");
    let status = std_toolchain::build_command(root, &tools, &project.join("Cargo.toml"), &out)?
        .args(["--bin", name])
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("{name} build failed: {status}"));
    }
    let binary = out.join(format!("{}-unknown-sumi/release/{name}", guest.name()));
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
    let image = image::test_image(root, guest, image::Ramdisk::Graphical)?;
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
    let monitor = dir.join(MONITOR_SOCKET);
    let mut cmd = qemu::headless_command(root, &files, qemu::CORES);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    let shot = |label: &str| {
        format!(
            "screendump {} -f png",
            dir.join(format!("{label}.png")).display()
        )
    };
    let installed = shot("installed");
    let ready = shot("compiled");
    let peak = shot("peak");
    let action = shot("action");
    let system = shot("system");
    let filled = shot("filled");
    let captures = ["rust-fude", "c-fude", "rust-launcher", "c-launcher"].map(shot);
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
            text: "launcher shortcuts registered",
        },
        Pause(600),
        Monitor("sendkey meta_l-ret"),
        Await {
            tag: "windowd",
            text: "size=720x440 serial=1",
        },
        Pause(650),
    ]);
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
    let focus_editor = |steps: &mut Vec<qemu::Step<'_>>| {
        steps.extend((0..12).map(|_| Monitor("mouse_move -110 -110")));
        steps.extend((0..5).map(|_| Monitor("mouse_move 110 110")));
        steps.extend([
            Monitor("mouse_move 110 0"),
            Monitor("mouse_move 110 0"),
            Monitor("mouse_move 65 0"),
            Monitor("mouse_button 1"),
            Pause(150),
            Monitor("mouse_button 0"),
            Pause(400),
        ]);
    };
    let restored = shot("restored");
    if editor {
        steps.extend([
            Seen { tag: "windowd", text: "desk ready 1280x800" },
            Type("mkdir documents; echo picked > documents/one.txt\n"),
            Pause(700),
            Type("echo reopen=on > .sumi-desktop; echo documents=on >> .sumi-desktop\n"),
            Pause(500),
            Type("cp -r /sys/share/test/Edit.app applications/\n"),
            Pause(2000),
            Type("cd applications; mv Edit.app incoming\n"),
            Pause(500),
            Type("ls\n"),
            Pause(700),
            Monitor(&installed),
            // Copy an actual Suzuri selection into the new editor job.
            Type("printf '\\033[2J\\033[Hsuminine\\n'\n"),
            Pause(500),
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
            Monitor("sendkey meta_l-c"),
            Pause(500),
            Type("sleep 4 && mv incoming Edit.app &\n"),
            Pause(450),
        ]);
        steps.extend(LAUNCHER);
        steps.extend([
            Type("edit"),
            Pause(450),
            Monitor(&before),
            Pause(5000),
            Monitor(&after),
            Monitor("sendkey shift-f10"),
            Pause(500),
            Monitor(&details),
            Monitor("sendkey shift-f10"),
            Pause(300),
            Monitor("sendkey ret"),
            Expect {
                tag: "windowd",
                text: "size=800x600 serial=1",
            },
            Pause(1000),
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
            Pause(450),
            Monitor(&normal_frame),
            Monitor("mouse_move -78 112"),
        ]);
        steps.extend((0..8).map(|_| Monitor("mouse_move -110 0")));
        steps.extend([
            Monitor("mouse_move -88 26"),
            Pause(300),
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
            Pause(300),
            Monitor("sendkey meta_l-v"),
            Pause(700),
            Type("\n}\n"),
            Pause(700),
            Monitor(&typed),
            Monitor("sendkey ctrl-s"),
            Pause(600),
            Monitor(&save),
            Type("hello.rs\n"),
            Pause(if slow { 150 } else { 900 }),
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
            Pause(800),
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
            Pause(1200),
            Type("// after cancel\n"),
            Pause(600),
            Monitor(&resumed),
            Monitor("sendkey meta_l-esc"),
            Pause(300),
            Monitor("sendkey c"),
            Expect{tag:"windowd",text:"retired launch"},
            Pause(700),
            Monitor("sendkey ctrl-s"),
            Pause(1000),
            Monitor("sendkey meta_l-esc"),
            Pause(300),
            Monitor("sendkey c"),
            Expect {
                tag: "windowd",
                text: "retired launch",
            },
            Pause(700),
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
            Pause(700),
            Type("open -a Edit /sys/share/test/Edit.app/app.toml && sleep 1 && tell Edit quit\n"),
            Expect{tag:"windowd",text:"size=800x600 serial=1"},
            Expect{tag:"windowd",text:"retired launch"},
            Pause(700),
            Type("open -a Edit /sys/share/test/Edit.app/app.toml\n"),
            Expect {
                tag: "windowd",
                text: "size=800x600 serial=1",
            },
            Pause(1600),
            Monitor(&external),
            Monitor("sendkey ctrl-s"),
            Pause(700),
            Type("copy.toml\n"),
            Pause(1200),
            Monitor("sendkey meta_l-o"),
            Expect{tag:"dispd",text:"protected review shown"},
            Pause(400),
            Monitor("sendkey esc"),
            Pause(800),
            Monitor("sendkey meta_l-o"),
            Expect{tag:"dispd",text:"protected review shown"},
            Pause(400),
            Monitor("sendkey 1"),
            Pause(1400),
            Monitor(&picked),
            Monitor("sendkey ctrl-s"),
            Pause(700),
            Type("picked.txt\n"),
            Pause(1400),
            Monitor("sendkey ctrl-o"),
            Pause(800),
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
            Pause(550),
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
            Pause(700),
            Type("export.txt"),
            Pause(400),
            Monitor("sendkey meta_l-s"),
            Expect{tag:"dispd",text:"protected review shown"},
            Pause(400),
            Monitor("sendkey esc"),
            Pause(750),
            Monitor("sendkey meta_l-s"),
            Expect{tag:"dispd",text:"protected review shown"},
            Pause(400),
            Monitor("sendkey s"),
            Pause(1400),
            Monitor("sendkey meta_l-esc"),
            Pause(300),
            Monitor("sendkey c"),
            Expect { tag: "windowd", text: "retired launch" },
            Pause(700),
            // A valid but different manifest must select a fresh generation.
            Type("grep ^picked$ ../documents/export.txt && echo >> Edit.app/app.toml && open -a Edit\n"),
            Expect { tag: "windowd", text: "size=800x600 serial=1" },
            Pause(1000),
            Type("new generation\n"),
            Pause(600),
            Monitor("sendkey ctrl-s"),
            Pause(700),
            Type("new.txt\n"),
            Pause(1400),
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
            steps.extend([
                Monitor("sendkey meta_l-esc"),
                Pause(300),
                Monitor("sendkey c"),
                Expect {
                    tag: "windowd",
                    text: "retired launch",
                },
                Pause(500),
            ]);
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
                steps.extend(LAUNCHER);
                steps.extend([
                    Type(if rust { "sketch" } else { "glaze" }),
                    Pause(900),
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
                Monitor("sendkey meta_l-esc"),
                Pause(300),
                Monitor("sendkey c"),
                Expect {
                    tag: "windowd",
                    text: "retired launch",
                },
                Pause(650),
            ]);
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
            Monitor("sendkey meta_l-esc"),
            Pause(300),
            Monitor("sendkey c"),
            Expect {
                tag: "windowd",
                text: "retired launch",
            },
            Pause(650),
        ]);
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
            // Wait for each mapping before issuing the next shortcut.
            for text in [
                "roots: 3, children: 0, mapped: 3",
                "roots: 4, children: 0, mapped: 4",
                "roots: 5, children: 0, mapped: 5",
            ] {
                steps.extend([
                    Pause(750),
                    Monitor("sendkey meta_l-ret"),
                    Expect {
                        tag: "windowd",
                        text,
                    },
                    // Mapping precedes the first acknowledged frame. Sending
                    // another shortcut before that acknowledgement can race
                    // the outstanding request on the launcher connection.
                    Expect {
                        tag: "windowd",
                        text: "client frame 1 pid ",
                    },
                ]);
            }
            steps.extend([
                Pause(800),
                Monitor(&peak),
                Type("open -a Glaze || exit\n"),
                Expect {
                    tag: "windowd",
                    text: "retired launch",
                },
                Pause(850),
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
                Monitor("sendkey meta_l-esc"),
                Pause(300),
                Monitor("sendkey c"),
                Expect {tag:"windowd",text:"retired launch"},
                Pause(500),
                // The text console has no desktop, so the three programs are
                // refused there, and sudo asks only after that. It can install
                // system-wide only via a separate administrator decision.
                Monitor("sendkey ctrl-alt-f1"),
                Pause(500),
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
                Pause(900),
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
    qemu::run_until(
        cmd,
        &steps,
        &crate::fail_on(&[
            ("windowd", "desktop stopped"),
            ("logind", "desktop broker disconnected"),
            (
                "logind",
                if editor {
                    "desktop session 3 ended"
                } else {
                    "desktop session 1 ended"
                },
            ),
            ("init", "appd crashed"),
        ]),
        false,
        // The editor's walk needs 152 to 154 s on a quiet host, nearly all of it fixed pauses. At
        // load 25 it needed 158 s and was not at its end. The walk of the applications needs about
        // 110 s. A step without a limit of its own that never comes costs all of this: a terminal
        // with the focus writes about two lines a second, so the boot is never silent.
        Duration::from_secs(if editor { 200 } else { 165 }),
        Some(&monitor),
        &qemu::Console::live(),
    )?;
    if editor {
        if memory == crate::desktop_memory::Memory::EightGiB {
            // Change the firmware display mode on the disposable ESP only.
            // Reuse the same Kura disk, account records and saved placements.
            image::assemble(root, &image, "sumi.boot=graphical", Some((1920, 1200)), &files)?;
            let mut reboot = qemu::headless_command(root, &files, qemu::CORES);
            reboot
                .arg("-monitor")
                .arg(format!("unix:{},server,nowait", monitor.display()));
            let after_reboot = shot("after-reboot");
            let guest_edit = shot("guest-edit");
            let alongside = shot("alongside");
            let idle_before = shot("idle-before");
            let idle_after = shot("idle-after");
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
                    Expect { tag: "windowd", text: "size=1912x1138 serial=2" },
                    Pause(450),
                    Monitor("mouse_move 0 -112"),
                    Monitor("mouse_button 2"),
                    Pause(160),
                    Monitor("mouse_button 0"),
                    Pause(450),
                    Monitor("sendkey r"),
                    Expect { tag: "windowd", text: "size=800x600 serial=3" },
                    Pause(450),
                    Monitor("sendkey ctrl-end"),
                    Pause(300),
                    Type("restored after reboot\n"),
                    Pause(500),
                    Monitor("sendkey ctrl-s"),
                    // Race the first delayed write with a window close.
                    Pause(if slow { 150 } else { 1300 }),
                    Monitor("sendkey meta_l-esc"),
                    Pause(300),
                    Monitor("sendkey c"),
                    Expect {
                        tag: "windowd",
                        text: "retired launch",
                    },
                    Pause(800),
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
                    Pause(700),
                    Monitor("sendkey meta_l-ret"),
                    Expect {
                        tag: "windowd",
                        text: "size=720x440 serial=1",
                    },
                    Pause(700),
                    // This account starts with neither the home installation
                    // nor anything else of the previous user's. It can install its own.
                    Type(
                        "! ls applications/Edit.app && cp -r /sys/share/test/Edit.app applications/ && open -a Edit\n",
                    ),
                    Expect {
                        tag: "windowd",
                        text: "size=800x600 serial=1",
                    },
                    Pause(1000),
                    Type("guest only\n"),
                    Pause(500),
                    Monitor("sendkey ctrl-s"),
                    Pause(700),
                    Type("hello.rs\n"),
                    Pause(1500),
                    Monitor(&guest_edit),
                    // Run a separately packaged SDK project beside Edit and
                    // Suzuri. A stale terminal repaint cannot satisfy both
                    // the third mapping and Sketch's distinct frame size.
                    Monitor("sendkey meta_l-tab"),
                    Pause(600),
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
                    Monitor("sendkey meta_l-esc"),
                    Pause(300),
                    Monitor("sendkey c"),
                    Expect { tag: "windowd", text: "retired launch" },
                    Pause(500),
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
                    Pause(500),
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
                    Pause(800),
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
            qemu::run_until(
                reboot,
                &resume,
                &crate::fail_on(&[
                    ("windowd", "desktop stopped"),
                    ("logind", "desktop broker disconnected"),
                    ("init", "appd crashed"),
                ]),
                false,
                Duration::from_secs(115),
                Some(&monitor),
                &qemu::Console::live(),
            )?;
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
            Pause(900),
            Type(
                "security apps && cp -r /sys/share/test/Paper.app applications/ && open -a /applications/Sketch.app\n",
            ),
            Expect {
                tag: "windowd",
                text: "size=400x200 serial=1",
            },
            Pause(900),
            Monitor("sendkey meta_l-c"),
            Pause(600),
        ];
        relay.extend(LAUNCHER);
        relay.extend([
            Type("paper"),
            // This list comes late, as it is the first to read all of a bundle that `cp` filled.
            Pause(2000),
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
            Pause(900),
            Monitor("sendkey meta_l-v"),
            Pause(750),
            Monitor(&received),
            Monitor("sendkey meta_l-c"),
            Pause(600),
            Monitor("sendkey meta_l-tab"),
            Pause(650),
            Monitor("sendkey meta_l-v"),
            Pause(750),
            Monitor(&reply),
            Monitor("sendkey meta_l-c"),
            Pause(600),
            Monitor("sendkey meta_l-tab"),
            Pause(650),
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
        relay.extend([
            Monitor("sendkey meta_l-tab"),
            Pause(750),
            Monitor(&dropped),
            Monitor("sendkey meta_l-esc"),
            Pause(350),
            Monitor("sendkey c"),
            Expect {
                tag: "windowd",
                text: "retired launch",
            },
            Pause(750),
            Monitor("sendkey meta_l-esc"),
            Pause(350),
            Monitor("sendkey c"),
            Expect {
                tag: "windowd",
                text: "retired launch",
            },
            Pause(750),
            // Failed receipt assertions kill the fixture broker. Require an
            // independently installed dynamic client to start afterwards.
            Type("open -a Glaze\n"),
            Expect {
                tag: "windowd",
                text: "size=380x190 serial=1",
            },
            Pause(600),
            Monitor("sendkey meta_l-esc"),
            Pause(350),
            Monitor("sendkey c"),
            Expect {
                tag: "windowd",
                text: "retired launch",
            },
            Pause(600),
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
            let mut reboot = qemu::headless_command(root, &files, qemu::CORES);
            reboot
                .arg("-monitor")
                .arg(format!("unix:{},server,nowait", monitor.display()));
            let mut verified = boot_checks(memory, crate::gpu::enabled());
            verified.extend_from_slice(steps);
            qemu::run_until(
                reboot,
                &verified,
                &crate::fail_on(&[
                    ("windowd", "desktop stopped"),
                    ("logind", "desktop broker disconnected"),
                    ("init", "appd crashed"),
                ]),
                false,
                Duration::from_secs(timeout),
                Some(&monitor),
                &qemu::Console::live(),
            )
        };
        // These need about 70, 75, 120 and 115 s. Most of it goes into the keys, about 50 ms each.
        for (steps, timeout) in [(relay, 110), (review, 120), (guest_policy, 180), (restore, 180)] {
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
            let mut buf = vec![0; expected.len() + 1];
            let n = pool
                .read(v, obj, 0, &mut buf)
                .map_err(|e| format!("{e:?}"))?;
            if &buf[..n] == expected {
                return Ok(e.name.to_vec());
            }
            return Err(format!("unexpected saved editor contents ({n} bytes)"));
        }
    }
    Err(format!(
        "missing {} after editor close",
        String::from_utf8_lossy(name)
    ))
}
