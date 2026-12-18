//! Optional single-output protocol on the same exclusive scanout connection.
//! A V1 SetMode reply advertises CAP_POOL. Query and all subsequent requests
//! use nonzero, connection-local txids, with a header-only completion except
//! for Query. An Import is atomic. Submit transfers read ownership until its
//! completion. A Barrier reply proves the older device work has retired.
use super::{BAD_MESSAGE, Header, Mode, OK, Rect, Status};
use crate::header::{Reader, Writer};

pub const CAP_POOL: u32 = 4;
/// SetMode opt-in. Two packed u16 rectangles occupy the same space as
/// one legacy u32 rectangle. The reply still retires one read loan.
pub const CAP_PAIR: u32 = 8;
/// One completion after both transfer/flush and a matching visible move.
/// Does not grant cursor upload, hide, or mode-setting authority.
pub const CAP_POST: u32 = 16;
pub const SLOTS: usize = 2;
pub const LEN: usize = 64;
const QUERY: u32 = super::SET_MODE + 0x10;
const TEST: u32 = QUERY + 1;
const IMPORT: u32 = QUERY + 2;
const SUBMIT: u32 = QUERY + 3;
const BARRIER: u32 = QUERY + 4;
const RETIRE: u32 = QUERY + 5;
const PAIR: u32 = QUERY + 6;
const POST: u32 = QUERY + 7;
const VERSION: u32 = 1;

pub fn is_pool(ordinal: u32) -> bool {
    (QUERY..=POST).contains(&ordinal)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    Query,
    TestMode(Mode),
    Import {
        generation: u64,
        mode: Mode,
    },
    Submit {
        generation: u64,
        epoch: u64,
        submission: u64,
        slot: u8,
        damage: Rect,
    },
    Pair {
        generation: u64,
        epoch: u64,
        submission: u64,
        slot: u8,
        damage: [Rect; 2],
    },
    Post {
        generation: u64,
        epoch: u64,
        submission: u64,
        slot: u8,
        damage: [Rect; 2],
        x: u16,
        y: u16,
    },
    Barrier {
        generation: u64,
        epoch: u64,
    },
    Retire {
        generation: u64,
    },
}

fn write_mode(w: &mut Writer<'_>, m: Mode) -> Result<(), Status> {
    m.bytes()?;
    for v in [m.width, m.height, m.stride * 4, m.format] {
        w.u32(v)?;
    }
    Ok(())
}
fn read_mode(r: &mut Reader<'_>) -> Result<Mode, Status> {
    let mode = Mode {
        width: r.u32()?,
        height: r.u32()?,
        stride: r.u32()? / 4,
        format: r.u32()?,
    };
    mode.bytes()?;
    Ok(mode)
}
fn nonzero(n: u64) -> Result<u64, Status> {
    (n != 0).then_some(n).ok_or(BAD_MESSAGE)
}

