use sumi_exchange::find::{CELL, Rows};
use sumi_exchange::semantics::Worth;

use super::*;
use crate::code::tests::k7qd;
use crate::found::tests::{BOOK, asked, find_and_keep, lines, told};

/// So many rows, each with a text of so many bytes and its number.
fn found(rows: usize, bytes: usize) -> Found {
    let column = |name: &str, worth| FoundColumn {
        name: name.into(),
        worth,
    };
    let row = |at: usize| {
        let number = Cell {
            text: at.to_string(),
            amount: Some(at as i64),
        };
        let text = Cell {
            text: "a".repeat(bytes),
            amount: None,
        };
        vec![text, number]
    };
    let count = rows as u64;
    Found {
        all: count,
        matching: count,
        walked: count,
        complete: true,
        columns: vec![
            column("Text", None),
            column("Number", Some(Worth::default())),
        ],
        rows: (0..rows).map(row).collect(),
        kept: true,
        ..Found::default()
    }
}

fn find(kept: &mut Kept, name: &str, rest: &str) -> Outcome {
    kept.find(&asked(name, rest), &k7qd()).unwrap()
}

#[test]
fn twenty_thousand_rows_are_kept_and_no_more() {
    let mut kept = Kept::default();
    assert_eq!(kept.keep(&found(ROWS, 0)).as_deref(), Some("@rows1"));
    assert_eq!(kept.get("@rows1").unwrap().len(), ROWS);
    assert_eq!(kept.keep(&found(ROWS + 1, 0)), None);
    // Neither is a page, nor nothing, nor what makes no sense. The others stay.
    let page = Found {
        kept: false,
        ..found(9, 0)
    };
    let wrong = Found {
        all: 1,
        ..found(9, 0)
    };
    for bad in [page, found(0, 0), wrong] {
        assert_eq!(kept.keep(&bad), None);
    }
    assert!(kept.get("@rows1").is_some());
}

#[test]
fn the_oldest_goes_first() {
    let mut kept = Kept::default();
    for n in 1..=3 {
        assert_eq!(kept.keep(&found(9_000, 0)), Some(format!("@rows{n}")));
    }
    let there = |kept: &Kept| {
        (1..=4)
            .map(|n| kept.get(&format!("@rows{n}")).is_some())
            .collect::<Vec<_>>()
    };
    assert_eq!(there(&kept), [false, true, true, false]);
    // One that is full takes the room of all.
    assert_eq!(kept.keep(&found(ROWS, 0)).as_deref(), Some("@rows4"));
    assert_eq!(there(&kept), [false, false, false, true]);
    // One that is large and old goes, and those after it stay.
    kept.clear();
    for rows in [12_000, 3_000, 3_000, 9_000] {
        kept.keep(&found(rows, 0));
    }
    assert_eq!(there(&kept), [false, true, true, true]);
    // By their bytes too.
    kept.clear();
    assert_eq!(there(&kept), [false; 4]);
    for _ in 0..3 {
        kept.keep(&found(450, 1_000));
    }
    assert_eq!(there(&kept), [false, true, true, false]);

    assert_eq!(
        told(find(&mut kept, "@rows1", "")),
        "Sumi: @rows1 is not kept any more. Make the find again."
    );
    for name in ["@rows9", "@rows0", "@rowsx1", "@rows01"] {
        assert_eq!(
            told(find(&mut kept, name, "")),
            format!("Sumi: {name} is no name of kept rows. There are: @rows2, @rows3.")
        );
    }
    assert_eq!(
        told(find(&mut Kept::default(), "@rows1", "")),
        "Sumi: @rows1 is no name of kept rows. Call find with \"keep\": true first; it gives the name."
    );
    // The table of an app is not looked for here.
    assert_eq!(kept.find(&asked("@tuv1", ""), &k7qd()), None);
}

/// Rows of one text that take exactly so many bytes, with all that is beside them.
fn sized(want: usize) -> Found {
    let mut found = found(want / 1_000, 0);
    found.columns.truncate(1);
    found.rows.iter_mut().for_each(|row| row.truncate(1));
    let size = |found: &Found| bytes(&found.columns, Packed::size_of(1, &found.rows));
    let mut left = want - size(&found);
    for row in &mut found.rows {
        let more = left.min(CELL);
        row[0].text = "a".repeat(more);
        left -= more;
    }
    assert_eq!(size(&found), want);
    found
}

