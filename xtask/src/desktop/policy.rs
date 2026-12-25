//! Real key transitions and seat pixels, including the final physical scanline.
use super::*;
pub(super) fn steps<'a>(
    s: &mut Vec<qemu::Step<'a>>,
    shots: &'a [String; 4],
    large: bool,
    menu: &'a str,
) {
    let done = |text| Expect {
        tag: "windowd",
        text,
    };
    let client = |text| Expect {
        tag: "windowtest",
        text,
    };
    s.extend([
        Pause(250),
        Monitor("sendkey h"),
        done("size=480x300 serial=1"),
        Monitor("sendkey meta_l-left"),
        done(if large {
            "size=952x1168 serial=2"
        } else {
            "size=632x768 serial=2"
        }),
        Monitor("sendkey f4"),
        client("success=true frames=0 kernel_bytes=0"),
        Pause(250),
        Monitor("sendkey h"),
        done(if large {
            "size=952x1168 serial=1"
        } else {
            "size=632x768 serial=1"
        }),
        Monitor("sendkey meta_l-down"),
        done("size=480x300 serial=2"),
        Monitor("sendkey f4"),
        client("success=true frames=0 kernel_bytes=0"),
    ]);
    for start in ["sendkey d", "sendkey f5"] {
        s.extend([
            Pause(250),
            Monitor(start),
            done("client frame 1 pid"),
            Monitor("sendkey j"),
            client("gesture consumed once, text enabled"),
            Monitor("sendkey alt-apostrophe"),
            Pause(220),
            Monitor("sendkey e"),
            client("composed U+00E9 once"),
            Monitor("sendkey k"),
            client("relative motion enabled"),
            Monitor("sendkey esc"),
            client("pointer freed"),
            Monitor("sendkey meta_l-right"),
            done(if large {
                "size=952x1168 serial=2"
            } else {
                "size=632x768 serial=2"
            }),
            Monitor("sendkey f"),
            client("app requested fullscreen transition"),
            client("fullscreen entered"),
            done(if large {
                "size=1920x1200 serial=3"
            } else {
                "size=1280x800 serial=3"
            }),
            Monitor("sendkey f"),
            client("app requested fullscreen transition"),
            client("fullscreen left"),
            done(if large {
                "size=952x1168 serial=4"
            } else {
                "size=632x768 serial=4"
            }),
            Monitor("sendkey f"),
            client("fullscreen entered"),
            done(if large {
                "size=1920x1200 serial=5"
            } else {
                "size=1280x800 serial=5"
            }),
            Monitor("sendkey meta_l-shift-f"),
            client("fullscreen left"),
            done(if large {
                "size=952x1168 serial=6"
            } else {
                "size=632x768 serial=6"
            }),
            Monitor("sendkey f4"),
            client("success=true frames=0 kernel_bytes=0"),
        ]);
    }
    s.extend([
        Pause(250),
        Monitor("sendkey l"),
        client("fullscreen entered"),
        done(if large {
            "size=1920x1200 serial=2"
        } else {
            "size=1280x800 serial=2"
        }),
        Monitor("sendkey f"),
        client("fullscreen left"),
        done("size=480x300 serial=3"),
        Monitor("sendkey f4"),
        client("success=true frames=0 kernel_bytes=0"),
    ]);
    s.extend([
        Pause(250),
        Monitor("sendkey d"),
        done("client frame 1 pid"),
        // Each inspector asks for a buffer without the memory for it. The log
        // has it once for the launch, not once for every child.
        Monitor("sendkey i"),
        Expect {
            tag: "windowd",
            text: "got no memory for a picture",
        },
        Forbid {
            tag: "windowd",
            text: "got no memory for a picture",
        },
        Expect {
            tag: "windowtest",
            text: "inspector frame 1 surface",
        },
        Monitor("sendkey a"),
        client("inspector received its own gesture"),
        Expect {
            tag: "windowtest",
            text: "inspector frame 2 surface",
        },
        Monitor("sendkey ctrl-alt-f1"),
        Expect {
            tag: "windowtest",
            text: "responder=0 starts=1 visible=3",
        },
        Monitor("sendkey ctrl-alt-f6"),
        Expect {
            tag: "windowtest",
            text: "responder=2 starts=2 visible=1",
        },
        Expect {
            tag: "windowtest",
            text: "inspector frame 3 surface",
        },
        Monitor("sendkey f4"),
        Expect {
            tag: "windowtest",
            text: "inspector closed",
        },
        Expect {
            tag: "windowtest",
            text: "responder=1 starts=2 visible=1",
        },
        Monitor("sendkey a"),
        done("size=480x300 serial=1"),
        Monitor("sendkey i"),
        Expect {
            tag: "windowtest",
            text: "inspector frame 1 surface",
        },
        Monitor("sendkey f4"),
        Expect {
            tag: "windowtest",
            text: "inspector closed",
        },
        Allow {
            tag: "windowd",
            text: "got no memory for a picture",
        },
        Monitor("sendkey g"),
        Expect {
            tag: "windowtest",
            text: "frameless left half",
        },
        done("shown 100,108 480x300"),
        Monitor("sendkey meta_l-esc"),
        Pause(240),
        Monitor(menu),
        Monitor("sendkey c"),
        Expect {
            tag: "windowtest",
            text: "success=true frames=0 kernel_bytes=0",
        },
        Pause(250),
        Monitor("sendkey d"),
        done("client frame 1 pid"),
        Monitor("sendkey t"),
        Expect {
            tag: "windowtest",
            text: "wedged reader mapped",
        },
        // Explicitly cover the first root with its cascaded peer.
        Monitor("mouse_move 0 32"),
        Monitor("mouse_button 1"),
        Monitor("mouse_move -32 -32"),
        Monitor("mouse_button 0"),
        done("covered=true"),
        Monitor("mouse_move 32 0"),
        Monitor("sendkey meta_l-esc"),
        Pause(180),
        Monitor("sendkey x"),
        done("surface dismissed"),
        done("covered=false"),
        done("client frame 2 pid"),
        // The window in front went, so a key counts after a pause (D7e).
        Pause(login::REST),
        Monitor("sendkey a"),
        done("client frame 3 pid"),
        Expect {
            tag: "windowtest",
            text: "success=false frames=0 kernel_bytes=0",
        },
        Monitor("sendkey f4"),
        Expect {
            tag: "windowtest",
            text: "success=true frames=0 kernel_bytes=0",
        },
    ]);
    s.extend([
        Pause(250),
        Monitor("sendkey d"),
        done("client frame 1 pid"),
        Monitor("sendkey meta_l-shift-4"),
        done("covered=true"),
        Pause(180),
        Monitor(&shots[0]),
        Monitor("sendkey meta_l-4"),
        done("covered=false"),
        done("client frame 2 pid"),
        Monitor("sendkey meta_l-left"),
        done(if large {
            "size=952x1168 serial=2"
        } else {
            "size=632x768 serial=2"
        }),
        Monitor(&shots[1]),
        Monitor("sendkey meta_l-up"),
        done(if large {
            "size=1912x1168 serial=3"
        } else {
            "size=1272x768 serial=3"
        }),
        Monitor("sendkey meta_l-shift-f"),
        done(if large {
            "size=1920x1200 serial=4"
        } else {
            "size=1280x800 serial=4"
        }),
        Monitor(&shots[2]),
        Monitor("sendkey meta_l-down"),
        done("size=480x300 serial=5"),
        Monitor("sendkey meta_l-m"),
        done("covered=true"),
        Monitor("sendkey meta_l-tab"),
        done("covered=false"),
        done("size=480x300 serial=5"),
        Monitor(&shots[3]),
        Monitor("sendkey f4"),
        Expect {
            tag: "windowtest",
            text: "success=true frames=0 kernel_bytes=0",
        },
        Pause(250),
        Monitor("sendkey meta_l-1"),
        Pause(180),
        // Restore the starting point expected by the later consent click.
        Monitor("mouse_move 100 120"),
        Monitor("mouse_move 100 120"),
        Monitor("mouse_move 100 120"),
    ]);
}
pub(super) fn check(paths: &[PathBuf; 4], size: image::Resolution) -> Result<(), String> {
    for (i, p) in paths.iter().enumerate() {
        let bytes = fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
        let (w, h, pixels) = qemu::ppm(&bytes)?;
        if (w, h) != (size.0 as usize, size.1 as usize) {
            return Err("policy capture size".into());
        }
        let at = |x: usize, y: usize| &pixels[3 * (x + y * w)..3 * (x + y * w) + 3];
        let desk = [143, 142, 137];
        let warm = [198, 92, 66];
        let mark = [255, 239, 191];
        let ok = match i {
            0 => at(156, 164) == desk && at(100, 108) == desk,
            1 => {
                at(60, 80) == mark
                    && at(w / 2 - 12, h - 15) == [60, 105, 108]
                    && at(w / 2 - 5, h - 5) == [36, 37, 33]
                    && at(w / 2 + 1, 60) == desk
            }
            2 => {
                at(60, 80) == mark
                    && at(0, 0) == [36, 37, 33]
                    && at(w - 8, h - 8) == [60, 105, 108]
                    && at(w - 1, h - 1) == [36, 37, 33]
            }
            _ => at(156, 164) == mark && at(266, 240) == warm && at(60, 80) == desk,
        };
        if !ok {
            return Err(format!("policy pixels failed for {}", p.display()));
        }
    }
    Ok(())
}
