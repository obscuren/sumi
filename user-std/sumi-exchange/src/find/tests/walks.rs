//! What [`Engine`] finds.
use super::*;

const ORDER: usize = 0;
const CUSTOMER: usize = 1;
const TOTAL: usize = 2;
/// The number that a header has in the description.
fn id(column: usize) -> u64 {
    column as u64 + 7
}
struct Table {
    columns: Vec<FoundColumn>,
    rows: Vec<Vec<Cell>>,
}
impl Rows for Table {
    fn len(&self) -> usize {
        self.rows.len()
    }
    fn columns(&self) -> Vec<FoundColumn> {
        self.columns.clone()
    }
    fn cell(&self, at: usize, column: usize) -> Cell {
        self.rows[at][column].clone()
    }
}
fn number() -> Option<Worth> {
    Some(Worth::default())
}
/// As the Print Shop writes them.
fn table<'a>(orders: impl IntoIterator<Item = (u64, &'a str, Option<i64>)>) -> Table {
    let row = |(order, customer, cents): (u64, &str, Option<i64>)| {
        let total = match cents {
            Some(cents) => format!(
                "€ {}",
                Worth {
                    digits: 2,
                    unit: String::new()
                }
                .show(cents.into())
            ),
            None => "to be agreed".into(),
        };
        vec![
            cell(&order.to_string(), Some(order as i64)),
            cell(customer, None),
            cell(&total, cents),
        ]
    };
    Table {
        columns: vec![
            named("Order", number()),
            named("Customer", None),
            named("Total", Some(euros())),
        ],
        rows: orders.into_iter().map(row).collect(),
    }
}
const CUSTOMERS: [&str; 5] = [
    "Ink & Co",
    "West Print",
    "North Paper",
    "Studio Ink",
    "Harbour Books",
];
const CENTS: [i64; 7] = [6_450, 31_000, 12_000, 8_000, 131_000, 4_500, 24_000];
fn shop() -> Table {
    table((0..5_000).map(|at| {
        let cents = if at == 3_671 { 498_000 } else { CENTS[at % 7] };
        (1_040 + at as u64, CUSTOMERS[at % 5], Some(cents))
    }))
}
fn all() -> Query {
    Query {
        table: 6,
        first: 10,
        ..Query::default()
    }
}
fn largest(column: usize) -> Query {
    Query {
        sort: Some((By::Column(id(column)), true)),
        ..all()
    }
}
fn filter(column: usize, test: Test, value: Value) -> Query {
    Query {
        filters: vec![Filter {
            column: id(column),
            test,
            value,
        }],
        ..all()
    }
}
fn text(s: &str) -> Value {
    Value::Text(s.into())
}
fn place(t: &Table) -> impl Fn(u64) -> Option<usize> {
    let count = t.columns.len();
    move |id| {
        let at = usize::try_from(id.checked_sub(7)?).ok()?;
        (at < count).then_some(at)
    }
}
/// As an app does it, some rows at a time.
fn ask_in(t: &Table, q: &Query, count: usize) -> Answer {
    let mut engine = Engine::new(q.clone(), t, &place(t))?;
    while !engine.step(t, count)? {}
    let found = engine.end();
    found.check().unwrap();
    found.answers(q).unwrap();
    passes(&Ok(found.clone()));
    Ok(found)
}
fn ask(t: &Table, q: &Query) -> Answer {
    ask_in(t, q, 100)
}
/// The texts of one column of what is given.
fn texts(f: &Found, column: usize) -> Vec<&str> {
    f.rows.iter().map(|row| &*row[column].text).collect()
}

