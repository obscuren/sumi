//! `kokoro-check`: Kokoro, the assistant, on the desktop of `elements-check`, with `llmfake` as the
//! only model. `llmfake` keeps each question that it is sent, so the disk says what Kokoro sent and
//! that it sent nothing else. The sealed Kokoro of this boot image also tries to reach the network,
//! and its title says what came of it. It tells `llmfake` that title, the model and what the window shows
//! of the other windows, each time that this changes. `llmfake` keeps it apart from the questions, and a
//! shell reads it there. A sealed app has no other way to say something: it cannot export an action, and
//! it has no log and no file.
use super::{
    Act, Added, Colour, DARK, Do, LIMIT, Look, SMALL, See, acceptance, boot, close, key, log, open,
    pause, shots, steps, tidy, words,
};
use crate::{guest::Guest, image::SysFile, qemu::Step};
use std::{fs, path::Path};

/// Where `llmfake` keeps the questions, for `shelltest`'s shell.
const LLMFAKE: &str = "\
# The model of this check. It keeps the questions in /tmp, so it starts after `ramfsd`.
[service llmfake]
parent = init
program = /sys/services/llmfake
args = --keep /tmp/asked
restart = never
stop_wait = 1
ns = /boot /svc/net /tmp
";
/// `/etc/models.toml`: the first model of `user/testconf/models.toml`, and no other.
const MODELS: &str = r#"default = "fake"

[model.fake]
kind = "chat-completions"
address = "http://127.0.0.1:8081/v1"
model = "fake"
place = "The test server"
plain_http = true
"#;
/// Typed before Kokoro is there. The first line changes the title of the terminal, at the next prompt. The
/// other waits until the last that Kokoro says is its result for the network, the model of this check, and
/// this terminal with its folder and what is selected in it, which only the terminal itself can say. If
/// Kokoro lost the front during a look, `cannot` is there for a while, so that is no end yet. But nothing
/// takes the front from it here, so it must not once have been without the list.
const OPENED: [&str; 2] = [
    "cd /tmp\n",
    "until tail -n 1 asked/shown \
     | grep 'no network service.*fake on this.*Suzuri.*/tmp, nothing selected' \
     | grep -v cannot; do sleep 1; done; \
     ! grep 'cannot look' asked/shown && /sys/share/test/signal 330 230\n",
];
/// Typed before Kokoro comes to the front again. It was in front before the folder changed and not after
/// it, so it shows the new title only if it looks again.
const AGAIN: [&str; 2] = [
    "cd /sys\n",
    "until tail -n 1 /tmp/asked/shown \
     | grep 'no network service.*fake on this.*Suzuri.*/sys, nothing selected' \
     | grep -v cannot; do sleep 1; done; /sys/share/test/signal 340 240\n",
];
/// Nothing was asked. Then `ask` asks, and that is there, so `llmfake` does keep what it is asked.
const ASKED: &str = "test ! -e /tmp/asked/1 && ask hello && test -e /tmp/asked/1 \
                     && test ! -e /tmp/asked/2 && /sys/share/test/signal 320 220\n";
/// Without `llmfake` nothing here proves anything.
///
/// If Kokoro cannot read a window at the first try, it tries again by itself, and the shell sees only that
/// all is well. So `llmfake` counts those tries in the log. On a slow machine one can fail. But Kokoro comes
/// to the front four times here. With four such lines most first tries failed, and a machine that is
/// too slow for that fails too.
const FAIL_ON: [(&str, &str); 3] = [
    ("llmfake", "llmfake: FAIL "),
    ("init", "llmfake crashed"),
    ("llmfake", "windows it could not see so far: 4"),
];

/// The services of the second stage, with `llmfake` after `ramfsd`.
fn with_llmfake(text: &str) -> Result<String, String> {
    let (before, ramfsd) = text
        .split_once("[service ramfsd]\n")
        .ok_or("no ramfsd among the services of the desktop")?;
    let (ramfsd, after) = ramfsd.split_once("\n\n").ok_or("no service after ramfsd")?;
    Ok(format!(
        "{before}[service ramfsd]\n{ramfsd}\n\n{LLMFAKE}\n{after}"
    ))
}

