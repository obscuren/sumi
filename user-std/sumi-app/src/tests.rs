use super::*;
mod termination;
const L: Launch = Launch {
    reason: sumi_proto::app::Intent::Direct,
    instance: None,
    generation: 10,
    window: 1,
};
#[derive(Default)]
struct Log(Vec<Event<u32>>);

#[test]
fn direct_window_is_bound_once_at_launch_completion() {
    let empty = Launch { generation: 0, window: 0, ..L };
    let mut d = Dispatcher::<()>::new(empty);
    assert!(!d.attach_direct(12, 3));
    assert_eq!(d.poll(), Some(Event::WillFinishLaunching(empty)));
    assert_eq!(d.poll(), Some(Event::DidFinishLaunching(empty)));
    assert!(!d.attach_direct(12, 0));
    assert!(d.attach_direct(12, 3));
    assert!(!d.attach_direct(12, 4));
    assert_eq!(d.poll(), Some(Event::Ready));
    d.opened();
    assert_eq!(d.poll(), Some(Event::DidOpen(3)));
    assert!(!d.attach_direct(13, 1));
}
impl Delegate<u32> for Log {
    fn will_finish_launching(&mut self, c: Launch) {
        self.0.push(Event::WillFinishLaunching(c))
    }
    fn did_finish_launching(&mut self, c: Launch) {
        self.0.push(Event::DidFinishLaunching(c))
    }
    fn notify(&mut self, e: Event<u32>) {
        self.0.push(e)
    }
    fn should_close(&mut self, t: Token) -> Vote {
        self.0.push(Event::ShouldClose(t));
        Vote::Allow
    }
    fn should_terminate(&mut self, t: Token) -> Vote {
        self.0.push(Event::ShouldTerminate(t));
        Vote::Allow
    }
}
fn drain(d: &mut Dispatcher<u32>, l: &mut Log, delegate: bool) {
    if delegate {
        while d.dispatch(l) {}
    } else {
        while let Some(e) = d.poll() {
            d.default_action(&e);
            l.0.push(e);
        }
    }
}
#[test]
fn appearance_changes_are_session_scoped_and_precede_redraw() {
    let mut traces = Vec::new();
    for mode in [true, false] {
        let mut d = Dispatcher::new(L);
        let mut log = Log::default();
        drain(&mut d, &mut log, mode);
        log.0.clear();
        assert!(
            d.changed(
                Launch {
                    generation: 11,
                    ..L
                },
                Change::Theme(4)
            )
            .is_err()
        );
        d.changed(L, Change::Theme(4)).unwrap();
        assert!(d.changed(L, Change::Theme(3)).is_err());
        d.changed(L, Change::Locale(1)).unwrap();
        d.changed(L, Change::Displays(2)).unwrap();
        d.redraw();
        drain(&mut d, &mut log, mode);
        assert_eq!(
            log.0,
            [
                Event::Changed(Change::Theme(4)),
                Event::Changed(Change::Locale(1)),
                Event::Changed(Change::Displays(2)),
                Event::Redraw
            ]
        );
        traces.push(log.0);
        d.changed(L, Change::Theme(5)).unwrap();
        d.lost();
        assert_eq!(d.poll(), Some(Event::DesktopLost));
        assert!(d.poll().is_none());
    }
    assert_eq!(traces[0], traces[1]);
}
fn trace(mode: bool) -> Vec<Event<u32>> {
    let mut d = Dispatcher::new(L);
    let mut log = Log::default();
    drain(&mut d, &mut log, mode);
    d.opened();
    d.opened();
    d.focus(true);
    d.focus(true);
    d.configure(2, 300, 240);
    d.configure(3, 350, 260);
    d.redraw();
    d.redraw();
    d.post(L, 1).unwrap();
    d.close();
    d.close();
    drain(&mut d, &mut log, mode);
    d.destroyed();
    d.destroyed();
    drain(&mut d, &mut log, mode);
    assert!(d.ended());
    log.0
}
#[test]
fn both_paths_deliver_one_ordered_lifecycle() {
    use Event::*;
    let t = trace(true);
    assert_eq!(t, trace(false));
    assert!(matches!(
        t.as_slice(),
        [
            WillFinishLaunching(_),
            DidFinishLaunching(_),
            Ready,
            DidOpen(1),
            WillBecomeActive,
            DidBecomeKey(1),
            DidBecomeActive,
            DidResize {
                serial: 3,
                width: 350,
                height: 260
            },
            Redraw,
            Source(1),
            ShouldClose(_),
            WillClose,
            WillResignActive,
            DidResignKey(1),
            DidResignActive,
            DidClose(1),
            LastWindowClosed,
            ShouldTerminate(_),
            WillTerminate
        ]
    ));
}
fn running() -> Dispatcher<u32> {
    let mut d = Dispatcher::new(L);
    while d.poll().is_some() {}
    d.opened();
    d.poll();
    d
}
#[test]
fn deferred_close_can_be_cancelled_once_only() {
    let mut d = running();
    d.close();
    let Some(Event::ShouldClose(t)) = d.poll() else {
        panic!()
    };
    assert!(d.decide(t, Vote::Defer));
    assert!(d.decide(t, Vote::Cancel));
    d.close();
    assert!(!d.decide(t, Vote::Allow));
    assert!(matches!(d.poll(), Some(Event::ShouldClose(_))));
}
#[test]
fn lost_desktop_invalidates_deferred_votes_and_queued_work() {
    let mut d = running();
    d.close();
    let Some(Event::ShouldClose(t)) = d.poll() else {
        panic!()
    };
    d.decide(t, Vote::Defer);
    d.post(L, 1).unwrap();
    d.lost();
    assert!(!d.decide(t, Vote::Allow));
    assert_eq!(d.poll(), Some(Event::DesktopLost));
    assert!(d.ended());
    assert!(d.poll().is_none());
}
#[test]
fn worker_results_survive_deactivation_but_do_not_cross_generation() {
    let mut d = running();
    d.focus(true);
    d.focus(false);
    while d.poll().is_some() {}
    assert_eq!(
        d.post(
            Launch {
                generation: 11,
                ..L
            },
            7
        ),
        Err(7)
    );
    d.post(L, 8).unwrap();
    assert_eq!(d.poll(), Some(Event::Source(8)));
    d.close();
    while let Some(e) = d.poll() {
        d.default_action(&e);
    }
    d.destroyed();
    assert_eq!(d.post(L, 9), Err(9));
}
#[test]
fn committed_quit_skips_a_second_close_vote() {
    let mut d = running();
    d.quit();
    let Some(Event::ShouldTerminate(t)) = d.poll() else {
        panic!()
    };
    assert!(d.decide(t, Vote::Allow));
    assert_eq!(d.poll(), Some(Event::WillTerminate));
    assert_eq!(d.poll(), Some(Event::WillClose));
    d.destroyed();
    assert_eq!(d.poll(), Some(Event::DidClose(1)));
    assert!(d.ended());
    assert_eq!(d.poll(), None)
}

