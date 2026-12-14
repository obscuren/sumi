//! Executable 9.1a ordering fixtures. No client dispatcher in milestone A.
//! Use the same cases against the real dispatcher in milestones C and D.
use sumi_proto::{BAD_MESSAGE, BUSY, Status, window::*};

#[derive(Debug, PartialEq, Eq)]
enum Event {
    WillLaunch,
    DidLaunch,
    Ready,
    Configure(u64),
    Commit(u64),
    Release(Released),
    Done(FrameDone),
    Discard(Discarded),
    CloseRequested,
    ShouldClose,
    DidClose,
    LastClosed,
    ShouldTerminate,
    WillTerminate,
    Disconnected,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    generation: u64,
    surface: u64,
    epoch: u64,
    submission: u64,
}
#[derive(Default)]
struct Trace {
    events: Vec<Event>,
    connected: bool,
    pending: Option<(Key, u64)>,
    last: u64,
}
impl Trace {
    fn start() -> Self {
        use Event::*;
        Self {
            connected: true,
            events: vec![WillLaunch, DidLaunch, Ready, Configure(42)],
            ..Self::default()
        }
    }

    fn accept_and_copy(&mut self, frame: &Commit, seat: Key) -> Result<(), Status> {
        if self.pending.is_some() {
            return Err(BUSY);
        }
        if frame.serial != 42 {
            return Err(sumi_proto::CANCELLED);
        }
        if !self.connected || frame.commit <= self.last {
            return Err(BAD_MESSAGE);
        }
        self.last = frame.commit;
        self.events.push(Event::Commit(frame.commit));
        // The private copy has ended all reads of this buffer. Ownership of
        // the seat submission and of the commit outcome continue separately.
        self.events.push(Event::Release(Released {
            buffer: frame.buffer,
            commit: frame.commit,
        }));
        self.pending = Some((seat, frame.commit));
        Ok(())
    }
    fn finish(&mut self, key: Key, ack: &SeatShown) {
        let Some((expected, commit)) = self.pending else {
            return;
        };
        if expected != key || ack.submission != key.submission {
            return;
        }
        self.pending = None;
        self.events.push(if ack.presented {
            Event::Done(FrameDone {
                commit,
                time_ns: ack.time_ns,
            })
        } else {
            Event::Discard(Discarded {
                commit,
                reason: HIDDEN,
            })
        })
    }
    fn disconnect(&mut self) {
        self.connected = false;
        self.pending = None;
        self.events.push(Event::Disconnected);
    }
    fn close(&mut self) {
        use Event::*;
        assert!(self.connected && self.pending.is_none());
        self.connected = false;
        self.events.extend([
            CloseRequested,
            ShouldClose,
            DidClose,
            LastClosed,
            ShouldTerminate,
            WillTerminate,
        ]);
    }
}
fn frame(commit: u64) -> Commit {
    Commit {
        buffer: 12,
        serial: 42,
        commit,
        damage: sumi_proto::screen::Damage {
            rects: vec![sumi_proto::screen::Rect {
                x: 0,
                y: 0,
                w: 8,
                h: 4,
            }],
        },
    }
}
const A: Key = Key {
    generation: 10,
    surface: 11,
    epoch: 2,
    submission: 80,
};
#[test]
fn stale_configuration_cannot_accept_or_release() {
    let mut t = Trace::start();
    let mut stale = frame(7);
    stale.serial = 41;
    assert_eq!(t.accept_and_copy(&stale, A), Err(sumi_proto::CANCELLED));
    assert_eq!(t.last, 0);
    assert_eq!(t.events.last(), Some(&Event::Configure(42)));
}

#[test]
fn single_outcome_either_side_of_switch() {
    use Event::*;
    for shown_first in [false, true] {
        let mut t = Trace::start();
        t.accept_and_copy(&frame(7), A).unwrap();
        assert_eq!(t.accept_and_copy(&frame(8), A), Err(BUSY));
        let ack = SeatShown {
            submission: 80,
            presented: shown_first,
            time_ns: if shown_first { 55 } else { 0 },
        };
        for wrong in [
            Key { generation: 9, ..A },
            Key { surface: 1, ..A },
            Key { epoch: 3, ..A },
            Key { submission: 2, ..A },
        ] {
            t.finish(wrong, &ack);
        }
        assert!(t.pending.is_some());
        t.finish(A, &ack);
        t.finish(A, &ack);
        t.close();
        assert_eq!(
            t.events,
            [
                WillLaunch,
                DidLaunch,
                Ready,
                Configure(42),
                Commit(7),
                Release(Released {
                    buffer: 12,
                    commit: 7
                }),
                if shown_first {
                    Done(FrameDone {
                        commit: 7,
                        time_ns: 55,
                    })
                } else {
                    Discard(Discarded {
                        commit: 7,
                        reason: HIDDEN,
                    })
                },
                CloseRequested,
                ShouldClose,
                DidClose,
                LastClosed,
                ShouldTerminate,
                WillTerminate
            ]
        );
    }
}

#[test]
fn disconnect_and_replacement() {
    let mut t = Trace::start();
    t.accept_and_copy(&frame(7), A).unwrap();
    t.disconnect();
    let ack = SeatShown {
        submission: 80,
        presented: true,
        time_ns: 99,
    };
    t.finish(A, &ack);
    assert_eq!(t.events.last(), Some(&Event::Disconnected));
    assert!(!t.events.contains(&Event::LastClosed));
    let mut replacement = Trace::start();
    let key = Key {
        generation: 11,
        ..A
    };
    replacement.accept_and_copy(&frame(7), key).unwrap();
    replacement.finish(A, &ack);
    assert!(replacement.pending.is_some());
    replacement.finish(key, &ack);
    assert!(replacement.pending.is_none());
}