#[test]
fn the_largest_is_found_out_of_view() {
    let t = shop();
    let f = ask(&t, &largest(TOTAL)).unwrap();
    assert_eq!(
        (f.all, f.matching, f.walked, f.complete),
        (5_000, 5_000, 5_000, true)
    );
    assert_eq!(
        (texts(&f, ORDER)[0], texts(&f, TOTAL)[0]),
        ("4711", "€ 4,980.00")
    );
    assert_eq!((f.shares_first, f.rows.len(), f.kept), (1, 10, false));
    let total = f.totals.iter().find(|t| t.column == 2).unwrap();
    let sum: i64 = t.rows.iter().map(|row| row[TOTAL].amount.unwrap()).sum();
    assert_eq!(total.sum, Some(sum.into()));
    assert_eq!(
        (total.smallest, total.largest, total.unknown),
        (4_500, 498_000, 0)
    );
}
#[test]
fn shares_the_first_place() {
    let mut t = shop();
    t.rows.truncate(3_000);
    let f = ask(&t, &largest(TOTAL)).unwrap();
    assert_eq!((f.shares_first, texts(&f, TOTAL)[9]), (428, "€ 1,310.00"));
    // Equal ones stay in the order of the table.
    assert_eq!(texts(&f, ORDER)[..3], ["1044", "1051", "1058"]);
    let up = Query {
        sort: Some((By::Column(id(TOTAL)), false)),
        ..all()
    };
    let f = ask(&t, &up).unwrap();
    assert_eq!((f.shares_first, texts(&f, ORDER)[0]), (428, "1045"));
    // By the letters it is the same.
    let f = ask(&t, &largest(CUSTOMER)).unwrap();
    assert_eq!((f.shares_first, texts(&f, ORDER)[1]), (600, "1046"));
    // Without a sort nothing is first.
    assert_eq!(ask(&t, &all()).unwrap().shares_first, 0);
}
#[test]
fn above_is_not_at_least() {
    let t = table([
        (1, "a", Some(19_999)),
        (2, "b", Some(20_000)),
        (3, "c", Some(20_001)),
        (4, "d", None),
    ]);
    for (test, orders) in [
        (Test::Above, &["3"][..]),
        (Test::AtLeast, &["2", "3"]),
        (Test::Below, &["1"]),
        (Test::AtMost, &["1", "2"]),
        (Test::Is, &["2"]),
    ] {
        let f = ask(&t, &filter(TOTAL, test, Value::Amount(20_000, euros()))).unwrap();
        assert_eq!(texts(&f, ORDER), orders, "{test:?}");
    }
}
#[test]
fn a_text_is_found_in_upper_and_lower_case() {
    let t = table([
        (1, "Ink & Co", None),
        (2, "Studio INK", None),
        (3, "ink", None),
        (4, "Café Énorme", None),
    ]);
    for (test, value, orders) in [
        (Test::Is, "INK", &["3"][..]),
        (Test::Contains, "Ink", &["1", "2", "3"]),
        (Test::Contains, "é éN", &["4"]),
        (Test::Is, "in", &[]),
    ] {
        let f = ask(&t, &filter(CUSTOMER, test, text(value))).unwrap();
        assert_eq!(texts(&f, ORDER), orders, "{value}");
    }
    // As it is written, where there is no amount.
    let f = ask(&t, &filter(TOTAL, Test::Is, text("To be agreed"))).unwrap();
    assert_eq!(f.matching, 4);
}
#[test]
fn all_filters_must_hold() {
    let t = shop();
    let mut q = filter(CUSTOMER, Test::Is, text("west print"));
    q.filters.push(Filter {
        column: id(TOTAL),
        test: Test::AtLeast,
        value: Value::Amount(131_000, euros()),
    });
    let f = ask(&t, &q).unwrap();
    let right =
        |row: &&Vec<Cell>| row[CUSTOMER].text == "West Print" && row[TOTAL].amount >= Some(131_000);
    assert_eq!(f.matching, t.rows.iter().filter(right).count() as u64);
    assert!(f.rows.iter().all(|row| right(&row)));
}
#[test]
fn groups_add_up_to_the_whole() {
    let t = shop();
    let q = Query {
        group: Some((id(CUSTOMER), Some(id(TOTAL)))),
        sort: Some((By::Sum, true)),
        first: 2,
        ..all()
    };
    let f = ask(&t, &q).unwrap();
    let names: Vec<_> = f.columns.iter().map(|c| &*c.name).collect();
    assert_eq!(
        names,
        [
            "Customer",
            "rows",
            "sum of Total",
            "smallest Total",
            "largest Total"
        ]
    );
    let worth: Vec<_> = f.columns.iter().map(|c| c.worth.clone()).collect();
    assert_eq!(
        worth,
        [None, number(), Some(euros()), Some(euros()), Some(euros())]
    );
    // All of them, whatever page was asked for.
    assert_eq!(
        (f.rows.len(), f.kept, f.matching, f.shares_first),
        (5, true, 5_000, 1)
    );
    let add = |column: usize| {
        f.rows
            .iter()
            .map(|row| row[column].amount.unwrap())
            .sum::<i64>()
    };
    let [total] = f.totals[..] else {
        panic!("{f:?}")
    };
    assert_eq!(
        (total.column, total.sum, add(1)),
        (2, Some(add(2).into()), 5_000)
    );
    assert_eq!((total.smallest, total.largest), (4_500, 498_000));
    assert_eq!(f.rows[0][0].text, "West Print");
    assert!(f.rows.is_sorted_by(|a, b| a[2].amount >= b[2].amount));
    assert_eq!(f.rows[0][4], cell("4,980.00 EUR", Some(498_000)));
    assert_eq!(f.rows[0][1], cell("1,000", Some(1_000)));
    // Without a sort they come as in the table, and with one by the number of rows too.
    let count = Query {
        group: Some((id(CUSTOMER), None)),
        ..all()
    };
    let f = ask(&t, &count).unwrap();
    assert_eq!((texts(&f, 0), f.totals.len()), (CUSTOMERS.to_vec(), 0));
    let by_rows = Query {
        sort: Some((By::Rows, true)),
        ..count
    };
    assert_eq!(ask(&t, &by_rows).unwrap().shares_first, 5);
}
#[test]
fn groups_are_of_what_a_cell_is_worth() {
    let mut t = table([
        (1, "a", Some(90_000)),
        (2, "b", Some(5)),
        (3, "A", Some(90_000)),
        (4, "a", None),
    ]);
    // The same amount, written in another way.
    t.rows[2][TOTAL].text = "900 €".into();
    let by = |column| Query {
        group: Some((id(column), None)),
        sort: Some((By::Column(id(column)), true)),
        ..all()
    };
    let f = ask(&t, &by(TOTAL)).unwrap();
    assert_eq!(texts(&f, 0), ["€ 900.00", "€ 0.05", "to be agreed"]);
    assert_eq!(texts(&f, 1), ["2", "1", "1"]);
    let f = ask(&t, &by(CUSTOMER)).unwrap();
    assert_eq!(texts(&f, 0), ["b", "a", "A"]);
}
#[test]
fn nine_hundred_is_less_than_a_thousand() {
    let t = table([
        (1, "a", Some(90_000)),
        (2, "b", Some(131_000)),
        (3, "c", Some(-5)),
    ]);
    let f = ask(&t, &largest(TOTAL)).unwrap();
    assert_eq!(texts(&f, ORDER), ["2", "1", "3"]);
}
#[test]
fn letters_are_refused_for_numbers() {
    let mut t = table([
        (1, "photo2", Some(1)),
        (2, "photo10", Some(2)),
        (3, "Zoo", Some(3)),
    ]);
    let f = ask(&t, &largest(CUSTOMER)).unwrap();
    assert_eq!(texts(&f, CUSTOMER), ["Zoo", "photo2", "photo10"]);
    for number in ["€ 900.00", "900", "-3", " (12)", "#1042", "２"] {
        t.rows[1][CUSTOMER].text = number.into();
        let refused = Err(Refused::Letters(id(CUSTOMER)));
        assert_eq!(ask(&t, &largest(CUSTOMER)), refused, "{number}");
        let groups = Query {
            group: Some((id(CUSTOMER), None)),
            ..largest(CUSTOMER)
        };
        assert_eq!(ask(&t, &groups), refused, "{number}");
        // Only what is found counts.
        let mut q = largest(CUSTOMER);
        q.filters = filter(CUSTOMER, Test::Contains, text("oo")).filters;
        assert_eq!(ask(&t, &q).unwrap().matching, 1);
        // Counting it is fine.
        let count = Query {
            sort: Some((By::Rows, true)),
            ..groups
        };
        assert_eq!(ask(&t, &count).unwrap().rows.len(), 3);
    }
    // Signs alone, and nothing at all, are no numbers.
    for none in ["", "--", "€"] {
        t.rows[1][CUSTOMER].text = none.into();
        assert_eq!(ask(&t, &largest(CUSTOMER)).unwrap().rows.len(), 3);
    }
}
#[test]
fn what_the_app_does_not_say_is_refused() {
    let mut t = shop();
    t.columns[TOTAL].worth = None;
    let amount = Value::Amount(1, euros());
    let refused = Err(Refused::NoWorth(id(TOTAL)));
    for test in [
        Test::Is,
        Test::Above,
        Test::AtLeast,
        Test::Below,
        Test::AtMost,
    ] {
        assert_eq!(ask(&t, &filter(TOTAL, test, amount.clone())), refused);
        if test != Test::Is {
            assert_eq!(ask(&t, &filter(TOTAL, test, text("200"))), refused);
        }
    }
    let sums = Query {
        group: Some((id(CUSTOMER), Some(id(TOTAL)))),
        ..all()
    };
    assert_eq!(ask(&t, &sums), refused);
    // An amount that comes all the same is none.
    let f = ask(&t, &all()).unwrap();
    assert!(f.rows.iter().all(|row| row[TOTAL].amount.is_none()));
    assert_eq!(f.totals.len(), 1);
    // A worth that cannot be is none either.
    t.columns[TOTAL].worth = Some(Worth {
        digits: 9,
        unit: "EUR".into(),
    });
    assert_eq!(ask(&t, &sums), refused);
    // A text is no amount, also in a column of them.
    let refused = Err(Refused::NoWorth(id(ORDER)));
    assert_eq!(ask(&t, &filter(ORDER, Test::Above, text("200"))), refused);
}
#[test]
fn a_column_that_is_not_there_is_refused() {
    let t = shop();
    let no = |q: Query, column| assert_eq!(ask(&t, &q), Err(Refused::NoColumn(column)), "{q:?}");
    no(filter(3, Test::Is, text("x")), 10);
    no(largest(9), 16);
    no(
        Query {
            group: Some((10, None)),
            ..all()
        },
        10,
    );
    no(
        Query {
            group: Some((8, Some(11))),
            ..all()
        },
        11,
    );
    // Groups by customer have no order's number.
    no(
        Query {
            group: Some((id(CUSTOMER), None)),
            ..largest(ORDER)
        },
        id(ORDER),
    );
    // A place that is none.
    let q = largest(TOTAL);
    let refused = Engine::new(q.clone(), &t, &|_| Some(3)).err();
    assert_eq!(refused, Some(Refused::NoColumn(id(TOTAL))));
    // A question that was never checked.
    let wrong = Query { first: 51, ..q };
    let refused = Engine::new(wrong, &t, &place(&t)).err();
    assert_eq!(refused, Some(Refused::NoColumn(0)));
}
#[test]
fn an_unknown_value_is_told() {
    let t = table([
        (1, "a", None),
        (2, "a", Some(500)),
        (3, "b", None),
        (4, "a", Some(-700)),
        (5, "c", Some(2)),
    ]);
    for down in [false, true] {
        let q = Query {
            sort: Some((By::Column(id(TOTAL)), down)),
            ..all()
        };
        let f = ask(&t, &q).unwrap();
        let known = if down {
            ["2", "5", "4"]
        } else {
            ["4", "5", "2"]
        };
        assert_eq!(texts(&f, ORDER), [&known[..], &["1", "3"]].concat());
        let total = f.totals[1];
        assert_eq!((total.sum, total.unknown), (Some(-198), 2));
        assert_eq!(
            (total.smallest, total.largest, f.shares_first),
            (-700, 500, 1)
        );
    }
    // It is in no filter by amount, and not 0.
    let f = ask(&t, &filter(TOTAL, Test::Below, Value::Amount(1, euros()))).unwrap();
    assert_eq!(texts(&f, ORDER), ["4"]);
    assert_eq!(f.unknown, 2);
    // A group with one has no sum that is right.
    let q = Query {
        group: Some((id(CUSTOMER), Some(id(TOTAL)))),
        sort: Some((By::Sum, true)),
        ..all()
    };
    let f = ask(&t, &q).unwrap();
    assert_eq!(texts(&f, 0), ["c", "a", "b"]);
    assert_eq!(
        texts(&f, 2),
        ["0.02 EUR", "-2.00 EUR, not known in 1", "not known"]
    );
    let amounts: Vec<_> = f.rows.iter().map(|row| row[2].amount).collect();
    assert_eq!((amounts, f.shares_first), (vec![Some(2), None, None], 1));
    assert_eq!((f.totals[0].sum, f.totals[0].unknown), (Some(-198), 2));
    // Nothing is known, so nothing is first.
    let mut q = largest(TOTAL);
    q.filters = filter(TOTAL, Test::Contains, text("agreed")).filters;
    let f = ask(&t, &q).unwrap();
    assert_eq!((f.matching, f.shares_first, f.totals[1].sum), (2, 0, None));
    // Nor if nothing is found.
    q.filters[0].value = text("nowhere");
    let f = ask(&t, &q).unwrap();
    assert_eq!(
        (
            f.matching,
            f.shares_first,
            f.totals[1].sum,
            f.totals[1].unknown
        ),
        (0, 0, None, 0)
    );
}
#[test]
fn a_page_after_a_page_is_the_whole_list() {
    let mut t = shop();
    t.rows.truncate(333);
    let group = Query {
        group: Some((id(ORDER), None)),
        ..largest(ORDER)
    };
    for q in [all(), largest(TOTAL), largest(CUSTOMER), group] {
        let whole = ask(
            &t,
            &Query {
                keep: true,
                ..q.clone()
            },
        )
        .unwrap();
        assert!(whole.kept && whole.rows.len() == 333);
        let mut pages = Vec::new();
        for skip in (0..350).step_by(7) {
            let q = Query {
                first: 7,
                skip,
                ..q.clone()
            };
            let f = ask(&t, &q).unwrap();
            assert_eq!(
                f.page(&q).len(),
                7.min(333_usize.saturating_sub(skip as usize))
            );
            pages.extend(f.page(&q).to_vec())
        }
        assert_eq!(pages, whole.rows);
    }
}
#[test]
fn what_is_too_much_to_keep_gives_its_page() {
    let page = |q: Query| Query {
        keep: true,
        skip: 5,
        first: 3,
        ..q
    };
    // One row more than can be kept.
    for (rows, kept) in [(ROWS, true), (ROWS + 1, false)] {
        let t = Table {
            columns: vec![named("Order", number())],
            rows: (0..rows as i64)
                .map(|n| vec![cell(&n.to_string(), Some(n))])
                .collect(),
        };
        for q in [all(), largest(0)] {
            let sorted = q.sort.is_some();
            let f = ask_in(&t, &page(q), 1_000).unwrap();
            assert_eq!((f.complete, f.kept, f.matching), (true, kept, rows as u64));
            assert_eq!(f.rows.len(), if kept { rows } else { 3 });
            assert!(f.totals[0].sum.is_some());
            assert_eq!(f.page(&page(all())).len(), 3);
            let first = match (kept, sorted) {
                (true, false) => 0,
                (false, false) => 5,
                (true, true) => rows as i64 - 1,
                (false, true) => rows as i64 - 6,
            };
            assert_eq!(f.rows[0][0].amount, Some(first));
        }
    }
    // Rows that are too long together.
    let long = Table {
        columns: vec![named("Text", None)],
        rows: (0..1_100)
            .map(|n| vec![cell(&format!("a{n:04}{}", "x".repeat(1_000)), None)])
            .collect(),
    };
    for (q, first) in [(all(), "a0005x"), (largest(0), "a1094x")] {
        let f = ask(&long, &page(q)).unwrap();
        assert_eq!((f.complete, f.kept, f.rows.len()), (true, false, 3));
        assert!(f.rows[0][0].text.starts_with(first));
    }
    // Groups cannot be asked for in pages by the reader, so they are refused.
    let q = Query {
        group: Some((id(0), None)),
        ..all()
    };
    assert_eq!(ask(&long, &q), Err(Refused::TooManyGroups));
}
#[test]
fn too_many_groups_are_refused() {
    let t = |rows: usize| Table {
        columns: vec![named("Order", None)],
        rows: (0..rows)
            .map(|n| vec![cell(&format!("a{n}"), None)])
            .collect(),
    };
    let q = Query {
        group: Some((id(0), None)),
        ..all()
    };
    assert_eq!(ask_in(&t(ROWS), &q, 1_000).unwrap().rows.len(), ROWS);
    assert_eq!(ask_in(&t(ROWS + 1), &q, 1_000), Err(Refused::TooManyGroups));
}
/// The places of the groups are made anew as there are more of them, and each has to be found again after that.
#[test]
fn a_group_is_found_again_when_there_are_many() {
    let t = Table {
        columns: vec![named("Customer", None), named("Total", Some(euros()))],
        rows: (0..300)
            .map(|n: i64| {
                let value = n % 100;
                vec![
                    cell(&format!("c{value}"), None),
                    cell("", Some(value + 1_000 * (n / 100))),
                ]
            })
            .collect(),
    };
    let q = Query {
        group: Some((id(0), Some(id(1)))),
        ..all()
    };
    let f = ask_in(&t, &q, 1_000).unwrap();
    assert_eq!((f.rows.len(), f.matching), (100, 300));
    for (value, row) in (0..).zip(&f.rows) {
        assert_eq!(row[0].text, format!("c{value}"));
        // How many rows, the sum, the smallest and the largest.
        let amounts = [&row[1], &row[2], &row[3], &row[4]].map(|cell| cell.amount);
        let expected = [3, 3 * value + 3_000, value, value + 2_000];
        assert_eq!(amounts, expected.map(Some), "c{value}");
    }
}
#[test]
fn a_sort_that_runs_out_of_room_keeps_only_the_page() {
    let long = "İ".repeat(512);
    let mut t = table((0..1_540).map(|at| (at, &*long, Some(1))));
    // Two ties before the limit and another three rows that belong ahead of them after it.
    for (at, word) in [
        (0, "z"),
        (1, "Z"),
        (1_500, "zz"),
        (1_501, "ZZ"),
        (1_502, "zz"),
    ] {
        t.rows[at][CUSTOMER].text = word.into();
    }
    let q = Query {
        keep: true,
        skip: 1,
        first: 3,
        ..largest(CUSTOMER)
    };
    let f = ask_in(&t, &q, 1).unwrap();
    assert!(f.complete && !f.kept);
    assert_eq!(texts(&f, ORDER), ["1501", "1502", "0"]);
    assert_eq!(f.shares_first, 3);
    assert_eq!(f.totals[1].sum, Some(1_540));

    // Even the prefix needed for this page does not fit. No further steps may resume the search.
    let deep = Query {
        skip: 1_500,
        ..q.clone()
    };
    let mut engine = Engine::new(deep.clone(), &t, &place(&t)).unwrap();
    while !engine.step(&t, 1).unwrap() {}
    assert_eq!(engine.step(&t, usize::MAX), Ok(true));
    let (f, kept) = engine.end_packed();
    f.check().unwrap();
    f.answers(&deep).unwrap();
    assert!(!f.complete && f.walked < f.all && kept.is_none());
    assert!(f.totals.is_empty() && f.rows.is_empty() && f.shares_first == 0);

    // These rows do fit as written, even though their lowercase keys alone take over 1 MiB.
    t.rows.truncate(950);
    let f = ask(&t, &q).unwrap();
    assert!(f.complete && f.kept);
    assert_eq!(f.rows.len(), 950);
}
#[test]
fn half_a_walk_gives_no_largest() {
    let t = shop();
    let end = |q: &Query, rows: usize| {
        let mut engine = Engine::new(q.clone(), &t, &place(&t)).unwrap();
        assert_eq!(engine.step(&t, rows), Ok(false));
        let f = engine.end();
        f.check().unwrap();
        f.answers(q).unwrap();
        f
    };
    let groups = Query {
        group: Some((id(CUSTOMER), Some(id(TOTAL)))),
        ..all()
    };
    for q in [
        largest(TOTAL),
        Query {
            keep: true,
            ..largest(TOTAL)
        },
        groups,
    ] {
        for rows in [0, 1, 3_000, 4_999] {
            let f = end(&q, rows);
            assert_eq!(
                (f.all, f.walked, f.matching),
                (5_000, rows as u64, rows as u64)
            );
            assert_eq!((f.complete, f.kept, f.shares_first), (false, false, 0));
            assert!(f.totals.is_empty() && f.rows.is_empty(), "{rows}");
        }
    }
    // What was found without a sort is found, whatever comes after it.
    for keep in [false, true] {
        let f = end(&Query { keep, ..all() }, 3_000);
        assert_eq!(
            (f.complete, f.kept, f.rows.len(), f.totals.len()),
            (false, false, 10, 0)
        );
        assert_eq!(texts(&f, ORDER)[9], "1049");
    }
    // All rows were looked at, but the best ones were not read yet.
    let f = end(&largest(TOTAL), 5_005);
    assert_eq!((f.walked, f.complete, f.rows.len()), (5_000, false, 0));
}
/// The page is right as soon as it was read, also if there was no time for the rest that was to be kept.
#[test]
fn a_page_that_was_read_is_given_without_the_rest() {
    let mut t = shop();
    t.rows.truncate(300);
    let q = Query {
        keep: true,
        skip: 5,
        ..largest(TOTAL)
    };
    let whole = ask(&t, &q).unwrap();
    let mut engine = Engine::new(q.clone(), &t, &place(&t)).unwrap();
    let mut paged = 0;
    for steps in 1.. {
        if engine.step(&t, 1).unwrap() {
            break;
        }
        // It has no copy, so another one goes as far.
        let mut other = Engine::new(q.clone(), &t, &place(&t)).unwrap();
        assert_eq!(other.step(&t, steps), Ok(false));
        let f = other.end();
        f.check().unwrap();
        f.answers(&q).unwrap();
        assert!(!f.kept);
        if f.complete {
            assert_eq!(f.page(&q), whole.page(&q));
            assert_eq!(
                (f.totals, f.shares_first),
                (whole.totals.clone(), whole.shares_first)
            );
            paged += 1
        } else {
            assert!(f.rows.is_empty() && f.totals.is_empty());
        }
    }
    // From the fifteenth row on to the last but one.
    assert!(paged > 250, "{paged}");
}
#[test]
fn what_is_kept_leaves_room_for_the_rest_of_the_answer() {
    // Names and units as long as they can be, and each column with a total.
    let worth = Worth {
        digits: 6,
        unit: "ÄÖÜÄÖÜÄÖ".into(),
    };
    let columns = (0..COLUMNS).map(|_| named(&"n".repeat(NAME), Some(worth.clone())));
    let columns: Vec<_> = columns.collect();
    let row = |len: usize| {
        let one = |_| cell(&"x".repeat(len), Some(1));
        (0..COLUMNS).map(one).collect::<Vec<_>>()
    };
    let size = |len| row(len).iter().map(Cell::size).sum::<usize>();
    let q = Query {
        keep: true,
        ..all()
    };
    let mut kept = [0, 0];
    for left in (0..20_000).step_by(500) {
        let mut rows = vec![row(1_000); (ROOM - left) / size(1_000)];
        let rest = ROOM - left - rows.len() * size(1_000);
        rows.extend((0..rest / size(0)).map(|_| row(0)));
        let t = Table {
            columns: columns.clone(),
            rows,
        };
        // `ask` sends it.
        kept[usize::from(ask(&t, &q).unwrap().kept)] += 1
    }
    assert!(kept[0] > 5 && kept[1] > 5, "{kept:?}");
}
/// Long values are refused before many of them are held.
#[test]
fn groups_that_do_not_fit_are_refused_on_the_way() {
    struct Long(std::cell::Cell<usize>);
    impl Rows for Long {
        fn len(&self) -> usize {
            20_000
        }
        fn columns(&self) -> Vec<FoundColumn> {
            vec![named("Text", None)]
        }
        fn cell(&self, at: usize, _: usize) -> Cell {
            self.0.set(at + 1);
            cell(&format!("a{at:05}{}", "x".repeat(CELL)), None)
        }
    }
    let t = Long(std::cell::Cell::new(0));
    let q = Query {
        group: Some((7, None)),
        ..all()
    };
    let mut engine = Engine::new(q, &t, &|_| Some(0)).unwrap();
    assert_eq!(engine.step(&t, 20_000), Err(Refused::TooManyGroups));
    assert!(t.0.get() <= ROOM / CELL + 1, "{}", t.0.get());
}
#[test]
fn a_refusal_is_the_last_word() {
    let t = table([(1, "b", None), (2, "5", None), (3, "a", None)]);
    let mut engine = Engine::new(largest(CUSTOMER), &t, &place(&t)).unwrap();
    assert_eq!(engine.step(&t, 1), Ok(false));
    for _ in 0..5 {
        assert_eq!(engine.step(&t, 9), Err(Refused::Letters(id(CUSTOMER))));
    }
    let f = engine.end();
    assert!(!f.complete && f.rows.is_empty() && f.shares_first == 0);
}
/// No step does more than the rows that it was given, also not the one after the last row.
#[test]
fn no_step_is_longer_than_the_others() {
    let t = Table {
        columns: vec![named("Text", None)],
        rows: (0..5_000)
            .map(|n| vec![cell(&format!("a{n}"), None)])
            .collect(),
    };
    let group = Query {
        group: Some((7, None)),
        ..largest(0)
    };
    for q in [
        group,
        Query {
            keep: true,
            ..largest(0)
        },
    ] {
        let mut engine = Engine::new(q, &t, &place(&t)).unwrap();
        let mut steps = 1;
        while !engine.step(&t, 1).unwrap() {
            steps += 1
        }
        // One to look at each, one to put it in its place, and one to read it.
        assert!(steps >= 15_000, "{steps}");
    }
}
#[test]
fn a_table_that_gets_another_length_is_not_searched_to_its_end() {
    let mut t = shop();
    let mut engine = Engine::new(largest(TOTAL), &t, &place(&t)).unwrap();
    assert_eq!(engine.step(&t, 100), Ok(false));
    t.rows.truncate(50);
    assert_eq!(engine.step(&t, 100), Ok(true));
    let f = engine.end();
    assert_eq!((f.all, f.walked, f.complete), (5_000, 100, false));
    assert!(f.rows.is_empty());
}
#[test]
fn a_long_cell_counts_as_far_as_a_window_shows_it() {
    let mut t = table([(1, "a", Some(1)), (2, "b", Some(2))]);
    t.rows[0][CUSTOMER].text = format!("x{}end", "é".repeat(600));
    let f = ask(&t, &all()).unwrap();
    assert_eq!(f.rows[0][CUSTOMER].text, format!("x{}", "é".repeat(511)));
    let f = ask(&t, &filter(CUSTOMER, Test::Contains, text("end"))).unwrap();
    assert_eq!(f.matching, 0);
}
#[test]
fn kept_rows_can_be_searched_again() {
    struct Kept(Found);
    impl Rows for Kept {
        fn len(&self) -> usize {
            self.0.rows.len()
        }
        fn columns(&self) -> Vec<FoundColumn> {
            self.0.columns.clone()
        }
        fn cell(&self, at: usize, column: usize) -> Cell {
            self.0.rows[at][column].clone()
        }
    }
    let q = Query {
        group: Some((id(CUSTOMER), Some(id(TOTAL)))),
        ..all()
    };
    let kept = Kept(ask(&shop(), &q).unwrap());
    let q = largest(4);
    let mut engine = Engine::new(q, &kept, &|id| Some(id as usize - 7)).unwrap();
    while !engine.step(&kept, 2).unwrap() {}
    let f = engine.end();
    assert_eq!((texts(&f, 0)[0], f.shares_first), ("West Print", 1));
}