#[test]
fn queued_worker_and_redraw_do_not_reach_a_destroyed_target() {
    let mut d = running();
    d.close();
    let Some(Event::ShouldClose(token)) = d.poll() else {
        panic!()
    };
    assert!(d.decide(token, Vote::Defer));
    d.post(L, 8).unwrap();
    d.redraw();
    d.configure(3, 360, 240);
    assert!(d.decide(token, Vote::Allow));
    assert_eq!(d.poll(), Some(Event::WillClose));
    d.destroyed();
    assert_eq!(d.post(L, 9), Err(9));
    assert_eq!(d.poll(), Some(Event::DidClose(L.window)));
    assert_eq!(d.poll(), Some(Event::LastWindowClosed));
}

#[test]
fn resize_callbacks_preserve_input_order_and_only_fire_once() {
    #[derive(Default)]
    struct Resizes(Vec<u64>);
    impl Delegate<u32> for Resizes {
        fn did_resize(&mut self, serial: u64, _: u32, _: u32) {
            self.0.push(serial);
        }
        fn notify(&mut self, event: Event<u32>) {
            if let Event::Source(v) = event {
                self.0.push(u64::from(v))
            } else {
                panic!("unexpected delivery {event:?}")
            }
        }
    }
    let mut d = running();
    let mut log = Resizes::default();
    d.configure(1, 320, 200);
    d.configure(2, 340, 220);
    d.post(L, 33).unwrap();
    d.configure(3, 360, 240);
    while d.dispatch(&mut log) {}
    assert_eq!(log.0, [2, 33, 3]);
}

