//! Experimental 9.2 wire contract. The seat uses a private, revocable
//! channel. Application sessions use a separate endpoint per surface.
//! Like other protocols, call() sets txid after encoding.
use crate::header::{Body, Reader, Writer, codec};
use crate::screen::{Damage, Input, MAX_INPUTS, mods};
use crate::{BAD_MESSAGE, Header, OK, Status};
use alloc::{string::String, vec::Vec};

fn require(ok: bool) -> Result<(), Status> {
    if ok { Ok(()) } else { Err(BAD_MESSAGE) }
}

trait Field: Sized {
    fn put(&self, w: &mut Writer<'_>) -> Result<(), Status>;
    fn get(r: &mut Reader<'_>) -> Result<Self, Status>;
}
macro_rules! number {
    ($t:ident) => {
        impl Field for $t {
            fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
                w.$t(*self)
            }
            fn get(r: &mut Reader<'_>) -> Result<Self, Status> {
                r.$t()
            }
        }
    };
}
number!(u8);
number!(u16);
number!(u32);
number!(u64);
impl Field for bool {
    fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.u8(u8::from(*self))
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, Status> {
        match r.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(BAD_MESSAGE),
        }
    }
}
impl Field for String {
    fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        w.str16(self, MAX_TITLE_BYTES)
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, Status> {
        Ok(r.str16(MAX_TITLE_BYTES)?.into())
    }
}
impl Field for Damage {
    fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.write(w)
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, Status> {
        Damage::read(&Header::new(crate::screen::DAMAGE), r)
    }
}
impl Field for Input {
    fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        self.write(w)
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, Status> {
        Input::read(&Header::new(crate::screen::INPUT), r)
    }
}

/// A key has no position. Motion and buttons include local signed coordinates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalInput {
    pub time_ns: u64,
    pub kind: u16,
    pub code: u16,
    pub value: i32,
    pub mods: u16,
    pub position: Option<(i32, i32)>,
}
pub const KEY: u16 = 1;
pub const MOTION: u16 = 2;
pub const BUTTON: u16 = 3;

impl LocalInput {
    /// Clear both dead-key state and visible preedit before dispatching
    /// a possible responder change. A popup may activate on button release.
    pub fn ends_composition(&self) -> bool {
        use crate::screen::mods::SHIFT;
        match (self.kind, self.code, self.value) {
            (BUTTON, 1 | 2, _) => true,
            // Enter, Tab, Menu and Shift+F10.
            (KEY, 0x28 | 0x2b | 0x65, 1) => true,
            (KEY, 0x43, 1) => self.mods & SHIFT != 0,
            _ => false,
        }
    }
}

impl Field for Vec<LocalInput> {
    fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        require((1..=MAX_INPUTS).contains(&self.len()))?;
        w.u8(self.len() as u8)?;
        for e in self {
            require(e.mods & !mods::ALL == 0)?;
            w.u64(e.time_ns)?;
            w.u16(e.kind)?;
            w.u16(e.code)?;
            w.i32(e.value)?;
            w.u16(e.mods)?;
            match (e.kind, e.position) {
                (KEY, None) => (),
                (MOTION | BUTTON, Some((x, y))) => {
                    w.i32(x)?;
                    w.i32(y)?;
                }
                _ => return Err(BAD_MESSAGE),
            }
        }
        Ok(())
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, Status> {
        let count = usize::from(r.u8()?);
        require((1..=MAX_INPUTS).contains(&count))?;
        let mut events = Vec::with_capacity(count);
        for _ in 0..count {
            let time_ns = r.u64()?;
            let kind = r.u16()?;
            let code = r.u16()?;
            let value = r.i32()?;
            let mods = r.u16()?;
            require(mods & !mods::ALL == 0)?;
            let position = match kind {
                KEY => None,
                MOTION | BUTTON => Some((r.i32()?, r.i32()?)),
                _ => return Err(BAD_MESSAGE),
            };
            events.push(LocalInput {
                time_ns,
                kind,
                code,
                value,
                mods,
                position,
            });
        }
        Ok(events)
    }
}

