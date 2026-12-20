//! The screen protocol (consoles spec §6.3, plan 7c Task 4): how a screen program (a
//! `consoled`, later Kami) and the display manager `dispd` share the screen.
//!
//! **On a screen connection** (an open of `/svc/display`): the program sends [`Attach`] once
//! and gets [`Attached`] with one handle, the screen's pixel memory object (the area above the
//! status row, in the framebuffer's pixel format, rows of `stride` pixels). Then, as events
//! (`txid` 0):
//! - from the screen: [`Damage`] (it drew these rectangles; it draws again only after
//!   [`Shown`], plan 7c Review Focus 2), and on screen 12 [`Unseen`];
//! - from `dispd`: [`Shown`] (the damage was copied, or the screen is not in front), [`Front`]
//!   (it is now in front; it answers with a whole-screen [`Damage`] once any draw in progress
//!   is done, ruling H6), [`Back`] (it is not), [`Input`] (keys and mouse, only while in
//!   front).
//!
//! **Borrowing the whole screen** (spec §9, plan 7c Task 7): a screen's program sends
//! [`Borrow`] with one handle, a quota of its job's (so the buffers are paid by the job that
//! borrows, never by `dispd`), and gets [`Borrowed`] with four handles: buffers A and B, the
//! **input channel** (keys and mouse while the borrow is in front, as [`Input`] events) and
//! the **control channel**. On the control channel, all events: from the borrower
//! [`Present`] (show a buffer's rectangles) and [`SetPalette`] (8-bit pictures); from
//! `dispd` [`Presented`] (after the copy, never while lost), [`Lost`] and [`Regained`]. The
//! borrow ends when the borrower closes either channel (exit, crash, kill) or `dispd` closes
//! its ends (Ctrl+Alt+Backspace, which also sends the screen [`TakeBack`]). A screen's program
//! sends [`TakeBack`] to end a borrow made for it (the job that borrowed ended, spec §12.5).
//!
//! **On the marks connection** (`/admin/display/marks`, which only `logind`'s and `privd`'s
//! views keep): [`SetMark`] and [`SetUser`] name a screen by its ticket, the 16 random bytes
//! [`Attached`] gave its program (plan 7c ruling H24); both are answered by a bare status
//! header, `NOT_FOUND` for a ticket no attached screen has.
//!
//! **On the prompt connection** (`/admin/display/prompt`, which only `privd`'s view keeps; plan
//! 7d Task 5): [`Prompt`] asks `dispd` to show the admin box on the screen with that ticket
//! (zeros: the screen in front when it comes) and is answered, once the user pressed Enter or
//! Esc, by [`PromptReply`]; `NOT_FOUND` for a ticket no attached screen has, `BUSY` if too many
//! boxes wait already.
//!
//! **On the startup-key connection** (`/admin/display/startup-key`, which only `init`'s view
//! keeps; KuraFS 6J-3): [`startup::StartupKey`] asks whether Shift was held at startup and is
//! answered by [`startup::StartupShift`] once `dispd` has latched it.
//!
//! **The power route** (phase 9.11 K1c, owner decision 11): on a prompt connection `privd`
//! hands `dispd` one end of a channel with [`power::Route`]; on it `dispd`'s own Shut down…
//! box on the greeter and the lock screen sends [`power::Ask`] (see [`power`]).

pub mod login;
pub mod power;
pub mod startup;
use alloc::vec::Vec;

use crate::header::{Body, Header, Reader, Writer, codec, empty_message};
use crate::{BAD_MESSAGE, Status};

