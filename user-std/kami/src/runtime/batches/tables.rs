//! Fast input in a table. Its rows and its columns can both have changed before a press comes.
use super::*;
use crate::table::{RowData, Version};
use sumi_proto::screen::mods::{CTRL, SHIFT};

const NAME: Id = 11;
const TOTAL: Id = 12;
const UP: u16 = 0x52;
const O: u16 = 18;
/// The key of the table.
const TABLE: Id = 1;

#[derive(Clone)]
struct Orders(Version, Vec<Id>);
impl Rows for Orders {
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
        let key = self.1[at];
        let row = RowData::default().cell(TOTAL, format!("{}", 100 - key));
        row.cell(NAME, format!("Order {key}"))
    }
}
impl Orders {
    fn sort(&mut self, by: Sort) {
        self.1.sort_by_key(|key| match by.column {
            NAME => *key,
            _ => 100 - key,
        });
        if by.down {
            self.1.reverse()
        }
    }
}
/// What Ctrl+S does to the window. With Ctrl+W all rows and columns are there again.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Change {
    Nothing,
    /// Rows 1 and 2 go.
    Remove,
    /// Two rows come, above the others.
    Insert,
    Turn,
    /// The columns change places.
    Swap,
    /// Only the column "Total" is left.
    Hide,
    /// Another table is there, which looks the same.
    Replace,
}
struct Desk {
    scene: Scene,
    orders: State<Rc<Orders>>,
    columns: State<Vec<Id>>,
    picked: Rc<RefCell<State<Picked>>>,
    by: State<Option<Sort>>,
    log: Log,
}
impl Desk {
    fn new(change: Change) -> Self {
        let orders = Orders(Version::new(), (1..=20).collect());
        let orders = State::new(Rc::new(orders));
        let (columns, by) = (State::new(vec![NAME, TOTAL]), State::new(None));
        let picked = Rc::new(RefCell::new(State::new(Picked::default())));
        let log = Log::default();
        let desk = (orders.clone(), columns.clone(), picked.clone(), by.clone());
        let output = log.clone();
        let mut scene = Scene::new(move |_| {
            let (orders, columns, picked, by) = desk.clone();
            let column = |key: Id| TableColumn {
                width: 100,
                grow: 0,
                sorts: true,
                ..TableColumn::new(key, if key == NAME { "Name" } else { "Total" })
            };
            let shown = columns.get().into_iter().map(column).collect();
            let (list, output) = (orders.clone(), output.clone());
            let again = (orders.clone(), columns.clone());
            let selection = picked.borrow().binding();
            Table::new(shown, orders.get(), selection)
                .key(TABLE)
                .sorted(by.binding())
                .on_sort(move |by| list.update(|all| Rc::make_mut(all).sort(by)))
                .context_menu(|m| m.command(Command::Open))
                .on_command(
                    Command::Open,
                    |_| true,
                    move |row| output.borrow_mut().push(format!("{row:?}")),
                )
                .on_command(
                    Command::Save,
                    |_| true,
                    move |_| {
                        let rows = |act: fn(&mut Orders)| {
                            orders.update(|all| {
                                let all = Rc::make_mut(all);
                                act(all);
                                all.0 = Version::new()
                            })
                        };
                        match change {
                            Change::Nothing => {}
                            Change::Remove => rows(|all| all.1.retain(|key| *key > 2)),
                            Change::Insert => rows(|all| drop(all.1.splice(..0, [40, 41]))),
                            Change::Turn => rows(|all| all.1.reverse()),
                            Change::Swap => columns.update(|all| all.reverse()),
                            Change::Hide => columns.set(vec![TOTAL]),
                            Change::Replace => {
                                picked.replace(State::new(Picked::default()));
                                orders.update(|_| {})
                            }
                        }
                    },
                )
                .on_command(
                    Command::Close,
                    |_| true,
                    move |_| {
                        let all = Rc::new(Orders(Version::new(), (1..=20).collect()));
                        again.0.update(|orders| *orders = all);
                        again.1.set(vec![NAME, TOTAL])
                    },
                )
        });
        show(&mut scene);
        scene.focus(scene.id(TABLE).unwrap()).unwrap();
        show(&mut scene);
        Self {
            scene,
            orders,
            columns,
            picked,
            by,
            log,
        }
    }
    fn at(&self, spot: seen::InTable) -> (i32, i32) {
        let (id, tree) = (self.scene.id(TABLE).unwrap(), &self.scene.tree);
        let mut points = (0..200).flat_map(|y| [(20, y), (120, y)]);
        let point = points.find(|(x, y)| tree.table_at(id, *x, *y) == Some(spot));
        point.map(|(x, y)| (x, y + 3)).unwrap()
    }
    fn send(&mut self, events: &[LocalInput], batch: bool) {
        if batch {
            receive(&mut self.scene, events.to_vec());
            return show(&mut self.scene);
        }
        for e in events {
            receive(&mut self.scene, vec![e.clone()]);
            show(&mut self.scene)
        }
    }
    fn picks(&self) -> Vec<Id> {
        self.picked.borrow().get().keys.into_iter().collect()
    }
    fn say(&self) -> String {
        let picked = self.picked.borrow().get();
        let window = (self.orders.get().1.clone(), self.columns.get());
        let focus = self.scene.tree.focused_column();
        let log = self.log.borrow();
        format!(
            "{picked:?} {window:?} {:?} {focus:?} {log:?}",
            self.by.get()
        )
    }
}
fn held(code: u16, mods: u16) -> LocalInput {
    LocalInput { mods, ..key(code) }
}
#[test]
fn fast_keys_in_a_table_do_the_same_as_slow_ones() {
    use Change::*;
    let keys = [
        held(DOWN, 0),
        held(DOWN, 0),
        held(DOWN, SHIFT),
        held(DOWN, SHIFT),
        held(DOWN, CTRL),
        held(UP, 0),
        held(UP, SHIFT),
        held(UP, CTRL),
        held(SPACE, CTRL),
        held(SPACE, CTRL),
        held(0x4e, 0),
        held(0x4b, SHIFT),
        held(0x4a, 0),
        held(0x4d, SHIFT),
        held(4, CTRL),
        held(TAB, 0),
        held(TAB, SHIFT),
        held(RETURN, 0),
        held(SPACE, 0),
        held(S, CTRL),
        held(O, CTRL),
        held(0x65, 0),
        held(0x29, 0),
    ];
    let mut selected = 0;
    for seed in 1..=400 {
        let mut dice = Dice(seed * 77);
        let change = dice.one(&[Nothing, Remove, Insert, Turn, Swap, Hide, Replace]);
        let events: Vec<_> = (0..4 + dice.below(9))
            .map(|_| keys[dice.below(keys.len())].clone())
            .collect();
        let [mut fast, mut slow] = [true, false].map(|batch| {
            let mut desk = Desk::new(change);
            desk.send(&events, batch);
            desk
        });
        let what = events.iter().map(|e| (e.code, e.mods));
        let what: Vec<_> = what.collect();
        assert_eq!(fast.say(), slow.say(), "{change:?} {what:?}");
        let pixels = |desk: &mut Desk| {
            let mut pixels = vec![0; 300 * 200];
            let format = sumi_gfx::Format::Opaque;
            let mut canvas = Canvas::new(&mut pixels, 300, 200, 300, 1, format).unwrap();
            desk.scene.paint(&mut canvas, true).unwrap();
            pixels
        };
        assert!(
            pixels(&mut fast) == pixels(&mut slow),
            "{change:?} {what:?}"
        );
        selected += usize::from(!fast.picks().is_empty())
    }
    assert!(selected > 200, "{selected}")
}
/// The change comes just before the press, or while the button is held.
#[test]
fn a_press_on_a_row_is_for_the_one_that_was_seen() {
    use Change::*;
    for change in [Nothing, Remove, Insert, Turn, Swap, Hide, Replace] {
        for (row, late) in [(1, false), (3, false), (1, true), (3, true)] {
            for second in [false, true] {
                let what = format!("{change:?}, row {row}, late {late}, second {second}");
                let mut desk = Desk::new(change);
                let from = desk.at(seen::InTable::Row(row));
                let button = 1 + u16::from(second);
                let press = event(BUTTON, button, 1, from);
                let mut events = vec![ctrl(S), press, event(BUTTON, button, 0, from)];
                events.swap(0, usize::from(late));
                desk.send(&events, true);
                let gone = change == Remove && row == 1 || change == Replace;
                // The first button counts at the press. But a row that goes after that is not
                // selected any more, and neither is one of the table before.
                let picks = if gone { vec![] } else { vec![row] };
                assert_eq!(desk.picks(), picks, "{what}");
                assert_eq!(desk.scene.popup.is_some(), second && !gone, "{what}");
                if second && !gone {
                    desk.send(&[key(RETURN)], true);
                    assert_eq!(*desk.log.borrow(), [format!("Some({row})")], "{what}")
                }
            }
        }
    }
}
#[test]
fn a_range_goes_to_the_row_that_was_seen() {
    for (mods, expected) in [
        (SHIFT, vec![3, 4, 5, 6]),
        (CTRL, vec![3, 6]),
        (CTRL | SHIFT, vec![3, 4, 5, 6]),
    ] {
        for change in [Change::Nothing, Change::Insert, Change::Turn] {
            let mut desk = Desk::new(change);
            let [first, last] = [3, 6].map(|row| desk.at(seen::InTable::Row(row)));
            let mut events = click(first).to_vec();
            events.push(ctrl(S));
            let press = event(BUTTON, 1, 1, last);
            events.push(LocalInput { mods, ..press });
            events.push(event(BUTTON, 1, 0, last));
            desk.send(&events, true);
            assert_eq!(desk.picks(), expected, "{change:?} {mods}")
        }
    }
}
#[test]
fn a_press_on_a_name_is_for_the_column_that_was_seen() {
    use Change::*;
    for change in [Nothing, Turn, Swap, Hide, Replace] {
        for late in [false, true] {
            for column in [NAME, TOTAL] {
                let what = format!("{change:?}, {column}, late {late}");
                let mut desk = Desk::new(change);
                let from = desk.at(seen::InTable::Column(column));
                let press = event(BUTTON, 1, 1, from);
                let mut events = vec![ctrl(S), press, event(BUTTON, 1, 0, from)];
                events.swap(0, usize::from(late));
                desk.send(&events, true);
                let gone = change == Hide && column == NAME || change == Replace;
                let by = desk.by.get().map(|by| by.column);
                assert_eq!(by, (!gone).then_some(column), "{what}");
                assert_eq!(desk.picks(), [], "{what}")
            }
        }
    }
    // With a picture before the release, the pointer is on another column by then.
    let mut desk = Desk::new(Swap);
    let from = desk.at(seen::InTable::Column(NAME));
    desk.send(&[event(BUTTON, 1, 1, from), ctrl(S)], true);
    desk.send(&[event(BUTTON, 1, 0, from)], true);
    assert_eq!(desk.by.get(), None);
    // Two clicks sort by it once and then the other way, however fast they are.
    for batch in [false, true] {
        let mut desk = Desk::new(Nothing);
        let name = click(desk.at(seen::InTable::Column(TOTAL)));
        desk.send(&[name.clone(), name].concat(), batch);
        let by = desk.by.get().unwrap();
        assert_eq!((by.column, by.down), (TOTAL, true));
        assert_eq!(desk.orders.get().1[0], 1)
    }
}
/// Another picture before the release changes nothing, as the row was taken at the press.
#[test]
fn a_picture_while_the_button_is_held_does_not_matter() {
    let mut desk = Desk::new(Change::Insert);
    let from = desk.at(seen::InTable::Row(3));
    let events = [
        event(BUTTON, 1, 1, from),
        ctrl(S),
        event(BUTTON, 1, 0, from),
    ];
    desk.send(&events, false);
    assert_eq!(desk.picks(), [3])
}
/// What was seen is not in the table when the button goes down, and there again when it goes up.
#[test]
fn a_row_or_a_name_that_is_not_there_at_the_press_is_not_held() {
    use Change::*;
    use seen::InTable::*;
    for (change, spot) in [(Remove, Row(1)), (Hide, Column(NAME))] {
        for button in [1, 2] {
            let mut desk = Desk::new(change);
            let from = desk.at(spot);
            let events = [
                ctrl(S),
                event(BUTTON, button, 1, from),
                ctrl(26),
                event(BUTTON, button, 0, from),
            ];
            desk.send(&events, true);
            assert_eq!(desk.at(spot), from);
            let what = format!("{change:?}, {spot:?}, button {button}");
            assert!(desk.scene.popup.is_none(), "{what}");
            assert_eq!((desk.picks(), desk.by.get()), (vec![], None), "{what}")
        }
    }
}
/// The release goes by the row that was pressed, wherever that is by then.
#[test]
fn a_release_leaves_only_the_row_that_was_seen() {
    use Change::*;
    for change in [Nothing, Remove, Insert, Turn, Swap, Hide, Replace] {
        for row in [2, 4] {
            for late in [false, true] {
                let mut desk = Desk::new(change);
                let first = click(desk.at(seen::InTable::Row(1)));
                let last = desk.at(seen::InTable::Row(5));
                let shift = |mut e: LocalInput| {
                    e.mods = SHIFT;
                    e
                };
                let range = click(last).map(shift);
                desk.send(&[first, range].concat(), true);
                assert_eq!(desk.picks(), [1, 2, 3, 4, 5]);
                let from = desk.at(seen::InTable::Row(row));
                let press = event(BUTTON, 1, 1, from);
                let mut events = vec![ctrl(S), press, event(BUTTON, 1, 0, from)];
                events.swap(0, usize::from(late));
                desk.send(&events, true);
                let picks = match change {
                    Replace => vec![],
                    Remove if row == 2 => vec![3, 4, 5],
                    _ => vec![row],
                };
                assert_eq!(desk.picks(), picks, "{change:?}, row {row}, late {late}")
            }
        }
    }
}