#[test]
fn what_an_unknown_amount_leaves_out_is_counted() {
    let mut t = table([
        (1, "Ink & Co", None),
        (2, "Ink & Co", Some(500)),
        (3, "West Print", None),
        (4, "Ink & Co", Some(5)),
    ]);
    let above = filter(TOTAL, Test::Above, Value::Amount(100, euros()));
    let ink = filter(CUSTOMER, Test::Is, text("ink & co"));
    let f = ask(&t, &above).unwrap();
    assert_eq!((f.matching, f.unknown), (1, 2));
    // Another filter that leaves the row out has the last word, wherever it stands.
    for (first, second) in [(&above, &ink), (&ink, &above)] {
        let q = Query {
            filters: [&first.filters[..], &second.filters].concat(),
            ..all()
        };
        let f = ask(&t, &q).unwrap();
        assert_eq!((f.matching, f.unknown), (1, 1));
        // Sorted, in groups and kept it is the same.
        for q in [
            Query {
                sort: Some((By::Column(id(TOTAL)), true)),
                ..q.clone()
            },
            Query {
                group: Some((id(CUSTOMER), None)),
                ..q.clone()
            },
            Query { keep: true, ..q },
        ] {
            assert_eq!(ask(&t, &q).unwrap().unknown, 1);
        }
    }
    // One row counts once, whatever number of its amounts is not known.
    t.rows[0][ORDER].amount = None;
    let mut q = above.clone();
    q.filters
        .extend(filter(ORDER, Test::AtLeast, Value::Amount(1, Worth::default())).filters);
    assert_eq!(ask(&t, &q).unwrap().unknown, 2);
    // Nothing is left out by a text, by a sort or by a group.
    assert_eq!(ask(&t, &ink).unwrap().unknown, 0);
    assert_eq!(ask(&t, &largest(TOTAL)).unwrap().unknown, 0);
    // So far, if there was no time for the rest.
    let mut engine = Engine::new(above, &t, &place(&t)).unwrap();
    assert_eq!(engine.step(&t, 2), Ok(false));
    let f = engine.end();
    assert_eq!((f.complete, f.matching, f.unknown), (false, 1, 1));
}
/// The same question, answered as simply as can be: all rows in a list, and one step after the other.
fn simple(t: &Table, q: &Query) -> Answer {
    let at = |id: u64| id as usize - 7;
    let lower = |s: &str| s.to_lowercase();
    let mut rows = t.rows.clone();
    // Without the filters by an amount that is not known. What is more then is what they left out.
    let open = |r: &&Vec<Cell>| {
        q.filters.iter().all(|f| {
            let cell = &r[at(f.column)];
            match (&f.value, cell.amount) {
                (Value::Amount(..), None) => true,
                (Value::Amount(v, _), Some(a)) => match f.test {
                    Test::Is => a == *v,
                    Test::Above => a > *v,
                    Test::AtLeast => a >= *v,
                    Test::Below => a < *v,
                    _ => a <= *v,
                },
                (Value::Text(v), _) if f.test == Test::Is => lower(&cell.text) == lower(v),
                (Value::Text(v), _) => lower(&cell.text).contains(&lower(v)),
            }
        })
    };
    let open = t.rows.iter().filter(open).count();
    for f in &q.filters {
        let column = at(f.column);
        let worth = t.columns[column].worth.is_some();
        match (&f.value, f.test) {
            (Value::Amount(_, read), _)
                if worth && t.columns[column].worth.as_ref() != Some(read) =>
            {
                return Err(Refused::Changed);
            }
            (Value::Text(v), Test::Is) => rows.retain(|r| lower(&r[column].text) == lower(v)),
            (Value::Text(v), Test::Contains) => {
                rows.retain(|r| lower(&r[column].text).contains(&lower(v)))
            }
            (Value::Amount(v, _), test) if worth => rows.retain(|r| {
                let Some(a) = r[column].amount else {
                    return false;
                };
                match test {
                    Test::Is => a == *v,
                    Test::Above => a > *v,
                    Test::AtLeast => a >= *v,
                    Test::Below => a < *v,
                    _ => a <= *v,
                }
            }),
            _ => return Err(Refused::NoWorth(f.column)),
        }
    }
    let total = |place: usize, column: usize, rows: &[Vec<Cell>]| {
        let known: Vec<i64> = rows.iter().filter_map(|r| r[column].amount).collect();
        Total {
            column: place as u16,
            sum: (!known.is_empty()).then(|| known.iter().map(|a| i128::from(*a)).sum()),
            smallest: known.iter().copied().min().unwrap_or(0),
            largest: known.iter().copied().max().unwrap_or(0),
            unknown: (rows.len() - known.len()) as u64,
        }
    };
    let mut f = Found {
        all: t.rows.len() as u64,
        walked: t.rows.len() as u64,
        matching: rows.len() as u64,
        unknown: (open - rows.len()) as u64,
        complete: true,
        columns: t.columns.clone(),
        ..Found::default()
    };
    let mut by = match q.sort {
        Some((By::Column(id), _)) => Some(at(id)),
        _ => None,
    };
    let Some((group, of)) = q.group else {
        f.totals = (0..t.columns.len())
            .filter(|c| t.columns[*c].worth.is_some())
            .map(|c| total(c, c, &rows))
            .collect();
        return sorted(f, rows, by, q);
    };
    if let Some(of) = of.filter(|of| t.columns[at(*of)].worth.is_none()) {
        return Err(Refused::NoWorth(of));
    }
    let value = t.columns[at(group)].clone();
    f.columns = vec![value.clone(), named("rows", number())];
    if let Some(of) = of {
        let FoundColumn { name, worth } = &t.columns[at(of)];
        f.columns.extend(
            ["sum of", "smallest", "largest"].map(|w| named(&format!("{w} {name}"), worth.clone())),
        );
        f.totals = vec![total(2, at(of), &rows)]
    }
    let mut groups: Vec<(Cell, Vec<Vec<Cell>>)> = Vec::new();
    for r in rows {
        let c = &r[at(group)];
        let same = |g: &&mut (Cell, _)| match (g.0.amount, c.amount) {
            (None, None) => g.0.text == c.text,
            (a, b) => a == b,
        };
        match groups.iter_mut().find(same) {
            Some(g) => g.1.push(r),
            None => groups.push((c.clone(), vec![r])),
        }
    }
    let row = |(value, rows): (Cell, Vec<Vec<Cell>>)| {
        let count = rows.len() as i64;
        let mut row = vec![
            value,
            cell(&Worth::default().show(count.into()), Some(count)),
        ];
        if let Some(of) = of {
            let t = total(2, at(of), &rows);
            let worth = f.columns[2].worth.clone().unwrap();
            for amount in [t.sum, Some(t.smallest.into()), Some(t.largest.into())] {
                row.push(match (t.sum, amount, t.unknown) {
                    (Some(_), Some(a), 0) => cell(&worth.show(a), Some(a as i64)),
                    (Some(_), Some(a), n) => {
                        cell(&format!("{}, not known in {n}", worth.show(a)), None)
                    }
                    _ => cell("not known", None),
                })
            }
        }
        row
    };
    let rows = groups.into_iter().map(row).collect();
    by = match q.sort {
        None => None,
        Some((By::Column(id), _)) if id == group => Some(0),
        Some((By::Column(id), _)) => return Err(Refused::NoColumn(id)),
        Some((By::Rows, _)) => Some(1),
        Some((By::Sum, _)) => Some(2),
        Some((By::Smallest, _)) => Some(3),
        Some((By::Largest, _)) => Some(4),
    };
    f.kept = true;
    sorted(f, rows, by, q)
}
fn sorted(mut f: Found, mut rows: Vec<Vec<Cell>>, by: Option<usize>, q: &Query) -> Answer {
    if let Some(by) = by {
        let down = q.sort.unwrap().1;
        if f.columns[by].worth.is_some() {
            let (mut known, unknown): (Vec<_>, Vec<_>) =
                rows.into_iter().partition(|r| r[by].amount.is_some());
            known.sort_by_key(|r| {
                let amount = i128::from(r[by].amount.unwrap());
                if down { -amount } else { amount }
            });
            let first = known.first().map(|r| r[by].amount);
            f.shares_first = known.iter().filter(|r| Some(r[by].amount) == first).count() as u64;
            rows = [known, unknown].concat()
        } else {
            let digit = |r: &Vec<Cell>| {
                let mut letters = r[by].text.chars().skip_while(|c| !c.is_alphanumeric());
                letters.next().is_some_and(char::is_numeric)
            };
            if rows.iter().any(digit) {
                let Some((By::Column(id), _)) = q.sort else {
                    panic!()
                };
                return Err(Refused::Letters(id));
            }
            rows.sort_by(|a, b| {
                let order = a[by].text.to_lowercase().cmp(&b[by].text.to_lowercase());
                if down { order.reverse() } else { order }
            });
            let first = rows.first().map(|r| r[by].text.to_lowercase());
            f.shares_first = rows
                .iter()
                .filter(|r| Some(r[by].text.to_lowercase()) == first)
                .count() as u64
        }
    }
    f.kept |= q.keep;
    f.rows = if f.kept {
        rows
    } else {
        rows.into_iter()
            .skip(q.skip as usize)
            .take(q.first.into())
            .collect()
    };
    Ok(f)
}
#[test]
fn the_engine_agrees_with_a_simple_one() {
    let mut dice = Dice(5);
    let (mut found, mut refused) = (0, [0; 3]);
    for round in 0..1_000 {
        let width = 1 + dice.roll(5) as usize;
        let columns: Vec<_> = (0..width)
            .map(|c| named(&format!("Column {c}"), (!dice.chance(3)).then(euros)))
            .collect();
        let words = [
            "ink",
            "Ink",
            "Studio Ink",
            "",
            "photo2",
            "É",
            "é",
            "Zoo",
            "€",
            "€ 9",
        ];
        // Mostly without the number, or most sorts by letters would be refused.
        let kinds = if dice.chance(3) { 10 } else { 9 };
        let mut one = |c: &FoundColumn| match c.worth {
            None => cell(words[dice.roll(kinds) as usize], None),
            Some(_) if dice.chance(9) => cell("?", None),
            Some(_) => {
                let amount = match dice.roll(12) {
                    0 => i64::MIN,
                    1 => i64::MAX,
                    _ => dice.roll(7) as i64 - 3,
                };
                // Two ways to write the same.
                cell(["x", "y"][dice.roll(2) as usize], Some(amount))
            }
        };
        let rows = (0..round % 60).map(|_| columns.iter().map(&mut one).collect());
        let rows = rows.collect();
        let t = Table { columns, rows };
        let any = |d: &mut Dice| id(d.roll(width as u64) as usize);
        let filters = (0..dice.roll(6).saturating_sub(3)).map(|_| {
            let test = Test::ALL[dice.roll(6) as usize];
            let texts = test == Test::Contains || test == Test::Is && dice.chance(2);
            let column = any(&mut dice);
            let worth = t.columns[column as usize - 7].worth.clone();
            let worth = worth.filter(|_| !dice.chance(20)).unwrap_or_default();
            Filter {
                column,
                test,
                value: if texts {
                    text(["i", "INK", "x", ""][dice.roll(4) as usize])
                } else {
                    Value::Amount(dice.roll(7) as i64 - 3, worth)
                },
            }
        });
        let filters = filters.collect();
        let of = dice.chance(2).then(|| any(&mut dice));
        let group = dice.chance(3).then(|| (any(&mut dice), of));
        let by = match (group, dice.roll(6)) {
            (_, 0) => None,
            (Some(_), 1) => Some(By::Rows),
            (Some((_, Some(_))), n @ 2..=4) => {
                Some([By::Sum, By::Smallest, By::Largest][n as usize - 2])
            }
            (Some((group, _)), _) if !dice.chance(6) => Some(By::Column(group)),
            _ => Some(By::Column(any(&mut dice))),
        };
        let q = Query {
            table: 6,
            filters,
            sort: by.map(|by| (by, dice.chance(2))),
            group,
            first: dice.roll(12) as u16,
            skip: dice.roll(9) as u32,
            keep: dice.chance(3),
        };
        // The sum of a group may be more than an amount can hold. The simple one does not know that.
        let huge = |f: &Found| {
            let sums = f.rows.iter().filter_map(|r| r.get(2));
            q.group.is_some() && sums.map(|c| &c.text).any(|text| text.len() > 26)
        };
        let answer = ask_in(&t, &q, 1 + dice.roll(40) as usize);
        match &answer {
            Ok(f) if huge(f) => continue,
            Ok(_) => found += 1,
            Err(Refused::NoWorth(_)) => refused[0] += 1,
            Err(Refused::Letters(_)) => refused[1] += 1,
            Err(_) => refused[2] += 1,
        }
        let simple = simple(&t, &q);
        match (answer, simple) {
            (Ok(a), Ok(b)) => {
                assert!(a.rows == b.rows, "{round} {q:?}");
                assert!(a == b, "{round} {q:?} {a:?} {b:?}")
            }
            // Which of two reasons comes first is nobody's business.
            (a, b) => assert!(a.is_err() && b.is_err(), "{round} {q:?} {a:?} {b:?}"),
        }
    }
    assert!(
        found > 400 && refused.iter().all(|n| *n > 5),
        "{found} {refused:?}"
    );
}
#[test]
fn a_sum_that_no_amount_can_hold_is_told_as_text() {
    let t = table([
        (1, "a", Some(i64::MAX)),
        (2, "a", Some(i64::MAX)),
        (3, "b", Some(1)),
    ]);
    let q = Query {
        group: Some((id(CUSTOMER), Some(id(TOTAL)))),
        sort: Some((By::Sum, true)),
        ..all()
    };
    let f = ask(&t, &q).unwrap();
    assert_eq!(f.rows[0][2], cell("184,467,440,737,095,516.14 EUR", None));
    assert_eq!(f.totals[0].sum, Some(i128::from(i64::MAX) * 2 + 1));
}
/// What a number counts can change between the description and the search. It would be compared as another one.
#[test]
fn an_amount_that_was_read_with_another_worth_is_refused() {
    let t = shop();
    for (digits, unit) in [(0, "EUR"), (3, "EUR"), (2, "JPY"), (2, "")] {
        let worth = Worth {
            digits,
            unit: unit.into(),
        };
        let mut q = filter(TOTAL, Test::Above, Value::Amount(200, worth));
        assert_eq!(ask(&t, &q), Err(Refused::Changed));
        // Where the cells of the column are in no answer it is the same.
        q.group = Some((id(CUSTOMER), None));
        assert_eq!(ask(&t, &q), Err(Refused::Changed));
    }
    assert!(ask(&t, &filter(TOTAL, Test::Above, Value::Amount(200, euros()))).is_ok());
}

