//! A program with the place of the sheet. The harness grants the place, and
//! reads where the other windows are through the same public requests.
use sumi_proto::{
    BAD_MESSAGE, Status, UNAVAILABLE, from_error,
    screen::mods,
    window::{
        KEY,
        desktop::{
            BACKGROUND, GEOMETRY, LIST, OVERLAY, PANEL,
            chooser::{BEGIN, SPACE},
            sheet::{CLOSED, CONVERSATION, RUNNER, WINDOW},
        },
        fixture::LOCK_ME,
    },
};
use sumi_rt::{Handle, channel_write, deadline_after};
use sumi_window::{Event, Window};
use windowtest::{
    drawing::Drawing,
    places::{Place, wrong},
};
type Result<T> = std::result::Result<T, Status>;
/// The size as a window.
const SIZE: (u32, u32) = (480, 300);
const LOW: u32 = 60;
const HIGH: u32 = 240;
const ROUNDS: usize = 10;
/// E, F and G. xtask types them at once with Super+Space.
const LETTERS: [u16; 3] = [8, 9, 10];
/// More than the 3 s that `windowd` gives an open sheet for its picture.
const STAYS: u64 = 3_500_000_000;
/// `windowd` slides for 0.3 s, but an emulated machine needs up to 0.3 s for a frame.
/// There a slide took up to 0.7 s, and its line comes after the last frame.
const SLIDE: u64 = 1_500_000_000;
/// Nobody drags any more.
const REST: u64 = 500_000_000;
/// The first key that is Shift, Super or the like. A sheet hears them too.
const MODIFIERS: u16 = 0xe0;
/// xtask looks for this colour, see xtask/src/desktop/sheet.rs.
const COLOUR: u32 = 0x3b5b8c;

