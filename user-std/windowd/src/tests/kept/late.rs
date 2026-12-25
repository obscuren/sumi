use super::*;

mod claims;
mod owner;
mod walk;

const MS: u64 = 1_000_000;
const PAUSE: u64 = 500 * MS;
const EXIT: [u16; 5] = [8, 27, 12, 23, 40];

fn presses(routes: impl IntoIterator<Item = (u64, Routing)>) -> Vec<(u64, u16)> {
    let got = keys_of(routes);
    let pressed = got.into_iter().filter(|g| g.2 == 1);
    pressed.map(|(id, key, _)| (id, key)).collect()
}
/// A key is pressed at `pressed` and let go at once. windowd reads both at
/// `read`, or then if that is later. The presses that windows get.
fn key(d: &mut Desk, l: &AttachedDesktop, pressed: u64, read: u64, code: u16) -> Vec<(u64, u16)> {
    let now = pressed.max(read);
    d.clock(now);
    let mut got = presses(d.seat_input(l, &at(1, pressed, &tap(code))));
    got.extend(presses(d.take_kept(now)));
    got
}
/// `exit` and Return, 50 ms apart, the first at `from`.
fn exit(d: &mut Desk, l: &AttachedDesktop, from: u64, read: u64) -> Vec<(u64, u16)> {
    let each = EXIT.iter().enumerate();
    each.flat_map(|(i, &code)| key(d, l, from + 50 * i as u64 * MS, read, code))
        .collect()
}
fn exit_in(id: u64) -> Vec<(u64, u16)> {
    EXIT.map(|code| (id, code)).to_vec()
}
/// Super+Tab at T, `exit` 0.43 s later, and then the switcher's answer and the
/// frame so many milliseconds after T.
fn switch(answered: u64, shown: u64) -> (Desk, AttachedDesktop, Vec<(u64, u16)>) {
    let (mut d, l) = desk();
    choose(&mut d, &l);
    let mut got = exit(&mut d, &l, T + 430 * MS, 0);
    for ms in (700..=shown).step_by(100) {
        let now = T + ms * MS;
        d.clock(now);
        if ms == answered {
            answer(&mut d, &l, NEW).unwrap();
        }
        if ms == shown {
            present(&mut d, &l);
        }
        got.extend(presses(d.take_kept(now)));
    }
    assert!(d.focused(NEW) && d.visible(NEW));
    (d, l, got)
}

#[test]
fn keys_wait_for_a_window_that_is_known_until_it_shows() {
    for (answered, shown) in [(700, 800), (1500, 1900), (1500, 2100), (1900, 9900)] {
        let (mut d, l, got) = switch(answered, shown);
        assert_eq!(got, exit_in(NEW), "{answered} {shown}");
        assert!(!d.take_dropped(u64::MAX));
        // Nothing was dropped, so nobody has to pause.
        let next = T + (shown + 1) * MS;
        assert_eq!(key(&mut d, &l, next, 0, 6), [(NEW, 6)]);
    }
}

#[test]
fn a_window_without_a_picture_for_ten_seconds_gets_none_of_the_keys() {
    let (mut d, l) = desk();
    choose(&mut d, &l);
    d.clock(T + 700 * MS);
    answer(&mut d, &l, NEW).unwrap();
    assert_eq!(d.kept_deadline(), T + 10_000 * MS);
    assert_eq!(exit(&mut d, &l, T + 9_700 * MS, 0), []);
    assert!(d.take_kept(T + 10_000 * MS - 1).is_none());
    assert_eq!(d.kept_deadline(), T + 10_000 * MS);
    d.clock(T + 10_000 * MS);
    assert!(d.take_kept(T + 10_000 * MS).is_none());
    // Nothing wakes the loop any more, and still no key goes anywhere.
    assert_eq!(d.kept_deadline(), u64::MAX);
    assert_eq!(key(&mut d, &l, T + 11_000 * MS, 0, 8), []);
    present(&mut d, &l);
    // The line that began unseen is not run.
    assert_eq!(key(&mut d, &l, T + 11_100 * MS, 0, 40), []);
    assert!(d.take_dropped(T + 11_600 * MS));
    assert_eq!(key(&mut d, &l, T + 11_600 * MS, 0, 6), [(NEW, 6)]);
    // Pressed after the ten seconds, but before the picture, and read after it.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    answer(&mut d, &l, NEW).unwrap();
    let end = T + PICTURE;
    d.clock(end);
    assert!(d.take_kept(end).is_none());
    let shown = end + 1000 * MS;
    d.clock(shown);
    present(&mut d, &l);
    assert_eq!(key(&mut d, &l, shown - 1, shown, 40), []);
}