#[test]
fn bounded_post_returns_undelivered_work_to_its_producer() {
    let mut d = running();
    for i in 0..64 {
        d.post(L, i).unwrap();
    }
    assert_eq!(d.post(L, 64), Err(64));
    assert_eq!(d.poll(), Some(Event::Source(0)));
    d.post(L, 64).unwrap();
    for i in 1..=64 {
        assert_eq!(d.poll(), Some(Event::Source(i)));
    }
}

#[test]
fn inspector_does_not_deactivate_document_app_and_responder_is_local() {
    use Event::*;
    let mut d = running();
    let mut log = Log::default();
    let mut a = Activity {
        generation: 10,
        serial: 1,
        main: 1,
        key: 1,
        child: 0,
        main_visibility: VISIBLE,
        child_visibility: OFF_DESK,
    };
    assert!(d.activity(&a));
    drain(&mut d, &mut log, true);
    assert_eq!(d.main_window(), Some(1));
    assert_eq!(d.key_window(), Some(1));
    assert!(d.active());
    assert!(d.set_responder(1, Some(12)));
    assert!(!d.set_responder(7, Some(13)));
    assert_eq!(d.responder(), Some(12));
    log.0.clear();
    drain(&mut d, &mut log, true);
    assert_eq!(log.0, vec![ResponderChanged(1, Some(12))]);
    log.0.clear();
    a.serial += 1;
    a.key = 2;
    a.child = 2;
    a.child_visibility = VISIBLE;
    assert!(d.activity(&a));
    assert_eq!(d.main_window(), Some(1));
    assert_eq!(d.key_window(), Some(2));
    assert!(d.active());
    assert_eq!(d.responder(), None);
    assert!(d.set_responder(2, Some(52)));
    drain(&mut d, &mut log, true);
    assert!(log.0.contains(&DidOpen(2)));
    assert!(log.0.contains(&DidResignKey(1)));
    assert!(log.0.contains(&DidBecomeKey(2)));
    assert!(!log.0.contains(&DidBecomeActive) && !log.0.contains(&DidResignActive));
    assert!(!d.activity(&a));
    a.serial += 1;
    a.generation = 11;
    assert!(!d.activity(&a));
    a.generation = 10;
    a.key = 0;
    a.child_visibility = OFF_DESK;
    a.main_visibility = OFF_DESK;
    log.0.clear();
    assert!(d.activity(&a));
    drain(&mut d, &mut log, false);
    assert_eq!(
        log.0,
        [
            WillResignActive,
            DidResignKey(2),
            DidResignActive,
            VisibilityChanged(1, OFF_DESK),
            VisibilityChanged(2, OFF_DESK),
        ]
    );
    // Lock while away leaves the same off-desk state. Neither a fresh
    // hidden snapshot nor a delayed pre-lock one may reactivate the app.
    a.serial += 1;
    assert!(d.activity(&a));
    a.key = 2;
    a.child_visibility = VISIBLE;
    a.main_visibility = VISIBLE;
    let stale = Activity { serial: 2, ..a };
    assert!(!d.activity(&stale));
    assert_eq!(d.main_window(), Some(1));
    assert_eq!(d.key_window(), None);
    assert!(!d.active());
    assert_eq!(d.responder(), None);
    assert_eq!(d.poll(), None);
    a.serial += 1;
    assert!(d.activity(&a));
    assert_eq!(d.main_window(), Some(1));
    assert_eq!(d.key_window(), Some(2));
    assert_eq!(d.responder(), Some(52));
    log.0.clear();
    drain(&mut d, &mut log, true);
    assert_eq!(
        log.0,
        [
            WillBecomeActive,
            DidBecomeKey(2),
            DidBecomeActive,
            VisibilityChanged(1, VISIBLE),
            VisibilityChanged(2, VISIBLE),
        ]
    );
    a.serial += 1;
    a.key = 1;
    a.child = 0;
    a.child_visibility = OFF_DESK;
    assert!(d.activity(&a));
    assert_eq!(d.responder(), Some(12));
    log.0.clear();
    drain(&mut d, &mut log, true);
    assert!(log.0.contains(&DidClose(2)));
    assert!(!log.0.contains(&LastWindowClosed));
    d.lost();
    assert_eq!(d.main_window(), None);
    assert_eq!(d.key_window(), None);
    assert!(!d.activity(&a));
}