#[test]
fn packed_rows_are_the_same_rows() {
    let mut dice = Dice(77);
    for width in [1, 2, 3, 14, 16] {
        for len in [0, 1, 7, 8, 9, 127, 128, 129, 300] {
            let mut packed = Packed::new(width);
            let mut one = |_| {
                let text = ["", "a", "é €", "Ink & Co"][dice.roll(4) as usize];
                let text = text.repeat(dice.roll(4) as usize * dice.roll(40) as usize);
                cell(&text, dice.chance(2).then(|| dice.next() as i64))
            };
            let rows: Vec<Vec<_>> = (0..len)
                .map(|_| (0..width).map(&mut one).collect())
                .collect();
            rows.iter().for_each(|row| packed.push(row));
            packed.shrink();
            assert_eq!((packed.len(), packed.is_empty()), (len, len == 0));
            assert_eq!(packed.size(), Packed::size_of(width, &rows));
            let sent: usize = rows.iter().flatten().map(Cell::size).sum();
            assert!(packed.size() <= sent + 40, "{width} {len}");
            for (at, row) in rows.iter().enumerate() {
                assert!(packed.row(at) == *row);
            }
            assert!(packed.cell(len, 0) == Cell::default());
            assert!(packed.cell(0, width) == Cell::default());
            assert_eq!(format!("{packed:?}"), format!("Packed({len} rows)"));
            assert!(packed.into_rows() == rows);
        }
    }
    // Never more than a cell counts, and never half a letter.
    let mut packed = Packed::new(1);
    packed.push(&[cell(&["a", &"é".repeat(CELL)].concat(), None)]);
    assert_eq!(packed.cell(0, 0).text.len(), CELL - 1);
}

