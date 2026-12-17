//! Live resize is confined to the empty, disposable desktop. A request
//! freezes new admission until a fresh attachment presents its first frame.
use sumi_proto::{
    BAD_MESSAGE, BUSY, Status,
    window::{AttachedDesktop, SeatState, seat},
};

#[derive(Default)]
pub enum Mode {
    #[default]
    Idle,
    Requested(seat::Resize, u64),
    Repainting(u64),
}

impl Mode {
    pub fn deadline(&self) -> u64 {
        match self {
            Self::Idle => u64::MAX,
            Self::Requested(_, until) | Self::Repainting(until) => *until,
        }
    }

    pub fn request(
        &mut self,
        layout: &AttachedDesktop,
        state: &SeatState,
        original: (u32, u32),
        until: u64,
    ) -> Result<seat::Resize, Status> {
        if !matches!(self, Self::Idle) || !state.enabled || state.watch.is_some() {
            return Err(BUSY);
        }
        let small = (640, 480);
        let (width, height) = if (layout.width, layout.height) == small {
            original
        } else {
            small
        };
        let request = seat::Resize {
            generation: layout.generation,
            epoch: state.epoch,
            width,
            height,
        };
        *self = Self::Requested(request.clone(), until);
        Ok(request)
    }

    /// Validate the old generation before relinquishing any mapping.
    /// A failed configuration can explicitly restore the previous extent.
    pub fn confirm(
        &mut self,
        current: &AttachedDesktop,
        state: &SeatState,
        event: &seat::Reconfigure,
    ) -> Result<(), Status> {
        let Self::Requested(request, until) = self else {
            return Err(BAD_MESSAGE);
        };
        let size = (event.width, event.height);
        if event.generation != request.generation
            || event.generation != current.generation
            || event.epoch != request.epoch
            || event.epoch != state.epoch
            || (size != (request.width, request.height) && size != (current.width, current.height))
        {
            return Err(BAD_MESSAGE);
        }
        *self = Self::Repainting(*until);
        Ok(())
    }

    pub fn presented(&mut self) -> bool {
        if matches!(self, Self::Repainting(_)) {
            *self = Self::Idle;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Desk, budget::Limits, mapping_len};
    use sumi_proto::{screen::Rect, window::SeatShown};
    fn layout(generation: u64, width: u32, height: u32) -> AttachedDesktop {
        AttachedDesktop {
            generation,
            width,
            height,
            stride: width,
            red_shift: 16,
            green_shift: 8,
            blue_shift: 0,
        }
    }
    fn active() -> SeatState {
        SeatState {
            epoch: 2,
            enabled: true,
            foreground: true,
            watch: None,
        }
    }
    #[test]
    fn stale_confirmation_cannot_release_an_attachment_or_grant_admission() {
        let mut m = Mode::default();
        let old = layout(2, 1280, 800);
        let s = active();
        let mut event = seat::Reconfigure {
            generation: 2,
            epoch: 2,
            width: 640,
            height: 480,
        };
        assert!(m.confirm(&old, &s, &event).is_err());
        m.request(&old, &s, (1280, 800), 100).unwrap();
        assert_eq!(m.request(&old, &s, (1280, 800), 200), Err(BUSY));
        assert!(!m.presented());
        for bad in [
            seat::Reconfigure { epoch: 1, ..event },
            seat::Reconfigure {
                generation: 3,
                ..event
            },
            seat::Reconfigure {
                height: 600,
                ..event
            },
        ] {
            assert!(m.confirm(&old, &s, &bad).is_err());
            assert_eq!(m.deadline(), 100);
        }
        event.width = old.width;
        event.height = old.height;
        m.confirm(&old, &s, &event).unwrap();
        assert!(m.confirm(&old, &s, &event).is_err());
        assert!(m.presented());
        assert!(!m.presented());
        assert_eq!(m.deadline(), u64::MAX);
    }

    #[test]
    fn fresh_pools_recenter_repaint_and_preserve_both_families() {
        for (original, pages) in [((1280, 800), 2000), ((1920, 1200), 4500)] {
            let mut l = layout(5, original.0, original.1);
            let mut m = Mode::default();
            for expected in [600, pages] {
                let q = m.request(&l, &active(), original, 100).unwrap();
                m.confirm(
                    &l,
                    &active(),
                    &seat::Reconfigure {
                        generation: q.generation,
                        epoch: q.epoch,
                        width: q.width,
                        height: q.height,
                    },
                )
                .unwrap();
                l = layout(l.generation + 1, q.width, q.height);
                let len = mapping_len(&l).unwrap();
                assert_eq!(len.div_ceil(4096) * 2, expected);
                assert!(
                    Limits::fixture()
                        .with_seat(expected)
                        .unwrap()
                        .admit(1)
                        .is_ok()
                );
                let mut d = Desk::with_pool(l.generation, 2).unwrap();
                d.state(active()).unwrap();
                let f = d
                    .paint(&l, &mut vec![0; len as usize / 4])
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    f.damage.rects,
                    [Rect {
                        x: 0,
                        y: 0,
                        w: l.width,
                        h: l.height
                    }]
                );
                assert_eq!(d.pointer(), (l.width / 2, l.height / 2));
                assert!(
                    d.shown(SeatShown {
                        submission: f.submission,
                        presented: true,
                        time_ns: 3
                    })
                    .unwrap()
                );
                assert!(m.presented());
            }
        }
    }
}
