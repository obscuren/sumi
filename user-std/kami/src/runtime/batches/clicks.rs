//! The window changes between the press and the release of a click. A person pressed what they saw,
//! and a change elsewhere takes nothing from that.
use super::*;
use crate::table::{RowData, Version};

const STOP: Id = 1;
const WRAP: Id = 2;
const CARD: Id = 3;
const NOTES: Id = 4;
const SAVE: Id = 5;
const TABLE: Id = 6;
const FIELD: Id = 7;
const KEEP: Id = 8;
const NAME: Id = 11;
const TOTAL: Id = 12;
const MORE: Id = 13;
const HIGH: u32 = 700;
/// All that a click acts on when the button goes up.
const ALL: [Id; 6] = [STOP, WRAP, CARD, NOTES, SAVE, TOTAL];

struct Order;
impl Rows for Order {
    fn len(&self) -> usize {
        1
    }
    fn version(&self) -> Version {
        thread_local! { static ONE: Version = Version::new() }
        ONE.with(|one| *one)
    }
    fn key(&self, _: usize) -> Id {
        1
    }
    fn row(&self, _: usize) -> RowData {
        RowData::default().cell(NAME, "Ink").cell(TOTAL, "80")
    }
}
/// What a click can have done.
#[derive(Clone, Debug, PartialEq)]
struct Done {
    stopped: u32,
    saved: u32,
    wrap: bool,
    print_on: Id,
    page: Id,
    by: Option<(Id, bool)>,
}
/// An answer streams in at the bottom.
#[derive(Clone)]
struct Window {
    stopped: State<u32>,
    saved: State<u32>,
    wrap: State<bool>,
    print_on: State<Id>,
    page: State<Id>,
    by: State<Option<Sort>>,
    answer: State<String>,
    /// Texts above everything, which push it down.
    above: State<usize>,
    /// Buttons there.
    buttons: State<usize>,
    /// The name on the button, or none if it is not there.
    stop: State<Option<&'static str>>,
    /// Whether the button looks as if it is on.
    lit: State<bool>,
    /// The same for the button of the command, and whether the command turns it over.
    keeps: State<bool>,
    turns: State<bool>,
    /// Whether the second column is there.
    total: State<bool>,
    asks: State<bool>,
    /// The app wants the focus in the field.
    wants: State<bool>,
}
struct Desk {
    scene: Scene,
    w: Window,
}
impl Desk {
    /// With `keys` each has a key. Without, each has a place of its own in a row with a key.
    fn new(keys: bool) -> Self {
        let w = Window {
            stopped: State::new(0),
            saved: State::new(0),
            wrap: State::new(false),
            print_on: State::new(1),
            page: State::new(1),
            by: State::new(None),
            answer: State::new("Two".into()),
            above: State::new(0),
            buttons: State::new(0),
            stop: State::new(Some("Stop")),
            lit: State::new(false),
            keeps: State::new(false),
            turns: State::new(false),
            total: State::new(true),
            asks: State::new(false),
            wants: State::new(false),
        };
        let all = w.clone();
        let (text, picked) = (State::new(String::new()), State::new(Picked::default()));
        let scene = Scene::new(move |_| {
            let w = all.clone();
            let maybe = |v: View, key| if keys { v.key(key) } else { v };
            let line = |v: Vec<View>, key| Row::new(v).grow(0).key(100 + key);
            let (stopped, saved) = (w.stopped.clone(), w.saved.clone());
            let (keeps, turns) = (w.keeps.clone(), w.turns.get());
            let stop = w.stop.get().map(|name| {
                let stop = Button::new(name, move || stopped.set(stopped.get() + 1));
                maybe(stop.pressed(w.lit.get()), STOP)
            });
            let paper = |name, id| Radio::new(name, id, w.print_on.binding());
            let names = [NAME, TOTAL].into_iter();
            let names = names.filter(|key| *key == NAME || w.total.get());
            let names = names.map(|key| TableColumn {
                width: 100,
                grow: 0,
                sorts: true,
                ..TableColumn::new(key, if key == NAME { "Name" } else { "Total" })
            });
            let table = Table::new(names.collect(), Rc::new(Order), picked.binding());
            let above = (0..w.above.get()).map(|i| Text::new(format!("Line {i}")));
            let above = above.chain(
                (0..w.buttons.get())
                    .map(|_| Button::new("Delete", || panic!("nobody pressed this"))),
            );
            let mut parts = vec![
                Column::new(above.collect::<Vec<_>>()).grow(0).key(100),
                line(Vec::from_iter(stop), STOP),
                line(
                    vec![maybe(Checkbox::new("Wrap", w.wrap.binding()), WRAP)],
                    WRAP,
                ),
                line(vec![paper("Paper", 1), maybe(paper("Card", 2), CARD)], CARD),
                line(
                    [(NOTES + 40, "Order", 1), (NOTES, "Notes", 2)]
                        .map(|(_, name, id)| Tab::new(id, name, w.page.binding()))
                        .into(),
                    NOTES,
                ),
                line(
                    vec![maybe(
                        Button::command(Command::Save).pressed(w.keeps.get()),
                        SAVE,
                    )],
                    SAVE,
                ),
                line(
                    vec![maybe(
                        Button::menu("More", |m| m.command(Command::Save)).pressed(w.lit.get()),
                        MORE,
                    )],
                    MORE,
                ),
                line(
                    vec![
                        TextEditor::new(text.binding())
                            .key(FIELD)
                            .autofocus(w.wants.get()),
                    ],
                    FIELD,
                ),
                table.sorted(w.by.binding()).key(TABLE),
                Text::new(format!("{} {}", w.answer.get(), w.saved.get())).key(9),
            ];
            if w.asks.get() {
                let ask = Dialog::new(Button::new("Keep", || {}).key(KEEP));
                parts.push(ask.grow(0).key(120))
            }
            Column::new(parts).on_command(
                Command::Save,
                |_| true,
                move |_| {
                    saved.set(saved.get() + 1);
                    keeps.set(keeps.get() != turns)
                },
            )
        });
        let mut desk = Self { scene, w };
        desk.show();
        desk.scene.focus(desk.scene.id(FIELD).unwrap()).unwrap();
        desk.show();
        desk
    }
    fn show(&mut self) {
        show_at(&mut self.scene, HIGH)
    }
    fn done(&self) -> Done {
        let w = &self.w;
        Done {
            stopped: w.stopped.get(),
            saved: w.saved.get(),
            wrap: w.wrap.get(),
            print_on: w.print_on.get(),
            page: w.page.get(),
            by: w.by.get().map(|by| (by.column, by.down)),
        }
    }
    /// What is there after a click on this one, if nothing else happens.
    fn after(&self, thing: Id) -> Done {
        let mut done = self.done();
        match thing {
            STOP => done.stopped += 1,
            SAVE => done.saved += 1,
            WRAP => done.wrap = !done.wrap,
            CARD => done.print_on = 2,
            NOTES => done.page = 2,
            _ => done.by = Some((TOTAL, done.by == Some((TOTAL, false)))),
        }
        done
    }
    /// The place of an element, by the row that it is in. A column has the part of the table that
    /// its name is in.
    fn bounds(&self, thing: Id) -> Rect {
        let of = |key| self.scene.tree.bounds(self.scene.id(key).unwrap()).unwrap();
        let last = |key| {
            let last = self
                .scene
                .controls
                .paths
                .iter()
                .filter_map(|((parent, ..), id)| {
                    (Some(*parent) == self.scene.id(key)).then_some(*id)
                });
            self.scene.tree.bounds(last.max().unwrap()).unwrap()
        };
        match thing {
            TOTAL => Rect::new(of(TABLE).x + 100, of(TABLE).y, 100, 20),
            KEEP | FIELD | TABLE => of(thing),
            _ => last(100 + thing),
        }
    }
    fn at(&self, thing: Id) -> (i32, i32) {
        let r = self.bounds(thing);
        (r.x + 8, r.y + 8)
    }
    fn send(&mut self, down: i32, at: (i32, i32)) {
        receive(&mut self.scene, vec![event(BUTTON, 1, down, at)]);
    }
    /// Whether an element looks pressed in the picture.
    fn looks_pressed(&mut self, thing: Id) -> bool {
        self.scene.update(300, HIGH, 1).unwrap();
        let (r, color) = (self.bounds(thing), self.scene.env.theme.pressed);
        let mut pixels = vec![0; 300 * HIGH as usize];
        let format = sumi_gfx::Format::Opaque;
        let mut canvas = Canvas::new(&mut pixels, 300, HIGH, 300, 1, format).unwrap();
        self.scene.paint(&mut canvas, true).unwrap();
        let mut one = [0];
        let mut canvas = Canvas::new(&mut one, 1, 1, 1, 1, format).unwrap();
        canvas.fill(Rect::new(0, 0, 1, 1), Color::rgb(color));
        let mut rows = pixels.chunks(300).skip(r.y as usize).take(r.h as usize);
        let row = |row: &[u32]| {
            let row = &row[r.x as usize..][..r.w as usize];
            row.iter().filter(|pixel| **pixel == one[0]).count()
        };
        // The edge of a letter can have this color too.
        rows.any(|pixels| row(pixels) > 5)
    }
}
/// When the window is made anew: just before the release, in a picture before that, or at each piece
/// of an answer that streams in.
#[derive(Clone, Copy, Debug)]
enum When {
    Late,
    Picture,
    Pieces,
}
const TIMES: [When; 3] = [When::Late, When::Picture, When::Pieces];
impl Desk {
    fn change(&mut self, when: When, change: impl Fn(&Window)) {
        change(&self.w);
        match when {
            When::Late => {}
            When::Picture => self.show(),
            When::Pieces => {
                for _ in 0..12 {
                    self.w.answer.update(|answer| answer.push_str(" orders"));
                    self.show()
                }
            }
        }
    }
}
#[test]
fn a_click_counts_whatever_changes_beside_it() {
    for keys in [false, true] {
        for when in TIMES {
            let mut desk = Desk::new(keys);
            // Each of them twice in a row.
            for thing in ALL.into_iter().flat_map(|thing| [thing, thing]) {
                let (at, expected) = (desk.at(thing), desk.after(thing));
                let before = desk.done();
                desk.send(1, at);
                desk.change(when, |w| w.answer.update(|answer| answer.push('.')));
                assert_eq!(desk.done(), before, "{thing} {keys} {when:?}");
                desk.send(0, at);
                assert_eq!(desk.done(), expected, "{thing} {keys} {when:?}");
                // It is over.
                desk.send(0, at);
                desk.show();
                assert_eq!(desk.done(), expected, "{thing} {keys} {when:?}");
            }
        }
    }
}
/// The same in one batch, in which a command makes the window anew.
#[test]
fn a_click_counts_if_its_own_batch_changes_the_window() {
    for thing in ALL {
        let mut desk = Desk::new(true);
        let (at, mut expected) = (desk.at(thing), desk.after(thing));
        // The command counts, and the window shows how often.
        expected.saved += 1;
        let [press, release] = click(at);
        receive(&mut desk.scene, vec![press, ctrl(S), release]);
        desk.show();
        assert_eq!(desk.done(), expected, "{thing}");
    }
}
#[test]
fn what_is_pressed_looks_so_until_it_can_not_act() {
    for keys in [false, true] {
        for thing in [STOP, WRAP, CARD] {
            let mut desk = Desk::new(keys);
            assert!(!desk.looks_pressed(thing));
            let at = desk.at(thing);
            desk.send(1, at);
            for above in [0, 0, 4, 1] {
                desk.w.above.set(above);
                desk.w.answer.update(|answer| answer.push('.'));
                assert!(desk.looks_pressed(thing), "{thing} {keys} {above}");
            }
            desk.send(0, at);
            assert!(!desk.looks_pressed(thing), "{thing} {keys}");
            // A dialog opens. It is over then, also when that is gone again.
            let at = desk.at(thing);
            desk.send(1, at);
            assert!(desk.looks_pressed(thing));
            for asks in [true, false] {
                desk.w.asks.set(asks);
                assert!(!desk.looks_pressed(thing), "{thing} {keys}");
            }
        }
    }
    let mut desk = Desk::new(false);
    let at = desk.at(STOP);
    desk.send(1, at);
    desk.w.stop.set(Some("Delete"));
    assert!(!desk.looks_pressed(STOP));
    // It has the old name again, but it is over.
    desk.w.stop.set(Some("Stop"));
    assert!(!desk.looks_pressed(STOP));
    desk.send(0, at);
    assert_eq!(desk.done().stopped, 0);
}
/// With a key it is the same button, whatever its name is.
#[test]
fn a_button_with_another_name_is_the_same_one_only_with_a_key() {
    for keys in [false, true] {
        for when in TIMES {
            let mut desk = Desk::new(keys);
            let at = desk.at(STOP);
            desk.send(1, at);
            desk.change(when, |w| w.stop.set(Some("Stop (3 s)")));
            desk.send(0, at);
            assert_eq!(desk.done().stopped, u32::from(keys), "{when:?}")
        }
    }
}
/// The person saw "off" and wants "on". If the app has turned it on meanwhile, that is done.
#[test]
fn a_click_never_turns_off_what_the_person_saw_off() {
    for when in TIMES {
        for on in [false, true] {
            let mut desk = Desk::new(true);
            desk.w.wrap.set(on);
            desk.w.lit.set(on);
            desk.show();
            let at = desk.at(WRAP);
            desk.send(1, at);
            desk.change(when, |w| w.wrap.set(!on));
            desk.send(0, at);
            assert_eq!(desk.done().wrap, !on, "{when:?}");
            // The next click is for what is there now.
            desk.show();
            desk.send(1, at);
            desk.send(0, at);
            assert_eq!(desk.done().wrap, on, "{when:?}");
            // A button that shows whether something is on is one of these too.
            let at = desk.at(STOP);
            desk.show();
            desk.send(1, at);
            desk.change(when, |w| w.lit.set(!on));
            desk.send(0, at);
            assert_eq!(desk.done().stopped, 0, "{when:?}")
        }
        // A choice and a tab always mean the same: this one.
        for (thing, other) in [
            (CARD, 1),
            (CARD, 2),
            (CARD, 3),
            (NOTES, 1),
            (NOTES, 2),
            (NOTES, 3),
        ] {
            let mut desk = Desk::new(true);
            let (at, expected) = (desk.at(thing), desk.after(thing));
            desk.send(1, at);
            desk.change(when, |w| {
                if thing == CARD { &w.print_on } else { &w.page }.set(other)
            });
            desk.send(0, at);
            assert_eq!(desk.done(), expected, "{thing} {other} {when:?}")
        }
    }
}
/// A button for a command can show that something is on, too. It is turned over by the app, by a key
/// or twice, with a picture in between.
#[test]
fn a_command_button_never_turns_back_what_was_turned_meanwhile() {
    for keys in [false, true] {
        for when in TIMES {
            for on in [false, true] {
                let mut desk = Desk::new(keys);
                desk.w.keeps.set(on);
                desk.w.turns.set(true);
                desk.show();
                let at = desk.at(SAVE);
                desk.send(1, at);
                desk.change(when, |w| w.keeps.set(!on));
                desk.send(0, at);
                assert_eq!(
                    (desk.w.keeps.get(), desk.done().saved),
                    (!on, 0),
                    "{when:?}"
                );
                desk.show();
                desk.send(1, at);
                for now in [on, !on] {
                    desk.w.keeps.set(now);
                    desk.show()
                }
                desk.send(0, at);
                assert_eq!(
                    (desk.w.keeps.get(), desk.done().saved),
                    (!on, 0),
                    "{when:?}"
                );
                // The next click is for what is there now.
                desk.send(1, at);
                desk.send(0, at);
                assert_eq!((desk.w.keeps.get(), desk.done().saved), (on, 1), "{when:?}")
            }
        }
    }
    // The key does the same as the button, and the button then nothing.
    let mut desk = Desk::new(true);
    desk.w.turns.set(true);
    desk.show();
    let [press, release] = click(desk.at(SAVE));
    let events = vec![press.clone(), ctrl(S), release.clone()];
    receive(&mut desk.scene, events);
    assert_eq!((desk.w.keeps.get(), desk.done().saved), (true, 1));
    // Two clicks in one batch are two, as with a picture in between.
    let events = [press, release];
    receive(&mut desk.scene, [&events[..], &events].concat());
    assert_eq!((desk.w.keeps.get(), desk.done().saved), (true, 3))
}
/// A click on the name of a column asks for an order that the person sees is not there. If the app
/// has changed that, the click would ask for another one.
#[test]
fn a_click_on_a_name_is_for_the_order_that_was_seen() {
    let by = |column, down| Some(Sort { column, down });
    let up = by(TOTAL, false);
    let down = by(TOTAL, true);
    let other = by(NAME, false);
    for when in TIMES {
        for (before, now, counts) in [
            (None, up, false),
            (None, down, false),
            (up, down, false),
            (up, None, false),
            (up, other, false),
            (down, up, false),
            // This column has no order, before and after.
            (None, other, true),
            (other, by(NAME, true), true),
            (other, None, true),
        ] {
            let mut desk = Desk::new(true);
            desk.w.by.set(before);
            desk.show();
            let at = desk.at(TOTAL);
            desk.send(1, at);
            desk.change(when, |w| w.by.set(now));
            desk.send(0, at);
            let expected = if counts { up } else { now };
            assert_eq!(desk.w.by.get(), expected, "{before:?} {now:?} {when:?}")
        }
    }
    // Another order for one picture, or no such column.
    let ways: [fn(&Window, bool); 2] = [
        |w, there| {
            let order = Sort {
                column: TOTAL,
                down: false,
            };
            w.by.set((!there).then_some(order))
        },
        |w, there| w.total.set(there),
    ];
    for way in ways {
        let mut desk = Desk::new(true);
        let at = desk.at(TOTAL);
        desk.send(1, at);
        for there in [false, true] {
            way(&desk.w, there);
            desk.show()
        }
        desk.send(0, at);
        assert_eq!(desk.w.by.get(), None)
    }
}
/// A command is for what has the focus. If that is something else at the release, or was in between,
/// it would be for what the person did not mean.
#[test]
fn a_command_button_does_nothing_if_the_focus_moves() {
    for thing in [SAVE, MORE] {
        for back in [false, true] {
            let mut desk = Desk::new(true);
            let field = desk.scene.focused().unwrap();
            desk.scene.focus(desk.scene.id(STOP).unwrap()).unwrap();
            desk.show();
            let (at, before) = (desk.at(thing), desk.done());
            desk.send(1, at);
            desk.w.wants.set(true);
            desk.show();
            assert_eq!(desk.scene.focused(), Some(field));
            if back {
                desk.scene.focus(desk.scene.id(STOP).unwrap()).unwrap()
            }
            desk.send(0, at);
            assert_eq!(desk.done(), before, "{thing} {back}");
            assert!(desk.scene.popup.is_none(), "{thing} {back}")
        }
    }
}
/// The window shows another order, and "Paid" is at the same place with the same name. Nobody has
/// ticked that one. An app can also make new states for the orders, at the addresses of old ones.
#[test]
fn a_box_or_a_choice_of_another_order_is_not_the_one_that_was_pressed() {
    type Order = (State<bool>, State<Id>);
    let new = || -> Order { (State::new(false), State::new(1)) };
    for (what, keys, days, late) in (0..48).map(|i| (i % 3, i / 3 % 2 == 0, i / 6 % 4, i / 24 == 0))
    {
        let today = Rc::new(RefCell::new(new()));
        let (order, day) = (today.clone(), State::new(0));
        let shown = day.clone();
        let mut scene = Scene::new(move |_| {
            shown.get();
            let (paid, by) = &*order.borrow();
            let part = match what {
                0 => Checkbox::new("Paid", paid.binding()),
                1 => Radio::new("Card", 2, by.binding()),
                _ => Tab::new(2, "Notes", by.binding()),
            };
            Column::new(if keys { part.key(2) } else { part })
        });
        show(&mut scene);
        let (id, _) = scene.controls.views.iter().last().unwrap();
        let r = scene.tree.bounds(*id).unwrap();
        let [press, release] = click((r.x + 8, r.y + 8));
        let done = || {
            let (paid, by) = today.borrow().clone();
            (paid.get() || by.get() == 2, days)
        };
        receive(&mut scene, vec![press.clone()]);
        for _ in 0..days {
            today.replace(new());
            day.set(day.get() + 1);
            if !late {
                show(&mut scene)
            }
        }
        receive(&mut scene, vec![release.clone()]);
        assert_eq!(done(), (days == 0, days), "{what} {keys} {late}");
        // The next click is for the order that is there now.
        if days > 0 {
            show(&mut scene);
            receive(&mut scene, vec![press, release]);
            assert_eq!(done(), (true, days), "{what} {keys} {late}")
        }
    }
}
/// Only the name was pressed, and not the whole table. The release is where a row was.
#[test]
fn the_old_place_of_a_name_is_not_that_of_its_table() {
    let mut desk = Desk::new(true);
    let (at, table) = (desk.at(TOTAL), desk.bounds(TABLE));
    desk.send(1, at);
    desk.w.above.set(14);
    desk.show();
    let free = |y: &i32| {
        let on = desk.scene.tree.hit(290, *y);
        let v = on.and_then(|id| desk.scene.controls.views.get(&id));
        v.is_none_or(|v| matches!(v.kind, Kind::Row | Kind::Column | Kind::Label))
    };
    let y = (table.y + 30..table.y + table.h as i32).find(free).unwrap();
    desk.send(0, (290, y));
    assert_eq!(desk.w.by.get(), None)
}
/// The menu of a button opens at the release, below the button.
#[test]
fn a_button_with_a_menu_opens_it_where_the_button_is_now() {
    for keys in [false, true] {
        for when in TIMES {
            for (texts, buttons, along, opens) in [
                (0, 0, false, true),
                (14, 0, false, true),
                (14, 0, true, true),
                (0, 12, false, matches!(when, When::Late)),
                (0, 12, true, true),
                (60, 0, false, matches!(when, When::Late)),
            ] {
                let mut desk = Desk::new(keys);
                let mut at = desk.at(MORE);
                desk.send(1, at);
                desk.change(when, |w| {
                    w.above.set(texts);
                    w.buttons.set(buttons);
                    // It opens the menu in any case, so this is no reason not to.
                    w.lit.set(true)
                });
                if along {
                    desk.show();
                    at = desk.at(MORE)
                }
                desk.send(0, at);
                let what = format!("{keys} {when:?} {texts} {buttons} {along}");
                let anchor = desk.scene.popup.as_ref().map(|menu| menu.anchor);
                let r = desk.bounds(MORE);
                let below = (r.x, r.y + r.h as i32);
                assert_eq!(anchor, opens.then_some(below), "{what}")
            }
        }
        // It is gone, or there again.
        let mut desk = Desk::new(keys);
        let at = desk.at(MORE);
        desk.send(1, at);
        for asks in [true, false] {
            desk.w.asks.set(asks);
            desk.show()
        }
        desk.send(0, at);
        assert!(desk.scene.popup.is_none(), "{keys}")
    }
}
/// What is pressed moves away while the button is down.
#[test]
fn a_click_counts_where_it_was_and_where_it_is() {
    for thing in ALL {
        for when in TIMES {
            // The pointer stays where it is, goes with the element, or goes to something else.
            for (what, counts) in [("stays", true), ("goes along", true), ("elsewhere", false)] {
                let mut desk = Desk::new(true);
                let (from, expected) = (desk.at(thing), desk.after(thing));
                desk.send(1, from);
                // Only texts are at the old places then.
                desk.change(when, |w| w.above.set(14));
                if what != "stays" {
                    desk.show()
                }
                let to = match what {
                    "stays" => from,
                    "goes along" => desk.at(thing),
                    _ => (290, 3),
                };
                let before = desk.done();
                desk.send(0, to);
                let expected = if counts { expected } else { before };
                assert_eq!(desk.done(), expected, "{thing} {when:?} {what}")
            }
        }
    }
}
/// Another button is there now. Nobody pressed that, and the person sees it there at the release. If
/// it comes only after that, they let go of what they pressed.
#[test]
fn a_click_is_for_nothing_where_something_else_to_press_is_now() {
    for thing in ALL {
        for when in TIMES {
            let mut desk = Desk::new(true);
            let (at, before, after) = (desk.at(thing), desk.done(), desk.after(thing));
            desk.send(1, at);
            desk.change(when, |w| w.buttons.set(12));
            desk.send(0, at);
            let expected = if let When::Late = when { after } else { before };
            assert_eq!(desk.done(), expected, "{thing} {when:?}")
        }
    }
}
#[test]
fn a_click_on_what_is_out_of_view_is_for_nothing() {
    for thing in ALL {
        for when in TIMES {
            let mut desk = Desk::new(true);
            let (at, before, after) = (desk.at(thing), desk.done(), desk.after(thing));
            desk.send(1, at);
            desk.change(when, |w| w.above.set(60));
            desk.send(0, at);
            // It is still under the pointer for the person, if the change comes that late.
            let expected = if let When::Late = when { after } else { before };
            assert_eq!(desk.done(), expected, "{thing} {when:?}")
        }
    }
}
/// Lines come below a table, in an area that follows its end, so the table goes up and out of view,
/// first the names of its columns and then the row. The pointer stays where it was.
#[test]
fn a_click_on_a_name_that_is_out_of_view_is_for_nothing() {
    // Beside the table while the name is in view, while only the row is, and while nothing is.
    let mut met = [0; 3];
    for (lines, when) in (1..20).flat_map(|lines| [(lines, When::Late), (lines, When::Picture)]) {
        let (below, by) = (State::new(0), State::new(None));
        let (more, sorted) = (below.clone(), by.clone());
        let picked = State::new(Picked::default());
        let mut scene = Scene::new(move |_| {
            let name = TableColumn {
                sorts: true,
                ..TableColumn::new(TOTAL, "Total")
            };
            let table = Table::new(vec![name], Rc::new(Order), picked.binding());
            let table = table.sorted(sorted.binding()).grow(0).key(TABLE);
            let text = |i| Text::new(format!("Line {i}"));
            let mut inside = Vec::from_iter((0..8).map(text));
            inside.push(table);
            inside.extend((0..more.get()).map(text));
            Scroll::new(inside).follow_end(true)
        });
        show(&mut scene);
        let table = scene.id(TABLE).unwrap();
        let r = scene.tree.bounds(table).unwrap();
        let names = Some(seen::InTable::Column(TOTAL));
        let on_name = |y: &i32| scene.tree.table_at(table, 9, *y) == names;
        let name = (r.y..).take_while(on_name).count() as i32;
        let at = (9, r.y + 8);
        receive(&mut scene, vec![event(BUTTON, 1, 1, at)]);
        below.set(lines);
        let mut counts = true;
        if let When::Picture = when {
            show(&mut scene);
            // The top of the table can be above the area.
            let y = scene.tree.local_point(table, at.0, at.1).unwrap().1;
            let top = at.1 - y;
            counts = y < name;
            if y >= r.h as i32 {
                counts = top + name > 0;
                let row = top + r.h as i32 > 0;
                met[if counts { 0 } else { 2 - usize::from(row) }] += 1
            }
        }
        receive(&mut scene, vec![event(BUTTON, 1, 0, at)]);
        let expected = counts.then_some((TOTAL, false));
        let by = by.get().map(|by: Sort| (by.column, by.down));
        assert_eq!(by, expected, "{lines} {when:?}")
    }
    assert!(met.iter().all(|times| *times > 0), "{met:?}")
}
/// Two tables have a column with the same key.
#[test]
fn a_click_on_a_name_is_not_for_that_of_another_table() {
    let by = [(); 2].map(|_| State::new(None));
    let (sorted, picked) = (by.clone(), State::new(Picked::default()));
    let mut scene = Scene::new(move |_| {
        let table = |at: usize| {
            let name = TableColumn {
                sorts: true,
                ..TableColumn::new(TOTAL, "Total")
            };
            let table = Table::new(vec![name], Rc::new(Order), picked.binding());
            let table = table.sorted(sorted[at].binding());
            table.key(TABLE + at as Id)
        };
        Column::new((table(0), table(1)))
    });
    show(&mut scene);
    let at = |key| {
        let r = scene.tree.bounds(scene.id(key).unwrap()).unwrap();
        (r.x + 8, r.y + 8)
    };
    let [one, other] = [at(TABLE), at(TABLE + 1)];
    for (to, sorts) in [(other, false), (one, true)] {
        receive(&mut scene, vec![event(BUTTON, 1, 1, one)]);
        receive(&mut scene, vec![event(BUTTON, 1, 0, to)]);
        let done = [0, 1].map(|at: usize| by[at].get().is_some());
        assert_eq!(done, [sorts, false])
    }
}
#[test]
fn a_click_on_what_is_gone_or_behind_a_dialog_is_for_nothing() {
    for keys in [false, true] {
        // It is there again in the end, or not.
        for back in [false, true] {
            let mut desk = Desk::new(keys);
            let at = desk.at(STOP);
            desk.send(1, at);
            desk.w.stop.set(None);
            desk.show();
            if back {
                desk.w.stop.set(Some("Stop"));
                desk.show()
            }
            desk.send(0, at);
            assert_eq!(desk.done().stopped, 0);
            for thing in ALL {
                let mut desk = Desk::new(keys);
                let (at, before) = (desk.at(thing), desk.done());
                desk.send(1, at);
                desk.w.asks.set(true);
                desk.show();
                if back {
                    desk.w.asks.set(false);
                    desk.show()
                }
                desk.send(0, at);
                assert_eq!(desk.done(), before, "{thing} {keys} {back}")
            }
        }
    }
}
/// What ends a press, ends it also if the window changes around that. It does not come back.
#[test]
fn a_press_that_is_called_off_does_not_come_back() {
    type End = fn(&mut Desk);
    let ends: [(&str, End); 5] = [
        ("the window loses the focus", |desk| {
            desk.scene.window_focus()
        }),
        ("it is hidden", |desk| desk.scene.cancel()),
        ("the other button", |desk| {
            let at = desk.at(STOP);
            receive(&mut desk.scene, vec![event(BUTTON, 2, 1, at)]);
        }),
        ("a menu", |desk| {
            assert!(desk.scene.keyboard_menu());
            desk.scene.dismiss()
        }),
        ("another size", |desk| {
            desk.scene.update(290, HIGH, 1).unwrap();
        }),
    ];
    for (what, end) in ends {
        for thing in ALL {
            let mut desk = Desk::new(true);
            let (at, before) = (desk.at(thing), desk.done());
            // The field has a menu, and only a button for a command leaves the focus there.
            if what == "a menu" && thing != SAVE {
                continue;
            }
            desk.send(1, at);
            desk.show();
            end(&mut desk);
            desk.w.answer.set("More".into());
            desk.show();
            desk.send(0, at);
            assert_eq!(desk.done(), before, "{thing} {what}")
        }
    }
}
/// A release can go to another window. What was pressed looks so until the next press, whatever that
/// is for.
#[test]
fn a_press_without_a_release_ends_at_the_next_one() {
    for next in [SAVE, WRAP, TABLE, 0] {
        let mut desk = Desk::new(true);
        let (at, before) = (desk.at(STOP), desk.done());
        desk.send(1, at);
        assert!(desk.looks_pressed(STOP));
        // At the end there is nothing.
        let other = if next == 0 { (900, 900) } else { desk.at(next) };
        desk.send(1, other);
        assert!(!desk.looks_pressed(STOP), "{next}");
        desk.send(0, at);
        assert_eq!(desk.done(), before, "{next}")
    }
}
/// The app asks for the focus elsewhere. The person has not let go of the button yet.
#[test]
fn a_click_counts_if_the_app_moves_the_focus() {
    for thing in [STOP, WRAP, CARD, NOTES] {
        for when in TIMES {
            let mut desk = Desk::new(true);
            let (at, expected) = (desk.at(thing), desk.after(thing));
            desk.send(1, at);
            desk.change(when, |w| w.wants.set(true));
            desk.send(0, at);
            assert_eq!(desk.done(), expected, "{thing} {when:?}");
            assert_eq!(desk.scene.focused(), desk.scene.id(FIELD))
        }
    }
}