#[test]
fn an_answer_after_two_seconds_finds_no_keys() {
    let (mut d, l, got) = switch(2100, 2300);
    assert_eq!(got, []);
    // They were dropped when the first of them was too old.
    assert!(d.take_dropped(T + 2501 * MS));
    assert_eq!(key(&mut d, &l, T + 2501 * MS, 0, 6), [(NEW, 6)]);
    // From the late answer on the window is known, and its keys wait again.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    assert!(d.take_kept(T + LIMIT).is_none());
    d.clock(T + 2100 * MS);
    answer(&mut d, &l, NEW).unwrap();
    assert_eq!(exit(&mut d, &l, T + 2110 * MS, 0), []);
    present(&mut d, &l);
    assert_eq!(presses(d.take_kept(T + 2400 * MS)), exit_in(NEW));
}

/// windowd was behind: the time for the answer was over when it read the first
/// of the keys, all pressed within that time.
#[test]
fn keys_that_are_read_too_late_never_reach_the_window_that_was_left() {
    let (mut d, l) = desk();
    choose(&mut d, &l);
    let late = T + 2500 * MS;
    d.clock(late);
    assert!(d.take_kept(late).is_none());
    assert_eq!(exit(&mut d, &l, T + 430 * MS, late), []);
    // One pressed after the wait, and before a pause.
    assert_eq!(key(&mut d, &l, T + 1000 * MS, late, 8), []);
    assert_eq!(key(&mut d, &l, T + 1950 * MS, late, 8), []);
    assert_eq!(key(&mut d, &l, T + 2010 * MS, late, 40), []);
    // A gap between two old keys is no pause: nobody could see the loss yet.
    assert_eq!(key(&mut d, &l, T + 2510 * MS, late + 10 * MS, 40), []);
    let after = late + 10 * MS + PAUSE;
    assert!(d.take_dropped(after));
    assert_eq!(key(&mut d, &l, after, 0, 6), [(OLD, 6)]);

    // The answer comes first, and the window shows.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    d.clock(late);
    assert!(d.take_kept(late).is_none());
    answer(&mut d, &l, NEW).unwrap();
    present(&mut d, &l);
    assert!(d.take_kept(late).is_none());
    assert_eq!(exit(&mut d, &l, T + 430 * MS, late), []);

    // Both are read in one turn. Then the answer is in time for the keys.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    d.clock(late);
    answer(&mut d, &l, NEW).unwrap();
    assert_eq!(exit(&mut d, &l, T + 430 * MS, late), []);
    present(&mut d, &l);
    assert_eq!(presses(d.take_kept(late)), exit_in(NEW));
}

type Way<'a> = &'a dyn Fn(&mut Desk, &AttachedDesktop);
/// The keys were pressed before the switch failed, and are read after it.
#[test]
fn a_failed_switch_leaves_no_late_key_to_the_window_in_front() {
    let refused = |d: &mut Desk, l: &AttachedDesktop| assert!(answer(d, l, 77).is_err());
    let gone = |d: &mut Desk, _: &AttachedDesktop| d.remove_surface(SWITCHER);
    let closed = |d: &mut Desk, l: &AttachedDesktop| {
        answer(d, l, NEW).unwrap();
        d.remove_surface(NEW);
    };
    let ways: [Way; 3] = [&refused, &gone, &closed];
    for (i, way) in ways.into_iter().enumerate() {
        let (mut d, l) = desk();
        choose(&mut d, &l);
        assert_eq!(key(&mut d, &l, T + 100 * MS, 0, 8), [], "{i}");
        let now = T + 400 * MS;
        d.clock(now);
        way(&mut d, &l);
        assert!(d.take_kept(now).is_none());
        assert!(d.focused(OLD));
        assert_eq!(key(&mut d, &l, T + 300 * MS, now, 27), [], "{i}");
        // Return does not run what is left of the line.
        assert_eq!(key(&mut d, &l, T + 500 * MS, now, 40), [], "{i}");
        assert!(d.take_dropped(T + 1000 * MS));
        assert_eq!(key(&mut d, &l, T + 1000 * MS, 0, 6), [(OLD, 6)], "{i}");
    }
    // Without a key that was dropped there is no line to protect.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    d.clock(T + 400 * MS);
    refused(&mut d, &l);
    assert_eq!(key(&mut d, &l, T + 401 * MS, 0, 8), [(OLD, 8)]);
    // All that was dropped is a key that comes late.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    let now = T + 900 * MS;
    d.clock(now);
    refused(&mut d, &l);
    assert_eq!(key(&mut d, &l, T + 600 * MS, now, 8), []);
    assert_eq!(key(&mut d, &l, now + PAUSE - 1, 0, 8), []);
    assert_eq!(key(&mut d, &l, now + 2 * PAUSE, 0, 8), [(OLD, 8)]);
}