/// The snapshot of a visible window, and whether it has the keys.
fn seen(serial: u64, key: bool) -> Activity {
    Activity {
        generation: L.generation,
        serial,
        main: L.window,
        key: if key { L.window } else { 0 },
        child: 0,
        main_visibility: VISIBLE,
        child_visibility: OFF_DESK,
    }
}
/// What a window gives that opens in front: it is active only once it is open.
const IN_FRONT: [Event<u32>; 5] = [
    Event::DidOpen(1),
    Event::WillBecomeActive,
    Event::DidBecomeKey(1),
    Event::DidBecomeActive,
    Event::VisibilityChanged(1, VISIBLE),
];
fn started() -> Dispatcher<u32> {
    let mut d = Dispatcher::new(L);
    while d.poll().is_some() {}
    d
}
fn rest(mut d: Dispatcher<u32>) -> Vec<Event<u32>> {
    std::iter::from_fn(move || d.poll()).collect()
}

/// `windowd` takes no question from a window without a picture. So keys that come before that do not
/// make the app active.
#[test]
fn keys_before_the_first_picture_wait_for_it() {
    for picture_first in [true, false] {
        let mut d = started();
        d.focus(true);
        assert_eq!((d.poll(), d.key_window()), (None, None));
        if picture_first {
            d.opened();
        }
        assert!(d.activity(&seen(1, true)));
        d.opened();
        d.focus(true);
        assert_eq!(rest(d), IN_FRONT);
    }
    // Another window came to the front before the picture was there.
    let mut d = started();
    d.focus(true);
    d.opened();
    assert!(d.activity(&seen(1, false)));
    d.focus(false);
    assert_eq!(
        rest(d),
        [Event::DidOpen(1), Event::VisibilityChanged(1, VISIBLE)]
    );
}

#[test]
fn keys_after_the_first_picture_make_the_app_active_once() {
    let mut d = started();
    d.opened();
    assert_eq!((d.poll(), d.poll()), (Some(Event::DidOpen(1)), None));
    d.focus(true);
    assert!(d.activity(&seen(1, true)));
    assert_eq!(rest(d), IN_FRONT[1..]);
    // The snapshot can come before the keys, and with the picture.
    let mut d = started();
    assert!(d.activity(&seen(1, true)));
    d.focus(true);
    d.opened();
    assert_eq!(rest(d), IN_FRONT);
}

