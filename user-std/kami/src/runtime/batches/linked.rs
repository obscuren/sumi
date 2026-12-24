//! Tables whose rows depend on what is selected in another one, with random input. Whatever goes
//! with a row, the app gets no row that is gone, and fast input does the same as slow input.
use super::*;
use crate::table::{RowData, Version};
use sumi_proto::screen::mods::{CTRL, SHIFT};
use sumi_ui::table::Spot;

struct Numbers(Version, Vec<Id>);
impl Rows for Numbers {
    fn len(&self) -> usize {
        self.1.len()
    }
    fn version(&self) -> Version {
        self.0
    }
    fn key(&self, at: usize) -> Id {
        self.1[at]
    }
    fn row(&self, at: usize) -> RowData {
        RowData::default().cell(1, format!("{}", self.1[at]))
    }
}
/// Only these rows stay in this table.
type Change = (usize, Vec<Id>);
/// Which rows the first table has.
#[derive(Clone, Copy, Debug, PartialEq)]
enum First {
    All,
    /// Not those of which a row in the second table is selected. So a click there can take its own
    /// row away: the tables are a cycle.
    Unused,
}
#[derive(Clone)]
struct Linked {
    first: First,
    /// All rows of each table. Row 23 belongs to row 2 in the table before, and is only shown while
    /// that is selected.
    all: Vec<State<Vec<Id>>>,
    picked: Vec<State<Picked>>,
    /// What each "Save" does.
    changes: Rc<RefCell<Vec<Change>>>,
    log: Log,
    wrong: Log,
}
impl Linked {
    fn new(first: First, tables: usize) -> Self {
        let mut all = vec![Vec::from_iter(1..=5)];
        for i in 1..tables {
            let rows = all[i - 1].iter();
            all.push(
                rows.flat_map(|row| (1..=3).map(move |n| row * 10 + n))
                    .collect(),
            )
        }
        Self {
            first,
            all: all.into_iter().map(State::new).collect(),
            picked: Vec::from_iter((0..tables).map(|_| State::new(Picked::default()))),
            changes: Rc::default(),
            log: Rc::default(),
            wrong: Rc::default(),
        }
    }
    fn rows(&self, table: usize) -> Vec<Id> {
        let mut rows = self.all[table].get();
        if table > 0 {
            let above = self.picked[table - 1].get().keys;
            rows.retain(|row| above.contains(&(row / 10)))
        } else if self.first == First::Unused {
            let used = self.picked[1].get().keys;
            rows.retain(|row| !used.iter().any(|key| key / 10 == *row))
        }
        rows
    }
    fn picks(&self) -> Vec<Picked> {
        self.picked.iter().map(State::get).collect()
    }
    /// Whether a row is selected that is gone.
    fn any_gone(&self) -> bool {
        self.picks().iter().enumerate().any(|(i, picked)| {
            let rows = self.rows(i);
            let mut keys = picked.keys.iter().chain(&picked.lead).chain(&picked.anchor);
            keys.any(|key| !rows.contains(key))
        })
    }
    /// What the app is asked to do, and with which row.
    fn call(&self, what: &str, table: usize, row: Option<Id>) {
        let call = format!("{what} {table} {row:?} {:?}", self.picks());
        if self.any_gone() || row.is_some_and(|row| !self.rows(table).contains(&row)) {
            self.wrong.borrow_mut().push(call.clone())
        }
        self.log.borrow_mut().push(call)
    }
    fn scene(&self) -> Scene {
        let app = self.clone();
        let mut scene = Scene::new(move |_| {
            let table = |i: usize| {
                let say = |what: &'static str| {
                    let app = app.clone();
                    move |row| app.call(what, i, row)
                };
                let (open, key, save, app) = (say("open"), say("key"), say("save"), app.clone());
                let row = say("return");
                let rows = Rc::new(Numbers(Version::new(), app.rows(i)));
                let columns = vec![TableColumn::new(1, "Number")];
                Table::new(columns, rows, app.picked[i].binding())
                    .key(1 + i as Id)
                    .on_open(move |key| row(Some(key)))
                    .on_key(move |code, _, _| {
                        key(None);
                        code == SPACE
                    })
                    .context_menu(|m| m.command(Command::Open))
                    .on_command(Command::Open, |_| true, open)
                    .on_command(
                        Command::Save,
                        |_| true,
                        move |row| {
                            save(row);
                            let change = app.changes.borrow_mut().pop();
                            if let Some((table, rows)) = change {
                                app.all[table].set(rows)
                            }
                        },
                    )
            };
            Row::new(Vec::from_iter((0..app.all.len()).map(table)))
        });
        show(&mut scene);
        scene
    }
    fn say(&self) -> String {
        let rows = Vec::from_iter((0..self.all.len()).map(|i| self.rows(i)));
        format!("{rows:?} {:?} {:?}", self.picks(), self.log.borrow())
    }
}
/// The places where a row is on screen now.
fn places(scene: &Scene, tables: usize) -> Vec<(i32, i32)> {
    let mut all = vec![];
    for table in 1..=tables as Id {
        let id = scene.id(table).unwrap();
        let r = scene.tree.bounds(id).unwrap();
        let points = (r.y..r.y + r.h as i32).step_by(9).map(|y| (r.x + 5, y));
        let on_row = |(x, y): &_| matches!(scene.tree.table_at(id, *x, *y), Some(Spot::Row(_)));
        all.extend(points.filter(on_row))
    }
    all
}
#[test]
fn linked_tables_give_the_app_no_row_that_is_gone() {
    // Those that did not open, and those that did.
    let (mut menus, mut calls) = ([0; 2], 0);
    for seed in 1..=120u64 {
        let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let first = dice.one(&[First::All, First::Unused]);
        let tables = 2 + dice.below(2);
        let apps = [(); 2].map(|()| Linked::new(first, tables));
        let [mut fast, mut slow] = [0, 1].map(|i| apps[i].scene());
        for batch in 0..4 {
            let places = places(&slow, tables);
            let mut events = vec![];
            for _ in 0..1 + dice.below(5) {
                let held = dice.one(&[0, 0, CTRL, SHIFT]);
                let with = |e: LocalInput| LocalInput { mods: held, ..e };
                match dice.below(10) {
                    0 | 1 => events.push(with(key(dice.one(&[DOWN, DOWN, 0x52, 0x4d])))),
                    2 => events.push(key(dice.one(&[RETURN, SPACE, TAB]))),
                    3 => events.push(ctrl(dice.one(&[4, 18, SPACE]))),
                    4 | 5 => events.push(ctrl(S)),
                    _ if places.is_empty() => {}
                    button @ 6..=8 => {
                        let at = dice.one(&places);
                        let button = if button == 6 { 1 } else { 2 };
                        events.push(with(event(BUTTON, button, 1, at)));
                        if dice.below(4) == 0 {
                            events.push(ctrl(S))
                        }
                        events.push(with(event(BUTTON, button, 0, at)));
                        if button == 2 {
                            events.push(key(dice.one(&[RETURN, RETURN, 0x29])))
                        }
                    }
                    _ => events.extend(click(dice.one(&places))),
                }
            }
            for _ in &events {
                let table = dice.below(tables);
                let mut rows = Linked::new(first, tables).all[table].get();
                rows.retain(|_| dice.below(3) > 0);
                for app in &apps {
                    app.changes.borrow_mut().push((table, rows.clone()))
                }
            }
            let what = format!("seed {seed}, batch {batch}, {first:?}: {events:?}");
            // Slow input is for what was on screen before the batch too.
            let look = |e: &LocalInput| {
                let (x, y) = e.position?;
                Some(slow.look(x, y))
            };
            let seen: Vec<_> = events.iter().map(look).collect();
            for (e, seen) in events.iter().zip(&seen) {
                match seen {
                    Some(seen) => slow
                        .button(seen, e.code == 2, e.value != 0, e.mods)
                        .unwrap(),
                    None => slow.key(e.code, e.mods, false),
                }
                slow.renew().unwrap();
                assert!(!apps[1].any_gone(), "{what}\n{}", apps[1].say());
                if e.kind == BUTTON && e.code == 2 && e.value == 0 {
                    menus[usize::from(slow.popup.is_some())] += 1
                }
            }
            receive(&mut fast, events);
            for scene in [&mut fast, &mut slow] {
                show(scene)
            }
            for app in &apps {
                assert_eq!(*app.wrong.borrow(), [""; 0], "{what}\n{}", app.say());
                app.changes.borrow_mut().clear()
            }
            assert_eq!(apps[0].say(), apps[1].say(), "{what}");
            assert_eq!(fast.popup.is_some(), slow.popup.is_some(), "{what}")
        }
        calls += apps[0].log.borrow().len()
    }
    // It is worth nothing if the input does not get there.
    assert!(
        menus[0] > 20 && menus[1] > 100 && calls > 500,
        "{menus:?} {calls}"
    )
}
