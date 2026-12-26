use super::*;
use crate::{Instance, Intent, Owner, Profile, STARTUP, Session, Stamp, Ticket};
use sumi_proto::{
    NOT_FOUND,
    app::{Event, Packet, Reply},
    window::starting::Shown,
};

const SECOND: u64 = 1_000_000_000;

/// A session as `appd` has it, with an app beside Kokoro.
struct Login {
    now: u64,
    session: Session<()>,
    rule: Handover,
    /// Whether the desktop is on the screen, and how long it was.
    shown: Shown,
}
impl Login {
    fn new(programs: bool) -> Self {
        let mut login = Self {
            now: SECOND,
            session: Session::new(7, 1000).unwrap(),
            rule: Handover::new(programs),
            shown: Shown {
                now: true,
                time_ns: 0,
            },
        };
        // The launcher has the key and its list, and nobody has opened it.
        if !programs {
            login.rule.launcher(false);
        }
        login
    }
    fn start(&mut self, installation: u8) -> Ticket {
        let profile = Profile {
            installation: [installation; 32],
            multiple: false,
            document: false,
            background: false,
        };
        let until = self.now + STARTUP;
        let t = self
            .session
            .submit(profile, None, Intent::Launch, self.now, until, ())
            .unwrap();
        self.session.bind(t.instance, owner(t.instance)).unwrap();
        t
    }
    /// What `settle_starter` does when Kokoro is due.
    fn start_kokoro(&mut self) -> Instance {
        assert!(self.rule.due());
        self.rule.started();
        let i = self.start(1).instance;
        self.session.sheet = Some(i);
        i
    }
    fn answers(&mut self, i: Instance) {
        let Owner { pid, app, uid } = owner(i);
        let stamp = Stamp {
            pid,
            app,
            uid,
            ..Default::default()
        };
        let ready = Packet {
            instance: i,
            request: 0,
            event: Event::Ready(Intent::Launch.bit()),
        };
        self.session.receive(i, &stamp, ready, self.now).unwrap();
        if self.session.sheet == Some(i) {
            self.rule.ready();
        }
        // The start itself, if it still counts.
        let Some((asked, _)) = self.session.next(i, self.now) else {
            return;
        };
        let done = Packet {
            request: asked.request,
            event: Event::Complete(Reply::Handled),
            ..ready
        };
        self.session.receive(i, &stamp, done, self.now).unwrap();
    }
    /// So much later. Whoever is not ready by then is ended, as in `step`.
    fn later(&mut self, ns: u64) -> Vec<Instance> {
        self.now += ns;
        if self.shown.now {
            self.shown.time_ns += ns;
        }
        let shown = self.shown;
        let dead = self.session.expire(self.now, |_| Ok(shown));
        for i in &dead {
            if self.session.sheet == Some(*i) {
                self.session.sheet = None;
                self.rule.hangs();
                self.rule.ended(self.now);
            }
        }
        dead
    }
    /// It ends by itself.
    fn crash(&mut self) {
        let i = self.session.sheet.take().unwrap();
        self.session.retire(i);
        self.rule.ended(self.now);
    }
}
fn owner(i: Instance) -> Owner {
    Owner {
        pid: 100 + i.serial,
        app: 200 + i.serial,
        uid: 1000,
    }
}
/// The person opens the launcher and closes it again.
fn used(rule: &mut Handover) {
    rule.launcher(true);
    rule.launcher(false);
}

#[test]
fn login_does_not_wait_for_kokoro() {
    for programs in [false, true] {
        let mut l = Login::new(programs);
        let kokoro = l.start_kokoro();
        // It never answers. Another app starts and is ready meanwhile.
        let other = l.start(2);
        l.answers(other.instance);
        assert_eq!(l.later(STARTUP - 1), []);
        assert_eq!(l.later(1), [kokoro]);
        assert!(l.session.running().any(|(i, ..)| i == other.instance));
        assert_eq!(l.rule.starter(), Starter::Launcher);
    }
    // And nothing in the login itself looks at it before `logind` has its answer.
    let code = crate::system::tests::guest_code();
    let serve = crate::system::tests::body(&code["driver/desktop.rs"], "fnserve(");
    assert!(!serve.contains("start_sheet") && !serve.contains("settle_starter"));
    let run = crate::system::tests::body(&code["driver.rs"], "fnrun(");
    let at = |text| run.find(text).unwrap();
    assert!(at("self.settle_starter();") < at("port_wait("));
}

#[test]
fn until_the_switch_the_launcher_starts_programs_and_kokoro_waits_for_it() {
    let mut rule = Handover::new(false);
    // The launcher comes first: it has its key and its list before Kokoro costs anything.
    assert!(!rule.due());
    rule.launcher(false);
    assert!(rule.due());
    rule.started();
    assert!(!rule.due());
    rule.ready();
    assert_eq!(rule.starter(), Starter::Launcher);
    used(&mut rule);
    assert_eq!(rule.starter(), Starter::Launcher);
}

