//! Host tests of the input rules (spec §13.3; review fix round 1).

use std::cell::RefCell;
use std::vec;
use std::vec::Vec;

use sumi_abi::Error;
use sumi_proto::dir::NODE;
use sumi_proto::input::{BUTTON, InputEvent, KEY, MAX_EVENTS, REL};
use sumi_proto::{BUSY, NOT_FOUND, UNAVAILABLE, UNSUPPORTED, from_error, kind};

use crate::reader::{Motion, Summary, key_name};
use crate::{Batch, Dropping, Keys, Mouse, Nodes, PENDING_MAX};

const KBD: usize = 0;
const MOUSE: usize = 1;
/// Connection keys: the device manager's node connections, then readers.
const KBD_NODE: u64 = 100;
const MOUSE_NODE: u64 = 101;
const READER: u64 = 200;
const SECOND: u64 = 201;

fn key(usage: u16, value: i32, time_ns: u64) -> InputEvent {
    InputEvent {
        time_ns,
        kind: KEY,
        code: usage,
        value,
    }
}

fn ev(kind: u16, code: u16, value: i32) -> InputEvent {
    InputEvent {
        time_ns: 7,
        kind,
        code,
        value,
    }
}

#[test]
fn a_make_of_a_key_already_down_is_a_repeat() {
    let mut k = Keys::new();
    // A (usage 4): press, two autorepeat makes, release, press again.
    assert_eq!(k.event(4, true, 1), key(4, 1, 1));
    assert!(k.is_down(4));
    assert_eq!(k.event(4, true, 2), key(4, 2, 2));
    assert_eq!(k.event(4, true, 3), key(4, 2, 3));
    // Another key down meanwhile is its own press; the first still repeats.
    assert_eq!(k.event(0xE1, true, 4), key(0xE1, 1, 4));
    assert_eq!(k.event(4, true, 5), key(4, 2, 5));
    assert_eq!(k.event(4, false, 6), key(4, 0, 6));
    assert!(!k.is_down(4) && k.is_down(0xE1));
    assert_eq!(k.event(4, true, 7), key(4, 1, 7));
    // A release of a key not down is still a release.
    assert_eq!(k.event(5, false, 8), key(5, 0, 8));
    // Every usage below 256 has its own bit; 255 and 0 do not alias.
    assert_eq!(k.event(255, true, 9).value, 1);
    assert_eq!(k.event(0, true, 9).value, 1);
    assert_eq!(k.event(255, true, 9).value, 2);
    // Usages from 256 up are not tracked (nor panic): each make is a press.
    assert_eq!(k.event(256, true, 9).value, 1);
    assert_eq!(k.event(256, true, 9).value, 1);
    assert_eq!(k.event(u16::MAX, false, 9).value, 0);
    assert!(!k.is_down(256) && !k.is_down(u16::MAX));
}

#[test]
fn mouse_reports_are_motion_then_button_changes() {
    let mut m = Mouse::new();
    let events = |m: &mut Mouse, dx, dy, wheel, buttons| -> Vec<InputEvent> {
        m.events(dx, dy, wheel, buttons, 7).collect()
    };
    // Motion only; zero axes give nothing.
    assert_eq!(
        events(&mut m, 10, -5, 0, 0),
        vec![ev(REL, 0, 10), ev(REL, 1, -5)]
    );
    assert_eq!(events(&mut m, 0, 0, -1, 0), vec![ev(REL, 2, -1)]);
    assert_eq!(events(&mut m, 0, 0, 0, 0), vec![]);
    // Left press, held (nothing), release.
    assert_eq!(events(&mut m, 0, 0, 0, 1), vec![ev(BUTTON, 1, 1)]);
    assert_eq!(events(&mut m, 3, 0, 0, 1), vec![ev(REL, 0, 3)]);
    assert_eq!(events(&mut m, 0, 0, 0, 0), vec![ev(BUTTON, 1, 0)]);
    // Two buttons in one report, with motion first; then one released, the other held.
    assert_eq!(
        events(&mut m, 1, 1, 0, 0b101),
        vec![
            ev(REL, 0, 1),
            ev(REL, 1, 1),
            ev(BUTTON, 1, 1),
            ev(BUTTON, 3, 1)
        ]
    );
    assert_eq!(events(&mut m, 0, 0, 0, 0b100), vec![ev(BUTTON, 1, 0)]);
    // Right pressed while middle is released.
    assert_eq!(
        events(&mut m, 0, 0, 0, 0b010),
        vec![ev(BUTTON, 2, 1), ev(BUTTON, 3, 0)]
    );
    // Other bits (a 4-byte packet's buttons 4 and 5, garbage) are ignored.
    assert_eq!(events(&mut m, 0, 0, 0, 0b1111_1010), vec![]);
    assert_eq!(events(&mut m, 0, 0, 0, 0), vec![ev(BUTTON, 2, 0)]);
}