/// [`Attach`] and its reply [`Attached`].
pub const ATTACH: u32 = 0x800;
/// [`Damage`] (an event from the screen).
pub const DAMAGE: u32 = 0x801;
/// [`Shown`] (an event to the screen).
pub const SHOWN: u32 = 0x802;
/// [`Front`] (an event to the screen).
pub const FRONT: u32 = 0x803;
/// [`Back`] (an event to the screen).
pub const BACK: u32 = 0x804;
/// [`Input`] (an event to the screen).
pub const INPUT: u32 = 0x805;
/// [`Unseen`] (an event from screen 12).
pub const UNSEEN: u32 = 0x806;
/// [`Borrow`] and its reply [`Borrowed`] (plan 7c Task 7).
pub const BORROW: u32 = 0x807;
/// [`TakeBack`] (an event, both ways: see the module docs).
pub const TAKE_BACK: u32 = 0x808;
/// [`Notice`] (an event to `dispd`, shutdown spec §6.3).
pub const NOTICE: u32 = 0x860;
/// [`Broadcast`] (an event to a `consoled`, shutdown spec §6.3).
pub const BROADCAST: u32 = 0x861;
/// [`Present`] (control channel, an event from the borrower; ruling H3 places the control
/// channel's messages inside the screen protocol's range).
pub const PRESENT: u32 = 0x830;
/// [`Presented`] (control channel, an event from `dispd`).
pub const PRESENTED: u32 = 0x831;
/// [`Lost`] (control channel, an event from `dispd`).
pub const LOST: u32 = 0x832;
/// [`Regained`] (control channel, an event from `dispd`).
pub const REGAINED: u32 = 0x833;
/// [`SetPalette`] (control channel, an event from the borrower).
pub const SET_PALETTE: u32 = 0x834;
/// [`Prompt`] and its reply [`PromptReply`] (on the prompt connection; ruling K6: past the
/// borrow control channel's 0x830–0x834).
pub const PROMPT: u32 = 0x838;
/// [`SetMark`] (on the marks connection; answered by a bare status header).
pub const SET_MARK: u32 = 0x820;
/// [`SetUser`] (on the marks connection; answered by a bare status header).
pub const SET_USER: u32 = 0x821;

/// The log screen's number (Ctrl+Alt+F12).
pub const LOG_SCREEN: u8 = 12;
/// The most rectangles in one [`Damage`].
pub const MAX_RECTS: usize = 64;
/// The most events in one [`Input`].
pub const MAX_INPUTS: usize = 64;
/// The longest user name [`SetUser`] and [`Prompt`] carry, in bytes.
pub const USER_MAX: usize = 32;
/// The longest program text a [`Prompt`] carries, in bytes.
pub const PROGRAM_MAX: usize = 64;
/// The longest action text a [`Prompt`] carries, in bytes: any action the box's three rows of
/// 56 characters can show, each character up to 4 bytes of UTF-8 (4 × 3 × 56; phase 7.6 Task
/// 2b, ruling 76-T2b-wire; `dispd`'s rows are `sumi_style::admin_box`'s, and `privd` asks for no
/// box past either bound). Carried with a two-byte length.
pub const PROMPT_ACTION_MAX: usize = 672;
/// The longest password a [`PromptReply`] carries (as `accountd`'s).
pub const PROMPT_PASSWORD_MAX: usize = crate::accounts::PASSWORD_MAX;
/// [`PromptReply::answer`]: the user pressed Esc.
pub const ANSWER_CANCELLED: u8 = 0;
/// [`PromptReply::answer`]: the user typed a password and pressed Enter.
pub const ANSWER_PASSWORD: u8 = 1;

/// A borrowed picture of 32-bit pixels in the framebuffer's format ([`Attached`]'s shifts).
pub const FORMAT_32: u8 = 32;
/// A borrowed picture of 8-bit indices into a 256-colour palette ([`SetPalette`]).
pub const FORMAT_8: u8 = 8;
/// Square pixels: the largest whole scale that fits (spec §9.4, A).
pub const ASPECT_SQUARE: u8 = 0;
/// Tall pixels, the picture filling a 4:3 frame (spec §9.4, B).
pub const ASPECT_4_3: u8 = 1;
/// The buffers a borrow gets: A (0) and B (1).
pub const BUFFERS: u8 = 2;
/// A palette: 256 colours of red, green and blue bytes.
pub const PALETTE_BYTES: usize = 768;

/// A screen's ticket: 16 random bytes, new each time a screen attaches (ruling H24).
pub type Ticket = [u8; 16];

/// No mark: the status row shows the system's name.
pub const MARK_NONE: u8 = 0;
/// `■ login`: `logind` holds the screen's input (spec §16.4).
pub const MARK_LOGIN: u8 = 1;
/// `■ admin`: `privd` holds the screen's input (spec §16.5).
pub const MARK_ADMIN: u8 = 2;

/// The modifier bits of a [`ScreenInput`]: the modifiers held when the event happened.
pub mod mods {
    pub const SHIFT: u16 = 1;
    pub const CTRL: u16 = 2;
    pub const ALT: u16 = 4;
    pub const SUPER: u16 = 8;
    /// Every bit there is.
    pub const ALL: u16 = SHIFT | CTRL | ALT | SUPER;
}

