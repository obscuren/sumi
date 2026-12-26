//! What a turn of the loop asks of a window: the text mode, the title and a picture. Any of them can
//! be refused for a while, for lack of memory most often. That never ends the window: the loop waits
//! no longer than `Window::wake_at`, and the turn after that asks again.
use super::*;
use sumi_proto::window::Configure;

/// The calls of `sumi_window::Window` that a turn needs. Each says whether it went through, and an
/// error means that it never will. The tests have a window that refuses.
pub(super) trait Screen {
    fn input_supported(&self) -> bool;
    fn set_text_input(&mut self) -> Result<bool>;
    fn set_title(&mut self, title: &str) -> Result<bool>;
    fn prepare_single(&mut self, serial: u64) -> Result<bool>;
    /// Paints a picture and hands it over.
    fn show(&mut self, paint: impl FnOnce(&mut [u32]) -> Result<()>) -> Result<bool>;
    /// Moves the sheet, for the program that has its place (sheet.rs).
    fn sheet(&mut self, position: u32, height: u32) -> Result<bool>;
    /// Whether the desktop has said something of the sheet that the loop has still to read.
    fn sheet_waits(&mut self) -> bool;
    fn memory(&self) -> Memory;
    /// Gives the memory of the last picture back. The desktop has its own copy of it, and the next
    /// `prepare_single` gets new memory. If the desktop is busy, nothing happens.
    fn give_back(&mut self);
    /// Binds Super+Space for the sheet.
    fn sheet_key(&mut self) -> Result<bool>;
}
/// What a window has of the memory for its pictures.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Memory {
    #[default]
    None,
    /// The same, and the last request for it was refused.
    Refused,
    /// The picture in it is on its way, and the desktop has not answered yet.
    Sent,
    Idle,
}

#[cfg(target_os = "sumi")]
use sumi_proto::{
    screen::mods,
    window::desktop::chooser::{BEGIN, SPACE},
};

