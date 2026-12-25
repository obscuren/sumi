#![cfg_attr(target_os = "sumi", feature(sumi_ext))]
//! The child owns all content. There is no framebuffer or display handle here.
#[cfg(target_os = "sumi")]
mod bundle;
#[cfg(target_os = "sumi")]
mod reader;
#[cfg(target_os = "sumi")]
mod watch;
#[cfg(target_os = "sumi")]
fn component() -> Result<(), sumi_proto::Status> {
    use sumi_proto::window::desktop::*;
    let h = sumi_rt::bootstrap()
        .take("component")
        .ok_or(sumi_proto::BAD_MESSAGE)?;
    let mut w = sumi_window::Window::join_component(h, "Admission", 160, 36)?;
    if w.request_fullscreen(true).is_ok()
        || w.role(OVERLAY, 0, 0).is_ok()
        || w.role(PANEL, 0, 96).is_ok()
        || w.observe(LIST, GEOMETRY | IDENTITY, 0, 0).is_ok()
    {
        return Err(sumi_proto::BAD_MESSAGE);
    }
    use sumi_proto::BAD_MESSAGE;
    use sumi_window::Event;
    w.observe(SUBSCRIBE, GEOMETRY | TITLES, 0, 0)?;
    let mut origin = None;
    let mut returned = false;
    let mut presented = false;
    let mut listed = false;
    let switch = |w: &mut sumi_window::Window, desktop| {
        w.manage(&Manage {
            generation: w.identity().0,
            operation: SWITCH,
            target: 0,
            value: desktop,
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        })
    };
    while !(returned && presented && listed) {
        match w.wait()? {
            Event::Configure(c) if c.height == 36 && c.width >= 1280 => {
                if !w.prepare(c.serial)? {
                    return Err(BAD_MESSAGE);
                }
                let mut frame = w.frame().ok_or(BAD_MESSAGE)?;
                frame.pixels().fill(0xffc9c8c3);
                frame.commit()?;
            }
            Event::FrameDone(_) => presented = true,
            Event::Windows(v) if v.items.is_empty() && v.reason == SNAPSHOT => listed = true,
            Event::Workspace(v) if v.active == 0 && v.count == 4 => match origin {
                None => {
                    origin = Some(v.desktop);
                    switch(&mut w, v.desktop % v.count + 1)?;
                }
                Some(old) if v.desktop != old => switch(&mut w, old)?,
                _ => returned = true,
            },
            Event::Activity(_) | Event::Released(_) | Event::Redraw => (),
            Event::Focus(f) if !f.focused => (),
            _ => return Err(BAD_MESSAGE),
        }
    }
    w.destroy()
}