// One declaration gives both codecs the same field order and validation.
// Handles are checked at the transport, before adopting any object.
macro_rules! message {
    ($name:ident, $ordinal:expr, $event:expr, $handles:expr,
        { $($field:ident : $ty:ty),* }, $v:ident => $valid:expr) => {
        #[derive(Clone, Debug, PartialEq, Eq)]
        pub struct $name { $(pub $field: $ty),* }

        impl $name {
            pub const HANDLES: usize = $handles;
            pub const OP: u32 = $ordinal;

            fn validate(&self) -> Result<(), Status> {
                let $v = self;
                require($valid)
            }
        }

        impl<'a> Body<'a> for $name {
            const ORDINAL: u32 = $ordinal;

            fn write(&self, _w: &mut Writer<'_>) -> Result<(), Status> {
                self.validate()?;
                $(self.$field.put(_w)?;)*
                Ok(())
            }

            fn read(h: &Header, _r: &mut Reader<'a>) -> Result<Self, Status> {
                require(h.status == OK && (h.txid == 0) == $event)?;
                let msg = Self { $($field: <$ty>::get(_r)?),* };
                msg.validate()?;
                Ok(msg)
            }
        }
        codec!($name);
    };
}

fn valid_size(w: u32, h: u32) -> bool {
    w != 0
        && h != 0
        && w.checked_mul(4)
            .and_then(|row| u64::from(row).checked_mul(u64::from(h)))
            .is_some()
}
pub fn contained(d: &Damage, width: u32, height: u32) -> bool {
    (1..=crate::screen::MAX_RECTS).contains(&d.rects.len())
        && d.rects.iter().all(|r| {
            valid_size(r.w, r.h)
                && r.x.checked_add(r.w).is_some_and(|x| x <= width)
                && r.y.checked_add(r.h).is_some_and(|y| y <= height)
        })
}

message!(AttachDesktop, 0x840, false, 1, {}, _v => true);
message!(AttachedDesktop, 0x840, false, 2, {
    generation: u64, width: u32, height: u32, stride: u32, red_shift: u8,
    green_shift: u8, blue_shift: u8
}, v => v.generation != 0
    && v.width > 0
    && v.stride >= v.width
    && valid_size(v.stride, v.height)
    && [v.red_shift, v.green_shift, v.blue_shift].iter().all(|s| matches!(s, 0 | 8 | 16 | 24))
    && v.red_shift != v.green_shift
    && v.red_shift != v.blue_shift
    && v.green_shift != v.blue_shift);
pub mod seat;
pub mod watch;
message!(SeatState, 0x841, true, 0, {
    epoch: u64, foreground: bool, enabled: bool, watch:Option<watch::Watch>
}, v => v.epoch != 0 && (!v.enabled || v.foreground) && (v.enabled || v.watch.is_none()));
message!(SeatInput, 0x842, true, 0, { epoch: u64, input: Input }, v => v.epoch != 0);
message!(SeatDamage, 0x843, true, 0, {
    epoch: u64, submission: u64, damage: Damage
}, v => v.epoch != 0
    && v.submission != 0
    && contained(&v.damage, u32::MAX, u32::MAX));
message!(SeatShown, 0x844, true, 0, {
    submission: u64, presented: bool, time_ns: u64
}, v => v.submission != 0 && v.presented == (v.time_ns != 0));

pub mod admission;
pub mod desktop;
pub mod direct;
pub mod fixture;
pub mod listing;
pub mod placement;
pub mod starting;

pub const MAJOR: u16 = 1;
pub const MINOR: u16 = 0;
pub const FEATURE_ALPHA: u64 = 1;
pub const FEATURE_POLICY: u64 = 2;
pub const FEATURES: u64 = FEATURE_ALPHA
    | FEATURE_POLICY
    | FEATURE_FAMILY
    | FEATURE_SHAPE
    | FEATURE_ACTIVITY
    | FEATURE_FULLSCREEN
    | FEATURE_INPUT
    | desktop::FEATURE_DESKTOP
    | desktop::FEATURE_WORKSPACE
    | watch::FEATURE_WATCH
    | FEATURE_ORDERED
    | FEATURE_TITLE;