#[test]
fn what_just_fits_is_kept() {
    let names = |kept: &Kept| {
        kept.all
            .iter()
            .map(|rows| rows.name.clone())
            .collect::<Vec<_>>()
    };
    let mut kept = Kept::default();
    assert_eq!(kept.keep(&sized(BYTES + 1)), None);
    assert!(kept.keep(&sized(BYTES)).is_some());
    // Two that fill it together, by their bytes and by their rows. With one more of either the first one goes.
    for (one, two, stay) in [
        (sized(400_000), sized(BYTES - 400_000), true),
        (sized(400_000), sized(BYTES - 399_999), false),
        (found(8_000, 0), found(12_000, 0), true),
        (found(8_000, 0), found(12_001, 0), false),
    ] {
        kept.clear();
        assert!(kept.take(&one).unwrap().gone.is_empty());
        let gone = kept.take(&two).unwrap().gone;
        assert_eq!(gone.is_empty(), stay);
        assert_eq!(names(&kept).len(), if stay { 2 } else { 1 });
    }
    // Many small ones with long titles are not free either.
    kept.clear();
    let mut one = found(1, 0);
    one.columns[0].name = "a".repeat(256);
    for _ in 0..5_000 {
        kept.keep(&one);
    }
    assert!((1_000..2_500).contains(&kept.all.len()), "{kept:?}");
}

/// All that an app can send, as [`Engine`] makes it, has room here.
#[test]
fn the_largest_answer_of_an_engine_fits() {
    struct Long(usize, usize);
    impl find::Rows for Long {
        fn len(&self) -> usize {
            self.0
        }
        fn columns(&self) -> Vec<FoundColumn> {
            let column = |_| FoundColumn {
                name: "n".repeat(find::NAME),
                worth: None,
            };
            (0..16).map(column).collect()
        }
        fn cell(&self, _: usize, _: usize) -> Cell {
            Cell {
                text: "a".repeat(self.1),
                amount: None,
            }
        }
    }
    let mut largest = 0;
    for rows in 60..70 {
        for text in [990, 1_000, 1_010, 1_020] {
            let table = Long(rows, text);
            let query = find::Query {
                table: 1,
                keep: true,
                ..find::Query::default()
            };
            let mut engine = Engine::new(query, &table, &|_| None).unwrap();
            engine.step(&table, usize::MAX).unwrap();
            let found = engine.end();
            assert_eq!(Kept::default().keep(&found).is_some(), found.kept);
            if found.kept {
                largest = largest.max(rows * text * 16);
            }
        }
    }
    assert!(largest > 1_020_000, "{largest}");
}