struct Study {
    w: Window,
    /// What `windowd` told last: position and height.
    at: Option<(u32, u32)>,
    drawing: Drawing,
    places: Option<Vec<Place>>,
    /// The keys that went down in it.
    typed: Vec<u16>,
}
impl Study {
    fn new(end: Handle) -> Result<Self> {
        Ok(Self {
            w: Window::connect(end, "Sheet study", SIZE.0, SIZE.1)?,
            at: None,
            drawing: Drawing::default(),
            places: None,
            typed: Vec::new(),
        })
    }
    /// Of the picture that was asked for last, once it is there.
    fn height(&self) -> Option<u32> {
        self.drawing.settled().map(|size| size.1)
    }
    /// The sheet is closed, and its picture is taken. It has the height with which
    /// the sheet opens. The answer is the serial of that picture.
    fn close_unseen(&mut self) -> Result<u64> {
        self.w.sheet(CLOSED, LOW)?;
        self.until(|s| s.height() == Some(LOW) && s.at == Some((CLOSED, 0)))?;
        Ok(self.drawing.serial)
    }
    /// It came by the key. `windowd` wants another picture than the one that it
    /// `closed` with, at the same height, and that one was shown.
    fn opened(&mut self, closed: u64) -> Result<()> {
        self.until(|s| {
            let new = s.drawing.serial != closed && s.height() == Some(LOW);
            new && s.at == Some((RUNNER, LOW))
        })
    }
    fn take_key(&mut self) -> Result<()> {
        self.typed.clear();
        self.w.hotkey(SPACE, mods::SUPER, BEGIN)
    }
    /// Every letter that was typed with Super+Space, and in order.
    fn letters(&mut self) -> Result<()> {
        self.until(|s| s.typed.len() >= LETTERS.len())?;
        if self.typed != LETTERS || self.at != Some((RUNNER, LOW)) {
            return Err(BAD_MESSAGE);
        }
        Ok(())
    }
    fn draw(&mut self) -> Result<()> {
        if !self.drawing.due() {
            return Ok(());
        }
        if self.w.prepare_single(self.drawing.serial)?
            && let Some(mut frame) = self.w.frame()
        {
            frame.pixels().fill(COLOUR);
            if frame.offer()?.is_some() {
                self.drawing.sent();
            }
        }
        Ok(())
    }
    /// Lives as a program does, until this is so.
    fn until(&mut self, so: impl Fn(&Self) -> bool) -> Result<()> {
        loop {
            self.draw()?;
            if so(self) {
                return Ok(());
            }
            // A picture that found no memory is tried again.
            let Some(event) = self.w.wait_until(deadline_after(100_000_000))? else {
                continue;
            };
            match event {
                Event::Configure(c) => self.drawing.configured((c.width, c.height), c.serial),
                Event::Sheet { position, height } => self.at = Some((position, height)),
                Event::FrameDone(_) if self.drawing.shown() => (),
                Event::FrameDone(_) => return Err(BAD_MESSAGE),
                Event::Discarded(_) => self.drawing.discarded(),
                Event::Windows(v) => {
                    let place = |i: &sumi_proto::window::desktop::Item| {
                        [i.id, i.x.into(), i.y.into(), i.w.into(), i.h.into()]
                    };
                    let mut all: Vec<_> = v.items.iter().map(place).collect();
                    all.sort();
                    self.places = Some(all);
                }
                Event::Input(i) => {
                    let down = i.events.iter().filter(|e| (e.kind, e.value) == (KEY, 1));
                    let codes = down.map(|e| e.code);
                    // An open sheet hears the Super of the Super+Space that closes it.
                    self.typed.extend(codes.filter(|code| *code < MODIFIERS));
                }
                Event::Close => return Err(BAD_MESSAGE),
                _ => (),
            }
        }
    }
    fn go(&mut self, position: u32, height: u32) -> Result<()> {
        self.at = None;
        self.w.sheet(position, height)?;
        self.until(|s| s.at.is_some())?;
        let open = matches!(position, RUNNER | CONVERSATION);
        if self.at != Some((position, if open { height } else { 0 })) {
            return Err(BAD_MESSAGE);
        }
        // `Configure` comes a little later, and then its picture.
        if open {
            self.until(|s| s.height() == Some(height))?;
        }
        Ok(())
    }
    /// Another picture at this size, until it is on the screen. No key that is pressed
    /// before that counts for the sheet.
    fn seen(&mut self) -> Result<()> {
        self.drawing.again();
        self.until(|s| s.drawing.settled().is_some())
    }
    fn places(&mut self) -> Result<Vec<Place>> {
        self.places = None;
        self.w.observe(LIST, GEOMETRY, 0, 0)?;
        self.until(|s| s.places.is_some())?;
        // Its own window is not one of the others.
        let own = self.w.identity().1;
        let mut all = self.places.take().ok_or(BAD_MESSAGE)?;
        all.retain(|p| p[0] != own);
        Ok(all)
    }
    /// Says what is wrong with the other windows, with all places before and now.
    fn check(&mut self, h: Handle, before: &[Place], open: Option<u32>) -> Result<()> {
        let now = self.places()?;
        let Some(what) = wrong(before, &now, open) else {
            return Ok(());
        };
        let say = |text: String| channel_write(h, text.as_bytes(), &[]).map_err(from_error);
        for (when, places) in [("before", before), ("now", &now)] {
            for [id, x, y, w, h] in places {
                say(format!("sheet {when}: window {id} at {x},{y} {w}x{h}"))?;
            }
        }
        say(format!("sheet found that {what}"))?;
        Err(BAD_MESSAGE)
    }
    /// Lives on for so long.
    fn stay(&mut self, ns: u64) -> Result<()> {
        let end = deadline_after(ns);
        self.until(|_| sumi_rt::clock_get() >= end)
    }
    /// xtask switches motion on with a key that the open sheet hears, and
    /// `windowd` writes the time of each frame.
    fn slide(&mut self) -> Result<()> {
        self.wait_key()?;
        for _ in 0..ROUNDS / 2 {
            for (position, height) in [(CLOSED, 0), (CONVERSATION, HIGH)] {
                self.go(position, height)?;
                self.stay(SLIDE)?;
            }
        }
        Ok(())
    }
    /// The person lets go of the edge, and the sheet stays there.
    fn dragged(&mut self, to: impl Fn((u32, u32)) -> bool) -> Result<()> {
        loop {
            self.until(|s| s.at.is_some_and(&to))?;
            self.stay(REST)?;
            if self.at.is_some_and(&to) {
                return Ok(());
            }
        }
    }
    /// xtask types an F while the desktop slides, or while the person has the edge. The
    /// sheet gets it, and nothing else. The slide is over after this.
    fn letter(&mut self, h: Handle) -> Result<()> {
        self.until(|s| !s.typed.is_empty())?;
        self.stay(SLIDE)?;
        if self.typed != [LETTERS[1]] {
            let text = format!("sheet wanted key {}, not {:?}", LETTERS[1], self.typed);
            channel_write(h, text.as_bytes(), &[]).map_err(from_error)?;
            return Err(BAD_MESSAGE);
        }
        self.typed.clear();
        Ok(())
    }
    fn wait_key(&mut self) -> Result<()> {
        self.typed.clear();
        self.until(|s| !s.typed.is_empty())
    }
}
pub fn run(end: Handle, h: Handle) -> Result<()> {
    let report = |text: &str| channel_write(h, text.as_bytes(), &[]).map_err(from_error);
    let mut s = Study::new(end)?;
    // The place gives the sheet and no other role.
    for role in [BACKGROUND, OVERLAY, PANEL] {
        if s.w.role(role, 0, 0) != Err(UNAVAILABLE) {
            return Err(BAD_MESSAGE);
        }
    }
    s.close_unseen()?;
    report("sheet closed, picture taken unseen")?;
    let before = s.places()?;
    for _ in 0..ROUNDS {
        for (position, height) in [(RUNNER, LOW), (CONVERSATION, HIGH)] {
            s.go(position, height)?;
            s.check(h, &before, Some(height))?;
        }
        s.go(CLOSED, 0)?;
        s.check(h, &before, None)?;
    }
    report(&format!(
        "sheet moved {ROUNDS} times over {} windows, places as before",
        before.len()
    ))?;
    s.go(CONVERSATION, HIGH)?;
    if before.len() > 1 {
        s.seen()?;
        report("sheet waits for motion")?;
        s.slide()?;
        report("sheet slid 10 times")?;
        s.dragged(|at| at == (CLOSED, 0))?;
        s.take_key()?;
        report("sheet was dragged shut")?;
        s.letter(h)?;
        report("sheet got the letter of a slide")?;
        s.dragged(|at| at == (CLOSED, 0))?;
        report("sheet was closed by its key")?;
        s.dragged(|at| at == (RUNNER, LOW))?;
        s.letter(h)?;
        report("sheet was dragged to its runner")?;
        s.dragged(|at| at.0 == CONVERSATION && at.1 > HIGH)?;
        report("sheet was dragged to a conversation")?;
        s.dragged(|at| at == (CLOSED, 0))?;
        s.check(h, &before, None)?;
        report("sheet was dragged everywhere, places as before")?;
        s.go(CONVERSATION, HIGH)?;
    }
    report("sheet open for its picture")?;
    s.wait_key()?;
    s.go(WINDOW, 0)?;
    s.until(|s| s.drawing.settled() == Some(SIZE))?;
    s.check(h, &before, None)?;
    report("sheet is a window")?;
    s.wait_key()?;
    let closed = s.close_unseen()?;
    s.take_key()?;
    report("sheet has the key")?;
    s.opened(closed)?;
    s.letters()?;
    s.check(h, &before, Some(LOW))?;
    report("sheet got every letter")?;
    report(LOCK_ME)?;
    s.until(|s| s.at == Some((CLOSED, 0)))?;
    s.check(h, &before, None)?;
    report("sheet closed by the lock")?;
    // It ends while it is open, and `windowd` gives the room back.
    s.go(CONVERSATION, HIGH)?;
    s.w.destroy()?;
    report("sheet ended while open")
}
/// It takes the key and then hangs. The controller ends it.
pub fn hang(end: Handle, h: Handle) -> Result<()> {
    let mut s = Study::new(end)?;
    s.close_unseen()?;
    s.take_key()?;
    channel_write(h, b"sheet hangs from now on", &[]).map_err(from_error)?;
    let blocked = sumi_rt::port_create().map_err(from_error)?;
    loop {
        sumi_rt::port_wait(blocked, sumi_rt::WAIT_FOREVER).map_err(from_error)?;
    }
}
/// It comes after the one that hung, and the press is still owed.
pub fn again(end: Handle, h: Handle) -> Result<()> {
    let report = |text: &str| channel_write(h, text.as_bytes(), &[]).map_err(from_error);
    let mut s = Study::new(end)?;
    let closed = s.close_unseen()?;
    s.take_key()?;
    s.opened(closed)?;
    report("sheet shows the owed press")?;
    s.stay(STAYS)?;
    // Whoever is taken for hung would be gone by now.
    if s.at != Some((RUNNER, LOW)) || !s.typed.is_empty() {
        return Err(BAD_MESSAGE);
    }
    report("sheet still open after its time")?;
    s.letters()?;
    s.w.destroy()?;
    report("sheet ended while open")
}