/// The window of the first switch has no picture yet when the second one fails.
#[test]
fn a_second_switch_that_fails_leaves_no_half_line_to_the_first_window() {
    let (mut d, l) = desk();
    choose(&mut d, &l);
    answer(&mut d, &l, NEW).unwrap();
    choose(&mut d, &l);
    d.clock(T + 100 * MS);
    assert!(answer(&mut d, &l, 77).is_err());
    assert_eq!(key(&mut d, &l, T + 700 * MS, 0, 8), []);
    present(&mut d, &l);
    assert_eq!(key(&mut d, &l, T + 800 * MS, 0, 40), []);
    assert_eq!(key(&mut d, &l, T + 1300 * MS, 0, 6), [(NEW, 6)]);

    // The first switch is answered when the second has waited too long.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    let tab = [(TAB, 1, SUPER), (TAB, 0, SUPER), (SUPER_KEY, 0, 0)];
    d.seat_input(&l, &at(1, T + 100 * MS, &tab));
    let now = T + 2200 * MS;
    d.clock(now);
    assert!(d.take_kept(now).is_none());
    answer(&mut d, &l, NEW).unwrap();
    assert_eq!(key(&mut d, &l, now + 100 * MS, 0, 8), []);
    present(&mut d, &l);
    assert_eq!(
        key(&mut d, &l, now + 200 * MS, 0, 40),
        [(NEW, 8), (NEW, 40)]
    );
}

/// The time for a choice is over when windowd reads the next one, which the
/// person made in that time.
#[test]
fn a_later_choice_that_is_read_late_has_its_keys() {
    let late = T + 2500 * MS;
    let expired = || {
        let (mut d, l) = desk();
        choose(&mut d, &l);
        d.clock(late);
        assert!(d.take_kept(late).is_none());
        (d, l)
    };
    let (mut d, l) = expired();
    let tab = [(TAB, 1, SUPER), (TAB, 0, SUPER), (SUPER_KEY, 0, 0)];
    d.seat_input(&l, &at(1, T + 800 * MS, &tab));
    assert_eq!(key(&mut d, &l, T + 900 * MS, 0, 8), []);
    answer(&mut d, &l, NEW).unwrap();
    answer(&mut d, &l, NEW).unwrap();
    present(&mut d, &l);
    assert_eq!(presses(d.take_kept(T + 1000 * MS)), [(NEW, 8)]);
    // Super+M brings the window behind forward.
    let (mut d, l) = expired();
    let away = [(0x10, 1, SUPER), (0x10, 0, 0)];
    d.seat_input(&l, &at(1, T + 800 * MS, &away));
    assert_eq!(key(&mut d, &l, T + 900 * MS, 0, 8), []);
    present(&mut d, &l);
    assert_eq!(presses(d.take_kept(T + 1000 * MS)), [(NEW, 8)]);
    // A new epoch has only keys of its own.
    let (mut d, l) = expired();
    d.state(state(2, true)).unwrap();
    present(&mut d, &l);
    let next = at(2, late + MS, &[(8, 1, 0)]);
    assert_eq!(presses(d.seat_input(&l, &next)), [(OLD, 8)]);
}

#[test]
fn a_line_that_lost_its_beginning_is_not_run() {
    // The 65th key drops all, and the window shows in the middle of the line.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    answer(&mut d, &l, NEW).unwrap();
    for i in 0..65 {
        assert_eq!(key(&mut d, &l, T + i * 20 * MS, 0, 8), []);
    }
    present(&mut d, &l);
    let last = T + 1400 * MS;
    assert_eq!(key(&mut d, &l, last, 0, 40), []);
    assert_eq!(key(&mut d, &l, last + PAUSE - 1, 0, 40), []);
    let last = last + PAUSE - 1;
    assert_eq!(d.dropped_deadline(), last + PAUSE);
    assert!(!d.take_dropped(last + PAUSE - 1));
    assert!(d.take_dropped(last + PAUSE));
    // One line, and only one wakeup for it.
    assert_eq!(d.dropped_deadline(), u64::MAX);
    assert!(!d.take_dropped(u64::MAX));
    assert_eq!(key(&mut d, &l, last + PAUSE, 0, 6), [(NEW, 6)]);
}