#[test]
fn with_the_switch_the_launcher_does_not_start() {
    let mut rule = Handover::new(true);
    assert!(rule.due());
    assert_eq!(rule.starter(), Starter::Sheet);
    rule.started();
    rule.ready();
    assert_eq!(rule.starter(), Starter::Sheet);
}

#[test]
fn without_kokoro_the_launcher_starts() {
    let mut rule = Handover::new(true);
    // It is not in the boot image, or its code is another one: no start at all.
    rule.ended(SECOND);
    assert_eq!(rule.starter(), Starter::Launcher);
    assert!(!rule.due());
}

#[test]
fn after_a_failure_kokoro_comes_back_when_the_launcher_has_closed() {
    let mut l = Login::new(true);
    let first = l.start_kokoro();
    l.answers(first);
    l.crash();
    assert_eq!(l.rule.starter(), Starter::Launcher);
    // It is new and says that it is closed. Nobody has used it yet.
    l.rule.launcher(false);
    assert!(!l.rule.due());
    l.rule.launcher(true);
    assert!(!l.rule.due());
    l.rule.launcher(false);
    let second = l.start_kokoro();
    // The launcher stays until Kokoro can do it, and until nobody is in it.
    assert_eq!(l.rule.starter(), Starter::Launcher);
    l.rule.launcher(true);
    l.answers(second);
    assert_eq!(l.rule.starter(), Starter::Launcher);
    l.rule.launcher(false);
    assert_eq!(l.rule.starter(), Starter::Sheet);
}

#[test]
fn three_failures_bring_the_launcher_back() {
    // In one minute, and then for the rest of the session.
    let mut l = Login::new(true);
    for _ in 0..3 {
        let i = l.start_kokoro();
        l.answers(i);
        l.now += 29 * SECOND;
        l.crash();
        used(&mut l.rule);
    }
    assert!(!l.rule.due());
    l.now += 600 * SECOND;
    used(&mut l.rule);
    assert!(!l.rule.due());
    assert_eq!(l.rule.starter(), Starter::Launcher);
    // Three in more time are none too many.
    let mut l = Login::new(true);
    for _ in 0..9 {
        let i = l.start_kokoro();
        l.answers(i);
        l.now += 31 * SECOND;
        l.crash();
        used(&mut l.rule);
    }
    assert!(l.rule.due());
}

#[test]
fn a_kokoro_that_hangs_counts_as_failed() {
    let mut l = Login::new(true);
    let i = l.start_kokoro();
    assert_eq!(l.later(STARTUP), [i]);
    assert_eq!(l.rule.starter(), Starter::Launcher);
    assert!(!l.rule.due());
    used(&mut l.rule);
    assert!(l.rule.due());
    let code = crate::system::tests::guest_code();
    // The start that ran out, and the place that `windowd` took back from a program that still runs.
    let step = crate::system::tests::body(&code["driver.rs"], "fnstep(");
    assert!(step.contains("self.sheet_hangs(i);self.retire(i);}self.advance_all();"));
    let gone = crate::system::tests::body(&code["driver/desktop/sheet.rs"], "fnsheet_event(");
    assert!(
        gone.contains("if!child.place().is_ok_and(Lease::lost){return;}")
            && gone.contains("ifchild.alive(){self.sheet_hangs(i);}")
    );
    assert!(gone.contains("self.retire(i);"));
    let retire = crate::system::tests::body(&code["driver.rs"], "fnretire(");
    assert!(retire.contains("self.sheet_ended(i);"));
}

/// `windowd` ends the place of a hung window as it ends that of a hung sheet, so the rule hears the same.
#[test]
fn a_window_form_that_hangs_counts_as_failed() {
    let mut l = Login::new(true);
    let i = l.start_kokoro();
    l.answers(i);
    l.rule.opened();
    l.rule.hangs();
    l.crash();
    assert_eq!(l.rule.starter(), Starter::Launcher);
    used(&mut l.rule);
    let i = l.start_kokoro();
    l.answers(i);
    l.rule.hangs();
    l.crash();
    used(&mut l.rule);
    assert!(!l.rule.due());
}

#[test]
fn the_second_hang_keeps_the_launcher() {
    let mut l = Login::new(true);
    l.start_kokoro();
    l.later(STARTUP);
    // Hours later, and with other ends between.
    l.now += 3 * 3600 * SECOND;
    used(&mut l.rule);
    let i = l.start_kokoro();
    l.answers(i);
    l.crash();
    used(&mut l.rule);
    l.now += 3600 * SECOND;
    l.start_kokoro();
    l.later(STARTUP);
    used(&mut l.rule);
    assert!(!l.rule.due());
    assert_eq!(l.rule.starter(), Starter::Launcher);
}