/// Whether `screen` is one there is: a console (1–5) or the log screen (12).
pub const fn valid_screen(screen: u8) -> bool {
    matches!(screen, 1..=5 | LOG_SCREEN)
}

/// [`BAD_MESSAGE`] unless `screen` is one there is ([`valid_screen`]).
fn check_screen(screen: u8) -> Result<(), Status> {
    if valid_screen(screen) {
        Ok(())
    } else {
        Err(BAD_MESSAGE)
    }
}

/// [`BAD_MESSAGE`] for modifier bits past [`mods::SUPER`].
fn check_mods(m: u16) -> Result<(), Status> {
    if m & !mods::ALL == 0 {
        Ok(())
    } else {
        Err(BAD_MESSAGE)
    }
}

/// [`BAD_MESSAGE`] for a mark past [`MARK_ADMIN`].
fn check_mark(mark: u8) -> Result<(), Status> {
    if mark <= MARK_ADMIN {
        Ok(())
    } else {
        Err(BAD_MESSAGE)
    }
}

/// [`BAD_MESSAGE`] for a user name over [`USER_MAX`] bytes or with a control character (it is
/// drawn on the status row).
fn check_user(name: &str) -> Result<(), Status> {
    if name.len() <= USER_MAX && !name.chars().any(char::is_control) {
        Ok(())
    } else {
        Err(BAD_MESSAGE)
    }
}

/// A [`Ticket`]'s 16 bytes.
fn read_ticket(r: &mut Reader<'_>) -> Result<Ticket, Status> {
    Ticket::try_from(r.take(16)?).map_err(|_| BAD_MESSAGE)
}

/// Whether `shift` is a channel's place in a 32-bit pixel.
const fn channel(shift: u8) -> bool {
    matches!(shift, 0 | 8 | 16 | 24)
}

/// Asks to be screen `screen` (1–5 or 12). Answered by [`Attached`], or `BUSY` if another
/// connection is that screen (or this one is a screen already).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attach {
    pub screen: u8,
}

impl<'a> Body<'a> for Attach {
    const ORDINAL: u32 = ATTACH;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        check_screen(self.screen)?;
        w.u8(self.screen)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let screen = r.u8()?;
        check_screen(screen)?;
        Ok(Attach { screen })
    }
}

codec!(Attach);

/// The reply to [`Attach`], carrying one handle: the screen's pixel memory object (`READ |
/// WRITE | MAP`, and `TRANSFER`, which a handle needs to be sent), `stride · height` pixels of
/// 32 bits in the framebuffer's format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attached {
    /// The screen's size in pixels: the framebuffer's width, its height less the status row.
    pub width: u32,
    pub height: u32,
    /// Pixels per row of the object (at least `width`).
    pub stride: u32,
    /// The framebuffer's channel positions in a pixel: 0, 8, 16 or 24, all different.
    pub red_shift: u8,
    pub green_shift: u8,
    pub blue_shift: u8,
    /// The screen's ticket, which its program may pass to `logind` (and nobody else needs).
    pub ticket: Ticket,
}

impl Attached {
    /// The handles the reply carries: the pixel object.
    pub const HANDLES: usize = 1;

    /// [`BAD_MESSAGE`] for an empty screen, a stride narrower than the width, or channel
    /// shifts that are not 0, 8, 16 or 24 and all different.
    fn check(&self) -> Result<(), Status> {
        let (r, g, b) = (self.red_shift, self.green_shift, self.blue_shift);
        let shifts = channel(r) && channel(g) && channel(b) && r != g && g != b && r != b;
        if self.width == 0 || self.height == 0 || self.stride < self.width || !shifts {
            return Err(BAD_MESSAGE);
        }
        Ok(())
    }
}

impl<'a> Body<'a> for Attached {
    const ORDINAL: u32 = ATTACH;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.check()?;
        w.u32(self.width)?;
        w.u32(self.height)?;
        w.u32(self.stride)?;
        w.u8(self.red_shift)?;
        w.u8(self.green_shift)?;
        w.u8(self.blue_shift)?;
        w.bytes(&self.ticket)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let attached = Attached {
            width: r.u32()?,
            height: r.u32()?,
            stride: r.u32()?,
            red_shift: r.u8()?,
            green_shift: r.u8()?,
            blue_shift: r.u8()?,
            ticket: read_ticket(r)?,
        };
        attached.check()?;
        Ok(attached)
    }
}

