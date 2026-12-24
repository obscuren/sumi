//! What a person does with `open`, `tell` and `security`: the commands of the guide, letter for
//! letter, the choice between two apps, and what these programs refuse.
//!
//! The appd of this check is the real one, without the probes of applications-check.
use super::{Fixture, boot_checks, bundle, policy};
use crate::{
    MONITOR_SOCKET, boot_files,
    guest::Guest,
    image, kura,
    qemu::{self, Protected, Step, Step::*},
};
use std::{fs, path::Path, time::Duration};

const GUIDE: &str = include_str!("../../../../docs/users/applications/install-apps.md");

/// The commands of the guide in the section `heading` that begin with `start`.
fn guide(heading: &str, start: &str) -> &'static str {
    let section = GUIDE
        .split_once(&format!("\n{heading}\n"))
        .unwrap_or_else(|| panic!("the guide has no section {heading}"))
        .1;
    let section = section.split("\n#").next().unwrap();
    section
        .split("```sh\n")
        .skip(1)
        .filter_map(|block| block.split("```").next())
        .find(|block| block.starts_with(start))
        .unwrap_or_else(|| panic!("no command {start} under {heading}"))
}

/// Two builds of one app for text, an app for its own type, and scripts for the shell.
fn fixtures(root: &Path, guest: Guest, dir: &Path) -> Result<Vec<image::SysFile>, String> {
    let source = dir.join(format!("Open-{}", std::process::id()));
    let mut files = Vec::new();
    let text = include_str!("../fixtures/text.rs");
    let newer = text.replace("const BUILD: u32 = 1;", "const BUILD: u32 = 2;");
    assert_ne!(text, newer);
    let sketch = Fixture {
        name: "Sketch",
        main: text,
        manifest: r#"
[files]
accepts = ["text/plain"]

[actions.file]
description = "Say which file it has"
result = "string"
caller = "user"
"#,
        ..Fixture::default()
    };
    let dependencies = [
        ("sumi-proto", "crates", ""),
        ("sumi-app", "user-std", ""),
        ("sumi-rt", "user", ", features = [\"std\"]"),
    ]
    .map(|(name, dir, more)| {
        let path = root.join(dir).join(name);
        format!("{name} = {{ path = {path:?}{more} }}\n")
    })
    .concat();
    let peek = Fixture {
        name: "Peek",
        main: include_str!("../fixtures/peek.rs"),
        dependencies: &dependencies,
        manifest: r#"
[files]
accepts = ["application/x-peek"]

[types."application/x-peek"]
name = "Peek file"
extensions = ["peek"]

[permissions.essential]
geometry = "Look at the windows"

[actions.report]
description = "Say what it could reach"
result = "string"
caller = "user"
"#,
    };
    let sketch2 = Fixture {
        main: &newer,
        ..sketch
    };
    for (to, app) in [
        ("share/test/1", sketch),
        ("share/test/2", sketch2),
        ("share/test", peek),
    ] {
        fs::create_dir(&source).map_err(|e| e.to_string())?;
        files.extend(bundle(root, guest, &source, to, app)?);
        fs::remove_dir_all(&source).map_err(|e| e.to_string())?;
    }
    for (name, text) in [
        ("prepare", include_str!("../fixtures/open-prepare.sh")),
        ("refused", include_str!("../fixtures/open-refused.sh")),
    ] {
        files.push(image::SysFile {
            path: format!("share/test/{name}"),
            mode: 0o644,
            data: text.into(),
        });
    }
    Ok(files)
}

const FIRST: Step = window("size=420x210 serial=1");
const SECOND: Step = window("size=440x220 serial=1");
const EDIT: Step = window("size=800x600 serial=1");
const fn window(text: &'static str) -> Step<'static> {
    Expect {
        tag: "windowd",
        text,
    }
}
/// A permission question.
const REVIEW: Step = Expect {
    tag: "dispd",
    text: "protected review shown",
};
/// An app ended.
const GONE: Step = window("retired launch");
/// The window that comes up at the end of a line of commands shows that those before the last one
/// worked, and that the last one started the right app. Whether that app took its file is not
/// known from the window. It has the keyboard then, so it is closed before the next line.
fn shown(line: &'static str, window: Step<'static>) -> Vec<Step<'static>> {
    let mut steps = vec![Type(line), window];
    steps.extend(policy::close());
    steps
}

/// The admin box of `sudo`, allowed.
fn allow(granted: &'static str) -> [Step<'static>; 5] {
    [
        Expect {
            tag: "dispd",
            text: "prompt on 6",
        },
        Pause(500),
        Secret(Protected("sumi-test-password\n")),
        Expect {
            tag: "privd",
            text: granted,
        },
        Pause(300),
    ]
}
/// The number of an app, for a question that is on the screen by then.
fn answer(number: &'static str) -> [Step<'static>; 2] {
    [Pause(2500), Type(number)]
}