#[test]
fn the_pause_holds_for_repeats_and_for_keys_that_are_down() {
    let lost = || {
        let (mut d, l) = desk();
        choose(&mut d, &l);
        assert_eq!(key(&mut d, &l, T, 0, 8), []);
        assert!(answer(&mut d, &l, 77).is_err());
        (d, l)
    };
    let send = |d: &mut Desk, l: &AttachedDesktop, ms: u64, keys: &[(u16, i32, u16)]| {
        keys_of(d.seat_input(l, &at(1, T + ms * MS, keys)))
    };
    // A key that is held repeats, and a press after that is no pause.
    let (mut d, l) = lost();
    assert_eq!(send(&mut d, &l, 100, &[(4, 1, 0)]), []);
    assert_eq!(send(&mut d, &l, 600, &[(4, 2, 0)]), []);
    assert_eq!(send(&mut d, &l, 700, &[(4, 0, 0)]), []);
    assert_eq!(send(&mut d, &l, 1000, &[(5, 1, 0), (5, 0, 0)]), []);
    assert_eq!(send(&mut d, &l, 1500, &[(6, 1, 0)]), [(OLD, 6, 1)]);
    assert_eq!(send(&mut d, &l, 1501, &[(6, 0, 0)]), [(OLD, 6, 0)]);
    // Shift was not heard, so a letter would come without it.
    let (mut d, l) = lost();
    assert_eq!(send(&mut d, &l, 100, &[(0xe1, 1, 0)]), []);
    assert_eq!(send(&mut d, &l, 900, &[(4, 1, 0), (4, 0, 0)]), []);
    assert_eq!(send(&mut d, &l, 950, &[(0xe1, 0, 0)]), []);
    assert_eq!(send(&mut d, &l, 1400, &[(4, 1, 0)]), [(OLD, 4, 1)]);
    // A release goes to the window that has the press.
    let (mut d, l) = desk();
    assert_eq!(send(&mut d, &l, 0, &[(4, 1, 0)]), [(OLD, 4, 1)]);
    d.keys_lost();
    assert_eq!(send(&mut d, &l, 1, &[(4, 2, 0), (5, 1, 0)]), []);
    assert_eq!(send(&mut d, &l, 2, &[(5, 0, 0), (4, 0, 0)]), [(OLD, 4, 0)]);
}

/// What the person chooses is no loss: no pause, and no line in the log.
#[test]
fn another_choice_drops_the_keys_without_a_pause() {
    let (mut d, l) = three();
    choose(&mut d, &l);
    assert_eq!(key(&mut d, &l, T, 0, 8), []);
    point(&mut d, 940, 80);
    assert_eq!(click_and_type(&mut d, &l, 27), [(SIDE, 27, 1)]);
    assert_eq!(d.dropped_deadline(), u64::MAX);

    let (mut d, l) = desk();
    choose(&mut d, &l);
    assert_eq!(key(&mut d, &l, T, 0, 8), []);
    choose(&mut d, &l);
    assert_eq!(key(&mut d, &l, T, 0, 27), []);
    assert!(answer(&mut d, &l, NEW).is_ok() && answer(&mut d, &l, OLD).is_ok());
    assert_eq!(presses(d.take_kept(T)), [(OLD, 27)]);
    assert_eq!(d.dropped_deadline(), u64::MAX);

    // A click that is read late counts from where it stands among the keys.
    let (mut d, l) = three();
    choose(&mut d, &l);
    let late = T + 2500 * MS;
    d.clock(late);
    assert!(d.take_kept(late).is_none());
    point(&mut d, 940, 80);
    let mut click = batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]);
    for e in &mut click.input.events {
        e.time_ns = T + 800 * MS;
    }
    d.seat_input(&l, &click);
    assert_eq!(key(&mut d, &l, T + 900 * MS, late, 27), [(SIDE, 27)]);
}

#[test]
fn a_shortcut_works_in_the_pause() {
    let (mut d, l) = desk();
    d.keys_lost();
    let now = T + 100 * MS;
    let mut got = keys_of(d.seat_input(&l, &at(1, T, &tap(8))));
    let tab = [
        (SUPER_KEY, 1, SUPER),
        (TAB, 1, SUPER),
        (TAB, 0, SUPER),
        (SUPER_KEY, 0, 0),
    ];
    got.extend(keys_of(d.seat_input(&l, &at(1, now, &tab))));
    d.clock(now);
    answer(&mut d, &l, NEW).unwrap();
    present(&mut d, &l);
    got.extend(keys_of(d.take_kept(now)));
    assert_eq!(got, []);
    // Return ends the switcher as ever, and chooses nothing.
    let end = [
        (SUPER_KEY, 1, SUPER),
        (TAB, 1, SUPER),
        (TAB, 0, SUPER),
        (0x28, 1, SUPER),
        (0x28, 0, SUPER),
        (SUPER_KEY, 0, 0),
    ];
    d.seat_input(&l, &at(1, now, &end));
    assert_eq!(d.kept_deadline(), u64::MAX);
    // It counts as a key, so the pause is over half a second after it.
    assert_eq!(key(&mut d, &l, now + PAUSE - 1, 0, 8), []);
    assert_eq!(key(&mut d, &l, now + 2 * PAUSE, 0, 6), [(NEW, 6)]);
}