#[test]
fn fullscreen_callback_tracks_configures_once_in_both_paths() {
    for delegate in [true, false] {
        let mut d = running();
        let mut log = Log::default();
        for (serial, full) in [(1, false), (2, true), (3, true), (4, false)] {
            let c = sumi_proto::window::Configure {
                serial,
                width: 640,
                height: 400,
                scale: 1,
                state: if full {
                    sumi_proto::window::FULLSCREEN
                } else {
                    sumi_proto::window::NORMAL
                },
            };
            d.configured(&c);
            drain(&mut d, &mut log, delegate);
        }
        let states = log
            .0
            .into_iter()
            .filter_map(|e| {
                if let Event::FullscreenChanged(id, full) = e {
                    Some((id, full))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        assert_eq!(states, vec![(1, true), (1, false)]);
    }
}

#[cfg(feature = "std")]
#[test]
fn hidden_worker_completion_is_delivered_on_the_ui_thread_without_reentry() {
    use notifications::Center;
    use std::{cell::RefCell, thread};

    let mut d = running();
    d.focus(true);
    assert!(d.activity(&Activity {
        generation: L.generation,
        serial: 1,
        main: L.window,
        key: 0,
        child: 0,
        main_visibility: OFF_DESK,
        child_visibility: OFF_DESK,
    }));
    while d.poll().is_some() {}

    let ui = thread::current().id();
    let center = Center::default();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let _listener = center
        .observe(&seen, move |seen, value, center| {
            assert_eq!(thread::current().id(), ui);
            seen.borrow_mut().push(*value);
            if *value == 7 {
                center.post(8).unwrap();
                assert!(!center.deliver_one());
            }
        })
        .unwrap();

    // The port inbox is Sumi-only. Transfer just the owned result here.
    let worker = thread::spawn(move || {
        assert_ne!(thread::current().id(), ui);
        (L, 7)
    });
    let (target, result) = worker.join().unwrap();
    d.post(target, result).unwrap();
    let Some(Event::Source(value)) = d.poll() else {
        panic!("missing hidden completion")
    };
    center.post(value).unwrap();
    assert!(center.deliver_one());
    assert_eq!(*seen.borrow(), [7]);
    assert!(center.deliver_one());
    assert_eq!(*seen.borrow(), [7, 8]);
    assert!(!center.deliver_one());
    assert!(!d.active());
    assert_eq!(d.poll(), None);
}

#[cfg(feature = "std")]
#[test]
fn worker_finishing_after_target_destruction_cannot_notify_a_live_subscription() {
    use notifications::Center;
    use std::{sync::mpsc, thread};

    let mut d = running();
    let center = Center::default();
    let target = Rc::new(());
    let _listener = center
        .observe(&target, |_, _, _| panic!("late notification"))
        .unwrap();
    let (finish, wait) = mpsc::channel();
    let worker = thread::spawn(move || {
        wait.recv().unwrap();
        (L, 9)
    });
    d.close();
    drain(&mut d, &mut Log::default(), true);
    d.destroyed();
    drop(target);
    finish.send(()).unwrap();
    let (launch, result) = worker.join().unwrap();
    assert_eq!(d.post(launch, result), Err(9));
    assert_eq!(d.poll(), Some(Event::DidClose(L.window)));
    assert_eq!(d.poll(), Some(Event::LastWindowClosed));
    center.post(result).unwrap();
    assert!(center.deliver_one());
}

#[cfg(feature = "std")]
#[test]
fn ui_dispatch_and_observation_stay_thread_local_even_for_sendable_messages() {
    // Inference becomes ambiguous if either type ever implements Send or Sync.
    trait ThreadLocal<Marker> {
        fn check() {}
    }
    impl<T> ThreadLocal<()> for T {}
    impl<T: Send> ThreadLocal<u8> for T {}
    impl<T: Sync> ThreadLocal<u16> for T {}

    <Dispatcher<u32> as ThreadLocal<_>>::check();
    <notifications::Center<u32> as ThreadLocal<_>>::check();
}
