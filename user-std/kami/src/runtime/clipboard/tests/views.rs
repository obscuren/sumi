//! When Kami asks for a new window of the app, with the turns of `windowd` and the real [`Views`].
//! "Opens" is what it would be if the desktop took every proof. `windowd` refuses that of Space.
use super::*;
use crate::runtime::exporting::{Offers, Saving};
use crate::runtime::views::Views;
use sumi_window::hold::LOOK_NS;

mod exporting;

/// Tab goes from the first field over "Send" to these four, and then to the second field.
const VIEW: Id = 700;
const OTHER: Id = 701;
const MORE: Id = 702;
const SAVES: Id = 703;
fn command() -> Command {
    Command::Custom("kami.new-view".into())
}

/// As `Keyboard::exchange` in `windowd` for `SaveAs`.
fn takes(e: &LocalInput) -> bool {
    matches!(
        (e.kind, e.code, e.mods),
        (KEY, RETURN, 0) | (BUTTON, 1, 0) | (KEY, clipboard::SAVE, mods::SUPER)
    )
}

type SaveAction = Rc<RefCell<Option<Box<dyn Fn()>>>>;

/// A window with a button and a menu that ask for another window, and the loop around it.
struct Opens {
    rig: Rig,
    views: Views,
    request: crate::WindowRequest,
    /// How often the window asked for another one.
    asked: Rc<Cell<u32>>,
    /// The proof with which each window opened.
    opened: Vec<Gesture>,
    /// The proof of each press. It is on its way if `slow` is set.
    proofs: Vec<Gesture>,
    slow: bool,
    /// The app is ready to end.
    prepared: bool,
    /// If there is one, "New View" also opens this dialog.
    dialog: Rc<RefCell<Option<State<bool>>>>,
    /// What "Save" does.
    save: SaveAction,
    /// What the app offers for Super+S.
    export: Option<Box<dyn Fn() -> Option<crate::Export>>>,
    /// What the desktop was asked to save: the name, the proof, and whether it takes a press like that one.
    sent: Vec<(String, Gesture, bool)>,
    saving: Saving<bool>,
    /// The app holds the request.
    offers: Offers,
    /// The last press is one that `windowd` takes for a file.
    good: bool,
}
impl Opens {
    fn new() -> Self {
        Self::of(crate::WindowRequest::default())
    }
    fn of(request: crate::WindowRequest) -> Self {
        let asked = Rc::new(Cell::new(0));
        let dialog = Rc::new(RefCell::new(None::<State<bool>>));
        let parts = (request.clone(), asked.clone(), dialog.clone());
        let save = Rc::new(RefCell::new(None::<Box<dyn Fn()>>));
        let saves = save.clone();
        let offers = Offers::from(crate::ExportRequest::default());
        let mut rig = Rig::with(move |_| {
            let open = || {
                let (request, asked, dialog) = parts.clone();
                move || {
                    asked.set(asked.get() + 1);
                    if let Some(dialog) = &*dialog.borrow() {
                        dialog.set(true)
                    }
                    request.open()
                }
            };
            let view = Button::new("New View", open()).key(VIEW);
            let other = Button::new("Other", || ()).key(OTHER);
            let ask = open();
            let more = Button::menu("More", |m| m.command(command()))
                .on_command(command(), |_| true, move |_| ask())
                .key(MORE);
            let saves = saves.clone();
            let save = Button::new("Save", move || {
                if let Some(save) = &*saves.borrow() {
                    save()
                }
            });
            Some(Row::new((view, other, more, save.key(SAVES))))
        });
        let entry = Spec::new(command(), "New View", Schema::None).unwrap();
        rig.scene.register(entry).unwrap();
        rig.redraw = true;
        rig.turns();
        Self {
            rig,
            views: Views::new(request.clone(), offers.request()),
            offers,
            request,
            asked,
            opened: Vec::new(),
            proofs: Vec::new(),
            slow: false,
            prepared: false,
            dialog,
            save,
            export: None,
            sent: Vec::new(),
            saving: Saving::default(),
            good: false,
        }
    }
    /// The loop, until there is nothing to do.
    fn turns(&mut self) {
        loop {
            self.offers.tell();
            self.opened.extend(self.views.take(self.rig.now));
            if let Some((save, proof)) = self.views.save(self.rig.now)
                && !self.prepared
            {
                self.publish(save, proof)
            }
            self.rig.draw();
            let Some(turn) = self.rig.clip.next(&mut self.rig.scene, self.rig.now) else {
                break;
            };
            let (clip, scene, now) = (&mut self.rig.clip, &mut self.rig.scene, self.rig.now);
            let prepared = self.prepared;
            let act = |turn| clip.turn(turn, scene, prepared, now);
            let left = self.views.turn(turn, prepared, act).unwrap();
            if let Left::Key(clipboard::SAVE, proof) = left
                && let Some(export) = self.export.as_ref().and_then(|f| f())
            {
                self.views.forget();
                self.publish(export.into(), proof)
            }
        }
    }
    fn publish(&mut self, save: crate::runtime::exporting::Save, proof: Gesture) {
        let (sent, good) = (&mut self.sent, self.good);
        self.saving.start(save, |name, bytes| {
            assert_eq!(name.as_bytes(), bytes);
            sent.push((name.into(), proof, good));
            Some(good)
        })
    }
    fn saves(&self) -> crate::ExportRequest {
        self.offers.request()
    }
    /// The person allows it, if the desktop asks at all.
    fn desktop_answers(&mut self) {
        let (good, answer) = self.saving.take().expect("nothing was sent");
        answer.tell(good)
    }
    /// The window offers a file in the turn of this event, and the loop goes on.
    fn offers(&mut self, told: &exporting::Told, name: &str, event: LocalInput) {
        let (saves, export) = (self.saves(), told.export(name));
        self.in_a_turn(event, move || saves.ask(export))
    }
    fn in_a_turn(&mut self, event: LocalInput, ask: impl FnOnce()) {
        let batch = self.rig.arriving(vec![event]);
        self.rig.clip.batch(batch, &self.rig.scene);
        let turn = self
            .rig
            .clip
            .next(&mut self.rig.scene, self.rig.now)
            .unwrap();
        let (clip, scene, now) = (&mut self.rig.clip, &mut self.rig.scene, self.rig.now);
        let act = |turn| {
            ask();
            clip.turn(turn, scene, false, now)
        };
        self.views.turn(turn, false, act).unwrap();
        self.turns()
    }
    /// The same for a press, which has a proof.
    fn offers_with(&mut self, told: &exporting::Told, name: &str, press: LocalInput) {
        self.good = takes(&press);
        self.offers(told, name, press);
        let proof = self.rig.proof();
        self.proofs.push(proof);
        self.prove()
    }
    /// As `windowd` sends it: first the batch, and then the proof of its last press.
    fn input(&mut self, events: Vec<LocalInput>) {
        let press = events
            .iter()
            .any(|e| e.value == 1 && matches!(e.kind, KEY | BUTTON));
        if let Some(last) = events.iter().rfind(|e| e.value == 1) {
            self.good = takes(last)
        }
        let batch = self.rig.arriving(events);
        self.rig.clip.batch(batch, &self.rig.scene);
        self.turns();
        if press {
            let proof = self.rig.proof();
            self.proofs.push(proof);
            if !self.slow {
                self.prove()
            }
        }
    }
    /// The last proof comes.
    fn prove(&mut self) {
        let proof = self.proofs.last().unwrap().clone();
        self.rig.clip.push(Turn::Proof(proof));
        self.turns()
    }
    fn press(&mut self, code: u16) {
        self.input(vec![held(code, 0, 1)])
    }
    fn key(&mut self, code: u16) {
        self.press(code);
        self.input(vec![held(code, 0, 0)])
    }
    fn keys(&mut self, codes: &[u16]) {
        for &code in codes {
            self.key(code)
        }
    }
    fn click(&mut self, at: (i32, i32)) {
        for down in [1, 0] {
            self.input(vec![event(BUTTON, 1, down, at)])
        }
    }
    /// The focus goes to "New View".
    fn go(&mut self) {
        self.keys(&[TAB; 2])
    }
    /// The window asks for another one while the pointer moves over it.
    fn asks(&mut self, left: Left) {
        self.asks_at(event(MOTION, 0, 0, (5, 5)), left)
    }
    fn asks_at(&mut self, event: LocalInput, left: Left) {
        let batch = self.rig.arriving(vec![event]);
        self.rig.clip.batch(batch, &self.rig.scene);
        let turn = self
            .rig
            .clip
            .next(&mut self.rig.scene, self.rig.now)
            .unwrap();
        let act = |_| {
            self.request.open();
            Ok(left)
        };
        self.views.turn(turn, false, act).unwrap();
        self.turns()
    }
    /// Super+V in the first field, which the desktop refuses, and then the focus goes to "New View".
    fn blind(&mut self) {
        self.input(vec![held(PASTE, mods::SUPER, 1)]);
        self.refuse();
        self.go()
    }
    fn refuse(&mut self) {
        self.rig.hears(Say::No);
        self.turns()
    }
    /// The turn after a paste was lost, in which the window does this.
    fn lost(&mut self, act: impl FnOnce()) {
        let act = |_| {
            act();
            Ok(Left::Nothing)
        };
        self.views.turn(Turn::Lost, false, act).unwrap();
        self.turns()
    }
    fn seen(&self) -> (u32, usize) {
        (self.asked.get(), self.opened.len())
    }
}

