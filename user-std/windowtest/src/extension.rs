//! Two isolated extension processes. Each receives only the ordinary
//! window endpoint. The harness selects the exercise, never the grants.
use sumi_proto::{BAD_MESSAGE, Status, UNAVAILABLE, from_error, screen::mods, window::desktop::*};
use sumi_rt::{Handle, channel_write};
use sumi_window::{Event, Window};
type Result<T> = std::result::Result<T, Status>;
fn report(h: Handle, msg: &str) -> Result<()> {
    channel_write(h, msg.as_bytes(), &[]).map_err(from_error)
}
fn denied(r: Result<()>) -> Result<()> {
    if r == Err(UNAVAILABLE) {
        Ok(())
    } else {
        Err(BAD_MESSAGE)
    }
}
const KEY: u16 = 23;
const MODS: u16 = mods::SUPER | mods::SHIFT;
pub fn run(end: Handle, h: Handle, pet: bool) -> Result<()> {
    let mut w = Window::connect_alpha(end, if pet { "Perch" } else { "Tiler" }, 160, 100)?;
    for field in [IDENTITY, TITLES, INSPECT] {
        denied(w.observe(LIST, GEOMETRY | field, 0, 0))?;
    }
    denied(w.observe(PICK, GEOMETRY, 0, 0))?;
    denied(w.role(BACKGROUND, 0, 0))?;
    if pet {
        denied(w.hotkey(KEY, MODS, 7))?;
    } else {
        denied(w.role(OVERLAY, 0, 0))?;
        w.hotkey(KEY, MODS, 7)?;
    }
    w.observe(SUBSCRIBE, GEOMETRY, 0, 0)?;
    let mut serial = 0;
    let mut target = 0;
    let mut moved = false;
    let mut drawn = false;
    let generation = w.identity().0;
    loop {
        match w.wait()? {
            Event::Configure(c) => {
                if (c.width, c.height) != (160, 100) {
                    return Err(BAD_MESSAGE);
                }
                serial = c.serial;
            }
            Event::Windows(v) if v.reason == RESYNC => w.observe(SUBSCRIBE, GEOMETRY, 0, 0)?,
            Event::Windows(v) => {
                let [i] = v.items.as_slice() else {
                    return Err(BAD_MESSAGE);
                };
                if i.fields() != GEOMETRY || i.id == w.identity().1 || target != 0 && i.id != target
                {
                    return Err(BAD_MESSAGE);
                }
                if target == 0 {
                    target = i.id;
                    denied(w.manage(&Manage {
                        generation,
                        target,
                        operation: CLOSE,
                        x: 0,
                        y: 0,
                        w: 0,
                        h: 0,
                        value: 0,
                    }))?;
                    if pet {
                        denied(w.manage(&tile(generation, target)))?;
                        // An observer receives no watch epoch. Even a well-formed
                        // first-tile request for the visible target must fail.
                        let read = sumi_proto::window::watch::ReadTile {
                            epoch: 1,
                            target,
                            revision: 0,
                            x: 0,
                            y: 0,
                            w: 1,
                            h: 1,
                        };
                        denied(w.capture(read).map(drop))?;
                        report(h, "pet denied pixel read")?;
                        position(&mut w, i)?;
                        if !w.prepare(serial)? {
                            return Err(BAD_MESSAGE);
                        }
                        let mut frame = w.frame().ok_or(BAD_MESSAGE)?;
                        draw(frame.pixels());
                        frame.commit()?;
                    } else {
                        report(
                            h,
                            "tiler ready, denied title identity process overlay and close",
                        )?;
                    }
                } else if pet {
                    if !drawn {
                        return Err(BAD_MESSAGE);
                    }
                    if !moved {
                        position(&mut w, i)?;
                        moved = true;
                        report(h, "pet tracked window edge")?;
                    } else {
                        denied(position(&mut w, i))?;
                        w.observe(UNSUBSCRIBE, GEOMETRY, 0, 0)?;
                        report(h, "pet lost drawing, kept geometry")?;
                        verify_unsubscribe(&mut w, i)?;
                        report(h, "pet verified unsubscribe across window move")?;
                        break;
                    }
                } else if moved {
                    if (i.x, i.y, i.w, i.h) == (40, 56, 520, 352) {
                        report(h, "tiler observed accepted rectangle")?;
                    } else {
                        denied(w.manage(&tile(generation, target)))?;
                        denied(w.hotkey(KEY, MODS, 7))?;
                        report(h, "tiler lost management and shortcut, kept geometry")?;
                        break;
                    }
                }
            }
            Event::Shortcut(s) if !pet && s.action == 7 && target != 0 && !moved => {
                let other = if generation == 1 { 2 } else { generation - 1 };
                if w.manage(&tile(other, target)) != Err(BAD_MESSAGE) {
                    return Err(BAD_MESSAGE);
                }
                report(h, "tiler API rejected mismatched generation")?;
                w.manage(&tile(generation, target))?;
                moved = true;
            }
            Event::FrameDone(_) if pet => {
                drawn = true;
                report(
                    h,
                    "pet presented, denied title identity process action and close",
                )?;
            }
            Event::Input(_) | Event::Gesture(_) | Event::Text(_) | Event::Shortcut(_) => {
                return Err(BAD_MESSAGE);
            }
            Event::Close => break,
            _ => (),
        }
    }
    w.destroy()?;
    report(h, "extension disconnected")
}
// LIST remains available after withdrawal. Wait for the runner's move
// and a second snapshot beyond it so a queued UPDATE cannot pass as silence.
fn verify_unsubscribe(w: &mut Window, before: &Item) -> Result<()> {
    let deadline = sumi_rt::deadline_after(10_000_000_000);
    let mut changed = false;
    while sumi_rt::clock_get() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(40));
        w.observe(LIST, GEOMETRY, 0, 0)?;
        loop {
            match w.poll()? {
                None if sumi_rt::clock_get() >= deadline => return Err(BAD_MESSAGE),
                None => std::thread::sleep(std::time::Duration::from_millis(5)),
                Some(event) => match event {
                    Event::Windows(v) => {
                        let [item] = v.items.as_slice() else {
                            return Err(BAD_MESSAGE);
                        };
                        if v.reason != SNAPSHOT || item.fields() != GEOMETRY || item.id != before.id
                        {
                            return Err(BAD_MESSAGE);
                        }
                        if changed {
                            return Ok(());
                        }
                        changed = (item.x, item.y, item.w, item.h)
                            != (before.x, before.y, before.w, before.h);
                        break;
                    }
                    Event::Input(_)
                    | Event::Gesture(_)
                    | Event::Text(_)
                    | Event::Shortcut(_)
                    | Event::Close => return Err(BAD_MESSAGE),
                    _ => (),
                },
            }
        }
    }
    Err(BAD_MESSAGE)
}
fn tile(generation: u64, target: u64) -> Manage {
    Manage {
        generation,
        target,
        operation: SET_RECT,
        value: 0,
        x: 40,
        y: 56,
        w: 520,
        h: 352,
    }
}
fn position(w: &mut Window, i: &Item) -> Result<()> {
    w.role(OVERLAY, i.x + 40, i.y.saturating_sub(40))
}
/// An original two-colour cat perched on the document edge. Background
/// pixels remain fully transparent including the unused part of the buffer.
fn draw(pixels: &mut [u32]) {
    pixels.fill(0);
    let face = [
        "  #         #  ",
        "  ##       ##  ",
        "  #o#     #o#  ",
        "  #oo#####oo#  ",
        "  #ooooooooo#  ",
        " #ooooooooooo# ",
        " #oo##ooo##oo# ",
        " #oo##ooo##oo# ",
        " #ooooooooooo# ",
        "  #oooo#oooo#  ",
        "   #ooooooo#   ",
        "   ##o###o##   ",
        "    ##   ##    ",
    ];
    for (j, row) in face.iter().enumerate() {
        for (i, c) in row.bytes().enumerate() {
            let color = match c {
                b'#' => 0xff242521,
                b'o' => 0xfff1b85a,
                _ => continue,
            };
            for y in 1 + 3 * j..4 + 3 * j {
                pixels[160 * y + 3 * i..160 * y + 3 * i + 3].fill(color)
            }
        }
    }
}
