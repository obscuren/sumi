//! Single-client display endpoint. A mode binds one pixel VMO, and a
//! successful Present returns ownership of those pixels to the writer.
//! Stride is in pixels, including any padding. Rectangles exclude padding.
use crate::{
    BAD_MESSAGE, OK, Status,
    header::{HEADER_LEN, Header},
    screen::Rect,
};

#[cfg(feature = "scanout-tests")]
pub mod fault;
pub mod pool;

pub const SET_MODE: u32 = 0x4750_0001;
pub const PRESENT: u32 = SET_MODE + 1;
pub const CURSOR: u32 = SET_MODE + 2;
pub const MOVE: u32 = SET_MODE + 3;
pub const DISABLE: u32 = SET_MODE + 4;
pub const CAP_CURSOR: u32 = 1;
pub const CAP_MODE: u32 = 2;
pub const LEN: usize = HEADER_LEN + 16;
pub const BGRX: u32 = 2;
pub const RGBX: u32 = 134;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: u32,
}
impl Mode {
    pub fn bytes(self) -> Result<u64, Status> {
        if self.width == 0
            || self.height == 0
            || self.width > self.stride
            || self.stride > 4096
            || self.height > 2160
            || !matches!(self.format, BGRX | RGBX)
        {
            return Err(BAD_MESSAGE);
        }
        Ok(u64::from(self.height) * u64::from(self.stride) * 4)
    }
    pub fn full(self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            w: self.width,
            h: self.height,
        }
    }
    pub fn contains(self, r: Rect) -> bool {
        r.w != 0
            && r.h != 0
            && r.x.checked_add(r.w).is_some_and(|x| x <= self.width)
            && r.y.checked_add(r.h).is_some_and(|y| y <= self.height)
    }
    pub fn offset(self, r: Rect) -> Result<u64, Status> {
        self.bytes()?;
        if !self.contains(r) {
            return Err(BAD_MESSAGE);
        }
        Ok((u64::from(r.y) * u64::from(self.stride) + u64::from(r.x)) * 4)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    SetMode(Mode),
    Present(Rect),
    /// A 64x64 premultiplied BGRA image in a VMO.
    Cursor {
        x: u32,
        y: u32,
        hot_x: u32,
        hot_y: u32,
    },
    Move {
        x: u32,
        y: u32,
        visible: bool,
    },
    Disable,
}
impl Command {
    pub fn encode(self) -> Result<[u8; LEN], Status> {
        let (op, values) = match self {
            Self::SetMode(m) => (SET_MODE, [m.width, m.height, m.stride, m.format]),
            Self::Present(r) => (PRESENT, [r.x, r.y, r.w, r.h]),
            Self::Cursor { x, y, hot_x, hot_y } => (CURSOR, [x, y, hot_x, hot_y]),
            Self::Move { x, y, visible } => (MOVE, [x, y, u32::from(visible), 0]),
            Self::Disable => (DISABLE, [0; 4]),
        };
        let mut bytes = [0; LEN];
        Header::new(op).encode(&mut bytes)?;
        for (dst, n) in bytes[HEADER_LEN..]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(values)
        {
            dst.copy_from_slice(&n.to_le_bytes());
        }
        Self::decode(&bytes, self.handles())?;
        Ok(bytes)
    }
    pub fn handles(self) -> usize {
        usize::from(matches!(self, Self::SetMode(_) | Self::Cursor { .. }))
    }
    pub fn decode(msg: &[u8], handles: usize) -> Result<Self, Status> {
        let h = Header::decode(msg)?;
        if msg.len() != LEN || h.status != OK {
            return Err(BAD_MESSAGE);
        }
        let mut fields = [0; 4];
        for (slot, src) in fields.iter_mut().zip(msg[HEADER_LEN..].as_chunks::<4>().0) {
            *slot = u32::from_le_bytes(*src);
        }
        let [x, y, w, hgt] = fields;
        let command = match h.ordinal {
            SET_MODE => {
                let mode = Mode {
                    width: x,
                    height: y,
                    stride: w,
                    format: hgt,
                };
                mode.bytes()?;
                Self::SetMode(mode)
            }
            PRESENT
                if w > 0
                    && hgt > 0
                    && x.checked_add(w).is_some()
                    && y.checked_add(hgt).is_some() =>
            {
                Self::Present(Rect { x, y, w, h: hgt })
            }
            CURSOR if w < 64 && hgt < 64 => Self::Cursor {
                x,
                y,
                hot_x: w,
                hot_y: hgt,
            },
            MOVE if w <= 1 && hgt == 0 => Self::Move {
                x,
                y,
                visible: w == 1,
            },
            DISABLE if fields == [0; 4] => Self::Disable,
            _ => return Err(BAD_MESSAGE),
        };
        if command.handles() != handles {
            return Err(BAD_MESSAGE);
        }
        Ok(command)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    const MODE: Mode = Mode {
        width: 1920,
        height: 1200,
        stride: 2048,
        format: BGRX,
    };
    #[test]
    fn pitch_and_bounds() {
        let last = Rect {
            x: 1919,
            y: 1199,
            w: 1,
            h: 1,
        };
        assert_eq!(MODE.offset(last), Ok((1199 * 2048 + 1919) * 4));
        for r in [
            Rect { x: 1920, ..last },
            Rect { w: 2, ..last },
            Rect {
                y: u32::MAX,
                ..last
            },
            Rect { w: 0, ..last },
        ] {
            assert!(MODE.offset(r).is_err());
        }
        for m in [
            Mode {
                stride: 1280,
                ..MODE
            },
            Mode { format: 0, ..MODE },
            Mode { height: 0, ..MODE },
            Mode {
                stride: u32::MAX,
                ..MODE
            },
        ] {
            assert!(Command::SetMode(m).encode().is_err());
        }
    }
    #[test]
    fn messages_require_exact_shapes() {
        for c in [
            Command::SetMode(MODE),
            Command::Present(MODE.full()),
            Command::Cursor {
                x: 0,
                y: 0,
                hot_x: 63,
                hot_y: 42,
            },
            Command::Move {
                x: 2,
                y: 3,
                visible: true,
            },
            Command::Disable,
        ] {
            let bytes = c.encode().unwrap();
            assert_eq!(Command::decode(&bytes, c.handles()), Ok(c));
            assert!(Command::decode(&bytes, 1 - c.handles()).is_err());
            for n in 0..LEN {
                assert!(Command::decode(&bytes[..n], c.handles()).is_err());
            }
        }
        assert!(
            Command::Cursor {
                x: 0,
                y: 0,
                hot_x: 64,
                hot_y: 0
            }
            .encode()
            .is_err()
        );
    }
}
