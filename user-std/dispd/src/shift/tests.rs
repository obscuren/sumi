//! The latch on a fake clock (KuraFS 6J-3), and what a request on each connection gets.

use super::*;
use sumi_proto::HEADER_LEN;
use sumi_proto::header::set_txid;
use sumi_proto::screen::startup::{STARTUP_KEY, StartupKey};

const MS: u64 = 1_000_000;
/// The fake clock's start: not zero, so a deadline is never confused with "no time".
const T0: u64 = 1_000 * MS;

fn shift(code: u16, value: i32, at: u64) -> InputEvent {
    InputEvent {
        time_ns: at,
        kind: input::KEY,
        code,
        value,
    }
}

fn left(value: i32, at: u64) -> InputEvent {
    shift(usage::LEFT_SHIFT, value, at)
}

fn right(value: i32, at: u64) -> InputEvent {
    shift(usage::RIGHT_SHIFT, value, at)
}

/// A latch started at `T0` whose keyboard attached `after` later.
fn attached(after: u64) -> ShiftLatch {
    let mut l = ShiftLatch::new(T0);
    l.attached(T0 + after);
    l
}

#[test]
fn the_rulings_numbers() {
    assert_eq!(SHIFT_WINDOW_NS, 1_500 * MS);
    assert_eq!(KEYBOARD_WAIT_NS, 3_000 * MS);
}

#[test]
fn shift_down_held_to_the_close_is_held() {
    let mut l = attached(200 * MS);
    let close = T0 + 200 * MS + SHIFT_WINDOW_NS;
    assert_eq!(l.deadline(), Some(close));
    l.key(&left(1, T0 + 300 * MS));
    assert_eq!(l.poll(close - 1), None, "undecided before the close");
    assert_eq!(l.answer(), None);
    assert_eq!(l.poll(close), Some(StartupShift::Held));
    assert_eq!(l.deadline(), None);
    // The right Shift counts the same.
    let mut l = attached(0);
    l.key(&right(1, T0 + MS));
    assert_eq!(l.poll(T0 + SHIFT_WINDOW_NS), Some(StartupShift::Held));
}

#[test]
fn no_shift_in_the_window_is_not_held() {
    let mut l = attached(100 * MS);
    // Other keys, and other kinds on a Shift's code, change nothing.
    l.key(&shift(usage::LEFT_CTRL, 1, T0 + 200 * MS));
    l.key(&shift(0x04, 1, T0 + 200 * MS));
    l.key(&InputEvent {
        time_ns: T0 + 200 * MS,
        kind: input::BUTTON,
        code: usage::LEFT_SHIFT,
        value: 1,
    });
    assert_eq!(
        l.poll(T0 + 100 * MS + SHIFT_WINDOW_NS),
        Some(StartupShift::NotHeld)
    );
}

#[test]
fn down_then_up_inside_the_window_is_not_held() {
    let mut l = attached(0);
    l.key(&left(1, T0 + 100 * MS));
    l.key(&left(0, T0 + 900 * MS));
    assert_eq!(l.poll(T0 + SHIFT_WINDOW_NS), Some(StartupShift::NotHeld));
}

#[test]
fn one_shift_still_down_after_the_other_is_released_is_held() {
    let mut l = attached(0);
    l.key(&left(1, T0 + 100 * MS));
    l.key(&right(1, T0 + 200 * MS));
    l.key(&left(0, T0 + 300 * MS));
    assert_eq!(l.poll(T0 + SHIFT_WINDOW_NS), Some(StartupShift::Held));
}

#[test]
fn an_up_without_a_down_is_not_held() {
    let mut l = attached(0);
    l.key(&left(0, T0 + 100 * MS));
    assert_eq!(l.poll(T0 + SHIFT_WINDOW_NS), Some(StartupShift::NotHeld));
}

/// A Shift held since before the attach is seen only if the keyboard repeats it (a PS/2
/// keyboard's typematic repeat does; virtio-input sends no repeats, see the gap in the plan).
#[test]
fn a_repeat_alone_means_held_at_attach() {
    let mut l = attached(500 * MS);
    l.key(&left(2, T0 + 600 * MS));
    assert_eq!(
        l.poll(T0 + 500 * MS + SHIFT_WINDOW_NS),
        Some(StartupShift::Held)
    );
    // An odd value is neither a press nor a release.
    let mut l = attached(0);
    l.key(&left(7, T0 + MS));
    assert_eq!(l.poll(T0 + SHIFT_WINDOW_NS), Some(StartupShift::NotHeld));
}