#[test]
fn a_new_epoch_ends_the_pause_and_the_line_is_still_written() {
    let (mut d, l) = desk();
    choose(&mut d, &l);
    assert_eq!(key(&mut d, &l, T, 0, 8), []);
    assert!(answer(&mut d, &l, 77).is_err());
    d.state(state(2, false)).unwrap();
    d.state(state(3, true)).unwrap();
    present(&mut d, &l);
    let next = at(3, T + 1, &[(27, 1, 0)]);
    assert_eq!(keys_of(d.seat_input(&l, &next)), [(OLD, 27, 1)]);
    assert!(d.take_dropped(T + PAUSE + 1));
    // What waits when the screen is locked is no loss.
    choose_at(&mut d, &l, 3);
    assert_eq!(keys_of(d.seat_input(&l, &at(3, T + 2, &tap(8)))), []);
    d.state(state(4, false)).unwrap();
    assert_eq!(d.dropped_deadline(), u64::MAX);
    // The switch failed late, but the person had pressed this after the lock.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    let late = T + 1500 * MS;
    d.clock(late);
    assert!(answer(&mut d, &l, 77).is_err());
    d.state(state(2, false)).unwrap();
    d.state(state(3, true)).unwrap();
    present(&mut d, &l);
    d.seen_at(T + 800 * MS);
    let next = at(3, T + 900 * MS, &[(27, 1, 0)]);
    assert_eq!(keys_of(d.seat_input(&l, &next)), [(OLD, 27, 1)]);
}
fn choose_at(d: &mut Desk, l: &AttachedDesktop, epoch: u64) {
    d.seat_input(l, &at(epoch, T + 2, &SWITCHES));
}
fn tab_at(d: &mut Desk, l: &AttachedDesktop, time: u64) {
    d.seat_input(l, &at(1, time, &SWITCHES));
}
const SWITCHES: [(u16, i32, u16); 3] = [(TAB, 1, SUPER), (TAB, 0, SUPER), (SUPER_KEY, 0, 0)];

fn small(d: &mut Desk, l: &AttachedDesktop, id: u64) {
    let place = Rect {
        x: 860,
        y: 40,
        w: 160,
        h: 100,
    };
    publish(d, l, id, place);
}

/// No window, or none that has the keys. One opens in the middle of the line.
#[test]
fn a_line_typed_for_nobody_does_not_end_in_a_window() {
    for beside in [false, true] {
        let (mut d, l) = desk();
        if beside {
            point(&mut d, 1000, 700);
            d.seat_input(&l, &batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]));
            assert!(d.keys().is_none() && d.front() == Some(OLD));
        } else {
            d.remove_surface(OLD);
            d.remove_surface(NEW);
        }
        assert_eq!(key(&mut d, &l, T, 0, 8), []);
        small(&mut d, &l, SIDE);
        present(&mut d, &l);
        assert_eq!(key(&mut d, &l, T + 100 * MS, 0, 40), [], "{beside}");
        assert_eq!(key(&mut d, &l, T + 600 * MS, 0, 6), [(SIDE, 6)]);
    }
}

/// A login, or the way back from a console: the first frame is still to come.
#[test]
fn a_line_that_begins_before_the_first_frame_is_not_run() {
    let (mut d, l) = desk();
    d.state(state(2, false)).unwrap();
    d.state(state(3, true)).unwrap();
    let press = |d: &mut Desk, ms: u64, code| {
        let routes = d.seat_input(&l, &at(3, T + ms * MS, &tap(code)));
        presses(routes)
    };
    assert_eq!(press(&mut d, 0, 8), []);
    present(&mut d, &l);
    assert_eq!(press(&mut d, 100, 40), []);
    assert_eq!(press(&mut d, 600, 6), [(OLD, 6)]);
    // Pressed before the frame, and read after it.
    d.state(state(4, false)).unwrap();
    d.state(state(5, true)).unwrap();
    d.clock(T + 2000 * MS);
    present(&mut d, &l);
    let press = |d: &mut Desk, ms: u64| d.seat_input(&l, &at(5, T + ms * MS, &tap(6)));
    assert_eq!(presses(press(&mut d, 1999)), []);
    assert_eq!(presses(press(&mut d, 2500)), [(OLD, 6)]);
}

/// Super, Shift and the like are no text. Super+Tab begins with one, also when
/// no window has the keys, and what is typed after it waits as always.
#[test]
fn a_modifier_alone_is_no_loss() {
    let (mut d, l) = desk();
    small(&mut d, &l, SIDE);
    choose(&mut d, &l);
    assert_eq!(key(&mut d, &l, T + MS, 0, 8), []);
    answer(&mut d, &l, NEW).unwrap();
    present(&mut d, &l);
    assert_eq!(presses(d.take_kept(T + 2 * MS)), [(NEW, 8)]);
    assert_eq!(d.dropped_deadline(), u64::MAX);
    // After ten seconds without a picture the next Super+Tab is a new start.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    answer(&mut d, &l, NEW).unwrap();
    let now = T + PICTURE;
    d.clock(now);
    assert!(d.take_kept(now).is_none());
    let tab = [
        (SUPER_KEY, 1, SUPER),
        (TAB, 1, SUPER),
        (TAB, 0, SUPER),
        (SUPER_KEY, 0, 0),
    ];
    d.seat_input(&l, &at(1, now, &tab));
    assert_eq!(key(&mut d, &l, now + MS, 0, 8), []);
    answer(&mut d, &l, OLD).unwrap();
    present(&mut d, &l);
    assert_eq!(presses(d.take_kept(now + 2 * MS)), [(OLD, 8)]);
}

