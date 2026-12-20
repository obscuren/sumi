#![cfg_attr(target_os = "sumi", feature(sumi_ext))]
//! Test-image client. Requires exactly the same window and input rights as the probe.
#[cfg(any(test, target_os = "sumi"))]
#[path = "gallery/editor.rs"]
mod editor;
#[cfg(any(test, target_os = "sumi"))]
#[path = "gallery/locale.rs"]
mod locale;
#[cfg(any(test, target_os = "sumi"))]
#[path = "gallery/paint.rs"]
mod paint;
#[cfg(any(test, target_os = "sumi"))]
#[path = "gallery/widgets.rs"]
mod widgets;
#[cfg(not(target_os = "sumi"))]
fn main() {}
#[cfg(target_os = "sumi")]
fn main() -> std::process::ExitCode {
    let result = if std::os::sumi::startup::names().iter().any(|s| s == "tray") {
        let mut boot = sumi_rt::bootstrap();
        let (Some(h), Some(out)) = (boot.take("tray"), boot.take("report")) else {
            return std::process::ExitCode::FAILURE;
        };
        sumi_shell::guest::tray_host(h, |e| {
            let mut b = [0; 13];
            b[12] = e.width as u8;
            b[11] = e.progress.unwrap_or(255);
            b[0] = e.count as u8;
            b[1] = e.hover as u8;
            b[2] = e.confirm as u8;
            b[3..11].copy_from_slice(&e.token.to_le_bytes());
            sumi_rt::channel_write(out, &b, &[]).map_err(sumi_proto::from_error)
        })
    } else if std::os::sumi::startup::names()
        .iter()
        .any(|s| s == "launcher")
    {
        use sumi_shell::guest::LaunchEvent;
        let mut boot = sumi_rt::bootstrap();
        let (Some(h), Some(out)) = (boot.take("launcher"), boot.take("report")) else {
            return std::process::ExitCode::FAILURE;
        };
        sumi_shell::guest::launcher(h, |e| {
            let mut b = [0; 64];
            let n = match e {
                LaunchEvent::Ready => {
                    b[0] = 1;
                    1
                }
                LaunchEvent::Shown => {
                    b[0] = 2;
                    1
                }
                LaunchEvent::Filtered => {
                    b[0] = 3;
                    1
                }
                LaunchEvent::Result(a) => a.encode(&mut b)?,
            };
            sumi_rt::channel_write(out, &b[..n], &[]).map_err(sumi_proto::from_error)
        })
    } else if std::os::sumi::startup::names()
        .iter()
        .any(|s| s == "switcher")
    {
        use sumi_shell::guest::SwitchEvent;
        let Some(h) = sumi_rt::bootstrap().take("switcher") else {
            return std::process::ExitCode::FAILURE;
        };
        sumi_shell::guest::switcher(h, |e| {
            let (tag, id) = match e {
                SwitchEvent::Ready => (1, 0),
                SwitchEvent::Preview(id) => (2, id),
                SwitchEvent::Activated(id) => (3, id),
            };
            let mut buf = [tag; 9];
            buf[1..].copy_from_slice(&id.to_le_bytes());
            sumi_rt::channel_write(h, &buf, &[]).map_err(sumi_proto::from_error)
        })
    } else if std::os::sumi::startup::names().iter().any(|s| s == "bar") {
        let Some(h) = sumi_rt::bootstrap().take("bar") else {
            return std::process::ExitCode::FAILURE;
        };
        sumi_shell::guest::bar(h, |p| {
            sumi_rt::channel_write(
                h,
                &[p.desktop, p.windows, p.active as u8, p.minimized as u8],
                &[],
            )
            .map_err(sumi_proto::from_error)
        })
    } else if std::os::sumi::startup::names()
        .iter()
        .any(|s| s == "exchange")
    {
        editor::guest::run()
    } else {
        run()
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(s) => std::process::ExitCode::from((s as u8).max(1)),
    }
}
#[cfg(target_os = "sumi")]
fn run() -> Result<(), sumi_proto::Status> {
    use sumi_app::{Change, Dispatcher, Launch};
    use sumi_gfx::{appearance::Appearance, text::Text};
    use sumi_proto::{BAD_MESSAGE, from_error, window::KEY};
    use sumi_rt::{
        MsgInfo, SIG_PEER_CLOSED, SIG_READABLE, bootstrap, channel_read, channel_write,
        deadline_after, wait_one,
    };
    use sumi_window::{Event, Window};
    let mut b = bootstrap();
    let mut names = std::os::sumi::startup::names();
    names.sort();
    let h = b.take("report").ok_or(BAD_MESSAGE)?;
    let basic = b.take("window").ok_or(BAD_MESSAGE)?;
    let mut gate = [0];
    wait_one(
        h,
        SIG_READABLE | SIG_PEER_CLOSED,
        deadline_after(5_000_000_000),
    )
    .map_err(from_error)?;
    channel_read(h, &mut gate, &mut [], &mut MsgInfo::default()).map_err(from_error)?;
    if gate != [12]
        || names != ["ctl", "ns", "report", "window"]
        || std::os::sumi::startup::terminal_marks() != 0
    {
        return Err(BAD_MESSAGE);
    }
    let report = |s: &str| channel_write(h, s.as_bytes(), &[]).map_err(from_error);
    report("gallery inventory verified")?;
    let mut win = Window::connect(basic, "Sumi  /  Drawing gallery", 736, 488)?;
    let (generation, window) = win.identity();
    let target = Launch {
        generation,
        window,
        reason: sumi_proto::app::Intent::Direct,
        instance: None,
    };
    let mut app = Dispatcher::<()>::new(target);
    while app.poll().is_some() {}
    let mut style = Appearance::new(generation);
    let mut text = Text::default();
    let mut controls = widgets::Controls::new();
    let mut pages: Option<locale::Pages> = None;
    let mut scale = 1;
    let mut revision = 1;
    let mut config = None;
    let mut dirty = false;
    let mut presented = None;
    let mut focus = None;
    report("gallery ready")?;
    loop {
        match win.wait()? {
            Event::Configure(c) => {
                app.configured(&c);
                config = Some(c);
                dirty = true;
            }
            Event::Focus(f) => focus = f.focused.then_some(f.epoch),
            Event::Input(input) if focus == Some(input.epoch) => {
                for k in input.events {
                    if k.kind != KEY || k.value != 1 || k.mods != 0 {
                        continue;
                    }
                    if let Some(page) = &mut pages {
                        if !page.key(k.code).map_err(|_| BAD_MESSAGE)? {
                            continue;
                        }
                        revision += 1;
                        dirty = true;
                        if k.code == 0x09 {
                            report("translated controls activated and secret snapshot unchanged")?;
                        }
                        continue;
                    }
                    if k.code == 0x0e {
                        pages = Some(locale::Pages::new(generation, window));
                        dirty = true;
                        revision += 1;
                        continue;
                    }
                    if controls.key(k.code) {
                        revision += 1;
                        dirty = true;
                        continue;
                    }
                    match k.code {
                        0x1e | 0x1f => {
                            scale = if k.code == 0x1e { 1 } else { 2 };
                            revision += 1;
                            app.changed(target, Change::Displays(revision))
                                .map_err(|_| BAD_MESSAGE)?;
                        }
                        0x06 => {
                            revision += 1;
                            let alt = if style.snapshot().locale.tag() == "en-US" {
                                "locale=nl-NL\nseal=773322\nfont=14"
                            } else {
                                ""
                            };
                            style
                                .update(generation, revision, alt)
                                .map_err(|_| BAD_MESSAGE)?;
                            app.changed(target, Change::Theme(revision))
                                .map_err(|_| BAD_MESSAGE)?;
                            app.changed(target, Change::Locale(revision))
                                .map_err(|_| BAD_MESSAGE)?;
                        }
                        _ => (),
                    }
                }
            }
            Event::Redraw | Event::Discarded(_) => dirty = true,
            Event::FrameDone(d) => {
                app.opened();
                if let Some((commit, s, r)) = presented
                    && d.commit == commit
                {
                    report(&format!("gallery presented scale={s} revision={r}"))?;
                    presented = None;
                }
            }
            Event::Close => {
                app.close();
            }
            _ => (),
        }
        while let Some(e) = app.poll() {
            match e {
                sumi_app::Event::Changed(_) => dirty = true,
                sumi_app::Event::WillClose => {
                    win.unregister_idle()?;
                    win.destroy()?;
                    app.destroyed();
                    while let Some(e) = app.poll() {
                        app.default_action(&e);
                    }
                    if !app.ended() {
                        return Err(BAD_MESSAGE);
                    }
                    report("close allowed last-window quit")?;
                    return Ok(());
                }
                _ => app.default_action(&e),
            }
        }
        if dirty
            && let Some(c) = config.as_ref()
            && win.prepare(c.serial)?
            && let Some(mut f) = win.frame()
        {
            let w = c.width * u32::from(c.scale);
            let h = c.height * u32::from(c.scale);
            if let Some(page) = &mut pages {
                page.render(f.pixels(), w, h, scale, &mut text)
                    .map_err(|_| BAD_MESSAGE)?;
            } else if controls.visible {
                controls
                    .render(f.pixels(), w, h, scale, &style.snapshot(), &mut text)
                    .map_err(|_| BAD_MESSAGE)?;
            } else {
                paint::draw(f.pixels(), w, h, scale, &style.snapshot(), &mut text)
                    .map_err(|_| BAD_MESSAGE)?;
            }
            let id = f.commit()?;
            presented = Some((id, scale, revision));
            dirty = false;
        }
    }
}