/// Replace the surface caption on its next image publication.
pub const FEATURE_TITLE: u64 = 2048;
pub const MAX_TITLE_BYTES: usize = 128;
pub fn title_char(c: char) -> bool {
    !c.is_control()
        && !matches!(c, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}
message!(SetTitle,0x1226,false,0,{title:String},v=>v.title.chars().all(title_char));
pub const FEATURE_FULLSCREEN: u64 = 32;
message!(RequestFullscreen,0x1212,false,0,{enabled:bool},_v=>true);

// Child creation is sent on the launch session and returns a fresh
// surface endpoint. Child IDs and transaction IDs are never authority.
pub const DIALOG: u8 = 2;
pub const HELPER: u8 = 3;
pub const POPUP: u8 = 4;
pub const TOOLTIP: u8 = 5;
pub const DESKTOP_LAYER: u8 = 6;
pub const OVERLAY: u8 = 7;
pub const PANEL: u8 = 8;
pub const TRAY_ITEM: u8 = 9;
pub const FEATURE_FAMILY: u64 = 4;
pub const CHILD_WIDTH: u32 = 480;
pub const CHILD_HEIGHT: u32 = 300;
message!(CreateChild,0x120f,false,0,{
 parent:u64,role:u8,modal:bool,x:u32,y:u32,width:u32,height:u32,title:String
},v=>v.parent!=0 && (DIALOG..=TOOLTIP).contains(&v.role)
 && (!v.modal||v.role==DIALOG)
 && (160..=CHILD_WIDTH).contains(&v.width)
 && (100..=CHILD_HEIGHT).contains(&v.height));
message!(ChildCreated,0x120f,false,1,{surface:u64},v=>v.surface!=0);

pub const MAX_WIDTH: u32 = 1920;
pub const MAX_HEIGHT: u32 = 1200;
pub const MAXIMIZED: u8 = 2;
pub const SNAP_LEFT: u8 = 3;
pub const SNAP_RIGHT: u8 = 4;
pub const FULLSCREEN: u8 = 5;
pub const MINIMIZED: u8 = 6;
pub fn image_limit(features: u64) -> (u32, u32) {
    if features & FEATURE_POLICY != 0 {
        (MAX_WIDTH, MAX_HEIGHT)
    } else {
        (800, 600)
    }
}
impl Configure {
    pub fn buffer_size(&self, w: &Welcome) -> Result<(u32, u32), Status> {
        require(matches!(self.scale, 1 | 2) && (NORMAL..=MINIMIZED).contains(&self.state))?;
        require(w.features & FEATURE_POLICY != 0 || (self.scale == 1 && self.state == NORMAL))?;
        let (mw, mh) = image_limit(w.features);
        let mul = |n: u32, cap: u32| {
            n.checked_mul(self.scale.into())
                .filter(|v| *v != 0 && *v <= cap)
                .ok_or(BAD_MESSAGE)
        };
        Ok((
            mul(self.width, mw.min(w.max_width))?,
            mul(self.height, mh.min(w.max_height))?,
        ))
    }
}
pub const ARGB8888: u8 = 2;
pub const RIGHTS: u64 = 1; // create one ordinary surface
pub const NORMAL: u8 = 1;
pub const XRGB8888: u8 = 1;

message!(Hello, 0x1200, false, 0, { major: u16, minor: u16, features: u64 }, _v => true);
message!(Welcome, 0x1200, false, 0, {
    major: u16, minor: u16, features: u64, rights: u64, generation: u64,
    max_width: u32, max_height: u32, max_buffers: u8
}, v => v.major == MAJOR
    && v.minor == MINOR
    && v.features & !FEATURES == 0
    && v.rights == RIGHTS
    && v.generation != 0
    && valid_size(v.max_width, v.max_height)
    && (1..=2).contains(&v.max_buffers));
message!(CreateSurface, 0x1201, false, 0, {
    role: u8, width: u32, height: u32, title: String
}, v => v.role == NORMAL && valid_size(v.width, v.height));
message!(Created, 0x1201, false, 1, { surface: u64 }, v => v.surface != 0);
message!(Configure, 0x1202, true, 0, {
    serial: u64, width: u32, height: u32, scale: u8, state: u8
}, v => v.serial != 0
    && valid_size(v.width, v.height)
    && matches!(v.scale,1|2)
    && (NORMAL..=MINIMIZED).contains(&v.state));
message!(RegisterBuffer, 0x1203, false, 1, {
    width: u32, height: u32, format: u8
}, v => valid_size(v.width, v.height) && matches!(v.format,XRGB8888|ARGB8888));
message!(Registered, 0x1203, false, 1, {
    buffer: u64, stride_bytes: u32
}, v => v.buffer != 0 && v.stride_bytes != 0 && v.stride_bytes.is_multiple_of(4));
message!(Commit, 0x1204, false, 0, {
    buffer: u64, serial: u64, commit: u64, damage: Damage
}, v => v.buffer != 0
    && v.serial != 0
    && v.commit != 0
    && contained(&v.damage, u32::MAX, u32::MAX));
message!(Released, 0x1205, true, 0, { buffer: u64, commit: u64 }, v => v.buffer != 0 && v.commit != 0);
message!(FrameDone, 0x1206, true, 0, {
    commit: u64, time_ns: u64
}, v => v.commit != 0 && v.time_ns != 0);
pub const HIDDEN: u8 = 1;
pub const RECONFIGURED: u8 = 2;
pub const COPY_FAILED: u8 = 3;
message!(Discarded, 0x1207, true, 0, {
    commit: u64, reason: u8
}, v => v.commit != 0 && matches!(v.reason, HIDDEN | RECONFIGURED | COPY_FAILED));
message!(Unregister, 0x1208, false, 0, { buffer: u64 }, v => v.buffer != 0);
message!(Destroy, 0x1209, false, 0, {}, _v => true);
// The first one always says false. True comes with the first frame at the earliest: a window
// has to draw before it can have the keys. Who waits for them before it draws waits for ever.
message!(Focus, 0x120a, true, 0, { focused: bool, reset: bool, epoch: u64 }, v => v.epoch != 0);
message!(WindowInput, 0x120b, true, 0, { epoch: u64, events: Vec<LocalInput> }, v => v.epoch != 0);
message!(CloseRequested, 0x120c, true, 0, {}, _v => true);
message!(RequestFrame, 0x120d, false, 0, {}, _v => true);
message!(Redraw, 0x120e, true, 0, {}, _v => true);

impl Hello {
    pub fn negotiate(&self, generation: u64) -> Result<Welcome, Status> {
        if self.major != MAJOR {
            return Err(crate::UNSUPPORTED);
        }
        require(generation != 0)?;
        Ok(Welcome {
            major: MAJOR,
            minor: MINOR,
            features: self.features
                & FEATURES
                & if self.features & FEATURE_INPUT == 0 {
                    !FEATURE_ORDERED
                } else {
                    u64::MAX
                }
                & if self.features & FEATURE_POLICY == 0 {
                    !FEATURE_FULLSCREEN
                } else {
                    u64::MAX
                },
            rights: RIGHTS,
            generation,
            max_width: image_limit(self.features).0,
            max_height: image_limit(self.features).1,
            max_buffers: 2,
        })
    }
}

// The input mask is independent of buffer alpha and in content-local
// coordinates. Empty explicit masks pass all content clicks through.
impl Field for Vec<crate::screen::Rect> {
    fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        require(self.len() <= 4)?;
        w.u8(self.len() as u8)?;
        for r in self {
            w.u32(r.x)?;
            w.u32(r.y)?;
            w.u32(r.w)?;
            w.u32(r.h)?;
        }
        Ok(())
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, Status> {
        let n = r.u8()?;
        require(n <= 4)?;
        (0..n)
            .map(|_| {
                Ok(crate::screen::Rect {
                    x: r.u32()?,
                    y: r.u32()?,
                    w: r.u32()?,
                    h: r.u32()?,
                })
            })
            .collect()
    }
}
pub const FEATURE_SHAPE: u64 = 8;
message!(SetShape,0x1210,false,0,{
 bare:bool,whole:bool,regions:Vec<crate::screen::Rect>
},v=>(!v.whole||v.regions.is_empty()) && v.regions.len()<=4 && v.regions.iter().all(|r|r.w>0 && r.h>0 && r.x.checked_add(r.w).is_some() && r.y.checked_add(r.h).is_some()));
pub const FEATURE_ACTIVITY: u64 = 16;
pub const VISIBLE: u8 = 1;
pub const OBSCURED: u8 = 2;
pub const OFF_DESK: u8 = 3;
message!(Activity,0x1211,true,0,{
 generation:u64,serial:u64,main:u64,key:u64,child:u64,main_visibility:u8,child_visibility:u8
},v=>v.coherent());
impl Activity {
    pub fn coherent(&self) -> bool {
        self.generation != 0
            && self.serial != 0
            && self.main != 0
            && self.child != self.main
            && (VISIBLE..=OFF_DESK).contains(&self.main_visibility)
            && (VISIBLE..=OFF_DESK).contains(&self.child_visibility)
            && (self.child != 0 || self.child_visibility == OFF_DESK)
            && (self.key == 0
                || (self.key == self.main && self.main_visibility != OFF_DESK)
                || (self.key == self.child && self.child_visibility != OFF_DESK))
    }
}

/// Text edits refer to earlier physical events by zero-based batch index.
/// Receiving a physical key alone never authorises text insertion.
pub const FEATURE_INPUT: u64 = 64;
/// When a batch contains edits, deliver the keys and edits atomically.
/// Terminals need to preserve the order of Enter relative to typed text.
pub const FEATURE_ORDERED: u64 = 1024;
pub const PREEDIT: u8 = 1;
pub const COMMIT_TEXT: u8 = 2;
pub const CANCEL_TEXT: u8 = 3;
pub const FREE_POINTER: u8 = 0;
pub const CONFINED: u8 = 1;
pub const RELATIVE: u8 = 2;
pub const SCROLL: u16 = 2;
pub const ENTER: u16 = 3;
pub const LEAVE: u16 = 4;
pub const RELATIVE_X: u16 = 5;
pub const RELATIVE_Y: u16 = 6;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub index: u8,
    pub kind: u8,
    pub text: String,
}
const LETTERS: &str = "aeiouAEIOU";
const ACUTE: &str = "áéíóúÁÉÍÓÚ";
const GRAVE: &str = "àèìòùÀÈÌÒÙ";