codec!(Attached);

/// A rectangle of a screen: `w` × `h` pixels from column `x`, row `y`. Any values decode:
/// `dispd` cuts what lies outside the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// The screen drew these 1 to [`MAX_RECTS`] rectangles (an event from the screen).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Damage {
    pub rects: Vec<Rect>,
}

impl<'a> Body<'a> for Damage {
    const ORDINAL: u32 = DAMAGE;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !(1..=MAX_RECTS).contains(&self.rects.len()) {
            return Err(BAD_MESSAGE);
        }
        // At most 64: fits.
        w.u8(self.rects.len() as u8)?;
        for r in &self.rects {
            w.u32(r.x)?;
            w.u32(r.y)?;
            w.u32(r.w)?;
            w.u32(r.h)?;
        }
        Ok(())
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let count = usize::from(r.u8()?);
        if !(1..=MAX_RECTS).contains(&count) {
            return Err(BAD_MESSAGE);
        }
        let mut rects = Vec::new();
        // At most 64 steps, each consuming 16 bytes or failing.
        for _ in 0..count {
            rects.push(Rect {
                x: r.u32()?,
                y: r.u32()?,
                w: r.u32()?,
                h: r.u32()?,
            });
        }
        Ok(Damage { rects })
    }
}

codec!(Damage);

empty_message!(
    /// The screen's last [`Damage`] is on the framebuffer, or the screen is not in front: it
    /// may draw again.
    Shown = SHOWN
);

empty_message!(
    /// The screen is now in front: it gets [`Input`], and answers with a whole-screen
    /// [`Damage`] once any draw in progress is done.
    Front = FRONT
);

empty_message!(
    /// The screen is no longer in front.
    Back = BACK
);

/// One input event for a screen: 18 bytes on the wire.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScreenInput {
    /// When it happened, on the kernel's monotonic clock.
    pub time_ns: u64,
    /// `kind`, `code` and `value` as in [`crate::input::InputEvent`].
    pub kind: u16,
    pub code: u16,
    pub value: i32,
    /// The modifiers held ([`mods`]), this event's own included.
    pub mods: u16,
}

/// 1 to [`MAX_INPUTS`] input events for the screen in front, oldest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Input {
    pub events: Vec<ScreenInput>,
}

impl<'a> Body<'a> for Input {
    const ORDINAL: u32 = INPUT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if !(1..=MAX_INPUTS).contains(&self.events.len()) {
            return Err(BAD_MESSAGE);
        }
        // At most 64: fits.
        w.u8(self.events.len() as u8)?;
        for e in &self.events {
            check_mods(e.mods)?;
            w.u64(e.time_ns)?;
            w.u16(e.kind)?;
            w.u16(e.code)?;
            w.i32(e.value)?;
            w.u16(e.mods)?;
        }
        Ok(())
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let count = usize::from(r.u8()?);
        if !(1..=MAX_INPUTS).contains(&count) {
            return Err(BAD_MESSAGE);
        }
        let mut events = Vec::new();
        // At most 64 steps, each consuming 18 bytes or failing.
        for _ in 0..count {
            let e = ScreenInput {
                time_ns: r.u64()?,
                kind: r.u16()?,
                code: r.u16()?,
                value: r.i32()?,
                mods: r.u16()?,
            };
            check_mods(e.mods)?;
            events.push(e);
        }
        Ok(Input { events })
    }
}

codec!(Input);

/// How many warnings and errors the log screen holds that nobody has seen (from screen 12
/// only; spec §7.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unseen {
    pub count: u32,
}

impl<'a> Body<'a> for Unseen {
    const ORDINAL: u32 = UNSEEN;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u32(self.count)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Unseen { count: r.u32()? })
    }
}

codec!(Unseen);

/// Sets the mark of the screen with `ticket` ([`MARK_NONE`], [`MARK_LOGIN`] or
/// [`MARK_ADMIN`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetMark {
    pub ticket: Ticket,
    pub mark: u8,
}

impl<'a> Body<'a> for SetMark {
    const ORDINAL: u32 = SET_MARK;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        check_mark(self.mark)?;
        w.bytes(&self.ticket)?;
        w.u8(self.mark)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let ticket = read_ticket(r)?;
        let mark = r.u8()?;
        check_mark(mark)?;
        Ok(SetMark { ticket, mark })
    }
}

