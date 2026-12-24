use super::*;
use sumi_exchange::notice::{MAX, Message as N};
use sumi_exchange::tray::Message;
use sumi_proto::window::{LEAVE, MOTION};
use sumi_rt::{
    MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, channel_read, channel_write, handle_close, wait_async,
};
#[derive(Clone, Copy, Debug)]
pub struct TrayFrame {
    pub count: usize,
    pub width: u32,
    pub progress: Option<u8>,
    pub hover: bool,
    pub confirm: bool,
    pub token: u64,
}
pub fn tray_host(h: Handle, mut report: impl FnMut(TrayFrame) -> Result<()>) -> Result<()> {
    let mut w = Window::join_component(h, "Tray", TRAY_WIDTH, HEIGHT)?;
    let (generation, window) = w.identity();
    let mut app = sumi_app::Dispatcher::<()>::new(sumi_app::Launch {
        generation,
        window,
        reason: sumi_proto::app::Intent::Direct,
        instance: None,
    });
    while let Some(e) = app.poll() {
        app.default_action(&e);
    }
    // If it is refused for now, the loop asks before the first picture.
    let r = w.role(TRAY, CLOCK + 8, TRAY_WIDTH);
    w.tried(r)?;
    let mut reserved = None;
    let style = session_appearance(generation);
    let mut text = Text::default();
    let mut config = None;
    let mut state = Tray::default();
    let mut dirty = false;
    let mut pending = None;
    let mut armed = false;
    let mut registry = false;
    let mut sender = None;
    let port = port_create().map_err(from_error)?;
    struct Guard(Handle);
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = handle_close(self.0);
        }
    }
    let _guard = Guard(port);
    loop {
        while let Some(e) = w.poll()? {
            match e {
                Event::Configure(c) => {
                    if c.width != TRAY_WIDTH || c.height != HEIGHT || c.scale != 1 {
                        return Err(BAD_MESSAGE);
                    }
                    app.configured(&c);
                    config = Some(c.serial);
                    dirty = true;
                }
                Event::Activity(a) => {
                    app.activity(&a);
                }
                Event::Focus(f) => {
                    if f.focused {
                        return Err(BAD_MESSAGE);
                    }
                    state.reset();
                    dirty = true;
                }
                Event::Input(input) => {
                    for k in input.events {
                        if k.kind == MOTION && k.code == LEAVE {
                            state.reset();
                        } else if let Some((x, y)) = k.position {
                            if state.notice.is_some()
                                || state.confirm.is_none() && k.kind == BUTTON && k.code == 3
                            {
                                if k.kind == BUTTON
                                    && matches!(k.value, 0 | 1)
                                    && let Some(m) = state.notice_button(
                                        k.code,
                                        k.value == 1,
                                        (((TRAY_WIDTH - state.width()) as i32)..TRAY_WIDTH as i32)
                                            .contains(&x)
                                            && (0..HEIGHT as i32).contains(&y),
                                    )
                                {
                                    channel_write(h, &m.encode().map_err(|_| BAD_MESSAGE)?, &[])
                                        .map_err(from_error)?;
                                }
                                continue;
                            }
                            state.motion(x, y);
                            if k.kind == BUTTON
                                && matches!(k.value, 0 | 1)
                                && let Some(m) = state.button(k.code, k.value == 1)
                            {
                                channel_write(h, &m.encode().map_err(|_| BAD_MESSAGE)?, &[])
                                    .map_err(from_error)?;
                            }
                        }
                    }
                    dirty = true;
                }
                Event::FrameDone(d) => {
                    let (id, revision, data) = pending.take().ok_or(BAD_MESSAGE)?;
                    if d.commit != id {
                        return Err(BAD_MESSAGE);
                    }
                    app.opened();
                    state.presented(revision);
                    report(data)?;
                }
                Event::Discarded(_) => {
                    pending = None;
                    dirty = true;
                }
                Event::Redraw => dirty = true,
                Event::Close => app.close(),
                _ => (),
            }
        }
        while let Some(e) = app.poll() {
            if matches!(e, sumi_app::Event::WillClose) {
                w.destroy()?;
                app.destroyed();
                while let Some(e) = app.poll() {
                    app.default_action(&e);
                }
                return Ok(());
            }
            app.default_action(&e);
        }
        if sender.is_some()
            && dirty
            && pending.is_none()
            && let Some(serial) = config
        {
            let width = state.width();
            let r = if reserved == Some(width) {
                Ok(())
            } else {
                w.role(TRAY, CLOCK + 8, TRAY_WIDTH - width)
            };
            let placed = w.tried(r)?;
            if placed && reserved != Some(width) {
                let msg = sumi_exchange::program::Menu::Tray(width)
                    .encode()
                    .map_err(|_| BAD_MESSAGE)?;
                channel_write(h, &msg, &[]).map_err(from_error)?;
                reserved = Some(width);
            }
            if placed
                && w.prepare_single(serial)?
                && let Some(mut f) = w.frame()
            {
                state
                    .paint(f.pixels(), &mut text, &style.theme)
                    .map_err(|_| BAD_MESSAGE)?;
                pending = f.offer()?.map(|id| {
                    (
                        id,
                        state.revision(),
                        TrayFrame {
                            count: state.rows.len(),
                            width,
                            progress: state.notice.as_ref().and_then(|p| p.notice.progress),
                            hover: state.hover.is_some(),
                            confirm: state.confirm.is_some(),
                            token: state.rows.first().map_or(0, |p| p.0),
                        },
                    )
                });
                dirty = false;
                continue;
            }
        }
        if !armed {
            w.arm(port, 1)?;
            armed = true;
        }
        if !registry {
            wait_async(h, SIG_READABLE | SIG_PEER_CLOSED, port, 2).map_err(from_error)?;
            registry = true;
        }
        let Some(packet) = w
            .wait_port(port, sumi_rt::WAIT_FOREVER)
            .map_err(from_error)?
        else {
            continue;
        };
        match packet.key {
            1 => armed = false,
            2 => {
                registry = false;
                let mut b = [0; MAX];
                let mut info = MsgInfo::default();
                channel_read(h, &mut b, &mut [], &mut info).map_err(from_error)?;
                if info.stamp.pid == 0 || sender.is_some_and(|s| s != info.stamp) {
                    return Err(BAD_MESSAGE);
                }
                sender = Some(info.stamp);
                if b[..info.bytes as usize].starts_with(b"SN01") {
                    match N::decode(&b[..info.bytes as usize]).map_err(|_| BAD_MESSAGE)? {
                        N::Display(preview) => state.display(preview),
                        N::Quiet(q) => state.quiet = q,
                        _ => return Err(BAD_MESSAGE),
                    }
                    dirty = true;
                    continue;
                }
                let Message::Snapshot(rows) =
                    Message::decode(&b[..info.bytes as usize]).map_err(|_| BAD_MESSAGE)?
                else {
                    return Err(BAD_MESSAGE);
                };
                state.replace(rows);
                dirty = true;
            }
            _ => return Err(BAD_MESSAGE),
        }
    }
}