#[test]
fn a_keyboard_that_attaches_late_is_no_keyboard() {
    // Just in time: a window.
    let mut l = attached(KEYBOARD_WAIT_NS - 1);
    let close = T0 + KEYBOARD_WAIT_NS - 1 + SHIFT_WINDOW_NS;
    assert_eq!(l.deadline(), Some(close));
    l.key(&left(1, close - 1));
    assert_eq!(l.poll(close), Some(StartupShift::Held));
    // At the deadline: none, and its keys never count.
    let mut l = attached(KEYBOARD_WAIT_NS);
    assert_eq!(l.deadline(), Some(T0 + KEYBOARD_WAIT_NS));
    l.key(&left(1, T0 + KEYBOARD_WAIT_NS + MS));
    assert_eq!(
        l.poll(T0 + KEYBOARD_WAIT_NS),
        Some(StartupShift::NoKeyboard)
    );
    // Later still, polled late.
    let mut l = attached(10_000 * MS);
    l.key(&left(1, T0 + 10_001 * MS));
    assert_eq!(l.poll(T0 + 20_000 * MS), Some(StartupShift::NoKeyboard));
}

#[test]
fn no_keyboard_within_three_seconds_is_no_keyboard() {
    let mut l = ShiftLatch::new(T0);
    assert_eq!(l.deadline(), Some(T0 + KEYBOARD_WAIT_NS));
    assert_eq!(l.poll(T0 + KEYBOARD_WAIT_NS - 1), None);
    // Keys without a keyboard (cannot happen) count for nothing.
    l.key(&left(1, T0 + MS));
    assert_eq!(
        l.poll(T0 + KEYBOARD_WAIT_NS),
        Some(StartupShift::NoKeyboard)
    );
    // A keyboard after the decision changes nothing.
    l.attached(T0 + KEYBOARD_WAIT_NS + MS);
    l.key(&left(1, T0 + KEYBOARD_WAIT_NS + 2 * MS));
    assert_eq!(l.poll(T0 + 60_000 * MS), Some(StartupShift::NoKeyboard));
}

#[test]
fn a_keyboard_before_the_deadline_moves_it_to_the_window_close() {
    let mut l = ShiftLatch::new(T0);
    assert_eq!(l.deadline(), Some(T0 + KEYBOARD_WAIT_NS));
    l.attached(T0 + 2_900 * MS);
    let close = T0 + 2_900 * MS + SHIFT_WINDOW_NS;
    assert_eq!(l.deadline(), Some(close));
    // Past the keyboard deadline but inside the window: not decided.
    assert_eq!(l.poll(T0 + KEYBOARD_WAIT_NS), None);
    assert_eq!(l.poll(close), Some(StartupShift::NotHeld));
}

#[test]
fn an_event_after_the_window_changes_nothing() {
    // Stamped at the close, read before the poll: not counted.
    let mut l = attached(0);
    let close = T0 + SHIFT_WINDOW_NS;
    l.key(&left(1, close));
    assert_eq!(l.poll(close), Some(StartupShift::NotHeld));
    // A release stamped at the close does not undo a press inside it.
    let mut l = attached(0);
    l.key(&left(1, T0 + MS));
    l.key(&left(0, close));
    assert_eq!(l.poll(close + 5 * MS), Some(StartupShift::Held));
    // After the decision: a release, a loss, another attach change nothing.
    l.key(&left(0, T0 + 2 * MS));
    l.lost();
    l.attached(close + MS);
    assert_eq!(l.poll(close + 10 * MS), Some(StartupShift::Held));
    assert_eq!(l.answer(), Some(StartupShift::Held));
    // And a press after a NotHeld decision.
    let mut l = attached(0);
    assert_eq!(l.poll(close), Some(StartupShift::NotHeld));
    l.key(&left(1, T0 + MS));
    assert_eq!(l.poll(close + MS), Some(StartupShift::NotHeld));
}

#[test]
fn only_the_first_attach_opens_the_window() {
    let mut l = attached(100 * MS);
    // The driver restarted: the window keeps its first close.
    l.lost();
    l.attached(T0 + 1_000 * MS);
    assert_eq!(l.deadline(), Some(T0 + 100 * MS + SHIFT_WINDOW_NS));
}

#[test]
fn lost_history_forgets_a_shift_seen_down() {
    let mut l = attached(0);
    l.key(&left(1, T0 + MS));
    l.lost();
    assert_eq!(l.poll(T0 + SHIFT_WINDOW_NS), Some(StartupShift::NotHeld));
    // A press after the loss counts again.
    let mut l = attached(0);
    l.key(&left(1, T0 + MS));
    l.lost();
    l.key(&right(1, T0 + 2 * MS));
    assert_eq!(l.poll(T0 + SHIFT_WINDOW_NS), Some(StartupShift::Held));
}

#[test]
fn clocks_near_the_top_do_not_wrap() {
    let mut l = ShiftLatch::new(u64::MAX - MS);
    assert_eq!(l.deadline(), Some(u64::MAX));
    l.attached(u64::MAX - MS / 2);
    assert_eq!(l.deadline(), Some(u64::MAX));
    l.key(&left(1, u64::MAX - 1));
    assert_eq!(l.poll(u64::MAX), Some(StartupShift::Held));
}

// What a request gets.

fn request(txid: u32) -> Vec<u8> {
    let mut b = vec![0u8; HEADER_LEN];
    let n = StartupKey.encode(&mut b).unwrap();
    b.truncate(n);
    set_txid(&mut b, txid).unwrap();
    b
}