codec!(SetMark);

/// Sets the user shown for the screen with `ticket` (empty: none).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetUser<'a> {
    pub ticket: Ticket,
    /// At most [`USER_MAX`] bytes, no control characters.
    pub name: &'a str,
}

impl<'a> Body<'a> for SetUser<'a> {
    const ORDINAL: u32 = SET_USER;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        check_user(self.name)?;
        w.bytes(&self.ticket)?;
        w.str8(self.name, USER_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let ticket = read_ticket(r)?;
        let name = r.str8(USER_MAX)?;
        check_user(name)?;
        Ok(SetUser { ticket, name })
    }
}

codec!(SetUser<'a>);

/// Asks to borrow the whole screen (spec §9.2): a picture of `width` × `height` (both 0: the
/// screen's native size) in `format` ([`FORMAT_32`] or [`FORMAT_8`]), shown with `aspect`
/// ([`ASPECT_SQUARE`] or [`ASPECT_4_3`]). It carries [`Borrow::HANDLES`] handle, a quota of
/// the borrower's job that pays for the buffers: two of ⌈`width` · `height` · bpp / 4096⌉
/// pages each (bpp 4 for [`FORMAT_32`], 1 for [`FORMAT_8`]; for 0 × 0, the screen's whole
/// size, the status row's height included), so the job needs room for twice that many frames.
/// Answered by [`Borrowed`], or a bare status header: `BUSY` if the screen is borrowed
/// already, `UNSUPPORTED` for a picture that fits the screen at no scale, and the kernel's
/// error as a status ([`crate::from_error`]) if the quota cannot pay. On a job connection it
/// is [`crate::term::Borrow`], the same body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Borrow {
    pub width: u32,
    pub height: u32,
    pub format: u8,
    pub aspect: u8,
}

impl Borrow {
    /// The handles the request carries: the quota.
    pub const HANDLES: usize = 1;

    /// [`BAD_MESSAGE`] for a format other than 32 or 8, an aspect other than 0 or 1, or one
    /// size 0 and the other not.
    fn check(&self) -> Result<(), Status> {
        let format = matches!(self.format, FORMAT_32 | FORMAT_8);
        let aspect = matches!(self.aspect, ASPECT_SQUARE | ASPECT_4_3);
        if !format || !aspect || (self.width == 0) != (self.height == 0) {
            return Err(BAD_MESSAGE);
        }
        Ok(())
    }

    pub(crate) fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.check()?;
        w.u32(self.width)?;
        w.u32(self.height)?;
        w.u8(self.format)?;
        w.u8(self.aspect)
    }

    pub(crate) fn get(r: &mut Reader<'_>) -> Result<Borrow, Status> {
        let b = Borrow {
            width: r.u32()?,
            height: r.u32()?,
            format: r.u8()?,
            aspect: r.u8()?,
        };
        b.check()?;
        Ok(b)
    }
}

impl<'a> Body<'a> for Borrow {
    const ORDINAL: u32 = BORROW;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.put(w)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Borrow::get(r)
    }
}

codec!(Borrow);

/// The reply to [`Borrow`], carrying [`Borrowed::HANDLES`] handles in this order: buffers A
/// and B (`READ | WRITE | MAP`; `stride · height` pixels of the format asked for, rows of
/// `stride`), the input channel and the control channel. The picture is shown scaled by
/// `scale_x` across and `scale_y` down, centred, with bars around it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Borrowed {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub scale_x: u32,
    pub scale_y: u32,
}

impl Borrowed {
    pub const HANDLES: usize = 4;

    /// [`BAD_MESSAGE`] for an empty picture, a stride narrower than the width, or a scale of 0.
    fn check(&self) -> Result<(), Status> {
        if self.width == 0
            || self.height == 0
            || self.stride < self.width
            || self.scale_x == 0
            || self.scale_y == 0
        {
            return Err(BAD_MESSAGE);
        }
        Ok(())
    }

    pub(crate) fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.check()?;
        w.u32(self.width)?;
        w.u32(self.height)?;
        w.u32(self.stride)?;
        w.u32(self.scale_x)?;
        w.u32(self.scale_y)
    }

    pub(crate) fn get(r: &mut Reader<'_>) -> Result<Borrowed, Status> {
        let b = Borrowed {
            width: r.u32()?,
            height: r.u32()?,
            stride: r.u32()?,
            scale_x: r.u32()?,
            scale_y: r.u32()?,
        };
        b.check()?;
        Ok(b)
    }
}