/// Each window costs the person half a second. Then a key arrives, also if the last
/// window has not been closed for long.
#[test]
fn a_program_that_opens_windows_all_the_time_cannot_keep_the_keyboard() {
    let (mut d, l) = desk();
    let mut now = T;
    for id in 30..60 {
        assert_eq!(key(&mut d, &l, now, 0, 8), [(OLD, 8)]);
        small(&mut d, &l, id);
        present(&mut d, &l);
        assert_eq!(key(&mut d, &l, now + MS, 0, 8), []);
        now += MS + PAUSE;
        assert_eq!(key(&mut d, &l, now, 0, 6), [(id, 6)]);
        d.remove_surface(id);
        present(&mut d, &l);
        assert_eq!(key(&mut d, &l, now + MS, 0, 8), []);
        now += MS + PAUSE;
    }
}

/// The launcher does not show yet. Its name would lose the first letters.
#[test]
fn text_for_a_launcher_that_does_not_show_yet_is_lost_whole() {
    let (mut d, l) = desk();
    bind_launcher(&mut d);
    let start = [(SPACE, 1, SUPER), (SPACE, 0, SUPER)];
    assert_eq!(feed(&mut d, &l, &start), []);
    assert_eq!(key(&mut d, &l, T + 10 * MS, 0, 8), []);
    show_launcher(&mut d, &l);
    assert_eq!(key(&mut d, &l, T + 60 * MS, 0, 40), []);
    assert!(d.take_dropped(T + 560 * MS));
    assert_eq!(key(&mut d, &l, T + 560 * MS, 0, 6), [(LAUNCHER, 6)]);
}

/// The person chose the window with the mouse: with the button in the title of the
/// one in front, in its menu, or at the bar, which brings one forward or takes the
/// one in front away.
#[test]
fn keys_wait_for_a_covered_window_that_was_chosen_with_the_mouse() {
    let click = batch(1, &[(BUTTON, 1, 1), (BUTTON, 1, 0)]);
    for way in 0..4 {
        let (mut d, l) = desk();
        publish_bar(&mut d, &l);
        present(&mut d, &l);
        assert!(d.focused(OLD));
        d.clock(T);
        if way < 2 {
            point(&mut d, 500, l.height - 10);
            d.seat_input(&l, &click);
            let minimize = Manage {
                operation: sumi_proto::window::desktop::SET_STATE,
                value: sumi_proto::window::desktop::MINIMIZED,
                ..activate(OLD)
            };
            let q = if way == 0 { activate(NEW) } else { minimize };
            let rights = budget::grants(Component::Panel);
            d.manage_by(BAR, &l, rights, 1, &q, Ok(())).unwrap();
        } else {
            let (x, y) = if way == 2 {
                let g = d.scene.unwrap().layers.top().unwrap().image.geometry;
                let outer = g.outer();
                let minimize = (outer.x..outer.x + outer.w)
                    .find(|&x| g.pick(x, outer.y + 14, false) == crate::state::Hit::Minimize);
                (minimize.unwrap() + 2, outer.y + 14)
            } else {
                assert_eq!(feed(&mut d, &l, &[(0x29, 1, SUPER), (0x29, 0, 0)]), []);
                let b = d.scene.unwrap().menu.unwrap().bounds;
                let rows = (b.y..b.y + b.h).step_by(4);
                let mut at = rows.map(|y| (b.x + 5, y));
                at.find(|&(x, y)| {
                    let mut menu = d.scene.unwrap().menu.unwrap();
                    menu.point(x, y);
                    menu.button(x, y, true);
                    menu.button(x, y, false) == Some(0x11)
                })
                .unwrap()
            };
            point(&mut d, x, y);
            d.seat_input(&l, &click);
        }
        assert!(d.focused(NEW), "{way}");
        assert_eq!(exit(&mut d, &l, T + 10 * MS, 0), [], "{way}");
        present(&mut d, &l);
        assert_eq!(presses(d.take_kept(T + 300 * MS)), exit_in(NEW), "{way}");
        assert_eq!(d.dropped_deadline(), u64::MAX);
    }
}

/// A client did not take its input. It has a new focus when it reads again.
#[test]
fn keys_that_a_client_lost_are_followed_by_a_pause() {
    let (mut d, l) = desk();
    assert_eq!(key(&mut d, &l, T, 0, 8), [(OLD, 8)]);
    d.keys_lost();
    assert_eq!(key(&mut d, &l, T + PAUSE - 1, 0, 40), []);
    let last = T + PAUSE - 1;
    assert_eq!(key(&mut d, &l, last + PAUSE, 0, 6), [(OLD, 6)]);
    assert!(!d.take_dropped(last + PAUSE));
    assert!(d.take_dropped(last + 2 * PAUSE));
}

