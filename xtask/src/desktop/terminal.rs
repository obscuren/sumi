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
    let launcher = dir.join("terminal-launcher.ppm");
    let launcher_origin = if large { (710, 220) } else { (390, 147) };
    let siblings = dir.join("siblings.ppm");
    let first_strip = (112, 228);
    let wider_second_strip = (470, 228);
    let taller_second_strip = (340, 324);
    let wider_colour = [0x30, 0x4b, 0x61];
    let taller_colour = [0x6a, 0x40, 0x4a];
    let title = dir.join("first-title.ppm");
    let switched = dir.join("first-switched.ppm");
    let exposed = dir.join("first-exposed.ppm");
    let returned = dir.join("first-returned.ppm");
    let pixels = dir.join("loan.ppm");
    let resized = dir.join("loan-resized.ppm");
    // The borrower runs in the second Suzuri, cascaded 32 pixels down and right.
    let borrower_content = (132, 140, 720, 440);
    let tiled = if large {
        (4, 28, 952, 1168)
    } else {
        (4, 28, 632, 768)
    };
    let (menu, draft, command) = (shot("menu"), shot("draft"), shot("command"));
    let hello_png = shot("hello-c");
    let grown = dir.join("grown.ppm");
    let appeared = dir.join("hello-appeared.ppm");
    let mut steps = vec![
        Forbid {
            tag: "windowd",
            text: "client frame ",
        },
        ExpectAtLeast {
            tag: "job",
            text: "kernel heap,",
            min: image::desktop_floor(false, image.guest),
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
            text: if large {
                "desk ready 1920x1200 stride 1920 quota 4500 pages slots=2"
            } else {
                "desk ready 1280x800 stride 1280 quota 2000 pages slots=2"
            },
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
        Pause(login::REST),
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
        Screendump {
            capture: &title,
            wait_for: None,
        },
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
        Pause(login::REST),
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
        Within(4),
        capture_sample(&pixels, borrower_content),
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
        Within(4),
        capture_sample(&resized, tiled),
        Monitor("sendkey meta_l-backspace"),
        Pause(450),
        Type("./borrowtest stuck\n"),
        Expect {
            tag: "appd",
            text: "borrower stuck",
        },
        Monitor("sendkey meta_l-tab"),
        // Focus changes before the covering frame has been replaced.
        // Match the active title because selection can invert the text.
        Within(4),
        Screendump {
            capture: &switched,
            wait_for: Some(qemu::PixelMatch {
                reference: qemu::PixelSource::Screenshot(&title),
                from: (100, 87),
                to: (100, 87),
                alternate: None,
                size: (212, 17),
            }),
        },
        Type("echo alive > unaffected\n"),
        Expect {
            tag: "appd",
            text: "other terminal still responsive",
        },
        Screendump {
            capture: &exposed,
            wait_for: None,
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
        // Whoever types on after a window has gone runs nothing in the next one (D7e). If a
        // line did run there, `appd` finds its file.
        Type(TYPED_ON),
        Await {
            tag: "appd",
            text: "second Suzuri drained",
        },
        Await {
            tag: "windowd",
            text: "keys dropped",
        },
        // At HD the tiled terminal completely covers the first one.
        // Its process can drain before the first window becomes visible.
        // Wait for the original eight glyphs before sending any keys.
        Within(4),
        Screendump {
            capture: &returned,
            wait_for: Some(qemu::PixelMatch {
                reference: qemu::PixelSource::Screenshot(&exposed),
                from: (108, 116),
                to: (108, 116),
                alternate: None,
                size: (64, 19),
            }),
        },
        Pause(login::REST),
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
        // A window that goes leaves no key for the next one before a pause (D7e). This is so
        // after each window that closes here.
        Pause(login::REST),
        Monitor("sendkey meta_l-ret"),
        Expect {
            tag: "appd",
            text: "shortcut ready",
        },
        Pause(login::REST),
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
        Pause(login::REST),
        Type(
            "tcc -o hello hello.c && tcc -o check check.c && tcc -static -o sc check.c \
             && tcc -o hold hold.c && echo ok > built\n",
        ),
        Expect {
            tag: "appd",
            text: "TCC built window clients",
        },
        Pause(260),
        // Two programs hold so much memory that the terminal gets none for a picture
        // of the whole HD screen. On the small screen there is enough. If the second
        // cannot start, its marker says so.
        //
        // The terminal's job has 5632 pages. It uses about 1887, 310 for its picture.
        // The two take 2 x 1281 and a little more. So at most 1493 are left, and the
        // picture needs more than 2000. The shell's own job has 4096: Fude's 1000 or so and the
        // two programs fit.
        Type("./hold 2 & ./hold && echo ok > released || echo ended >> held\n"),
        Expect {
            tag: "appd",
            text: "program holds memory",
        },
        Monitor("sendkey meta_l-up"),
        if large {
            Expect {
                tag: "windowd",
                text: "got no memory for a picture",
            }
        } else {
            Pause(450)
        },
        // The terminal still takes keys. This one ends the program.
        Type("\n"),
        Expect {
            tag: "appd",
            text: "terminal ran on without a picture",
        },
        // Then the picture comes by itself. Until it does, the desktop shows the
        // old one and a plain area here.
        Within(4),
        Screendump {
            capture: &grown,
            wait_for: Some(qemu::PixelMatch {
                reference: qemu::PixelSource::Solid([0x32, 0x33, 0x32]),
                from: (0, 0),
                to: if large { (1900, 1000) } else { (1260, 600) },
                alternate: None,
                size: (1, 1),
            }),
        },
        Monitor("sendkey meta_l-down"),
        Pause(450),
        // This program opens its window while the person is on another console.
        // windowd says that it refused the first picture there. After the return
        // the window has to appear by itself. The point lies inside it, whether it
        // is cascaded or not, and the terminal behind it has no such colour. Only
        // then come the keys below: they close what is in front.
        Type("sleep 2 && ./hello > cout && echo ok > hellook\n"),
        Monitor("sendkey ctrl-alt-f1"),
        Expect {
            tag: "windowd",
            text: "waits for the seat with its first picture",
        },
        Monitor("sendkey ctrl-alt-f6"),
        Within(4),
        Screendump {
            capture: &appeared,
            wait_for: Some(qemu::PixelMatch {
                reference: qemu::PixelSource::Solid([0xe4, 0xe0, 0xd9]),
                from: (0, 0),
                to: (480, 280),
                alternate: None,
                size: (1, 1),
            }),
        },
        Monitor("sendkey meta_l-esc"),
        Pause(250),
        Monitor("sendkey c"),
        Expect {
            tag: "appd",
            text: "verified hello client",
        },
        Pause(login::REST),
        Type("./check > cd && echo ok > cdok\n"),
        Expect {
            tag: "appd",
            text: "attached cd client",
        },
        Pause(login::REST),
        Monitor(&hello_png),
        Monitor("sendkey meta_l-esc"),
        Pause(250),
        Monitor("sendkey c"),
        Expect {
            tag: "appd",
            text: "verified cd client",
        },
        Pause(login::REST),
        Type("./check loop > cl && echo ok > clok\n"),
        Expect {
            tag: "appd",
            text: "attached cl client",
        },
        Pause(login::REST),
        Monitor("sendkey meta_l-esc"),
        Pause(250),
        Monitor("sendkey c"),
        Expect {
            tag: "appd",
            text: "verified cl client",
        },
        Pause(login::REST),
        Type("./rusthello > rd && echo ok > rdok\n"),
        Expect {
            tag: "appd",
            text: "attached rd client",
        },
        Pause(login::REST),
        Monitor("sendkey meta_l-esc"),
        Pause(250),
        Monitor("sendkey c"),
        Expect {
            tag: "appd",
            text: "verified rd client",
        },
        Pause(login::REST),
        Type("./rusthello loop > rl && echo ok > rlok\n"),
        Expect {
            tag: "appd",
            text: "attached rl client",
        },
        Pause(login::REST),
        Monitor("sendkey meta_l-esc"),
        Pause(250),
        Monitor("sendkey c"),
        Expect {
            tag: "appd",
            text: "verified rl client",
        },
        Pause(login::REST),
        Type("./rusthello kami > kami && echo ok > kamiok\n"),
        Expect {
            tag: "appd",
            text: "attached kami client",
        },
        Pause(login::REST),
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
        Pause(login::REST),
        Type("./sc > static && echo ok > staticok\n"),
        Expect {
            tag: "appd",
            text: "attached static client",
        },
        Pause(login::REST),
        Monitor("sendkey meta_l-esc"),
        Pause(250),
        Monitor("sendkey c"),
        Expect {
            tag: "appd",
            text: "verified static client",
        },
        Pause(login::REST),
        Type("./check lost > loss || echo ok > lostok\n"),
        Expect {
            tag: "appd",
            text: "C disconnect delivered once",
        },
        Pause(login::REST),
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
        Pause(login::REST),
        Type("exit\n"),
        Expect {
            tag: "appd",
            text: "panel terminal drained",
        },
        Pause(login::REST),
        Monitor("sendkey meta_l-spc"),
        Within(4),
        launcher_face(&launcher, large),
        Type("suz"),
        Pause(900),
        Monitor("sendkey ret"),
        Expect {
            tag: "appd",
            text: "catalogue ready",
        },
        Pause(login::REST),
        Type("exit\n"),
        Expect {
            tag: "appd",
            text: "catalogue terminal drained",
        },
        Pause(login::REST),
        Monitor("sendkey meta_l-spc"),
        Within(4),
        launcher_face(&launcher, large),
        Monitor("sendkey tab"),
        // The draft's dollar prefix replaces the program search chevron.
        // Wait for a solid ink pixel in its top stroke before typing.
        Within(4),
        Screendump {
            capture: &launcher,
            wait_for: Some(qemu::PixelMatch {
                reference: qemu::PixelSource::Solid([0x55, 0x54, 0x50]),
                from: (0, 0),
                to: (launcher_origin.0 + 20, launcher_origin.1 + 18),
                alternate: None,
                size: (1, 1),
            }),
        },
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
        // The first window exposes a left strip. The cascaded second window
        // extends to the right if wider or below if taller. Either can map first.
        // Check both strips in the same captured frame.
        Within(4),
        Screendump {
            capture: &siblings,
            wait_for: Some(qemu::PixelMatch {
                reference: qemu::PixelSource::Solid(wider_colour),
                from: (0, 0),
                to: first_strip,
                alternate: Some(wider_second_strip),
                size: (1, 1),
            }),
        },
        Monitor("sendkey meta_l-esc"),
        Pause(250),
        Monitor("sendkey c"),
        Expect {
            tag: "appd",
            text: "one direct sibling remains",
        },
        Pause(login::REST),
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
    let bytes = std::fs::read(siblings).map_err(|e| e.to_string())?;
    let (width, height, rgb) = qemu::ppm(&bytes)?;
    let matches = |(x, y): (usize, usize), colour: [u8; 3]| {
        width > x && height > y && rgb[(y * width + x) * 3..][..3] == colour
    };
    if !(matches(first_strip, wider_colour) && matches(taller_second_strip, taller_colour)
        || matches(first_strip, taller_colour) && matches(wider_second_strip, wider_colour))
    {
        return Err("missing wider or taller sibling in the same capture".into());
    }
    check_pixels(&pixels, borrower_content)?;
    check_pixels(&resized, tiled)
}

/// One short line, so that hardly ever half a second passes between two of its keys. That
/// would count as a pause. It still takes longer to type than the terminal takes to go.
const TYPED_ON: &str = "echo lost > hole\n";

type Content = (usize, usize, usize, usize);

fn sample_layout((x, y, w, h): Content) -> (usize, usize, usize) {
    let scale = (w / 320).min(h / 200);
    let left = x + (w - scale * 320) / 2;
    let top = y + (h - scale * 200) / 2;
    (left, top, scale)
}

// A newly tiled window may still show the previous buffer. Wait for
// the last scaled pixel of the fourth acknowledged sample in its new
// position. Keep the border, scale and interior checks on that capture.
fn capture_sample(capture: &Path, content: Content) -> qemu::Step<'_> {
    let (left, top, scale) = sample_layout(content);
    let last = 12_u8.wrapping_add((319_u16 ^ 199) as u8);
    Screendump {
        capture,
        wait_for: Some(qemu::PixelMatch {
            reference: qemu::PixelSource::Solid([0x20, last, 255 - last]),
            from: (0, 0),
            to: (left + scale * 320 - 1, top + scale * 200 - 1),
            alternate: None,
            size: (1, 1),
        }),
    }
}

fn check_pixels(path: &Path, content: Content) -> Result<(), String> {
    let (x, y, w, h) = content;
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let (width, height, p) = qemu::ppm(&bytes)?;
    let stride = width;
    if stride < x + w || height < y + h {
        return Err("short borrow capture".into());
    }
    let (left, top, scale) = sample_layout(content);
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