#[test]
fn a_prompt_is_no_failure() {
    let mut l = Login::new(true);
    let i = l.start_kokoro();
    // An administrator box, the lock or a text console has the screen.
    l.later(SECOND);
    l.shown.now = false;
    for _ in 0..20 {
        assert_eq!(l.later(STARTUP), []);
    }
    assert_eq!(l.rule.starter(), Starter::Sheet);
    l.shown.now = true;
    assert_eq!(l.later(STARTUP - 2 * SECOND), []);
    l.answers(i);
    assert_eq!(l.later(STARTUP), []);
    assert_eq!(l.rule.starter(), Starter::Sheet);
    // `windowd` no longer has its place.
    let mut l = Login::new(true);
    let i = l.start_kokoro();
    l.now += STARTUP;
    assert_eq!(l.session.expire(l.now, |_| Err(NOT_FOUND)), [i]);
}

/// Nobody gets at the sheet of a locked session, not even by the upper edge of the screen. Otherwise the
/// person does, also while the launcher starts the programs.
#[test]
fn the_lock_is_told() {
    let code = crate::system::tests::guest_code();
    let tells = crate::system::tests::body(&code["driver/desktop/sheet.rs"], "fntell_sheet(");
    assert!(tells.contains("letshut=d.locked;") && tells.contains("place.locked(shut,"));
    // Before `logind` hears that the session is locked, or not any more.
    let desktop = &code["driver/desktop.rs"];
    let request = crate::system::tests::body(desktop, "fnlogin_request(");
    let at = |text| {
        assert_eq!(request.matches(text).count(), 1, "{text}");
        request.find(text).unwrap()
    };
    let told = at("self.tell_sheet();");
    assert!(at("desktop.locked=!desktop.locked;") < told && told < at("Login::signal(reply,if"));
}

/// Nobody has opened it, so it has nothing to save, and a log-out does not ask it.
#[test]
fn only_a_kokoro_that_was_opened_can_hold_up_a_logout() {
    let mut rule = Handover::new(false);
    assert!(!rule.put_away());
    rule.launcher(false);
    rule.started();
    assert!(rule.put_away());
    // The log-out was cancelled.
    assert!(!rule.due());
    used(&mut rule);
    assert!(rule.due());
    rule.started();
    rule.opened();
    assert!(!rule.put_away());
    // Three of these are no failures.
    let mut rule = Handover::new(false);
    for _ in 0..5 {
        used(&mut rule);
        assert!(rule.due());
        rule.started();
        assert!(rule.put_away());
    }
    // Before any program is asked.
    let ending = &crate::system::tests::guest_code()["driver/ending.rs"];
    let request = crate::system::tests::body(ending, "fnend_request(");
    let (before, _) = request.split_once("letdecision").unwrap();
    assert!(before.contains("Kind::Logout|Kind::Shutdown){self.put_sheet_away();}"));
}

/// That it starts the programs is no reason to be asked. Only what the person has in it is.
#[test]
fn the_starter_is_asked_at_a_logout_only_if_it_was_opened() {
    // One that waits, one that has not answered yet, and one that hung after it did.
    for ready in [true, false] {
        let mut l = Login::new(true);
        let i = l.start_kokoro();
        if ready {
            l.answers(i);
        }
        assert!(l.rule.idle() && l.rule.put_away(), "{ready}");
        // The log-out was cancelled. A new one comes, and no launcher in between.
        assert_eq!(l.rule.starter(), Starter::Sheet);
        l.session.sheet = None;
        l.session.retire(i);
        let i = l.start_kokoro();
        l.answers(i);
        assert_eq!(l.rule.starter(), Starter::Sheet);
        l.rule.used();
        assert!(!l.rule.idle() && !l.rule.put_away());
        // What is in it counts, also if it hangs later. `windowd` finds out when it is opened again.
        assert!(!l.rule.late(true));
        l.crash();
        used(&mut l.rule);
        l.start_kokoro();
        assert!(l.rule.idle());
    }
    // As often as they like: it is no failure.
    let mut rule = Handover::new(true);
    for _ in 0..5 {
        assert!(rule.due());
        rule.started();
        rule.ready();
        assert!(rule.put_away());
    }
    // While the launcher stands in for it, as before.
    rule.started();
    rule.ended(SECOND);
    used(&mut rule);
    rule.started();
    assert!(rule.put_away());
    assert!(!rule.due());
    assert_eq!(rule.starter(), Starter::Launcher);
}