/// Builds the program `name` of `user-std` for this check, with a folder of its own for the output, so
/// that nothing of it gets into an image that is built later.
fn program(root: &Path, guest: Guest, name: &str, options: &[&str]) -> Result<Vec<u8>, String> {
    let manifest = root.join("user-std/Cargo.toml");
    let mut args = vec!["-p", name, "--locked"];
    args.extend(options);
    let path = acceptance::build_with(root, guest, &manifest, name, &args)?;
    fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))
}

/// What this check adds to the disk and to the boot image.
fn added(root: &Path, guest: Guest) -> Result<Added, String> {
    let kokoro = program(root, guest, "kokoro", &["--features", "guest-check"])?;
    let llmfake = program(root, guest, "llmfake", &[])?;
    let probe = include_str!("../fixtures/probe.rs");
    let probe = acceptance::app(root, guest, "Probe", probe)?;
    Ok(with(kokoro, llmfake, probe))
}

/// The same from the programs, and the files of Probe.
fn with(kokoro: Vec<u8>, llmfake: Vec<u8>, probe: Vec<SysFile>) -> Added {
    let manifest = include_bytes!("../../../../user-std/kokoro/Kokoro.app/app.toml");
    let file = |path: &str, mode, data| SysFile {
        path: path.into(),
        mode,
        data,
    };
    let mut sys = vec![
        file("services/llmfake", 0o755, llmfake),
        // The same program for a person's own applications, where it has no rights.
        file("share/test/Kokoro.app/app.toml", 0o644, manifest.to_vec()),
        file("share/test/Kokoro.app/bin/kokoro", 0o755, kokoro.clone()),
    ];
    sys.extend(probe);
    Added {
        name: "kokoro",
        sys,
        etc: vec![("models.toml".into(), MODELS.into())],
        services: with_llmfake,
        kokoro: Some(kokoro),
        fail_on: &FAIL_ON,
    }
}

/// Milliseconds without a key after a window went. The clock of a guest on a busy host runs at half speed.
const REST: u64 = 1200;
/// In the title of Kokoro in front, between the words and the buttons.
const TITLE: Look = Colour((428, -12), DARK);

/// From a terminal in front: Kokoro opens and shows that terminal, also when it comes back to the
/// front, and nobody was asked anything for that.
fn walk() -> Vec<Act> {
    let place = &SMALL;
    let mut acts = vec![
        Do(Step::Await {
            tag: "llmfake",
            text: "llmfake: ready",
        }),
        Do(Step::Type(
            "test -d /tmp/asked && test ! -e /tmp/asked/1 && /sys/share/test/signal 310 210\n",
        )),
        log("size=310x210 serial=1"),
        log("retired launch"),
        // The terminal gets no key before nothing was typed for 500 ms (D7e).
        pause(REST),
    ];
    // The shell is behind Kokoro from here on, and says by a window when Kokoro shows the right things.
    // That window takes the front and gives it back, and Kokoro looks again.
    acts.extend(OPENED.map(|line| Do(Step::Type(line))));
    acts.extend(open(
        place,
        // It has drawn before, closed, so its first picture here has another number.
        ("kokoro", "size=640x480 serial="),
        "terminal",
        ["field", "launcher"],
    ));
    acts.extend([
        See("first", vec![TITLE]),
        log("size=330x230 serial=1"),
        log("retired launch"),
        pause(REST),
        See("open", vec![TITLE]),
        key("sendkey meta_l-tab"),
        See("terminal-again", vec![place.terminal()]),
    ]);
    acts.extend(AGAIN.map(|line| Do(Step::Type(line))));
    acts.extend([
        key("sendkey meta_l-tab"),
        log("size=340x240 serial=1"),
        log("retired launch"),
        pause(REST),
        See("again", vec![TITLE]),
    ]);
    acts.extend(close(place, "menu"));
    acts.extend([
        Do(Step::Type(ASKED)),
        log("size=320x220 serial=1"),
        log("retired launch"),
    ]);
    acts
}