/// The nodes `kbd` and `mouse` with the device manager's node connections.
fn published() -> Nodes {
    let mut n = Nodes::new(&["kbd", "mouse"]);
    assert_eq!(n.open(None, KBD_NODE, "kbd", NODE), Ok(kind::SERVICE));
    assert_eq!(n.open(None, MOUSE_NODE, "mouse", NODE), Ok(kind::SERVICE));
    n
}

#[test]
fn one_reader_per_node_and_a_second_is_busy() {
    let mut n = published();
    assert_eq!(n.open(Some(KBD_NODE), READER, "", 0), Ok(kind::SERVICE));
    assert_eq!(n.reader(KBD), Some(READER));
    assert_eq!(n.open(Some(KBD_NODE), SECOND, "", 0), Err(BUSY));
    assert_eq!(n.reader(KBD), Some(READER));
    // The other node has its own reader.
    assert_eq!(n.open(Some(MOUSE_NODE), SECOND, "", 0), Ok(kind::SERVICE));
    assert_eq!(n.reader(MOUSE), Some(SECOND));
    // A refused open's connection key is not remembered: it closing changes nothing.
    n.closed(202);
    assert_eq!(n.reader(KBD), Some(READER));
}

#[test]
fn the_reader_closing_lets_a_new_reader_in() {
    let mut n = published();
    assert_eq!(n.open(Some(KBD_NODE), READER, "", 0), Ok(kind::SERVICE));
    assert_eq!(n.open(Some(KBD_NODE), SECOND, "", 0), Err(BUSY));
    n.push(KBD, key(4, 1, 1));
    n.closed(READER);
    assert_eq!(n.reader(KBD), None);
    assert_eq!(n.open(Some(KBD_NODE), SECOND, "", 0), Ok(kind::SERVICE));
    // What the old reader had queued is not the new reader's.
    let sent = RefCell::new(Vec::new());
    n.flush(
        0,
        |c, batch| {
            let Batch::Events(e) = batch else { panic!() };
            sent.borrow_mut().push((c, e.to_vec()));
            Ok(())
        },
        |_, _| panic!(),
    );
    assert_eq!(sent.into_inner(), vec![]);
    // The node connection closing does not touch the reader.
    n.closed(KBD_NODE);
    assert_eq!(n.reader(KBD), Some(SECOND));
}

#[test]
fn opens_are_by_name_on_outgoing_and_empty_on_a_node_connection() {
    let mut n = Nodes::new(&["kbd", "mouse"]);
    assert_eq!(n.open(None, 1, "pad", NODE), Err(NOT_FOUND));
    assert_eq!(n.open(None, 1, "", NODE), Err(NOT_FOUND));
    // NODE is never accepted off outgoing, not even on a node connection.
    let mut n = published();
    let denied = from_error(Error::AccessDenied);
    assert_eq!(n.open(Some(KBD_NODE), 2, "", NODE), Err(denied));
    assert_eq!(n.open(Some(KBD_NODE), 2, "x", 0), Err(NOT_FOUND));
    assert_eq!(n.open(Some(999), 2, "", 0), Err(UNAVAILABLE));
    assert_eq!(n.open(Some(KBD_NODE), READER, "", 0), Ok(kind::SERVICE));
    assert_eq!(n.open(Some(READER), 3, "", 0), Err(UNSUPPORTED));
    assert_eq!(n.open(Some(READER), 3, "", NODE), Err(UNSUPPORTED));
    // A reader straight on outgoing (by name) is a reader too.
    assert_eq!(n.open(None, 4, "mouse", 0), Ok(kind::SERVICE));
    assert_eq!(n.reader(MOUSE), Some(4));
}

