//! A table and a status bar as a person uses them: keys, the mouse, and what is read of them.
use kami::{
    prelude::*,
    semantics::{Snapshot, Subject, Surface, text as printed},
    table::*,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use sumi_proto::screen::mods::{CTRL, SHIFT};
use sumi_ui::table::Spot;

const UP: u16 = 0x52;
const DOWN: u16 = 0x51;
const PAGE_UP: u16 = 0x4b;
const PAGE_DOWN: u16 = 0x4e;
const HOME: u16 = 0x4a;
const END: u16 = 0x4d;
const TAB: u16 = 0x2b;
const SPACE: u16 = 0x2c;
const RETURN: u16 = 0x28;
const A: u16 = 4;
/// The key of the table in its window.
const TABLE: u64 = 100;
const CUSTOMER: u64 = 1;
const TOTAL: u64 = 2;
const SIZE: (u32, u32) = (360, 240);

#[derive(Clone)]
struct Orders {
    version: Version,
    list: Vec<(u64, u32)>,
}
impl Rows for Orders {
    fn len(&self) -> usize {
        self.list.len()
    }
    fn version(&self) -> Version {
        self.version
    }
    fn key(&self, at: usize) -> u64 {
        self.list[at].0
    }
    fn row(&self, at: usize) -> RowData {
        let (key, total) = self.list[at];
        let row = RowData::default().cell(CUSTOMER, format!("Customer {key:04}"));
        row.cell(TOTAL, format!("{total}"))
    }
}
impl Orders {
    fn sort(&mut self, by: Sort) {
        match by.column {
            CUSTOMER => self.list.sort(),
            _ => self.list.sort_by_key(|order| order.1),
        }
        if by.down {
            self.list.reverse()
        }
    }
}
struct Shop {
    scene: Scene,
    orders: State<Rc<Orders>>,
    picked: State<Picked>,
    by: State<Option<Sort>>,
    /// How often the app had to sort.
    sorts: Rc<Cell<usize>>,
    /// The item of each "Open".
    opened: Rc<RefCell<Vec<Option<u64>>>>,
    size: (u32, u32),
}
impl Shop {
    /// Orders 1 to `rows`, of which the last cost least.
    fn new(rows: u64) -> Self {
        Self::with(rows, |table| {
            Column::new((table, StatusBar::new(Text::new("Ready"))))
        })
    }
    fn with(rows: u64, around: impl Fn(View) -> View + 'static) -> Self {
        let list = (1..=rows).map(|i| (i, 10 * (rows - i) as u32)).collect();
        let version = Version::new();
        let orders = State::new(Rc::new(Orders { version, list }));
        let (picked, by) = (State::new(Picked::default()), State::new(None));
        let (sorts, opened) = (Rc::new(Cell::new(0)), Rc::new(RefCell::new(vec![])));
        let (shown, selection, sorted) = (orders.clone(), picked.clone(), by.clone());
        let (count, log) = (sorts.clone(), opened.clone());
        let scene = Scene::new(move |_| {
            let column = |key, name, grow| TableColumn {
                width: 90,
                grow,
                sorts: true,
                ..TableColumn::new(key, name)
            };
            let (orders, count, log) = (shown.clone(), count.clone(), log.clone());
            let columns = vec![column(CUSTOMER, "Customer", 1), column(TOTAL, "Total", 0)];
            let table = Table::new(columns, shown.get(), selection.binding())
                .label("Orders")
                .key(TABLE)
                .sorted(sorted.binding())
                .on_sort(move |by| {
                    count.set(count.get() + 1);
                    orders.update(|orders| Rc::make_mut(orders).sort(by))
                })
                .context_menu(|m| m.command(Command::Open))
                .on_command(
                    Command::Open,
                    |_| true,
                    move |item| log.borrow_mut().push(item),
                );
            around(table)
        });
        let mut shop = Self {
            scene,
            orders,
            picked,
            by,
            sorts,
            opened,
            size: SIZE,
        };
        shop.show();
        shop
    }
    fn show(&mut self) {
        let (w, h) = self.size;
        self.scene.update(w, h, 1).unwrap();
        let mut pixels = vec![0; (w * h) as usize];
        let format = sumi_gfx::Format::Opaque;
        let mut c = kami::Canvas::new(&mut pixels, w, h, w as usize, 1, format).unwrap();
        self.scene.paint(&mut c, true).unwrap()
    }
    fn table(&self) -> u64 {
        self.scene.id(TABLE).unwrap()
    }
    fn focus(&mut self) {
        let id = self.table();
        self.scene.focus(id).unwrap();
        self.show()
    }
    fn key(&mut self, code: u16, mods: u16) {
        self.scene.key(code, mods, false);
        self.show()
    }
    fn picks(&self) -> Vec<u64> {
        self.picked.get().keys.into_iter().collect()
    }
    fn lead(&self) -> Option<u64> {
        self.picked.get().lead
    }
    fn sort(&self) -> Option<(u64, bool)> {
        self.by.get().map(|by| (by.column, by.down))
    }
    /// The first point where this is, if it is on screen.
    fn find(&self, spot: Spot) -> Option<(i32, i32)> {
        let (id, tree) = (self.table(), self.scene.tree());
        let r = tree.bounds(id)?;
        let points =
            (r.y..r.y + r.h as i32).flat_map(|y| [(r.x + 20, y), (r.x + r.w as i32 - 20, y)]);
        let mut points = points.filter(|(x, y)| tree.table_at(id, *x, *y) == Some(spot));
        points.next().map(|(x, y)| (x, y + 1))
    }
    fn at(&self, spot: Spot) -> (i32, i32) {
        self.find(spot).unwrap()
    }
    fn on_screen(&self, row: u64) -> bool {
        self.find(Spot::Row(row)).is_some()
    }
    fn press(&mut self, (x, y): (i32, i32), second: bool, mods: u16) {
        for down in [true, false] {
            let done = self.scene.pointer_with(x, y, second, down, mods);
            done.unwrap();
            self.show()
        }
    }
    fn click(&mut self, spot: Spot, mods: u16) {
        self.press(self.at(spot), false, mods)
    }
    fn describe(&mut self) -> Snapshot {
        describe(&mut self.scene)
    }
}
fn describe(scene: &mut Scene) -> Snapshot {
    let window = Surface {
        session: 1,
        generation: 1,
        window: 1,
    };
    let s = scene.describe(window).unwrap();
    assert_eq!(s.check(), Ok(()));
    s
}

#[test]
fn a_table_works_by_keys_alone() {
    let mut shop = Shop::new(5_000);
    // The two names, and then the rows.
    shop.key(TAB, 0);
    assert_eq!(shop.scene.tree().focused_column(), Some(CUSTOMER));
    shop.key(RETURN, 0);
    assert_eq!(
        (shop.sort(), shop.sorts.get()),
        (Some((CUSTOMER, false)), 1)
    );
    shop.key(SPACE, 0);
    assert_eq!((shop.sort(), shop.sorts.get()), (Some((CUSTOMER, true)), 2));
    assert!(shop.on_screen(5_000));
    shop.key(TAB, 0);
    // Another column starts with the smallest again.
    shop.key(SPACE, 0);
    assert_eq!((shop.sort(), shop.sorts.get()), (Some((TOTAL, false)), 3));
    shop.key(SPACE, 0);
    assert_eq!(shop.sort(), Some((TOTAL, true)));
    // A key that is held does not turn it over and over.
    shop.scene.key(SPACE, 0, true);
    assert_eq!(shop.sorts.get(), 4);
    shop.key(TAB, 0);
    assert_eq!(shop.scene.tree().focused_column(), None);
    assert_eq!(shop.scene.focused(), Some(shop.table()));
    // The most expensive one is the first.
    assert_eq!(shop.picks(), []);
    shop.key(DOWN, 0);
    shop.key(DOWN, 0);
    assert_eq!((shop.picks(), shop.lead()), (vec![2], Some(2)));
    shop.key(DOWN, SHIFT);
    shop.key(DOWN, SHIFT);
    assert_eq!(shop.picks(), [2, 3, 4]);
    shop.key(UP, SHIFT);
    assert_eq!(shop.picks(), [2, 3]);
    // With Ctrl nothing is selected on the way.
    for _ in 0..3 {
        shop.key(DOWN, CTRL);
    }
    assert_eq!((shop.picks(), shop.lead()), (vec![2, 3], Some(6)));
    shop.key(SPACE, CTRL);
    assert_eq!(shop.picks(), [2, 3, 6]);
    shop.key(SPACE, CTRL);
    assert_eq!((shop.picks(), shop.lead()), (vec![2, 3], Some(6)));
    // A key that is held does not take it in and out.
    shop.scene.key(SPACE, CTRL, true);
    assert_eq!(shop.picks(), [2, 3]);
    // Shift counts for more than Ctrl, and starts where the last row was added or taken out.
    shop.key(DOWN, SHIFT | CTRL);
    assert_eq!(shop.picks(), [6, 7]);

    let page = shop.scene.tree().rows_in_view(shop.table()).unwrap() as u64 - 1;
    assert!(page > 3, "{page}");
    shop.key(PAGE_DOWN, 0);
    assert_eq!(shop.picks(), [7 + page]);
    assert!(shop.on_screen(7 + page));
    shop.key(PAGE_UP, 0);
    assert_eq!(shop.picks(), [7]);
    shop.key(PAGE_DOWN, SHIFT);
    assert_eq!(shop.picks(), Vec::from_iter(7..=7 + page));
    shop.key(PAGE_DOWN, CTRL);
    assert_eq!(shop.picks(), Vec::from_iter(7..=7 + page));
    assert_eq!(shop.lead(), Some(7 + 2 * page));
    shop.key(END, 0);
    assert_eq!(shop.picks(), [5_000]);
    assert!(shop.on_screen(5_000));
    shop.key(HOME, CTRL);
    assert_eq!((shop.picks(), shop.lead()), (vec![5_000], Some(1)));
    assert!(shop.on_screen(1));
    shop.key(END, SHIFT);
    assert_eq!(shop.picks().len(), 1);
    shop.key(A, CTRL);
    assert_eq!(shop.picks().len(), 5_000);
    // Back to the names, and from there an arrow goes to the rows.
    shop.key(TAB, SHIFT);
    assert_eq!(shop.scene.tree().focused_column(), Some(TOTAL));
    shop.key(HOME, 0);
    assert_eq!(shop.scene.tree().focused_column(), None);
    assert_eq!(shop.picks(), [1]);
    assert_eq!(shop.sorts.get(), 4);
}
#[test]
fn a_table_works_by_mouse_alone() {
    let mut shop = Shop::new(5_000);
    shop.click(Spot::Row(3), 0);
    assert_eq!((shop.picks(), shop.lead()), (vec![3], Some(3)));
    assert_eq!(shop.scene.focused(), Some(shop.table()));
    shop.click(Spot::Row(5), CTRL);
    shop.click(Spot::Row(1), CTRL);
    assert_eq!(shop.picks(), [1, 3, 5]);
    shop.click(Spot::Row(3), CTRL);
    assert_eq!(shop.picks(), [1, 5]);
    shop.click(Spot::Row(6), SHIFT);
    assert_eq!(shop.picks(), [3, 4, 5, 6]);
    shop.click(Spot::Row(2), SHIFT);
    assert_eq!(shop.picks(), [2, 3]);
    // The keys go on from there.
    shop.key(DOWN, 0);
    assert_eq!(shop.picks(), [3]);

    shop.click(Spot::Column(TOTAL), 0);
    assert_eq!((shop.sort(), shop.sorts.get()), (Some((TOTAL, false)), 1));
    shop.click(Spot::Column(TOTAL), 0);
    assert_eq!((shop.sort(), shop.sorts.get()), (Some((TOTAL, true)), 2));
    shop.click(Spot::Column(CUSTOMER), 0);
    assert_eq!(
        (shop.sort(), shop.sorts.get()),
        (Some((CUSTOMER, false)), 3)
    );
    // Pressed on one name and released on another or on a row, it is for neither.
    let (from, other) = (
        shop.at(Spot::Column(CUSTOMER)),
        shop.at(Spot::Column(TOTAL)),
    );
    for to in [other, shop.at(Spot::Row(3))] {
        shop.scene.pointer(from.0, from.1, false, true).unwrap();
        shop.scene.pointer(to.0, to.1, false, false).unwrap();
        shop.show();
    }
    assert_eq!((shop.sorts.get(), shop.picks()), (3, vec![3]));

    let (x, y) = shop.at(Spot::Row(3));
    // It is the second one on screen, as sorting brought it into view.
    shop.scene.wheel(x, y, 3).unwrap();
    shop.show();
    assert!(!shop.on_screen(4) && shop.on_screen(5));
    let r = shop.scene.tree().bounds(shop.table()).unwrap();
    // The bar is at the right, and it is dragged to the end.
    let (x, y) = (r.x + r.w as i32 - 4, shop.at(Spot::Column(CUSTOMER)).1);
    let line = shop.at(Spot::Row(7)).1 - shop.at(Spot::Row(6)).1;
    let bar = (y - 1..y + 2 * line).step_by(2);
    for y in bar {
        shop.scene.pointer(x, y, false, true).unwrap();
        shop.scene.motion(x, 239);
        shop.scene.pointer(x, 239, false, false).unwrap();
        shop.show();
        if shop.on_screen(5_000) {
            break;
        }
    }
    assert!(shop.on_screen(5_000));
    assert_eq!(shop.picks(), [3]);
    // Below the last row there is nothing to click.
    let mut few = Shop::new(2);
    let (x, y) = few.at(Spot::Row(2));
    few.click(Spot::Row(2), 0);
    few.press((x, y + 3 * line), false, 0);
    assert_eq!(few.picks(), [2]);
}
/// The app hears of the selection and builds the window again, which does not move the rows either.
#[test]
fn a_second_click_at_the_edge_is_for_the_same_row() {
    let mut shop = Shop::new(5_000);
    let (x, y) = shop.at(Spot::Row(1));
    shop.scene.wheel(x, y, 9).unwrap();
    shop.show();
    let last = (10..40).rev().find(|row| shop.on_screen(*row)).unwrap();
    for row in [10, last] {
        // The last one can be cut off, and comes into view whole.
        shop.click(Spot::Row(row), 0);
        let at = shop.at(Spot::Row(row));
        shop.press(at, false, 0);
        assert_eq!((shop.picks(), shop.at(Spot::Row(row))), (vec![row], at));
    }
}
#[test]
fn sorting_is_the_apps_and_keeps_the_lead_in_view() {
    let mut shop = Shop::new(5_000);
    shop.click(Spot::Row(4), 0);
    shop.click(Spot::Column(TOTAL), 0);
    // It is the last but three now.
    let at = shop.orders.get().list.iter().position(|order| order.0 == 4);
    assert_eq!(at, Some(4_996));
    assert!(shop.on_screen(4));
    shop.key(UP, 0);
    assert_eq!(shop.picks(), [5]);

    // An app that does not sort only gets the mark, and its rows stay.
    let by = State::new(None);
    let (sorted, orders) = (by.clone(), shop.orders.get());
    let mut scene = Scene::new(move |_| {
        let name = TableColumn {
            width: 90,
            sorts: true,
            ..TableColumn::new(CUSTOMER, "Customer")
        };
        let picked = State::new(Picked::default()).binding();
        Table::new(vec![name], orders.clone(), picked)
            .sorted(sorted.binding())
            .autofocus(true)
    });
    scene.update(300, 200, 1).unwrap();
    scene.key(TAB, SHIFT, false);
    scene.key(RETURN, 0, false);
    let expected = Sort {
        column: CUSTOMER,
        down: false,
    };
    assert_eq!(by.get(), Some(expected));
}
/// The app can sort by itself, change what is selected, or open with something selected.
#[test]
fn what_the_app_selects_is_shown_and_keys_go_on_from_it() {
    let mut shop = Shop::new(5_000);
    let picked = |keys: &[u64], lead| Picked {
        keys: keys.iter().copied().collect(),
        lead,
        anchor: None,
    };
    shop.focus();
    shop.picked.set(picked(&[2_000, 3_000], None));
    shop.show();
    assert!(shop.on_screen(2_000));
    shop.key(DOWN, 0);
    assert_eq!(shop.picks(), [2_001]);
    // A range starts at the same row as the keys.
    shop.picked.set(picked(&[5], None));
    shop.show();
    shop.key(DOWN, SHIFT);
    assert_eq!(shop.picks(), [5, 6]);
    shop.picked.set(picked(&[7, 9], Some(9)));
    shop.show();
    assert!(shop.on_screen(9));
    shop.key(UP, 0);
    assert_eq!(shop.picks(), [8]);
    // Who scrolled away stays there when something else changes.
    let (x, y) = shop.at(Spot::Row(8));
    shop.scene.wheel(x, y, 100).unwrap();
    shop.show();
    assert!(!shop.on_screen(8));
    shop.orders.update(|orders| {
        let orders = Rc::make_mut(orders);
        orders.list[4_000].1 = 1;
        orders.version = Version::new()
    });
    shop.show();
    assert!(!shop.on_screen(8));
    // A window that opens with a row selected shows it.
    let orders = shop.orders.get();
    let selection = State::new(picked(&[4_000], Some(4_000)));
    let mut scene = Scene::new(move |_| {
        let name = TableColumn {
            width: 90,
            ..TableColumn::new(CUSTOMER, "")
        };
        Table::new(vec![name], orders.clone(), selection.binding()).key(TABLE)
    });
    scene.update(300, 200, 1).unwrap();
    let id = scene.id(TABLE).unwrap();
    let mut spots = (0..200).filter_map(|y| scene.tree().table_at(id, 5, y));
    assert!(spots.any(|spot| spot == Spot::Row(4_000)));
}
#[test]
fn a_command_gets_the_row_that_it_is_for() {
    let mut shop = Shop::new(50);
    let open = |shop: &mut Shop| {
        let _ = shop.scene.invoke(Command::Open);
        shop.show();
        shop.opened.take()
    };
    shop.focus();
    assert_eq!(open(&mut shop), [None]);
    shop.click(Spot::Row(2), 0);
    shop.click(Spot::Row(5), SHIFT);
    assert_eq!(open(&mut shop), [Some(5)]);
    // The row that the keys go on from is not selected, so it is the first one that is.
    shop.key(DOWN, CTRL);
    assert_eq!(open(&mut shop), [Some(2)]);
    // The menu on a selected row leaves the others alone, and on another row selects that.
    for (row, picks) in [(4, vec![2, 3, 4, 5]), (7, vec![7])] {
        shop.press(shop.at(Spot::Row(row)), true, 0);
        assert_eq!(shop.picks(), picks);
        assert_eq!(shop.scene.menu_rows().len(), 1);
        shop.key(RETURN, 0);
        assert_eq!(shop.opened.take(), [Some(row)]);
    }
    shop.key(0x65, 0);
    shop.key(RETURN, 0);
    assert_eq!(shop.opened.take(), [Some(7)]);
    // There is none on a name, and none below the last row.
    shop.press(shop.at(Spot::Column(CUSTOMER)), true, 0);
    assert!(shop.scene.menu_rows().is_empty());
    let mut few = Shop::new(1);
    let (x, y) = few.at(Spot::Row(1));
    few.press((x, y + 60), true, 0);
    assert!(few.scene.menu_rows().is_empty());
    assert_eq!(few.picks(), []);
}
#[test]
fn select_all_can_be_the_apps() {
    let shop = Shop::new(3);
    let taken = Rc::new(Cell::new(0));
    let (orders, picked, count) = (shop.orders.get(), shop.picked.clone(), taken.clone());
    let mut scene = Scene::new(move |_| {
        let count = count.clone();
        Table::new(vec![], orders.clone(), picked.binding())
            .autofocus(true)
            .on_command(
                Command::SelectAll,
                |_| true,
                move |_| count.set(count.get() + 1),
            )
    });
    scene.update(300, 200, 1).unwrap();
    scene.key(A, CTRL, false);
    assert_eq!((taken.get(), shop.picks()), (1, vec![]));
    // Without a row there is nothing to select.
    let mut none = Shop::new(0);
    none.focus();
    assert!(none.scene.invoke(Command::SelectAll).is_err());
    none.key(DOWN, 0);
    none.key(SPACE, CTRL);
    assert_eq!(none.picked.get(), Picked::default());
}
#[test]
fn select_all_gives_the_total_and_the_first_rows() {
    let mut shop = Shop::new(5_000);
    shop.focus();
    shop.key(END, 0);
    shop.key(A, CTRL);
    assert!(shop.on_screen(5_000));
    let s = shop.describe();
    let Subject::Items { total, items, .. } = &s.subject else {
        panic!("{:?}", s.subject)
    };
    assert_eq!((*total, items.len()), (5_000, 64));
    assert_eq!(items[0].key, 1);
    let cell = ("Customer".to_owned(), "Customer 0001".to_owned());
    assert_eq!(items[0].cells[0], cell);
    assert_eq!(items[63].key, 64);
    let table = s.nodes.iter().find(|n| n.label == "Orders").unwrap();
    assert_eq!(table.rows, Some(5_000));
    let text = printed("Shop", "Orders", &s);
    let all = format!("{}{}", text.head, text.contents);
    assert!(all.contains("selected: 5000"), "{all}");
    assert!(all.contains("(4936 more not given)"), "{all}");
}
#[test]
fn a_selected_row_out_of_sight_keeps_its_cells() {
    let mut shop = Shop::new(5_000);
    shop.click(Spot::Row(2), 0);
    let (x, y) = shop.at(Spot::Row(2));
    shop.scene.wheel(x, y, 1_000).unwrap();
    shop.show();
    assert!(!shop.on_screen(2));
    let s = shop.describe();
    let Subject::Items {
        total: 1, items, ..
    } = &s.subject
    else {
        panic!("{:?}", s.subject)
    };
    let expected = [("Customer", "Customer 0002"), ("Total", "49980")];
    let expected = expected.map(|(a, b)| (a.to_owned(), b.to_owned()));
    assert_eq!(items[0].cells, expected);
}
#[test]
fn only_other_rows_raise_the_revision() {
    let mut shop = Shop::new(50);
    let first = shop.describe().revision;
    // The same content in a new `Rc`, and in another order.
    shop.orders
        .update(|orders| *orders = Rc::new((**orders).clone()));
    shop.show();
    assert_eq!(shop.describe().revision, first);
    let same = shop.by.get();
    shop.orders.update(|orders| {
        let orders = Rc::make_mut(orders);
        orders.list[40].1 = 7;
        orders.version = Version::new()
    });
    shop.show();
    assert_eq!(shop.by.get(), same);
    assert!(shop.describe().revision > first);
}
#[test]
fn a_status_bar_is_described() {
    let count = State::new("3 of 50 selected".to_owned());
    let text = count.clone();
    let mut scene = Scene::new(move |_| {
        let notes = TextEditor::new(State::new("x".to_owned()).binding()).label("Notes");
        let bar = StatusBar::new((Text::new(text.get()).grow(1), Text::new("Saved")));
        Column::new((notes.grow(1), bar.key(1)))
    });
    scene.update(300, 200, 1).unwrap();
    let bar = scene.tree().bounds(scene.id(1).unwrap()).unwrap();
    assert_eq!((bar.w, bar.y + bar.h as i32), (300, 200));
    assert!(bar.h < 40, "{bar:?}");
    let first = describe(&mut scene);
    let contents = printed("Shop", "Notes", &first).contents;
    assert!(contents.contains("status line"), "{contents}");
    assert!(contents.contains("3 of 50 selected") && contents.contains("Saved"));
    count.set("4 of 50 selected".into());
    assert!(describe(&mut scene).revision > first.revision);
    // Tab does not stop there.
    scene.key(TAB, 0, false);
    let field = scene.focused();
    scene.key(TAB, 0, false);
    assert_eq!(scene.focused(), field);
}
#[test]
fn too_many_columns_are_an_error() {
    for (columns, fits) in [(16, true), (17, false)] {
        let orders = Shop::new(1).orders.get();
        let mut scene = Scene::new(move |_| {
            let picked = State::new(Picked::default()).binding();
            Table::new(
                (1..=columns).map(|key| TableColumn::new(key, "")).collect(),
                orders.clone(),
                picked,
            )
        });
        assert_eq!(scene.update(300, 200, 1).is_ok(), fits);
    }
}
/// A choice, a scroll area, a splitter and a table with its status bar, first only by keys and then
/// only by the mouse.
#[test]
fn every_element_works_by_keys_and_by_mouse() {
    for mouse in [false, true] {
        let (paid, pay, share) = (State::new(false), State::new(1), State::new(500));
        let (a, b, c) = (paid.clone(), pay.clone(), share.clone());
        let mut shop = Shop::with(500, move |table| {
            let lines = (0..40)
                .map(|i| Text::new(format!("Note {i}")))
                .collect::<Vec<_>>();
            let left = Column::new((
                Checkbox::new("Paid", a.binding()).key(1),
                Radio::new("Cash", 1, b.binding()).key(2),
                Radio::new("Card", 2, b.binding()).key(3),
                Scroll::new(lines).key(4),
            ));
            let right = Column::new((table, StatusBar::new(Text::new("Ready"))));
            Split::at((left, right), c.binding()).key(5)
        });
        shop.size = (700, 300);
        shop.show();
        let center = |shop: &Shop, key| {
            let r = shop.scene.tree().bounds(shop.scene.id(key).unwrap());
            let r = r.unwrap();
            (r.x + r.w as i32 / 2, r.y + r.h as i32 / 2)
        };
        let notes = shop.scene.id(4).unwrap();
        // How far it is scrolled, by the texts that are there.
        let drawn = |shop: &Shop| shop.scene.tree().drawn();
        if mouse {
            for key in [1, 3] {
                shop.press(center(&shop, key), false, 0)
            }
            let (x, y) = center(&shop, 4);
            shop.scene.wheel(x, y, 2).unwrap();
            shop.show();
            let r = shop.scene.tree().bounds(shop.table()).unwrap();
            // The divider is just left of the table.
            let mut found = false;
            for x in (r.x - 12..r.x).rev() {
                shop.scene.pointer(x, 100, false, true).unwrap();
                shop.scene.motion(x + 70, 100);
                shop.scene.pointer(x + 70, 100, false, false).unwrap();
                shop.show();
                found = share.get() != 500;
                if found {
                    break;
                }
            }
            assert!(found);
            shop.click(Spot::Column(TOTAL), 0);
            shop.click(Spot::Row(499), 0)
        } else {
            let mut reached = vec![];
            // Every stop, in the order on screen.
            for _ in 0..12 {
                shop.key(TAB, 0);
                let id = shop.scene.focused().unwrap();
                let keys = [1, 2, 3, 4, 5, TABLE];
                let key = keys.into_iter().find(|key| shop.scene.id(*key) == Some(id));
                let stop = (key.unwrap(), shop.scene.tree().focused_column());
                if reached.contains(&stop) {
                    break;
                }
                reached.push(stop);
                match stop {
                    (1 | 3, _) => shop.key(SPACE, 0),
                    (4, _) => {
                        shop.key(DOWN, 0);
                        shop.key(DOWN, 0)
                    }
                    (5, _) => shop.key(0x4f, 0),
                    (TABLE, Some(TOTAL)) => shop.key(SPACE, 0),
                    (TABLE, None) => {
                        shop.key(DOWN, 0);
                        shop.key(DOWN, 0)
                    }
                    _ => {}
                }
            }
            assert_eq!(reached.len(), 8, "{reached:?}");
        }
        assert!(paid.get(), "{mouse}");
        assert_eq!(pay.get(), 2, "{mouse}");
        assert!(!drawn(&shop).contains(&"Note 0".to_owned()), "{mouse}");
        assert!(shop.scene.tree().bounds(notes).is_some());
        assert!(share.get() > 500, "{mouse}: {}", share.get());
        assert_eq!(shop.sort(), Some((TOTAL, false)), "{mouse}");
        assert_eq!(shop.picks(), [499], "{mouse}");
    }
}
fn one(key: u64) -> Picked {
    Picked {
        keys: [key].into(),
        lead: Some(key),
        anchor: Some(key),
    }
}
/// A list that can be filtered, with everything that reads what is selected in it.
struct Desk {
    scene: Scene,
    rows: State<Rc<Orders>>,
    picked: State<Picked>,
    folders: State<Rc<Orders>>,
    folder: State<Picked>,
    log: Rc<RefCell<Vec<String>>>,
}
const DELETE: u64 = 2;
const OPEN: u64 = 3;
const MENU: u64 = 4;
const FOLDERS: u64 = 5;
const D: u16 = 7;
const S: u16 = 22;
impl Desk {
    fn new() -> Self {
        Self::with(false)
    }
    /// With `folders` there is another table above, and the rows are the files of folder 1. They
    /// are only there while that one is selected.
    fn with(folders: bool) -> Self {
        let rows = State::new(Self::rows(1..=9));
        let (picked, log) = (State::new(Picked::default()), Rc::default());
        let states = (rows.clone(), picked.clone(), Rc::clone(&log));
        let above = (State::new(Self::rows(1..=2)), State::new(one(1)));
        let (all, folder) = above.clone();
        let none = Self::rows([]);
        let mut scene = Scene::new(move |_| {
            let (rows, picked, log) = &states;
            let mut shown = rows.get();
            let mut upper = Column::new(vec![]);
            if folders {
                let column = TableColumn::new(CUSTOMER, "Folder");
                upper = Table::new(vec![column], all.get(), folder.binding()).key(FOLDERS);
                if !folder.get().keys.contains(&1) {
                    shown = none.clone()
                }
            }
            // What the app has selected, for whom it asks.
            let say = |what: &'static str| {
                let (picked, log): (_, Rc<RefCell<Vec<_>>>) = (picked.clone(), Rc::clone(log));
                move |item: Option<u64>| {
                    let keys: Vec<_> = picked.get().keys.into_iter().collect();
                    log.borrow_mut().push(format!("{what} {item:?} {keys:?}"))
                }
            };
            let (key, delete, open, row) = (say("key"), say("delete"), say("open"), say("row"));
            let column = TableColumn::new(CUSTOMER, "Customer");
            let column = TableColumn {
                sorts: true,
                ..column
            };
            let count = picked.get().keys.len();
            let table = Table::new(vec![column], shown, picked.binding())
                .key(TABLE)
                .on_sort(|_| {})
                .context_menu(|m| m.command(Command::Open))
                .on_command(Command::Open, |_| true, open)
                .on_open(move |item| row(Some(item)))
                .on_key(move |code, _, _| {
                    if code == D {
                        key(None)
                    }
                    code == D
                });
            Column::new((
                MenuBar::new(MenuBar::item("File", |m| m.command(Command::Open)).key(MENU)).grow(0),
                Button::command(Command::Open).key(OPEN).grow(0),
                Button::new("Delete", move || delete(None))
                    .key(DELETE)
                    .grow(0),
                upper.grow(folders.into()),
                table,
                StatusBar::new(Text::new(format!("{count} selected"))),
            ))
        });
        scene.update(300, 400, 1).unwrap();
        scene.focus(scene.id(TABLE).unwrap()).unwrap();
        scene.update(300, 400, 1).unwrap();
        Self {
            scene,
            rows,
            picked,
            folders: above.0,
            folder: above.1,
            log,
        }
    }
    fn give(&self, keys: impl IntoIterator<Item = u64>) {
        self.rows.update(|now| *now = Self::rows(keys))
    }
    fn rows(keys: impl IntoIterator<Item = u64>) -> Rc<Orders> {
        Rc::new(Orders {
            version: Version::new(),
            list: keys.into_iter().map(|key| (key, 1)).collect(),
        })
    }
    fn show(&mut self) {
        self.scene.update(300, 400, 1).unwrap();
    }
    fn select(&mut self, keys: impl IntoIterator<Item = u64>, lead: Option<u64>) {
        self.picked.set(Picked {
            keys: keys.into_iter().collect(),
            lead,
            anchor: lead,
        });
        self.show()
    }
    fn picks(&self) -> Vec<u64> {
        self.picked.get().keys.into_iter().collect()
    }
    fn click(&mut self, key: u64, second: bool) {
        let r = self.scene.tree().bounds(self.scene.id(key).unwrap());
        let r = r.unwrap();
        let y = if key == TABLE { r.y + 30 } else { r.y + 5 };
        for down in [true, false] {
            self.scene.pointer(r.x + 5, y, second, down).unwrap()
        }
    }
}
type Way = (&'static str, fn(&mut Desk));
/// All that asks the app for something while its table has the focus.
const WAYS: [Way; 7] = [
    ("open", |d| d.scene.invoke(Command::Open).unwrap()),
    ("open", |d| {
        d.scene.key(0x65, 0, false);
        d.scene.key(RETURN, 0, false)
    }),
    ("open", |d| d.click(OPEN, false)),
    ("open", |d| {
        d.click(MENU, false);
        d.scene.key(RETURN, 0, false)
    }),
    ("key", |d| d.scene.key(D, 0, false)),
    ("delete", |d| d.click(DELETE, false)),
    // The first row on screen, which is selected if it was before.
    ("menu", |d| {
        d.click(TABLE, true);
        d.scene.key(RETURN, 0, false)
    }),
];
/// Nobody sees rows that a filter hides, so nothing may be done with them.
#[test]
fn rows_that_go_are_not_selected_any_more() {
    for (what, act) in WAYS {
        for (left, picks) in [(4..=7, vec![4, 5]), (6..=9, vec![])] {
            for shown in [false, true] {
                if what == "menu" && !shown {
                    // The person still sees row 1 there, which is gone.
                    continue;
                }
                let mut desk = Desk::new();
                desk.select(1..=5, Some(5));
                desk.give(left.clone());
                if shown {
                    desk.show();
                    assert_eq!(desk.picks(), picks)
                }
                act(&mut desk);
                let expected = match (what, picks.first()) {
                    ("key" | "delete", _) => format!("{what} None {picks:?}"),
                    ("menu", Some(4)) => "open Some(4) [4, 5]".into(),
                    ("menu", _) => "open Some(6) [6]".into(),
                    (_, first) => format!("open {:?} {picks:?}", first.map(|_| 5)),
                };
                assert_eq!(desk.log.take(), [expected], "{what} {left:?} {shown}")
            }
        }
    }
    // The text of the app is right at once, and what a filter hid does not come back selected.
    let mut desk = Desk::new();
    desk.select(1..=5, Some(2));
    let says = |desk: &mut Desk, text: &str| {
        desk.show();
        let said = printed("Shop", "Orders", &describe(&mut desk.scene)).contents;
        assert!(said.contains(text), "{said}")
    };
    says(&mut desk, "5 selected");
    desk.give(4..=7);
    says(&mut desk, "2 selected");
    desk.give(1..=9);
    says(&mut desk, "2 selected");
    assert_eq!(desk.picks(), [4, 5]);
    // A new row can be selected with the change that brings it.
    desk.give(1..=10);
    desk.select([10], Some(10));
    assert_eq!(desk.picks(), [10])
}
/// The files go only with the window after the one that takes the folder out of the selection.
#[test]
fn rows_that_go_with_a_selected_one_are_not_selected_any_more() {
    for (what, act) in WAYS {
        for shown in 0..3 {
            let mut desk = Desk::with(true);
            desk.select([1, 2], Some(2));
            desk.folders.update(|all| *all = Desk::rows([2]));
            for _ in 0..shown {
                desk.show()
            }
            act(&mut desk);
            // There is no row for the menu.
            let expected = (what != "menu").then(|| format!("{what} None []"));
            let log = desk.log.take();
            assert_eq!(log, Vec::from_iter(expected), "{what} {shown}");
            assert_eq!(desk.folder.get(), Picked::default());
            assert_eq!(desk.picked.get(), Picked::default())
        }
    }
    // One update is enough, and nothing is due after it.
    let mut desk = Desk::with(true);
    desk.select([1, 2], Some(2));
    desk.folders.update(|all| *all = Desk::rows([2]));
    assert!(desk.scene.update(300, 400, 1).unwrap());
    assert_eq!(desk.picks(), []);
    assert!(!desk.scene.update(300, 400, 1).unwrap())
}
/// The last build that there may be is the one that takes the last row away, and it changes
/// something else too.
#[test]
fn what_the_last_build_changes_is_shown() {
    let first = State::new(Desk::rows([1, 2]));
    let picked: Vec<_> = (0..8).map(|_| State::new(one(1))).collect();
    let note = State::new("some".to_owned());
    let (rows, all, says) = (first.clone(), picked.clone(), note.clone());
    let (some, none) = (Desk::rows([1]), Desk::rows([]));
    let mut scene = Scene::new(move |_| {
        let mut views = vec![Text::new(says.get())];
        let mut shown = rows.get();
        // Each table has rows only while row 1 of the one above is selected.
        for picked in &all {
            let column = TableColumn::new(CUSTOMER, "Customer");
            views.push(Table::new(vec![column], shown, picked.binding()));
            let there = picked.get().keys.contains(&1);
            shown = if there { &some } else { &none }.clone();
        }
        if shown.list.is_empty() {
            says.set("none".into())
        }
        Column::new(views)
    });
    scene.update(300, 900, 1).unwrap();
    first.update(|all| *all = Desk::rows([2]));
    scene.update(300, 900, 1).unwrap();
    assert!(picked.iter().all(|p| p.get() == Picked::default()));
    assert_eq!(note.get(), "none");
    // The text was read before it changed, so it needs one more.
    scene.update(300, 900, 1).unwrap();
    let said = printed("Shop", "Orders", &describe(&mut scene)).contents;
    assert!(said.contains("text \"none\""), "{said}")
}
/// This is a mistake of the app, but its window still works.
#[test]
fn an_app_that_selects_a_row_that_is_gone_again_and_again_does_not_hang() {
    // Whether it looks at what is selected first. Then its window is due after each build.
    for looks in [false, true] {
        let (picked, builds) = (State::new(Picked::default()), Rc::new(Cell::new(0)));
        let (other, log) = (State::new(0), Rc::new(RefCell::new(vec![])));
        let (selection, count) = (picked.clone(), builds.clone());
        let (seen, turn) = (log.clone(), other.clone());
        let mut scene = Scene::new(move |_| {
            count.set(count.get() + 1);
            turn.get();
            if !looks || selection.get() != one(9) {
                selection.set(one(9))
            }
            let say = |what: &'static str| {
                let (now, seen) = (selection.clone(), seen.clone());
                move || seen.borrow_mut().push((what, now.get()))
            };
            let (key, save) = (say("key"), say("save"));
            let column = TableColumn::new(CUSTOMER, "Customer");
            Table::new(vec![column], Desk::rows(1..=3), selection.binding())
                .key(TABLE)
                .autofocus(true)
                .context_menu(|m| m.command(Command::Save))
                .on_command(Command::Save, |_| true, move |_| save())
                .on_key(move |code, _, _| {
                    if code == D {
                        key()
                    }
                    code == D
                })
        });
        for i in 1..=3 {
            other.set(i);
            builds.set(0);
            assert!(scene.update(300, 200, 1).unwrap());
            assert_eq!(builds.take(), 9, "{looks}");
            assert_eq!(picked.get(), Picked::default());
            // There is nothing to build or to paint until something else changes.
            assert!(!scene.update(300, 200, 1).unwrap(), "{looks}");
            scene.key(D, 0, false);
            scene.key(S, CTRL, false);
            scene.invoke(Command::Save).unwrap();
            assert!(scene.keyboard_menu());
            scene.key(RETURN, 0, false);
            let expected = ["key", "save", "save", "save"].map(|what| (what, Picked::default()));
            assert_eq!(log.take(), expected, "{looks}");
            assert_eq!(builds.get(), 0, "{looks}")
        }
    }
}
/// The rows that are still selected are elsewhere, and the person looks at others.
#[test]
fn the_view_stays_when_the_row_of_the_lead_goes() {
    let mut shop = Shop::new(5_000);
    let picked = Picked {
        keys: [7, 8, 9].into(),
        lead: Some(9),
        anchor: Some(7),
    };
    shop.picked.set(picked);
    shop.show();
    let (x, y) = shop.at(Spot::Row(9));
    shop.scene.wheel(x, y, 100).unwrap();
    shop.show();
    let seen = shop.scene.tree().table_at(shop.table(), x, y);
    assert!(!shop.on_screen(7) && !shop.on_screen(8));
    shop.orders.update(|orders| {
        let orders = Rc::make_mut(orders);
        orders.list.retain(|order| order.0 != 9);
        orders.version = Version::new()
    });
    shop.show();
    assert_eq!((shop.picks(), shop.lead()), (vec![7, 8], None));
    assert_eq!(shop.scene.tree().table_at(shop.table(), x, y), seen)
}
/// A file that was deleted leaves its place, and the keys go on from there.
#[test]
fn the_keys_go_on_where_the_last_row_was() {
    for (lead, gone, down, up) in [
        (5, vec![5], 6, 4),
        (5, vec![4, 5, 6], 7, 3),
        (1, vec![1], 2, 2),
        (9, vec![9], 8, 8),
        (9, vec![8, 9], 7, 7),
        // Others above it are gone too.
        (5, vec![1, 2, 5], 6, 4),
        // Another folder starts at its first or its last row.
        (5, (1..=9).collect(), 21, 29),
    ] {
        for by_app in [false, true] {
            for (code, expected) in [(DOWN, down), (UP, up)] {
                let mut desk = Desk::new();
                desk.select([lead], Some(lead));
                let left = (1..=9).chain(21..=29);
                let folder = gone.len() == 9;
                let left = left.filter(|key| !gone.contains(key) && (*key < 10 || folder));
                desk.give(left);
                if by_app {
                    desk.picked.set(Picked::default())
                }
                desk.show();
                assert_eq!(desk.picks(), []);
                // A change somewhere else does not matter.
                desk.rows.update(|_| {});
                desk.show();
                desk.scene.key(code, 0, false);
                let what = format!("{lead}, {gone:?}, by the app {by_app}");
                assert_eq!(desk.picks(), [expected], "{what}")
            }
        }
    }
    // The next one goes too, before a key.
    let mut desk = Desk::new();
    desk.select([5], Some(5));
    for left in [vec![1, 2, 3, 4, 6, 7, 8], vec![1, 2, 3, 4, 7, 8]] {
        desk.give(left);
        desk.show()
    }
    desk.scene.key(DOWN, 0, false);
    assert_eq!(desk.picks(), [7]);
    // Who takes the selection away with all rows still there starts at the top.
    desk.select([], None);
    desk.scene.key(DOWN, 0, false);
    assert_eq!(desk.picks(), [1])
}
#[test]
fn return_opens_a_row_or_sorts_by_a_name() {
    let (opened, sorted, keys) = (
        Rc::new(Cell::new(0)),
        State::new(None),
        Rc::new(Cell::new(0)),
    );
    let (log, by, count) = (opened.clone(), sorted.clone(), keys.clone());
    let (rows, picked) = (Desk::rows(1..=9), State::new(Picked::default()));
    let mut scene = Scene::new(move |_| {
        let (log, count) = (log.clone(), count.clone());
        let column = TableColumn {
            sorts: true,
            ..TableColumn::new(CUSTOMER, "Customer")
        };
        Table::new(vec![column], rows.clone(), picked.binding())
            .sorted(by.binding())
            .on_open(move |row| log.set(row))
            .on_key(move |_, _, _| {
                count.set(count.get() + 1);
                false
            })
            .key(TABLE)
    });
    scene.update(300, 200, 1).unwrap();
    // No row is there to go on from.
    scene.focus(scene.id(TABLE).unwrap()).unwrap();
    scene.key(RETURN, 0, false);
    assert_eq!((opened.get(), sorted.get()), (0, None));
    scene.key(DOWN, 0, false);
    scene.key(DOWN, 0, false);
    for (code, mods, repeat, expected) in [
        (RETURN, 0, true, 0),
        (RETURN, CTRL, false, 0),
        (SPACE, 0, false, 0),
        (RETURN, 0, false, 2),
    ] {
        scene.key(code, mods, repeat);
        assert_eq!(opened.take(), expected, "{code} {mods} {repeat}")
    }
    // The row that the keys go on from, and not the selected one.
    scene.key(DOWN, CTRL, false);
    scene.key(RETURN, 0, false);
    assert_eq!(opened.take(), 3);
    assert_eq!(sorted.get(), None);
    // On a name these two keys are for the table, whatever the app does with them on a row.
    scene.key(TAB, SHIFT, false);
    assert_eq!(scene.tree().focused_column(), Some(CUSTOMER));
    keys.set(0);
    scene.key(RETURN, 0, false);
    scene.key(SPACE, 0, false);
    assert_eq!((opened.get(), keys.get()), (0, 0));
    assert_eq!(sorted.get().map(|by| by.down), Some(true))
}
/// A key for the names comes before a key of the app that uses it up.
#[test]
fn the_apps_own_return_does_not_take_that_of_a_name() {
    let sorted = State::new(None);
    let (by, rows) = (sorted.clone(), Desk::rows(1..=9));
    let mut scene = Scene::new(move |_| {
        let column = TableColumn {
            sorts: true,
            ..TableColumn::new(CUSTOMER, "Customer")
        };
        let picked = State::new(Picked::default());
        Table::new(vec![column], rows.clone(), picked.binding())
            .sorted(by.binding())
            .on_key(|_, _, _| true)
    });
    scene.update(300, 200, 1).unwrap();
    scene.key(TAB, 0, false);
    for down in [false, true] {
        scene.key(if down { SPACE } else { RETURN }, 0, false);
        assert_eq!(sorted.get().map(|by| by.down), Some(down))
    }
}
/// One press on a row that is selected with others leaves them, so that all of them can be dragged.
/// The release makes it the only one.
#[test]
fn a_press_on_one_of_the_selected_rows_leaves_the_others() {
    let mut shop = Shop::new(50);
    let select = |shop: &mut Shop| {
        shop.click(Spot::Row(2), 0);
        shop.click(Spot::Row(4), SHIFT);
        assert_eq!(shop.picks(), [2, 3, 4])
    };
    let button = |shop: &mut Shop, (x, y): (i32, i32), down, mods| {
        let done = shop.scene.pointer_with(x, y, false, down, mods);
        done.unwrap();
        shop.show()
    };
    for (by, expected) in [(0, vec![3]), (4, vec![3]), (5, vec![2, 3, 4])] {
        for back in [false, true] {
            select(&mut shop);
            let (x, y) = shop.at(Spot::Row(3));
            button(&mut shop, (x, y), true, 0);
            assert_eq!((shop.picks(), shop.lead()), (vec![2, 3, 4], Some(4)));
            shop.scene.motion(x + by, y);
            // Who drags them a little and brings them back has not clicked.
            let end = if back { x } else { x + by };
            shop.scene.motion(end, y);
            button(&mut shop, (end, y), false, 0);
            assert_eq!(shop.picks(), expected, "{by} {back}");
        }
    }
    // Released over something else, or with the row gone, nothing changes.
    select(&mut shop);
    let (from, name) = (shop.at(Spot::Row(3)), shop.at(Spot::Column(TOTAL)));
    button(&mut shop, from, true, 0);
    button(&mut shop, name, false, 0);
    assert_eq!((shop.picks(), shop.sorts.get()), (vec![2, 3, 4], 0));
    // The modifier keys count at the press, as before.
    button(&mut shop, from, true, CTRL);
    assert_eq!(shop.picks(), [2, 4]);
    button(&mut shop, from, false, 0);
    assert_eq!(shop.picks(), [2, 4]);
    // The only one that is selected is so already.
    shop.click(Spot::Row(5), 0);
    shop.key(DOWN, CTRL);
    let fifth = shop.at(Spot::Row(5));
    button(&mut shop, fifth, true, 0);
    assert_eq!((shop.picks(), shop.lead()), (vec![5], Some(5)))
}
#[test]
fn a_column_is_there_without_a_width_and_sorts_only_for_someone() {
    let rows = Desk::rows(1..=9);
    let mut scene = Scene::new(move |_| {
        let column = TableColumn {
            sorts: true,
            ..TableColumn::new(CUSTOMER, "Customer")
        };
        let picked = State::new(Picked::default());
        Table::new(vec![column], rows.clone(), picked.binding()).key(TABLE)
    });
    scene.update(300, 200, 1).unwrap();
    let said = describe(&mut scene);
    let header = said.nodes.iter().find(|n| n.label == "Customer").unwrap();
    let id = scene.id(TABLE).unwrap();
    let column = Some(Spot::Column(CUSTOMER));
    assert_eq!(scene.tree().table_at(id, 200, 5), column);
    // Nobody would hear of it.
    assert_eq!(header.actions, 0);
    scene.key(TAB, 0, false);
    assert_eq!(scene.focused(), Some(id));
    assert_eq!(scene.tree().focused_column(), None)
}
#[test]
fn what_only_a_table_has_is_refused_elsewhere() {
    let wrong: [fn(View) -> View; 3] = [
        |v| v.sorted(State::new(None).binding()),
        |v| v.on_sort(|_| {}),
        |v| v.on_open(|_| {}),
    ];
    for wrong in wrong {
        let result = std::panic::catch_unwind(|| drop(wrong(Text::new("Orders"))));
        assert!(result.is_err())
    }
}