impl<'a> Body<'a> for Borrowed {
    const ORDINAL: u32 = BORROW;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.put(w)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Borrowed::get(r)
    }
}

codec!(Borrowed);

empty_message!(
    /// From `dispd` to a screen: the user took the screen back from its borrower
    /// (Ctrl+Alt+Backspace; the console sends its session an interrupt, spec §9.5). From a
    /// screen to `dispd`: end the borrow made for this screen, if there is one.
    TakeBack = TAKE_BACK
);

/// Shows buffer `buffer` (0: A, 1: B): its rectangles `rects` (at most [`MAX_RECTS`]; none:
/// the whole picture), copied scaled once `dispd` gets to it, then [`Presented`]. While the
/// borrow is lost nothing is copied and `Presented` waits for [`Regained`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Present {
    pub buffer: u8,
    pub rects: Vec<Rect>,
}

impl<'a> Body<'a> for Present {
    const ORDINAL: u32 = PRESENT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        if self.buffer >= BUFFERS || self.rects.len() > MAX_RECTS {
            return Err(BAD_MESSAGE);
        }
        w.u8(self.buffer)?;
        // At most 64: fits.
        w.u8(self.rects.len() as u8)?;
        for r in &self.rects {
            w.u32(r.x)?;
            w.u32(r.y)?;
            w.u32(r.w)?;
            w.u32(r.h)?;
        }
        Ok(())
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let buffer = r.u8()?;
        let count = usize::from(r.u8()?);
        if buffer >= BUFFERS || count > MAX_RECTS {
            return Err(BAD_MESSAGE);
        }
        let mut rects = Vec::new();
        // At most 64 steps, each consuming 16 bytes or failing.
        for _ in 0..count {
            rects.push(Rect {
                x: r.u32()?,
                y: r.u32()?,
                w: r.u32()?,
                h: r.u32()?,
            });
        }
        Ok(Present { buffer, rects })
    }
}

codec!(Present);

empty_message!(
    /// The last [`Present`] is on the screen: the borrower may draw into that buffer again.
    Presented = PRESENTED
);

empty_message!(
    /// The borrowed screen is no longer shown (the user switched away): nothing is copied and
    /// no [`Presented`] comes until [`Regained`].
    Lost = LOST
);

empty_message!(
    /// The borrowed screen is shown again, with the buffer presented last.
    Regained = REGAINED
);

/// The palette of an 8-bit borrow: 256 colours, each red, green, blue. It applies from the next
/// [`Present`] on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetPalette {
    pub rgb: [u8; PALETTE_BYTES],
}

impl<'a> Body<'a> for SetPalette {
    const ORDINAL: u32 = SET_PALETTE;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.bytes(&self.rgb)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let rgb =
            <[u8; PALETTE_BYTES]>::try_from(r.take(PALETTE_BYTES)?).map_err(|_| BAD_MESSAGE)?;
        Ok(SetPalette { rgb })
    }
}

codec!(SetPalette);

/// [`BAD_MESSAGE`] for text over `max` bytes or with a control character (the box draws it).
fn check_text(text: &str, max: usize) -> Result<(), Status> {
    if text.len() <= max && !text.chars().any(char::is_control) {
        Ok(())
    } else {
        Err(BAD_MESSAGE)
    }
}

/// Shows the admin box on the screen with `ticket` (all zeros: the screen in front when it
/// comes): `<program> wants to <action>`, `as <user>`, and a password field. Answered by
/// [`PromptReply`] once the user presses Enter or Esc.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Prompt<'a> {
    pub ticket: Ticket,
    /// At most [`PROGRAM_MAX`] bytes; [`PROMPT_ACTION_MAX`]; [`USER_MAX`]; no control
    /// characters in any.
    pub program: &'a str,
    pub user: &'a str,
    pub action: &'a str,
}