/// windowd was so far behind that the half second was over before the loss. Nobody
/// could have looked at the line in it.
#[test]
fn a_pause_from_before_the_loss_does_not_count() {
    let late = T + 4000 * MS;
    // The client takes nothing of what it is given late.
    let (mut d, l) = desk();
    assert_eq!(key(&mut d, &l, T, late, 21), [(OLD, 21)]);
    assert_eq!(key(&mut d, &l, T + 50 * MS, late, 22), [(OLD, 22)]);
    d.keys_lost();
    assert_eq!(key(&mut d, &l, T + 600 * MS, late, 40), []);
    assert_eq!(key(&mut d, &l, late + PAUSE - 1, 0, 40), []);
    let last = late + PAUSE - 1;
    assert_eq!(key(&mut d, &l, last + PAUSE, 0, 6), [(OLD, 6)]);

    // A switch has no answer. The line went on half a second after it had begun.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    d.clock(late);
    let mut got = Vec::new();
    for (ms, code) in [(1500, 4), (1600, 5), (2150, 6), (2200, 7), (2250, 40)] {
        got.extend(key(&mut d, &l, T + ms * MS, late, code));
    }
    assert_eq!(got, []);
    assert_eq!(key(&mut d, &l, late + PAUSE, 0, 6), [(OLD, 6)]);

    // The same without a delay: Return comes 10 ms after the wait has failed.
    let (mut d, l) = desk();
    choose(&mut d, &l);
    assert_eq!(key(&mut d, &l, T + LIMIT - PAUSE, 0, 8), []);
    let end = T + LIMIT;
    d.clock(end);
    assert!(d.take_kept(end).is_none());
    assert_eq!(key(&mut d, &l, end + 10 * MS, 0, 40), []);
    assert_eq!(key(&mut d, &l, end + 10 * MS + PAUSE, 0, 6), [(OLD, 6)]);
}

/// A wait ends two seconds after the choice, also if windowd notices it later.
#[test]
fn a_wait_ends_at_its_time_and_not_when_windowd_sees_it() {
    let late = T + 5000 * MS;
    let ended = || {
        let (mut d, l) = desk();
        choose(&mut d, &l);
        d.clock(late);
        assert!(d.take_kept(late).is_none());
        (d, l)
    };
    let (mut d, l) = ended();
    assert_eq!(key(&mut d, &l, T + LIMIT, late, 8), [(OLD, 8)]);
    let (mut d, l) = ended();
    assert_eq!(key(&mut d, &l, T + LIMIT - 1, late, 8), []);
    assert_eq!(key(&mut d, &l, T + LIMIT + PAUSE, late, 40), []);
}

/// The answer to a choice counts for less than two seconds.
#[test]
fn a_choice_that_is_two_seconds_old_is_not_waited_for() {
    for (after, waits) in [(LIMIT - 1, true), (LIMIT, false)] {
        let (mut d, l) = desk();
        choose(&mut d, &l);
        d.clock(T + after);
        tab_at(&mut d, &l, T + after);
        assert_eq!(key(&mut d, &l, T + after, 0, 8), []);
        // If the first one still counts, this is the answer to it.
        answer(&mut d, &l, NEW).unwrap();
        present(&mut d, &l);
        let got = presses(d.take_kept(T + after));
        assert_eq!(got.is_empty(), waits, "{after}");
    }
}

/// Both answers come too late. The person's last choice is the second one.
#[test]
fn the_last_of_two_late_answers_says_where_the_keys_go() {
    let (mut d, l) = three();
    choose(&mut d, &l);
    tab_at(&mut d, &l, T + 10 * MS);
    let late = T + 2500 * MS;
    d.clock(late);
    assert!(d.take_kept(late).is_none());
    answer(&mut d, &l, OLD).unwrap();
    answer(&mut d, &l, NEW).unwrap();
    assert!(!d.shown_to_user(NEW));
    assert_eq!(exit(&mut d, &l, late + 10 * MS, 0), []);
    present(&mut d, &l);
    let got = presses(d.take_kept(late + 300 * MS));
    assert_eq!(got, exit_in(NEW));
}

/// What was typed between the two seconds and the late answer was for the window that
/// was in front then, also if windowd reads it after the answer.
#[test]
fn a_late_answer_takes_no_key_from_before_it() {
    let (mut d, l) = desk();
    choose(&mut d, &l);
    let late = T + 4000 * MS;
    d.clock(late);
    assert!(d.take_kept(late).is_none());
    answer(&mut d, &l, NEW).unwrap();
    assert_eq!(key(&mut d, &l, T + 3500 * MS, late, 8), []);
    present(&mut d, &l);
    assert!(d.take_kept(late).is_none());
    assert_eq!(key(&mut d, &l, late + PAUSE, 0, 6), [(NEW, 6)]);
}