/// Install, replace and remove an app as the guide says, and choose what opens a file.
fn choose() -> Vec<Step<'static>> {
    let everybody = "### Copy it for everybody";
    let replace = "### Replace the copy for everybody";
    let mut steps = policy::login("shelltest\n").to_vec();
    steps.extend([
        Type(". /sys/share/test/prepare\n"),
        Pause(1500),
        // For everybody. The program must stay one, and the icon must be there.
        Type(guide(everybody, "mkdir")),
    ]);
    steps.extend(allow("run-as-root cp for shelltest: granted (password)"));
    steps.extend([Pause(1000), Type(guide(everybody, "rm"))]);
    steps.extend(shown(
        concat!(
            "cd /applications/Sketch.app && ls -l bin | grep '^-rwxr-xr-x.*Sketch'",
            " && ls -l resources | grep icon.svg && cd && ! ls /tmp/sketch-install",
            " && open /applications/Sketch.app\n",
        ),
        FIRST,
    ));
    steps.extend([
        Type("rm -r downloads/Sketch.app && cp -r /sys/share/test/2/Sketch.app downloads\n"),
        Pause(1500),
        // `sudo` was allowed a moment ago, and still asks twice in a Suzuri window.
        Type(guide(replace, "mkdir")),
    ]);
    steps.extend(allow("run-as-root rm for shelltest: granted (password)"));
    steps.extend(allow("run-as-root cp for shelltest: granted (password)"));
    steps.extend([Pause(1000), Type(guide(replace, "rm"))]);
    steps.extend(shown("open /applications/Sketch.app\n", SECOND));
    steps.push(Type(guide("## Remove an app", "sudo")));
    steps.extend(allow("run-as-root rm for shelltest: granted (password)"));
    // Edit alone, by the end of the name, by the contents, and as a kind of plain text.
    steps.extend(shown(
        concat!(
            "! ls -d /applications/Sketch.app && cp -r /sys/share/test/Edit.app applications",
            " && open notes.txt\n",
        ),
        EDIT,
    ));
    steps.extend(shown("open README\n", EDIT));
    steps.extend(shown("open x.rs\n", EDIT));
    // A second app for text. The first `open` needs an answer: where it cannot ask, it lists the
    // apps and opens nothing, and the line stops if it does open. Once the question is answered,
    // a later `open` does not ask. Edit comes only if Sketch had the file and `tell` ended it.
    steps.extend([
        Type("rm -r downloads/Sketch.app; cp -r /sys/share/test/1/Sketch.app downloads\n"),
        Pause(1500),
    ]);
    let own = guide("## Install an app for yourself", "cp");
    steps.extend(shown(own, FIRST));
    steps.push(Type(concat!(
        "! open x.rs 2> why && grep '^  2  Sketch, ' why && ! tell Sketch",
        " && open x.rs && test \"$(tell Sketch file)\" = 'x.rs: fn main() {}'",
        " && sleep 2 && tell Sketch quit && open -a Edit\n",
    )));
    steps.push(Pause(1500));
    steps.extend(answer("2\n"));
    steps.extend([FIRST, GONE, EDIT]);
    steps.extend(policy::close());
    steps.extend(shown("open x.rs\n", FIRST));
    // The choice stays with a newer build.
    steps.extend([
        Type("rm -r downloads/Sketch.app; cp -r /sys/share/test/2/Sketch.app downloads\n"),
        Pause(1500),
        Type(guide("### Replace your own copy", "ls")),
        Pause(1500),
    ]);
    steps.extend(shown("open x.rs\n", SECOND));
    // Choose again, and by name.
    steps.push(Type("open --ask x.rs\n"));
    steps.extend(answer("1\n"));
    steps.push(EDIT);
    steps.extend(policy::close());
    steps.extend(shown("open x.rs\n", EDIT));
    // The second one gives the running app a file and opens no window. Sketch could also end by
    // itself then, so its end proves nothing alone. Edit comes only if the whole line worked.
    // Sketch gets time to show its window before it has to quit.
    steps.extend([
        Type(concat!(
            "open -a Sketch --always x.rs && open -a Sketch --always x.rs",
            " && sleep 2 && tell Sketch quit && open -a Edit\n",
        )),
        SECOND,
        GONE,
        EDIT,
    ]);
    steps.extend(policy::close());
    steps.extend(shown("open x.rs\n", SECOND));
    // The next boot finds a home from before there was such a folder.
    steps.extend([Type("mv applications apps\n"), Pause(1000)]);
    steps.extend(policy::logout());
    steps
}

