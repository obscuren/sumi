//! Standalone login boot. Interactive and scripted sessions never share a disk.
use super::*;
mod reopen;
mod soak;
pub(crate) mod starter;
mod strip;

/// After a paste that brought nothing, a key counts only this many milliseconds later. The desktop can
/// take 330 to refuse the paste, and then a terminal leaves keys out until none has come for 500. The
/// clock of a guest on a busy host runs at half speed, so that can be 1.7 s here.
pub(crate) const LOOK: u64 = 1800;

/// After a window of another program came or went, no key counts until none has come for 500
/// milliseconds (D7e). The clock of a guest on a busy host runs at half speed.
pub(crate) const REST: u64 = 1200;

/// Seconds for a word to show in a terminal, which may have to draw its whole window for it. On a
/// busy Mac one redraw of half a 1920x1200 screen takes about a second under TCG, and a dropped
/// word shows with the second one: 1.4 to 6.9 s after the release in nine runs (24 December 2026,
/// x86_64). A word that never comes, or comes in another place, still fails here.
const SLOW_REDRAW: u64 = 20;

// Keep the trusted field focused. A pasted byte or a shortcut routed as
// text breaks the subsequent password check. A leaked launch or edit
// must also fail the script before the password is submitted.
fn challenge_prompt<'a>(pass: qemu::Step<'a>, response: qemu::Step<'a>) -> [qemu::Step<'a>; 11] {
    use qemu::Step::*;
    [
        Forbid {
            tag: "windowd",
            text: "client frame 1 pid ",
        },
        Forbid {
            tag: "windowd",
            text: "edit_to_shown=",
        },
        Monitor("sendkey ctrl-v"),
        Monitor("sendkey meta_l-v"),
        Monitor("sendkey meta_l-spc"),
        Monitor("sendkey meta_l-ret"),
        Pause(450),
        pass,
        response,
        Allow {
            tag: "windowd",
            text: "edit_to_shown=",
        },
        Allow {
            tag: "windowd",
            text: "client frame 1 pid ",
        },
    ]
}

/// Validate every PPM used as evidence, including those read after reboot.
/// Screendump removes stale output and checks the monitor response.
fn snapshot(capture: &Path) -> qemu::Step<'_> {
    Screendump {
        capture,
        wait_for: None,
    }
}