/// What a dead key and the letter after it give together. A Space gives the accent alone, and a
/// letter that has none with this accent comes after it.
pub fn accented(accent: char, letter: char) -> String {
    let whole = if accent == '´' { ACUTE } else { GRAVE };
    let at = LETTERS.chars().position(|c| c == letter);
    match at.and_then(|i| whole.chars().nth(i)) {
        Some(c) => c.into(),
        None if letter == ' ' => accent.into(),
        None => String::from_iter([accent, letter]),
    }
}
/// The letter alone, of a text that [`accented`] made.
pub fn unaccented(text: &str) -> String {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some('´' | '`'), letter) => letter.unwrap_or(' ').into(),
        (Some(c), None) => [ACUTE, GRAVE]
            .iter()
            .find_map(|all| all.chars().position(|a| a == c))
            .and_then(|i| LETTERS.chars().nth(i))
            .unwrap_or(c)
            .into(),
        _ => text.into(),
    }
}
impl Field for Vec<Edit> {
    fn put(&self, w: &mut Writer<'_>) -> Result<(), Status> {
        require(!self.is_empty() && self.len() <= MAX_INPUTS)?;
        w.u8(self.len() as u8)?;
        for item in self {
            w.u8(item.index)?;
            w.u8(item.kind)?;
            w.str16(&item.text, 16)?;
        }
        Ok(())
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, Status> {
        let n = r.u8()?;
        require((1..=MAX_INPUTS).contains(&usize::from(n)))?;
        (0..n)
            .map(|_| {
                Ok(Edit {
                    index: r.u8()?,
                    kind: r.u8()?,
                    text: r.str16(16)?.into(),
                })
            })
            .collect()
    }
}
// A window can ask before it has the input. It gets text only while it has it.
message!(SetTextInput,0x1213,false,0,{enabled:bool},_v=>true);
fn valid_edits(edits: &[Edit]) -> bool {
    edits.windows(2).all(|p| p[0].index < p[1].index)
        && edits.iter().all(|e| {
            usize::from(e.index) < MAX_INPUTS
                && match e.kind {
                    PREEDIT | COMMIT_TEXT => {
                        !e.text.is_empty() && !e.text.chars().any(char::is_control)
                    }
                    CANCEL_TEXT => e.text.is_empty(),
                    _ => false,
                }
        })
}
message!(TextInput,0x1214,true,0,{epoch:u64,edits:Vec<Edit>},v=>v.epoch!=0 && valid_edits(&v.edits));
message!(OrderedInput,0x1225,true,0,{epoch:u64,events:Vec<LocalInput>,edits:Vec<Edit>},v=>
 v.epoch!=0 && valid_edits(&v.edits) && v.edits.iter().all(|e|
 v.events.get(usize::from(e.index)).is_some_and(|k|k.kind==KEY && matches!(k.value,1|2))));
message!(SetPointer,0x1215,false,0,{mode:u8},v=>v.mode<=RELATIVE);
message!(PointerMode,0x1216,true,0,{mode:u8},v=>v.mode<=RELATIVE);
message!(Gesture,0x1217,true,0,{epoch:u64,serial:u64,expires:u64},v=>v.epoch!=0&&v.serial!=0&&v.expires!=0);
message!(Activate,0x1218,false,0,{epoch:u64,serial:u64,target:u64},v=>v.epoch!=0&&v.serial!=0&&v.target!=0);

#[cfg(test)]
mod tests;
