---
title: Show rows in a table
description: Show rows with columns, sort them, let a person select one or many, do something with the selected rows, and keep a table of 50,000 rows quick.
audience: developers
subsystem: kami
topic: table
status: current
verified_at: "c084fa9c7c523c14e3a254bb4678c888f98e35ef"
order: 28
sources:
  - user-std/kami/src/tables.rs
  - user-std/kami/src/view.rs
  - user-std/kami/src/lib.rs
  - user-std/kami/src/menu.rs
  - user-std/kami/src/seen.rs
  - user-std/kami/src/keys.rs
  - user-std/kami/src/state.rs
  - user-std/kami/src/runtime.rs
  - user-std/kami/src/runtime/finding.rs
  - user-std/kami/src/runtime/finding/tests.rs
  - user-std/kami/src/runtime/batches/tables.rs
  - user-std/kami/tests/tables.rs
  - user-std/kami/examples/keypress.rs
  - user-std/sumi-ui/src/table.rs
  - user-std/sumi-ui/src/semantics.rs
  - user-std/sumi-ui/src/semantics/search.rs
  - user-std/sumi-ui/src/semantics/tests/table.rs
  - user-std/sumi-ui/src/command.rs
  - user-std/sumi-exchange/src/semantics/text.rs
---

# Show rows in a table

Your shop has 5,000 orders. Each has a customer and a total. A person wants to see the largest
first, select three of them and mark them as paid. This page shows how to do that with `Table`.

