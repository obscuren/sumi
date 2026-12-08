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
//! [`BORROW`] and [`TAKE_BACK`] are the borrowing messages of plan 7c Task 7.
//!
//! **On the marks connection** (`/admin/display/marks`, which only `logind`'s and `privd`'s
//! views keep): [`SetMark`] and [`SetUser`] name a screen by its ticket, the 16 random bytes
//! [`Attached`] gave its program (plan 7c ruling H24); both are answered by a bare status
//! header, `NOT_FOUND` for a ticket no attached screen has.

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
/// Borrowing the whole screen (plan 7c Task 7).
pub const BORROW: u32 = 0x807;
/// Ending a borrow (plan 7c Task 7).
pub const TAKE_BACK: u32 = 0x808;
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
/// The longest user name [`SetUser`] carries, in bytes.
pub const USER_MAX: usize = 32;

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