/// The line began in the window that was in front after the two seconds. Its end does not
/// run in the one that the late answer brings.
#[test]
fn a_late_answer_does_not_take_the_end_of_a_line() {
    let (mut d, l) = desk();
    choose(&mut d, &l);
    let late = T + 2100 * MS;
    assert_eq!(key(&mut d, &l, late, 0, 8), [(OLD, 8)]);
    assert_eq!(key(&mut d, &l, late + 50 * MS, 0, 27), [(OLD, 27)]);
    d.clock(late + 80 * MS);
    answer(&mut d, &l, NEW).unwrap();
    assert_eq!(key(&mut d, &l, late + 100 * MS, 0, 23), []);
    assert_eq!(key(&mut d, &l, late + 150 * MS, 0, 40), []);
    present(&mut d, &l);
    assert!(d.take_kept(late + 200 * MS).is_none());
    let next = late + 150 * MS + PAUSE;
    assert_eq!(key(&mut d, &l, next, 0, 6), [(NEW, 6)]);
}

/// The 65th key drops the others. What was down among them is up for everybody.
#[test]
fn a_release_never_comes_without_its_press() {
    let (mut d, l) = desk();
    choose(&mut d, &l);
    answer(&mut d, &l, NEW).unwrap();
    assert_eq!(feed(&mut d, &l, &[(4, 1, 0)]), []);
    for _ in 0..64 {
        assert_eq!(feed(&mut d, &l, &tap(5)), []);
    }
    assert_eq!(feed(&mut d, &l, &[(4, 0, 0)]), []);
    present(&mut d, &l);
    assert_eq!(keys_of(d.take_kept(T)), []);
}

/// The keys that start a program in the test desktop are not lost.
#[cfg(feature = "desktop-tests")]
#[test]
fn a_key_for_the_test_begins_no_pause() {
    let (mut d, l) = desk();
    d.remove_surface(OLD);
    d.remove_surface(NEW);
    assert_eq!(key(&mut d, &l, T, 0, 8), []);
    d.forget_loss();
    assert_eq!(d.dropped_deadline(), u64::MAX);
    small(&mut d, &l, SIDE);
    present(&mut d, &l);
    assert_eq!(key(&mut d, &l, T + MS, 0, 27), [(SIDE, 27)]);
}

/// The loop and the client are built for Sumi only, so their text is held here.
#[test]
fn the_loop_and_the_client_tell_of_keys() {
    use super::super::listing::{holds, part};
    let program = include_str!("../../program.rs");
    holds(
        &part(program, "fn run(", "\n        // A cursor never waits"),
        &[
            // Not how many: that can be the length of a password.
            "if desk.take_dropped(sumi_rt::clock_get()) { \
             let _ = debug_write(log, \"keys dropped\"); }",
            ".min(desk.dropped_deadline())",
            "desk.clock(sumi_rt::clock_get());",
            // The time of the frame, and not the one when windowd reads of it.
            "completed.time_ns = _backend.unwrap_or(shown.time_ns); \
             hub.shown(&completed, current, &desk, &seat);",
            "if current { desk.seen_at(completed.time_ns);",
            "let empty = desk.front().is_none(); \
             hub.route(desk.seat_input(layout, &batch)); \
             #[cfg(feature = \"desktop-tests\")] if empty { desk.forget_loss(); }",
        ],
    );
    let client = include_str!("../../client.rs");
    holds(
        &part(client, "pub fn input(", "\n    pub fn "),
        &[
            // One that has given its window back reads nothing more.
            "if s.closing { // It has given its window back and reads nothing more. The window \
             can // still be in front, so the person has to pause for the next one. \
             for action in &routing.actions { if let Action::Input(events) = action { \
             s.lost_keys |= crate::keyboard::types(events); } } return Ok(()); }",
            "if !s.output.takes_input(&mut s.lost) { \
             s.lost_keys |= crate::keyboard::types(&events); s.reset_edits(); continue; }",
        ],
    );
    holds(
        &part(client, "pub fn step(", "\n    pub fn "),
        &[
            "else { return Ok(()); }; // In the turn of the loss, so before windowd reads another key. \
             if std::mem::take(&mut s.lost_keys) { desk.keys_lost(); } s.quiet",
            // The desk goes by the process, so it has to know that before the window is there.
            "desk.owners.insert( self.id, crate::observe::Owner { app: self.binding.app, \
             pid: self.binding.pid, uid: self.binding.uid, }, ); desk.publish_format(",
        ],
    );
    // A window hears first that it does not have the keys.
    holds(
        &part(client, "fn install(", "\n    fn "),
        &[
            "focused: false,",
            "s.event(|b| configure.encode(b)).map_err(from_error)?; \
             s.focus(false).map_err(from_error)?; self.live = Some(s);",
        ],
    );
    holds(
        &part(client, ".map_or(0, |c| c.id);", "let visibility"),
        &["let had = s.activity.as_ref().map_or(0, |a| a.key); \
             let key = if seat.enabled { desk.key_in_family(id, child, had) } else { 0 };"],
    );
}
