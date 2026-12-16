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
    let pixels = dir.join("loan.ppm");
    let resized = dir.join("loan-resized.ppm");
    let before = format!("screendump {}", pixels.display());
    let after = format!("screendump {}", resized.display());
    let (menu, draft, command) = (shot("menu"), shot("draft"), shot("command"));
    let hello_png = shot("hello-c");
    let mut steps = vec![
        Forbid {
            tag: "windowd",
            text: "client frame ",
        },
        ExpectAtLeast {
            tag: "job",
            text: "kernel heap,",
            min: crate::desktop_memory::selected().minimum_frames(),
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
        Seen {
            tag: "init",
            text: "desktop waiting desk-f6",
        },
        Monitor("sendkey ctrl-alt-f6"),
        Await {
            tag: "init",
            text: "desktop start requested",
        },
        Await {
            tag: "windowd",
            text: "desk ready",
        },
        Seen {
            tag: "dispd",
            text: "desktop registration complete",
        },
        Await {
            tag: "appd",
            text: "first Suzuri ready",
        },
        Seen {
            tag: "appd",
            text: "bound runtime passed",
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
        Type("./borrowtest sample\n"),
        Expect {
            tag: "appd",
            text: "borrower presenting",
        },
        Pause(240),
        Monitor(&before),
        Monitor("sendkey ctrl-alt-f1"),
        Expect {
            tag: "dispd",
            text: "front 1 matches its buffer",
        },
        Await {
            tag: "appd",
            text: "borrower lost",
        },
        Monitor("sendkey ctrl-alt-f6"),
        Expect {
            tag: "appd",
            text: "borrower regained",
        },
        Pause(250),
        Monitor("sendkey meta_l-left"),
        Pause(450),
        Monitor(&after),
        Monitor("sendkey meta_l-backspace"),
        Pause(450),
        Type("./borrowtest stuck\n"),
        Expect {
            tag: "appd",
            text: "borrower stuck",
        },
        Monitor("sendkey meta_l-tab"),
        Pause(300),
        Type("echo alive > unaffected\n"),
        Expect {
            tag: "appd",
            text: "other terminal still responsive",
        },
        Monitor("sendkey meta_l-tab"),
        Pause(350),
        Monitor("sendkey meta_l-backspace"),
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
        Expect {
            tag: "appd",
            text: "terminal routes bound",
        },
        Pause(300),
        Monitor("sendkey meta_l-ret"),
        Expect {
            tag: "appd",
            text: "shortcut ready",
        },
        Pause(420),
        Type("./borrowtest view\n"),
        Expect {
            tag: "appd",
            text: "child view checked",
        },
        Type("./borrowtest window\n"),
        Expect {
            tag: "appd",
            text: "direct survived replacement",
        },
        Monitor("sendkey meta_l-esc"),
        Pause(250),
        Monitor("sendkey c"),
        Expect {
            tag: "appd",
            text: "direct child retired",
        },
        Pause(300),
        Type(
            "tcc -o hello hello.c && tcc -o check check.c && tcc -static -o sc check.c && echo ok > built\n",
        ),
        Expect {
            tag: "appd",
            text: "TCC built window clients",
        },
        Pause(260),
        Type("./hello > cout && echo ok > hellook\n"),
        Expect {
            tag: "appd",
            text: "attached hello client",
        },
        Pause(450),
        Monitor("sendkey meta_l-esc"),
        Pause(250),
        Monitor("sendkey c"),
        Expect {
            tag: "appd",
            text: "verified hello client",
        },
        Pause(260),
        Type("./check > cd && echo ok > cdok\n"),
        Expect {
            tag: "appd",
            text: "attached cd client",
        },
        Pause(450),
        Monitor(&hello_png),
        Monitor("sendkey meta_l-esc"),
        Pause(250),
        Monitor("sendkey c"),
        Expect {
            tag: "appd",
            text: "verified cd client",
        },
        Pause(260),
        Type("./check loop > cl && echo ok > clok\n"),
        Expect {
            tag: "appd",
            text: "attached cl client",
        },
        Pause(450),
        Monitor("sendkey meta_l-esc"),
        Pause(250),
        Monitor("sendkey c"),
        Expect {
            tag: "appd",
            text: "verified cl client",
        },
        Pause(260),
        Type("./rusthello > rd && echo ok > rdok\n"),
        Expect {
            tag: "appd",
            text: "attached rd client",
        },
        Pause(450),
        Monitor("sendkey meta_l-esc"),
        Pause(250),
        Monitor("sendkey c"),
        Expect {
            tag: "appd",
            text: "verified rd client",
        },
        Pause(260),
        Type("./rusthello loop > rl && echo ok > rlok\n"),
        Expect {
            tag: "appd",
            text: "attached rl client",
        },
        Pause(450),
        Monitor("sendkey meta_l-esc"),
        Pause(250),
        Monitor("sendkey c"),
        Expect {
            tag: "appd",
            text: "verified rl client",
        },
        Pause(300),
        Type("./rusthello kami > kami && echo ok > kamiok\n"),
        Expect {
            tag: "appd",
            text: "attached kami client",
        },
        Pause(600),
        Monitor("sendkey tab"),
        Pause(220),
        Monitor("sendkey shift-f10"),
        Pause(250),
        Monitor("sendkey ret"),
        Pause(300),
        Monitor("sendkey meta_l-esc"),
        Pause(250),
        Monitor("sendkey c"),
        Expect {
            tag: "appd",
            text: "verified kami client",
        },
        Pause(300),
        Type("./sc > static && echo ok > staticok\n"),
        Expect {
            tag: "appd",
            text: "attached static client",
        },
        Pause(450),
        Monitor("sendkey meta_l-esc"),
        Pause(250),
        Monitor("sendkey c"),
        Expect {
            tag: "appd",
            text: "verified static client",
        },
        Pause(300),
        Type("./check lost > loss || echo ok > lostok\n"),
        Expect {
            tag: "appd",
            text: "C disconnect delivered once",
        },
        Pause(300),
        Type("exit\n"),
        Expect {
            tag: "appd",
            text: "shortcut terminal drained",
        },
    ];
    for _ in 0..18 {
        steps.push(Monitor("mouse_move -110 110"))
    }
    steps.extend([
        Pause(180),
        Monitor("mouse_move 25 -14"),
        Pause(150),
        Monitor("mouse_button 1"),
        Pause(100),
        Monitor("mouse_button 0"),
        Pause(360),
        Monitor(&menu),
        Monitor("sendkey ret"),
        Expect {
            tag: "appd",
            text: "menu ready",
        },
        Pause(420),
        Type("exit\n"),
        Expect {
            tag: "appd",
            text: "panel terminal drained",
        },
        Monitor("sendkey meta_l-spc"),
        Pause(440),
        Type("suz"),
        Pause(350),
        Monitor("sendkey ret"),
        Expect {
            tag: "appd",
            text: "catalogue ready",
        },
        Pause(430),
        Type("exit\n"),
        Expect {
            tag: "appd",
            text: "catalogue terminal drained",
        },
        Monitor("sendkey meta_l-spc"),
        Pause(420),
        Monitor("sendkey tab"),
        Pause(200),
        Type("echo reviewed > draft"),
        Pause(300),
        Monitor(&command),
        Monitor("sendkey ret"),
        Expect {
            tag: "appd",
            text: "draft ready",
        },
        Expect {
            tag: "appd",
            text: "draft awaiting confirmation",
        },
        Monitor(&draft),
        Monitor("sendkey ret"),
        Expect {
            tag: "appd",
            text: "draft confirmed",
        },
        Type("exit\n"),
        Expect {
            tag: "appd",
            text: "draft terminal drained",
        },
        Expect {
            tag: "appd",
            text: "shell components drained",
        },
        Expect {
            tag: "appd",
            text: "two direct siblings visible",
        },
        Monitor("sendkey meta_l-esc"),
        Pause(250),
        Monitor("sendkey c"),
        Expect {
            tag: "appd",
            text: "one direct sibling remains",
        },
        Pause(300),
        Monitor("sendkey meta_l-esc"),
        Pause(250),
        Monitor("sendkey c"),
        Expect {
            tag: "appd",
            text: "both direct siblings closed",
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
            ("appd", "bundle check failed"),
            ("init", "appd crashed"),
            ("borrowtest", "FAILED"),
        ]),
        false,
        Duration::from_secs(timeout),
        Some(&monitor),
        &place.console,
    )?;
    check_pixels(&pixels, 100, 108, 720, 440)?;
    let (w, h) = if large { (952, 1168) } else { (632, 768) };
    check_pixels(&resized, 4, 28, w, h)
}

fn check_pixels(path: &Path, x: usize, y: usize, w: usize, h: usize) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let (width, height, p) = qemu::ppm(&bytes)?;
    let stride = width;
    if stride < x + w || height < y + h {
        return Err("short borrow capture".into());
    }
    let scale = (w / 320).min(h / 200);
    let left = x + (w - scale * 320) / 2;
    let top = y + (h - scale * 200) / 2;
    let pixel = |x: usize, y: usize| {
        let i = 3 * (y * stride + x);
        &p[i..i + 3]
    };
    if pixel(left - 1, top) != [0, 0, 0] || pixel(left, top - 1) != [0, 0, 0] {
        return Err(format!("uncentred borrow {}", path.display()));
    }
    // The sample marker is sent only after four acknowledged frames.
    let origin = pixel(left, top);
    if origin != [0x20, 12, 243] {
        return Err(format!("wrong sample frame {}", path.display()));
    }
    for (dx, dy) in [(0, 0), (1, 0), (14, 37), (319, 199)] {
        let v = origin[1].wrapping_add((dx ^ dy) as u8);
        for xx in 0..scale {
            for yy in 0..scale {
                if pixel(left + dx * scale + xx, top + dy * scale + yy) != [0x20, v, 255 - v] {
                    return Err(format!("borrow pixels {} ({dx},{dy})", path.display()));
                }
            }
        }
    }
    Ok(())
}