/// Between log-outs nothing ends it for that, however long it waits, and the person's list of running apps
/// leaves out only what nobody has opened.
#[test]
fn only_a_logout_puts_kokoro_away_and_only_its_own_word_ends_the_wait() {
    let code = crate::system::tests::guest_code();
    let calls = |what: &str| {
        code.values()
            .map(|its| its.matches(what).count())
            .sum::<usize>()
    };
    assert_eq!(calls("self.put_sheet_away()"), 1);
    assert_eq!(calls(".rule.put_away()"), 1);
    let list = crate::system::tests::body(&code["driver/actions.rs"], "fnlist_running(");
    assert!(list.contains("self.copies().filter(|c|!self.sheet_waits(c.0))"));
    let waits = crate::system::tests::body(&code["driver/desktop/sheet.rs"], "fnsheet_waits(");
    assert!(waits.contains("d.sheet.rule.idle()"));
    let packet = crate::system::tests::body(&code["driver/programs.rs"], "fnlaunch_packet(");
    let (before, _) = packet
        .split_once("(Menu::Shown(true),Some(d))ifl.route.sheet()=>d.kokoro_opened()")
        .unwrap();
    assert!(before.contains("if!l.route.launcher_owner(Owner::from(&stamp)){returnErr"));
    // What it said is not read while an app starts, so then it is asked.
    let away = crate::system::tests::body(&code["driver/desktop/sheet.rs"], "fnput_sheet_away(");
    assert!(away.contains("ifself.program_ticket.is_none()&&"));
}

/// Nobody sees a closed Kokoro hang. The person who asks for it finds out.
#[test]
fn a_closed_kokoro_that_does_not_open_counts_as_a_hang() {
    let mut l = Login::new(false);
    for hangs in 0..2 {
        let i = l.start_kokoro();
        // A start has its own limit, which can be longer.
        l.rule.opened();
        assert!(!l.rule.late(true));
        l.answers(i);
        assert!(l.rule.late(true), "{hangs}");
        l.crash();
        l.now += 600 * SECOND;
        used(&mut l.rule);
    }
    assert!(!l.rule.due());
    // One that has opened may be busy, and has something to lose.
    let mut l = Login::new(false);
    let i = l.start_kokoro();
    l.answers(i);
    // Nobody has asked for anything yet.
    assert!(!l.rule.late(true));
    l.rule.opened();
    assert!(!l.rule.late(false) && !l.rule.late(true));
    l.rule.opened();
    assert!(!l.rule.late(true));
}

/// Random events. There is never a longer time than one start in which nothing can start programs.
#[test]
fn there_is_always_a_starter() {
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut random = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let (mut sheets, mut returns) = (0, 0);
    for _ in 0..300 {
        let mut rule = Handover::new(true);
        let mut now = SECOND;
        let mut none_since = Some(now);
        // When it began, and whether it is ready.
        let mut kokoro: Option<(u64, bool)> = None;
        let mut launcher = false;
        let mut open = false;
        let mut failed = false;
        for _ in 0..200 {
            // What `settle_starter` does.
            if rule.due() {
                assert!(kokoro.is_none());
                if random(8) == 0 {
                    rule.ended(now);
                    failed = true;
                } else {
                    rule.started();
                    kokoro = Some((now, false));
                }
            }
            let wanted = rule.starter() == Starter::Launcher;
            if wanted != launcher {
                // Nobody loses the launcher while in it.
                assert!(wanted || !open);
                returns += usize::from(!wanted && failed);
                launcher = wanted;
                open = false;
                if !wanted {
                    rule.launcher_gone();
                }
            }
            let sheet = kokoro.is_some_and(|(_, ready)| ready);
            sheets += usize::from(sheet && !launcher);
            if launcher || sheet {
                none_since = None;
            } else {
                let since = *none_since.get_or_insert(now);
                assert!(now - since < STARTUP, "nothing for {}", now - since);
            }
            let wait = random(3 * SECOND);
            now += wait;
            if let Some((since, ready)) = &mut kokoro {
                // The broker ends one that is not ready in time, at that time.
                if !*ready && now >= *since + STARTUP {
                    now = *since + STARTUP;
                    rule.hangs();
                    rule.ended(now);
                    (kokoro, failed) = (None, true);
                    continue;
                }
                match random(12) {
                    0..5 if !*ready => {
                        *ready = true;
                        rule.ready();
                        // The same turn starts or ends the launcher.
                        continue;
                    }
                    5 => {
                        if random(20) == 0 {
                            rule.hangs();
                        }
                        rule.ended(now);
                        (kokoro, failed) = (None, true);
                        continue;
                    }
                    _ => {}
                }
            }
            if launcher && random(3) == 0 {
                open = !open;
                rule.launcher(open);
            }
        }
    }
    assert!(sheets > 1000 && returns > 100, "{sheets} {returns}");
}
