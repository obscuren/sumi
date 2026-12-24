//! What the app does with a row can change which rows there are. After that no command, no menu, no
//! key and no `on_open` may get a row that is gone, in a table, in a list or among tabs.
use kami::{
    Effect, Schema, Spec,
    prelude::*,
    semantics::{Surface, text},
    table::*,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use sumi_proto::screen::mods::CTRL;

const RETURN: u16 = 0x28;
const DOWN: u16 = 0x51;
const SPACE: u16 = 0x2c;
/// The key of the table or list, and of a tab beside it.
const MAILS: u64 = 100;
const FROM: u64 = 1;

struct Mails(Version, Vec<u64>);
impl Rows for Mails {
    fn len(&self) -> usize {
        self.1.len()
    }
    fn version(&self) -> Version {
        self.0
    }
    fn key(&self, at: usize) -> u64 {
        self.1[at]
    }
    fn row(&self, at: usize) -> RowData {
        RowData::default().cell(FROM, format!("Mail {}", self.1[at]))
    }
}
/// Mails in a table or in a list. What is given to the app is in `given`.
#[derive(Clone)]
struct Mail {
    table: bool,
    mails: State<Vec<u64>>,
    picked: State<Picked>,
    selected: State<Vec<u64>>,
    given: Rc<RefCell<Vec<Option<u64>>>>,
}
impl Mail {
    fn new(table: bool) -> Self {
        Self {
            table,
            mails: State::new((1..=9).collect()),
            picked: State::new(Picked::default()),
            selected: State::new(vec![]),
            given: Rc::default(),
        }
    }
    fn keys(&self) -> Vec<u64> {
        if self.table {
            return self.picked.get().keys.into_iter().collect();
        }
        self.selected.get()
    }
    fn select(&self, key: u64) {
        self.picked.set(one(key));
        self.selected.set(vec![key])
    }
    fn remove(&self, key: u64) {
        self.mails.update(|all| all.retain(|mail| *mail != key))
    }
    fn take(&self) -> impl Fn(Option<u64>) + Clone + use<> {
        let given = self.given.clone();
        move |row| given.borrow_mut().push(row)
    }
    /// `shown` are the mails in the window, and `with` adds to the table or list.
    fn scene(
        &self,
        shown: impl Fn(&Self) -> Vec<u64> + 'static,
        with: impl Fn(&Self, View) -> View + 'static,
    ) -> Scene {
        let mail = self.clone();
        let mut scene = Scene::new(move |_| {
            let rows = shown(&mail);
            let view = if mail.table {
                let columns = vec![TableColumn::new(FROM, "From")];
                let open = mail.take();
                Table::new(
                    columns,
                    Rc::new(Mails(Version::new(), rows)),
                    mail.picked.binding(),
                )
                .on_open(move |row| open(Some(row)))
            } else {
                let rows = rows.into_iter().map(|key| (key, format!("Mail {key}")));
                FileTree::new(rows.collect(), mail.selected.binding())
            };
            let view = view
                .key(MAILS)
                .autofocus(true)
                .context_menu(|m| m.command(Command::Open).command(Command::Close))
                .on_command(Command::Close, |_| true, mail.take());
            with(&mail, view)
        });
        scene.update(300, 200, 1).unwrap();
        scene
    }
}
fn one(key: u64) -> Picked {
    Picked {
        keys: [key].into(),
        lead: Some(key),
        anchor: Some(key),
    }
}
fn all(mail: &Mail) -> Vec<u64> {
    mail.mails.get()
}
fn at(scene: &Scene, row: u64) -> Option<(i32, i32)> {
    let id = scene.id(MAILS).unwrap();
    let mut ys = 0..200;
    let y = ys.find(|y| scene.tree().row_at(id, 20, *y) == Some(row))?;
    Some((20, y + 2))
}
fn click(scene: &mut Scene, row: u64, second: bool) {
    let (x, y) = at(scene, row).unwrap();
    for down in [true, false] {
        scene.pointer(x, y, second, down).unwrap()
    }
}

/// As in "Unread", where a mail that is selected counts as read.
#[test]
fn a_menu_opens_only_for_a_row_that_is_still_there_and_selected() {
    for table in [false, true] {
        for comes_back in [false, true] {
            let read = RefCell::new(vec![]);
            let mail = Mail::new(table);
            let unread = move |mail: &Mail| {
                let mut read = read.borrow_mut();
                if comes_back {
                    read.clear()
                }
                read.extend(mail.keys());
                let mut rows = all(mail);
                rows.retain(|key| !read.contains(key));
                rows
            };
            let mut scene = mail.scene(unread, |_, view| view);
            click(&mut scene, 3, true);
            let what = format!("table {table}, comes back {comes_back}");
            // A table takes the row out of what is selected, and then the mail is unread again.
            assert_eq!(at(&scene, 3).is_some(), table && comes_back, "{what}");
            assert!(scene.menu_rows().is_empty(), "{what}");
            let _ = scene.menu_key(MenuKey::Enter);
            assert_eq!(mail.given.take(), [], "{what}");
        }
        // The app selects another one. A command for all that is selected would be for that.
        let mail = Mail::new(table);
        let other = |mail: &Mail| {
            if mail.keys() == [3] {
                mail.select(5)
            }
            all(mail)
        };
        let mut scene = mail.scene(other, |_, view| view);
        click(&mut scene, 3, true);
        assert!(scene.menu_rows().is_empty(), "{table}");
        assert_eq!(mail.keys(), [5], "{table}")
    }
    // The app does not let go of the row that it hides.
    let mail = Mail::new(true);
    let hidden = Cell::new(false);
    let insists = move |mail: &Mail| {
        if hidden.get() || mail.keys() == [3] {
            hidden.set(true);
            mail.select(3)
        }
        all(mail).split_off(if hidden.get() { 3 } else { 0 })
    };
    let mut scene = mail.scene(insists, |_, view| view);
    click(&mut scene, 3, true);
    assert_eq!(at(&scene, 3), None);
    assert!(scene.menu_rows().is_empty())
}
#[test]
fn what_the_app_does_at_a_right_click_can_take_the_row_away() {
    for table in [false, true] {
        type Act = fn(&Mail);
        let acts: [(&str, Act, bool); 3] = [
            ("its own row goes", |mail| mail.remove(3), false),
            ("another row goes", |mail| mail.remove(4), true),
            ("another row is selected", |mail| mail.select(5), false),
        ];
        for (what, act, opens) in acts {
            let mail = Mail::new(table);
            let mut scene = mail.scene(all, move |mail, view| {
                let mail = mail.clone();
                view.on_context_point(move |_, _| act(&mail))
            });
            click(&mut scene, 3, true);
            assert_eq!(!scene.menu_rows().is_empty(), opens, "{table} {what}");
            let _ = scene.menu_key(MenuKey::End);
            let _ = scene.menu_key(MenuKey::Enter);
            let expected = Vec::from_iter(opens.then_some(Some(3)));
            assert_eq!(mail.given.take(), expected, "{table} {what}")
        }
    }
}
/// Whether a command can do something is asked for each one in the menu.
#[test]
fn nobody_is_asked_about_a_row_that_is_gone() {
    for table in [false, true] {
        let mail = Mail::new(table);
        let mut scene = mail.scene(all, |mail, view| {
            let mail = mail.clone();
            let asked = mail.take();
            let ask = move |row| {
                asked(row);
                mail.remove(3);
                true
            };
            let second = ask.clone();
            view.context_menu(|m| m.command(Command::Open).command(Command::Save))
                .on_command(Command::Open, ask, |_| {})
                .on_command(Command::Save, second, |_| {})
        });
        click(&mut scene, 3, true);
        assert!(scene.menu_rows().is_empty(), "{table}");
        assert_eq!(mail.given.take(), [Some(3)], "{table}")
    }
}
/// A command that is for no row is possible or not, whatever the app changes when it is asked.
#[test]
fn a_command_without_a_row_is_asked_about_in_any_case() {
    use sumi::action::{Caller, Method, Type};
    let asked = State::new(0);
    let (count, log) = (asked.clone(), Rc::new(RefCell::new(vec![])));
    let given = log.clone();
    let names = ["check", "send"];
    let mut app = App::new("Mail");
    for name in names {
        let method = Method {
            name: name.into(),
            arguments: vec![],
            result: Type::Unit,
            policy: Caller::Private,
        };
        app = app.export(method, |_| None).unwrap()
    }
    app = app.window("Mail", move |_| {
        let mut view = Text::new(format!("Asked {} times", count.get()));
        for name in names {
            let (count, given) = (count.clone(), given.clone());
            let ask = move |row| {
                given.borrow_mut().push((name, row));
                count.update(|count| *count += 1);
                true
            };
            view = view.on_command(Command::Custom(format!("mail.{name}")), ask, |_| {})
        }
        view
    });
    for name in names {
        let spec = Spec::new(Command::Custom(format!("mail.{name}")), name, Schema::None).unwrap();
        let spec = spec.explain("Does it.", Effect::Changes, true).unwrap();
        app = app.command(spec.exported(name).unwrap()).unwrap()
    }
    let scene = app.scene().unwrap();
    scene.update(300, 200, 1).unwrap();
    let window = Surface {
        session: 1,
        generation: 1,
        window: 1,
    };
    let said = text("Mail", "Mail", &scene.describe(window).unwrap()).head;
    assert_eq!(log.take(), names.map(|name| (name, None)));
    assert!(names.iter().all(|name| said.contains(name)), "{said}");
    assert!(!said.contains("not possible now"), "{said}")
}
/// `on_key` can change the rows and still leave the key to Kami.
#[test]
fn a_key_is_for_the_rows_that_on_key_has_left() {
    for (table, code, mods, gone) in [
        (true, RETURN, 0, 3),
        (true, SPACE, CTRL, 3),
        (true, DOWN, 0, 4),
        (false, DOWN, 0, 4),
    ] {
        let mail = Mail::new(table);
        mail.select(3);
        let mut scene = mail.scene(all, move |mail, view| {
            let mail = mail.clone();
            view.on_key(move |_, _, _| {
                mail.remove(gone);
                false
            })
        });
        scene.key(code, mods, false);
        let what = format!("{table} {code}");
        assert_eq!(mail.given.take(), [], "{what}");
        let expected = if gone == 4 { vec![5] } else { vec![] };
        // At once, as the app can look at it before the next picture.
        assert_eq!(mail.keys(), expected, "{what}");
    }
    // Another name does not make it another table, also without a key.
    let (keys, picked) = (State::new(0), State::new(Picked::default()));
    let (count, selection) = (keys.clone(), picked.clone());
    let mut scene = Scene::new(move |_| {
        let count = count.clone();
        let rows = Rc::new(Mails(Version::new(), vec![1, 2]));
        Table::new(vec![], rows, selection.binding())
            .label(format!("Mails after {} keys", count.get()))
            .autofocus(true)
            .on_key(move |_, _, _| {
                count.update(|count| *count += 1);
                false
            })
    });
    scene.update(300, 200, 1).unwrap();
    scene.key(DOWN, 0, false);
    assert_eq!((keys.get(), picked.get()), (1, one(1)))
}
/// The key was for the element that had the focus, and not for the one that has it now.
#[test]
fn a_key_is_for_nothing_if_on_key_takes_the_element_away() {
    for closes in [false, true] {
        let (tabs, active, asks) = (
            State::new(vec![1, 2]),
            State::new(2),
            State::new(None::<bool>),
        );
        let (open, now, dialog) = (tabs.clone(), active.clone(), asks.clone());
        let mut scene = Scene::new(move |_| {
            let mut all: Vec<View> = vec![];
            for key in open.get() {
                let (tabs, asks) = (open.clone(), dialog.clone());
                let tab = Tab::new(key, format!("Tab {key}"), now.binding());
                all.push(tab.on_key(move |_, _, _| {
                    if closes {
                        tabs.update(|all| all.retain(|tab| *tab != key))
                    } else {
                        asks.set(Some(false))
                    }
                    false
                }))
            }
            if dialog.get().is_some() {
                let answer = dialog.clone();
                let delete = Button::new("Delete", move || answer.set(Some(true)));
                all.push(Dialog::new(delete))
            }
            Column::new(all)
        });
        scene.update(300, 200, 1).unwrap();
        scene.focus(scene.id(1).unwrap()).unwrap();
        scene.key(RETURN, 0, false);
        // No tab is active that is closed, and nobody has answered.
        assert_eq!(active.get(), 2, "{closes}");
        assert_eq!(asks.get(), (!closes).then_some(false))
    }
    // Without a key a button is known by its place and its name.
    let (names, log) = (State::new(vec!["A", "B"]), Rc::new(RefCell::new(vec![])));
    let (shown, pressed) = (names.clone(), log.clone());
    let mut scene = Scene::new(move |_| {
        let all = shown.get().into_iter().map(|name| {
            let (names, pressed) = (shown.clone(), pressed.clone());
            Button::new(name, move || pressed.borrow_mut().push(name)).on_key(move |code, _, _| {
                if code == RETURN {
                    names.update(|all| all.retain(|other| *other != name))
                }
                false
            })
        });
        Column::new(all.collect::<Vec<_>>())
    });
    scene.update(300, 200, 1).unwrap();
    scene.key(0x2b, 0, false);
    scene.key(RETURN, 0, false);
    assert_eq!((names.get(), log.take()), (vec!["B"], vec![]));
    scene.key(SPACE, 0, false);
    assert_eq!(log.take(), ["B"])
}
/// The table that has the focus after that gets no key for the one before. A shortcut is for what
/// has the focus, so it goes on there, with a row of that table.
#[test]
fn a_key_does_not_reach_the_next_table_but_a_shortcut_does() {
    const W: u16 = 26;
    for (code, mods, expected) in [
        (DOWN, 0, vec![]),
        (RETURN, 0, vec![]),
        (SPACE, CTRL, vec![]),
        (W, CTRL, vec![("close", Some(2))]),
    ] {
        let (first, picked) = (State::new(true), State::new(one(2)));
        let (shown, selection) = (first.clone(), picked.clone());
        let log = Rc::new(RefCell::new(vec![]));
        let given = log.clone();
        let mut scene = Scene::new(move |_| {
            let rows = Rc::new(Mails(Version::new(), (1..=9).collect()));
            if shown.get() {
                let shown = shown.clone();
                let own = State::new(Picked::default());
                return Table::new(vec![], rows, own.binding())
                    .key(1)
                    .autofocus(true)
                    .on_key(move |_, _, _| {
                        shown.set(false);
                        false
                    });
            }
            let (open, close) = (given.clone(), given.clone());
            Table::new(vec![], rows, selection.binding())
                .key(2)
                .autofocus(true)
                .on_open(move |row| open.borrow_mut().push(("open", Some(row))))
                .on_command(
                    Command::Close,
                    |_| true,
                    move |row| close.borrow_mut().push(("close", row)),
                )
        });
        scene.update(300, 200, 1).unwrap();
        scene.key(code, mods, false);
        assert_eq!(scene.focused(), scene.id(2), "{code}");
        assert_eq!((picked.get(), log.take()), (one(2), expected), "{code}")
    }
}
#[test]
fn a_press_is_for_the_rows_that_on_point_has_left() {
    for (gone, expected) in [(3, vec![]), (4, vec![3])] {
        let mail = Mail::new(true);
        let mut scene = mail.scene(all, move |mail, view| {
            let mail = mail.clone();
            view.on_point(move |_, _| mail.remove(gone))
        });
        let (x, y) = at(&scene, 3).unwrap();
        scene.pointer(x, y, false, true).unwrap();
        assert_eq!(mail.keys(), expected);
        scene.pointer(x, y, false, false).unwrap();
        assert_eq!(mail.keys(), expected)
    }
}
/// Without a key, what `on_point` does can give the table another name. It is still the same one.
#[test]
fn a_press_selects_a_row_of_a_table_that_gets_another_name() {
    let (clicks, picked) = (State::new(0), State::new(Picked::default()));
    let (count, selection) = (clicks.clone(), picked.clone());
    let mut scene = Scene::new(move |_| {
        let count = count.clone();
        let rows = Rc::new(Mails(Version::new(), (1..=9).collect()));
        Table::new(vec![], rows, selection.binding())
            .label(format!("Mails, {} clicks", count.get()))
            .autofocus(true)
            .on_point(move |_, _| count.update(|count| *count += 1))
    });
    scene.update(300, 200, 1).unwrap();
    let id = scene.focused().unwrap();
    for (n, row) in [(1, 3), (2, 5)] {
        let mut ys = 0..200;
        let y = ys.find(|y| scene.tree().row_at(id, 20, *y) == Some(row));
        for down in [true, false] {
            scene.pointer(20, y.unwrap() + 2, false, down).unwrap()
        }
        assert_eq!((clicks.get(), picked.get()), (n, one(row)))
    }
}
/// The row of the same number is another one then.
#[test]
fn a_press_is_for_nothing_if_on_point_takes_the_table_away() {
    for dialog in [false, true] {
        let (other, picks) = (
            State::new(false),
            [(); 2].map(|()| State::new(Picked::default())),
        );
        let (now, both) = (other.clone(), picks.clone());
        let mut scene = Scene::new(move |_| {
            let (open, change) = (now.get(), now.clone());
            let rows = Rc::new(Mails(Version::new(), (1..=9).collect()));
            let picked = &both[usize::from(open && !dialog)];
            let table = Table::new(vec![], rows, picked.binding())
                .key(MAILS)
                .on_point(move |_, _| change.set(true));
            let mut all = vec![table];
            if open && dialog {
                all.push(Dialog::new(Button::new("Keep", || {})))
            }
            Column::new(all)
        });
        scene.update(300, 200, 1).unwrap();
        let (x, y) = at(&scene, 3).unwrap();
        for down in [true, false] {
            scene.pointer(x, y, false, down).unwrap();
            let none = [(); 2].map(|()| Picked::default());
            assert_eq!(picks.each_ref().map(State::get), none, "{dialog}")
        }
        assert!(other.get())
    }
}
/// The app changes the rows after it has given them, so its window is due again at once.
#[test]
fn return_opens_no_row_that_the_window_is_about_to_lose() {
    let mail = Mail::new(true);
    mail.select(3);
    let late = |mail: &Mail| {
        let rows = all(mail);
        if !rows.contains(&4) && rows.contains(&3) {
            mail.remove(3)
        }
        rows
    };
    let mut scene = mail.scene(late, |_, view| view);
    mail.remove(4);
    scene.key(RETURN, 0, false);
    assert_eq!(mail.given.take(), []);
    // The next one is for the rows that are left.
    scene.key(DOWN, 0, false);
    scene.key(RETURN, 0, false);
    assert_eq!(mail.given.take(), [Some(5)])
}
/// The keys go on from the lead, and a range from the anchor. Neither has to be selected.
#[test]
fn a_lead_or_an_anchor_that_is_gone_is_taken_out_too() {
    let named = |lead, anchor| Picked {
        keys: [1].into(),
        lead,
        anchor,
    };
    for (before, after) in [
        (named(Some(3), Some(1)), named(None, Some(1))),
        (named(Some(1), Some(3)), named(Some(1), None)),
    ] {
        let mail = Mail::new(true);
        mail.picked.set(before.clone());
        let mut scene = mail.scene(all, |_, view| view);
        assert_eq!(mail.picked.get(), before);
        mail.remove(3);
        scene.update(300, 200, 1).unwrap();
        assert_eq!(mail.picked.get(), after)
    }
}
#[test]
fn an_app_with_its_own_select_all_says_when_it_can() {
    for (rows, can) in [(9, false), (0, true)] {
        let mail = Mail::new(true);
        mail.mails.set((1..=rows).collect());
        let mut scene = mail.scene(all, move |mail, view| {
            view.context_menu(|m| m.command(Command::SelectAll))
                .on_command(Command::SelectAll, move |_| can, mail.take())
        });
        assert!(scene.keyboard_menu());
        assert_eq!(scene.menu_rows()[0].enabled, can);
        scene.dismiss();
        assert_eq!(scene.invoke(Command::SelectAll).is_ok(), can);
        assert_eq!(mail.given.take().len(), usize::from(can));
        assert_eq!(mail.keys(), [])
    }
}