/// Flushes `n` with a reader that takes events while `ok`; what it was sent and logged.
fn flush(n: &mut Nodes, result: Result<(), Error>) -> (Vec<(u64, usize)>, Vec<Dropping>) {
    let sent = RefCell::new(Vec::new());
    let logged = RefCell::new(Vec::new());
    n.flush(
        n.retry_at().unwrap_or(0),
        |c, batch| {
            let count = match batch {
                Batch::Events(e) => {
                    assert!((1..=MAX_EVENTS).contains(&e.len()));
                    e.len()
                }
                Batch::Reset(_) => 0,
            };
            sent.borrow_mut().push((c, count));
            result
        },
        |name, why| {
            assert_eq!(name, "kbd");
            logged.borrow_mut().push(why);
        },
    );
    (sent.into_inner(), logged.into_inner())
}

#[test]
fn a_reader_that_cannot_take_events_is_logged_once_per_episode() {
    let mut n = published();
    assert_eq!(n.open(Some(KBD_NODE), READER, "", 0), Ok(kind::SERVICE));
    // Nothing queued: nothing sent.
    assert_eq!(flush(&mut n, Ok(())), (vec![], vec![]));
    // 130 events go out as 64 + 64 + 2.
    for t in 0..130 {
        assert_eq!(n.push(KBD, key(4, 1, t)), None);
    }
    assert_eq!(
        flush(&mut n, Ok(())),
        (vec![(READER, 64), (READER, 64), (READER, 2)], vec![])
    );
    // The reader's queue is full: logged once, the rest dropped, the reader kept.
    let full = Error::ShouldWait;
    for _ in 0..3 {
        for t in 0..100 {
            n.push(KBD, key(4, 2, t));
        }
    }
    assert_eq!(
        flush(&mut n, Err(full)),
        (vec![(READER, 64)], vec![Dropping::Refused(full)])
    );
    for _ in 0..3 {
        n.push(KBD, key(4, 2, 0));
        assert_eq!(flush(&mut n, Err(full)), (vec![(READER, 0)], vec![]));
    }
    assert_eq!(n.reader(KBD), Some(READER));
    // It takes one again: the episode is over, and nothing is logged.
    n.push(KBD, key(4, 0, 0));
    assert_eq!(
        flush(&mut n, Ok(())),
        (vec![(READER, 0), (READER, 4)], vec![])
    );
    // A new episode is logged again, once.
    n.push(KBD, key(4, 1, 0));
    let poor = Error::NoMemory;
    assert_eq!(
        flush(&mut n, Err(poor)),
        (vec![(READER, 1)], vec![Dropping::Refused(poor)])
    );
    n.push(KBD, key(4, 1, 0));
    assert_eq!(flush(&mut n, Err(poor)), (vec![(READER, 0)], vec![]));
}

#[test]
fn a_reader_that_is_gone_is_not_a_drop() {
    let mut n = published();
    assert_eq!(n.open(Some(KBD_NODE), READER, "", 0), Ok(kind::SERVICE));
    for t in 0..100 {
        n.push(KBD, key(4, 1, t));
    }
    // PEER_CLOSED: stop quietly; its close follows.
    assert_eq!(
        flush(&mut n, Err(Error::PeerClosed)),
        (vec![(READER, 64)], vec![])
    );
    assert_eq!(flush(&mut n, Ok(())), (vec![], vec![]));
}

