//! One independent pointer credit on a negotiated direct seat. An upload
//! replaces the previous shape. Motion never needs another pixel object.
use sumi_proto::{
    BAD_MESSAGE, BUSY, Status,
    scanout::Command,
    window::seat::{DirectDone, Pointer, PointerDone, PostDone},
};
use sumi_style::pointer::{HEIGHT, WIDTH, sample};

pub const BYTES: usize = 64 * 64 * 4;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    ink: u32,
    paper: u32,
    picking: bool,
}

impl Shape {
    fn of(p: &Pointer) -> Self {
        Self {
            ink: p.ink,
            paper: p.paper,
            picking: p.picking,
        }
    }

    /// The cursor resource always uses BGRA, independent of scanout format.
    pub fn paint(self, pixels: &mut [u8; BYTES]) {
        pixels.fill(0);
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                if let Some(ink) = sample(self.picking, x as u8, y as u8) {
                    let color = if ink { self.ink } else { self.paper };
                    let at = (y * 64 + x) as usize * 4;
                    pixels[at..at + 4].copy_from_slice(&(0xff00_0000 | color).to_le_bytes());
                }
            }
        }
    }
}

#[derive(Default)]
enum Credit {
    #[default]
    Free,
    Waiting(Pointer, Option<u64>),
    Issued(Pointer, Command, u64),
    Done(PointerDone),
}

#[derive(Default)]
pub struct Plane {
    credit: Credit,
    last: u64,
    fresh: Option<u64>,
    failed: u64,
    shape: Option<Shape>,
    #[cfg(feature = "desktop-tests")]
    pub refuse_replacement: bool,
}

impl Plane {
    pub fn busy(&self) -> bool {
        !matches!(self.credit, Credit::Free)
    }

    pub fn waiting(&self) -> bool {
        matches!(self.credit, Credit::Waiting(..))
    }

    /// A combined packet queued behind a previous image must not
    /// advance its pointer together with that previous image.
    pub fn ready_for(&self, submission: Option<u64>) -> bool {
        matches!(self.credit, Credit::Waiting(_, target) if target.is_none() || target == submission)
    }

    /// A frame admission is insufficient. Only a successful direct
    /// presentation can enable a plane for this epoch.
    pub fn displayed(&mut self, epoch: u64) {
        self.fresh = Some(epoch);
    }

    pub fn enqueue(
        &mut self,
        p: Pointer,
        generation: u64,
        epoch: u64,
        size: (u32, u32),
    ) -> Result<(), Status> {
        self.enqueue_for(p, generation, epoch, size, None)
    }

    pub(crate) fn enqueue_for(
        &mut self,
        p: Pointer,
        generation: u64,
        epoch: u64,
        size: (u32, u32),
        submission: Option<u64>,
    ) -> Result<(), Status> {
        if self.busy() {
            return Err(BUSY);
        }
        if p.generation != generation
            || p.epoch > epoch
            || p.serial <= self.last
            || p.x >= size.0
            || p.y >= size.1
        {
            return Err(BAD_MESSAGE);
        }
        self.last = p.serial;
        if p.epoch != epoch || self.fresh != Some(epoch) || epoch <= self.failed {
            self.complete(&p, false, 0, 0);
        } else {
            self.credit = Credit::Waiting(p, submission);
        }
        Ok(())
    }

    /// Recheck authority after waiting for a frame. A local allocation
    /// failure must still hide an old shape before enabling software.
    pub fn issue<T>(
        &mut self,
        live: Option<u64>,
        now: u64,
        upload: impl FnOnce(Shape) -> Option<T>,
    ) -> Option<(Command, Option<T>)> {
        let pending = std::mem::take(&mut self.credit);
        let Credit::Waiting(p, _) = pending else {
            self.credit = pending;
            return None;
        };
        if live != Some(p.epoch) || self.fresh != live {
            self.complete(&p, false, 0, 0);
            return None;
        }
        let shape = Shape::of(&p);
        let (x, y) = (p.x, p.y);
        #[cfg(feature = "desktop-tests")]
        let upload = |shape| {
            if self.shape.is_some() && std::mem::take(&mut self.refuse_replacement) {
                return None;
            }
            upload(shape)
        };
        let (command, pixels) = if self.shape == Some(shape) {
            (
                Command::Move {
                    x,
                    y,
                    visible: true,
                },
                None,
            )
        } else if let Some(vmo) = upload(shape) {
            (
                Command::Cursor {
                    x,
                    y,
                    hot_x: 0,
                    hot_y: 0,
                },
                Some(vmo),
            )
        } else if self.shape.is_some() {
            (
                Command::Move {
                    x: 0,
                    y: 0,
                    visible: false,
                },
                None,
            )
        } else {
            self.complete(&p, false, 0, 0);
            return None;
        };
        self.credit = Credit::Issued(p, command, now.max(1));
        Some((command, pixels))
    }