You need a [Kami app](../README.md#open-your-first-project) and nothing else. The examples and the
table itself are tested on the host. A [check in a guest](../../engineering/kami/element-checks.md)
uses a table of 5,000 rows by keys and by mouse.

If a row is one text, a [`FileTree`](long-windows.md#choose-what-scrolls) is less work. If a row
needs a button or a field in it, use a `Scroll` with a `Row` for each.

## A table that works

A table does not hold your rows. It asks for those that are on the screen. So you say how, with
`Rows`:

```rust
use kami::{prelude::*, table::*};
use std::rc::Rc;

// The keys of the columns.
const CUSTOMER: u64 = 1;
const TOTAL: u64 = 2;
const PAID: u64 = 3;

#[derive(Clone)]
struct Order {
    number: u64,
    customer: String,
    total: u32,
    paid: bool,
}

/// What the app has, and what its table shows.
#[derive(Clone)]
struct Orders {
    version: Version,
    list: Vec<Order>,
}

impl Rows for Orders {
    fn len(&self) -> usize {
        self.list.len()
    }
    fn version(&self) -> Version {
        self.version
    }
    fn key(&self, at: usize) -> u64 {
        self.list[at].number
    }
    fn row(&self, at: usize) -> RowData {
        let order = &self.list[at];
        RowData::default()
            .cell(CUSTOMER, &order.customer)
            .cell(TOTAL, format!("€ {}", order.total))
            .cell(PAID, if order.paid { "yes" } else { "" })
    }
}

fn orders() -> State<Rc<Orders>> {
    let order = |number, customer: &str, total| Order {
        number,
        customer: customer.into(),
        total,
        paid: false,
    };
    State::new(Rc::new(Orders {
        version: Version::new(),
        list: vec![
            order(1042, "North Paper", 120),
            order(1043, "Ink & Co", 80),
            order(1044, "West Print", 300),
        ],
    }))
}

fn main() -> kami::Result<()> {
    let (orders, picked) = (orders(), State::new(Picked::default()));
    App::new("Shop")
        .window("Orders", move |_| {
            let columns = vec![
                TableColumn::new(CUSTOMER, "Customer"),
                TableColumn::new(TOTAL, "Total"),
            ];
            Table::new(columns, orders.get(), picked.binding())
                .label("Orders")
                .autofocus(true)
        })
        .run()
}
```

That is a table that takes the room in the window and scrolls in it. A person can select rows with
the mouse and the keys. Four things need care:

- **The key of a row** is a number that stays with the thing, such as the number of an order. Kami
  goes by it to know what is selected and which row a click is for. Two rows never have the same
  one. Do not take the place in the list, as that changes when you sort. If your things have only
  names, give each name a number when you first see it, and keep the two together.
- **The version** stands for what the rows say. Take a `Version::new()` for each change of a text,
  and when a row comes or goes. Keep it if you only sort. If you forget a new one, the table still
  shows the new texts, but the [revision](../../reference/kami/description-limits.md#the-revision)
  of the window's description stays the same.
- **`picked`** says which rows are selected. Make it once, outside the function that builds the
  window, like every state. See [What is selected](#what-is-selected).
- **The label.** If it can change while the table is in the window, such as "Orders, 2 selected",
  give the table a `.key(...)`. Without one, if the first click changes the label, a second one that
  comes before Kami has updated the window is lost. And if `.on_point(...)`, your own handler for a
  press, changes the label, a click on a name does not sort, and a click on one of several selected
  rows leaves them all selected.

**Never change rows that a table has.** Keep them in an `Rc` and change them with `State::update`
and `Rc::make_mut`, as the next example does. That makes a copy if the table still has the old
ones.

## A whole window

This window sorts, does something with all selected rows, opens one, and shows below the table how
many are selected. It uses `Orders` from above:

```rust
use kami::{Reject, Schema, Shortcut, Spec, keys};
use std::collections::BTreeSet;

impl Orders {
    /// These are the same orders, so the version stays.
    fn sort(&mut self, by: Sort) {
        match by.column {
            CUSTOMER => self.list.sort_by(|a, b| a.customer.cmp(&b.customer)),
            _ => self.list.sort_by_key(|order| order.total),
        }
        if by.down {
            self.list.reverse()
        }
    }
    fn pay(&mut self, numbers: &BTreeSet<u64>) {
        for order in &mut self.list {
            order.paid |= numbers.contains(&order.number)
        }
        // They say something else now.
        self.version = Version::new()
    }
}

#[derive(Clone)]
struct Shop {
    orders: State<Rc<Orders>>,
    picked: State<Picked>,
    by: State<Option<Sort>>,
    open: State<Option<u64>>,
}

fn pay() -> Command {
    Command::Custom("shop.pay".into())
}

fn window(shop: Shop) -> Result<App, Reject> {
    let ctrl_p = Shortcut {
        key: keys::P,
        modifiers: keys::CTRL,
    };
    let app = App::new("Shop").window("Orders", move |_| {
        let customer = TableColumn {
            width: 120,
            sorts: true,
            ..TableColumn::new(CUSTOMER, "Customer")
        };
        let total = TableColumn {
            width: 80,
            grow: 0,
            end: true,
            sorts: true,
            ..TableColumn::new(TOTAL, "Total")
        };
        let paid = TableColumn {
            width: 50,
            grow: 0,
            ..TableColumn::new(PAID, "Paid")
        };
        let (sorted, paying, open) = (shop.orders.clone(), shop.clone(), shop.open.clone());
        let table = Table::new(
            vec![customer, total, paid],
            shop.orders.get(),
            shop.picked.binding(),
        )
        .label("Orders")
        .autofocus(true)
        .sorted(shop.by.binding())
        .on_sort(move |by| sorted.update(|all| Rc::make_mut(all).sort(by)))
        .on_open(move |number| open.set(Some(number)))
        .context_menu(|menu| menu.command(pay()))
        .on_command(
            pay(),
            |row| row.is_some(),
            move |_| {
                // All that are selected, and not only the one that the command gets.
                let numbers = paying.picked.get().keys;
                paying.orders.update(|all| Rc::make_mut(all).pay(&numbers))
            },
        );
        let selected = shop.picked.get().keys.len();
        let count = format!("{selected} of {} selected", shop.orders.get().len());
        let opened = shop.open.get().map(|number| format!("Order {number}"));
        let status = StatusBar::new((
            Text::new(count).grow(1),
            Text::new(opened.unwrap_or_default()),
        ));
        Column::new((table, status))
    });
    app.command(Spec::new(pay(), "Mark as paid", Schema::None)?.shortcut(ctrl_p))
}
```

To run it, make a `Shop` in `main` and end with `window(shop).unwrap().run()`. This test does what
a person would do, without a desktop. [`keys`](clicks-and-keys.md#names-for-the-keys) has names for
the keys:

```rust
use kami::semantics::{Role, Surface, text};

#[test]
fn a_person_marks_the_two_largest_orders_as_paid() {
    let shop = Shop {
        orders: orders(),
        picked: State::new(Picked::default()),
        by: State::new(None),
        open: State::new(None),
    };
    let mut app = window(shop.clone()).unwrap();
    let scene = app.scene().unwrap();
    scene.update(400, 240, 1).unwrap();
    // Two clicks on "Total" bring the largest to the top.
    let window = Surface { session: 1, generation: 1, window: 1 };
    for _ in 0..2 {
        let said = scene.describe(window).unwrap();
        let mut names = said.nodes.iter().filter(|node| node.role == Role::Header);
        scene.click(names.find(|name| name.label == "Total").unwrap(), 0).unwrap();
    }
    assert_eq!(shop.orders.get().key(0), 1044);
    scene.key(keys::DOWN, 0, false); // to the first row
    scene.key(keys::DOWN, keys::SHIFT, false);
    assert_eq!(shop.picked.get().keys, BTreeSet::from([1042, 1044]));
    scene.key(keys::P, keys::CTRL, false);
    let paid = |order: &&Order| order.paid;
    assert_eq!(shop.orders.get().list.iter().filter(paid).count(), 2);
    scene.key(keys::RETURN, 0, false);
    assert_eq!(shop.open.get(), Some(1042));

    let said = text("Shop", "Orders", &scene.describe(window).unwrap());
    assert!(said.contents.contains("\"2 of 3 selected\""));
}
```

## Columns

| Field of `TableColumn` | What it does | From `new` |
| --- | --- | --- |
| `key` | The number that cells and sorting go by. Not 0, and not that of another column | You give it |
| `name` | Stands at the top. At most 64 bytes are used | You give it |
| `width` | Its width in pixels, if there is room for all | 0 |
| `grow` | Its share of the room that is left when each column has its `width`. With 0 it stays as it is | 1 |
| `end` | Puts the texts at the end of the column, as is usual for numbers | `false` |
| `sorts` | Its name can be pressed, to sort | `false` |
| `amount` | Says that its cells are numbers, and of what. See [Let an assistant search all rows](#let-an-assistant-search-all-rows) | `None` |
| `private` | Shows it to the person, and [tells nobody else of it](#a-column-that-only-the-person-sees) | `false` |

- **A new column grows.** For one with a fixed width give both `width` and `grow: 0`.
- **Give each column a `width`,** also one that grows. If the window is too narrow for all of
  them, each gets narrower in the same proportion, and one without a `width` is not visible at
  all.
- A cell has one line. A text that is too long for its column ends with `…`. Of a text of more
  than 1,024 bytes the rest is left out. Control characters and marks for the direction of text
  show as `�`.
- Cells find their column by its key. So you can hide a column, or put it elsewhere, whenever you
  like. The texts, the sorting and the focus stay with it. A cell for a column that is not there
  is not used, and a column without a cell is empty.
- **The arrow of the sorted column** stands right behind its name. A name never moves when the arrow
  comes or goes. So with both `end` and `sorts` it leaves room for the arrow, and ends a little before
  the numbers below it. A name that is too long for that starts where its column does, and its end is cut off
  while the arrow is there.

A table has at most 16 columns (`table::COLUMNS`). With more, with the same key twice, or with the
key 0, `Scene::update` returns an error, and on the desktop your app ends. So do not take the keys
from a file.

## Sort

**The table does not sort. Your app does.** You need three things:

1. `sorts: true` for each column that a person may sort by.
2. `.sorted(by.binding())`, for a state that starts with `None`. The table keeps the column and
   the direction there, and marks the column.
3. `.on_sort(...)`, which sorts your rows. The state in `sorted` has the new value by then.

The first press on a name gives `down: false`: the smallest first. Another press on the same name
turns the order.

- Use `sorted` and `on_sort` together. Without `sorted` there is no mark, and a second press does
  not turn the order.
- If a row comes, or a text changes, sort the rows again yourself. `by.get()` says how.
- If your rows are sorted from the start, say so with
  `State::new(Some(Sort { column: TOTAL, down: false }))`.

After sorting, the same rows are selected, also those that are out of view now. The row that the
keys go on from stays in view, if it was, [with a row above and below it](#what-people-can-do).
Otherwise the table stays as far down as it was.

## What is selected

A person can always select several rows. `Picked` has three fields:

| Field | What it is |
| --- | --- |
| `keys` | The keys of all selected rows. They are in the order of the numbers, and not as on the screen |
| `lead` | The row that the keys go on from. It need not be selected |
| `anchor` | The row where a range with Shift starts |

If something is only for one row, let the command say no while more are selected. Write
`move |_| picked.get().keys.len() == 1` in the place of `|row| row.is_some()`.

**What is in `picked` is in the table.** When a row goes, because it is deleted or a filter hides
it, Kami takes its key out before the next click, key or command in the window. The exceptions are
below. From this follows:

- **A row that comes back is not selected again,** as when a filter is taken off.
- **Keep the old rows until you have the new ones.** A table that is empty for a moment loses all
  that was selected.
- **Select a new row together with the change that brings it,** or after that. Before, its key is
  taken out.
- **Each table needs its own `picked`.** Two tables with different rows clear what is selected in
  each other.
- **Give other things other keys.** If file 5 of one folder and file 5 of the next have the same
  key, the second one is selected when the person goes there.

**Sometimes `picked` still has rows that are gone:**

- **While the table is not in the window.** Kami leaves its `picked` alone then, so that a table on
  another tab keeps what is selected. Let no command or button use it meanwhile. `on_command` on the
  table itself does that for you. If you show "Loading…" or "No orders" in the place of a
  table, set `Picked::default()` yourself, or keep the table there, empty.
- **In the function that builds the window,** the first time after rows went. Kami then takes the
  keys out and calls it again. So look a selected row up with `get` or `find`, and expect `None`.
- **In the handler that takes rows away,** after it has done so.
- **In a second window** that uses the same `picked`, until the window with the table is made again.
- **In what is not input for the window:** `App::on_background`, both when you prepare a job and
  when you take its result and [its pieces](background-work.md), `on_export`, `on_event`, `on_close`,
  `can_close` and exported actions. Kami does not update the window before it calls them. Before `on_document` it updates only the
  main window.

So take the keys in the handler of the click or the command, and give them to the job.

**Your app can select rows too.** Set `picked` to
`Picked { keys: [1044].into(), lead: Some(1044), anchor: None }`, in a handler and not in the
function that builds the window. The table moves so that the row of `lead` is in view, [with a row
above and below it](#what-people-can-do), but only if that is another row than before. If the person
scrolled away from the same row, the table stays where it is. `Picked::default()` selects nothing. A
click below the last row does not do that.

## Do something with the selected rows

Put `.on_command(...)` on the table, as the example does. It then works from the menu that
`.context_menu(...)` gives. While the table has the focus it also works from a shortcut, a menu bar
and a tool bar (`Button::command`). To take the command while the focus is elsewhere too, put
`on_command` on a view around both.

Both functions of `on_command` get **one** row:

- from the menu of the right button, the row that it was opened on;
- otherwise, while the table has the focus, the row that the keys go on from, if it is selected, or
  else the first selected one, from the top. `None` if no row is selected;
- with `on_command` on a view around the table, the row of what has the focus. That is `None` for a
  field or a button, and for a list its own row. Use `picked` there.

**If your command is for all selected rows, take them from `picked`.** That is right for the menu of
the table too, as the row that it is for is always selected.

- A shortcut needs **Ctrl**. For another key, such as `keys::DELETE`, use
  `.on_key(|code, modifiers, repeat| …)`. It comes before the table's own keys, except **Space** and
  **Return** on a name. Return `false` for all that you do not use. `repeat` is true while a key is
  held. Delete nothing then.
- **Ctrl+A** is `Command::SelectAll`. If the table has an `on_command` for it, yours is used.
- If the command destroys something, [ask first](clicks-and-keys.md#ask-in-a-dialog). Selected rows
  can be out of view. So say how many there are, such as "Delete 3 orders?", and keep their keys in
  the state with the question.

## Open a row

`.on_open(...)` is what **Return** does on a row. It gets the row that the keys go on from, or
else the first selected one. That row is always in the table, but need not be selected. It is not
called for a key that is held, or with Ctrl or Shift.

Take `Command::Open` too, for the menu and for Ctrl+O. **A double click does not open a row yet.**
It only selects the row.

## What people can do

You need no code for this.

| Input | What happens |
| --- | --- |
| Click on a row | Selects it, and no other |
| **Ctrl** and a click | Adds the row, or takes it out |
| **Shift** and a click | Selects all between the `anchor` and this row |
| Right button on a row | Opens the menu, if you gave one. If the row was not selected, it is now, and no other |
| **Menu** key, or **Shift+F10** | Opens the same menu |
| Click on a name | Sorts, if the column `sorts` |
| Wheel, or the bar | Moves the rows |
| **Up**, **Down**, **Page Up**, **Page Down**, **Home**, **End** | Go to another row and select it |
| The same with **Shift** | Select all on the way |
| The same with **Ctrl** | Go there. What is selected stays as it is |
| **Ctrl+Space** | Adds the row, or takes it out |
| **Ctrl+A** | Selects all rows |
| **Return** | `on_open` |
| **Tab** | Goes to each name that can be pressed, and then to the rows |
| **Space** or **Return** on a name | Sorts |

A click selects the row at the press. Only on one of several selected rows it waits for the
release, and then only that one stays selected. If the pointer moves more than 4 pixels meanwhile,
all stay selected. A right click on a selected row does not change from where the keys go on.
If your app hides the row in answer to the right click, or selects another one instead, no menu opens.

**One row of room.** A row that the keys go to comes into view with the one above and the one below it,
so that people see where they are. It is the same after sorting and for a row that your app selects.
There are three exceptions:

- A click moves the table only as far as it must. Otherwise the row would go away from under the
  pointer, and a second click would be for another one.
- A table with room for fewer than three rows shows only the row itself.
- If the table stands in a `Scroll`, that area moves only until the row itself is in view.

**A click is for the row that the person saw,** also if the rows changed since. If that row is
gone, nothing happens. The name of a column is only as safe [as a
button](clicks-and-keys.md#limits). When rows come or go above, [the rows in view stay where they
are](../../internals/kami/rows-and-clicks.md#where-the-rows-go). If the row that the keys go on
from is deleted, they go on at its place.

## Two tables that belong together

Folders at the left, and the files of the selected one at the right. The second table simply gets
other rows. Keep the rows of a folder, so that they are the same ones next time:

```rust
use std::collections::BTreeMap;

/// Rows with one text each, and their keys.
#[derive(Clone)]
struct Names(Version, Vec<(u64, String)>);

impl Rows for Names {
    fn len(&self) -> usize {
        self.1.len()
    }
    fn version(&self) -> Version {
        self.0
    }
    fn key(&self, at: usize) -> u64 {
        self.1[at].0
    }
    fn row(&self, at: usize) -> RowData {
        RowData::default().cell(1, &self.1[at].1)
    }
}

fn names(all: &[(u64, &str)]) -> Rc<Names> {
    let all = all.iter().map(|(key, name)| (*key, name.to_string()));
    Rc::new(Names(Version::new(), all.collect()))
}

#[derive(Clone)]
struct Browser {
    folders: State<Rc<Names>>,
    /// By the key of the folder. No two files have the same key.
    files: State<BTreeMap<u64, Rc<Names>>>,
    folder: State<Picked>,
    file: State<Picked>,
}

fn browser(all: Browser) -> Scene {
    let none = names(&[]);
    Scene::new(move |_| {
        let files = all.files.get();
        let folders = all.folder.get().keys;
        // Files only if exactly one folder is selected.
        let open = folders.first().filter(|_| folders.len() == 1);
        // `get`, as the folder can be gone when this runs.
        let inside = open.and_then(|folder| files.get(folder)).unwrap_or(&none);
        let table = |rows: Rc<Names>, picked: &State<Picked>| {
            Table::new(vec![TableColumn::new(1, "Name")], rows, picked.binding())
        };
        Split::new((
            table(all.folders.get(), &all.folder).label("Folders"),
            table(inside.clone(), &all.file).label("Files"),
        ))
    })
}

#[test]
fn what_is_selected_goes_with_its_folder() {
    let one = |key| Picked { keys: [key].into(), lead: Some(key), anchor: None };
    let all = Browser {
        folders: State::new(names(&[(1, "Letters"), (2, "Photos")])),
        files: State::new(BTreeMap::from([
            (1, names(&[(11, "To Ink & Co")])),
            (2, names(&[(21, "Shop front"), (22, "Paper mill")])),
        ])),
        folder: State::new(one(1)),
        file: State::new(one(11)),
    };
    let mut scene = browser(all.clone());
    scene.update(400, 240, 1).unwrap();
    assert_eq!(all.file.get(), one(11));
    // Another folder has other files.
    all.folder.set(one(2));
    scene.update(400, 240, 1).unwrap();
    assert_eq!(all.file.get(), Picked::default());
    // If the folder is deleted, neither it nor its file is selected any more.
    all.file.set(one(22));
    scene.update(400, 240, 1).unwrap();
    all.folders.update(|folders| *folders = names(&[(1, "Letters")]));
    scene.update(400, 240, 1).unwrap();
    assert_eq!((all.folder.get(), all.file.get()), Default::default());
}
```

## Many rows

A table of 50,000 rows is as quick to scroll as one of 5,000. It reads only what it needs:

| Your function | Is called |
| --- | --- |
| `len`, `version` | For each new window |
| `row` | For the rows on the screen, in each new window and after each scroll. For a description also for up to 64 selected rows that are out of view. For [a search](#let-an-assistant-search-all-rows) for all rows |
| `amount` | Only for a search, for all rows |
| `key` | For the rows on the screen too. Once for *all* rows when the table first has to find one, as after the first click or key. With Shift for each row of the range, and for all rows when all are selected |

- **Keep `row` and `key` quick.** `key` should only look a number up. If something takes long to
  find out, such as the size of a folder, show the row without it, and add it later as a change.
- **If nothing changed, give a clone of the same `Rc`,** as `orders.get()` does. In a new `Rc` the
  table has to look for the selected rows again, and asks for the keys of all rows.
- **A change copies your list,** because the table still has the old one. So put changes that come
  soon after each other into one, and keep long texts in an `Rc<str>`.
- More than 1,048,576 rows cannot be reached. Of those only the number is told.

Steps take longer with more rows only when the table gets new rows or another order, or when very
many rows are selected. [Costs](../../internals/kami/rows-and-clicks.md#costs) has the times.

## Below the table: a status bar

`StatusBar::new(...)` is one line that says how things are. Put it last in the `Column` that has
the table. A text in it with `.grow(1)` takes the room that is left, and so moves the next one to
the end. **Tab** does not stop there.

## What a reader is told

A table [describes itself](describing-your-window.md) to an assistant or a screen reader. At the
end of the test above the window says:

```text
window "Orders" of app "Shop"
selected: 2 of 3
  cells "Customer" "West Print", "Total" "€ 300", "Paid" "yes"
  cells "Customer" "North Paper", "Total" "€ 120", "Paid" "yes"
commands: none
contents:
  table "Orders", 3 rows, rows 1 to 3 shown, focused
    column "Customer"
    column "Total", sorted down
    column "Paid"
    row 1 of 3, selected, cells "West Print" | "€ 300" | "yes"
    row 2 of 3, selected, cells "North Paper" | "€ 120" | "yes"
    row 3 of 3, cells "Ink & Co" | "€ 80" | ""
  status line
    text "2 of 3 selected"
    text "Order 1042"
```

- Give the table a `.label(...)` and each column a name. The cells of a selected row are told with
  the names of their columns.
- **Selected rows are told also when they are out of view,** the first 64 of them. Of other rows
  only those on the screen are told, and the number of all.
- Only the columns that you show are told, and of them not those that are
  [`private`](#a-column-that-only-the-person-sees). To keep back the whole table, mark it
  [`.private()`](describing-your-window.md#keep-a-part-to-the-app).
- A cell cannot say what it belongs to. So say what a row stands for with
  `RowData::default().thing(...)`, such as the order with its number.
- A reader gets the keys of the rows too. Do not use a number that is itself private.

## Let an assistant search all rows

A person asks: "Which order is the largest?" It is order 4,711, far below what the window shows. An
assistant can ask your app for it, and Kami answers. You need no code for that, but one thing only you can
say: that "€ 1,310.00" is a number. **Kami never reads a text as a number.** It could not know what
"1.310" is.

So give the column an `amount`, and each cell its value:

```rust
use kami::{prelude::*, table::*};

const CUSTOMER: u64 = 1;
const TOTAL: u64 = 2;

struct Bills {
    version: Version,
    /// The customer, and the total in cents, if it is known by now.
    list: Vec<(String, Option<i64>)>,
}
impl Rows for Bills {
    fn len(&self) -> usize {
        self.list.len()
    }
    fn version(&self) -> Version {
        self.version
    }
    fn key(&self, at: usize) -> u64 {
        at as u64 + 1
    }
    fn row(&self, at: usize) -> RowData {
        let (customer, cents) = &self.list[at];
        let total = cents.map(|c| format!("€ {}.{:02}", c / 100, c % 100));
        RowData::default()
            .cell(CUSTOMER, customer)
            .cell(TOTAL, total.unwrap_or("open".into()))
    }
    fn amount(&self, at: usize, column: u64) -> Option<i64> {
        self.list[at].1.filter(|_| column == TOTAL)
    }
}
fn columns() -> Vec<TableColumn> {
    let total = TableColumn {
        end: true,
        amount: Some(Amount::Number { digits: 2, unit: "EUR".into() }),
        ..TableColumn::new(TOTAL, "Total")
    };
    vec![TableColumn::new(CUSTOMER, "Customer"), total]
}
```

- **An amount is a whole number of the smallest unit.** With `digits: 2` the value 131000 is 1,310.00. A
  number of pieces has `digits: 0` and the unit `""`.
- `digits` is at most 6. The unit has at most 8 letters, so write "EUR" and not "€". With anything else it is as
  if there were no `amount`, and [a line says so](describing-your-window.md#mistakes).
- **If a value is not known, return `None`,** and never 0. The assistant hears how many are not known. Of
  a sum it then hears that it is not that of all rows.
- The amount and the text must say the same. The person reads the one, and the assistant counts with
  the other.
- For a column without an `amount` an assistant can look for words, and sort by letters if no text begins
  with a digit. "Which is the largest" gets no answer then, instead of a wrong one.

What happens during a search:

- **Nothing moves in the window.** The rows, what is selected, how far it is scrolled and how it is sorted stay
  as they are.
- **The person goes first.** Kami searches for about 4 milliseconds at a time, and only when there is no input. After 2.5
  seconds it stops and says that it has not seen all rows. Then the assistant gets no largest one, and no
  sum. 5,000 rows like those above took about 1 ms on the Mac of a developer.
- **If you give the table another `Version` meanwhile, the search ends,** and the assistant is told that the rows
  changed. An app that changes its rows several times a second may never have an answer to a long search. Sorting does not end it.
- It is allowed only [when your window may be described](describing-your-window.md#when-your-app-is-asked), and never in
  a private part.

### A column that only the person sees

What an order costs *you* is for the person at the screen. Set `private: true` on such a column. It looks as
ever, and can be sorted. But no description has its name or its cells, and no search can ask for it.

Three signs of it remain:

- **Its place.** A description says where on the screen each of the other columns stands. That is always true, so
  a gap between two of them shows that something is there, and how wide it is.
- **The order of the rows**, if the person sorts by it. It shows which is more.
- **A new `Version`**, if you take one because one of its cells changed. A reader sees that something did.

If nobody may even know that there is such a column, make the whole table
[`.private()`](describing-your-window.md#keep-a-part-to-the-app). Do not put
what is in it into the texts of other cells, or into a [`thing`](describing-your-window.md#say-what-this-is).

## What does not work yet

- An icon, a button, a checkbox, a colour or a second line in a cell. Nobody can type in a cell.
- Changing the width or the order of the columns with the mouse. Your app can change both.
- Scrolling to the side.
- Selecting rows by dragging over them, dragging rows somewhere else, and going to a row by typing
  the start of its name.
- Rows that open, as in a tree.
- A text in an empty table. It shows only the names of its columns, so say "No orders" in the
  status bar, and keep the table.
- Copy. **Super+C** takes nothing from a table, unless you give it
  [`.on_clipboard(...)`](../../desktop.md#exchange-text-between-primary-windows).

## If something is wrong

| What you see | What to look at |
| --- | --- |
| Nothing stays selected | [What is selected](#what-is-selected). Or `picked` is made inside the function that builds the window |
| A name cannot be pressed | The column needs `sorts: true`, and the table `sorted` or `on_sort` |
| A column is not there | Its `width` is 0 and the others need all the room |
| Another row than the one that was clicked is selected | Two rows have the same key |
| The app ends with `Control(Invalid)` or `Control(Limit)` | The keys or the number of the columns |
| The app ends with `Control(Identity)` | Two children of one parent have the same `.key(...)` |
| `… is only for a Table` | You called `sorted`, `on_sort` or `on_open` on another view, such as the `Column` around the table |

## Related pages

- [What a click or a key is for](clicks-and-keys.md)
- [Scroll, and show thousands of elements](long-windows.md), for lists and other content
- [Do slow work without stopping your window](background-work.md), such as reading the rows
- [Describe your window](describing-your-window.md)
- [Which row a click is for](../../internals/kami/rows-and-clicks.md), for how this works