#[test]
fn the_queue_is_bounded_and_a_full_one_is_logged_once() {
    let mut n = published();
    // Without a reader every event is dropped, silently.
    for t in 0..2 * PENDING_MAX as u64 {
        assert_eq!(n.push(KBD, key(4, 1, t)), None);
    }
    assert_eq!(flush(&mut n, Ok(())), (vec![], vec![]));
    assert_eq!(n.open(Some(KBD_NODE), READER, "", 0), Ok(kind::SERVICE));
    for t in 0..PENDING_MAX as u64 {
        assert_eq!(n.push(KBD, key(4, 1, t)), None);
    }
    assert_eq!(n.push(KBD, key(4, 1, 0)), Some(("kbd", Dropping::Full)));
    assert_eq!(n.push(KBD, key(4, 1, 0)), None);
    let (sent, logged) = flush(&mut n, Ok(()));
    assert_eq!(sent, [(READER, 0), (READER, 1)]);
    assert_eq!(logged, vec![]);
    // Recovered: a full queue starts a new episode.
    for t in 0..=PENDING_MAX as u64 {
        n.push(KBD, key(4, 1, t));
    }
    assert_eq!(n.push(KBD, key(4, 1, 0)), None);
    flush(&mut n, Ok(()));
    for t in 0..PENDING_MAX as u64 {
        n.push(KBD, key(4, 1, t));
    }
    assert_eq!(n.push(KBD, key(4, 1, 0)), Some(("kbd", Dropping::Full)));
    // Out-of-range nodes are nothing.
    assert_eq!(n.push(7, key(4, 1, 0)), None);
    assert_eq!(n.reader(7), None);
}

#[test]
fn key_names() {
    assert_eq!(key_name(0x04), Some("a"));
    assert_eq!(key_name(0x1D), Some("z"));
    assert_eq!(key_name(0x1E), Some("1"));
    assert_eq!(key_name(0x26), Some("9"));
    assert_eq!(key_name(0x27), Some("0"));
    assert_eq!(key_name(0x28), Some("enter"));
    assert_eq!(key_name(0x2C), Some("space"));
    let arrows = [
        (0x4F, "right"),
        (0x50, "left"),
        (0x51, "down"),
        (0x52, "up"),
    ];
    for (usage, name) in arrows {
        assert_eq!(key_name(usage), Some(name));
    }
    let modifiers = [
        (0xE0, "left-ctrl"),
        (0xE1, "left-shift"),
        (0xE2, "left-alt"),
        (0xE4, "right-ctrl"),
        (0xE5, "right-shift"),
        (0xE6, "right-alt"),
    ];
    for (usage, name) in modifiers {
        assert_eq!(key_name(usage), Some(name));
    }
    // Everything else has no name (the reader shows the usage): every usage is total.
    let named = (0..=u16::MAX).filter(|&u| key_name(u).is_some()).count();
    assert_eq!(named, 26 + 10 + 2 + 4 + 6);
    for usage in [
        0,
        3,
        0x29,
        0x2B,
        0x2D,
        0x4E,
        0x53,
        0xE3,
        0xE7,
        0x100,
        u16::MAX,
    ] {
        assert_eq!(key_name(usage), None, "usage {usage:#x}");
    }
}