/// The model hears which rows went, also if they are those that it asked about.
#[test]
fn rows_that_go_are_told() {
    let mut kept = Kept::default();
    for rows in [100, 200, ROWS - 300] {
        kept.keep(&found(rows, 1));
    }
    let outcome = find(&mut kept, "@rows3", r#","group":"Text""#);
    let Outcome::Kept { name, gone, .. } = &outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(
        (name.as_str(), &gone[..]),
        ("@rows4", &["@rows1".to_owned()][..])
    );
    let head = lines(outcome).remove(0);
    assert!(
        head.contains(" Kept as @rows4: 1 row. @rows1 is not kept any more. Rows 1 to 1 of 1:"),
        "{head}"
    );
    // All of 20,000 rows: there is no room beside them.
    kept.clear();
    kept.keep(&found(5, 1));
    kept.keep(&found(ROWS - 5, 1));
    let head = lines(find(&mut kept, "@rows2", r#","keep":true"#)).remove(0);
    assert!(
        head.contains(" Kept as @rows3: 19,995 rows. @rows1, @rows2 are not kept any more. "),
        "{head}"
    );
    assert_eq!(kept.all.len(), 1);
}

const PER_CUSTOMER: &str = r#","group":"Customer","of":"Total""#;

#[test]
fn a_find_in_kept_rows_is_the_same_engine() {
    let mut kept = Kept::default();
    let head = lines(find_and_keep(&BOOK, PER_CUSTOMER, &mut kept)).remove(0);
    assert!(
        head.contains(" Kept as @rows1: 6 rows. Rows 1 to 6 of 6:"),
        "{head}"
    );
    let some = r#","where":[{"column":"sum of Total","test":"above","value":"310,000"}],"sort":"rows","of":"rows""#;
    assert_eq!(
        lines(find(&mut kept, "@rows1", some)),
        [
            r#"6 rows, 3 match, by "rows", smallest first. 3 rows share the first place. Rows 1 to 3 of 3:"#,
            r#""rows" over all 3 rows: sum "3,000", smallest "1,000", largest "1,000""#,
            // A sum of smallest or largest ones would mean nothing.
            r#""sum of Total" over all 3 rows: sum "935,370.50 EUR", smallest "310,118.50 EUR", largest "315,058.50 EUR""#,
            r#"columns: "Customer" (text), "rows" (number), "sum of Total" (amount in EUR), "smallest Total" (amount in EUR), "largest Total" (amount in EUR)"#,
            r#"  "Ink & Co" "1,000" "310,118.50 EUR" "45.00 EUR" "1,310.00 EUR""#,
            r#"  "West Print" "1,000" "315,058.50 EUR" "45.00 EUR" "4,980.00 EUR""#,
            r#"  "Studio Ink" "1,000" "310,193.50 EUR" "45.00 EUR" "1,310.00 EUR""#,
        ]
    );
    // It can be kept again, and what it came from stays.
    let again = lines(find(
        &mut kept,
        "@rows1",
        r#","first":2,"skip":1,"keep":true"#,
    ));
    let head = "6 rows, all match, as they were kept. Kept as @rows2: 6 rows. Rows 2 to 3 of 6:";
    assert_eq!(again[0], head);
    assert!(again[3].starts_with("  \"West Print\""), "{again:?}");
    assert_eq!(again.len(), 5);
    assert_eq!(kept.get("@rows1").unwrap().len(), 6);
    // A wrong column is told as in a table.
    let wrong = told(find(&mut kept, "@rows1", r#","sort":"Total""#));
    assert!(wrong.starts_with("Sumi: There is no column \"Total\" to sort by. There are: "));
}

#[test]
fn rows_are_kept_only_if_the_model_asks() {
    let mut kept = Kept::default();
    let ask = |rest: &str, kept: &mut Kept| lines(find_and_keep(&BOOK, rest, kept)).remove(0);
    assert!(!ask("", &mut kept).to_lowercase().contains("kept"));
    let all = ask(r#","keep":true"#, &mut kept);
    assert_eq!(
        all,
        "5,000 rows, all match, as in the app. Kept as @rows1: 5,000 rows. Rows 1 to 10 of 5,000:"
    );
    let none = ask(
        r#","keep":true,"where":[{"column":"Customer","test":"is","value":"x"}]"#,
        &mut kept,
    );
    assert_eq!(none, "5,000 rows, 0 match, as in the app. No rows to show.");
}

#[test]
fn rows_that_are_too_many_to_keep_are_told() {
    // Such an answer comes with the page only.
    let table = Table::of_kept(&found(1, 0).columns);
    let page = Found {
        all: 30_000,
        matching: 30_000,
        walked: 30_000,
        kept: false,
        totals: vec![find::Total {
            column: 1,
            sum: Some(45),
            smallest: 0,
            largest: 9,
            unknown: 29_990,
        }],
        ..found(10, 0)
    };
    let asked = asked("@rows1", r#","keep":true"#);
    let mut kept = Kept::default();
    let told = lines(table.found(&asked, 1, Ok(page), &k7qd(), &mut kept)).remove(0);
    assert!(
        told.ends_with(
            " They are not kept: at most 20,000 rows, 100,000 cells and 1 MiB can be. Rows 1 to 10 of 30,000:"
        ),
        "{told}"
    );
    assert_eq!(format!("{kept:?}"), "Kept(0)");

    // If the time was over there is another reason.
    let some = Found {
        all: 30_000,
        complete: false,
        kept: false,
        ..found(10, 0)
    };
    let told = lines(table.found(&asked, 1, Ok(some), &k7qd(), &mut kept)).remove(0);
    assert!(
        told.ends_with(" Tell the user that. Nothing is kept. Rows 1 to 10 of 10:"),
        "{told}"
    );
}

#[test]
fn debug_shows_no_row() {
    let mut kept = Kept::default();
    kept.keep(&found(3, 9));
    assert_eq!(format!("{kept:?}"), "Kept(1)");
    assert_eq!(format!("{:?}", kept.get("@rows1").unwrap()), "KeptRows(3)");
}

#[test]
fn forgotten_rows_can_be_found_no_more() {
    let mut kept = Kept::default();
    for _ in 0..3 {
        kept.keep(&found(9, 0)).unwrap();
    }
    kept.forget("@rows2");
    kept.forget("@rows7");
    let gone = "Sumi: @rows2 is not kept any more. Make the find again.";
    assert_eq!(find(&mut kept, "@rows2", ""), Outcome::Bad(gone.into()));
    for name in ["@rows1", "@rows3"] {
        assert_eq!(kept.get(name).unwrap().len(), 9);
    }
    // Its name is not given again, and there is room for others.
    assert_eq!(kept.keep(&found(9, 0)).as_deref(), Some("@rows4"));
}