#[cfg(target_os = "sumi")]
impl Screen for sumi_window::Window {
    fn input_supported(&self) -> bool {
        self.input_supported()
    }
    fn set_text_input(&mut self) -> Result<bool> {
        let r = self.set_text_input(true);
        Ok(self.tried(r)?)
    }
    fn set_title(&mut self, title: &str) -> Result<bool> {
        let r = self.set_title(title);
        Ok(self.tried(r)?)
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
    fn sheet(&mut self, position: u32, height: u32) -> Result<bool> {
        let r = self.sheet(position, height);
        Ok(self.tried(r)?)
    }
    fn sheet_waits(&mut self) -> bool {
        self.sheet_waits()
    }
    fn memory(&self) -> Memory {
        match (self.is_pending(), self.has_idle()) {
            (true, _) => Memory::Sent,
            (false, true) => Memory::Idle,
            (false, false) if self.is_refused() => Memory::Refused,
            (false, false) => Memory::None,
        }
    }
    fn give_back(&mut self) {
        // Nobody needs this, so no error of it ends the app. If the connection is lost, the loop hears it
        // from its next `poll`.
        let _ = self.unregister_idle();
    }
    fn sheet_key(&mut self) -> Result<bool> {
        let r = self.hotkey(SPACE, mods::SUPER, BEGIN);
        Ok(self.tried(r)?)
    }
}

/// `text` is that the window has asked for the text of its keys. It asks once, before the first picture
/// and whatever has the focus. Who a key is for is only known at its turn, and its text could not be
/// had by then.
pub(super) fn draw(
    w: &mut impl Screen,
    scene: &mut Scene,
    c: &Configure,
    active: bool,
    redraw: &mut bool,
    text: &mut bool,
) -> Result<()> {
    *redraw |= scene.update(c.width, c.height, c.scale)?;
    if !*text && w.input_supported() {
        *text = w.set_text_input()?
    }
    if *redraw && w.prepare_single(c.serial)? {
        if scene.title_changed
            && let Some(title) = scene.window_title()
        {
            // The previous picture has retired, so this title is for the next one. If the title is
            // refused, that one goes with the old title, and the new one follows with another.
            scene.title_changed = !w.set_title(title)?;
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
        });
        // One that was refused is still due, and nobody saw it.
        if matches!(shown, Ok(true)) {
            scene.picture_sent();
            *redraw = false
        } else {
            scene.tree.picture_refused()
        }
        shown?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_proto::{BAD_MESSAGE, BUSY, NO_SPACE, Status, UNAVAILABLE, window::NORMAL};

    const NO_MEMORY: Status = -6;
    const PEER_CLOSED: Status = -8;
    const SIZE: Configure = Configure {
        serial: 7,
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
        /// The connection has ended. Then no refusal passes any more.
        dead: bool,
        asked: Vec<Ask>,
        title: String,
        typing: bool,
        /// A picture is on its way. Until its `FrameDone` there is no buffer for another one.
        pending: bool,
        /// The last picture, also if it was refused.
        pixels: Vec<u32>,
        /// Without a keyboard or a pointer.
        no_input: bool,
    }
    impl Desktop {
        fn ask(&mut self, what: Ask) -> Result<bool> {
            self.asked.push(what);
            if !self.refused.contains(&what) {
                return Ok(true);
            }
            match self.status {
                BUSY | NO_SPACE | UNAVAILABLE | NO_MEMORY if !self.dead => Ok(false),
                e => Err(e.into()),
            }
        }
        fn frame_done(&mut self) {
            self.pending = false
        }
    }
    impl Screen for Desktop {
        fn input_supported(&self) -> bool {
            !self.no_input
        }
        fn set_text_input(&mut self) -> Result<bool> {
            let taken = self.ask(Ask::Text)?;
            self.typing |= taken;
            Ok(taken)
        }
        fn set_title(&mut self, title: &str) -> Result<bool> {
            let taken = self.ask(Ask::Title)?;
            if taken {
                self.title = title.into()
            }
            Ok(taken)
        }
        fn prepare_single(&mut self, serial: u64) -> Result<bool> {
            assert_eq!(serial, SIZE.serial);
            Ok(!self.pending && self.ask(Ask::Buffer)?)
        }
        fn show(&mut self, paint: impl FnOnce(&mut [u32]) -> Result<()>) -> Result<bool> {
            assert!(!self.pending);
            self.pixels = vec![0; 300 * 200];
            paint(&mut self.pixels)?;
            self.pending = self.ask(Ask::Picture)?;
            Ok(self.pending)
        }
        fn sheet(&mut self, _: u32, _: u32) -> Result<bool> {
            unreachable!()
        }
        fn sheet_waits(&mut self) -> bool {
            unreachable!()
        }
        fn memory(&self) -> Memory {
            unreachable!()
        }
        fn give_back(&mut self) {
            unreachable!()
        }
        fn sheet_key(&mut self) -> Result<bool> {
            unreachable!()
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
                let (mut scene, mut redraw, mut text) = (app(), false, false);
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
                // There is memory again, and the window says so with a `Redraw`. That can come while
                // the picture with the old title is still on its way. The new one waits then.
                w.refused.clear();
                if w.pending {
                    let before = w.title.clone();
                    redraw = true;
                    turn(&mut w, &mut redraw);
                    assert!(redraw && w.typing && w.title == before, "{what}");
                    w.frame_done()
                }
                redraw = true;
                turn(&mut w, &mut redraw);
                assert!(!redraw && w.typing && w.title == "Notes", "{what}");
                w.frame_done();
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
        let broken = [BAD_MESSAGE, PEER_CLOSED].map(|status| (status, false));
        let ended = [UNAVAILABLE, BUSY, NO_MEMORY].map(|status| (status, true));
        for (status, dead) in broken.into_iter().chain(ended) {
            for ask in ALL {
                let mut w = Desktop {
                    refused: vec![ask],
                    status,
                    dead,
                    ..Default::default()
                };
                let end = draw(&mut w, &mut app(), &SIZE, true, &mut false, &mut false);
                assert!(
                    matches!(end, Err(Error::Platform(e)) if e == status),
                    "{ask:?}"
                );
            }
        }
    }

    /// The title goes with the next picture, so it comes before that. A person can type as soon as the
    /// picture shows where.
    #[test]
    fn the_title_and_the_text_mode_come_before_their_picture() {
        let (mut w, mut redraw) = (Desktop::default(), false);
        draw(&mut w, &mut app(), &SIZE, true, &mut redraw, &mut false).unwrap();
        assert_eq!(w.asked, [Ask::Text, Ask::Buffer, Ask::Title, Ask::Picture]);
    }

    #[test]
    fn a_window_asks_for_text_before_it_has_the_focus_and_whatever_has_it_there() {
        let mut scene = Scene::new(|_| {
            let field = TextEditor::new(State::new(String::new()).binding()).key(2);
            let button = Button::new("OK", || {});
            Column::new((field, button.autofocus(true)))
        });
        let (mut w, mut text) = (Desktop::default(), false);
        let mut turn = |w: &mut Desktop, scene: &mut Scene, active| {
            w.asked.clear();
            w.frame_done();
            draw(w, scene, &SIZE, active, &mut true, &mut text).unwrap();
            let mut pixels = vec![0; 300 * 200];
            let format = sumi_gfx::Format::Opaque;
            let mut canvas = Canvas::new(&mut pixels, 300, 200, 300, 1, format).unwrap();
            scene.paint(&mut canvas, active).unwrap();
            assert!(w.pixels == pixels);
            (w.typing, w.asked.contains(&Ask::Text), pixels)
        };
        w.no_input = true;
        let (typing, asked, inactive) = turn(&mut w, &mut scene, false);
        assert!(!typing && !asked);
        w.no_input = false;
        let (typing, asked, _) = turn(&mut w, &mut scene, false);
        assert!(typing && asked);
        let (typing, asked, active) = turn(&mut w, &mut scene, true);
        assert!(typing && !asked && active != inactive);
        // And never again, wherever the focus goes.
        scene.focus(scene.id(2).unwrap()).unwrap();
        for active in [true, false, true] {
            assert!(!turn(&mut w, &mut scene, active).1)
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
        let (mut w, mut redraw, mut text) = (Desktop::default(), false, false);
        let mut turn = |scene: &mut Scene, w: &mut Desktop| {
            draw(w, scene, &SIZE, true, &mut redraw, &mut text).unwrap();
            // Only a picture that is on its way can come on screen.
            scene.tree.picture_ended(true);
            w.frame_done();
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
        assert_eq!(turn(&mut scene, &mut w), Some(1));
        w.refused.clear();
        assert_eq!(turn(&mut scene, &mut w), Some(9));
    }

    /// "This" can only be what the person has seen, and none of these pictures came on screen.
    #[test]
    fn a_list_in_a_picture_that_nobody_saw_is_not_this() {
        use crate::semantics::{Subject, Surface};
        const WINDOW: Surface = Surface {
            session: 1,
            generation: 1,
            window: 1,
        };
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum End {
            Refused,
            Failed,
            Dropped,
        }
        for end in [End::Refused, End::Failed, End::Dropped] {
            // Whether a picture without the list was on screen before.
            for before in [false, true] {
                let what = format!("{end:?} {before}");
                let page = State::new(u64::from(!before));
                let open = page.clone();
                let mut scene = Scene::new(move |_| {
                    let rows = vec![(1, "Ink".into())];
                    match open.get() {
                        0 => Text::new("Notes"),
                        _ => FileTree::new(rows, State::new(vec![1]).binding()).key(1),
                    }
                });
                let (mut w, mut redraw, mut text) = (Desktop::default(), false, false);
                let mut turn = |scene: &mut Scene, w: &mut Desktop, comes: bool| {
                    let drawn = draw(w, scene, &SIZE, true, &mut redraw, &mut text);
                    let this = scene.describe(WINDOW).unwrap().subject;
                    // Not before it is on screen.
                    assert_eq!(this, Subject::Nothing, "{what}");
                    if w.pending {
                        scene.tree.picture_ended(comes);
                        w.frame_done();
                        // As the loop does it for a `Discarded`.
                        redraw = !comes
                    }
                    let this = scene.describe(WINDOW).unwrap().subject;
                    (drawn.is_ok(), this != Subject::Nothing)
                };
                if before {
                    assert_eq!(turn(&mut scene, &mut w, true), (true, false), "{what}");
                    page.set(1)
                }
                if end != End::Dropped {
                    w.refused = vec![Ask::Picture]
                }
                w.status = match end {
                    End::Failed => PEER_CLOSED,
                    _ => NO_MEMORY,
                };
                for _ in 0..2 {
                    let ended = turn(&mut scene, &mut w, false);
                    assert_eq!(ended, (end != End::Failed, false), "{what}")
                }
                w.refused.clear();
                assert_eq!(turn(&mut scene, &mut w, true), (true, true), "{what}");
            }
        }
    }
}
