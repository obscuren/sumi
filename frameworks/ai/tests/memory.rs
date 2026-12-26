//! How much memory kept rows take, and a `find` in them. An app has 22 MiB for all it does.
//!
//! It is one test in a program of its own, as all of its memory is counted.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use sumi_ai::{Call, Code, FindRequest, Kept, Names, Outcome, Request, Tables, Target, Tools};
use sumi_exchange::find::{
    Assembler, By, Cell, Engine, Found, FoundColumn, Query, ROWS, Rows, Total, parts,
};
use sumi_exchange::semantics::{Node, Role, Snapshot, Spot, Surface, Worth};

const MIB: usize = 1024 * 1024;
/// Half of what Kokoro has. Its window and its conversation need the rest.
const HALF: usize = 11 * MIB;
const TABLE: u64 = 900;

/// Counts what is taken now, and the most since [`peak`] was set back.
struct Counting;
static NOW: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

/// With what an allocator needs for itself.
fn whole(size: usize) -> usize {
    size.next_multiple_of(16) + 16
}

// SAFETY: `System` does all of it, with what it was given.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let now = NOW.fetch_add(whole(layout.size()), Relaxed) + whole(layout.size());
        PEAK.fetch_max(now, Relaxed);
        // SAFETY: the caller keeps the rules of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        NOW.fetch_sub(whole(layout.size()), Relaxed);
        // SAFETY: the caller keeps the rules of `dealloc`, and `at` is from `System`.
        unsafe { System.dealloc(at, layout) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;

/// What `run` takes at its peak, and what is left of it afterwards.
fn measure<T>(run: impl FnOnce() -> T) -> (T, usize, usize) {
    let before = NOW.load(Relaxed);
    PEAK.store(before, Relaxed);
    let made = run();
    let left = NOW.load(Relaxed).saturating_sub(before);
    (made, PEAK.load(Relaxed) - before, left)
}

/// So many rows with so many cells each. The first one is this text with the number of the row, and the others are
/// amounts, or empty.
fn found(rows: usize, width: usize, text: &str, has_amounts: bool) -> Found {
    let column = |at: usize| FoundColumn {
        name: format!("c{at}"),
        worth: (at > 0).then(|| Worth {
            digits: 2,
            unit: "EUR".into(),
        }),
    };
    let cell = |row: usize, at: usize| match (at, has_amounts) {
        (0, _) if text.is_empty() => Cell::default(),
        (0, _) => Cell {
            text: format!("{text}{row:05}"),
            amount: None,
        },
        (_, true) => Cell {
            text: "1".into(),
            amount: Some(1),
        },
        _ => Cell::default(),
    };
    let row = |row: usize| (0..width).map(|at| cell(row, at)).collect();
    Found {
        all: rows as u64,
        matching: rows as u64,
        walked: rows as u64,
        complete: true,
        columns: (0..width).map(column).collect(),
        rows: (0..rows).map(row).collect(),
        kept: true,
        ..Found::default()
    }
}

fn ask(name: &str, rest: &str) -> FindRequest {
    let call = Call {
        number: 1,
        name: "find".into(),
        arguments: format!(r#"{{"in":"{name}"{rest}}}"#),
    };
    match Request::read(Tools::FIND, &call) {
        Ok(Request::Find(find)) => find,
        other => panic!("{other:?}"),
    }
}

/// A window with a table that has these columns.
fn window(columns: &[FoundColumn], rows: usize) -> Snapshot {
    let surface = Surface {
        session: 1,
        generation: 1,
        window: 1,
    };
    let mut snapshot = Snapshot::new(surface, 1);
    let mut table = Node::new(TABLE, Some(1), Role::Table);
    table.label = "Orders".into();
    table.rows = Some(rows as u64);
    snapshot.nodes = vec![Node::new(1, None, Role::Group), table];
    for (column, id) in columns.iter().zip(TABLE + 1..) {
        let mut header = Node::new(id, Some(TABLE), Role::Header);
        header.label = column.name.clone();
        header.worth = column.worth.clone();
        snapshot.nodes.push(header);
    }
    snapshot.check().unwrap();
    snapshot
}

/// The largest answers that can come, while as much is kept as can be: from the first part of the answer to the text
/// for the model.
fn an_answer_beside_a_full_set_fits(code: &Code) {
    let full = found(ROWS, 1, &"x".repeat(40), false);
    for (rows, width) in [(ROWS, 5), (7_142, 14), (6_250, 16)] {
        let mut found = found(rows, width, "", false);
        found
            .rows
            .iter_mut()
            .flatten()
            .for_each(|cell| cell.text = "a".into());
        for total in 1..width as u16 {
            found.totals.push(Total {
                column: total,
                sum: None,
                smallest: 0,
                largest: 0,
                unknown: rows as u64,
            });
        }
        let window = window(&found.columns, rows);
        let sent = parts(&Ok(found)).unwrap();
        let mut names = Names::begin(&["why?"], &mut || *b"abc").unwrap();
        let mut tables = Tables::default();
        tables.seen(0, &window);
        let spot = Spot {
            node: TABLE,
            key: None,
        };
        let name = names.name(Target { window: 0, spot });
        let asked = ask(&name, r#","keep":true"#);
        let mut kept = Kept::default();
        let (outcome, peak, left) = measure(|| {
            kept.keep(&full).unwrap();
            let mut whole = Assembler::new();
            let mut answers = sent.iter().filter_map(|part| whole.push(part).unwrap());
            let answer = answers.next().unwrap();
            tables.found(&asked, answer, &names, code, &mut kept)
        });
        let Outcome::Kept { gone, .. } = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(gone, ["@rows1"]);
        assert!(peak <= HALF, "{rows} x {width}: {peak}");
        assert!(left <= MIB + MIB / 64, "{left}");
        println!("{rows} x {width}: {peak}, and {left} stay");
    }
}

/// A window can have many more bytes in a column than the app has memory. Only the cells asked for are made.
fn sorting_a_virtual_column_fits() {
    struct Long;
    impl Rows for Long {
        fn len(&self) -> usize {
            ROWS
        }
        fn columns(&self) -> Vec<FoundColumn> {
            vec![FoundColumn::default()]
        }
        fn cell(&self, _: usize, _: usize) -> Cell {
            // 1,024 bytes in the column, 1,536 when sorted.
            Cell {
                text: "İ".repeat(512),
                amount: None,
            }
        }
    }
    for (keep, skip) in [(true, 0), (true, ROWS - 1), (false, ROWS - 1)] {
        let query = Query {
            table: TABLE,
            sort: Some((By::Column(TABLE + 1), false)),
            first: 1,
            skip: skip as u32,
            keep,
            ..Query::default()
        };
        let (found, peak, _) = measure(|| {
            let mut engine = Engine::new(query.clone(), &Long, &|_| Some(0)).unwrap();
            while !engine.step(&Long, 64).unwrap() {}
            engine.end()
        });
        println!("sorting long texts, keep {keep}, skip {skip}: {peak}");
        assert!(peak <= 4 * MIB, "{peak}");
        found.check().unwrap();
        found.answers(&query).unwrap();
        assert!(!found.kept);
        if skip == 0 {
            assert!(found.complete);
            assert_eq!(found.rows[0][0], Long.cell(0, 0));
            assert_eq!(found.shares_first, ROWS as u64);
        } else {
            assert!(!found.complete && found.rows.is_empty() && found.walked < found.all);
        }
    }
}

#[test]
fn kept_rows_take_what_is_counted_and_a_find_in_them_little_more() {
    sorting_a_virtual_column_fits();
    let code = Code::kept("K7QD").unwrap();
    an_answer_beside_a_full_set_fits(&code);
    // What has too many cells is not kept at all.
    let mut kept = Kept::default();
    assert_eq!(kept.keep(&found(ROWS, 14, "", false)), None);
    let long = "x".repeat(40);
    let sets = [
        // Each cell by itself would take 40 bytes and more.
        ("empty", found(7_142, 14, "", false)),
        ("one letter", found(7_142, 14, "a", false)),
        ("five columns", found(ROWS, 5, "a", false)),
        ("one column", found(ROWS, 1, &long, false)),
        ("two with a long one", found(ROWS, 2, &long[..30], true)),
        ("long", found(1_000, 1, &"x".repeat(1_000), false)),
    ];
    for (what, found) in &sets {
        let mut kept = Kept::default();
        let (name, peak, left) = measure(|| kept.keep(found));
        assert!(name.is_some(), "{what}");
        assert!(left <= MIB + MIB / 64, "{what}: {left} are kept");
        // The new ones are made only when the old ones are gone.
        let whole = NOW.load(Relaxed) - left;
        PEAK.store(whole, Relaxed);
        kept.keep(found);
        let again = PEAK.load(Relaxed) - whole;
        assert!(peak.max(again) <= MIB + MIB / 8, "{what}: {peak}, {again}");

        for rest in [
            r#","keep":true,"first":50"#,
            r#","keep":true,"sort":"c0""#,
            r#","group":"c0","sort":"c0""#,
            r#","group":"c0","of":"c1","sort":"sum","down":true"#,
        ] {
            if rest.contains("c1") && found.columns.len() < 2 {
                continue;
            }
            let mut kept = Kept::default();
            let asked = ask("@rows1", rest);
            let (_, _, own) = measure(|| kept.keep(found));
            let (outcome, more, _) = measure(|| kept.find(&asked, &code).unwrap());
            assert!(!matches!(outcome, Outcome::Silent(_)));
            assert!(own + more <= 7 * MIB / 2, "{what} {rest}: {own} and {more}");
        }
    }
}
