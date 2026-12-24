//! What a turn of the loop asks of a window: the text mode, the title and a picture. Any of them can
//! be refused for a while, for lack of memory most often. That never ends the window: the loop waits
//! no longer than `Window::wake_at`, and the turn after that asks again.
use super::*;
use sumi_proto::{Status, window::Configure};

/// The calls of `sumi_window::Window` that a turn needs. The tests have a window that refuses.
pub(super) trait Screen {
    fn input_supported(&self) -> bool;
    fn set_text_input(&mut self, on: bool) -> std::result::Result<(), Status>;
    fn set_title(&mut self, title: &str) -> std::result::Result<(), Status>;
    /// Whether a request went through. An error if it never will.
    fn tried(&mut self, result: std::result::Result<(), Status>) -> Result<bool>;
    fn prepare_single(&mut self, serial: u64) -> Result<bool>;
    /// Paints a picture and hands it over. Whether the window took it.
    fn show(&mut self, paint: impl FnOnce(&mut [u32]) -> Result<()>) -> Result<bool>;
}

#[cfg(target_os = "sumi")]
impl Screen for sumi_window::Window {
    fn input_supported(&self) -> bool {
        self.input_supported()
    }
    fn set_text_input(&mut self, on: bool) -> std::result::Result<(), Status> {
        self.set_text_input(on)
    }
    fn set_title(&mut self, title: &str) -> std::result::Result<(), Status> {
        self.set_title(title)
    }
    fn tried(&mut self, result: std::result::Result<(), Status>) -> Result<bool> {
        Ok(self.tried(result)?)
    }
    fn prepare_single(&mut self, serial: u64) -> Result<bool> {
        Ok(self.prepare_single(serial)?)
    }
    fn show(&mut self, paint: impl FnOnce(&mut [u32]) -> Result<()>) -> Result<bool> {
        let Some(mut frame) = self.frame() else {
            return Ok(false);
        };
        paint(frame.pixels())?;
        Ok(frame.offer()?.is_some())
    }
}