    /// Called only after matching the driver's authenticated reply.
    pub fn finish(&mut self, success: bool, now: u64) -> Option<(Pointer, Command, u64)> {
        let pending = std::mem::take(&mut self.credit);
        let Credit::Issued(p, command, ready) = pending else {
            self.credit = pending;
            return None;
        };
        let shown = success && !matches!(command, Command::Move { visible: false, .. });
        self.shape = shown.then(|| Shape::of(&p));
        self.complete(&p, shown, ready, now);
        Some((p, command, ready))
    }

    pub(crate) fn finish_post(
        &mut self,
        f: crate::scanout::Frame,
        ready: u64,
        now: u64,
    ) -> Result<Pointer, Status> {
        let Credit::Issued(p, Command::Move { visible: true, .. }, at) = &self.credit else {
            return Err(BAD_MESSAGE);
        };
        if (p.generation, p.epoch, *at) != (f.generation, f.epoch, ready.max(1)) {
            return Err(BAD_MESSAGE);
        }
        self.finish(true, now).map(|(p, _, _)| p).ok_or(BAD_MESSAGE)
    }

    fn complete(&mut self, p: &Pointer, presented: bool, ready: u64, now: u64) {
        if !presented {
            self.failed = self.failed.max(p.epoch);
        }
        self.credit = Credit::Done(PointerDone {
            generation: p.generation,
            epoch: p.epoch,
            serial: p.serial,
            presented,
            ready_ns: if presented { ready } else { 0 },
            backend_ns: if presented { now.max(ready) } else { 0 },
        });
    }

    /// A barrier retires every cursor resource. A lost session cannot
    /// be resumed until the existing private recovery proof.
    pub fn withdrawn(&mut self) -> bool {
        self.fresh = None;
        let issued = matches!(self.credit, Credit::Issued(..));
        match std::mem::take(&mut self.credit) {
            Credit::Waiting(p, _) | Credit::Issued(p, ..) => self.complete(&p, false, 0, 0),
            Credit::Done(mut done) => {
                self.failed = self.failed.max(done.epoch);
                done.presented = false;
                done.ready_ns = 0;
                done.backend_ns = 0;
                self.credit = Credit::Done(done);
            }
            Credit::Free => {}
        }
        self.shape.take().is_some() || issued
    }

    /// One wake for both credits only when delivery is simultaneous.
    /// A failed send leaves both facts pending, including across a switch.
    pub(crate) fn flush_post<E>(
        &mut self,
        frame: &DirectDone,
        buf: &mut [u8],
        send: impl FnOnce(&[u8]) -> Result<(), E>,
        invalid: impl Fn() -> E,
    ) -> Result<bool, E> {
        let Credit::Done(p) = &self.credit else {
            return Ok(false);
        };
        if !p.presented
            || (p.generation, p.epoch, p.ready_ns, p.backend_ns)
                != (
                    frame.generation,
                    frame.epoch,
                    frame.ready_ns,
                    frame.backend_ns,
                )
            || frame.backend_ns != frame.released_ns
        {
            return Ok(false);
        }
        let n = PostDone {
            generation: frame.generation,
            epoch: frame.epoch,
            slot: frame.slot,
            submission: frame.submission,
            ready_ns: frame.ready_ns,
            backend_ns: frame.backend_ns,
            serial: p.serial,
        }
        .encode(buf)
        .map_err(|_| invalid())?;
        send(&buf[..n])?;
        self.credit = Credit::Free;
        Ok(true)
    }