#[test]
fn motion_sums_an_interval() {
    let ev = |kind, code, value| InputEvent {
        time_ns: 0,
        kind,
        code,
        value,
    };
    let mut m = Motion::new();
    // Nothing counted: nothing to report.
    assert_eq!(m.take(), None);
    // The wheel, unknown codes and keys are ignored.
    assert!(!m.add(&ev(REL, 2, 3)));
    assert!(!m.add(&ev(REL, 9, 3)));
    assert!(!m.add(&ev(BUTTON, 0, 1)));
    assert!(!m.add(&ev(BUTTON, 4, 1)));
    assert!(!m.add(&ev(KEY, 4, 1)));
    assert_eq!(m.take(), None);
    assert!(m.add(&ev(REL, 0, 10)));
    assert!(m.add(&ev(REL, 1, -5)));
    assert!(m.add(&ev(REL, 0, 3)));
    assert!(m.add(&ev(BUTTON, 1, 1)));
    assert!(m.add(&ev(BUTTON, 3, 1)));
    assert_eq!(
        m.take(),
        Some(Summary {
            dx: 13,
            dy: -5,
            buttons: 0b101
        })
    );
    assert_eq!(m.take(), None);
    // A button change alone reports; a button released in the interval was held in it, one
    // still held counts in the next.
    assert!(m.add(&ev(BUTTON, 1, 0)));
    assert_eq!(
        m.take(),
        Some(Summary {
            dx: 0,
            dy: 0,
            buttons: 0b101
        })
    );
    assert!(m.add(&ev(BUTTON, 2, 1)));
    assert!(m.add(&ev(BUTTON, 3, 0)));
    assert_eq!(m.take().map(|s| s.buttons), Some(0b110));
    // A click within one interval shows.
    assert!(m.add(&ev(BUTTON, 1, 1)));
    assert!(m.add(&ev(BUTTON, 1, 0)));
    assert_eq!(m.take().map(|s| s.buttons), Some(0b011));
    assert!(m.add(&ev(BUTTON, 2, 0)));
    assert_eq!(m.take().map(|s| s.buttons), Some(0b010));
    assert!(m.add(&ev(REL, 0, 1)));
    assert_eq!(m.take().map(|s| s.buttons), Some(0));
    // The sums saturate.
    m.add(&ev(REL, 0, i32::MAX));
    m.add(&ev(REL, 0, i32::MAX));
    m.add(&ev(REL, 1, i32::MIN));
    m.add(&ev(REL, 1, -1));
    let s = m.take().unwrap();
    assert_eq!((s.dx, s.dy), (i32::MAX, i32::MIN));
}

fn lose_last_release(overflow: bool) {
    let mut n = published();
    n.open(Some(MOUSE_NODE), READER, "", 0).unwrap();
    n.push(MOUSE, ev(BUTTON, 1, 1));
    assert_eq!(flush(&mut n, Ok(())).0, [(READER, 1)]);
    if overflow {
        for _ in 0..PENDING_MAX {
            n.push(MOUSE, ev(REL, 0, 1));
        }
    }
    n.push(MOUSE, ev(BUTTON, 1, 0));
    if !overflow {
        n.flush(0, |_, _| Err(Error::ShouldWait), |_, _| {});
    }
    // No further IRQ. A zero count in the test trace denotes the barrier.
    assert_eq!(flush(&mut n, Ok(())).0, [(READER, 0)]);
    assert!(flush(&mut n, Ok(())).0.is_empty());
}

#[test]
fn reset_after_final_release_lost_at_pending_bound() {
    lose_last_release(true);
}

#[test]
fn reset_after_final_release_lost_at_send() {
    lose_last_release(false);
}

#[test]
fn reset_is_paced_per_reader_and_cannot_be_overtaken() {
    let mut n = published();
    n.open(Some(KBD_NODE), READER, "", 0).unwrap();
    n.open(Some(MOUSE_NODE), SECOND, "", 0).unwrap();
    n.push(KBD, key(4, 1, 1));
    flush(&mut n, Err(Error::ShouldWait));
    let at = n.retry_at().unwrap();
    n.push(KBD, key(5, 1, 2));
    n.push(MOUSE, ev(REL, 0, 9));
    n.flush(
        at - 1,
        |id, b| {
            assert_eq!(id, SECOND);
            assert!(matches!(b, Batch::Events(_)));
            Ok(())
        },
        |_, _| panic!(),
    );
    n.flush(
        at,
        |id, b| {
            assert_eq!((id, b), (READER, Batch::Reset(1)));
            Err(Error::NoMemory)
        },
        |_, _| panic!(),
    );
    assert_eq!(n.retry_at(), Some(at + crate::RETRY_NS));
    assert_eq!(flush(&mut n, Ok(())).0, [(READER, 0), (READER, 1)]);
    assert_eq!(n.retry_at(), None);
    n.push(KBD, key(5, 0, 3));
    flush(&mut n, Err(Error::ShouldWait));
    n.flush(
        n.retry_at().unwrap(),
        |_, b| {
            assert_eq!(b, Batch::Reset(2));
            Err(Error::ShouldWait)
        },
        |_, _| panic!(),
    );
    n.closed(READER);
    n.open(Some(KBD_NODE), 300, "", 0).unwrap();
    assert_eq!(n.retry_at(), None);
    assert!(flush(&mut n, Ok(())).0.is_empty());
}