pub(super) fn draw(
    w: &mut impl Screen,
    scene: &mut Scene,
    c: &Configure,
    active: bool,
    redraw: &mut bool,
    text: &mut TextMode,
) -> Result<()> {
    *redraw |= scene.update(c.width, c.height, c.scale)?;
    // windowd accepts text mode changes only on the active surface.
    if active && w.input_supported() {
        let wanted = TextMode::wanted(scene);
        while let Some(next) = text.next(wanted) {
            let r = w.set_text_input(next != TextMode::Off);
            if !w.tried(r)? {
                break;
            }
            *text = next;
        }
    }
    if *redraw && w.prepare_single(c.serial)? {
        if scene.title_changed
            && let Some(title) = scene.window_title()
        {
            // The previous picture has retired, so this title is for the next one. If the title is
            // refused, that one goes with the old title, and the new one follows with another.
            let r = w.set_title(title);
            scene.title_changed = !w.tried(r)?;
        }
        let width = c.width * u32::from(c.scale);
        let shown = w.show(|pixels| {
            let mut canvas = Canvas::new(
                pixels,
                width,
                c.height * u32::from(c.scale),
                width as usize,
                c.scale,
                sumi_gfx::Format::Opaque,
            )
            .map_err(|_| Error::NoWindow)?;
            scene.paint(&mut canvas, active)
        })?;
        // One that was refused is still due, and nobody saw it.
        if shown {
            scene.tree.picture_sent();
            *redraw = false
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_proto::{BAD_MESSAGE, BUSY, NO_SPACE, UNAVAILABLE, window::NORMAL};

    const NO_MEMORY: Status = -6;
    const PEER_CLOSED: Status = -8;
    const SIZE: Configure = Configure {
        serial: 1,
        width: 300,
        height: 200,
        scale: 1,
        state: NORMAL,
    };

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Ask {
        Text,
        Title,
        Buffer,
        Picture,
    }
    const ALL: [Ask; 4] = [Ask::Text, Ask::Title, Ask::Buffer, Ask::Picture];

    /// Refuses with `status` what is in `refused`, as windowd and the kernel do.
    #[derive(Default)]
    struct Desktop {
        refused: Vec<Ask>,
        status: Status,
        asked: Vec<Ask>,
        title: String,
        typing: bool,
    }
    impl Desktop {
        fn ask(&mut self, what: Ask) -> std::result::Result<(), Status> {
            self.asked.push(what);
            if self.refused.contains(&what) {
                return Err(self.status);
            }
            Ok(())
        }
    }
    impl Screen for Desktop {
        fn input_supported(&self) -> bool {
            true
        }
        fn set_text_input(&mut self, on: bool) -> std::result::Result<(), Status> {
            self.ask(Ask::Text)?;
            self.typing = on;
            Ok(())
        }
        fn set_title(&mut self, title: &str) -> std::result::Result<(), Status> {
            self.ask(Ask::Title)?;
            self.title = title.into();
            Ok(())
        }
        fn tried(&mut self, result: std::result::Result<(), Status>) -> Result<bool> {
            match result {
                Ok(()) => Ok(true),
                Err(BUSY | NO_SPACE | UNAVAILABLE | NO_MEMORY) => Ok(false),
                Err(e) => Err(e.into()),
            }
        }
        fn prepare_single(&mut self, _: u64) -> Result<bool> {
            let r = self.ask(Ask::Buffer);
            self.tried(r)
        }
        fn show(&mut self, paint: impl FnOnce(&mut [u32]) -> Result<()>) -> Result<bool> {
            paint(&mut vec![0; 300 * 200])?;
            let r = self.ask(Ask::Picture);
            self.tried(r)
        }
    }

    fn app() -> Scene {
        let text = State::new(String::new());
        Scene::new(move |_| {
            let field = TextEditor::new(text.binding()).autofocus(true);
            Column::new((field,)).window_title("Notes")
        })
    }

    #[test]
    fn what_is_refused_for_a_while_neither_ends_the_app_nor_holds_up_the_rest() {
        for status in [BUSY, NO_SPACE, NO_MEMORY, UNAVAILABLE] {
            for some in 0..16 {
                let refused: Vec<Ask> = (0..4)
                    .filter(|i| some >> i & 1 == 1)
                    .map(|i| ALL[i])
                    .collect();
                let what = format!("{status} {refused:?}");
                let has = |ask| !refused.contains(&ask);
                let (mut scene, mut redraw, mut text) = (app(), false, TextMode::Off);
                let mut w = Desktop {
                    refused: refused.clone(),
                    status,
                    ..Default::default()
                };
                let mut turn = |w: &mut Desktop, redraw: &mut bool| {
                    w.asked.clear();
                    draw(w, &mut scene, &SIZE, true, redraw, &mut text).expect(&what);
                    // Asking again at once would only keep the desktop busy.
                    assert!(
                        ALL.iter()
                            .all(|a| w.asked.iter().filter(|b| *b == a).count() < 2)
                    );
                };
                turn(&mut w, &mut redraw);
                let picture = has(Ask::Buffer) && has(Ask::Picture);
                assert_eq!(redraw, !picture, "{what}");
                assert_eq!(w.typing, has(Ask::Text), "{what}");
                assert_eq!(
                    w.title == "Notes",
                    has(Ask::Title) && has(Ask::Buffer),
                    "{what}"
                );
                // There is memory again, and the window says so with a `Redraw`.
                w.refused.clear();
                redraw = true;
                turn(&mut w, &mut redraw);
                assert!(!redraw && w.typing && w.title == "Notes", "{what}");
                // What went through once is not asked again.
                redraw = true;
                turn(&mut w, &mut redraw);
                assert_eq!(w.asked, [Ask::Buffer, Ask::Picture], "{what}");
                turn(&mut w, &mut redraw);
                assert_eq!(w.asked, [], "{what}");
            }
        }
    }

    #[test]
    fn an_error_that_does_not_pass_still_ends_the_app() {
        for status in [BAD_MESSAGE, PEER_CLOSED] {
            for ask in ALL {
                let mut w = Desktop {
                    refused: vec![ask],
                    status,
                    ..Default::default()
                };
                let end = draw(
                    &mut w,
                    &mut app(),
                    &SIZE,
                    true,
                    &mut false,
                    &mut TextMode::Off,
                );
                assert!(
                    matches!(end, Err(Error::Platform(e)) if e == status),
                    "{ask:?}"
                );
            }
        }
    }

    #[test]
    fn a_refused_picture_is_not_what_the_person_saw() {
        let rows = State::new((1..=9).collect::<Vec<u64>>());
        let files = rows.clone();
        let mut scene = Scene::new(move |_| {
            let files = files
                .get()
                .iter()
                .map(|i| (*i, format!("File {i}")))
                .collect();
            FileTree::new(files, State::new(vec![]).binding()).key(7)
        });
        let (mut w, mut redraw, mut text) = (Desktop::default(), false, TextMode::Off);
        let mut turn = |scene: &mut Scene, w: &mut Desktop| {
            draw(w, scene, &SIZE, true, &mut redraw, &mut text).unwrap();
            // Only a picture that is on its way can come on screen.
            scene.tree.picture_ended(true);
            let list = scene.id(7).unwrap();
            scene
                .tree
                .row_at(list, 9, scene.tree.bounds(list).unwrap().y + 4)
        };
        assert_eq!(turn(&mut scene, &mut w), Some(1));
        rows.set((1..=9).rev().collect());
        w.status = NO_MEMORY;
        w.refused = vec![Ask::Picture];
        assert_eq!(turn(&mut scene, &mut w), Some(1));
        w.refused.clear();
        assert_eq!(turn(&mut scene, &mut w), Some(9));
    }
}