#[cfg(not(target_os = "sumi"))]
fn main() {}
#[cfg(target_os = "sumi")]
fn main() -> std::process::ExitCode {
    if let Some(role) = std::os::sumi::startup::names()
        .iter()
        .find(|s| matches!(s.as_str(), "watch-owner" | "watch-target"))
    {
        return if watch::run(role == "watch-owner").is_ok() {
            std::process::ExitCode::SUCCESS
        } else {
            std::process::ExitCode::FAILURE
        };
    }
    if std::os::sumi::startup::names()
        .iter()
        .any(|s| s == "component")
    {
        return if component().is_ok() {
            std::process::ExitCode::SUCCESS
        } else {
            std::process::ExitCode::FAILURE
        };
    }
    if std::os::sumi::startup::names()
        .iter()
        .any(|s| s == "exchange")
    {
        return if reader::run().is_ok() {
            std::process::ExitCode::SUCCESS
        } else {
            std::process::ExitCode::FAILURE
        };
    }
    if std::os::sumi::startup::names()
        .iter()
        .any(|s| s == "application")
    {
        return if bundle::run().is_ok() {
            std::process::ExitCode::SUCCESS
        } else {
            std::process::ExitCode::FAILURE
        };
    }
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(_) => std::process::ExitCode::FAILURE,
    }
}
#[cfg(target_os = "sumi")]
fn run() -> Result<(), sumi_proto::Status> {
    use sumi_proto::{BAD_MESSAGE, from_error};
    use sumi_rt::{MsgInfo, bootstrap, channel_read, channel_write, deadline_after, ns};
    use sumi_window::{Event, Window};
    let mut boot = bootstrap();
    let mut names = std::os::sumi::startup::names();
    names.sort();
    let basic = boot.take("window").ok_or(BAD_MESSAGE)?;
    if std::env::args().nth(1).as_deref() == Some("helper") {
        let mut buf = [0; 64];
        let mut req = [0; 16];
        sumi_proto::window::RequestFrame {}.encode(&mut req)?;
        let info = sumi_rt::call(
            basic,
            &mut req,
            &[],
            &mut buf,
            &mut [],
            deadline_after(2_000_000_000),
        )
        .map_err(from_error)?;
        return if sumi_proto::Header::decode(&buf[..info.bytes as usize])?.status
            == from_error(sumi_rt::Error::AccessDenied)
        {
            Ok(())
        } else {
            Err(BAD_MESSAGE)
        };
    }
    let report = boot.take("report").ok_or(BAD_MESSAGE)?;
    let view = boot.take("ns").ok_or(BAD_MESSAGE)?;
    let mut info = MsgInfo::default();
    let mut gate = [0; 1];
    sumi_rt::wait_one(
        report,
        sumi_rt::SIG_READABLE | sumi_rt::SIG_PEER_CLOSED,
        deadline_after(5_000_000_000),
    )
    .map_err(from_error)?;
    channel_read(report, &mut gate, &mut [], &mut info).map_err(from_error)?;
    if !matches!(gate[0], 1..=11 | 13..=16) {
        return Err(BAD_MESSAGE);
    }
    channel_write(
        report,
        format!("inventory {}", names.join(",")).as_bytes(),
        &[],
    )
    .map_err(from_error)?;
    if names != ["ctl", "ns", "report", "window"] || std::os::sumi::startup::terminal_marks() != 0 {
        return Err(BAD_MESSAGE);
    }
    for n in [
        "job",
        "debug_log",
        "session",
        "tty",
        "tty:job",
        "fd:0",
        "fd:1",
        "fd:2",
        "outgoing",
        "framebuffer",
        "control",
    ] {
        if boot.take(n).is_some() {
            return Err(BAD_MESSAGE);
        }
    }
    for path in [
        "/test/window-control",
        "/test/window",
        "/admin/display/desktop",
        "/svc/display",
        "/dev/kbd0",
        "/dev/mouse0",
        "/boot/bin/windowprobe",
    ] {
        if ns::open(view, path, 0, deadline_after(1_000_000_000)).is_ok() {
            return Err(BAD_MESSAGE);
        }
    }
    channel_write(report, b"private view verified", &[]).map_err(from_error)?;
    if matches!(gate[0], 10 | 11) {
        return extension::run(basic, report, gate[0] == 10);
    }
    match gate[0] {
        14 => return sheet::run(basic, report),
        15 => return sheet::hang(basic, report),
        16 => return sheet::again(basic, report),
        _ => (),
    }
    let (w, h) = if gate[0] == 6 { (800, 600) } else { (480, 300) };
    let mut window = if gate[0] == 8 {
        Window::connect_alpha(basic, "Glaze", 360, 220)?
    } else {
        Window::connect(basic, "Colour study", w, h)?
    };
    if gate[0] == 9 {
        window.request_fullscreen(true)?;
    }
    if gate[0] == 6 {
        pressure::exercise().map_err(from_error)?;
        window.exercise_limits()?;
        channel_write(report, b"pressure checks passed", &[]).map_err(from_error)?;
    }
    if matches!(gate[0], 7 | 13) {
        if !matches!(window.wait()?, Event::Configure(_)) {
            return Err(BAD_MESSAGE);
        }
        window.register()?;
        let mut frame = window.frame().ok_or(BAD_MESSAGE)?;
        paint(frame.pixels(), (w, h), false);
        frame.commit()?;
        while !matches!(window.wait()?, Event::FrameDone(_)) {}
        let message: &[u8] = if gate[0] == 13 {
            window.set_shape(&sumi_proto::window::SetShape {
                bare: true,
                whole: true,
                regions: Vec::new(),
            })?;
            b"wedged bare"
        } else {
            b"wedged"
        };
        channel_write(report, message, &[]).map_err(from_error)?;
        let blocked = sumi_rt::port_create().map_err(from_error)?;
        loop {
            sumi_rt::port_wait(blocked, sumi_rt::WAIT_FOREVER).map_err(from_error)?;
        }
    }
    if matches!(gate[0], 2 | 3) {
        if gate[0] == 3 {
            // Leave both charged buffers in windowd, with an unread reply
            // queued on the endpoint that outlives this process.
            if !matches!(window.wait()?, Event::Configure(_)) {
                return Err(BAD_MESSAGE);
            }
            window.register()?;
            window.register()?;
            window.queue_before_exit()?;
        }
        window.transfer(report)?;
        if gate[0] == 2 {
            sumi_rt::wait_one(
                report,
                sumi_rt::SIG_READABLE | sumi_rt::SIG_PEER_CLOSED,
                deadline_after(6_000_000_000),
            )
            .map_err(from_error)?;
            channel_read(report, &mut gate, &mut [], &mut info).map_err(from_error)?;
        }
        return Ok(());
    }
    application::run(window, report, gate[0])
}

#[cfg(target_os = "sumi")]
mod application;
#[cfg(target_os = "sumi")]
mod extension;
#[cfg(target_os = "sumi")]
mod pressure;
#[cfg(target_os = "sumi")]
mod sheet;
#[cfg(target_os = "sumi")]
fn paint(pixels: &mut [u32], (w, h): (u32, u32), alternate: bool) {
    // Packed little-endian XRGB. The one-pixel client edge makes
    // incorrect stride, origin and clipped final rows visible.
    for (y, row) in pixels.chunks_exact_mut(w as usize).enumerate() {
        for (x, p) in row.iter_mut().enumerate() {
            let (x, y) = (x as u32, y as u32);
            *p = if x == 0 || x == w - 1 || y == 0 || y == h - 1 {
                0x242521
            } else if (36..116).contains(&x) && (36..116).contains(&y) {
                if alternate { 0x243b42 } else { 0xffefbf }
            } else if x < w * 3 / 5 {
                if y < h * 2 / 3 { 0xc65c42 } else { 0xe7be70 }
            } else if y < h / 3 {
                0xe9e1cb
            } else {
                0x3c696c
            };
        }
    }
}