impl Request {
    pub fn handles(self) -> usize {
        if matches!(self, Self::Import { .. }) {
            SLOTS
        } else {
            0
        }
    }
    pub fn ordinal(self) -> u32 {
        match self {
            Self::Query => QUERY,
            Self::TestMode(_) => TEST,
            Self::Import { .. } => IMPORT,
            Self::Submit { .. } => SUBMIT,
            Self::Pair { .. } => PAIR,
            Self::Post { .. } => POST,
            Self::Barrier { .. } => BARRIER,
            Self::Retire { .. } => RETIRE,
        }
    }
    pub fn encode(self, txid: u32) -> Result<[u8; LEN], Status> {
        if txid == 0 {
            return Err(BAD_MESSAGE);
        }
        let mut b = [0; LEN];
        let mut w = Writer::new(&mut b);
        w.header(&Header {
            txid,
            ..Header::new(self.ordinal())
        })?;
        w.u32(VERSION)?;
        match self {
            Self::Query => {}
            Self::TestMode(m) => write_mode(&mut w, m)?,
            Self::Import { generation, mode } => {
                if mode.width != mode.stride {
                    return Err(BAD_MESSAGE);
                }
                w.u64(nonzero(generation)?)?;
                write_mode(&mut w, mode)?;
                w.u64(mode.bytes()?)?;
                w.u32(SLOTS as u32)?;
            }
            Self::Submit {
                generation,
                epoch,
                submission,
                slot,
                damage: r,
            } => {
                if slot as usize >= SLOTS
                    || r.w == 0
                    || r.h == 0
                    || r.x.checked_add(r.w).is_none()
                    || r.y.checked_add(r.h).is_none()
                {
                    return Err(BAD_MESSAGE);
                }
                for n in [generation, epoch, submission] {
                    w.u64(nonzero(n)?)?;
                }
                for v in [slot as u32, r.x, r.y, r.w, r.h] {
                    w.u32(v)?;
                }
            }
            Self::Pair {
                generation,
                epoch,
                submission,
                slot,
                damage,
            }
            | Self::Post {
                generation,
                epoch,
                submission,
                slot,
                damage,
                ..
            } => {
                if slot as usize >= SLOTS {
                    return Err(BAD_MESSAGE);
                }
                for n in [generation, epoch, submission] {
                    w.u64(nonzero(n)?)?;
                }
                // Keep the 64-byte envelope. Bit 0 selects a slot, 1..16
                // and 16..31 hold the coordinates and bit 31 is reserved.
                let mut packed = u32::from(slot);
                if let Self::Post { x, y, .. } = self {
                    if x >= 0x8000 || y >= 0x8000 {
                        return Err(BAD_MESSAGE);
                    }
                    packed |= u32::from(x) << 1 | u32::from(y) << 16;
                }
                w.u32(packed)?;
                for r in damage {
                    if r.w == 0 || r.h == 0 {
                        return Err(BAD_MESSAGE);
                    }
                    for v in [r.x, r.y, r.w, r.h] {
                        w.u16(v.try_into().map_err(|_| BAD_MESSAGE)?)?;
                    }
                }
            }
            Self::Barrier { generation, epoch } => {
                w.u64(nonzero(generation)?)?;
                w.u64(nonzero(epoch)?)?;
            }
            Self::Retire { generation } => w.u64(nonzero(generation)?)?,
        }
        Ok(b)
    }
    pub fn decode(msg: &[u8], handles: usize) -> Result<Self, Status> {
        if msg.len() != LEN {
            return Err(BAD_MESSAGE);
        }
        let mut r = Reader::new(msg);
        let h = r.header()?;
        if r.u32()? != VERSION {
            return Err(BAD_MESSAGE);
        }
        let req = match h.ordinal {
            QUERY => Self::Query,
            TEST => Self::TestMode(read_mode(&mut r)?),
            IMPORT => Self::Import {
                generation: r.u64()?,
                mode: read_mode(&mut r)?,
            },
            SUBMIT => Self::Submit {
                generation: r.u64()?,
                epoch: r.u64()?,
                submission: r.u64()?,
                slot: r.u32()?.try_into().map_err(|_| BAD_MESSAGE)?,
                damage: Rect {
                    x: r.u32()?,
                    y: r.u32()?,
                    w: r.u32()?,
                    h: r.u32()?,
                },
            },
            PAIR | POST => {
                let generation = r.u64()?;
                let epoch = r.u64()?;
                let submission = r.u64()?;
                let packed = r.u32()?;
                let slot = (packed & 1) as u8;
                let mut rect = || -> Result<Rect, Status> {
                    Ok(Rect {
                        x: r.u16()?.into(),
                        y: r.u16()?.into(),
                        w: r.u16()?.into(),
                        h: r.u16()?.into(),
                    })
                };
                let damage = [rect()?, rect()?];
                if h.ordinal == POST {
                    Self::Post {
                        generation,
                        epoch,
                        submission,
                        slot,
                        damage,
                        x: ((packed >> 1) & 0x7fff) as u16,
                        y: (packed >> 16) as u16,
                    }
                } else {
                    Self::Pair {
                        generation,
                        epoch,
                        submission,
                        slot,
                        damage,
                    }
                }
            }
            BARRIER => Self::Barrier {
                generation: r.u64()?,
                epoch: r.u64()?,
            },
            RETIRE => Self::Retire {
                generation: r.u64()?,
            },
            _ => return Err(BAD_MESSAGE),
        };
        // One canonical encoding also checks header flags, byte-pitch
        // narrowing, negotiated slot count, backing size and all padding.
        if req.handles() != handles || req.encode(h.txid)? != msg {
            return Err(BAD_MESSAGE);
        }
        Ok(req)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    pub mode: Mode,
}
impl Caps {
    pub fn new(mode: Mode) -> Self {
        Self { mode }
    }
    pub fn encode(self, header: &Header) -> Result<[u8; LEN], Status> {
        if header.ordinal != QUERY || header.txid == 0 || header.flags != 0 || header.status != OK {
            return Err(BAD_MESSAGE);
        }
        let mut b = [0; LEN];
        let mut w = Writer::new(&mut b);
        w.header(header)?;
        w.u32(VERSION)?;
        write_mode(&mut w, self.mode)?;
        // One output, two tight linear slots, one in-flight request, one
        // damage rectangle, 4-byte alignment, 64px cursor, unknown refresh.
        for n in [1, SLOTS as u32, 1, 1, 4, 64, 0] {
            w.u32(n)?;
        }
        Ok(b)
    }
    pub fn decode(msg: &[u8], txid: u32) -> Result<Self, Status> {
        if msg.len() != LEN {
            return Err(BAD_MESSAGE);
        }
        let mut r = Reader::new(msg);
        let h = r.header()?;
        if h.txid != txid || r.u32()? != VERSION {
            return Err(BAD_MESSAGE);
        }
        let caps = Self::new(read_mode(&mut r)?);
        if caps.encode(&h)? != msg {
            return Err(BAD_MESSAGE);
        }
        Ok(caps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const MODE: Mode = Mode {
        width: 1920,
        height: 1200,
        stride: 1920,
        format: crate::scanout::BGRX,
    };
    #[test]
    fn pair_rejects_truncation_empty_extents_and_unknown_slots() {
        let pair = |r, slot| Request::Pair {
            generation: 10,
            epoch: 2,
            submission: 3,
            slot,
            damage: [MODE.full(), r],
        };
        for r in [
            Rect::default(),
            Rect {
                x: 65536,
                ..MODE.full()
            },
            Rect {
                w: 65536,
                ..MODE.full()
            },
            Rect {
                h: 0,
                ..MODE.full()
            },
        ] {
            assert!(pair(r, 0).encode(1).is_err());
        }
        assert!(pair(MODE.full(), 2).encode(1).is_err());
        assert!(is_pool(pair(MODE.full(), 1).ordinal()));
        let post = |x, y| Request::Post {
            generation: 1,
            epoch: 1,
            submission: 1,
            slot: 1,
            x,
            y,
            damage: [MODE.full(); 2],
        };
        assert!(post(32768, 1).encode(1).is_err());
        assert!(post(0, 32768).encode(1).is_err());
        let mut bad = post(0, 0).encode(1).unwrap();
        bad[47] |= 128;
        assert!(Request::decode(&bad, 0).is_err());
    }

    #[test]
    fn exact_records_and_required_rights() {
        for req in [
            Request::Query,
            Request::TestMode(Mode {
                stride: 2048,
                ..MODE
            }),
            Request::Import {
                generation: 10,
                mode: MODE,
            },
            Request::Post {
                generation: 10,
                epoch: 2,
                submission: 3,
                slot: 1,
                x: 32767,
                y: 1934,
                damage: [MODE.full(); 2],
            },
            Request::Pair {
                generation: 10,
                epoch: 2,
                submission: 3,
                slot: 1,
                damage: [
                    MODE.full(),
                    Rect {
                        x: 300,
                        y: 4,
                        w: 15,
                        h: 20,
                    },
                ],
            },
            Request::Submit {
                generation: 10,
                epoch: 2,
                submission: 3,
                slot: 1,
                damage: MODE.full(),
            },
            Request::Barrier {
                generation: 10,
                epoch: 3,
            },
            Request::Retire { generation: 10 },
        ] {
            let b = req.encode(9).unwrap();
            assert_eq!(Request::decode(&b, req.handles()), Ok(req));
            assert!(req.encode(0).is_err());
            for n in 0..LEN {
                assert!(Request::decode(&b[..n], req.handles()).is_err());
            }
            for h in 0..4 {
                if h != req.handles() {
                    assert!(Request::decode(&b, h).is_err());
                }
            }
            for i in [8, 12, 16, 19] {
                let mut bad = b;
                bad[i] ^= 1;
                assert!(Request::decode(&bad, req.handles()).is_err());
            }
        }
        let mut import = Request::Import {
            generation: 1,
            mode: MODE,
        }
        .encode(1)
        .unwrap();
        for i in [36, 44, 52, 63] {
            import[i] ^= 1;
            assert!(Request::decode(&import, 2).is_err());
            import[i] ^= 1;
        }
        assert!(
            Request::Barrier {
                generation: 2,
                epoch: 0
            }
            .encode(1)
            .is_err()
        );
        assert!(
            Request::Submit {
                generation: 1,
                epoch: 2,
                submission: 3,
                slot: 2,
                damage: MODE.full()
            }
            .encode(1)
            .is_err()
        );
    }
    #[test]
    fn capability_echo_requires_exact_version_shape_and_limits() {
        let h = Header::decode(&Request::Query.encode(12).unwrap()).unwrap();
        let caps = Caps::new(MODE);
        let b = caps.encode(&h).unwrap();
        assert_eq!(Caps::decode(&b, 12), Ok(caps));
        assert!(Caps::decode(&b, 13).is_err());
        for i in 0..LEN {
            assert!(Caps::decode(&b[..i], 12).is_err());
        }
        for i in [4, 8, 12, 16, 28, 36, 40, 44, 48, 52, 56, 60] {
            let mut bad = b;
            bad[i] ^= 1;
            assert!(Caps::decode(&bad, 12).is_err());
        }
    }
}
