//! `windowd` cuts a batch only behind a copy, a cut or a paste, and not always. What happens must not
//! depend on it.
use super::*;
use sumi_window::hold::{LOOK_NS, is_press};

const SUPER: u16 = mods::SUPER;
fn down(code: u16, mods: u16) -> LocalInput {
    held(code, mods, 1)
}
/// The events in one batch, or each in its own. The proof is for the last press.
fn give(r: &mut Rig, events: &[LocalInput], whole: bool) {
    if whole {
        r.input(events.to_vec())
    } else {
        events.iter().for_each(|e| r.input(vec![e.clone()]))
    }
}
/// Beside every menu and field.
fn beside() -> LocalInput {
    event(BUTTON, 1, 1, (295, HIGH as i32 - 5))
}

#[test]
fn a_menu_counts_as_it_is_at_the_paste() {
    for whole in [true, false] {
        for ends in [down(ESCAPE, 0), beside()] {
            for say in [Say::Yes, Say::No] {
                let sent = match say {
                    Say::Yes => vec!["send sumi"],
                    _ => vec![],
                };
                let mut r = Rig::new();
                r.key(MENU, 0);
                assert!(r.scene.popup.is_some());
                give(&mut r, &[ends.clone(), down(PASTE, SUPER)], whole);
                r.key(RETURN, 0);
                assert_eq!(r.asked(), [PASTE], "{whole}");
                r.say(say);
                assert_eq!(*r.log.borrow(), sent, "{whole}");
            }
            // More behind it, so there is no proof.
            let mut r = Rig::new();
            r.key(MENU, 0);
            r.input(vec![ends, down(PASTE, SUPER), down(4, 0)]);
            r.key(RETURN, 0);
            assert_eq!((r.asked(), r.log.borrow().len()), (vec![], 0));
        }
        // It opens before the paste. In a menu Super+V is no paste, so nothing is lost.
        let mut r = Rig::new();
        give(&mut r, &[down(MENU, 0), down(PASTE, SUPER)], whole);
        r.key(ESCAPE, 0);
        r.key(RETURN, 0);
        assert_eq!((r.log.take(), r.asked()), (vec!["send ".into()], vec![]));
        // The same for a copy.
        r.letters("a");
        r.key(HOME, mods::SHIFT);
        r.key(MENU, 0);
        give(&mut r, &[down(ESCAPE, 0), down(COPY, SUPER)], whole);
        assert_eq!(r.asked(), [COPY], "{whole}");
    }
}
/// Return on the third element opens the dialog.
fn window() -> Rig {
    let slot = Rc::new(RefCell::new(None::<State<bool>>));
    let dialog = slot.clone();
    let mut r = Rig::with(move |_| {
        let dialog = dialog.clone();
        let page = Drawing::new("Ask", |_, _| {})
            .on_clipboard(|| Some((1, "page".into())), |_| ())
            .on_text_drag(
                |_, _| DragText::new(1, "page".into(), DragOperation::Copy, false),
                |_| (),
            )
            .on_key(move |code, _, repeat| {
                let opens = code == RETURN && !repeat;
                if opens && let Some(dialog) = &*dialog.borrow() {
                    dialog.set(true)
                }
                opens
            });
        Some(page.key(5))
    });
    *slot.borrow_mut() = Some(r.dialog.clone());
    r.stays = true;
    r
}
#[test]
fn a_paste_right_behind_a_new_dialog_or_field_is_for_that() {
    for whole in [true, false] {
        for say in [Say::Yes, Say::No] {
            let text = if matches!(say, Say::Yes) { "sumi" } else { "" };
            let mut r = window();
            r.key(TAB, 0);
            r.key(TAB, 0);
            assert_eq!(r.scene.focused(), r.scene.id(5));
            give(&mut r, &[down(RETURN, 0), down(PASTE, SUPER)], whole);
            assert!(r.dialog.get());
            // To the button that deletes.
            r.key(TAB, 0);
            r.key(RETURN, 0);
            assert_eq!(r.asked(), [PASTE], "{whole}");
            r.say(say);
            assert_eq!([r.texts[0].get(), r.texts[1].get()], ["", text]);
            assert_eq!(
                r.log.borrow().len(),
                usize::from(!text.is_empty()),
                "{whole}"
            );
        }
        let mut r = window();
        r.key(TAB, 0);
        r.key(TAB, 0);
        give(&mut r, &[down(TAB, 0), down(PASTE, SUPER)], whole);
        r.say(Say::Yes);
        assert_eq!([r.texts[0].get(), r.texts[1].get()], ["", "sumi"]);
    }
}
/// A repeat of another key would act before the text is there. More of the same paste does nothing.
#[test]
fn a_key_that_is_held_behind_a_paste_in_its_batch_ends_it() {
    let paste = || down(PASTE, SUPER);
    let page = Log::default();
    let log = page.clone();
    let mut r = Rig::with(move |_| {
        let (typed, pressed) = (log.clone(), log.clone());
        let page = Drawing::new("Page", |_, _| {})
            .on_text(move |text| typed.borrow_mut().push(text.into()))
            .on_key(move |code, _, _| {
                let sends = code == RETURN;
                if sends {
                    pressed.borrow_mut().push("send".into())
                }
                sends
            });
        Some(page.key(5))
    });
    r.key(TAB, 0);
    r.key(TAB, 0);
    r.input(vec![down(RETURN, 0), paste(), held(RETURN, 0, 2)]);
    r.input(vec![held(RETURN, 0, 2), down(RETURN, 0)]);
    assert_eq!((r.asked(), page.take()), (vec![], vec!["send".to_owned()]));
    r.input(vec![paste(), held(4, 0, 2)]);
    assert_eq!((r.asked(), page.take()), (vec![], vec!["a".to_owned()]));
    let mut r = Rig::new();
    r.input(vec![held(4, 0, 2), paste(), held(PASTE, SUPER, 2)]);
    r.key(RETURN, 0);
    r.say(Say::Yes);
    assert_eq!(
        (r.asked(), r.log.take()),
        (vec![PASTE], vec!["send asumi".into()])
    );
}
/// Super is let go first, and the key goes on as a letter.
#[test]
fn a_paste_key_that_is_held_without_super_types() {
    let mut r = Rig::new();
    let v = |value| held(PASTE, 0, value);
    r.input(vec![down(PASTE, SUPER), held(0xe3, 0, 0), v(2)]);
    r.key(RETURN, 0);
    assert_eq!((r.asked(), r.text()), (vec![], "v".into()));
    assert_eq!(r.log.borrow().len(), 0, "the person has not seen it");
    r.now += LOOK_NS;
    r.key(RETURN, 0);
    assert_eq!(*r.log.borrow(), ["send v"]);
}
/// Keys of a focus that is over have no proof.
#[test]
fn a_paste_of_another_focus_is_lost() {
    let mut r = Rig::new();
    let mut paste = r.arriving(vec![down(PASTE, SUPER)]);
    paste.epoch -= 1;
    r.clip.batch(paste, &r.scene);
    r.turns();
    r.key(RETURN, 0);
    assert_eq!(r.log.borrow().len(), 0);
}
/// Only the main window has the clipboard of the desktop. In another one each paste is lost.
#[test]
fn in_a_window_without_a_clipboard_a_return_behind_a_paste_does_nothing() {
    for whole in [true, false] {
        let mut r = Rig::new();
        let give = |r: &mut Rig, events: &[LocalInput]| {
            let batches = if whole { events.len() } else { 1 };
            for part in events.chunks(batches) {
                let batch = r.arriving(part.to_vec());
                r.scene.dispatch_input(batch.events, batch.edits).unwrap();
                r.draw()
            }
        };
        r.screen.slow = true;
        give(&mut r, &[down(PASTE, SUPER), down(4, 0), down(RETURN, 0)]);
        assert_eq!((r.text(), r.log.borrow().len()), ("a".into(), 0));
        r.now += 5_000 * MS;
        give(&mut r, &[down(RETURN, 0)]);
        assert_eq!(r.log.borrow().len(), 0, "nobody has seen it");
        r.shown(true);
        r.draw();
        if r.screen.sent {
            r.shown(true)
        }
        r.now += LOOK_NS;
        give(&mut r, &[held(RETURN, 0, 2)]);
        assert_eq!(r.log.borrow().len(), 0);
        give(&mut r, &[down(RETURN, 0)]);
        assert_eq!(r.log.take(), ["send a"]);
        // In a menu it is no paste.
        give(&mut r, &[down(MENU, 0), down(PASTE, SUPER)]);
        give(&mut r, &[down(ESCAPE, 0), down(RETURN, 0)]);
        assert_eq!(r.log.take(), ["send a"]);
    }
}

