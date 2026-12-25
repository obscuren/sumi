//! Separate disposable boot. This exercises the real supervisor's retry
//! accounting, then deliberately leaves the desktop unavailable.
use super::*;
pub(crate) fn faults(place: &Place, image: &image::Image, timeout: u64) -> Result<(), String> {
    image::assemble(place.root, image, "", None, &place.files)?;
    let dir = place.root.join(place.files.esp.parent().unwrap());
    let monitor = dir.join(MONITOR_SOCKET);
    let mut cmd = qemu::headless_command(place.root, &place.files, qemu::CORES);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    let desk = |text| Expect {
        tag: "windowd",
        text,
    };
    let front = |text| Expect { tag: "dispd", text };
    let init = |text| Expect { tag: "init", text };
    let mut steps = vec![
        Await {
            tag: "windowd",
            text: "desk ready",
        },
        Await {
            tag: "windowtest",
            text: "controller ready",
        },
        Await {
            tag: "dispd",
            text: "screen 1 mark login",
        },
        Await {
            tag: "logscreen",
            text: "attached 12",
        },
        Await {
            tag: "dispd",
            text: "keyboard open",
        },
        Await {
            tag: "appd",
            text: "bundle replacement and both entry points passed",
        },
        Monitor("sendkey ctrl-alt-f6"),
        desk("desk presented"),
        Monitor("sendkey z"),
        Within(6),
        Expect {
            tag: "windowtest",
            text: "killed before first read",
        },
        Expect {
            tag: "windowtest",
            text: "success=false frames=0",
        },
        Monitor("sendkey x"),
        Within(6),
        Expect {
            tag: "windowtest",
            text: "killed with submission outstanding",
        },
        Expect {
            tag: "windowtest",
            text: "success=false frames=0",
        },
        Pause(300),
        Monitor("sendkey t"),
        Expect {
            tag: "windowtest",
            text: "wedged reader mapped",
        },
        Monitor("mouse_button 1"),
        Monitor("mouse_move 80 36"),
        Monitor("mouse_button 0"),
        desk("shown 176,116 488x332 at 420,128 buttons=0"),
        Monitor("sendkey f7"),
        desk("client pressure reset owed"),
        Monitor("sendkey ctrl-alt-f1"),
        front("front 1 matches"),
        Monitor("sendkey ctrl-alt-f12"),
        front("front 12 matches"),
        Monitor("sendkey ctrl-alt-f6"),
        desk("desk presented"),
        desk("client reader timed out"),
        Within(8),
        Expect {
            tag: "windowtest",
            text: "success=false frames=0",
        },
        Pause(350),
        // The probe acknowledges its frameless shape before it stops
        // reading. Require keyboard recovery while the job is still alive.
        Monitor("sendkey q"),
        Expect {
            tag: "windowtest",
            text: "frameless reader mapped",
        },
        Forbid {
            tag: "windowtest",
            text: "stopping frameless reader",
        },
        Monitor("sendkey ctrl-alt-f1"),
        front("front 1 matches"),
        Monitor("sendkey ctrl-alt-f2"),
        front("front 2 matches"),
        Monitor("sendkey ctrl-alt-f3"),
        front("front 3 matches"),
        Monitor("sendkey ctrl-alt-f4"),
        front("front 4 matches"),
        Monitor("sendkey ctrl-alt-f5"),
        front("front 5 matches"),
        Monitor("sendkey ctrl-alt-f6"),
        desk("desk presented"),
        Allow {
            tag: "windowtest",
            text: "stopping frameless reader",
        },
        Within(8),
        Expect {
            tag: "windowtest",
            text: "stopping frameless reader",
        },
        Expect {
            tag: "windowtest",
            text: "success=false frames=0 kernel_bytes=0",
        },
        Pause(300),
        Monitor("sendkey p"),
        Within(8),
        Expect {
            tag: "windowtest",
            text: "pressure checks passed",
        },
        desk("size=800x600 serial="),
        Monitor("sendkey f4"),
        Expect {
            tag: "windowtest",
            text: "success=true frames=0",
        },
        Pause(300),
        Monitor("sendkey f5"),
        desk("client frame 1 pid"),
        Monitor("sendkey shift-f8"),
        desk("timed stall started"),
        Monitor("sendkey ctrl-alt-f1"),
        front("front 1 matches"),
        Monitor("sendkey ctrl-alt-f12"),
        front("front 12 matches"),
        Within(8),
        desk("timed stall ended"),
        Monitor("sendkey ctrl-alt-f6"),
        desk("desk presented"),
        desk("client frame 2 pid"),
        // Exercise the same pending vote on direct compositor death, with
        // the original stall client still present and the display intact.
        Monitor("sendkey d"),
        desk("client frame 1 pid"),
        // It opened over the stall client, so a key counts after a pause (D7e).
        Pause(login::REST),
        Monitor("sendkey n"),
        Monitor("sendkey f4"),
        Expect {
            tag: "windowtest",
            text: "draft close deferred",
        },
        Monitor("sendkey shift-f9"),
        init("desktop hang armed pid"),
        Monitor("sendkey ctrl-alt-f1"),
        front("front 1 matches"),
        Type("shelltest\n"),
        Expect {
            tag: "console1",
            text: "echo off",
        },
        Monitor("sendkey ctrl-alt-f12"),
        front("front 12 matches"),
        Monitor("sendkey ctrl-alt-f2"),
        front("front 2 matches"),
        init("desktop hang stopped pid"),
        init("windowd crashed"),
        desk("desk ready"),
        // The controller can finish before or after the new desktop starts.
        Await {
            tag: "windowtest",
            text: "desktop lost draft retained stale vote and target refused",
        },
        Await {
            tag: "windowtest",
            text: "deferred client killed and drained",
        },
        Pause(450),
        Monitor("sendkey ctrl-alt-f6"),
        desk("desk presented"),
        Monitor("sendkey d"),
        desk("client frame 1 pid"),
        Monitor("sendkey a"),
        desk("client frame 2 pid"),
        Monitor("sendkey n"),
        Monitor("sendkey f4"),
        Expect {
            tag: "windowtest",
            text: "draft close deferred",
        },
        // Await searches the whole log. Require fresh evidence for the
        // cascading failure even when cleanup races the restart messages.
        SeenAfter {
            tag: "windowtest",
            text: "desktop lost draft retained stale vote and target refused",
        },
        SeenAfter {
            tag: "windowtest",
            text: "deferred client killed and drained",
        },
        Monitor("sendkey ctrl-alt-f11"),
        Expect {
            tag: "fb",
            text: "display manager ended",
        },
        init("dispd crashed"),
        front("claimed the screen"),
        desk("desk ready"),
        Pause(650),
        Monitor("sendkey ctrl-alt-f6"),
        desk("desk presented"),
        Monitor("sendkey f5"),
        desk("client frame 1 pid"),
        Monitor("sendkey f4"),
        Expect {
            tag: "windowtest",
            text: "success=true frames=0",
        },
        Pause(250),
        Monitor("sendkey shift-f11"),
        init("windowd crashed"),
        init("desktop startup fault"),
        init("desktop startup fault"),
        init("desktop startup fault"),
        init("gave up on windowd"),
        Forbid {
            tag: "init",
            text: "desktop startup fault",
        },
        Forbid {
            tag: "windowd",
            text: "desk ready",
        },
        Pause(3500),
        Monitor("sendkey ctrl-alt-f6"),
    ];
    for (key, text) in [
        ("sendkey ctrl-alt-f2", "front 2 matches"),
        ("sendkey ctrl-alt-f3", "front 3 matches"),
        ("sendkey ctrl-alt-f4", "front 4 matches"),
        ("sendkey ctrl-alt-f5", "front 5 matches"),
        ("sendkey ctrl-alt-f12", "front 12 matches"),
        ("sendkey ctrl-alt-f1", "front 1 matches"),
    ] {
        steps.extend([Monitor(key), Within(5), front(text)]);
    }
    qemu::run_until(
        cmd,
        &steps,
        &fail_on(&[("dispd", "does not match")]),
        false,
        Duration::from_secs(timeout),
        Some(&monitor),
        &place.console,
    )
}