    pub fn flush<E>(
        &mut self,
        buf: &mut [u8],
        send: impl FnOnce(&[u8]) -> Result<(), E>,
        invalid: impl Fn() -> E,
    ) -> Result<(), E> {
        if let Credit::Done(done) = &self.credit {
            let n = done.encode(buf).map_err(|_| invalid())?;
            send(&buf[..n])?;
            self.credit = Credit::Free;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(serial: u64) -> Pointer {
        Pointer {
            generation: 7,
            epoch: 2,
            serial,
            x: 639,
            y: 479,
            ink: 0x112233,
            paper: 0xcafe01,
            picking: false,
        }
    }

    fn enqueue(plane: &mut Plane, p: Pointer) -> Result<(), Status> {
        plane.enqueue(p, 7, 2, (640, 480))
    }

    fn receipt(plane: &mut Plane) -> PointerDone {
        let mut reply = None;
        let mut buf = [0; 128];
        plane
            .flush(
                &mut buf,
                |b| {
                    reply = Some(PointerDone::decode(b)?);
                    Ok(())
                },
                || BAD_MESSAGE,
            )
            .unwrap();
        assert!(!plane.busy());
        reply.unwrap()
    }

    #[test]
    fn upload_is_bgra_with_transparent_padding_and_no_motion_reallocations() {
        let mut plane = Plane::default();
        plane.displayed(2);
        let mut pixels = [0xa5; BYTES];
        enqueue(&mut plane, request(1)).unwrap();
        assert_eq!(
            plane.issue(Some(2), 5, |s| {
                s.paint(&mut pixels);
                Some(())
            }),
            Some((
                Command::Cursor {
                    x: 639,
                    y: 479,
                    hot_x: 0,
                    hot_y: 0
                },
                Some(())
            ))
        );
        assert_eq!(&pixels[..8], &[1, 0xfe, 0xca, 255, 0, 0, 0, 0]);
        assert_eq!(&pixels[516..520], &[0x33, 0x22, 0x11, 255]);
        assert!(
            pixels
                .as_chunks::<256>()
                .0
                .iter()
                .all(|row| row[56..].iter().all(|b| *b == 0))
        );
        assert!(pixels[21 * 256..].iter().all(|b| *b == 0));
        plane.finish(true, 12).unwrap();
        let done = receipt(&mut plane);
        assert_eq!(
            (done.presented, done.ready_ns, done.backend_ns),
            (true, 5, 12)
        );
        for x in 0..640 {
            enqueue(
                &mut plane,
                Pointer {
                    x,
                    ..request(2 + u64::from(x))
                },
            )
            .unwrap();
            assert_eq!(
                plane.issue::<()>(Some(2), 20, |_| panic!("motion upload")),
                Some((
                    Command::Move {
                        x,
                        y: 479,
                        visible: true
                    },
                    None
                ))
            );
            plane.finish(true, 25).unwrap();
            assert!(receipt(&mut plane).presented);
        }
        for p in [
            Pointer {
                picking: true,
                ..request(642)
            },
            Pointer {
                picking: true,
                ink: 0xcafe01,
                paper: 0x112233,
                ..request(643)
            },
        ] {
            enqueue(&mut plane, p.clone()).unwrap();
            let (command, _) = plane
                .issue(Some(2), 26, |s| {
                    s.paint(&mut pixels);
                    Some(())
                })
                .unwrap();
            assert!(matches!(command, Command::Cursor { .. }));
            assert_eq!(&pixels[..4], &(p.ink | 0xff000000).to_le_bytes());
            assert_eq!(&pixels[260..264], &(p.paper | 0xff000000).to_le_bytes());
            assert_eq!(&pixels[520..524], &[0; 4]);
            plane.finish(true, 31).unwrap();
            assert!(receipt(&mut plane).presented);
        }
    }

    #[test]
    fn invalid_or_old_updates_never_acquire_the_plane() {
        let mut plane = Plane::default();
        for p in [
            Pointer {
                generation: 8,
                ..request(1)
            },
            Pointer {
                epoch: 3,
                ..request(1)
            },
            Pointer {
                x: 640,
                ..request(1)
            },
            Pointer {
                y: 480,
                ..request(1)
            },
        ] {
            assert_eq!(enqueue(&mut plane, p), Err(BAD_MESSAGE));
        }
        enqueue(&mut plane, request(1)).unwrap();
        assert!(!plane.waiting(), "no successful frame yet");
        assert!(!receipt(&mut plane).presented);
        assert_eq!(enqueue(&mut plane, request(1)), Err(BAD_MESSAGE));
        plane.displayed(2);
        enqueue(&mut plane, request(2)).unwrap();
        assert!(!plane.waiting(), "software until a new epoch");
        assert!(!receipt(&mut plane).presented);
        plane.displayed(3);
        plane.enqueue(request(3), 7, 3, (640, 480)).unwrap();
        assert!(!receipt(&mut plane).presented);
        plane
            .enqueue(
                Pointer {
                    epoch: 3,
                    ..request(4)
                },
                7,
                3,
                (640, 480),
            )
            .unwrap();
        assert!(plane.waiting());
        assert_eq!(plane.issue::<()>(None, 42, |_| panic!("switched")), None);
        assert!(!receipt(&mut plane).presented);
    }

    #[test]
    #[cfg(feature = "desktop-tests")]
    fn replacement_fault_is_consumed_once_and_reentry_uploads_again() {
        let mut plane = Plane {
            refuse_replacement: true,
            ..Plane::default()
        };
        for epoch in [2, 3] {
            plane.displayed(epoch);
            for replacement in [false, true] {
                let p = Pointer {
                    epoch,
                    picking: replacement,
                    ..request(epoch * 2 + u64::from(replacement))
                };
                plane.enqueue(p, 7, epoch, (640, 480)).unwrap();
                let (cmd, _) = plane.issue(Some(epoch), 7, |_| Some(())).unwrap();
                let refused = replacement && epoch == 2;
                assert_eq!(matches!(cmd, Command::Move { visible: false, .. }), refused);
                plane.finish(true, 8).unwrap();
                assert_eq!(receipt(&mut plane).presented, !refused);
            }
            plane.withdrawn();
        }
    }

    #[test]
    fn upload_failure_waits_for_hide_before_software_fallback() {
        for device_refusal in [false, true] {
            let mut plane = Plane::default();
            plane.displayed(2);
            enqueue(&mut plane, request(1)).unwrap();
            plane.issue(Some(2), 5, |_| Some(())).unwrap();
            plane.finish(true, 6).unwrap();
            assert!(receipt(&mut plane).presented);
            enqueue(
                &mut plane,
                Pointer {
                    picking: true,
                    ..request(2)
                },
            )
            .unwrap();
            let (cmd, _) = plane
                .issue(Some(2), 7, |_| device_refusal.then_some(()))
                .unwrap();
            if device_refusal {
                assert!(matches!(cmd, Command::Cursor { .. }));
            } else {
                assert!(matches!(cmd, Command::Move { visible: false, .. }));
            }
            plane
                .flush(&mut [0; 128], |_| panic!("early fallback"), || ())
                .unwrap();
            assert_eq!(enqueue(&mut plane, request(3)), Err(BUSY));
            plane.finish(!device_refusal, 8).unwrap();
            let done = receipt(&mut plane);
            assert_eq!(
                (done.serial, done.presented, done.ready_ns, done.backend_ns),
                (2, false, 0, 0)
            );
            plane.displayed(2);
            enqueue(&mut plane, request(3)).unwrap();
            assert!(!receipt(&mut plane).presented);
        }
    }

    #[test]
    fn loss_invalidates_queued_issued_and_blocked_credits_exactly_once() {
        for phase in 0..3 {
            let mut plane = Plane::default();
            plane.displayed(2);
            enqueue(&mut plane, request(1)).unwrap();
            if phase > 0 {
                plane.issue(Some(2), 5, |_| Some(())).unwrap();
            }
            if phase == 2 {
                plane.finish(true, 6).unwrap();
                assert_eq!(
                    plane.flush(&mut [0; 128], |_| Err(BUSY), || BAD_MESSAGE),
                    Err(BUSY)
                );
            }
            plane.withdrawn();
            assert!(plane.finish(true, 7).is_none());
            let done = receipt(&mut plane);
            assert_eq!(
                (done.serial, done.presented, done.ready_ns, done.backend_ns),
                (1, false, 0, 0)
            );
            plane
                .flush(&mut [0; 128], |_| panic!("duplicate"), || ())
                .unwrap();
            plane.displayed(3);
            plane
                .enqueue(
                    Pointer {
                        epoch: 3,
                        ..request(2)
                    },
                    7,
                    3,
                    (640, 480),
                )
                .unwrap();
            assert!(matches!(
                plane.issue(Some(3), 8, |_| Some(())),
                Some((Command::Cursor { .. }, _))
            ));
        }
    }
}
