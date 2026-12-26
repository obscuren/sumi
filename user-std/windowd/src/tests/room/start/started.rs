//! The person starts an app in the sheet. What they type next is for that app, or for nobody.
use super::*;
use sumi_proto::window::desktop::sheet::STARTED;

const APP: u64 = 20;

impl Stage {
    /// The program of the sheet says that it has started something.
    fn started(&mut self) {
        self.w.go(STARTED, 0);
        self.turn();
    }
}

#[test]
fn what_is_typed_after_return_is_for_the_app_that_it_starts() {
    let mut s = Stage::new();
    s.super_space();
    s.letters(&[A, ENTER]);
    s.started();
    assert_eq!(s.at(), CLOSED);
    // The app takes a second.
    s.wait(100);
    s.letters(&[B]);
    s.wait(900);
    s.comes(APP);
    s.pause();
    s.letters(&[C]);
    assert_eq!(s.heard(), [(ID, A), (ID, ENTER), (APP, C)]);
}
/// It is quick, and the sheet still lies over it. It does not go behind the window from before.
#[test]
fn an_app_that_came_before_the_sheet_went_has_the_keys_at_once() {
    let mut s = Stage::new();
    s.super_space();
    s.letters(&[A, ENTER]);
    s.comes(APP);
    assert!(s.sheet_has_keys());
    s.started();
    s.turn();
    s.letters(&[B, C]);
    let heard = [(ID, A), (ID, ENTER), (APP, B), (APP, C)];
    assert_eq!((s.at(), s.heard()), (CLOSED, heard.to_vec()));
}
/// The Return waited for the first picture with the letters.
#[test]
fn a_return_that_waited_starts_an_app_too() {
    let mut s = Stage::new();
    s.draws = false;
    s.super_space();
    s.letters(&[A, ENTER]);
    s.comes(APP);
    assert_eq!(s.heard(), []);
    s.draw();
    s.turn();
    s.turn();
    assert_eq!(s.heard(), [(ID, A), (ID, ENTER)]);
    s.started();
    s.turn();
    s.letters(&[B]);
    assert_eq!(s.heard(), [(ID, A), (ID, ENTER), (APP, B)]);
}
#[test]
fn a_click_on_a_row_starts_an_app_too() {
    let mut s = Stage::new();
    s.super_space();
    s.letters(&[A]);
    s.click_in(ID);
    s.comes(APP);
    s.started();
    s.turn();
    s.letters(&[B]);
    assert_eq!(s.heard(), [(ID, A), (APP, B)]);
}
/// The mouse and the keyboard are two devices, so the click can be read after a letter that came later.
/// The sheet has got that one, and the rest of the line is not for the app.
#[test]
fn a_click_that_is_read_late_gives_the_app_no_half_line() {
    let mut s = Stage::new();
    s.super_space();
    s.letters(&[A]);
    let clicked = s.now;
    s.wait(5);
    s.letters(&[B]);
    let read = std::mem::replace(&mut s.now, clicked);
    s.click_in(ID);
    s.now = read;
    s.comes(APP);
    s.started();
    s.turn();
    s.letters(&[C]);
    assert_eq!(s.heard(), [(ID, A), (ID, B)]);
    s.pause();
    s.letters(&[C]);
    assert_eq!(s.heard().last(), Some(&(APP, C)));
}
/// The rest of a line that was typed at one go is in the sheet by then. Its end runs nowhere.
#[test]
fn the_end_of_a_line_that_the_sheet_began_runs_in_no_app() {
    let mut s = Stage::new();
    s.super_space();
    s.letters(&[A, ENTER, B]);
    s.comes(APP);
    s.started();
    s.turn();
    s.letters(&[C, ENTER]);
    assert_eq!(s.heard(), [(ID, A), (ID, ENTER), (ID, B)]);
    s.pause();
    s.letters(&[C]);
    assert_eq!(s.heard().last(), Some(&(APP, C)));
}
/// Nothing that the person did stands behind it, so it is a sheet that closes by itself: a line
/// that they type goes on nowhere, and a window that came is behind the one from before.
#[test]
fn nobody_believes_it_without_a_return_or_a_click() {
    for how in 0..4 {
        let mut s = Stage::new();
        match how {
            0 => {
                s.super_space();
                s.letters(&[A]);
            }
            // It was for the time that the sheet was open before.
            1 => {
                s.super_space();
                s.letters(&[A, ENTER]);
                s.super_space();
                s.super_space();
            }
            // It counts once.
            2 => {
                s.super_space();
                s.letters(&[A, ENTER]);
                s.started();
                s.super_space();
            }
            // It was for another window.
            _ => {
                s.letters(&[ENTER]);
                s.super_space();
            }
        }
        s.turn();
        s.comes(APP);
        s.started();
        s.turn();
        assert_eq!(s.at(), CLOSED, "{how}");
        assert!(s.w.d.focused(1) && s.w.above(1, APP), "{how}");
    }
}
/// The sheet is open, and the person works in the window below it.
#[test]
fn a_return_in_another_window_is_not_for_the_sheet() {
    let mut s = Stage::new();
    s.super_space();
    s.click_in(1);
    s.letters(&[A, ENTER]);
    s.started();
    s.turn();
    s.letters(&[B]);
    assert_eq!(
        (s.at(), s.heard()),
        (CLOSED, vec![(1, A), (1, ENTER), (1, B)])
    );
}
/// They have gone to another window before the app was there. That one keeps the keys.
#[test]
fn a_later_choice_of_the_person_counts() {
    let mut s = Stage::new();
    s.super_space();
    s.letters(&[A, ENTER]);
    s.click_in(1);
    s.started();
    s.turn();
    s.letters(&[B]);
    assert_eq!(s.at(), CLOSED);
    assert_eq!(s.heard(), [(ID, A), (ID, ENTER), (1, B)]);
}
/// As a window it stays where it is, and the app comes over it.
#[test]
fn the_window_form_stays_and_the_app_has_the_keys() {
    for early in [false, true] {
        let mut s = Stage::window();
        s.super_space();
        s.letters(&[A, ENTER]);
        if early {
            s.comes(APP);
        }
        s.started();
        if !early {
            s.comes(APP);
        }
        s.turn();
        s.letters(&[B, ENTER]);
        assert_eq!(s.at(), WINDOW);
        let heard = [(ID, A), (ID, ENTER), (APP, B), (APP, ENTER)];
        assert_eq!(s.heard(), heard, "{early}");
    }
}
/// The app never comes. After a pause the window from before has the keys.
#[test]
fn an_app_that_never_comes_keeps_no_keys() {
    let mut s = Stage::new();
    s.super_space();
    s.letters(&[A, ENTER]);
    s.started();
    s.letters(&[B]);
    s.pause();
    s.letters(&[C]);
    assert_eq!(s.heard(), [(ID, A), (ID, ENTER), (1, C)]);
}
/// A request that was on its way when the person opened the sheet again closes nothing.
#[test]
fn it_does_not_close_what_was_just_opened() {
    let mut s = Stage::new();
    s.super_space();
    s.letters(&[A, ENTER]);
    s.draws = false;
    s.super_space();
    s.super_space();
    s.started();
    assert_eq!(s.at(), RUNNER);
}
/// The Return stands in a line that got lost, or the seat has gone since.
#[test]
fn a_return_that_was_lost_starts_nothing() {
    let mut s = Stage::new();
    s.draws = false;
    s.super_space();
    s.letters(&[A, ENTER]);
    s.letters(&[B; 80]);
    assert!(s.w.d.controls.keys.take_press(ID).is_none());
    // `Keys` alone, as the rest of the desk may forget it too.
    let mut s = Stage::new();
    s.super_space();
    s.letters(&[A, ENTER]);
    let mut keys = s.w.d.controls.keys.clone();
    assert!(keys.take_press(ID).is_some());
    s.w.d.controls.keys.epoch();
    assert!(s.w.d.controls.keys.take_press(ID).is_none());
}
/// The request was on its way when the screen was locked. Nothing opens, and it is no error: a program would
/// ask again and again.
#[test]
fn a_start_that_is_told_behind_the_lock_changes_nothing() {
    let mut s = Stage::new();
    s.super_space();
    s.letters(&[A, ENTER]);
    s.lock(true);
    assert!(s.w.try_go(STARTED, 0).is_ok());
    s.turn();
    assert_eq!(s.at(), CLOSED);
    s.lock(false);
    s.comes(APP);
    s.turn();
    assert_eq!(s.at(), CLOSED);
    s.pause();
    s.letters(&[B]);
    assert!(!s.heard().contains(&(ID, B)));
}
/// The screen was locked in between.
#[test]
fn a_lock_ends_it() {
    let mut s = Stage::new();
    s.super_space();
    s.letters(&[A, ENTER]);
    s.lock(true);
    s.lock(false);
    s.comes(APP);
    s.w.ask(1, ACTIVATE, 0);
    s.turn();
    s.started();
    s.pause();
    s.letters(&[B]);
    assert_eq!(s.heard(), [(ID, A), (ID, ENTER), (1, B)]);
}
/// It lives, as after a plain close, so a program that is short of memory has all its time again.
#[test]
fn after_a_start_the_next_opening_has_all_its_time() {
    for by_key in [false, true] {
        let mut s = Stage::new();
        s.draws = false;
        s.super_space();
        s.wait(1900);
        if by_key {
            // The person was faster than the request.
            s.super_space();
        } else {
            // The keys do not wait for the sheet any more, and it is still open without a picture.
            s.click_in(1);
            assert_eq!(s.at(), RUNNER);
        }
        s.started();
        assert_eq!((s.at(), s.failed), (CLOSED, 0));
        s.super_space();
        s.wait(2900);
        assert_eq!((s.at(), s.failed), (RUNNER, 0), "{by_key}");
        s.wait(100);
        assert_eq!(s.failed, 1, "{by_key}");
    }
    // One that is ignored gives no time.
    let mut s = Stage::new();
    s.draws = false;
    s.super_space();
    s.wait(1900);
    s.started();
    assert_eq!(s.at(), RUNNER);
    s.wait(1100);
    assert_eq!(s.failed, 1);
}
/// The person holds the edge, so the sheet stays and keeps the keys. The Return still counts when they have
/// let go.
#[test]
fn a_start_that_is_told_while_the_edge_is_held_waits_for_the_hand() {
    let mut s = Stage::new();
    s.super_space();
    s.letters(&[A, ENTER]);
    s.point(1700, s.w.d.edge() - 3);
    s.button(true);
    s.pull(100);
    assert!(s.w.d.pulling());
    s.started();
    assert_ne!(s.at(), CLOSED);
    s.button(false);
    s.letters(&[B]);
    assert_eq!(s.heard(), [(ID, A), (ID, ENTER), (ID, B)]);
    // And a Return that nothing came after.
    let mut s = Stage::new();
    s.super_space();
    s.letters(&[A, ENTER]);
    s.point(1700, s.w.d.edge() - 3);
    s.button(true);
    s.pull(100);
    s.started();
    s.button(false);
    s.comes(APP);
    s.started();
    s.turn();
    s.letters(&[B]);
    assert_eq!(s.heard(), [(ID, A), (ID, ENTER), (APP, B)]);
}