#[test]
fn packed_rows_come_beside_the_page() {
    let t = shop();
    let page = |q: &Query| {
        let mut engine = Engine::new(q.clone(), &t, &place(&t)).unwrap();
        while !engine.step(&t, 9).unwrap() {}
        engine.end_packed()
    };
    let kept = Query {
        keep: true,
        first: 2,
        skip: 1,
        ..largest(TOTAL)
    };
    let groups = Query {
        group: Some((id(1), Some(id(TOTAL)))),
        first: 1,
        skip: 1,
        ..all()
    };
    for q in [kept, groups] {
        let whole = ask(&t, &q).unwrap();
        let (found, packed) = page(&q);
        assert!(whole.kept && !found.kept);
        assert!(found.rows == whole.page(&q));
        assert!(!found.rows.is_empty());
        assert!(packed.unwrap().into_rows() == whole.rows);
    }
    let (found, packed) = page(&largest(TOTAL));
    assert!(packed.is_none() && found.rows == ask(&t, &largest(TOTAL)).unwrap().rows);
}

/// Those that cannot fit are refused while the table is read, and no others.
#[test]
fn as_many_groups_as_fit_are_given() {
    struct Many(usize);
    impl Rows for Many {
        fn len(&self) -> usize {
            self.0
        }
        fn columns(&self) -> Vec<FoundColumn> {
            vec![named("Name", None), named("Total", number())]
        }
        fn cell(&self, at: usize, column: usize) -> Cell {
            cell(
                &if column == 0 {
                    format!("{at:040}")
                } else {
                    "?".into()
                },
                None,
            )
        }
    }
    // The value, "1" with its amount, and three times "not known".
    for (of, row) in [(None, 43 + 12), (Some(id(1)), 43 + 12 * 4)] {
        let q = Query {
            group: Some((id(0), of)),
            ..all()
        };
        let most = (ROOM - 8 * 1024) / row;
        let ask = |rows: usize| {
            let t = Many(rows);
            let place = |c: u64| (0..2).find(|at| id(*at) == c);
            let mut engine = Engine::new(q.clone(), &t, &place).unwrap();
            engine.step(&t, rows)?;
            engine.step(&t, usize::MAX)?;
            Ok(engine.end())
        };
        assert_eq!(ask(most).unwrap().rows.len(), most);
        assert_eq!(ask(most + 1), Err(Refused::TooManyGroups));
    }
}

