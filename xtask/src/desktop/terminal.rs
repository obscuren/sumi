//! Run actual commands through the graphical terminal, including a
//! cross-process clipboard round trip. Only the broker sees the private roots.
use super::*;
pub(crate) fn check(
    place: &Place,
    image: &image::Image,
    large: bool,
    timeout: u64,
) -> Result<(), String> {
    image::assemble(
        place.root,
        image,
        "",
        large.then_some(MEASURE_RESOLUTION),
        &place.files,
    )?;
    let dir = place.root.join(place.files.esp.parent().unwrap());
    let monitor = dir.join(MONITOR_SOCKET);
    let mut cmd = qemu::headless_command(place.root, &place.files, qemu::CORES);
    cmd.arg("-monitor")
        .arg(format!("unix:{},server,nowait", monitor.display()));
    let shot = |s: &str| {
        format!(
            "screendump {} -f png",
            dir.join(format!("{s}.png")).display()
        )
    };
    let (first, second, restored) = (shot("first"), shot("second"), shot("restored"));
    let steps = [
        ExpectAtLeast {
            tag: "job",
            text: "kernel heap,",
            min: 91_264,
            warn: None,
        },
        Seen {
            tag: "logind",
            text: "5 session slots reserved",
        },
        Await {
            tag: "dispd",
            text: "keyboard open",
        },
        Await {
            tag: "windowd",
            text: "desk ready",
        },
        Monitor("sendkey ctrl-alt-f6"),
        Await {
            tag: "appd",
            text: "first Suzuri ready",
        },
        Pause(350),
        Type("echo one > /tmp/first\n"),
        Expect {
            tag: "appd",
            text: "first shell wrote one",
        },
        Type("sleep 60 && echo fail > completed\n"),
        Pause(650),
        Monitor("sendkey ctrl-c"),
        Pause(300),
        Type("echo ok > interrupted\n"),
        Within(6),
        Expect {
            tag: "appd",
            text: "shell resumed after interruption",
        },
        Type("printf '\\033[2J\\033[Hsuminine\\n'\n"),
        Pause(400),
        Monitor(&first),
        // Clamp the pointer to the origin, then select the eight glyphs at (108,116).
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
        Expect {
            tag: "appd",
            text: "terminal offered selection",
        },
        Expect {
            tag: "appd",
            text: "second Suzuri ready",
        },
        Pause(350),
        Type("echo "),
        Monitor("sendkey meta_l-v"),
        Expect {
            tag: "appd",
            text: "second terminal accepted selection",
        },
        Type(" > /tmp/second\n"),
        Expect {
            tag: "appd",
            text: "second shell wrote suminine",
        },
        Monitor("sendkey meta_l-left"),
        Pause(450),
        Type("echo resized > /tmp/size\n"),
        Expect {
            tag: "appd",
            text: "resized shell wrote marker",
        },
        Monitor(&second),
        Type("exit\n"),
        Expect {
            tag: "appd",
            text: "second Suzuri drained",
        },
        Type("echo back > /tmp/return\n"),
        Expect {
            tag: "appd",
            text: "first terminal retained its job",
        },
        Monitor(&restored),
        Monitor("sendkey meta_l-esc"),
        Pause(250),
        Monitor("sendkey c"),
        Expect {
            tag: "appd",
            text: "first Suzuri drained",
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
    ];
    qemu::run_until(
        cmd,
        &steps,
        &fail_on(&[
            ("dispd", "does not match"),
            ("windowd", "desktop stopped"),
            ("init", "cannot start windowd"),
            ("appd", "bundle check failed"),
            ("init", "appd crashed"),
        ]),
        false,
        Duration::from_secs(timeout),
        Some(&monitor),
        &place.console,
    )
}
