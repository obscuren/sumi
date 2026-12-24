//! An open dialog has all input of its window, also what comes in the batch that opens it.
use super::*;
use Command::{Close, Copy, Open, Save};

const LETTER_O: u16 = 18;
const HIGH: u32 = 700;

/// A window with one of everything that takes input, and over it as many dialogs as `depth` says.
/// Ctrl+S opens one and Ctrl+W closes one, on whatever has the focus.
struct Desk {
    scene: Scene,
    depth: State<usize>,
    text: State<String>,
    rows: State<Vec<Id>>,
    share: State<u16>,
    /// What is typed in the first dialog.
    name: State<String>,
    log: Log,
}
/// The keys of the elements behind.
const FIELD: Id = 1;
const LIST: Id = 2;
const SPLIT: Id = 3;
const PHOTO: Id = 4;
const AREA: Id = 5;
const BAR: Id = 6;
const TOOL: Id = 7;
const PLAIN: Id = 8;
/// And of those in the dialogs.
const DIALOG: Id = 20;
const NAME: Id = 21;
const OK: Id = 22;
const SECOND: Id = 30;
const YES: Id = 31;

impl Desk {
    fn new() -> Self {
        let (depth, rows, share) = (State::new(0), State::new(vec![2]), State::new(500));
        let (text, name) = (State::new("text".to_owned()), State::new(String::new()));
        let log = Log::default();
        let states = (depth.clone(), rows.clone(), share.clone(), log.clone());
        let texts = (text.clone(), name.clone());
        let scene = Scene::new(move |_| {
            let (depth, rows, share, log) = &states;
            let commands = |v: View| {
                let (more, less) = (depth.clone(), depth.clone());
                v.on_command(Save, |_| true, move |_| more.set(more.get() + 1))
                    .on_command(Close, |_| true, move |_| less.set(less.get() - 1))
            };
            let files = (1..=9).map(|i| (i, format!("File {i}"))).collect();
            let (point, second) = (log.clone(), log.clone());
            let photo = Drawing::new("Photo", |_, _| {})
                .on_point(move |_, _| point.borrow_mut().push("point".into()))
                .on_context_point(move |_, _| second.borrow_mut().push("second".into()))
                .on_text(|_| panic!("nobody types here"))
                .context_menu(|m| m.command(Copy))
                .on_command(Copy, |_| true, |_| {});
            let buttons = (0..9).map(|i| Button::new(format!("Row {i}"), say(log, "row")));
            let list = FileTree::new(files, rows.binding()).key(LIST);
            let parts = (list.context_menu(|m| m.command(Save)), photo.key(PHOTO));
            let mut all = vec![
                MenuBar::new(MenuBar::item("File", |m| m.command(Open)).key(BAR)).grow(0),
                Button::command(Save).key(TOOL),
                Button::new("Plain", say(log, "plain")).key(PLAIN),
                commands(TextEditor::new(texts.0.binding())).key(FIELD),
                Split::at(parts, share.binding()).key(SPLIT),
                Scroll::new(Vec::from_iter(buttons)).key(AREA),
            ];
            if depth.get() > 0 {
                let mut inside = vec![
                    commands(TextEditor::new(texts.1.binding())).key(NAME),
                    commands(Button::new("OK", say(log, "ok"))).key(OK),
                ];
                if depth.get() > 1 {
                    let yes = commands(Button::new("Yes", say(log, "yes"))).key(YES);
                    inside.push(Dialog::new(yes).key(SECOND))
                }
                all.push(Dialog::new(inside).label("Name").key(DIALOG))
            }
            let open = say(log, "open");
            commands(Column::new(all)).on_command(Open, |_| true, move |_| open())
        });
        let mut desk = Self {
            scene,
            depth,
            text,
            rows,
            share,
            name,
            log,
        };
        desk.show();
        desk
    }
    fn show(&mut self) {
        show_at(&mut self.scene, HIGH)
    }
    /// Each event with a picture after it, or all in one batch.
    fn send(&mut self, events: &[LocalInput], batch: bool) {
        for some in events.chunks(if batch { events.len() } else { 1 }) {
            receive(&mut self.scene, some.to_vec());
            self.show()
        }
    }
    fn focus(&mut self, key: Id) {
        let id = self.scene.id(key).unwrap();
        self.scene.focus(id).unwrap();
        self.show()
    }
    fn bounds(&self, key: Id) -> Rect {
        let id = self.scene.id(key).unwrap();
        self.scene.tree.bounds(id).unwrap()
    }
    fn focused(&self) -> Option<Id> {
        self.scene.controls.views[&self.scene.focused()?].key
    }
    /// All that input behind the dialog could have changed.
    fn behind(&self) -> String {
        let list = self.scene.id(LIST).unwrap();
        let r = self.bounds(LIST);
        let first = self.scene.tree.row_at(list, r.x + 5, r.y + 5);
        // The first button that is in view.
        let mut views = self.scene.controls.views.iter();
        let seen = |id: &Id| self.scene.tree.bounds(*id).is_some_and(|r| r.h > 0);
        let area = views.find(|(id, v)| v.label.starts_with("Row") && seen(id));
        let area = area.map(|(_, v)| &v.label);
        let (text, rows, share) = (self.text.get(), self.rows.get(), self.share.get());
        let (log, menu) = (self.log.borrow(), self.scene.popup.is_some());
        format!("{text} {rows:?} {share} {log:?} {menu} {first:?} {area:?}")
    }
}