#[test]
fn explicit_release_after_restart_clears_the_previous_drivers_press() {
    let mut mouse = Mouse::new();
    assert_eq!(
        mouse.virtio_button(0x110, false, 10),
        Some(InputEvent {
            kind: BUTTON,
            code: 1,
            value: 0,
            time_ns: 10,
        })
    );
    assert_eq!(mouse.virtio_button(0x110, true, 11).unwrap().value, 1);
    assert_eq!(mouse.events(0, 0, 0, 1, 12).count(), 0);
    assert_eq!(mouse.virtio_button(0x113, true, 13), None);
    assert_eq!(mouse.virtio_button(0x10f, true, 14), None);
    assert_eq!(mouse.virtio_button(0x111, true, 15).unwrap().code, 2);
    assert_eq!(mouse.virtio_button(0x112, true, 16).unwrap().code, 3);
    assert_eq!(mouse.motion([1, 0, 0], 17).count(), 1);
}

/// A notch up is 1 for VirtIO, and a notch down is 1 here.
#[test]
fn virtio_turns_the_wheel_the_other_way() {
    for (code, value, axis) in [
        (8, 1, Some((2, -1))),
        (8, -1, Some((2, 1))),
        (8, i32::MIN, Some((2, i32::MAX))),
        (0, 5, Some((0, 5))),
        (0, i32::MIN, Some((0, i32::MIN))),
        (1, -5, Some((1, -5))),
        // The sideways wheel, and the wheel in finer steps.
        (6, 1, None),
        (11, 120, None),
    ] {
        assert_eq!(Mouse::virtio_axis(code, value), axis, "{code} {value}");
    }
}

/// The device lost keys before the driver could read them.
#[test]
fn what_a_device_lost_is_one_reset_and_one_line() {
    let mut n = published();
    // Nobody reads: nobody missed anything.
    assert_eq!(n.lost(KBD), None);
    assert_eq!(n.lost(7), None);
    n.open(Some(KBD_NODE), READER, "", 0).unwrap();
    n.open(Some(MOUSE_NODE), SECOND, "", 0).unwrap();
    assert_eq!(n.retry_at(), None, "no debt from before the reader");
    n.push(KBD, key(4, 1, 1));
    n.push(MOUSE, ev(REL, 0, 9));
    assert_eq!(n.lost(KBD), Some(("kbd", Dropping::Device)));
    // Again before the reader heard of it: the same loss.
    assert_eq!(n.lost(KBD), None);
    // What was read of the line does not go without its rest. The mouse lost nothing.
    assert_eq!(
        flush(&mut n, Ok(())),
        (vec![(READER, 0), (SECOND, 1)], vec![])
    );
    n.push(KBD, key(5, 1, 2));
    assert_eq!(flush(&mut n, Ok(())).0, [(READER, 1)]);
    // The next loss is another one.
    assert_eq!(n.lost(KBD), Some(("kbd", Dropping::Device)));
    let mut resets = vec![];
    n.flush(
        0,
        |_, b| {
            resets.extend(matches!(b, Batch::Reset(2)).then_some(2));
            Ok(())
        },
        |_, _| panic!(),
    );
    assert_eq!(resets, [2]);
}

/// The reader takes nothing for now. The reset waits, and no key passes it.
#[test]
fn a_loss_that_cannot_be_told_yet_is_told_first() {
    let mut n = published();
    n.open(Some(KBD_NODE), READER, "", 0).unwrap();
    n.lost(KBD);
    assert_eq!(flush(&mut n, Err(Error::ShouldWait)).0, [(READER, 0)]);
    n.push(KBD, key(4, 1, 1));
    assert_eq!(flush(&mut n, Ok(())).0, [(READER, 0), (READER, 1)]);
}

/// The line in the log is read by others than the person who typed.
#[test]
fn the_line_of_a_loss_names_no_key_and_no_number() {
    let line = std::format!("{}", Dropping::Device);
    assert_eq!(line, "the device had no more room; input lost");
}