/// Whether the person can know that a paste got no text. This is written without `Scene::lost`.
#[derive(Default)]
struct Known {
    /// A paste was pressed, and what becomes of it is open.
    open: bool,
    /// One was lost, and since when the picture without its text is there.
    lost: Option<Option<u64>>,
    /// The keys whose press was blind.
    down: BTreeSet<u16>,
    /// How many presses were blind.
    blind: usize,
}
impl Known {
    /// Does all that the window has to do. Each batch has one event. A press that was blind must not
    /// act, however it came to that.
    fn turns(&mut self, r: &mut Rig) {
        loop {
            r.app_events();
            let pictures = r.screen.pictures;
            r.draw();
            if r.screen.pictures > pictures {
                self.lost = self.lost.map(|at| Some(at.unwrap_or(r.now)))
            }
            let turn = r.clip.next(&mut r.scene, r.now);
            let Some(turn) = turn else {
                break self.look(r);
            };
            let mut blind = false;
            if let Turn::Batch(b, ..) = &turn {
                let e = b.events[0].clone();
                if r.app.prepared() {
                    // Nothing of it is taken, and a paste is missing if the window stays.
                    if is_press(&e) {
                        self.down.insert(e.code);
                    }
                    if (e.code, e.mods, e.value) == (PASTE, SUPER, 1) && r.scene.popup.is_none() {
                        (self.open, self.lost) = (false, Some(None))
                    }
                    blind = true
                } else if e.value > 0 && e.kind != MOTION && (is_press(&e) || e.value == 2) {
                    if std::mem::take(&mut self.open) {
                        self.lost = Some(None)
                    }
                    blind = match self.lost {
                        _ if e.value == 2 && self.down.contains(&e.code) => true,
                        None => false,
                        Some(at) => at.is_none_or(|at| e.time_ns < at + LOOK_NS),
                    };
                    if e.value == 1 {
                        self.down.remove(&e.code);
                    }
                    if blind {
                        self.blind += 1;
                        self.down.insert(e.code);
                    }
                    self.open = (e.kind, e.code, e.mods, e.value) == (KEY, PASTE, SUPER, 1)
                        && r.scene.popup.is_none()
                }
            }
            let (acts, prepared) = (r.log.borrow().len(), r.app.prepared());
            match r.clip.turn(turn, &mut r.scene, prepared, r.now).unwrap() {
                Left::Close => r.app.close(),
                Left::Key(key, _) => r.log.borrow_mut().push(format!("key {key}")),
                Left::Nothing | Left::Dragged | Left::Blind => (),
            }
            assert!(!blind || r.log.borrow().len() == acts, "{:?}", r.log);
            self.look(r)
        }
    }
    fn look(&mut self, r: &Rig) {
        if self.open && r.clip.deadline() == u64::MAX {
            self.open = false;
            self.lost = Some(None)
        }
    }
    fn say(&mut self, r: &mut Rig, yes: bool) {
        let wanted = r.desk().pending.as_ref().is_some_and(|p| p.2.is_some());
        let asked = r.desk().asked.last().map(|(key, _)| *key);
        if yes && wanted && asked == Some(PASTE) {
            self.open = false
        }
        r.hears(if yes { Say::Yes } else { Say::No });
        self.look(r);
        self.turns(r)
    }
}
/// Two windows get the same input, one with each event in a batch of its own. In both the same must
/// happen, and nothing that was pressed blind may act.
#[test]
fn however_the_input_is_cut_the_same_happens() {
    let seeds = std::env::var("KAMI_SEEDS").map_or(200, |seeds| seeds.parse().unwrap());
    // Requests, batches of several events, blind presses, presses in a menu, in a dialog, what was
    // sent, and drags.
    let mut count = [0; 7];
    for seed in 1_u64..=seeds {
        let mut dice = Dice(seed.wrapping_mul(0x2545_f491_4f6c_dd1d));
        let (mut one, mut cut, mut known) = (window(), window(), Known::default());
        // The log-out for which the app is ready.
        let (mut done, mut ready) = (vec![], None);
        for number in 1..=25 {
            let what = dice.below(16);
            let step = match what {
                0..=2 if one.desk().pending.is_some() => {
                    let yes = dice.below(2) == 0;
                    known.say(&mut one, yes);
                    cut.say(if yes { Say::Yes } else { Say::No });
                    format!("answer {yes}")
                }
                3 | 4 => {
                    let until = one.now + dice.one(&[100, 499, 500, 2000]) * MS;
                    loop {
                        let next = one.clip.deadline();
                        assert_eq!(next, cut.clip.deadline(), "{seed}: {done:?}");
                        one.now = next.clamp(one.now, until);
                        cut.now = one.now;
                        known.turns(&mut one);
                        cut.turns();
                        if one.now == until {
                            break;
                        }
                    }
                    format!("until {}", until / MS)
                }
                5 => {
                    let ends = ready.take();
                    let what = if ends.is_some() { 5 } else { dice.below(5) };
                    for r in [&mut one, &mut cut] {
                        match what {
                            5 => r.session(ends.unwrap(), Step::Abort),
                            4 => {
                                r.session(number, Step::Prepare(Reason::Logout));
                                r.answer(Vote::Allow);
                                ready = Some(number)
                            }
                            0 => r.focus(true),
                            1 => r.hide(),
                            2 => r.dialog.set(false),
                            _ => {
                                r.session(number, Step::Prepare(Reason::Logout));
                                r.answer(Vote::Defer);
                                r.session(number, Step::Abort)
                            }
                        }
                    }
                    if ![2, 5].contains(&what) && known.open {
                        known.open = false;
                        known.lost = Some(Some(one.now))
                    }
                    known.turns(&mut one);
                    cut.turns();
                    format!("other {what}")
                }
                _ => {
                    let mut batches = vec![vec![]];
                    for _ in 0..1 + dice.below(6) {
                        let at = |r: &Rig, key| r.scene.id(key).map(|_| r.at(key));
                        let click = |key| at(&one, key).unwrap_or((295, HIGH as i32 - 5));
                        let press = match dice.below(20) {
                            0..=4 => down(PASTE, SUPER),
                            5 => down(dice.one(&[COPY, CUT, SAVE]), SUPER),
                            6..=8 => down(RETURN, 0),
                            9 | 10 => down(TAB, 0),
                            11 | 12 => down(MENU, 0),
                            13 | 14 => down(ESCAPE, 0),
                            15 => down(DOWN, 0),
                            16 => down(4, 0),
                            17 => down(0x2a, 0),
                            18 => beside(),
                            _ => event(BUTTON, 1, 1, click(dice.one(&[1, 2, 3, 5]))),
                        };
                        let last = |value| LocalInput {
                            value,
                            ..press.clone()
                        };
                        let mut events = vec![press.clone()];
                        if press.kind == KEY && dice.below(5) == 0 {
                            events.push(last(2))
                        }
                        if press.kind == BUTTON && dice.below(2) == 0 {
                            let (x, y) = press.position.unwrap();
                            events.push(event(MOTION, 0, 0, (x + 3, y)))
                        }
                        if dice.below(4) > 0 {
                            events.push(last(0))
                        }
                        for e in events {
                            // More of a key that is held is no part of this.
                            if e.value == 2 && e.kind == KEY {
                                batches.push(vec![])
                            }
                            batches.last_mut().unwrap().push(e);
                            if dice.below(3) == 0 {
                                batches.push(vec![])
                            }
                        }
                    }
                    batches.retain(|b| !b.is_empty());
                    // The person sees nothing of it before all of it is there.
                    (one.late, cut.late) = (true, true);
                    for batch in &batches {
                        count[1] += usize::from(batch.len() > 1);
                        count[3] += usize::from(one.scene.popup.is_some());
                        count[4] += usize::from(one.dialog.get());
                        // As `Clipboard::batch`: all of it is for what was there when it came.
                        let last = one.clip.holds().then_some(one.scene.next);
                        let look = |e: &LocalInput| {
                            let mut look = one.scene.look_at(std::slice::from_ref(e));
                            (look.last, look.pastes) = (last, true);
                            look
                        };
                        let looks: Vec<_> = batch.iter().map(look).collect();
                        let pressed = exchange_press(batch).is_some() && one.scene.popup.is_none();
                        let drag = pressed.then(|| drag::Source::pressed(&one.scene, batch));
                        let (mut drag, press) = (drag.flatten(), batch.iter().rposition(is_press));
                        for (i, (e, look)) in batch.iter().zip(looks).enumerate() {
                            let b = one.arriving(vec![e.clone()]);
                            let drag = drag.take_if(|_| Some(i) == press);
                            one.clip.push(Turn::Batch(b, look, drag));
                            known.turns(&mut one)
                        }
                        if batch.iter().any(|e| e.value == 1 && e.kind != MOTION) {
                            let proof = one.proof();
                            one.clip.push(Turn::Proof(proof));
                            known.turns(&mut one)
                        }
                        cut.input(batch.clone())
                    }
                    (one.late, cut.late) = (false, false);
                    known.turns(&mut one);
                    cut.turns();
                    let short = |e: &LocalInput| (e.kind, e.code, e.mods, e.value);
                    let short = |b: &Vec<_>| b.iter().map(short).collect::<Vec<_>>();
                    format!("{:?}", batches.iter().map(short).collect::<Vec<_>>())
                }
            };
            done.push(step);
            let state = |r: &mut Rig| {
                let texts = r.texts.each_ref().map(State::get);
                // Motion is told once for a batch. A press ends a drag, also one that was just let go.
                let told = r.desk().told.join(" ").replace(" motion", "");
                let told = told.replace(" release cancel", " cancel");
                let popup = r.scene.popup.is_some();
                let lost = format!("{:?}", r.scene.lost);
                (texts, r.asked(), r.log.borrow().clone(), told, popup, lost)
            };
            assert_eq!(state(&mut one), state(&mut cut), "{seed}: {done:#?}")
        }
        count[0] += one.asked().len();
        count[2] += known.blind;
        count[5] += one.log.borrow().len();
        count[6] += one.desk().told.len()
    }
    println!("{count:?}");
    assert!(count.iter().all(|n| *n * 20 > seeds as usize), "{count:?}")
}