/// An older home, the launcher, what is refused, and a lock during a permission question.
fn refuse() -> Vec<Step<'static>> {
    let mut steps = policy::login("shelltest\n").to_vec();
    // The choice counts again once its app is back.
    steps.extend(shown(
        concat!(
            "ls -ld applications | grep '^drwxr-xr-x.* shelltest ' && test -z \"$(ls applications)\"",
            " && cp -r apps/Edit.app applications && cp -r apps/Sketch.app applications",
            " && open x.rs\n",
        ),
        SECOND,
    ));
    steps.extend([
        // The name is typed as soon as the launcher shows, and Enter follows later. Whether the
        // list was there first is not known here. sumi-shell's host test
        // `text_typed_before_the_list_picks_from_the_list_that_comes` covers that.
        Type("mv applications/Sketch.app . && mv Sketch.app applications\n"),
        Pause(700),
        Monitor("sendkey meta_l-spc"),
        window("size=500x320 serial=1"),
        Type("sketch"),
        Pause(3000),
        Monitor("sendkey ret"),
        SECOND,
    ]);
    steps.extend(policy::close());
    // Sketch runs during the refusals. One that wrongly works can end it, so the end of Sketch
    // proves nothing alone. Edit comes only if the whole line worked.
    steps.extend([
        Type(concat!(
            "open x.rs && . /sys/share/test/refused",
            " && test \"$(tell Sketch file)\" = 'x.rs: fn main() {}' && tell Sketch quit",
            " && open -a Edit\n",
        )),
        SECOND,
        GONE,
        EDIT,
    ]);
    steps.extend(policy::close());
    steps.extend([
        // A lock takes a permission question back. Peek tries the other two files by these paths.
        Type(concat!(
            "echo secret > a.peek; echo private > beside.txt; cp beside.txt secret.peek",
            "; cp -r /sys/share/test/Peek.app applications; test -f /home/shelltest/beside.txt",
            " && test -f /home/shelltest/secret.peek && open a.peek\n",
        )),
        REVIEW,
        Pause(450),
        Monitor("sendkey ctrl-alt-l"),
        Expect {
            tag: "dispd",
            text: "protected form Entry",
        },
        Pause(500),
        Secret(Protected("sumi-test-password\n")),
        Expect {
            tag: "logind",
            text: "desktop session 1 verified",
        },
        window("desk presented"),
        Pause(700),
        // Nothing started and nothing was kept, so the next `open` asks again. Then the app
        // reaches nothing but the one file that it was opened with.
        Type(concat!(
            "security apps > rights && grep '^No app has asked for anything$' rights",
            " && ! tell Peek && open a.peek",
            " && test \"$(tell Peek report)\" = 'has: secret. reached: nothing'",
            " && security apps > rights",
            " && grep '^home Peek[.]app allowed=- denied=- live=geometry$' rights",
            " && tell Peek quit && grep '^secret$' a.peek && grep '^private$' beside.txt",
            " && grep '^private$' secret.peek && open -a Sketch\n",
        )),
        REVIEW,
        Pause(450),
        Monitor("sendkey o"),
        SECOND,
    ]);
    steps.extend(policy::close());
    steps.extend(policy::logout());
    steps
}

pub(crate) fn check(root: &Path, guest: Guest) -> Result<(), String> {
    let mut image = image::test_image(root, guest, image::Ramdisk::Graphical)?;
    image.use_shipped_policy(root)?;
    let files = boot_files(root, &format!("open-{}", std::process::id()), &image)?;
    image::assemble(root, &image, "sumi.boot=graphical", None, &files)?;
    let dir = root.join(files.esp.parent().unwrap());
    let mut sys = image.sys().ok_or("missing test sys volume")?.to_vec();
    for mut file in crate::sdk::editor_files(root, guest, false)? {
        file.path.insert_str(0, "share/test/");
        sys.push(file);
    }
    sys.extend(fixtures(root, guest, &dir)?);
    let disk = root.join(&files.disk);
    kura::sync_sys(&disk, &sys, kura::now_ns())?;
    let monitor = dir.join(MONITOR_SOCKET);
    for steps in [choose(), refuse()] {
        let mut cmd = qemu::headless_command(root, &files, qemu::CORES);
        cmd.arg("-monitor")
            .arg(format!("unix:{},server,nowait", monitor.display()));
        let mut all = boot_checks(crate::desktop_memory::selected(), crate::gpu::enabled());
        all.extend(steps);
        qemu::run_until(
            cmd,
            &all,
            &crate::fail_on(&[
                ("windowd", "desktop stopped"),
                ("logind", "desktop broker disconnected"),
                ("init", "appd crashed"),
            ]),
            false,
            Duration::from_secs(240),
            Some(&monitor),
            &qemu::Console::live(),
        )?;
    }
    kura::check_sys_files(&disk, &sys)
}

#[test]
fn types_the_commands_of_the_guide() {
    // Without them the steps would panic. And each must be what its step expects.
    let count = |steps: Vec<Step>, of: &str| {
        let typed = steps.iter().filter_map(|s| match s {
            Type(text) => Some(text.matches(of).count()),
            _ => None,
        });
        typed.sum::<usize>()
    };
    assert_eq!(count(choose(), "sudo "), 4);
    assert_eq!(count(choose(), "/tmp/sketch-install &&\n"), 4);
    assert_eq!(count(choose(), "rm -r ~/applications/Sketch.app &&\n"), 1);
    let boxes = choose()
        .iter()
        .filter(|s| matches!(s, Expect { tag: "privd", .. }))
        .count();
    assert_eq!(boxes, 4);
}