pub(crate) fn launch(
    root: &Path,
    headless: bool,
    large: bool,
    timeout: Option<u64>,
    cmdline: &str,
) -> Result<ExitCode, String> {
    let mut image = image::compile_graphical(root, headless)?;
    if headless {
        image = image.with_launcher()?;
    }
    let name = match (headless, large) {
        (true, false) => "graphical",
        (true, true) => "graphical-hd",
        (false, false) => "graphical-local",
        (false, true) => "graphical-local-hd",
    };
    if !headless {
        // The freshly seeded Kura disk also contains the owner's password hashes.
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(root.join(BOOTS_DIR).join(name))
            .map_err(|e| format!("cannot create private desktop directory: {e}"))?;
    }
    let files = boot_files(root, name, &image)?;
    let place = Place {
        root,
        files,
        console: Console::live(),
    };
    let cmdline = if cmdline.is_empty() {
        "sumi.boot=graphical"
    } else {
        cmdline
    };
    image::assemble(
        root,
        &image,
        cmdline,
        large.then_some(MEASURE_RESOLUTION),
        &place.files,
    )?;
    if !headless {
        return Ok(if qemu::run(root, &place.files, false, timeout)? {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }
    check(
        &place,
        timeout.unwrap_or(WALKTHROUGH_TIMEOUT),
        cmdline,
        large,
    )?;
    eprintln!("xtask: {name} passed");
    Ok(ExitCode::SUCCESS)
}

pub(crate) fn check(place: &Place, timeout: u64, cmdline: &str, large: bool) -> Result<(), String> {
    let dir = place.root.join(place.files.esp.parent().unwrap());
    let cmd = || {
        Ok(qemu::headless_command(
            place.root,
            &place.files,
            qemu::CORES,
        ))
    };
    check_machine(
        cmd,
        &dir,
        &place.console,
        timeout,
        cmdline,
        large,
        place.files.guest,
    )
}

pub(crate) fn check_machine(
    machine: impl Fn() -> Result<std::process::Command, String>,
    dir: &Path,
    console: &Console,
    timeout: u64,
    cmdline: &str,
    large: bool,
    guest: crate::guest::Guest,
) -> Result<(), String> {
    let mut cmd = machine()?;
    let monitor = dir.join(MONITOR_SOCKET);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    let seat = if large && image::compact_login(guest) {
        "desk ready 1920x1200 stride 1920 quota 2250 pages slots=1"
    } else if large {
        "desk ready 1920x1200 stride 1920 quota 4500 pages slots=2"
    } else {
        "desk ready 1280x800 stride 1280 quota 2000 pages slots=2"
    };
    let resized = if large {
        "size=952x1138 serial=2"
    } else {
        "size=632x738 serial=2"
    };
    let initial = if cmdline == "sumi.boot=graphical" {
        "desktop waiting desk-splash"
    } else {
        "desktop waiting desk-boot"
    };
    let shot = |label: &str| {
        format!(
            "screendump {} -f png",
            dir.join(format!("{label}.png")).display()
        )
    };
    let (entry, locked, refused, active) = (
        shot("greeter"),
        shot("locked"),
        shot("refused"),
        shot("active"),
    );
    let pass = Secret(qemu::Protected("sumi-test-password\n"));
    let sumi_menu = shot("sumi-menu");
    let path_result = shot("path-result");
    let path_draft = shot("path-draft");
    let network_tools = shot("network-tools");
    let dvorak = shot("dvorak");
    let terminal = shot("suzuri");
    let launcher = dir.join("login-launcher.ppm");
    let original = dir.join("original.ppm");
    let copied = dir.join("copied.ppm");
    let second = shot("second");
    let pixels = dir.join("session.ppm");
    let other = shot("other");
    let primary = shot("primary");
    let separate = dir.join("separate.ppm");
    let before = dir.join("before.ppm");
    let snapped = dir.join("snapped.ppm");
    let switched = dir.join("switched-drag.ppm");
    let target = dir.join("switched-target.ppm");
    let leaving = dir.join("switched-leaving.ppm");
    let source = dir.join("source.ppm");
    let hover = dir.join("hover.ppm");
    let preview = dir.join("preview.ppm");
    let word_at = |to| qemu::PixelMatch {
        reference: qemu::PixelSource::Screenshot(&original),
        from: (108, 116),
        to,
        alternate: None,
        size: (64, 19),
    };
    let active_title = |to| qemu::PixelMatch {
        reference: qemu::PixelSource::Screenshot(&original),
        from: (100, 87),
        to,
        alternate: None,
        size: (212, 17),
    };
    // Suzuri draws TERM_FG, inverting every RGB component on selection.
    // These ink samples only gate capture. Compare the full word below.
    let ink_at = |to, selected| {
        let ink = [211u8, 210, 205];
        qemu::PixelMatch {
            reference: qemu::PixelSource::Solid(if selected { ink.map(|v| !v) } else { ink }),
            from: (0, 0),
            to,
            alternate: None,
            size: (1, 1),
        }
    };
    // The cursor in a terminal whose text starts at `origin`. The top left pixel of a cell tells it
    // from text: the cursor fills its cell, and no letter reaches that corner.
    let cursor_at = |origin: (usize, usize), column: usize, row: usize| {
        ink_at((origin.0 + 8 * column, origin.1 + 19 * row), false)
    };
    let indicator = qemu::PixelMatch {
        reference: qemu::PixelSource::Solid([184, 67, 46]),
        from: (0, 0),
        to: (5, 60),
        alternate: None,
        size: (1, 1),
    };
    // The same place as it was before the drag.
    let no_indicator = qemu::PixelMatch {
        reference: qemu::PixelSource::Screenshot(&before),
        from: (5, 60),
        ..indicator
    };
    let cancel = dir.join("cancel.ppm");
    let dropped = dir.join("dropped.ppm");
    let cleared = dir.join("cleared.ppm");
    let drag = shot("drag");
    let admin = shot("admin");
    let admin_ppm = dir.join("admin.ppm");
    let listing = shot("shell-apps");
    let resumed = shot("resumed");
    let before_menu = dir.join("before-lock-menu.ppm");
    let lock_menu = dir.join("lock-menu.ppm");
    let menu_row = dir.join("lock-menu-row.ppm");
    let after_menu = dir.join("after-lock-menu.ppm");
    // Super+Escape centres the 202×184 frame menu above the 30px panel.
    // Sample the plain right side of its Window heading (FACE_PRESSED).
    let (mx, my) = if large { (859, 493) } else { (539, 293) };
    let told = dir.join("nothing-pasted.ppm");
    let empty = dir.join("empty.ppm");
    let hello = shot("hello");
    let clean = dir.join("clean.ppm");
    let keys: Vec<_> = (1..=5).map(|i| format!("sendkey ctrl-alt-f{i}")).collect();
    let starts: Vec<_> = (1..=5)
        .map(|i| format!("shelltest logged in on {i} (session {})", i + 1))
        .collect();
    let seats: Vec<_> = (1..=5)
        .map(|n| {
            (
                format!("front {n} matches its buffer"),
                shot(&format!("console-{n}-login")),
                shot(&format!("console-{n}-shell")),
            )
        })
        .collect();
    // Reject even a brief text-seat takeover before the first greeter.
    let mut steps: Vec<_> = seats
        .iter()
        .map(|(text, _, _)| Forbid { tag: "dispd", text })
        .collect();
    steps.extend([
        ExpectAtLeast {
            tag: "job",
            text: "kernel heap,",
            min: image::desktop_floor(true, guest),
            warn: None,
        },
        Await {
            tag: "init",
            text: initial,
        },
        Await {
            tag: "init",
            text: "desktop start requested",
        },
        Await {
            tag: "dispd",
            text: "desktop registration complete",
        },
        Seen {
            tag: "logind",
            text: "5 session slots reserved",
        },
        Await {
            tag: "windowd",
            text: seat,
        },
        Await {
            tag: "dispd",
            text: "protected form Entry",
        },
    ]);
    steps.extend(
        seats
            .iter()
            .map(|(text, _, _)| Allow { tag: "dispd", text }),
    );
    steps.extend([
        Monitor(&entry),
        // The greeter starts the pointer at output centre. Only the click
        // changes fields here. Without it Enter would just focus Password.
        Type("shelltest"),
        Monitor("mouse_move 0 90"),
        Monitor("mouse_button 1"),
        Monitor("mouse_button 0"),
        Secret(qemu::Protected("wrong\n")),
        Await {
            tag: "dispd",
            text: "protected form Refused",
        },
        Monitor(&refused),
        Type("shelltest\n"),
        Secret(qemu::Protected("unfinished")),
        Monitor("sendkey ctrl-alt-f1"),
        Expect {
            tag: "dispd",
            text: "front 1 matches its buffer",
        },
        Monitor("sendkey ctrl-alt-f6"),
        Expect {
            tag: "dispd",
            text: "protected form Entry",
        },
        // The physical keys spell shelltest under US Dvorak. Switching
        // back with a partial password must discard it and preserve focus.
        Monitor("sendkey f8"),
        Pause(450),
        Type(";jdppkd;k\n"),
        Monitor(&dvorak),
        Secret(qemu::Protected("unfinished")),
        Monitor("sendkey f8"),
        Pause(450),
    ]);
    steps.extend(challenge_prompt(
        pass,
        Expect {
            tag: "logind",
            text: "desktop session 1 verified",
        },
    ));
    steps.extend([
        Pause(360),
        Monitor(&active),
        snapshot(&pixels),
        // A PATH result supplies editable text only. If the launcher already
        // executed the line, the suffix is not a valid command by itself.
        Await {
            tag: "windowd",
            text: "launcher shortcuts registered",
        },
    ]);
    steps.extend(launcher_listed(&launcher, large));
    steps.extend([
        Type("fude"),
        Pause(450),
        Monitor(&path_result),
        Monitor("sendkey ret"),
        Expect {
            tag: "windowd",
            text: "size=720x440 serial=1",
        },
        Pause(750),
        Monitor(&path_draft),
        Type(" -c 'echo reviewed > pathcheck'\n"),
        Pause(500),
        // Phase 11 milestone 4, Tasks 12 and 15: Suzuri's view has `netd` and `dnsd` but no
        // `/boot` (`appd::terminal::VIEW`), and Fude's `only` narrows it all the same. Nothing
        // in the window reaches the log, so the window closes only if every command ended
        // well; the capture shows what they said, `uptime` too. The date is the kernel's
        // (phase 12 part A), so `uptime` knows it in this view too, which never held a clock:
        // `grep` wants a real year in its line, whatever the day is. Without one the window
        // stays open, and the capture shows the date it said.
        Type(
            "ping -c 1 127.0.0.1 && host localhost && only /tmp -- ls /tmp \
             && only net -- ping -c 1 127.0.0.1 && touch netcheck && uptime\n",
        ),
        Pause(3000),
        // The function `ls` that Fude ships is here too, from `/sys`; the capture shows its
        // colours and marks, and the piped one bare.
        Type(
            "[ \"$(type -t ls)\" = function ] && ls -d /sys /svc/dns /bin/c* \
             && ls -d /sys | grep '^/sys$' && touch lscheck\n",
        ),
        Pause(1500),
        Monitor(&network_tools),
        // The view has `llmd` too, and this disk has no list of models, which `ask` says. It must
        // not wait for the terminal to give it more of a question.
        Type("ask hello 2>&1 | grep '^ask: there is no default model; ' && touch askcheck\n"),
        Pause(1500),
        Type(
            "grep '^reviewed$' pathcheck && ls netcheck lscheck askcheck \
             && uptime | grep ' 20[2-9][0-9] ' && exit\n",
        ),
        Expect {
            tag: "windowd",
            text: "retired launch",
        },
        Pause(REST),
        Monitor("sendkey meta_l-ret"),
        Expect {
            tag: "windowd",
            text: "size=720x440 serial=1",
        },
        Pause(300),
        Type("echo desktop\n"),
        Pause(250),
        Monitor(&terminal),
        Type("echo primary=on > .sumi-desktop\n"),
        Type("echo reopen=on >> .sumi-desktop\n"),
        Pause(300),
        Type("echo seal=972921 > .sumi-appearance\n"),
        Pause(250),
        Type("printf '\\033[2J\\033[Hsuminine\\n'\n"),
        Pause(450),
        // The clear and printf can finish on separate frames. Wait for
        // the final 'e' of "suminine" before taking the reference.
        Within(4),
        Screendump {
            capture: &original,
            wait_for: Some(ink_at((170, 124), false)),
        },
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
        Pause(300),
    ]);
    steps.extend(launcher_listed(&launcher, large));
    steps.extend([
        Type("suz"),
        Pause(900),
        Monitor("sendkey ret"),
        // A repaint of the first Suzuri has the same size. Wait for
        // both mappings before accepting a terminal frame.
        Within(12),
        Await {
            tag: "windowd",
            text: "capacity peak Usage { roots: 2, children: 0, mapped: 2,",
        },
        Expect {
            tag: "windowd",
            text: "size=720x440 serial=1",
        },
        Pause(480),
        Type("echo "),
        Monitor("sendkey meta_l-v"),
        Pause(330),
        Monitor("sendkey ret"),
        Pause(350),
        Within(SLOW_REDRAW),
        Screendump {
            capture: &copied,
            wait_for: Some(word_at((332, 148))),
        },
        Monitor(&second),
        // Select just "sumi" in the second window. The clipboard remains
        // "suminine". Switch back and paste from both independent offers.
        // The second window is cascaded by 32 pixels on both axes.
        Monitor("mouse_move -24 53"),
        Monitor("mouse_button 1"),
        Monitor("mouse_move 24 0"),
        Monitor("mouse_button 0"),
        Monitor("mouse_move -32 -32"),
        Pause(300),
        Monitor("sendkey meta_l-tab"),
        Pause(440),
        Type("printf '\\033[2J\\033[H'\n"),
        // Letters that come before the shell is back appear above its prompt, which then stands one
        // line lower. Wait for the cursor behind `shelltest@sumi ~ $ ` on the first line. Before the
        // clear, the cursor is further down.
        Within(SLOW_REDRAW),
        Screendump {
            capture: &cleared,
            wait_for: Some(cursor_at((108, 116), 19, 0)),
        },
        Type("echo "),
        Monitor("mouse_button 4"),
        Pause(100),
        Monitor("mouse_button 0"),
        Pause(300),
        Monitor("sendkey meta_l-v"),
        Pause(330),
        Monitor(&primary),
        Within(4),
        Screendump {
            capture: &separate,
            wait_for: Some(word_at((332, 116))),
        },
        Monitor("sendkey ctrl-c"),
        Pause(300),
        Monitor("sendkey meta_l-left"),
        Expect {
            tag: "windowd",
            text: resized,
        },
        // The snapped window covers the old title. Observe both focus
        // changes before typing so the old frame cannot satisfy the next wait.
        Within(6),
        Screendump {
            capture: &snapped,
            wait_for: Some(active_title((4, 7))),
        },
        Type("printf '\\033[2J\\033[H'\n"),
        Within(SLOW_REDRAW),
        Screendump {
            capture: &cleared,
            wait_for: Some(cursor_at((12, 36), 19, 0)),
        },
        Type("echo "),
        Monitor("sendkey meta_l-tab"),
        Within(6),
        Screendump {
            capture: &switched,
            wait_for: Some(active_title((132, 119))),
        },
        Type("printf '\\033[2J\\033[Hsuminine\\n'\n"),
        // Keep the software pointer outside the source cells before comparing
        // the complete word. Move back to its selection origin afterwards.
        Monitor("mouse_move -32 0"),
        Within(SLOW_REDRAW),
        Screendump {
            capture: &source,
            wait_for: Some(word_at((140, 148))),
        },
        Monitor("mouse_move 40 11"),
        Monitor("mouse_button 1"),
        Monitor("mouse_move 56 0"),
        Monitor("mouse_button 0"),
        Pause(300),
        // A second mouse-down before the selection is visible can
        // change the selection instead of starting the drag.
        Within(4),
        Screendump {
            capture: &before,
            wait_for: Some(ink_at((146, 159), true)),
        },
        Monitor("mouse_move -48 0"),
        Monitor("mouse_button 1"),
        Pause(240),
        Monitor("mouse_move -114 -78"),
        Pause(340),
        Monitor(&drag),
        // The target may still be painting when the mouse reaches it.
        // Never replay the drag or cancel before its preview is visible.
        Within(4),
        Screendump {
            capture: &hover,
            wait_for: Some(indicator),
        },
        Monitor("sendkey esc"),
        Pause(230),
        Monitor("mouse_button 0"),
        Within(4),
        Screendump {
            capture: &cancel,
            wait_for: Some(no_indicator),
        },
        Monitor("mouse_move 114 78"),
        Monitor("mouse_button 1"),
        Pause(240),
        Monitor("mouse_move -114 -78"),
        Within(4),
        Screendump {
            capture: &preview,
            wait_for: Some(indicator),
        },
        Monitor("mouse_button 0"),
        // The recipient may submit intervening frames after release.
        // Wait for the eight cells on screen, without replaying input.
        Within(SLOW_REDRAW),
        Screendump {
            capture: &dropped,
            wait_for: Some(word_at((204, 36))),
        },
    ]);
    steps.extend(leave_second(
        (&target, active_title((4, 7))),
        (&leaving, active_title((132, 119))),
    ));
    // Open a third terminal from the panel after the search result has exited.
    steps.extend(std::iter::repeat_n("mouse_move -110 110", 18).map(Monitor));
    steps.extend([
        Monitor("mouse_move 25 -14"),
        Pause(150),
        Monitor("mouse_button 1"),
        Pause(100),
        Monitor("mouse_button 0"),
        // The panel routes Return only after the menu is presented. A
        // delayed frame must not deliver the key to the terminal behind it.
        Within(6),
        Expect {
            tag: "windowd",
            text: "size=268x134 serial=1",
        },
        Pause(380),
        Monitor("sendkey ret"),
        Expect {
            tag: "windowd",
            text: "size=720x440 serial=1",
        },
        Pause(720),
        snapshot(&before_menu),
        Monitor("sendkey meta_l-esc"),
        Within(4),
        Screendump {
            capture: &lock_menu,
            wait_for: Some(qemu::PixelMatch {
                reference: qemu::PixelSource::Solid([0xbd, 0xbc, 0xb7]),
                from: (0, 0),
                to: (mx + 120, my + 4),
                alternate: None,
                size: (1, 1),
            }),
        },
        // Move the highlight to Maximise and wait for TITLE_ACTIVE.
        Monitor("sendkey down"),
        Within(4),
        Screendump {
            capture: &menu_row,
            wait_for: Some(qemu::PixelMatch {
                reference: qemu::PixelSource::Solid([0x4a, 0x4a, 0x47]),
                from: (0, 0),
                to: (mx + 5, my + 65),
                alternate: None,
                size: (1, 1),
            }),
        },
        Monitor("sendkey ctrl-alt-l"),
        Expect {
            tag: "dispd",
            text: "protected form Entry",
        },
        Monitor(&locked),
    ]);
    steps.extend(challenge_prompt(
        pass,
        Expect {
            tag: "logind",
            text: "desktop session 1 verified",
        },
    ));
    steps.extend([
        Expect {
            tag: "windowd",
            text: "desk presented",
        },
        Expect {
            tag: "windowd",
            text: "size=720x440 serial=1",
        },
        Pause(300),
    ]);
    steps.extend([
        // The entire menu footprint must be restored before any input
        // can dismiss it. The command then proves the terminal has focus.
        Within(4),
        Screendump {
            capture: &after_menu,
            wait_for: Some(qemu::PixelMatch {
                reference: qemu::PixelSource::Screenshot(&before_menu),
                from: (mx, my),
                to: (mx, my),
                alternate: None,
                size: (202, 184),
            }),
        },
        Type("ps -a"),
        Pause(240),
        Monitor(&resumed),
        Monitor("sendkey ret"),
        Expect {
            tag: "dispd",
            text: "prompt on 6",
        },
        Pause(280),
        Monitor(&admin),
        // Phase 9.11 K1d: the desktop's windows must show behind the box (`check_backdrop`).
        snapshot(&admin_ppm),
    ]);
    steps.extend(challenge_prompt(
        pass,
        Expect {
            tag: "privd",
            text: "processes.list  for shelltest: granted (password)",
        },
    ));
    steps.extend([Pause(400)]);
    for ((key, started), (front, prompt, shell)) in keys.iter().zip(&starts).zip(&seats) {
        steps.extend([
            Monitor(key),
            Expect {
                tag: "dispd",
                text: front,
            },
            Pause(300),
            Monitor(prompt),
            Type("shelltest\n"),
            pass,
            Expect {
                tag: "logind",
                text: started,
            },
            Pause(400),
            Monitor(shell),
        ]);
    }
    steps.extend([
        Monitor("sendkey ctrl-alt-f6"),
        Pause(460),
        Monitor("sendkey ctrl-alt-q"),
        Expect {
            tag: "dispd",
            text: "protected form Confirm",
        },
        Monitor("sendkey ret"),
        Expect {
            tag: "logind",
            text: "desktop session 1 ready to commit",
        },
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
        pass,
        Expect {
            tag: "logind",
            text: "desktop session 7 verified",
        },
        Pause(460),
    ]);
    // On the first post-login present the compositor may relocate the
    // pointer to a previously focused title. Park it outside every old
    // surface before comparing the whole application area.
    steps.extend(std::iter::repeat_n("mouse_move -110 110", 18).map(Monitor));
    steps.extend([
        Pause(240),
        snapshot(&clean),
        Await {
            tag: "windowd",
            text: "launcher shortcuts registered",
        },
        Monitor("mouse_move 25 -14"),
        Pause(150),
        Monitor("mouse_button 1"),
        Pause(100),
        Monitor("mouse_button 0"),
        Expect {
            tag: "windowd",
            text: "size=268x134 serial=1",
        },
        Pause(240),
        Monitor(&sumi_menu),
        Monitor("sendkey esc"),
        Expect {
            tag: "windowd",
            text: "surface dismissed",
        },
        Monitor("mouse_move -25 14"),
        Pause(150),
        Monitor("sendkey meta_l-ret"),
        Expect {
            tag: "windowd",
            text: "size=720x440 serial=1",
        },
        Pause(REST),
        Type("echo "),
        // This user has nothing on the clipboard, and a strip says so for two seconds or more.
        Monitor("sendkey meta_l-v"),
        Within(6),
        Screendump {
            capture: &told,
            wait_for: Some(strip::is_there()),
        },
        // This Return has to count.
        Pause(LOOK),
        Monitor("sendkey ret"),
        Pause(350),
        Monitor(&other),
        // How long the strip is there goes by the guest's clock, so this waits for the picture.
        Within(6),
        Screendump {
            capture: &empty,
            wait_for: Some(strip::is_gone()),
        },
        // The empty `echo` has ended when the cursor stands behind the next `guest@sumi ~ $ `, two
        // lines down. A pasted word would be on the line between.
        Within(SLOW_REDRAW),
        Screendump {
            capture: &empty,
            wait_for: Some(cursor_at((108, 116), 15, 2)),
        },
        Type("ps -a\n"),
        Expect {
            tag: "privd",
            text: "processes.list  for guest: refused (policy)",
        },
        Pause(330),
        Type("tell && security apps && open -a Suzuri\n"),
        Expect {
            tag: "windowd",
            text: "client frame 1 pid",
        },
        Pause(900),
        Type("exit\n"),
        Expect {
            tag: "windowd",
            text: "retired launch",
        },
        Pause(REST),
        Monitor(&listing),
        Type("tcc -o hello /sys/share/examples/hello.c && ./hello\n"),
        Expect {
            tag: "windowd",
            text: "size=400x200 serial=1",
        },
        Pause(300),
        Monitor(&hello),
        Monitor("sendkey meta_l-esc"),
        Pause(230),
        Monitor("sendkey c"),
        Expect {
            tag: "windowd",
            text: "retired launch",
        },
        Pause(REST),
        // Build a faulty application in the disposable user's home. It
        // maps normally, then wedges inside the first close request.
        Type("echo '#include <sumi/window.h>' > stuck.c\n"),
        Pause(200),
        Type(concat!(
            "echo 'int main(){SumiApplication*a=sumi_application_create();SumiEvent e;",
            "while(sumi_application_next(a,&e,1)==SUMI_EVENT){",
            "if(e.kind==SUMI_DID_FINISH)sumi_window_show(sumi_window_create(a,\"Stuck\",380,180));",
            "if(e.kind==SUMI_SHOULD_CLOSE)for(;;){}",
            "sumi_application_finish(a,&e,0);}return 0;}' >> stuck.c\n",
        )),
        Pause(300),
        Type("tcc -o stuck stuck.c && ./stuck\n"),
        Expect {
            tag: "windowd",
            text: "size=380x180 serial=1",
        },
        Pause(310),
        Forbid {
            tag: "windowd",
            text: "retired launch",
        },
        Monitor("sendkey meta_l-esc"),
        Pause(230),
        Monitor("sendkey c"),
        Pause(900),
        Allow {
            tag: "windowd",
            text: "retired launch",
        },
        Monitor("sendkey meta_l-esc"),
        Pause(230),
        Monitor("sendkey x"),
        Expect {
            tag: "windowd",
            text: "surface dismissed",
        },
        Pause(REST),
        // Dismissal releases the surface. The shell still owns the
        // foreground process, so interrupt it via the terminal.
        Monitor("sendkey ctrl-c"),
        Pause(620),
        Type("ps -a\n"),
        Expect {
            tag: "privd",
            text: "processes.list  for guest: refused (policy)",
        },
        Pause(320),
        Monitor("sendkey ctrl-alt-q"),
        Expect {
            tag: "dispd",
            text: "protected form Confirm",
        },
        Monitor("sendkey ret"),
        Expect {
            tag: "logind",
            text: "desktop session 7 logout committed",
        },
        Expect {
            tag: "logind",
            text: "desktop session 7 ended, job empty",
        },
        Expect {
            tag: "dispd",
            text: "protected form Entry",
        },
        Monitor("sendkey ctrl-alt-f12"),
        Expect {
            tag: "dispd",
            text: "front 12 matches its buffer",
        },
        Monitor("sendkey ctrl-alt-f1"),
        Expect {
            tag: "dispd",
            text: "front 1 matches its buffer",
        },
    ]);
    qemu::run_until(
        cmd,
        &steps,
        &fail_on(&[
            ("dispd", "does not match"),
            ("windowd", "desktop stopped"),
            ("init", "cannot start windowd"),
            ("init", "logind crashed"),
            ("init", "cannot start logind"),
            ("init", "cannot start consoles"),
            ("init", "cannot start privd"),
            ("init", "cannot supply desktop view"),
            ("init", "desktop state unavailable"),
            ("logind", "cannot start desktop broker"),
            ("logind", "desktop component"),
            ("logind", "desktop broker disconnected"),
            ("init", "dispd crashed"),
            ("dispd", "desktop startup timed out"),
        ]),
        false,
        Duration::from_secs(timeout),
        Some(&monitor),
        console,
    )?;
    let data = std::fs::read(pixels).map_err(|e| e.to_string())?;
    let (w, h, p) = qemu::ppm(&data)?;
    if !matches!((w, h), (1280, 800) | (1920, 1200)) {
        return Err("unexpected session size".into());
    }
    let at = |x: usize, y: usize| &p[((h - 30 + y) * w + x) * 3..][..3];
    if at(26, 21) != [184, 67, 46] || at(81, 7) != [38, 38, 36] {
        return Err("no live desktop panel".into());
    }
    check_backdrop(
        &std::fs::read(&admin_ppm).map_err(|e| e.to_string())?,
        (w as u32, h as u32),
    )
    .map_err(|e| format!("admin box: {e}"))?;
    let next = std::fs::read(dir.join("clean.ppm")).map_err(|e| e.to_string())?;
    let (nw, nh, np) = qemu::ppm(&next)?;
    if (nw, nh) != (w, h)
        || (0..h - 30).any(|y| {
            let i = 3 * y * w;
            np[i..i + w * 3]
                .as_chunks::<3>()
                .0
                .iter()
                .any(|rgb| rgb != &p[..3])
        })
    {
        return Err("previous user pixels on new desktop".into());
    }
    let bytes = std::fs::read(told).map_err(|e| e.to_string())?;
    strip::check(&bytes, (w, h)).map_err(|e| format!("strip about the empty clipboard: {e}"))?;
    let bytes = std::fs::read(empty).map_err(|e| e.to_string())?;
    let (ew, eh, ep) = qemu::ppm(&bytes)?;
    let bg = 3 * (135 * w + 108);
    if (ew, eh) != (w, h)
        || ep[bg..bg + 3] != [50, 51, 50]
        || (135..154).any(|y| {
            let i = 3 * (y * w + 108);
            ep[i..i + 64 * 3]
                .as_chunks::<3>()
                .0
                .iter()
                .any(|rgb| rgb != &ep[bg..bg + 3])
        })
    {
        return Err("unexpected paste output after logout".into());
    }
    // The second Fude prompt renders the pasted word after "echo ".
    // Check all eight cells, away from the mouse cursor, and reject blank cells.
    let cells = |name: &str, x: usize, y: usize| -> Result<Vec<u8>, String> {
        let bytes = std::fs::read(dir.join(name)).map_err(|e| e.to_string())?;
        let (width, height, pix) = qemu::ppm(&bytes)?;
        if (width, height) != (w, h) {
            return Err("clipboard capture size".into());
        }
        let mut out = Vec::new();
        for row in y..y + 19 {
            let start = 3 * (w * row + x);
            out.extend_from_slice(&pix[start..start + 64 * 3]);
        }
        Ok(out)
    };
    let word = cells("original.ppm", 108, 116)?;
    if !all_cells_drawn(&word) || word != cells("copied.ppm", 332, 148)? {
        return Err("clipboard text did not reach second shell".into());
    }
    let both = cells("separate.ppm", 300, 116)?;
    if word != cells("separate.ppm", 332, 116)?
        || (0..19).any(|y| {
            let i = y * 64 * 3;
            word[i..i + 32 * 3] != both[i..i + 32 * 3]
        })
    {
        return Err("middle click changed the clipboard or failed to paste the selection".into());
    }
    // Reedline may draw an inline history suggestion. Capture the prompt
    // before the drag, while the target already lacks keyboard focus.
    let bytes = std::fs::read(dir.join("before.ppm")).map_err(|e| e.to_string())?;
    let (width, height, prior) = qemu::ppm(&bytes)?;
    if (width, height) != (w, h) {
        return Err("drag baseline size".into());
    }
    for (name, preview, delivered) in [
        ("hover", true, false),
        ("cancel", false, false),
        ("preview", true, false),
        ("dropped", false, true),
    ] {
        let bytes = std::fs::read(dir.join(format!("{name}.ppm"))).map_err(|e| e.to_string())?;
        let (width, height, pix) = qemu::ppm(&bytes)?;
        if (width, height) != (w, h) {
            return Err("drag capture size".into());
        }
        let at = 3 * (w * 60 + 5);
        if (pix[at..at + 3] == [184, 67, 46]) != preview {
            return Err(format!("{name} drag indicator"));
        }
        for row in 0..19 {
            let i = 3 * ((36 + row) * w + 204);
            let j = row * 64 * 3;
            if delivered {
                if pix[i..i + 192] != word[j..j + 192] {
                    return Err(format!("{name} drag text row {row}"));
                }
            } else if pix[i..i + 192] != prior[i..i + 192] {
                return Err(format!("{name} disclosed text before drop"));
            }
        }
    }
    reopen::check(machine()?, dir, console, timeout, large, seat)
}

fn all_cells_drawn(word: &[u8]) -> bool {
    let (rgb, tail) = word.as_chunks::<3>();
    let (rows, extra) = rgb.as_chunks::<64>();
    tail.is_empty()
        && extra.is_empty()
        && rows.len() == 19
        && (0..64).step_by(8).all(|x| {
            let first = rows[0][x];
            rows.iter()
                .any(|row| row[x..x + 8].iter().any(|&pixel| pixel != first))
        })
}

/// Clears the line of the snapped terminal, and ends the other one. No key goes out before the
/// window it is for is seen in front: on a busy computer no pause is long enough for a switch. Once
/// the other one is gone, each frame of its size is the third terminal's.
fn leave_second<'a>(
    snapped: (&'a Path, qemu::PixelMatch<'a>),
    other: (&'a Path, qemu::PixelMatch<'a>),
) -> [qemu::Step<'a>; 12] {
    use qemu::Step::*;
    let seen = |(capture, title)| Screendump {
        capture,
        wait_for: Some(title),
    };
    [
        Monitor("sendkey meta_l-tab"),
        Within(SLOW_REDRAW),
        seen(snapped),
        Monitor("sendkey ctrl-c"),
        Pause(320),
        Monitor("sendkey meta_l-tab"),
        Within(SLOW_REDRAW),
        seen(other),
        Type("exit\n"),
        Within(SLOW_REDRAW),
        Expect {
            tag: "windowd",
            text: "retired launch",
        },
        Pause(REST),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_third_terminal_is_not_taken_for_the_second() {
        use qemu::Step::*;
        let title = qemu::PixelMatch {
            reference: qemu::PixelSource::Solid([0; 3]),
            from: (0, 0),
            to: (0, 0),
            alternate: None,
            size: (1, 1),
        };
        let path = Path::new("title.ppm");
        let mut steps = leave_second((path, title), (path, title)).to_vec();
        // Each switch is seen before the next key.
        let mut switched = false;
        for step in &steps {
            match step {
                Monitor("sendkey meta_l-tab") => {
                    assert!(!switched);
                    switched = true;
                }
                Screendump {
                    wait_for: Some(_), ..
                } => switched = false,
                Monitor(_) | Type(_) => assert!(!switched),
                _ => {}
            }
        }
        steps.retain(|step| !matches!(step, Within(_)));
        steps.push(Expect {
            tag: "windowd",
            text: "size=720x440 serial=1",
        });
        let frame = "  1.000 windowd pid 55 size=720x440 serial=1";
        let gone = "  1.100 windowd retired launch 7 (connection closed)";
        for (lines, done) in [
            (&[frame, frame][..], false),
            (&[frame, gone], false),
            (&[frame, gone, frame], true),
        ] {
            assert_eq!(qemu::replay(&steps, &[], lines), Ok(done), "{lines:?}");
        }
    }

    #[test]
    fn protected_shortcuts_must_stay_private_until_the_reply() {
        use qemu::Step::*;
        let reply = Expect {
            tag: "logind",
            text: "verified",
        };
        let mut steps = challenge_prompt(Secret(qemu::Protected("test")), reply).to_vec();
        steps.retain(|step| !matches!(step, Pause(_)));
        let ok = "  1.100 logind verified";
        for leaked in [
            "  1.000 windowd client frame 1 pid 42",
            "  1.000 windowd edit_to_shown=23us",
        ] {
            assert!(qemu::replay(&steps, &[], &[leaked, ok]).is_err());
            assert_eq!(qemu::replay(&steps, &[], &[ok, leaked]), Ok(true));
        }
    }

    #[test]
    fn clipboard_requires_ink_in_each_of_the_eight_cells() {
        let mut pixels = [50u8, 51, 50].repeat(64 * 19);
        assert!(!all_cells_drawn(&pixels));
        for col in 0..8 {
            assert!(!all_cells_drawn(&pixels));
            let ink = 3 * (18 * 64 + col * 8 + 7);
            pixels[ink..ink + 3].copy_from_slice(&[244, 241, 238]);
        }
        assert!(all_cells_drawn(&pixels));
        // A uniformly tinted selection still contains no glyph.
        for row in pixels.as_chunks_mut::<{ 64 * 3 }>().0 {
            row[3 * 24..3 * 32].copy_from_slice(&[215, 187, 153].repeat(8));
        }
        assert!(!all_cells_drawn(&pixels));
    }
}