/// One line of the window in the random walk.
#[derive(Clone, Debug, PartialEq)]
struct Line {
    /// Its key, if it has one.
    key: Option<Id>,
    what: What,
    name: &'static str,
    /// The number of its state, if it is a box. A button says it when it is pressed.
    of: usize,
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum What {
    Text,
    Button,
    Checkbox,
}
/// What the model holds of a press.
struct Held {
    line: Line,
    /// Its place among the lines, and in the window.
    at: usize,
    place: Rect,
    on: bool,
}
/// Presses, changes and releases at random, against a model that knows only the rule. A click acts if
/// the line is the same one, with the same state if it is a box, has been there ever since the press
/// and is in view, and if the pointer is on it, or where it was with nothing else to press there now.
#[test]
fn a_click_acts_by_the_rule_whatever_changes() {
    const LOW: u32 = 200;
    let seeds = std::env::var("KAMI_SEEDS").map_or(400, |seeds| seeds.parse().unwrap());
    // Clicks that acted without a change, after one, and where the line had been, and those that did
    // not act.
    let mut met = [0; 4];
    for seed in 1_u64..=seeds {
        let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let mut last = 0;
        let mut new = |dice: &mut Dice| {
            last += 1;
            Line {
                key: (dice.below(2) == 0).then_some(last as Id),
                what: dice.one(&[What::Text, What::Button, What::Checkbox]),
                name: dice.one(&["Stop", "Delete"]),
                of: last,
            }
        };
        let shown = State::new((0..6).map(|_| new(&mut dice)).collect::<Vec<_>>());
        let asks = State::new(false);
        let boxes = Vec::from_iter((0..200).map(|_| State::new(false)));
        let log = Rc::new(RefCell::new(vec![]));
        let (all, open, states, output) = (shown.clone(), asks.clone(), boxes.clone(), log.clone());
        let mut scene = Scene::new(move |_| {
            let view = |line: &Line| {
                let (of, log) = (line.of, output.clone());
                let v = match line.what {
                    What::Text => Text::new(line.name),
                    What::Button => Button::new(line.name, move || log.borrow_mut().push(of)),
                    What::Checkbox => Checkbox::new(line.name, states[of].binding()),
                };
                match line.key {
                    Some(key) => v.key(key),
                    None => v,
                }
            };
            let mut all = Vec::from_iter(all.get().iter().map(view));
            if open.get() {
                all.push(Dialog::new(Text::new("Sure?")).key(1000))
            }
            Column::new(all)
        });
        show_at(&mut scene, LOW);
        let place = |scene: &Scene, lines: &[Line], at: usize| {
            let line = &lines[at];
            let (paths, key) = (&scene.controls.paths, line.key.unwrap_or(at as Id));
            let root = paths.iter().find(|((parent, ..), _)| *parent == 1);
            let id = paths[&(*root.unwrap().1, line.key.is_some(), key)];
            scene.tree.bounds(id).unwrap()
        };
        let holds = |r: Rect, (x, y): (i32, i32)| {
            (r.x..r.x + r.w as i32).contains(&x) && (r.y..r.y + r.h as i32).contains(&y)
        };
        let mut story = vec![];
        for _ in 0..12 {
            let lines = shown.get();
            // The changes before were each in a picture by now.
            show_at(&mut scene, LOW);
            let at = dice.below(lines.len());
            let r = place(&scene, &lines, at);
            if r.h < 6 {
                continue;
            }
            let from = (r.x + 5, r.y + r.h as i32 / 2);
            receive(&mut scene, vec![event(BUTTON, 1, 1, from)]);
            let mut held = (lines[at].what != What::Text).then(|| Held {
                on: boxes[lines[at].of].get(),
                line: lines[at].clone(),
                at,
                place: r,
            });
            story.push(format!("press {:?} in {lines:?}", lines[at]));
            // Which line it is now, if it is still the same one.
            let same = |held: &Held| {
                let lines = shown.get();
                let at = match held.line.key {
                    Some(_) => lines.iter().position(|line| line.key == held.line.key)?,
                    None => held.at,
                };
                let line = lines.get(at)?;
                let same = line.what == held.line.what
                    && line.key == held.line.key
                    && (line.key.is_some() || line.name == held.line.name)
                    && (line.what != What::Checkbox
                        || line.of == held.line.of && boxes[line.of].get() == held.on)
                    && !asks.get();
                same.then_some(at)
            };
            let changes = dice.below(4);
            // The last one can come so late that the person has not seen it at the release.
            let late = dice.below(3) == 0;
            let mut seen = lines.clone();
            for i in 0..changes {
                let mut lines = shown.get();
                let at = dice.below(lines.len());
                match dice.below(12) {
                    0 | 1 => lines.insert(at, new(&mut dice)),
                    2 | 3 => {
                        let line = new(&mut dice);
                        lines.insert(
                            0,
                            Line {
                                what: What::Text,
                                ..line
                            },
                        )
                    }
                    4 | 5 if lines.len() > 2 => drop(lines.remove(at)),
                    6 => lines[at].name = dice.one(&["Stop", "Delete", "Sure"]),
                    7 => {
                        let other = dice.below(lines.len());
                        lines.swap(at, other)
                    }
                    8 => {
                        let on = &boxes[lines[at].of];
                        on.set(!on.get())
                    }
                    9 if dice.below(3) == 0 => asks.set(true),
                    10 => asks.set(false),
                    _ => {}
                }
                story.push(format!("{lines:?}, dialog {}", asks.get()));
                shown.set(lines);
                if i + 1 < changes || !late {
                    show_at(&mut scene, LOW);
                    seen = shown.get();
                }
                held = held.filter(|held| same(held).is_some());
            }
            // Mostly at the same point, or on some line.
            let mut to = from;
            if dice.below(4) == 0 {
                let r = place(&scene, &seen, dice.below(seen.len()));
                to = (r.x + 5, r.y + r.h as i32 / 2)
            }
            // What the person sees there. That is a line of the window before a late change.
            let under = (0..seen.len()).find(|at| holds(place(&scene, &seen, *at), to));
            let open = scene.controls.dialog.is_some();
            let on_it = held.as_ref().is_some_and(|held| match held.line.key {
                Some(_) => under.is_some_and(|at| seen[at].key == held.line.key),
                None => under == Some(held.at),
            });
            let on_it = on_it && !open;
            let at = held.as_ref().and_then(same);
            let before = Vec::from_iter(boxes.iter().map(State::get));
            receive(&mut scene, vec![event(BUTTON, 1, 0, to)]);
            // The boxes that it turned over, and the buttons.
            let turned = (0..before.len()).filter(|of| boxes[*of].get() != before[*of]);
            let done = Vec::from_iter(turned.chain(log.take()));
            // The places after a late change. What the click does shows only in the next picture.
            let now = shown.get();
            let was = held.as_ref().is_some_and(|held| holds(held.place, to));
            let other = (0..now.len())
                .any(|at| now[at].what != What::Text && holds(place(&scene, &now, at), to));
            let stays = |at: &usize| was && !other && place(&scene, &now, *at).h > 0;
            let expected = at.filter(|at| on_it || stays(at)).map(|at| now[at].of);
            met[match expected {
                Some(_) if changes == 0 => 0,
                Some(_) if on_it => 1,
                Some(_) => 2,
                None => 3,
            }] += 1;
            story.push(format!("release at {to:?} from {from:?}"));
            assert_eq!(done, Vec::from_iter(expected), "{seed}: {story:#?}");
            asks.set(false);
            while shown.get().len() > 9 {
                shown.update(|lines| {
                    lines.remove(0);
                })
            }
        }
    }
    assert!(met.iter().all(|times| *times > 100), "{met:?}")
}
