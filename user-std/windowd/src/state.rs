//! Connection-scoped surface state. A seat submission, a lease and a
//! commit have distinct lifetimes. No kernel objects in the transition rules.
use sumi_proto::{BAD_MESSAGE, BUSY, NO_SPACE, NOT_FOUND, Status, screen::Rect, window::*};

pub(crate) const MAX_PANEL_HEIGHT: u32 = 96;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Geometry {
    pub content: Rect,
    pub mode: u8,
    pub mask: Mask,
    pub bare: bool,
    pub role: u8,
    /// Set only for a keyboard launcher by budget::initial.
    pub launcher: bool,
    pub policy: bool,
    pub relative: Option<crate::family::Relative>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Desk,
    Title,
    Border,
    Close,
    Maximize,
    Restore,
    Minimize,
    SuperResize,
    Content,
}

impl Geometry {
    pub fn new(screen: (u32, u32), width: u32, height: u32) -> Result<Self, Status> {
        Self::initial(screen, width, height, 0)
    }
    pub(crate) fn initial(
        screen: (u32, u32),
        width: u32,
        height: u32,
        features: u64,
    ) -> Result<Self, Status> {
        let (w, h) = screen;
        if w < 168 || h < 132 {
            return Err(NO_SPACE);
        }
        let (mw, mh) = image_limit(features);
        // Initial creation can precede panel admission. Reserve its maximum
        // height on policy desktops. Cascade applies the actual bottom edge
        // at publication. Legacy and child geometry keep the original caps.
        let margin = if features & FEATURE_POLICY != 0 {
            MAX_PANEL_HEIGHT.min(h - 132)
        } else {
            0
        };
        let cw = width.clamp(160, mw.min(w - 8));
        let ch = height.clamp(100, mh.min(h - 32 - margin));
        Ok(Self {
            mode: NORMAL,
            mask: Mask::default(),
            bare: false,
            role: 0,
            launcher: false,
            policy: false,
            relative: None,
            content: Rect {
                x: 96.min(w - cw - 8) + 4,
                y: 80.min(h - ch - 32) + 28,
                w: cw,
                h: ch,
            },
        })
    }
    pub fn outer(self) -> Rect {
        let r = self.content;
        if self.bare || self.mode == FULLSCREEN {
            return r;
        }
        Rect {
            x: r.x - 4,
            y: r.y - 28,
            w: r.w + 8,
            h: r.h + 32,
        }
    }
    // Child windows and shell surfaces have no independent workspace entry.
    pub(crate) fn frame_buttons(self) -> u32 {
        if self.relative.is_some() || self.role != 0 {
            1
        } else if self.policy {
            3
        } else {
            2
        }
    }
    pub fn hit(self, x: u32, y: u32) -> Hit {
        let r = self.outer();
        let (x, y) = (x.wrapping_sub(r.x), y.wrapping_sub(r.y));
        if x >= r.w
            || y >= r.h
            || (matches!(
                self.role,
                sumi_proto::window::desktop::TRAY | sumi_proto::window::desktop::OVERLAY
            ) && !self.mask.accepts(x, y))
        {
            Hit::Desk
        } else if self.bare || self.mode == FULLSCREEN {
            Hit::Content
        } else if x < 4 || x >= r.w - 4 || y < 4 || y >= r.h - 4 {
            Hit::Border
        } else if y < 28 {
            let right = r.w - x - 1;
            if (7..25).contains(&y) && right >= 7 {
                let slot = (right - 7) / 20;
                if slot < self.frame_buttons() && (right - 7) % 20 < 18 {
                    return match slot {
                        0 => Hit::Close,
                        1 if self.policy && self.mode == MAXIMIZED => Hit::Restore,
                        1 if self.policy => Hit::Maximize,
                        _ => Hit::Minimize,
                    };
                }
            }
            Hit::Title
        } else {
            Hit::Content
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Image {
    pub surface: u64,
    pub commit: u64,
    pub geometry: Geometry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Reading,
    Ready,
    // At most one entry per unresolved presentation. Zero means free.
    Submitted([u64; sumi_graphics::present::MAX_SLOTS]),
}
#[derive(Clone, Copy, Debug)]
pub struct Pending {
    pub buffer: u64,
    pub commit: u64,
    pub epoch: u64,
    pub phase: Phase,
}

pub struct Surface<H> {
    pub id: u64,
    pub geometry: Geometry,
    pub serial: u64,
    buffers: Vec<(u64, H, u32, u32, u8)>,
    features: u64,
    last_buffer: u64,
    last_commit: u64,
    pub pending: Option<Pending>,
}
impl<H> Surface<H> {
    pub fn new(id: u64, geometry: Geometry) -> Self {
        Self::negotiated(id, geometry, 0)
    }
    pub fn negotiated(id: u64, geometry: Geometry, features: u64) -> Self {
        Self {
            features,
            id,
            geometry,
            serial: 1,
            buffers: Vec::new(),
            last_buffer: 0,
            last_commit: 0,
            pending: None,
        }
    }
    pub fn buffer_usage(&self) -> (usize, u64) {
        (
            self.buffers.len(),
            self.buffers
                .iter()
                .map(|(_, _, w, h, _)| (u64::from(*w) * u64::from(*h) * 4).div_ceil(4096))
                .sum(),
        )
    }
    /// Whether the client holds a buffer for the size its window has now.
    pub fn drawable(&self) -> bool {
        let r = self.geometry.content;
        self.buffers
            .iter()
            .any(|(_, _, w, h, _)| (*w, *h) == (r.w, r.h))
    }
    pub fn register(
        &mut self,
        req: &RegisterBuffer,
        make: impl FnOnce(u64) -> Result<H, Status>,
    ) -> Result<Registered, Status> {
        let r = self.geometry.content;
        if (req.format != XRGB8888
            && !(req.format == ARGB8888 && self.features & FEATURE_ALPHA != 0))
            || (req.width, req.height) != (r.w, r.h)
            || r.w > image_limit(self.features).0
            || r.h > image_limit(self.features).1
        {
            return Err(BAD_MESSAGE);
        }
        // Two current-size buffers. A previous configure may retain one more.
        if self.buffers.len() >= 3
            || self
                .buffers
                .iter()
                .filter(|(_, _, w, h, _)| (*w, *h) == (r.w, r.h))
                .count()
                >= 2
        {
            return Err(NO_SPACE);
        }
        let buffer = self.last_buffer.checked_add(1).ok_or(NO_SPACE)?;
        let h = make(u64::from(r.w) * u64::from(r.h) * 4)?;
        self.buffers.push((buffer, h, r.w, r.h, req.format));
        self.last_buffer = buffer;
        Ok(Registered {
            buffer,
            stride_bytes: r.w * 4,
        })
    }
    pub fn format(&self, id: u64) -> Result<u8, Status> {
        self.buffers
            .iter()
            .find(|b| b.0 == id)
            .map(|b| b.4)
            .ok_or(NOT_FOUND)
    }
    pub fn unregister(&mut self, id: u64) -> Result<(), Status> {
        if self
            .pending
            .is_some_and(|p| p.buffer == id && p.phase == Phase::Reading)
        {
            return Err(BUSY);
        }
        let i = self
            .buffers
            .iter()
            .position(|b| b.0 == id)
            .ok_or(NOT_FOUND)?;
        self.buffers.swap_remove(i);
        Ok(())
    }
    pub fn accept<T>(
        &mut self,
        c: &Commit,
        epoch: u64,
        prepare: impl FnOnce(Rect) -> Result<T, Status>,
    ) -> Result<(&H, T), Status> {
        if self.pending.is_some() {
            return Err(BUSY);
        }
        if c.serial != self.serial {
            return Err(sumi_proto::UNAVAILABLE);
        }
        let (_, h, w, height, _) = self
            .buffers
            .iter()
            .find(|b| b.0 == c.buffer)
            .ok_or(NOT_FOUND)?;
        let r = self.geometry.content;
        if (*w, *height) != (r.w, r.h)
            || c.commit <= self.last_commit
            || !contained(&c.damage, r.w, r.h)
        {
            return Err(BAD_MESSAGE);
        }
        let candidate = prepare(r)?;
        self.last_commit = c.commit;
        self.pending = Some(Pending {
            buffer: c.buffer,
            commit: c.commit,
            epoch,
            phase: Phase::Reading,
        });
        Ok((h, candidate))
    }
    pub fn release(&mut self) -> Option<Released> {
        let p = self.pending.as_mut()?;
        if p.phase != Phase::Reading {
            return None;
        }
        p.phase = Phase::Ready;
        Some(Released {
            buffer: p.buffer,
            commit: p.commit,
        })
    }
    /// One retained commit can contribute to multiple frozen scenes. Each
    /// scene must be eligible independently, even when feedback is reordered.
    pub fn submitted(&mut self, submission: u64, epoch: u64) -> bool {
        let Some(p) = self.pending.as_mut().filter(|p| p.epoch == epoch) else {
            return false;
        };
        let mut frames = match p.phase {
            Phase::Reading => return false,
            Phase::Ready => [0; sumi_graphics::present::MAX_SLOTS],
            Phase::Submitted(frames) => frames,
        };
        if submission == 0 || frames.contains(&submission) {
            return false;
        }
        let Some(id) = frames.iter_mut().find(|id| **id == 0) else {
            return false;
        };
        *id = submission;
        p.phase = Phase::Submitted(frames);
        true
    }
    pub fn skipped(&mut self, submission: u64) -> Option<Discarded> {
        let Phase::Submitted(frames) = &mut self.pending.as_mut()?.phase else {
            return None;
        };
        *frames
            .iter_mut()
            .find(|id| **id == submission && submission != 0)? = 0;
        if frames.iter().any(|id| *id != 0) {
            return None;
        }
        self.discard(HIDDEN)
    }
    pub fn done(&mut self, s: &SeatShown) -> Option<FrameDone> {
        let p = self.pending?;
        if !s.presented
            || s.submission == 0
            || !matches!(p.phase, Phase::Submitted(frames) if frames.contains(&s.submission))
        {
            return None;
        }
        self.pending = None;
        Some(FrameDone {
            commit: p.commit,
            time_ns: s.time_ns,
        })
    }
    /// Ends a picture that is in place and that no frame will show.
    pub fn taken(&mut self, now: u64) -> Option<FrameDone> {
        let p = self.pending.take_if(|p| p.phase == Phase::Ready)?;
        Some(FrameDone {
            commit: p.commit,
            time_ns: now.max(1),
        })
    }
    pub fn discard(&mut self, reason: u8) -> Option<Discarded> {
        let p = self.pending?;
        if p.phase == Phase::Reading {
            return None;
        }
        self.pending = None;
        Some(Discarded {
            commit: p.commit,
            reason,
        })
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mask(Option<[Option<Rect>; 4]>);
impl Mask {
    /// The compositor's single-rectangle tray and overlay masks only.
    pub(crate) fn clip_bounds(self, mut b: Rect) -> Rect {
        if let Some([Some(r), None, None, None]) = self.0 {
            b.x += r.x.min(b.w);
            b.y += r.y.min(b.h);
            b.w = r.w.min(b.w.saturating_sub(r.x));
            b.h = r.h.min(b.h.saturating_sub(r.y));
        }
        b
    }
    pub(crate) fn overlay(w: u32, h: u32) -> Self {
        Self::tray(w, h, 0)
    }
    pub(crate) fn tray(w: u32, h: u32, inset: u32) -> Self {
        Self(Some([
            Some(Rect {
                x: inset,
                y: 0,
                w: w - inset,
                h,
            }),
            None,
            None,
            None,
        ]))
    }
    pub fn from_request(q: &SetShape) -> Result<Self, Status> {
        let mut bytes = [0; 128];
        q.encode(&mut bytes)?;
        if q.whole {
            return Ok(Self(None));
        }
        let mut v = [None; 4];
        for (dst, r) in v.iter_mut().zip(&q.regions) {
            *dst = Some(*r)
        }
        Ok(Self(Some(v)))
    }
    fn accepts(self, x: u32, y: u32) -> bool {
        self.0.is_none_or(|v| {
            v.iter()
                .flatten()
                .any(|r| x.wrapping_sub(r.x) < r.w && y.wrapping_sub(r.y) < r.h)
        })
    }
}
impl Geometry {
    pub fn pick(self, x: u32, y: u32, system: bool) -> Hit {
        let hit = self.hit(x, y);
        if !self.takes_keys()
            || (hit == Hit::Content
                && !system
                && !self.mask.accepts(x - self.content.x, y - self.content.y))
        {
            Hit::Desk
        } else {
            hit
        }
    }
    pub fn shape(&mut self, req: &SetShape, screen: (u32, u32)) -> Result<(), Status> {
        if self.mode != NORMAL || self.relative.is_some() {
            return Err(BUSY);
        }
        let mask = Mask::from_request(req)?;
        let c = &mut self.content;
        if !req.bare {
            if c.w + 8 > screen.0 || c.h + 32 > screen.1 {
                return Err(NO_SPACE);
            }
            c.x = c.x.clamp(4, screen.0 - c.w - 4);
            c.y = c.y.clamp(28, screen.1 - c.h - 4);
        }
        self.bare = req.bare;
        self.mask = mask;
        Ok(())
    }
}