#[test]
fn a_view_opens_for_a_click() {
    let mut o = Opens::new();
    let at = o.rig.at(VIEW);
    o.input(vec![event(BUTTON, 1, 1, at)]);
    assert_eq!(o.seen(), (0, 0), "the button acts at the release");
    o.input(vec![event(BUTTON, 1, 0, at)]);
    assert_eq!(o.seen(), (1, 1));
    // A second click has a press of its own.
    o.click(at);
    assert_eq!(o.seen(), (2, 2));
    assert_eq!(o.opened, o.proofs);
}
/// A desktop with much to do sends the press and the release at once.
#[test]
fn a_view_opens_for_a_click_in_one_batch() {
    let mut o = Opens::new();
    let at = o.rig.at(VIEW);
    o.input([1, 0].map(|down| event(BUTTON, 1, down, at)).into());
    assert_eq!(o.seen(), (1, 1));
}
#[test]
fn a_view_opens_for_a_key() {
    for code in [RETURN, SPACE] {
        let mut o = Opens::new();
        o.go();
        o.key(code);
        assert_eq!(o.seen(), (1, 1), "{code}");
        assert_eq!(o.opened.last(), o.proofs.last());
    }
}
#[test]
fn a_view_opens_for_an_entry_of_a_menu() {
    let mut o = Opens::new();
    o.go();
    o.keys(&[TAB, TAB, MENU]);
    assert_eq!(o.rig.scene.menu_rows().len(), 1);
    assert_eq!(o.seen(), (0, 0));
    if !o.rig.scene.menu_rows()[0].focused {
        o.key(DOWN)
    }
    o.key(RETURN);
    assert_eq!(o.seen(), (1, 1));
    assert_eq!(o.opened.last(), o.proofs.last());
}
/// The second button is pressed before the window has done anything about the first one.
#[test]
fn two_buttons_quickly_after_each_other_open_one_view() {
    let (view, back) = (held(RETURN, 0, 1), held(TAB, mods::SHIFT, 1));
    let on = held(TAB, 0, 1);
    // From "New View" to "Other", and the other way round. The serial is that of the press on
    // "New View".
    for (first, keys, serial) in [
        (0, [view.clone(), on, view.clone()], 3),
        (1, [view.clone(), back, view], 6),
    ] {
        let mut o = Opens::new();
        o.go();
        o.keys(&[TAB; 1][..first]);
        for key in keys {
            let batch = o.rig.arriving(vec![key]);
            o.rig.clip.batch(batch, &o.rig.scene);
            let proof = o.rig.proof();
            o.rig.clip.push(Turn::Proof(proof))
        }
        o.turns();
        assert_eq!(o.seen(), (1, 1), "{first}");
        assert_eq!(o.opened[0].serial, serial, "{first}");
    }
}
/// All of it came in one batch, which has only one proof.
#[test]
fn a_batch_with_two_buttons_opens_one_view() {
    let mut o = Opens::new();
    o.go();
    o.input([RETURN, TAB, RETURN].map(|code| held(code, 0, 1)).into());
    assert_eq!(o.seen(), (1, 1));
}
/// A request that no press made opens nothing: neither with a proof that nobody has used, nor with
/// the next one, nor at a release or a motion.
#[test]
fn a_request_without_a_press_opens_nothing() {
    let mut o = Opens::new();
    let at = o.rig.at(OTHER);
    o.request.open();
    o.turns();
    o.input(vec![event(BUTTON, 1, 1, at)]);
    assert_eq!(o.opened, []);
    // Now there is a proof.
    o.request.open();
    o.turns();
    assert_eq!(o.opened, []);
    o.request.open();
    o.input(vec![event(MOTION, 0, 0, at)]);
    o.request.open();
    o.input(vec![event(BUTTON, 1, 0, at)]);
    o.request.open();
    o.go();
    assert_eq!(o.opened, []);
    // Between a press and its proof.
    o.slow = true;
    o.press(TAB);
    o.request.open();
    o.prove();
    assert_eq!(o.opened, []);
}
#[test]
fn a_press_without_a_proof_opens_nothing() {
    // The next press is on something else, or it is a long time until the proof.
    let mut o = Opens::new();
    o.go();
    o.slow = true;
    o.key(RETURN);
    assert_eq!(o.seen(), (1, 0));
    o.slow = false;
    o.key(TAB);
    o.key(RETURN);
    assert_eq!(o.seen(), (1, 0));

    for (late, opens) in [(LIMIT_NS - 1, 1), (LIMIT_NS, 0)] {
        let mut o = Opens::new();
        o.go();
        o.slow = true;
        o.press(RETURN);
        o.rig.now += late;
        o.prove();
        assert_eq!(o.seen(), (1, opens));
    }
}
/// The window loses the focus or is hidden between the press and its proof.
#[test]
fn what_a_press_wanted_ends_with_the_focus() {
    let mut o = Opens::new();
    o.go();
    o.slow = true;
    o.press(RETURN);
    o.views.forget();
    o.asks(Left::Nothing);
    o.prove();
    assert_eq!(o.seen(), (1, 0));
    // The same for a proof that is there already.
    let at = o.rig.at(VIEW);
    o.slow = false;
    o.input(vec![event(BUTTON, 1, 1, at)]);
    o.views.forget();
    o.input(vec![event(BUTTON, 1, 0, at)]);
    assert_eq!(o.seen(), (2, 0));
}
#[test]
fn a_key_that_repeats_opens_one_view() {
    let mut o = Opens::new();
    o.go();
    o.press(RETURN);
    for _ in 0..20 {
        o.input(vec![held(RETURN, 0, 2)])
    }
    o.input(vec![held(RETURN, 0, 0)]);
    assert_eq!(o.seen(), (1, 1));
}
/// A press that opened a window opens no second one, whatever the window does until the next press.
#[test]
fn one_press_opens_one_view() {
    let mut o = Opens::new();
    o.go();
    o.press(RETURN);
    o.asks(Left::Nothing);
    // Nor does its proof, should it come again.
    o.prove();
    assert_eq!(o.opened.len(), 1);
    // It could, as long as nothing has used the press.
    o.press(TAB);
    o.asks(Left::Nothing);
    assert_eq!(o.opened.len(), 2);
    // A drag has used it.
    o.press(TAB);
    o.asks(Left::Dragged);
    assert_eq!(o.opened.len(), 2);
}
/// An app that is ready to end opens nothing.
#[test]
fn an_app_that_ends_opens_nothing() {
    let mut o = Opens::new();
    o.go();
    o.slow = true;
    o.press(RETURN);
    let proof = o.proofs.last().unwrap().clone();
    let nothing = |_| Ok(Left::Nothing);
    o.views.turn(Turn::Proof(proof), true, nothing).unwrap();
    assert_eq!(o.views.take(o.rig.now), None);
}
/// A press that did nothing behind a lost paste opens no window. Nor does it later, when the window
/// asks for one at something that is no press.
#[test]
fn a_press_behind_a_lost_paste_opens_nothing() {
    let presses: [fn(&mut Opens); 3] = [
        |o| o.key(RETURN),
        |o| o.key(SPACE),
        |o| o.click(o.rig.at(VIEW)),
    ];
    for press in presses {
        // Pressed after the desktop has refused the text, or while it had not answered.
        for waits in [false, true] {
            let mut o = Opens::new();
            if waits {
                o.input(vec![held(PASTE, mods::SUPER, 1)]);
                o.go();
                press(&mut o);
                o.refuse()
            } else {
                o.blind();
                press(&mut o)
            }
            assert_eq!(o.seen(), (0, 0), "{waits}");
            o.rig.now += LOOK_NS - 1;
            press(&mut o);
            assert_eq!(o.seen(), (0, 0), "{waits}");
            o.asks(Left::Nothing);
            o.rig.now += 1;
            o.asks(Left::Nothing);
            assert_eq!(o.opened, [], "{waits}");
            // The person has seen the field now, and presses it again.
            press(&mut o);
            assert_eq!(o.seen(), (1, 1), "{waits}");
            assert_eq!(o.opened.last(), o.proofs.last());
        }
    }
}
#[test]
fn a_return_that_is_held_behind_a_lost_paste_opens_nothing() {
    let mut o = Opens::new();
    o.blind();
    o.press(RETURN);
    o.rig.now += LOOK_NS;
    for _ in 0..3 {
        o.input(vec![held(RETURN, 0, 2)]);
        o.asks(Left::Nothing);
    }
    o.input(vec![held(RETURN, 0, 0)]);
    assert_eq!(o.seen(), (0, 0));
    o.press(RETURN);
    assert_eq!(o.seen(), (1, 1));
    // Something asks at the repeat, and the proof of the press comes after that.
    let mut o = Opens::new();
    o.blind();
    o.slow = true;
    o.press(RETURN);
    o.rig.now += LOOK_NS;
    o.asks_at(held(RETURN, 0, 2), Left::Nothing);
    o.input(vec![held(RETURN, 0, 2)]);
    o.prove();
    o.asks(Left::Nothing);
    assert_eq!(o.opened, []);
}
/// The button was pressed before the paste, so its release counts. But the last press is one that did
/// nothing, and its proof is not for this.
#[test]
fn the_proof_of_a_blind_press_is_for_nothing_else() {
    let mut o = Opens::new();
    let at = o.rig.at(VIEW);
    o.input(vec![event(BUTTON, 1, 1, at)]);
    o.input(vec![held(PASTE, mods::SUPER, 1)]);
    o.press(RETURN);
    o.input(vec![event(BUTTON, 1, 0, at)]);
    assert_eq!(o.seen(), (1, 0));
    // All in one batch: the first Return counts, and the only proof is that of the second.
    let mut o = Opens::new();
    o.go();
    let paste = held(PASTE, mods::SUPER, 1);
    o.input(vec![held(RETURN, 0, 1), paste, held(RETURN, 0, 1)]);
    assert_eq!(o.seen(), (1, 0));
    // Another document comes while the press waits, and its proof comes after that.
    let mut o = Opens::new();
    o.input(vec![held(PASTE, mods::SUPER, 1)]);
    o.go();
    o.slow = true;
    o.press(RETURN);
    o.rig.leave();
    o.prove();
    o.asks(Left::Nothing);
    assert_eq!(o.seen(), (0, 0));
}
/// The person had not seen the dialog, so the press did nothing. It opens no window later either.
#[test]
fn the_proof_of_a_press_before_a_new_dialog_is_for_nothing_else() {
    for click in [false, true] {
        let mut o = Opens::new();
        o.input(vec![held(PASTE, mods::SUPER, 1)]);
        o.go();
        if click {
            o.click(o.rig.at(VIEW))
        } else {
            o.key(RETURN)
        }
        o.rig.dialog.set(true);
        o.rig.hears(Say::Yes);
        o.turns();
        o.asks(Left::Nothing);
        assert_eq!(o.seen(), (0, 0), "{click}");
    }
}
/// This one came before the dialog too, but it opened the dialog itself, so it did something.
#[test]
fn a_press_that_waited_and_opens_a_dialog_can_open_a_view_too() {
    let mut o = Opens::new();
    *o.dialog.borrow_mut() = Some(o.rig.dialog.clone());
    o.press(4);
    o.input(vec![held(HOME, mods::SHIFT, 1)]);
    o.input(vec![held(COPY, mods::SUPER, 1)]);
    o.go();
    o.key(RETURN);
    assert_eq!(o.seen(), (0, 0), "it waits");
    o.refuse();
    assert!(o.rig.dialog.get());
    assert_eq!(o.seen(), (1, 1));
    assert_eq!(o.opened.last(), o.proofs.last());
}
/// Another document comes, or a question about the end. What waited goes on for that, and no window
/// opens for it, also not when its proof comes later.
#[test]
fn a_press_that_had_to_go_on_at_once_opens_nothing_later() {
    let mut o = Opens::new();
    o.press(4);
    o.input(vec![held(HOME, mods::SHIFT, 1)]);
    o.input(vec![held(COPY, mods::SUPER, 1)]);
    o.go();
    o.slow = true;
    o.press(RETURN);
    assert_eq!(o.seen(), (0, 0));
    o.rig.leave();
    assert_eq!(o.asked.get(), 1, "it is for the button");
    o.prove();
    o.asks(Left::Nothing);
    assert_eq!(o.opened, []);
    // The next press has a proof of its own.
    o.slow = false;
    o.key(RETURN);
    assert_eq!(o.opened.len(), 1);
    // One that had its turn before is not touched by this.
    let mut o = Opens::new();
    o.go();
    o.slow = true;
    o.press(RETURN);
    o.rig.leave();
    o.prove();
    assert_eq!(o.seen(), (1, 1));
}
/// The app was ready to end when it came, and the log-out is called off before its proof comes.
#[test]
fn a_press_that_an_app_did_not_take_opens_nothing_later() {
    let mut o = Opens::new();
    o.go();
    (o.slow, o.prepared) = (true, true);
    o.press(RETURN);
    o.prepared = false;
    o.prove();
    o.asks(Left::Nothing);
    assert_eq!(o.seen(), (0, 0));
    (o.slow, o.opened) = (false, vec![]);
    o.key(RETURN);
    assert_eq!(o.seen(), (1, 1));
}
/// The window makes a picture when a wait ends. Nobody has pressed anything for that.
#[test]
fn the_turn_after_a_lost_paste_is_no_press() {
    let mut o = Opens::new();
    o.input(vec![held(PASTE, mods::SUPER, 1)]);
    o.rig.now += LIMIT_NS;
    o.request.open();
    o.turns();
    assert!(o.rig.nothing_waits());
    assert_eq!(o.opened, []);
    // With a proof that nothing has used.
    o.press(TAB);
    let request = o.request.clone();
    o.lost(|| request.open());
    o.key(TAB);
    assert_eq!(o.opened, []);
    // Nor does it take away what a press has asked for.
    let mut o = Opens::new();
    o.go();
    o.slow = true;
    o.press(RETURN);
    o.lost(|| ());
    o.prove();
    assert_eq!(o.seen(), (1, 1));
}
/// The other windows of an app have no clipboard, so a paste there is always lost. That is nothing to
/// this window, and a request from there opens nothing.
#[test]
fn a_lost_paste_in_another_window_is_only_for_that_one() {
    let mut o = Opens::new();
    let mut other = Opens::of(o.request.clone());
    let give = |other: &mut Opens, code, mods| {
        let batch = other.rig.arriving(vec![held(code, mods, 1)]);
        let scene = &mut other.rig.scene;
        scene.dispatch_input(batch.events, batch.edits).unwrap();
        other.rig.draw()
    };
    for (code, mods) in [(PASTE, mods::SUPER), (TAB, 0), (TAB, 0), (RETURN, 0)] {
        give(&mut other, code, mods)
    }
    assert_eq!(other.asked.get(), 0);
    o.go();
    o.press(RETURN);
    assert_eq!(o.seen(), (1, 1));
    // This proof is not used.
    o.press(TAB);
    other.rig.now += LOOK_NS;
    give(&mut other, RETURN, 0);
    assert_eq!(other.asked.get(), 1);
    o.input(vec![event(MOTION, 0, 0, (5, 5))]);
    o.key(TAB);
    assert_eq!(o.seen(), (1, 1));
}
