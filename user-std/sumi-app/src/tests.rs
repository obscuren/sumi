use super::*;
const L: Launch = Launch {
    generation: 10,
    window: 1,
};
#[derive(Default)]
struct Log(Vec<Event<u32>>);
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
            DidBecomeKey,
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
            DidResignKey,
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