impl<'a> Body<'a> for Prompt<'a> {
    const ORDINAL: u32 = PROMPT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        check_text(self.program, PROGRAM_MAX)?;
        check_text(self.user, USER_MAX)?;
        check_text(self.action, PROMPT_ACTION_MAX)?;
        w.bytes(&self.ticket)?;
        w.str8(self.program, PROGRAM_MAX)?;
        w.str8(self.user, USER_MAX)?;
        w.str16(self.action, PROMPT_ACTION_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let ticket = read_ticket(r)?;
        let program = r.str8(PROGRAM_MAX)?;
        let user = r.str8(USER_MAX)?;
        let action = r.str16(PROMPT_ACTION_MAX)?;
        check_text(program, PROGRAM_MAX)?;
        check_text(user, USER_MAX)?;
        check_text(action, PROMPT_ACTION_MAX)?;
        Ok(Prompt {
            ticket,
            program,
            user,
            action,
        })
    }
}

codec!(Prompt<'a>);

/// The answer to [`Prompt`]: [`ANSWER_CANCELLED`] (with no password) or [`ANSWER_PASSWORD`]
/// with what was typed (any bytes, at most [`PROMPT_PASSWORD_MAX`]). Its `Debug` shows the
/// password's length only.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PromptReply<'a> {
    pub answer: u8,
    pub password: &'a [u8],
}

impl core::fmt::Debug for PromptReply<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PromptReply")
            .field("answer", &self.answer)
            .field("password_len", &self.password.len())
            .finish()
    }
}

impl PromptReply<'_> {
    fn check(&self) -> Result<(), Status> {
        match self.answer {
            ANSWER_CANCELLED if self.password.is_empty() => Ok(()),
            ANSWER_PASSWORD => Ok(()),
            _ => Err(BAD_MESSAGE),
        }
    }
}

impl<'a> Body<'a> for PromptReply<'a> {
    const ORDINAL: u32 = PROMPT;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.check()?;
        w.u8(self.answer)?;
        w.blob(self.password, PROMPT_PASSWORD_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let reply = PromptReply {
            answer: r.u8()?,
            password: r.blob(PROMPT_PASSWORD_MAX)?,
        };
        reply.check()?;
        Ok(reply)
    }
}

codec!(PromptReply<'a>);

/// A shutdown notice was scheduled.
pub const NOTICE_SCHEDULED: u8 = 1;
/// A reminder that it is coming.
pub const NOTICE_REMINDER: u8 = 2;
/// It was cancelled.
pub const NOTICE_CANCELLED: u8 = 3;
/// The system is going down now.
pub const NOTICE_GOING_DOWN: u8 = 4;

/// The longest [`Broadcast`] text, in bytes.
pub const BROADCAST_MAX: usize = 512;

/// A shutdown notice for `dispd` to show on every screen (shutdown spec §6.3): `kind` is one
/// of the `NOTICE_*` values, `action` a `power::ACTION_*` value, `deadline_ns` the monotonic
/// time the action happens at, `message` at most `power::MESSAGE_MAX` bytes. No reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Notice<'a> {
    pub kind: u8,
    pub action: u8,
    pub deadline_ns: u64,
    pub message: &'a str,
}

impl Notice<'_> {
    fn check(&self) -> Result<(), Status> {
        if !(NOTICE_SCHEDULED..=NOTICE_GOING_DOWN).contains(&self.kind) {
            return Err(BAD_MESSAGE);
        }
        crate::power::check_action(self.action)
    }
}

impl<'a> Body<'a> for Notice<'a> {
    const ORDINAL: u32 = NOTICE;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.check()?;
        w.u8(self.kind)?;
        w.u8(self.action)?;
        w.u64(self.deadline_ns)?;
        w.str8(self.message, crate::power::MESSAGE_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        let notice = Notice {
            kind: r.u8()?,
            action: r.u8()?,
            deadline_ns: r.u64()?,
            message: r.str8(crate::power::MESSAGE_MAX)?,
        };
        notice.check()?;
        Ok(notice)
    }
}

codec!(Notice<'a>);

/// Text for a `consoled` to print on its consoles (shutdown spec §6.3), at most
/// [`BROADCAST_MAX`] bytes. No reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Broadcast<'a> {
    pub text: &'a str,
}

impl<'a> Body<'a> for Broadcast<'a> {
    const ORDINAL: u32 = BROADCAST;

    fn write(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.str16(self.text, BROADCAST_MAX)
    }

    fn read(_: &Header, r: &mut Reader<'a>) -> Result<Self, Status> {
        Ok(Broadcast {
            text: r.str16(BROADCAST_MAX)?,
        })
    }
}

codec!(Broadcast<'a>);
