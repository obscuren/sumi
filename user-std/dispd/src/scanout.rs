//! Ownership at the display/driver boundary. A barrier and a single
//! outstanding read or pointer command may coexist. Neither reply
//! substitutes for the other.
use sumi_proto::{
    CANCELLED, OK,
    header::Header,
    scanout::{
        self, CAP_CURSOR, Command,
        pool::{CAP_PAIR, CAP_POOL, CAP_POST, Request},
    },
    screen::Rect,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Frame {
    pub generation: u64,
    pub epoch: u64,
    pub submission: u64,
    pub slot: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DirectDamage {
    pub(crate) bounds: Rect,
    pair: Option<[Rect; 2]>,
}

impl DirectDamage {
    /// Input has passed the seat's containment check. Keep two clusters
    /// in constant space. For each new rectangle merge the pair adding
    /// the fewest pixels, including the two existing clusters as a choice.
    pub(crate) fn reduce(rects: &[Rect]) -> Option<Self> {
        let join = |a: Rect, b: Rect| {
            let x = a.x.min(b.x);
            let y = a.y.min(b.y);
            Rect {
                x,
                y,
                w: (a.x + a.w).max(b.x + b.w) - x,
                h: (a.y + a.h).max(b.y + b.h) - y,
            }
        };
        let area = |r: Rect| u64::from(r.w) * u64::from(r.h);
        let cost = |[a, b]: &[Rect; 2]| area(*a).saturating_add(area(*b));
        let mut iter = rects.iter().copied();
        let first = iter.next()?;
        let Some(second) = iter.next() else {
            return Some(Self {
                bounds: first,
                pair: None,
            });
        };
        let mut pair = [first, second];
        for r in iter {
            let [a, b] = pair;
            pair = [[join(a, b), r], [join(a, r), b], [a, join(b, r)]]
                .into_iter()
                .min_by_key(cost)?;
        }
        let bounds = join(pair[0], pair[1]);
        Some(Self {
            bounds,
            pair: (cost(&pair) < area(bounds)).then_some(pair),
        })
    }

    /// The driver has its own cost model for an additional transfer.
    /// Either wire shape borrows the same image until one completion.
    pub fn request(self, frame: Frame, generation: u64, caps: u32) -> Request {
        let Frame {
            epoch,
            slot,
            submission,
            ..
        } = frame;
        if caps & (CAP_POOL | CAP_PAIR) == (CAP_POOL | CAP_PAIR)
            && let Some(damage) = self.pair
        {
            return Request::Pair {
                generation,
                epoch,
                submission,
                slot,
                damage,
            };
        }
        Request::Submit {
            generation,
            epoch,
            submission,
            slot,
            damage: self.bounds,
        }
    }

    /// Only a move of the already selected shape can travel in a frame.
    /// Duplicate the sole rectangle for the driver's fixed-size encoding.
    pub fn post(self, f: Frame, generation: u64, caps: u32, cmd: Command) -> Option<Request> {
        let Command::Move {
            x,
            y,
            visible: true,
        } = cmd
        else {
            return None;
        };
        let required = CAP_POOL | CAP_CURSOR | CAP_POST;
        if caps & required != required || x >= 1 << 15 || y >= 1 << 15 {
            return None;
        }
        Some(Request::Post {
            generation,
            epoch: f.epoch,
            submission: f.submission,
            slot: f.slot,
            damage: self.pair.unwrap_or([self.bounds; 2]),
            x: x as u16,
            y: y as u16,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    Private,
    Desktop(Frame),
    Post(Frame),
    Pointer { generation: u64, epoch: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Retired(Reader, bool),
    Blank,
}
#[derive(Clone, Copy)]
struct Pending {
    id: Header,
    deadline: u64,
}

#[derive(Default)]
pub struct Stream {
    seq: u32,
    active: Option<(Pending, Reader)>,
    barrier: Option<Pending>,
    // Includes an admitted transition that may still reach SET_SCANOUT.
    visible: Option<Frame>,
}
impl Stream {
    pub fn fresh(&mut self, ordinal: u32) -> Option<Header> {
        self.seq = self.seq.checked_add(1)?;
        Some(Header {
            txid: self.seq,
            ..Header::new(ordinal)
        })
    }
    /// Exclusive setup and asynchronous presents share one sequence on
    /// the authenticated connection. A refusal is just as specific to a
    /// request as a successful reply, even for an identical mode.
    pub fn setup(&mut self, command: Command) -> Option<(Header, [u8; scanout::LEN])> {
        if self.pending() {
            return None;
        }
        let mut bytes = command.encode().ok()?;
        let header = self.fresh(Header::decode(&bytes).ok()?.ordinal)?;
        header.encode(&mut bytes).ok()?;
        Some((header, bytes))
    }

    pub fn pending(&self) -> bool {
        self.active.is_some() || self.barrier.is_some()
    }
    pub fn private(&self) -> bool {
        matches!(self.active, Some((_, Reader::Private)))
    }
    pub fn deadline(&self) -> Option<u64> {
        self.active
            .map(|(p, _)| p.deadline)
            .into_iter()
            .chain(self.barrier.map(|p| p.deadline))
            .min()
    }
    pub fn visible(&self) -> Option<Frame> {
        self.visible
    }
    pub fn barrier_needed(&self, live: Option<(u64, u64)>) -> Option<Request> {
        let f = self.visible?;
        if self.barrier.is_some() || live == Some((f.generation, f.epoch)) {
            return None;
        }
        Some(Request::Barrier {
            generation: f.generation,
            epoch: f.epoch.saturating_add(1),
        })
    }
    pub fn start(&mut self, reader: Reader, ordinal: u32, deadline: u64) -> Option<Header> {
        if self.pending() {
            return None;
        }
        match reader {
            Reader::Private if self.visible.is_some() => return None,
            Reader::Post(f)
                if self.visible.map(|v| (v.generation, v.epoch))
                    != Some((f.generation, f.epoch)) =>
            {
                return None;
            }
            Reader::Pointer { generation, epoch }
                if !matches!(ordinal, scanout::CURSOR | scanout::MOVE)
                    || self.visible.map(|f| (f.generation, f.epoch))
                        != Some((generation, epoch)) =>
            {
                return None;
            }
            Reader::Desktop(f) if self.barrier_needed(Some((f.generation, f.epoch))).is_some() => {
                return None;
            }
            _ => {}
        }
        let id = self.fresh(ordinal)?;
        if let Reader::Desktop(f) | Reader::Post(f) = reader {
            self.visible = Some(f);
        }
        self.active = Some((Pending { id, deadline }, reader));
        Some(id)
    }
    pub fn fence(&mut self, deadline: u64) -> Option<Header> {
        let req = self.barrier_needed(None)?;
        let id = self.fresh(req.ordinal())?;
        self.barrier = Some(Pending { id, deadline });
        Some(id)
    }
    /// The driver replies to a superseded read before acknowledging the
    /// fence. An invalid reply leaves ownership unchanged for quarantine.
    pub fn complete(&mut self, reply: Header) -> Option<Event> {
        if let Some((p, reader)) = self.active {
            // An upload refusal proves the old cursor was hidden first.
            // An unknown move result cannot authorize software fallback.
            let refused = matches!(reader, Reader::Pointer { .. })
                && p.id.ordinal == scanout::CURSOR
                && reply == p.id.reply(sumi_proto::UNSUPPORTED);
            if reply != p.id
                && !refused
                && !(self.barrier.is_some() && reply == p.id.reply(CANCELLED))
            {
                return None;
            }
            self.active = None;
            return Some(Event::Retired(
                reader,
                reply.status == OK && self.barrier.is_none(),
            ));
        }
        if self.barrier?.id != reply {
            return None;
        }
        self.visible = None;
        self.barrier = None;
        Some(Event::Blank)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sumi_proto::scanout::PRESENT;
    use sumi_proto::screen::MAX_RECTS;
    const F: Frame = Frame {
        generation: 7,
        epoch: 3,
        submission: 5,
        slot: 1,
    };
    #[test]
    fn post_requires_a_visible_move_and_combines_one_or_two_rectangles() {
        let caps = CAP_POST | CAP_POOL | CAP_CURSOR;
        let movement = Command::Move {
            x: 1919,
            y: 1199,
            visible: true,
        };
        let a = Rect {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
        };
        let b = Rect {
            x: 1919,
            y: 1199,
            ..a
        };
        let damage = DirectDamage::reduce(&[a]).unwrap();
        for missing in [CAP_POST, CAP_POOL, CAP_CURSOR] {
            assert!(damage.post(F, 9, caps & !missing, movement).is_none());
        }
        for command in [
            Command::Move {
                x: 0,
                y: 0,
                visible: false,
            },
            Command::Cursor {
                x: 0,
                y: 0,
                hot_x: 0,
                hot_y: 0,
            },
            Command::Move {
                x: 32768,
                y: 1,
                visible: true,
            },
        ] {
            assert!(damage.post(F, 9, caps, command).is_none());
        }
        for (damage, expected) in [
            (damage, [a, a]),
            (DirectDamage::reduce(&[a, b]).unwrap(), [a, b]),
        ] {
            let post = damage.post(F, 9, caps, movement).unwrap();
            assert_eq!(
                post,
                Request::Post {
                    generation: 9,
                    epoch: F.epoch,
                    submission: F.submission,
                    slot: F.slot,
                    damage: expected,
                    x: 1919,
                    y: 1199
                }
            );
            assert_eq!(Request::decode(&post.encode(7).unwrap(), 0), Ok(post));
        }
    }

    #[test]
    fn one_post_requires_a_current_selection_and_retires_as_one_operation() {
        for revoked in [false, true] {
            let mut s = Stream::default();
            let next = Frame {
                slot: 0,
                submission: F.submission + 1,
                ..F
            };
            let reader = Reader::Post(next);
            assert!(s.start(reader, 8, 10).is_none());
            let image = s.start(Reader::Desktop(F), 7, 10).unwrap();
            s.complete(image).unwrap();
            let stale = Frame {
                epoch: F.epoch - 1,
                ..next
            };
            assert!(s.start(Reader::Post(stale), 8, 12).is_none());
            let id = s.start(reader, 8, 14).unwrap();
            assert!(s.start(Reader::Desktop(F), 7, 20).is_none());
            assert_eq!(s.visible(), Some(next));
            for bad in [
                id.reply(CANCELLED),
                id.reply(sumi_proto::UNSUPPORTED),
                image,
            ] {
                assert!(s.complete(bad).is_none());
                assert_eq!(s.deadline(), Some(14));
            }
            if revoked {
                let barrier = s.fence(18).unwrap();
                assert!(s.complete(barrier).is_none());
                assert_eq!(
                    s.complete(id.reply(CANCELLED)),
                    Some(Event::Retired(reader, false))
                );
                assert_eq!(s.deadline(), Some(18));
                assert_eq!(s.complete(barrier), Some(Event::Blank));
                assert_eq!(s.visible(), None);
            } else {
                assert_eq!(s.complete(id), Some(Event::Retired(reader, true)));
            }
            assert_eq!(s.complete(id), None);
            assert!(!s.pending());
        }
    }

    #[test]
    fn sparse_damage_preserves_both_edges_only_with_negotiated_pair_support() {
        let a = Rect {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
        };
        let b = Rect {
            x: 1919,
            y: 1199,
            ..a
        };
        let damage = DirectDamage::reduce(&[a, b]).unwrap();
        let pair = damage.request(F, 9, CAP_POOL | CAP_PAIR);
        assert_eq!(
            pair,
            Request::Pair {
                generation: 9,
                epoch: F.epoch,
                submission: F.submission,
                slot: F.slot,
                damage: [a, b],
            }
        );
        assert_eq!(Request::decode(&pair.encode(11).unwrap(), 0), Ok(pair));
        for caps in [0, CAP_PAIR, CAP_POOL] {
            let single = damage.request(F, 9, caps);
            assert_eq!(
                single,
                Request::Submit {
                    generation: 9,
                    epoch: F.epoch,
                    submission: F.submission,
                    slot: F.slot,
                    damage: Rect {
                        x: 0,
                        y: 0,
                        w: 1920,
                        h: 1200
                    },
                }
            );
            assert_eq!(Request::decode(&single.encode(12).unwrap(), 0), Ok(single));
        }
    }

    #[test]
    fn adjacent_and_overlapping_damage_collapse_but_two_dense_clusters_remain() {
        let select = |rects: &[Rect]| {
            DirectDamage::reduce(rects)
                .unwrap()
                .request(F, 9, CAP_POOL | CAP_PAIR)
        };
        let pixel = |x| Rect {
            x,
            y: 0,
            w: 1,
            h: 1,
        };
        let row: [Rect; MAX_RECTS] = std::array::from_fn(|i| pixel(i as u32));
        let span = |x, w| Rect { w, ..pixel(x) };
        assert!(matches!(select(&row[..1]), Request::Submit { damage, .. } if damage == pixel(0)));
        assert!(matches!(
            select(&row), Request::Submit { damage, .. } if damage == span(0, MAX_RECTS as u32)
        ));
        assert!(matches!(
            select(&[pixel(1), span(0, 3)]), Request::Submit { damage, .. } if damage == span(0, 3)
        ));
        let split: [Rect; MAX_RECTS] =
            std::array::from_fn(|i| pixel(i as u32 + if i < 32 { 0 } else { 1000 }));
        assert!(matches!(select(&split), Request::Pair { damage, .. }
            if damage == [span(0, 32), span(1032, 32)]));
    }
    #[test]
    fn older_mode_refusal_cannot_answer_a_new_configuration() {
        use sumi_proto::{
            UNSUPPORTED,
            scanout::{BGRX, Command, Mode},
        };
        let mut s = Stream::default();
        let mode = Command::SetMode(Mode {
            width: 640,
            height: 480,
            stride: 640,
            format: BGRX,
        });
        let (old, _) = s.setup(mode).unwrap();
        let (next, msg) = s.setup(mode).unwrap();
        assert_eq!(Header::decode(&msg), Ok(next));
        assert_ne!(old, next);
        assert_ne!(old.reply(UNSUPPORTED), next.reply(UNSUPPORTED));
        s.start(Reader::Private, PRESENT, 30).unwrap();
        assert!(s.setup(mode).is_none());
        s = Stream {
            seq: u32::MAX,
            ..Default::default()
        };
        assert!(s.setup(mode).is_none());
    }
    #[test]
    fn protected_switch_wins_at_every_completion_boundary() {
        for before in [false, true] {
            for cancelled in [false, true] {
                let mut s = Stream::default();
                let id = s.start(Reader::Desktop(F), 9, 15).unwrap();
                assert_eq!(s.deadline(), Some(15));
                assert_eq!(s.barrier_needed(Some((7, 3))), None);
                assert!(s.barrier_needed(Some((7, 4))).is_some());
                if before {
                    assert_eq!(
                        s.complete(id),
                        Some(Event::Retired(Reader::Desktop(F), true))
                    );
                }
                let fence = s.fence(19).unwrap();
                assert!(s.fence(25).is_none());
                assert!(s.start(Reader::Private, PRESENT, 20).is_none());
                if !before {
                    assert_eq!(s.deadline(), Some(15));
                    assert_eq!(s.complete(fence), None);
                    assert_eq!(
                        s.complete(if cancelled { id.reply(CANCELLED) } else { id }),
                        Some(Event::Retired(Reader::Desktop(F), false))
                    );
                }
                assert_eq!(s.deadline(), Some(19));
                assert!(s.start(Reader::Private, PRESENT, 20).is_none());
                assert_eq!(s.complete(fence), Some(Event::Blank));
                assert_eq!(s.complete(id), None);
                let next = s.start(Reader::Private, PRESENT, 22).unwrap();
                assert!(s.private());
                assert_eq!(s.complete(fence), None);
                assert_eq!(
                    s.complete(next),
                    Some(Event::Retired(Reader::Private, true))
                );
                assert!(!s.pending());
            }
        }
    }

    #[test]
    fn never_retire_on_timeout_malformed_reply_or_unexpected_cancellation() {
        let mut s = Stream::default();
        let id = s.start(Reader::Desktop(F), 9, 15).unwrap();
        for bad in [
            id.reply(CANCELLED),
            Header { ordinal: 8, ..id },
            Header { flags: 1, ..id },
            Header { txid: 99, ..id },
        ] {
            assert_eq!(s.complete(bad), None);
            assert!(s.pending());
        }
        assert!(s.start(Reader::Private, PRESENT, 21).is_none());
        assert_eq!(s.deadline(), Some(15));
        assert_eq!(s.visible(), Some(F));
        s.seq = u32::MAX;
        assert!(s.fence(19).is_none());
        assert!(s.pending());
    }

    #[test]
    fn pointer_commands_share_the_reader_deadline_and_retirement_barrier() {
        let pointer = Reader::Pointer {
            generation: F.generation,
            epoch: F.epoch,
        };
        for op in [scanout::CURSOR, scanout::MOVE] {
            let mut s = Stream::default();
            assert!(s.start(pointer, op, 1).is_none());
            let image = s.start(Reader::Desktop(F), 9, 2).unwrap();
            assert!(s.start(pointer, op, 3).is_none());
            s.complete(image).unwrap();
            for other in [
                Reader::Pointer {
                    generation: 1,
                    epoch: F.epoch,
                },
                Reader::Pointer {
                    generation: F.generation,
                    epoch: 1,
                },
            ] {
                assert!(s.start(other, op, 4).is_none());
            }
            let request = s.start(pointer, op, 5).unwrap();
            assert!(s.start(Reader::Desktop(F), 9, 6).is_none());
            assert!(s.setup(Command::Disable).is_none());
            assert_eq!(s.complete(image), None);
            assert_eq!(s.complete(request.reply(CANCELLED)), None);
            let barrier = s.fence(8).unwrap();
            assert_eq!(s.deadline(), Some(5));
            assert_eq!(s.complete(barrier), None);
            let reply = if op == scanout::MOVE {
                request.reply(CANCELLED)
            } else {
                request
            };
            assert_eq!(s.complete(reply), Some(Event::Retired(pointer, false)));
            assert_eq!(s.deadline(), Some(8));
            assert!(s.start(Reader::Private, PRESENT, 9).is_none());
            assert_eq!(s.complete(barrier), Some(Event::Blank));
            assert!(s.start(pointer, op, 10).is_none());
            assert!(s.start(Reader::Private, PRESENT, 10).is_some());
        }
    }

    #[test]
    fn only_a_matching_upload_refusal_proves_a_hidden_pointer() {
        let pointer = Reader::Pointer {
            generation: F.generation,
            epoch: F.epoch,
        };
        let mut s = Stream::default();
        let image = s.start(Reader::Desktop(F), 9, 2).unwrap();
        s.complete(image).unwrap();
        let upload = s.start(pointer, scanout::CURSOR, 3).unwrap();
        assert_eq!(s.complete(image.reply(sumi_proto::UNSUPPORTED)), None);
        assert_eq!(
            s.complete(upload.reply(sumi_proto::UNSUPPORTED)),
            Some(Event::Retired(pointer, false))
        );
        let motion = s.start(pointer, scanout::MOVE, 4).unwrap();
        assert_eq!(s.complete(motion.reply(sumi_proto::UNSUPPORTED)), None);
        assert_eq!(s.complete(motion), Some(Event::Retired(pointer, true)));
        assert_eq!(s.visible(), Some(F));
    }
}
