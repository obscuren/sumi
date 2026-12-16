use super::*;
pub struct App {
    name: String,
    window: Option<(String, Scene)>,
}
impl App {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            window: None,
        }
    }
    pub fn window(
        mut self,
        title: impl Into<String>,
        build: impl Fn(&Environment) -> View + 'static,
    ) -> Self {
        self.window = Some((title.into(), Scene::new(build)));
        self
    }
    /// Register an application command before the first view evaluation.
    pub fn command(mut self, spec: Spec) -> std::result::Result<Self, Reject> {
        self.window
            .as_mut()
            .ok_or(Reject::Invalid)?
            .1
            .register(spec)?;
        Ok(self)
    }
    pub fn run(self) -> Result<()> {
        let (title, scene) = self.window.ok_or(Error::NoWindow)?;
        let title = if title.is_empty() { self.name } else { title };
        #[cfg(target_os = "sumi")]
        {
            run(&title, scene)
        }
        #[cfg(not(target_os = "sumi"))]
        {
            let _ = (title, scene);
            Err(Error::Host)
        }
    }
}

impl Scene {
    pub fn key(&mut self, code: u16, modifiers: u16, repeat: bool) {
        use sumi_proto::screen::mods;
        if self.closed {
            return;
        }
        let shift = modifiers & mods::SHIFT != 0;
        if self.popup.is_some() {
            use MenuKey::*;
            let key = match code {
                0x52 => Up,
                0x51 => Down,
                0x50 => Left,
                0x4f => Right,
                0x4a => Home,
                0x4d => End,
                0x28 if !repeat => Enter,
                0x29 if !repeat => Escape,
                4..=29 => Type((b'a' + code as u8 - 4) as char),
                _ => return,
            };
            let _ = self.menu_key(key);
            return;
        }
        if code == 0x65 || code == 0x43 && shift {
            if !repeat {
                self.keyboard_menu();
            }
            return;
        }
        if modifiers & mods::CTRL != 0 {
            if !repeat {
                let _ = self.shortcut(Shortcut {
                    key: code,
                    modifiers,
                });
            }
            return;
        }
        match code {
            0x2b => {
                self.tree.traverse(shift);
            }
            0x28 | 0x2c if !repeat => {
                if let Some(action) = self
                    .focused()
                    .and_then(|id| self.controls.views.get(&id)?.click.as_ref())
                {
                    action()
                }
            }
            0x52 | 0x51 => {
                if let Some(id) = self.focused()
                    && let Some(row) = self.tree.choose(code == 0x52)
                    && let Some(selection) = &self.controls.views[&id].selected
                {
                    selection.set(vec![row])
                }
            }
            _ => {
                let edit = match code {
                    0x2a => Edit::Backspace,
                    0x4c => Edit::Delete,
                    0x50 => Edit::Move(Direction::Left, shift),
                    0x4f => Edit::Move(Direction::Right, shift),
                    0x4a => Edit::Move(Direction::Home, shift),
                    0x4d => Edit::Move(Direction::End, shift),
                    _ => return,
                };
                let _ = self.edit(edit);
            }
        }
    }
}
#[cfg(target_os = "sumi")]
fn run(title: &str, mut scene: Scene) -> Result<()> {
    use sumi::lifecycle::{Dispatcher, Event, Launch};
    use sumi_proto::window::{BUTTON, COMMIT_TEXT, Configure, KEY, MOTION, PREEDIT, VISIBLE};
    use sumi_window::{Event as Wire, Window};
    let mut app = Dispatcher::<()>::new(Launch {
        reason: sumi::Intent::Direct,
        instance: None,
        window: 0,
        generation: 0,
    });
    let mut win: Option<Window> = None;
    let mut config: Option<Configure> = None;
    let mut redraw = false;
    let mut active = false;
    let mut text = false;
    loop {
        while let Some(event) = app.poll() {
            app.default_action(&event);
            match event {
                Event::DidFinishLaunching(_) => {
                    let w = Window::direct(title, 400, 200)?;
                    let (generation, id) = w.identity();
                    if !app.attach_direct(generation, id) {
                        return Err(Error::NoWindow);
                    }
                    win = Some(w);
                }
                Event::WillClose => {
                    scene.close();
                    win.take().ok_or(Error::NoWindow)?.destroy()?;
                    app.destroyed()
                }
                Event::DesktopLost => {
                    scene.close();
                    return Err(Error::NoWindow);
                }
                _ => (),
            }
        }
        if app.ended() {
            return Ok(());
        }
        let w = win.as_mut().ok_or(Error::NoWindow)?;
        if let Some(c) = &config {
            redraw |= scene.update(c.width, c.height, c.scale)?;
            let wants = active
                && scene.popup.is_none()
                && scene
                    .focused()
                    .is_some_and(|id| scene.tree.value(id).is_some());
            if wants != text && w.input_supported() {
                w.set_text_input(wants)?;
                text = wants
            }
            if redraw
                && w.prepare_single(c.serial)?
                && let Some(mut frame) = w.frame()
            {
                let width = c.width * u32::from(c.scale);
                let mut canvas = Canvas::new(
                    frame.pixels(),
                    width,
                    c.height * u32::from(c.scale),
                    width as usize,
                    c.scale,
                    sumi_gfx::Format::Opaque,
                )
                .map_err(|_| Error::NoWindow)?;
                scene.paint(&mut canvas, active)?;
                frame.commit()?;
                redraw = false;
            }
        }
        match w.wait() {
            Ok(Wire::Configure(c)) => {
                app.configured(&c);
                config = Some(c);
                redraw = true
            }
            Ok(Wire::FrameDone(_)) => app.opened(),
            Ok(Wire::Redraw | Wire::Discarded(_)) => redraw = true,
            Ok(Wire::Focus(f)) => {
                active = f.focused;
                app.focus(active);
                if !active || f.reset {
                    scene.cancel()
                }
                redraw = true
            }
            Ok(Wire::Activity(a)) => {
                app.activity(&a);
                if a.main_visibility != VISIBLE {
                    scene.cancel()
                }
            }
            Ok(Wire::Input(batch)) => {
                for e in batch.events {
                    match (e.kind, e.position) {
                        (KEY, _) if e.value > 0 => scene.key(e.code, e.mods, e.value != 1),
                        (BUTTON, Some((x, y))) if matches!(e.code, 1 | 2) => {
                            scene.pointer(x, y, e.code == 2, e.value != 0)?
                        }
                        (MOTION, Some((x, y))) => scene.motion(x, y),
                        _ => (),
                    }
                }
            }
            Ok(Wire::Text(t)) if scene.popup.is_none() => {
                for e in t.edits {
                    let _ = scene.edit(match e.kind {
                        COMMIT_TEXT => Edit::Insert(&e.text),
                        PREEDIT => Edit::Preedit(&e.text),
                        _ => Edit::Preedit(""),
                    });
                }
            }
            Ok(Wire::Close) => app.close(),
            Err(_) => app.lost(),
            _ => (),
        }
    }
}