fn ask_with(access: Option<Access>, msg: &[u8], handles: usize) -> Option<Ask> {
    let header = Header::decode(msg).unwrap();
    ask(access, &header, msg, handles, None)
}

#[test]
fn recovery_log_requires_the_private_channel_and_a_complete_request() {
    let mut msg = [0; HEADER_LEN];
    ShowRecoveryLog.encode(&mut msg).unwrap();
    let init = Some(Access::StartupKey);
    assert_eq!(ask_with(init, &msg, 0), Some(Ask::Ignore));
    set_txid(&mut msg, 7).unwrap();
    let header = Header::decode(&msg).unwrap();
    for answer in [
        None,
        Some(StartupShift::Held),
        Some(StartupShift::NotHeld),
        Some(StartupShift::NoKeyboard),
    ] {
        assert_eq!(
            ask(init, &header, &msg, 0, answer),
            Some(Ask::ShowRecoveryLog)
        );
    }
    let malformed = Some(Ask::Refuse(BAD_MESSAGE));
    assert_eq!(ask_with(init, &msg, 1), malformed);
    let mut longer = msg.to_vec();
    longer.push(0);
    assert_eq!(ask_with(init, &longer, 0), malformed);
    for field in [8, 12] {
        let mut bad = msg;
        bad[field] = 1;
        assert_eq!(ask_with(init, &bad, 0), malformed);
    }
}

#[test]
fn only_the_startup_key_connection_is_answered() {
    let msg = request(3);
    let header = Header::decode(&msg).unwrap();
    for answer in [
        StartupShift::Held,
        StartupShift::NotHeld,
        StartupShift::NoKeyboard,
    ] {
        assert_eq!(
            ask(Some(Access::StartupKey), &header, &msg, 0, Some(answer)),
            Some(Ask::Answer(answer))
        );
    }
    assert_eq!(
        ask(Some(Access::StartupKey), &header, &msg, 0, None),
        Some(Ask::Wait)
    );
    let stamp = sumi_proto::Stamp::default();
    let mut log = [0; HEADER_LEN];
    ShowRecoveryLog.encode(&mut log).unwrap();
    set_txid(&mut log, 7).unwrap();
    for other in [
        None,
        Some(Access::Screen),
        Some(Access::Marks),
        Some(Access::MarksNode),
        Some(Access::Prompt),
        Some(Access::PromptNode),
        Some(Access::Notice),
        Some(Access::NoticeNode),
        Some(Access::ConsentNode),
        Some(Access::Consent(stamp)),
        Some(Access::DesktopNode),
        Some(Access::Desktop(stamp)),
        Some(Access::StartupKeyNode),
    ] {
        assert_eq!(
            ask(other, &header, &msg, 0, Some(StartupShift::Held)),
            Some(Ask::Denied),
            "{other:?}"
        );
        // Denied before the bytes are looked at.
        assert_eq!(ask_with(other, &msg[..], 1), Some(Ask::Denied));
        assert_eq!(ask_with(other, &log, 0), Some(Ask::Denied));
        assert_eq!(ask_with(other, &log, 1), Some(Ask::Denied));
    }
}

#[test]
fn other_messages_are_not_the_latchs_business() {
    let mut b = [0u8; 64];
    let n = sumi_proto::screen::TakeBack.encode(&mut b).unwrap();
    set_txid(&mut b, 4).unwrap();
    for other in [None, Some(Access::Screen), Some(Access::Marks)] {
        assert_eq!(ask_with(other, &b[..n], 0), None);
    }
    // On the startup-key connection every other request is unsupported.
    assert_eq!(
        ask_with(Some(Access::StartupKey), &b[..n], 0),
        Some(Ask::Refuse(UNSUPPORTED))
    );
}

#[test]
fn a_malformed_request_or_an_event_is_not_answered_with_the_latch() {
    let good = request(5);
    // Handles, a trailing byte, flags, a status.
    assert_eq!(
        ask_with(Some(Access::StartupKey), &good, 1),
        Some(Ask::Refuse(BAD_MESSAGE))
    );
    let mut longer = good.clone();
    longer.push(0);
    assert_eq!(
        ask_with(Some(Access::StartupKey), &longer, 0),
        Some(Ask::Refuse(BAD_MESSAGE))
    );
    for (field, value) in [(12usize, 1u8), (8, 0xFF)] {
        let mut bad = good.clone();
        bad[field] = value;
        assert_eq!(
            ask_with(Some(Access::StartupKey), &bad, 0),
            Some(Ask::Refuse(BAD_MESSAGE)),
            "byte {field}"
        );
    }
    // An event: nothing to answer, on any connection.
    let event = request(0);
    for access in [Some(Access::StartupKey), Some(Access::Screen), None] {
        assert_eq!(ask_with(access, &event, 0), Some(Ask::Ignore));
    }
    assert_eq!(STARTUP_KEY, Header::decode(&good).unwrap().ordinal);
}
