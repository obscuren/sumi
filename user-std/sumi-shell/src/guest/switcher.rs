use super::*;
use sumi_proto::{screen::mods, window::desktop::chooser::*};

#[derive(Debug, Clone, Copy)]
pub enum SwitchEvent {
    Ready,
    Preview(u64),
    Activated(u64),
}

/// Keep the observation subscription across invocations. No key events
/// or process handles are needed to follow recent activation order.
pub fn switcher(startup: Handle, mut report: impl FnMut(SwitchEvent) -> Result<()>) -> Result<()> {
    let mut w =
        Window::join_component(startup, "Switch window", Switcher::WIDTH, Switcher::HEIGHT)?;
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
    let mut model = Switcher::default();
    let mut bar = Bar::new(generation);
    let mut text = Text::default();
    let theme = session_appearance(generation);
    let mut config = None;
    let mut extent = None;
    let mut showing = false;
    let mut watching = false;
    let mut dirty = false;
    let mut pending = None;
    let mut accepted = None;
    let mut subscribe = true;
    let mut listed = false;
    loop {
        if subscribe {
            let r = w.observe(SUBSCRIBE, GEOMETRY | TITLES, 0, 0);
            subscribe = !w.tried(r)?;
        }
        if listed && !watching {
            let r = w.hotkey(TAB, mods::SUPER, BEGIN);
            watching = w.tried(r)?;
            if watching {
                report(SwitchEvent::Ready)?;
            }
        }
        let e = w.wait()?;
        let mut next = Some(e);
        while let Some(e) = next.take() {
            match e {
                Event::Configure(c) => {
                    if c.width != Switcher::WIDTH || c.height != Switcher::HEIGHT || c.scale != 1 {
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
                    model.cancel();
                    showing = false;
                    accepted = None;
                }
                Event::Workspace(v) => {
                    if accepted == Some(v.active) {
                        report(SwitchEvent::Activated(v.active))?;
                        accepted = None;
                    }
                    bar.workspace(v)?;
                    model.observe(&bar);
                    dirty = true;
                    listed = true;
                }
                Event::Windows(v) => {
                    let resync = v.reason == RESYNC;
                    bar.windows(v)?;
                    model.observe(&bar);
                    dirty = true;
                    subscribe |= resync;
                }
                Event::Shortcut(q) => match q.action {
                    BEGIN => {
                        model.begin(&bar);
                        dirty = true;
                        showing = true;
                        accepted = None;
                    }
                    ADVANCE if showing => {
                        model.advance();
                        dirty = true;
                    }
                    ACCEPT if showing => {
                        showing = false;
                        if let Some(Action::Manage(q)) = model.accept(&bar) {
                            match w.manage(&q) {
                                Ok(()) if q.target != bar.workspace.active => {
                                    accepted = Some(q.target)
                                }
                                Ok(()) | Err(sumi_proto::BUSY | sumi_proto::UNAVAILABLE) => (),
                                Err(s) => return Err(s),
                            }
                        }
                    }
                    CANCEL => {
                        showing = false;
                        model.cancel();
                    }
                    ADVANCE | ACCEPT => (),
                    _ => return Err(BAD_MESSAGE),
                },
                Event::FrameDone(d) => {
                    let (id, selected) = pending.take().ok_or(BAD_MESSAGE)?;
                    if d.commit != id {
                        return Err(BAD_MESSAGE);
                    }
                    app.opened();
                    if showing && let Some(id) = selected {
                        report(SwitchEvent::Preview(id))?;
                    }
                }
                Event::Discarded(_) => {
                    pending = None;
                    dirty = true;
                }
                Event::Redraw => dirty = true,
                Event::Close => app.close(),
                _ => (),
            }
            next = w.poll()?;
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
        if !showing {
            w.unregister_idle()?;
            extent = None;
        } else if dirty && pending.is_none() && config.is_some() && extent != Some(model.height()) {
            let r = w.role(OVERLAY, FIT_HEIGHT, model.height());
            if w.tried(r)? {
                extent = Some(model.height());
            }
        }
        if showing
            && dirty
            && pending.is_none()
            && extent == Some(model.height())
            && let Some(serial) = config
            && w.prepare_single(serial)?
            && let Some(mut f) = w.frame()
        {
            model
                .paint(&bar, f.pixels(), &mut text, &theme.theme)
                .map_err(|_| BAD_MESSAGE)?;
            pending = f.offer()?.map(|id| (id, model.selected()));
            dirty = false;
        }
    }
}