/// Each [`Cell`] takes much more memory than on its way, so also their number has a bound.
#[test]
fn rows_with_many_cells_are_kept_as_far_as_they_have_room() {
    let wide = |rows: usize, width: usize| Table {
        columns: (0..width).map(|_| named("A", None)).collect(),
        rows: vec![vec![Cell::default(); width]; rows],
    };
    for (width, most) in [(5, 20_000), (14, 7_142), (16, 6_250)] {
        for (rows, kept) in [(most, true), (most + 1, false)] {
            let q = Query {
                keep: true,
                first: 3,
                ..all()
            };
            for q in [
                q.clone(),
                Query {
                    sort: Some((By::Column(id(0)), false)),
                    ..q
                },
            ] {
                let answer = ask_in(&wide(rows, width), &q, 1_000);
                let f = answer.as_ref().unwrap();
                assert_eq!((f.kept, f.complete), (kept, true), "{rows} {width}");
                assert_eq!(f.rows.len(), if kept { rows } else { 3 });
                passes(&answer);
            }
        }
        // Nobody can send more either.
        let row = vec![Cell::default(); width];
        let mut many = ask_in(
            &wide(most, width),
            &Query {
                keep: true,
                ..all()
            },
            1_000,
        )
        .unwrap();
        many.rows.push(row);
        (many.all, many.matching, many.walked) = [most as u64 + 1; 3].into();
        assert_eq!(many.check(), Err(Error::TooLarge));
    }
}

/// The number of rows is refused before any of them is read, as reading them is what takes the memory.
#[test]
fn too_many_cells_are_refused_before_they_are_read() {
    let one = Table {
        columns: (0..16).map(|_| named("A", None)).collect(),
        rows: vec![vec![Cell::default(); 16]],
    };
    let mut part = parts(&ask(&one, &all())).unwrap().remove(0);
    // Behind it are only the 16 empty cells.
    let at = part.len() - 16 * 3 - 4;
    assert_eq!(part[at..at + 4], [1, 0, 0, 0]);
    let mut says = |rows: u32| {
        part[at..at + 4].copy_from_slice(&rows.to_le_bytes());
        Assembler::new().push(&part).unwrap_err()
    };
    assert_ne!(says(6_250), Error::TooLarge);
    assert_eq!(says(6_251), Error::TooLarge);
}