pub(crate) fn check(root: &Path, guest: Guest) -> Result<(), String> {
    let shots = shots(root, guest, "kokoro", &SMALL)?;
    println!("xtask: pictures of Kokoro: {}", shots.display());
    let words = words(&SMALL, walk(), &shots);
    let ran = boot(
        root,
        guest,
        SMALL.screen,
        added(root, guest)?,
        &steps(&words),
        LIMIT,
    );
    tidy(&words);
    ran
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qemu;

    #[test]
    fn llmfake_starts_after_ramfsd_on_this_disk_only() {
        let first = include_str!("../../../../user/testconf/desktop.conf");
        let shipped = include_str!("../../../../user/testconf/desktop-system.conf");
        assert!(!shipped.contains("llmfake"));
        let text = with_llmfake(shipped).unwrap();
        assert_eq!(text.replacen(&format!("{LLMFAKE}\n"), "", 1), shipped);
        let (_, config) = sumi_config::two_stage(first, &text).unwrap();
        let at = |name: &str| config.nodes.iter().position(|n| n.name == name).unwrap();
        assert_eq!(at("llmfake"), at("ramfsd") + 1);
        let its = &config.nodes[at("llmfake")];
        assert_eq!(its.program.as_deref(), Some("/sys/services/llmfake"));
        assert_eq!(its.args, ["--keep", "/tmp/asked"]);
        assert_eq!(its.ns, ["/boot", "/svc/net", "/tmp"]);
        assert!(its.grants.is_empty() && its.publish.is_empty());

        assert!(with_llmfake("[service logind]\n").is_err());
    }

    /// The disk of the `fude-net` boot has the same entry, and `llmd`'s tests read that one.
    #[test]
    fn the_only_model_is_that_of_the_other_checks() {
        let all = include_str!("../../../../user/testconf/models.toml");
        let (default, entry) = MODELS.split_once("\n\n").unwrap();
        assert!(all.contains(&format!("\n{default}\n")) && all.contains(entry));
        assert_eq!(MODELS.matches("[model.").count(), 1);
    }

    #[test]
    fn the_steps_of_kokoro_check_name_real_lines() {
        for (source, line) in [
            (
                include_str!("../../../../user-std/llmfake/src/main.rs"),
                "llmfake: ready",
            ),
            (
                include_str!("../../../../user-std/kokoro/src/main.rs"),
                ".size(640, 480)",
            ),
            // What must not be there, and what has to be.
            (
                include_str!("../../../../user-std/kokoro/src/shown.rs"),
                "cannot look at the windows now",
            ),
            (
                include_str!("../../../../user-std/kokoro/src/shown.rs"),
                "\"nothing selected\"",
            ),
            (
                include_str!("../../../../user-std/llmfake/src/lib.rs"),
                "self.dir.join(\"shown\")",
            ),
            // `llmfake` counts by the words of Kokoro.
            (
                include_str!("../../../../user-std/kokoro/src/shown.rs"),
                "Kokoro cannot see {} now, so only its name goes along.",
            ),
            (
                include_str!("../../../../user-std/kokoro/src/shown.rs"),
                "Kokoro cannot look at the windows now.",
            ),
            (
                include_str!("../../../../user-std/llmfake/src/lib.rs"),
                "windows it could not see so far: {n}",
            ),
        ] {
            assert!(source.contains(line), "{line}");
        }
        let words = words(&SMALL, walk(), Path::new("shots"));
        let mut steps = steps(&words);
        steps.retain(|step| !matches!(step, Step::Within(_)));
        let frame = |size: &str| {
            format!(
                "26.866  windowd  client frame 1 pid 39 read+convert=4623us submit=943us size={size} serial=1"
            )
        };
        let gone = || "27.100  windowd  retired launch 3 (closed its window)".to_string();
        let lines = [
            "4.100  llmfake  llmfake: ready".to_string(),
            frame("310x210"),
            gone(),
            frame("500x320"),
            frame("640x480"),
            frame("330x230"),
            gone(),
            frame("340x240"),
            gone(),
            gone(),
            frame("320x220"),
            gone(),
        ];
        let all: Vec<_> = lines.iter().map(String::as_str).collect();
        assert_eq!(qemu::replay(&steps, &FAIL_ON, &all), Ok(true));
        for missing in 0..all.len() {
            let mut fewer = all.clone();
            fewer.remove(missing);
            assert_eq!(
                qemu::replay(&steps, &FAIL_ON, &fewer),
                Ok(false),
                "without line {missing}"
            );
        }
        // A slow `windowd` now and then is in the log, and no more. Never at the first try is a fault.
        let times = times_in_front();
        let blind = |n| {
            format!(
                "44.1  llmfake  llmfake: kept what Kokoro shows; windows it could not see so far: {n}"
            )
        };
        let mut seldom = lines.to_vec();
        seldom.splice(5..5, (1..times).map(blind));
        let seldom: Vec<_> = seldom.iter().map(String::as_str).collect();
        assert_eq!(qemu::replay(&steps, &FAIL_ON, &seldom), Ok(true));
        assert!(qemu::replay(&steps, &FAIL_ON, &[&blind(times)]).is_err());
        // Without the model, the boot ends at once.
        for bad in [
            "4.100  llmfake  llmfake: FAIL bind 8081: in use",
            "4.200  init  llmfake crashed (exit 1)",
        ] {
            assert!(qemu::replay(&steps, &FAIL_ON, &[bad]).is_err(), "{bad}");
        }
    }

    /// How often Kokoro comes to the front in this walk, and so looks: when it opens, when the person
    /// goes back to it, and after each window that the shell opens in front of it.
    fn times_in_front() -> usize {
        let acts = walk();
        let is =
            |act: &Act, line: &str| matches!(act, Do(Step::Expect { text, .. }) if *text == line);
        let opens = acts.iter().position(|act| is(act, "size=640x480 serial="));
        let after = &acts[opens.unwrap()..];
        // The last one goes when Kokoro is closed already.
        let closes = after.iter().position(|act| matches!(act, See("menu", _)));
        let after = &after[..closes.unwrap()];
        let gone = after.iter().filter(|act| is(act, "retired launch")).count();
        let switches = |act: &Act| matches!(act, Do(Step::Monitor("sendkey meta_l-tab")));
        let switches = after.iter().filter(|act| switches(act)).count();
        // Every other switch goes to the terminal.
        1 + gone + switches / 2
    }

    /// Without one of these the boot would prove less, and pass.
    #[test]
    fn the_check_adds_all_that_it_needs() {
        let added = with(b"program".to_vec(), b"model".to_vec(), Vec::new());
        assert_eq!(added.etc, [("models.toml".to_string(), MODELS.into())]);
        assert_eq!(added.fail_on, FAIL_ON);
        assert_eq!(added.kokoro.as_deref(), Some(&b"program"[..]));
        let data = |path: &str| &added.sys.iter().find(|f| f.path == path).unwrap().data;
        assert_eq!(data("services/llmfake"), b"model");
        let shipped = include_bytes!("../../../../user-std/kokoro/Kokoro.app/app.toml");
        assert_eq!(data("share/test/Kokoro.app/app.toml"), shipped);
        assert_eq!(data("share/test/Kokoro.app/bin/kokoro"), b"program");
        // `boot` needs a guest, so this reads its text.
        let boot = "acceptance::boot(root, &files, &script, seconds, added.fail_on)?;";
        assert!(include_str!("../shop.rs").contains(boot));
    }

    /// Two commands look at the folder with nothing asked, and the last one then asks once.
    #[test]
    fn to_open_kokoro_asks_nobody() {
        let typed: Vec<_> = walk()
            .into_iter()
            .filter_map(|act| match act {
                Do(Step::Type(text)) => Some(text),
                _ => None,
            })
            .collect();
        let [before, a, b, "kokoro", c, d, ASKED] = typed[..] else {
            panic!("{typed:?}")
        };
        assert_eq!(([a, b], [c, d]), (OPENED, AGAIN));
        // It has the list at the first look, and sees into the terminal, now and after it came back.
        assert!(OPENED[1].contains("; ! grep 'cannot look' asked/shown && "));
        for (waits, folder) in [(OPENED[1], "/tmp"), (AGAIN[1], "/sys")] {
            assert!(waits.contains(&format!(
                "{folder}, nothing selected' | grep -v cannot; do "
            )));
        }
        // What Kokoro says is no question.
        assert!(OPENED[1].contains("asked/shown") && AGAIN[1].contains("/tmp/asked/shown"));
        assert!(before.contains("test ! -e /tmp/asked/1 && /sys/share/test/signal"));
        assert!(ASKED.starts_with("test ! -e /tmp/asked/1 && ask hello && test -e /tmp/asked/1 "));
        // The only Return is the launcher's.
        let returns = |act: &Act| matches!(act, Do(Step::Monitor("sendkey ret")));
        assert_eq!(walk().iter().filter(|act| returns(act)).count(), 1);
    }
}