#[test]
fn no_click_gets_behind_a_dialog() {
    for of in [FIELD, LIST, SPLIT, PHOTO, AREA, BAR, TOOL, PLAIN] {
        for button in [1, 2] {
            // The dialog is open, or opens just before the press, or while the button is held.
            for when in 0..3 {
                for batch in [false, true] {
                    let what = format!("{of}, button {button}, {when}, {batch}");
                    let mut desk = Desk::new();
                    desk.focus(FIELD);
                    match (when, batch) {
                        (0, _) => desk.send(&[ctrl(S)], batch),
                        // That is the same as the one before.
                        (1, false) => continue,
                        _ => {}
                    }
                    let (mut from, r) = (at(&desk.scene, of), desk.bounds(of));
                    let bar = of == SPLIT || of == AREA;
                    if bar {
                        let far = if of == SPLIT { r.w / 2 } else { r.w - 4 };
                        from = (r.x + far as i32, r.y + 9);
                        // Nobody can hold it when the dialog is open.
                        let there = desk.scene.tree.bar_at(from.0, from.1);
                        assert_eq!(there.is_some(), when > 0, "{what}")
                    }
                    let to = if bar {
                        (from.0 - 30, from.1 + 30)
                    } else {
                        from
                    };
                    let before = desk.behind();
                    let press = event(BUTTON, button, 1, from);
                    let moves = event(MOTION, 0, 0, to);
                    let release = event(BUTTON, button, 0, to);
                    match when {
                        0 => desk.send(&[press, moves, release], batch),
                        1 => desk.send(&[ctrl(S), press, moves, release], batch),
                        _ => {
                            desk.send(&[press, ctrl(S), moves, release], batch);
                            // The press itself came before.
                            if of == PHOTO && button == 1 {
                                assert_eq!(desk.log.take(), ["point"], "{what}")
                            }
                        }
                    }
                    assert_eq!(desk.behind(), before, "{what}");
                    assert_eq!(
                        (desk.depth.get(), desk.focused()),
                        (1, Some(NAME)),
                        "{what}"
                    )
                }
            }
        }
    }
}
#[test]
fn the_wheel_and_the_keys_stay_in_the_dialog() {
    for batch in [false, true] {
        let mut desk = Desk::new();
        desk.focus(FIELD);
        let area = at(&desk.scene, AREA);
        let list = at(&desk.scene, LIST);
        let before = desk.behind();
        let wheel = |at| event(MOTION, SCROLL, 1, at);
        let mut events = vec![ctrl(S), wheel(area), wheel(list), ctrl(LETTER_O)];
        // Around in the dialog, and never out of it.
        events.extend([key(TAB), key(TAB), key(TAB), key(TAB)]);
        events.extend([key(0x4e), key(DOWN), key(0x4d)]);
        desk.send(&events, batch);
        assert_eq!(desk.behind(), before);
        assert_eq!(desk.focused(), Some(NAME));
        let letters = vec![key(4), key(4)];
        let edits = vec![typed(0, COMMIT_TEXT, "a"), typed(1, COMMIT_TEXT, "b")];
        desk.scene.dispatch_input(letters, edits).unwrap();
        assert_eq!((&*desk.name.get(), &*desk.text.get()), ("ab", "text"));
        // An app that wants the focus behind the dialog gets a no.
        let id = desk.scene.id(FIELD).unwrap();
        assert!(desk.scene.focus(id).is_err());
        assert_eq!(desk.focused(), Some(NAME));
        // Its own elements work.
        let ok = click(at(&desk.scene, OK));
        desk.send(&ok, batch);
        assert_eq!(desk.log.take(), ["ok"])
    }
}
#[test]
fn the_focus_goes_into_a_dialog_and_back() {
    const W: u16 = 26;
    for batch in [false, true] {
        let mut desk = Desk::new();
        desk.focus(FIELD);
        for keys in [
            // One, then two that close one by one.
            (vec![ctrl(S)], Some(NAME)),
            (vec![ctrl(W)], Some(FIELD)),
            (vec![ctrl(S), key(TAB)], Some(OK)),
            (vec![ctrl(S)], Some(YES)),
            (vec![ctrl(W)], Some(OK)),
            (vec![ctrl(W)], Some(FIELD)),
            // All in one go.
            (
                vec![ctrl(S), key(TAB), ctrl(S), ctrl(W), ctrl(W)],
                Some(FIELD),
            ),
        ] {
            desk.send(&keys.0, batch);
            assert_eq!(desk.focused(), keys.1, "{batch}")
        }
        // Both close at once.
        desk.send(&[ctrl(S), key(TAB), ctrl(S)], batch);
        desk.depth.set(0);
        desk.show();
        assert_eq!(desk.focused(), Some(FIELD));
        // Another picture in between changes nothing.
        desk.send(&[ctrl(S)], batch);
        desk.name.set("other".into());
        desk.show();
        desk.send(&[key(TAB), ctrl(W)], batch);
        assert_eq!(desk.focused(), Some(FIELD));
        assert!(desk.scene.behind.is_empty())
    }
}
/// What `build` shows for each step, as an app that opens and closes its dialogs.
fn steps(build: impl Fn(u8) -> Vec<View> + 'static) -> (Scene, State<u8>) {
    let step = State::new(0);
    let now = step.clone();
    let scene = Scene::new(move |_| Column::new(build(now.get())));
    (scene, step)
}
fn go(scene: &mut Scene, step: &State<u8>, to: u8) -> Option<Id> {
    step.set(to);
    show(scene);
    scene.controls.views[&scene.focused()?].key
}
#[test]
fn a_dialog_can_replace_another_or_lose_what_had_the_focus() {
    let ask = |key, inside: &[Id]| {
        let buttons = inside.iter().map(|i| Button::new("Go", || {}).key(*i));
        Dialog::new(Vec::from_iter(buttons)).key(key)
    };
    let plain = |key| Button::new("Plain", || {}).key(key);
    let (mut scene, step) = steps(move |step| match step {
        0 => vec![plain(1), plain(2)],
        1 => vec![plain(1), plain(2), ask(20, &[21, 22])],
        // The next question of the same task.
        2 => vec![plain(1), plain(2), ask(30, &[31])],
        // Less than before in the same dialog.
        3 => vec![plain(1), plain(2), ask(30, &[32])],
        4 => vec![plain(1), ask(30, &[32])],
        5 => vec![plain(1), plain(3)],
        // One of the two that are open goes, and the other one was there first.
        6 => vec![ask(20, &[21]), plain(1), ask(30, &[31])],
        7 => vec![ask(20, &[21]), plain(1)],
        8 => vec![plain(1), ask(20, &[21, 22])],
        9 => vec![plain(1), ask(20, &[21, 22]), ask(30, &[31])],
        // Both stay, but the first one is the last now.
        _ => vec![plain(1), ask(30, &[31]), ask(20, &[21, 22])],
    });
    show(&mut scene);
    scene.focus(scene.id(2).unwrap()).unwrap();
    assert_eq!(go(&mut scene, &step, 1), Some(21));
    assert_eq!(go(&mut scene, &step, 2), Some(31));
    assert_eq!(go(&mut scene, &step, 0), Some(2));
    assert_eq!(go(&mut scene, &step, 2), Some(31));
    assert_eq!(go(&mut scene, &step, 3), Some(32));
    // What had the focus is not there any more.
    assert_eq!(go(&mut scene, &step, 4), Some(32));
    assert_eq!(go(&mut scene, &step, 5), None);
    scene.focus(scene.id(1).unwrap()).unwrap();
    assert_eq!(go(&mut scene, &step, 6), Some(31));
    assert_eq!(go(&mut scene, &step, 7), Some(21));
    assert_eq!(go(&mut scene, &step, 5), Some(1));
    assert!(scene.behind.is_empty());

    assert_eq!(go(&mut scene, &step, 8), Some(21));
    scene.focus(scene.id(22).unwrap()).unwrap();
    assert_eq!(go(&mut scene, &step, 9), Some(31));
    assert_eq!(go(&mut scene, &step, 10), Some(22));
    assert_eq!(go(&mut scene, &step, 5), Some(1))
}
#[test]
fn a_dialog_and_autofocus_agree() {
    let text = State::new(String::new());
    let (mut scene, step) = steps(move |step| {
        let field = |key, on| TextEditor::new(text.binding()).key(key).autofocus(on);
        let plain = |key| Button::new("Plain", || {}).key(key);
        // Behind the dialog it asks for the focus all the time, and from step 2 on another one does.
        let mut all = vec![field(1, true), field(2, step >= 2), plain(3)];
        match step {
            1 | 2 => all.push(Dialog::new((plain(21), field(22, true))).key(20)),
            // Nothing in it takes the focus.
            4 => all.push(Dialog::new(Text::new("Please wait")).key(30)),
            _ => {}
        }
        all
    });
    show(&mut scene);
    assert_eq!(go(&mut scene, &step, 0), Some(1));
    scene.focus(scene.id(3).unwrap()).unwrap();
    assert_eq!(go(&mut scene, &step, 1), Some(22));
    assert_eq!(go(&mut scene, &step, 2), Some(22));
    assert_eq!(go(&mut scene, &step, 3), Some(3));
    assert_eq!(go(&mut scene, &step, 4), None);
    // Then the keys are for nothing.
    for code in [TAB, RETURN, DOWN, 0x65, 0x4e] {
        receive(&mut scene, vec![key(code)]);
    }
    scene.commit_text("a");
    for of in [1, 3] {
        let all = click(at(&scene, of));
        receive(&mut scene, all.to_vec());
    }
    assert_eq!(scene.focused(), None);
    assert_eq!(go(&mut scene, &step, 3), Some(3));

    // A window can open with its dialog.
    let (mut scene, step) = steps(|step| {
        let mut all = vec![Drawing::new("Map", |_, _| {}).on_text(|_| {}).key(1)];
        if step == 0 {
            all.push(Dialog::new(Button::new("OK", || {}).key(21)))
        }
        all
    });
    assert_eq!(go(&mut scene, &step, 0), Some(21));
    assert_eq!(go(&mut scene, &step, 1), None);
}
/// A new window in between does not call off what a person is typing or holds in a dialog.
#[test]
fn a_new_window_leaves_the_dialog_as_it_is() {
    let (text, rows) = (State::new(String::new()), State::new(vec![]));
    let (value, picked) = (text.clone(), rows.clone());
    let mut scene = Scene::new(move |_| {
        let files = (1..=3).map(|i| (i, format!("File {i}"))).collect();
        let field = TextEditor::new(value.binding()).key(1);
        let list = FileTree::new(files, picked.binding()).key(2);
        Dialog::new((field, list))
    });
    let picture = |scene: &mut Scene| {
        scene.dirty.set(true);
        assert!(scene.update(300, 200, 1).unwrap());
        let mut pixels = vec![0; 300 * 200];
        let format = sumi_gfx::Format::Opaque;
        let mut canvas = Canvas::new(&mut pixels, 300, 200, 300, 1, format).unwrap();
        scene.paint(&mut canvas, true).unwrap();
        pixels
    };
    let empty = picture(&mut scene);
    let edits = vec![typed(0, PREEDIT, "n")];
    scene.dispatch_input(vec![key(4)], edits).unwrap();
    let typing = picture(&mut scene);
    assert!(empty != typing && typing == picture(&mut scene));
    let [press, release] = click(at(&scene, 2));
    receive(&mut scene, vec![press]);
    picture(&mut scene);
    receive(&mut scene, vec![release]);
    assert_eq!(rows.get(), [1])
}
/// A text that is dropped on the window is for the window, and that is behind.
#[test]
fn a_dropped_text_does_not_get_behind_a_dialog() {
    let (open, got) = (State::new(false), State::new(String::new()));
    let (now, text) = (open.clone(), got.clone());
    let mut scene = Scene::new(move |_| {
        let mut all = vec![Text::new(text.get())];
        if now.get() {
            all.push(Dialog::new(Button::new("OK", || {})))
        }
        let text = text.clone();
        Column::new(all).on_window_text_drop(move |s, _| {
            text.set(s.into());
            true
        })
    });
    show(&mut scene);
    let target = drag::Target::preview(&scene).unwrap();
    assert!(target.publish(&mut scene, "a", false));
    show(&mut scene);
    let target = drag::Target::preview(&scene).unwrap();
    open.set(true);
    show(&mut scene);
    assert!(!target.publish(&mut scene, "b", false));
    assert!(drag::Target::preview(&scene).is_none());
    open.set(false);
    show(&mut scene);
    assert!(drag::Target::preview(&scene).is_some());
    assert_eq!(got.get(), "a");
}
/// A reader sees which part is open, and that nothing else can be used.
#[test]
fn a_description_says_what_a_dialog_blocks() {
    let mut scene = Scene::new(|_| {
        let files = vec![(1, "One".into()), (2, "Two".into())];
        let list = FileTree::new(files, State::new(vec![2]).binding()).key(1);
        let keep = Button::new("Keep", || {});
        let ask = Dialog::new((Text::new("Delete Two?"), keep)).label("Delete");
        Column::new((Text::new("Files"), list, Button::command(Save), ask))
    });
    show(&mut scene);
    let window = semantics::Surface {
        session: 1,
        generation: 1,
        window: 1,
    };
    let said = scene.describe(window).unwrap();
    assert_eq!(
        semantics::text("Files", "Home", &said).contents,
        r#"contents:
  text "Files", disabled
  list, 2 rows, rows 1 to 2 shown, disabled
    item "One", 1 of 2, disabled
    item "Two", 2 of 2, selected, disabled
  button "Save", disabled
  dialog "Delete"
    text "Delete Two?"
    button "Keep", focused
"#
    );
    let dialog = said
        .nodes
        .iter()
        .find(|n| n.role == semantics::Role::Dialog);
    let dialog = dialog.map(|n| n.id);
    let can = said.nodes.iter().filter(|n| n.actions != 0);
    assert!(can.clone().count() == 1 && can.clone().all(|n| n.parent == dialog))
}
/// So does a command that only something behind the dialog takes.
#[test]
fn a_command_behind_a_dialog_is_described_as_not_possible() {
    let paid = Command::Custom("shop.paid".into());
    let method = Method {
        name: "paid".into(),
        arguments: vec![],
        result: Type::Unit,
        policy: Caller::Private,
    };
    let spec = Spec::new(paid.clone(), "Mark as paid", Schema::None).unwrap();
    let spec = spec.explain("Marks the order.", Effect::Changes, true);
    let asks = State::new(false);
    let open = asks.clone();
    let app = App::new("Shop").export(method, |_| None).unwrap();
    let app = app.window("Order", move |_| {
        let mut all = vec![Button::new("Print", || {}).key(1)];
        if open.get() {
            all.push(Dialog::new(Button::new("OK", || {})))
        }
        Column::new(all).on_command(paid.clone(), |_| true, |_| {})
    });
    let mut app = app
        .command(spec.unwrap().exported("paid").unwrap())
        .unwrap();
    let scene = app.scene().unwrap();
    for (open, possible) in [(false, true), (true, false), (false, true)] {
        asks.set(open);
        show(scene);
        let window = semantics::Surface {
            session: 1,
            generation: 1,
            window: 1,
        };
        let said = scene.describe(window).unwrap();
        assert_eq!(said.commands[0].enabled, possible)
    }
}
/// With a row selected in a list or a table behind it, which is the usual case for a question. What is described as
/// possible is what the command does then.
#[test]
fn what_a_dialog_takes_is_possible_whatever_is_selected_behind_it() {
    #[derive(Clone, Copy, Debug)]
    struct Case {
        /// Whether the list or the table and the dialog take the command, and whether they can do it now.
        behind: Option<bool>,
        dialog: Option<bool>,
        /// Whether it is possible without the dialog and with it.
        possible: [bool; 2],
    }
    let case = |behind, dialog, possible| Case {
        behind,
        dialog,
        possible,
    };
    let command = Command::Custom("shop.delete".into());
    for (table, case) in [false, true].into_iter().flat_map(|table| {
        [
            // What no view takes is the app's own, and that does not depend on the window.
            case(None, None, [true, true]),
            case(None, Some(true), [true, true]),
            case(None, Some(false), [true, false]),
            case(Some(true), None, [true, false]),
            case(Some(true), Some(true), [true, true]),
            case(Some(true), Some(false), [true, false]),
            case(Some(false), Some(true), [false, true]),
        ]
        .map(|case| (table, case))
    }) {
        let method = Method {
            name: "delete".into(),
            arguments: vec![],
            result: Type::Unit,
            policy: Caller::Private,
        };
        let spec = Spec::new(command.clone(), "Delete", Schema::None).unwrap();
        let spec = spec.explain("Deletes the order.", Effect::Deletes, true);
        let (asks, rows, log) = (State::new(false), State::new(vec![2]), Log::default());
        let (open, taken, output) = (asks.clone(), command.clone(), log.clone());
        let app = App::new("Shop").export(method, |_| None).unwrap();
        let app = app.window("Orders", move |_| {
            let take = |v: View, can: Option<bool>, what| match can {
                Some(can) => {
                    let act = say(&output, what);
                    v.on_command(taken.clone(), move |_| can, move |_| act())
                }
                None => v,
            };
            let part = if table {
                let columns = vec![TableColumn::new(1, "Name")];
                let picked = crate::table::Picked {
                    keys: rows.get().into_iter().collect(),
                    ..Default::default()
                };
                Table::new(
                    columns,
                    Rc::new(Numbers(vec![1, 2])),
                    State::new(picked).binding(),
                )
            } else {
                FileTree::new(vec![(1, "One".into()), (2, "Two".into())], rows.binding())
            };
            let mut all = vec![take(part.key(LIST), case.behind, "behind")];
            if open.get() {
                let ask = Dialog::new(Button::new("OK", || {}).key(OK));
                all.push(take(ask, case.dialog, "dialog"))
            }
            Column::new(all)
        });
        let mut app = app
            .command(spec.unwrap().exported("delete").unwrap())
            .unwrap();
        let scene = app.scene().unwrap();
        show(scene);
        scene.focus(scene.id(LIST).unwrap()).unwrap();
        for (open, possible) in [false, true].into_iter().zip(case.possible) {
            asks.set(open);
            show(scene);
            let what = format!("table {table}, {case:?}, dialog {open}");
            let window = semantics::Surface {
                session: 1,
                generation: 1,
                window: 1,
            };
            let said = scene.describe(window).unwrap();
            // The dialog has none of its own, so this is still the row behind it.
            assert!(
                matches!(&said.subject, semantics::Subject::Items { total: 1, .. }),
                "{what}"
            );
            assert_eq!(said.commands[0].enabled, possible, "{what}");
            // With a view that takes it this is what it does.
            let taker = if open { case.dialog } else { case.behind };
            let done = scene.invoke(command.clone());
            assert_eq!(done.is_ok(), taker == Some(true), "{what}");
            let ran = done.map(|()| if open { "dialog" } else { "behind" });
            assert_eq!(log.take(), Vec::from_iter(ran.ok()), "{what}")
        }
    }
}
/// The question of the dialog is about the document that is there.
#[test]
fn no_other_document_comes_while_a_dialog_is_open() {
    // A document can come before the first picture.
    let (mut scene, step) = steps(|step| {
        let mut all = vec![TextEditor::new(State::new("Order 1042".into()).binding()).key(1)];
        if step == 1 {
            all.push(Dialog::new(Text::new("Delete order 1042?")).key(20))
        }
        all
    });
    assert!(scene.takes_document());
    show(&mut scene);
    assert!(scene.takes_document());
    for shown in [false, true] {
        // The input before has opened it, and there is no picture of that yet.
        step.set(1);
        if shown {
            show(&mut scene)
        }
        assert!(!scene.takes_document());
        step.set(0);
        if shown {
            show(&mut scene)
        }
        assert!(scene.takes_document())
    }
}
/// A file from the desktop or the picker is not even read then. The run loop hands over every
/// file through this.
#[test]
fn a_file_is_not_read_while_a_dialog_is_open() {
    let (mut scene, step) = steps(|step| {
        let mut all = vec![Text::new("Order 1042")];
        if step == 1 {
            all.push(Dialog::new(Text::new("Delete order 1042?")).key(20))
        }
        all
    });
    show(&mut scene);
    step.set(1);
    assert!(!scene.hand_over(|| panic!("read behind a dialog")));
    step.set(0);
    let mut read = 0;
    assert!(scene.hand_over(|| {
        read += 1;
        Some(())
    }));
    assert_eq!(read, 1);
    // The app or the file can still refuse.
    assert!(!scene.hand_over(|| None));
}
/// The other keys of the desktop are for what has the focus, and that is in the dialog.
#[test]
fn the_clipboard_of_the_desktop_stays_in_the_dialog() {
    let (behind, name) = (
        State::new("behind".to_owned()),
        State::new("name".to_owned()),
    );
    let (a, b) = (behind.clone(), name.clone());
    let (mut scene, step) = steps(move |step| {
        let mut all = vec![TextEditor::new(a.binding()).key(1)];
        if step > 0 {
            let field = TextEditor::new(b.binding()).key(2);
            let inside = if step == 1 { field } else { Text::new("Wait") };
            all.push(Dialog::new(inside).key(20))
        }
        all
    });
    show(&mut scene);
    scene.focus(scene.id(1).unwrap()).unwrap();
    scene.edit(Edit::SelectAll).unwrap();
    show(&mut scene);
    // Asked before the dialog came, and answered after that.
    let asked = [(true, false), (false, true)].map(|(p, c)| Responder::new(&scene, p, c).unwrap());
    step.set(1);
    assert!(Responder::new(&scene, false, false).is_none());
    show(&mut scene);
    assert!(!asked[0].paste(&mut scene, "x"));
    asked[1].cut(&mut scene);
    let paste = Responder::new(&scene, true, false).unwrap();
    assert!(paste.paste(&mut scene, "!"));
    assert_eq!(
        (behind.get(), name.get()),
        ("behind".into(), "name!".into())
    );
    step.set(2);
    show(&mut scene);
    for (paste, cut) in [(false, false), (true, false), (false, true)] {
        assert!(Responder::new(&scene, paste, cut).is_none())
    }
}
/// As with a message that only a shortcut answers.
#[test]
fn a_dialog_without_the_focus_has_its_own_commands() {
    let log = Log::default();
    let output = log.clone();
    let (mut scene, step) = steps(move |step| {
        let mut all = vec![TextEditor::new(State::new(String::new()).binding()).key(1)];
        if step == 1 {
            let (save, close) = (say(&output, "dialog"), say(&output, "close"));
            let ask = Dialog::new(Text::new("Save?")).on_command(
                Command::Save,
                |_| true,
                move |_| save(),
            );
            // The other one is behind it.
            let field = all.remove(0);
            all.push(field.on_command(Command::Close, |_| true, move |_| close()));
            all.push(ask.key(20))
        }
        all
    });
    show(&mut scene);
    scene.focus(scene.id(1).unwrap()).unwrap();
    step.set(1);
    receive(&mut scene, vec![ctrl(S)]);
    show(&mut scene);
    assert_eq!((scene.focused(), log.take()), (None, vec!["dialog".into()]));
    receive(&mut scene, vec![ctrl(26)]);
    assert_eq!(log.take(), [""; 0])
}
/// What was seen is behind a dialog, or gone, when the button goes down, and there again when it goes
/// up. The press was for nothing, so the release is too.
#[test]
fn what_is_not_there_at_the_press_is_not_held() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Away {
        Behind,
        Gone,
        /// Only the row that was seen.
        Row,
    }
    let window = |away| {
        let (log, rows, share) = (Log::default(), State::new(vec![1]), State::new(500));
        let states = (log.clone(), rows.clone(), share.clone());
        let (text, step) = (State::new("text".to_owned()), State::new(false));
        let scene = Scene::new(move |_| {
            let (log, rows, share) = &states;
            let now = step.get().then_some(away);
            let changes = |v: View| {
                let (open, close) = (step.clone(), step.clone());
                v.on_command(Open, |_| true, move |_| open.set(true))
                    .on_command(Close, |_| true, move |_| close.set(false))
            };
            let menu = |v: View| v.context_menu(|m| m.command(Open));
            let files = (1..=5).filter(|i| now != Some(Away::Row) || *i != 3);
            let files = files.map(|i| (i, format!("File {i}"))).collect();
            let photo = Drawing::new("Photo", |_, _| {}).on_context_point({
                let point = say(log, "second");
                move |_, _| point()
            });
            let lines = (0..30).map(|i| Text::new(format!("Line {i}")));
            let mut all = vec![];
            if now != Some(Away::Gone) {
                all = vec![
                    MenuBar::new(MenuBar::item("File", |m| m.command(Open)).key(BAR)).grow(0),
                    Button::command(Save).key(TOOL),
                    menu(Button::new("Plain", say(log, "plain"))).key(PLAIN),
                    menu(TextEditor::new(text.binding())).key(FIELD),
                    menu(FileTree::new(files, rows.binding())).key(LIST),
                    Split::at((menu(photo).key(PHOTO), Text::new("b")), share.binding()).key(SPLIT),
                    Scroll::new(Vec::from_iter(lines)).key(AREA),
                ]
            }
            all.push(Button::new("Stay", || {}).key(OK).grow(0));
            if now == Some(Away::Behind) {
                all.push(changes(Dialog::new(Button::new("Yes", || {}))).key(DIALOG))
            }
            let save = say(log, "save");
            changes(Column::new(all)).on_command(Save, |_| true, move |_| save())
        });
        (scene, log, rows, share)
    };
    for away in [Away::Behind, Away::Gone, Away::Row] {
        for of in [FIELD, LIST, SPLIT, PHOTO, AREA, BAR, TOOL, PLAIN] {
            for (button, batch) in [(1, false), (1, true), (2, false), (2, true)] {
                if away == Away::Row && !(of == LIST && batch) {
                    continue;
                }
                let what = format!("{away:?}, {of}, button {button}, {batch}");
                let (mut scene, log, rows, share) = window(away);
                show_at(&mut scene, HIGH);
                scene.focus(scene.id(OK).unwrap()).unwrap();
                show_at(&mut scene, HIGH);
                let id = scene.id(of).unwrap();
                let r = scene.tree.bounds(id).unwrap();
                let from = match of {
                    SPLIT => (r.x + r.w as i32 / 2, r.y + 9),
                    AREA => (r.x + r.w as i32 - 4, r.y + 9),
                    LIST => {
                        let mut points = (r.y..r.y + r.h as i32).map(|y| (r.x + 8, y));
                        let on = |at: &(i32, i32)| scene.tree.row_at(id, at.0, at.1) == Some(3);
                        points.find(on).unwrap()
                    }
                    _ => at(&scene, of),
                };
                let before = scene.tree.drawn();
                let mut to = from;
                if of == SPLIT || of == AREA {
                    assert!(scene.tree.bar_at(from.0, from.1).is_some());
                    to = (from.0 - 30, from.1 + 30)
                }
                let events = [
                    ctrl(LETTER_O),
                    event(BUTTON, button, 1, from),
                    ctrl(26),
                    event(MOTION, 0, 0, to),
                    event(BUTTON, button, 0, to),
                ];
                for some in events.chunks(if batch { events.len() } else { 1 }) {
                    receive(&mut scene, some.to_vec());
                    show_at(&mut scene, HIGH)
                }
                assert!(scene.popup.is_none(), "{what}");
                assert_eq!(scene.tree.drawn(), before, "{what}");
                assert_eq!((rows.get(), share.get()), (vec![1], 500), "{what}");
                assert_eq!(log.take(), [""; 0], "{what}")
            }
        }
    }
}
