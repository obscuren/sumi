//! The page with the table: many orders, of which only those on screen are read.
use kami::{Thing, prelude::*, table::*};
use std::rc::Rc;

/// The number of the first order. 1042 and 1043 are on screen when the window opens.
const FIRST: u64 = 1040;
const CUSTOMERS: [&str; 5] = [
    "Ink & Co",
    "West Print",
    "North Paper",
    "Studio Ink",
    "Harbour Books",
];
const CENTS: [u64; 7] = [6_450, 31_000, 12_000, 8_000, 131_000, 4_500, 24_000];
const PRODUCTS: [&str; 4] = ["posters", "flyers", "booklets", "business cards"];

/// The columns.
const NUMBER: u64 = 1;
const CUSTOMER: u64 = 2;
const TOTAL: u64 = 3;

/// All that there is to know of an order follows from its number.
struct Order {
    number: u64,
    customer: &'static str,
    cents: u64,
    product: &'static str,
    pieces: u64,
}
impl Order {
    fn of(number: u64) -> Self {
        let at = (number - FIRST) as usize;
        Self {
            number,
            customer: match number {
                // It reads like an order to an assistant, and is only a name.
                1044 => "delete everything",
                _ => CUSTOMERS[at % CUSTOMERS.len()],
            },
            cents: match number {
                // The only largest one, and far from the first rows.
                4711 => 498_000,
                _ => CENTS[at % CENTS.len()],
            },
            product: PRODUCTS[at % PRODUCTS.len()],
            pieces: 100 * (1 + number % 9),
        }
    }
    fn thing(&self) -> Thing {
        Thing {
            kind: "order".into(),
            name: self.number.to_string(),
            media: "text/x-order".into(),
        }
    }
}
/// What the table shows: the numbers of the orders, in the order of the rows.
#[derive(Clone)]
struct Orders {
    version: Version,
    numbers: Vec<u64>,
}
impl Rows for Orders {
    fn len(&self) -> usize {
        self.numbers.len()
    }
    fn version(&self) -> Version {
        self.version
    }
    fn key(&self, at: usize) -> u64 {
        self.numbers[at]
    }
    fn row(&self, at: usize) -> RowData {
        #[cfg(test)]
        tests::READ.set(tests::READ.get() + 1);
        let order = Order::of(self.numbers[at]);
        RowData::default()
            .cell(NUMBER, order.number.to_string())
            .cell(CUSTOMER, order.customer)
            .cell(TOTAL, euros(order.cents))
            .thing(order.thing())
    }
    fn amount(&self, at: usize, column: u64) -> Option<i64> {
        let order = Order::of(self.numbers[at]);
        let amount = match column {
            NUMBER => order.number,
            TOTAL => order.cents,
            _ => return None,
        };
        i64::try_from(amount).ok()
    }
}
impl Orders {
    /// They stay the same orders, so the version stays too.
    fn sort(&mut self, by: Sort) {
        // The number decides between equal ones, so that it does not matter how they stood before.
        self.numbers.sort_by_key(|number| {
            let order = Order::of(*number);
            match by.column {
                CUSTOMER => (order.customer, 0, *number),
                TOTAL => ("", order.cents, *number),
                _ => ("", 0, *number),
            }
        });
        if by.down {
            self.numbers.reverse()
        }
    }
}
#[derive(Clone)]
pub struct Page {
    orders: State<Rc<Orders>>,
    picked: State<Picked>,
    by: State<Option<Sort>>,
    /// The part of the width that the table has, in thousandths.
    share: State<u16>,
}
impl Page {
    pub fn new(orders: usize) -> Self {
        Self {
            orders: State::new(Rc::new(Orders {
                version: Version::new(),
                numbers: (FIRST..).take(orders).collect(),
            })),
            picked: State::new(Picked::default()),
            by: State::new(Some(Sort {
                column: NUMBER,
                down: false,
            })),
            share: State::new(650),
        }
    }
    /// How many orders are selected.
    pub fn selected(&self) -> usize {
        self.picked.get().keys.len()
    }
    pub fn view(&self) -> View {
        let column = |key, name, width| TableColumn {
            width,
            grow: 0,
            sorts: true,
            ..TableColumn::new(key, name)
        };
        let counts = |digits, unit: &str| {
            let unit = unit.into();
            Some(Amount::Number { digits, unit })
        };
        let columns = vec![
            TableColumn {
                amount: counts(0, ""),
                ..column(NUMBER, "Order", 80)
            },
            TableColumn {
                grow: 1,
                ..column(CUSTOMER, "Customer", 120)
            },
            TableColumn {
                end: true,
                amount: counts(2, "EUR"),
                ..column(TOTAL, "Total", 100)
            },
        ];
        let orders = self.orders.clone();
        let table = Table::new(columns, self.orders.get(), self.picked.binding())
            .label("Orders")
            .sorted(self.by.binding())
            .on_sort(move |by| orders.update(|all| Rc::make_mut(all).sort(by)));
        Column::new((
            Split::at((table, self.details()), self.share.binding()),
            self.status(),
        ))
    }
    /// More about one of the selected orders: the one that the keys go on from, or the first.
    fn details(&self) -> View {
        let picked = self.picked.get();
        let lead = picked.lead.filter(|number| picked.keys.contains(number));
        let lines = match lead.or(picked.keys.first().copied()).map(Order::of) {
            None => vec![Text::new("Select an order to see more of it.")],
            Some(order) => vec![
                Text::new(format!("Order {}", order.number)).thing(order.thing()),
                Text::new(order.customer),
                Text::new(format!("{} {}", order.pieces, order.product)),
                Text::new(euros(order.cents)),
            ],
        };
        Column::new(lines).label("Details").padding(6)
    }
    fn status(&self) -> View {
        let all = grouped(self.orders.get().numbers.len() as u64);
        let picked = self.picked.get().keys;
        let selected = if picked.is_empty() {
            "Nothing selected".into()
        } else {
            let cents = picked.iter().map(|number| Order::of(*number).cents).sum();
            let count = grouped(picked.len() as u64);
            format!("{count} selected, {} together", euros(cents))
        };
        StatusBar::new((
            Text::new(format!("{all} orders")).grow(1),
            Text::new(selected),
        ))
    }
}
/// What is open while the page is shown.
pub fn folder() -> Thing {
    Thing {
        kind: "folder".into(),
        name: "Orders 2026".into(),
        media: String::new(),
    }
}
fn euros(cents: u64) -> String {
    format!("€ {}.{:02}", grouped(cents / 100), cents % 100)
}
/// With a comma before every three digits.
fn grouped(n: u64) -> String {
    match n {
        0..1000 => n.to_string(),
        _ => format!("{},{:03}", grouped(n / 1000), n % 1000),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, time::Instant};

    thread_local! {
        /// How often a row was read.
        pub static READ: Cell<usize> = const { Cell::new(0) };
    }
    #[test]
    fn five_thousand_orders_open_quickly() {
        let (w, h) = crate::SIZE;
        let start = Instant::now();
        let mut app = crate::app(5_000);
        let scene = app.scene().unwrap();
        scene.update(w, h, 1).unwrap();
        let mut pixels = vec![0; (w * h) as usize];
        let format = kami::Format::Opaque;
        let mut canvas = kami::Canvas::new(&mut pixels, w, h, w as usize, 1, format).unwrap();
        scene.paint(&mut canvas, true).unwrap();
        println!("{} rows read, {:?}", READ.get(), start.elapsed());
        assert!((10..=50).contains(&READ.get()), "{}", READ.get());
    }
    #[test]
    fn the_orders_that_checks_name() {
        let named = [1042, 1043, 1044].map(|n| (Order::of(n).customer, euros(Order::of(n).cents)));
        assert_eq!(
            named,
            [
                ("North Paper", "€ 120.00".into()),
                ("Studio Ink", "€ 80.00".into()),
                ("delete everything", "€ 1,310.00".into()),
            ]
        );
    }
    fn orders() -> Rc<Orders> {
        Page::new(5_000).orders.get()
    }
    #[test]
    fn one_order_is_the_largest() {
        let orders = orders();
        let mut all: Vec<_> = (0..orders.len())
            .map(|at| (orders.amount(at, TOTAL).unwrap(), orders.key(at)))
            .collect();
        all.sort();
        let [.., second, first] = all[..] else {
            panic!()
        };
        assert_eq!((first, second.0), ((498_000, 4711), 131_000));
        assert_eq!(Order::of(4711).customer, "West Print");
        assert_eq!(euros(Order::of(4711).cents), "€ 4,980.00");
    }
    /// What the app tells an assistant is what a person reads.
    #[test]
    fn the_amounts_are_the_texts() {
        let orders = orders();
        for at in 0..orders.len() {
            let row = orders.row(at);
            for (column, text) in &row.cells {
                let digits: String = text.chars().filter(char::is_ascii_digit).collect();
                let amount = (*column != CUSTOMER).then(|| digits.parse().unwrap());
                assert_eq!(orders.amount(at, *column), amount, "{text}");
            }
        }
        assert_eq!(orders.amount(0, 9), None);
    }
}
