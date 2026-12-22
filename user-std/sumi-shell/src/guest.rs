//! A passive surface with its own dispatcher. Input and redraws share
//! one port. A permission change, display loss or peer death ends the job.
use super::*;
mod launcher;
mod popup;
mod tray;
pub use launcher::{LaunchEvent, launcher};
pub use tray::{TrayFrame, tray_host};
mod switcher;
use popup::Popup;
pub use switcher::{SwitchEvent, switcher};
fn manage(w: &mut Window, q: &Manage) -> Result<()> {
    match w.manage(q) {
        Ok(()) | Err(sumi_proto::UNAVAILABLE | sumi_proto::BUSY) => Ok(()),
        Err(s) => Err(s),
    }
}
use sumi_gfx::{appearance::Appearance, text::Text};
use sumi_proto::{
    from_error,
    window::{BUTTON, Configure},
};
use sumi_rt::{Error, Handle, clock_get, deadline_after, port_create, port_wait};
use sumi_window::{Event, Window};
type Result<T> = std::result::Result<T, Status>;
const SECOND: u64 = 1_000_000_000;

fn session_appearance(generation: u64) -> std::rc::Rc<sumi_gfx::appearance::Snapshot> {
    Appearance::load(
        generation,
        std::env::var("SUMI_APPEARANCE")
            .ok()
            .as_deref()
            .map(str::as_bytes),
    )
    .snapshot()
}
/// What the panel's clock is written with. The time itself is the kernel's, asked for at each
/// turn of the loop: it needs nothing in the panel's empty view, and a clock that is set while
/// the panel runs shows at its next turn, at the latest when the minute it waits for ends.
struct Clock {
    zone: sumi_tz::Rule,
    user: String,
}
impl Clock {
    fn new() -> Result<Self> {
        let read = |key| std::env::var(key).map_err(|_| BAD_MESSAGE);
        let zone = sumi_tz::Rule::parse(&read("TZ")?).map_err(|_| BAD_MESSAGE)?;
        let user = read("USER")?;
        if user.len() > 64 || user.chars().any(char::is_control) {
            return Err(BAD_MESSAGE);
        }
        Ok(Self { zone, user })
    }
    /// Unix seconds now (since boot when the system has no date).
    fn now(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Presented {
    pub desktop: u8,
    pub windows: u8,
    pub active: bool,
    pub minimized: bool,
}
pub fn bar(startup: Handle, mut report: impl FnMut(Presented) -> Result<()>) -> Result<()> {
    let time = Clock::new()?;
    // The panel has no filesystem namespace. Its trusted parent sends the
    // storage line's items (alerts, and owner notices with the file's
    // name) and accepts only the matching acknowledgement (6I-11c).
    let mut storage = crate::storage::Line::default();
    let mut w = Window::join_component(startup, "Sumi", 160, HEIGHT)?;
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
    let mut bar = Bar::new(generation);
    bar.shortcut = std::env::var("SUMI_SHORTCUT").ok();
    bar.launcher_relay = std::env::var("SUMI_PIN_RELAY").as_deref() == Ok("1");
    bar.terminal = std::env::var("SUMI_TERMINAL").as_deref() == Ok("1");
    let mut launch_serial = 0u64;
    let mut text = Text::default();
    let style = session_appearance(generation);
    let mut config: Option<Configure> = None;
    let mut layout = None;
    let mut pending = None;
    let mut dirty = true;
    let mut armed = false;
    let mut minute = None;
    let mut countdown = None;
    const NOTICE_KEY: u64 = u64::MAX;
    let watch = |port| {
        sumi_rt::wait_async(
            startup,
            sumi_rt::SIG_READABLE | sumi_rt::SIG_PEER_CLOSED,
            port,
            NOTICE_KEY,
        )
        .map_err(from_error)
    };

    let mut popup: Option<Popup> = None;
    let mut key = 1u64;
    let mut have_workspace = false;
    let port = port_create().map_err(from_error)?;
    w.observe(SUBSCRIBE, GEOMETRY | TITLES, 0, 0)?;
    // Tray width updates also reach panels without session actions.
    watch(port)?;
    loop {
        while let Some(e) = w.poll()? {
            match e {
                Event::Configure(c) => {
                    if c.height != HEIGHT || c.scale != 1 {
                        return Err(BAD_MESSAGE);
                    }
                    app.configured(&c);
                    config = Some(c);
                    dirty = true;
                }
                Event::Activity(a) => {
                    app.activity(&a);
                }
                Event::Focus(f) => {
                    if f.focused {
                        return Err(BAD_MESSAGE);
                    }
                    bar.reset();
                    dirty = true;
                }
                Event::Workspace(v) => {
                    bar.workspace(v)?;
                    have_workspace = true;
                    dirty = true;
                }
                Event::Windows(v) => {
                    let resync = v.reason == RESYNC;
                    bar.windows(v)?;
                    if resync {
                        have_workspace = false;
                        w.observe(SUBSCRIBE, GEOMETRY | TITLES, 0, 0)?;
                    }
                    dirty = true;
                }
                Event::Input(_) if popup.is_some() => bar.reset(),
                Event::Input(input) => {
                    let Some(displayed): Option<&Layout> = layout.as_ref() else {
                        continue;
                    };
                    for e in input.events {
                        if e.kind != BUTTON {
                            continue;
                        }
                        let hit = e.position.and_then(|(x, y)| displayed.hit(x, y));
                        if e.value == 1 {
                            bar.press(hit, e.code);
                        }
                        if e.value == 0 {
                            match bar.release(hit, e.code) {
                                Some(Action::Manage(q)) => manage(&mut w, &q)?,
                                Some(Action::Menu(t)) if popup.is_none() => {
                                    let Some(mut m) = Menu::open(&bar, t) else {
                                        continue;
                                    };
                                    let Some(p) = displayed.parts.iter().find(|p| p.target == t)
                                    else {
                                        continue;
                                    };
                                    key = key.checked_add(1).ok_or(BAD_MESSAGE)?;
                                    m.paginate(style.theme.ui_size).map_err(|_| BAD_MESSAGE)?;
                                    match Popup::open(&mut w, m, p.rect.x as u32, key) {
                                        Ok(win) => popup = Some(win),
                                        Err(
                                            sumi_proto::UNAVAILABLE
                                            | sumi_proto::BUSY
                                            | sumi_proto::NO_SPACE,
                                        ) => (),
                                        Err(e) => return Err(e),
                                    }
                                }
                                _ => (),
                            }
                        }
                        dirty = true;
                    }
                }
                Event::FrameDone(d) => {
                    let (id, drawn, data) = pending.take().ok_or(BAD_MESSAGE)?;
                    if d.commit != id {
                        return Err(BAD_MESSAGE);
                    }
                    bar.displayed(&drawn);
                    layout = Some(drawn);
                    app.opened();
                    report(data)?;
                    if let Some(ack) = storage.presented(clock_get()) {
                        let _ = sumi_rt::channel_write(startup, &ack, &[]);
                    }
                }
                Event::Discarded(_) => {
                    storage.discarded();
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
            app.default_action(&e)
        }
        if let Some(p) = &mut popup {
            let action = match p.pump(&bar, &mut text, &style.theme, port) {
                Ok(result) => result,
                Err(s) if s == from_error(Error::PeerClosed) || s == sumi_proto::UNAVAILABLE => {
                    Some(Action::Redraw)
                }
                Err(s) => return Err(s),
            };
            if let Some(action) = action {
                popup.take().unwrap().dismiss();
                match action {
                    Action::Manage(q) => manage(&mut w, &q)?,
                    Action::Launch => {
                        use sumi_proto::{
                            screen::mods,
                            window::desktop::chooser::{SHOW_LAUNCHER, SPACE},
                        };
                        match w.hotkey(SPACE, mods::SUPER, SHOW_LAUNCHER) {
                            Ok(()) | Err(sumi_proto::BUSY | sumi_proto::UNAVAILABLE) => (),
                            Err(e) => return Err(e),
                        }
                    }
                    Action::Favourite(rev, index, remove) if bar.terminal => {
                        let msg = sumi_exchange::program::Menu::Choose(rev, index, remove)
                            .encode()
                            .map_err(|_| BAD_MESSAGE)?;
                        sumi_rt::channel_write(startup, &msg, &[]).map_err(from_error)?;
                    }
                    Action::Terminal | Action::Shortcut | Action::Session(_) if bar.terminal => {
                        use sumi_exchange::program::Message;
                        launch_serial = launch_serial.checked_add(1).ok_or(BAD_MESSAGE)?;
                        let request = if let Action::Session(kind) = action {
                            Message::Session(launch_serial, kind)
                        } else if action == Action::Shortcut {
                            Message::Shortcut(launch_serial)
                        } else {
                            Message::Terminal(launch_serial, None)
                        };
                        let msg = request.encode().map_err(|_| BAD_MESSAGE)?;
                        sumi_rt::channel_write(startup, &msg, &[]).map_err(from_error)?;
                    }
                    _ => (),
                }
                dirty = true;
                continue;
            }
        }
        if storage.tick(clock_get()) {
            dirty = true;
        }
        let now = time.now();
        let tick = if countdown.is_some() {
            now
        } else {
            now.div_euclid(60)
        };
        if minute != Some(tick) {
            minute = Some(tick);
            dirty = true;
        }
        if dirty
            && have_workspace
            && pending.is_none()
            && let Some(c) = config.as_ref()
            && w.prepare_single(c.serial)?
            && let Some(mut f) = w.frame()
        {
            let drawn = bar.layout(c.width);
            bar.paint(
                &drawn,
                f.pixels(),
                &mut text,
                &style.theme,
                &match countdown {
                    Some((restart, deadline)) => {
                        power_clock(restart, deadline, clock_get(), now, &time.zone)
                    }
                    None if let Some(text) = storage.draw() => text.to_string(),
                    None => clock(&time.user, now, &time.zone),
                },
            )
            .map_err(|_| BAD_MESSAGE)?;
            let data = Presented {
                desktop: bar.workspace.desktop,
                windows: bar.current().count() as u8,
                active: bar.workspace.active != 0,
                minimized: bar.current().any(|i| i.state == MINIMIZED),
            };
            match f.commit() {
                Ok(id) => pending = Some((id, drawn, data)),
                Err(sumi_proto::UNAVAILABLE) if w.connected() => (),
                Err(s) => return Err(s),
            }
            dirty = false;
            continue;
        }
        if !armed {
            w.arm(port, 1)?;
            armed = true;
        }
        let deadline = deadline_after(if countdown.is_some() || storage.timed() {
            SECOND
        } else {
            (60 - now.rem_euclid(60)) as u64 * SECOND
        });
        match port_wait(port, deadline) {
            Ok(p) if p.key == NOTICE_KEY => {
                let mut bytes = vec![0; sumi_exchange::program::MAX];
                let mut info = sumi_rt::MsgInfo::default();
                sumi_rt::channel_read(startup, &mut bytes, &mut [], &mut info)
                    .map_err(from_error)?;
                let b = bytes.get(..info.bytes as usize).ok_or(BAD_MESSAGE)?;
                if b.starts_with(b"SM01") {
                    use sumi_exchange::program::Menu as Signal;
                    match Signal::decode(b).map_err(|_| BAD_MESSAGE)? {
                        Signal::Pins(rev, names) => bar.pins = (rev, names),
                        Signal::Tray(width) => bar.tray_width = width,
                        _ => return Err(BAD_MESSAGE),
                    }
                    dirty = true;
                    watch(port)?;
                    continue;
                }
                match crate::storage::from_session(b)? {
                    crate::storage::FromSession::Power {
                        kind,
                        action,
                        deadline_ns,
                    } => {
                        countdown = (kind == sumi_proto::screen::NOTICE_SCHEDULED)
                            .then_some((action == sumi_proto::power::ACTION_REBOOT, deadline_ns));
                    }
                    crate::storage::FromSession::Storage(item) => storage.offer(item),
                }
                dirty = true;
                watch(port)?;
            }
            Ok(p) if p.key == 1 => armed = false,
            Ok(p) if (2..=key).contains(&p.key) => {
                if let Some(active) = &mut popup
                    && active.key == p.key
                {
                    active.armed = false;
                }
            }
            Err(Error::TimedOut) => (),
            Err(e) => return Err(from_error(e)),
            _ => return Err(BAD_MESSAGE),
        }
    }
}
