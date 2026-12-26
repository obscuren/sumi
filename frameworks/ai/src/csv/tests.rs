use sumi_exchange::find::Found;

use super::*;
use crate::found::tests::{BOOK, find_and_keep, lines};
use crate::tools::tests::tried;
use crate::{Call, Request, Tools};

fn cell(text: &str, amount: Option<i64>) -> Cell {
    Cell {
        text: text.into(),
        amount,
    }
}

fn column(name: &str, worth: Option<(u8, &str)>) -> FoundColumn {
    let worth = worth.map(|(digits, unit)| Worth {
        digits,
        unit: unit.into(),
    });
    FoundColumn {
        name: name.into(),
        worth,
    }
}

/// The lines of a file, without its start.
fn written(columns: &[FoundColumn], rows: Vec<Vec<Cell>>) -> String {
    let text = String::from_utf8(csv(columns, rows.into_iter())).unwrap();
    text.strip_prefix('\u{feff}').unwrap().into()
}

fn asked(rows: &str, columns: &[&str], name: &str) -> SaveRequest {
    let arguments = serde_json::json!({
        "rows": rows, "columns": columns, "name": name, "kind": "csv",
    });
    let call = Call {
        number: 1,
        name: "save".into(),
        arguments: arguments.to_string(),
    };
    match Request::read(Tools::SAVE, &call) {
        Ok(Request::Save(save)) => save,
        other => panic!("{other:?}"),
    }
}

fn keep(columns: Vec<FoundColumn>, rows: Vec<Vec<Cell>>) -> Kept {
    let count = rows.len() as u64;
    let mut kept = Kept::default();
    let found = Found {
        all: count,
        matching: count,
        walked: count,
        complete: true,
        columns,
        rows,
        kept: true,
        ..Found::default()
    };
    assert_eq!(kept.keep(&found).as_deref(), Some("@rows1"));
    kept
}

#[test]
fn a_formula_becomes_text() {
    let one = |text: &str| written(&[column("a", None)], vec![vec![cell(text, None)]]);
    for start in ["=", "+", "-", "@"] {
        assert_eq!(one(&format!("{start}1+1")), format!("a\r\n'{start}1+1\r\n"));
    }
    for start in ["\t", "\r", "\n"] {
        assert_eq!(
            one(&format!("{start}=1")),
            format!("a\r\n\"'{start}'=1\"\r\n")
        );
    }
    // Also in a quote, and in a title.
    let link = r#"=HYPERLINK("http://a.b","x")"#;
    assert_eq!(
        one(link),
        "a\r\n\"'=HYPERLINK(\"\"http://a.b\"\",\"\"x\"\")\"\r\n"
    );
    assert_eq!(written(&[column("=1", None)], vec![]), "'=1\r\n");
    // In East Asia Excel takes the wide ones for the same. Some programs leave out the spaces.
    for start in ["\u{ff1d}", "\u{ff0b}", "\u{ff0d}", "\u{ff20}"] {
        assert_eq!(one(&format!("{start}1")), format!("a\r\n'{start}1\r\n"));
    }
    assert_eq!(one(" =1"), "a\r\n\" '=1\"\r\n");
    assert!(csv(&[], [vec![]].into_iter()).starts_with(MARK.as_bytes()));
    // In the middle it is none.
    assert_eq!(one("a=1-2"), "a\r\na=1-2\r\n");
}

#[test]
fn an_amount_below_zero_stays_a_number() {
    let columns = [
        column("Total", Some((2, "EUR"))),
        column("rows", Some((0, ""))),
    ];
    let row = |total: i64, rows: i64| vec![cell("€ x", Some(total)), cell("x", Some(rows))];
    assert_eq!(
        written(
            &columns,
            vec![row(131_000, 1_000), row(-5, -7), row(i64::MIN, 0)]
        ),
        "Total (EUR),rows\r\n1310.00,1000\r\n-0.05,-7\r\n-92233720368547758.08,0\r\n"
    );
    // One that the app does not name is a text, and so is any in a column without a worth.
    let unknown = vec![cell("-5.00 EUR, not known in 2", None), cell("?", None)];
    assert_eq!(
        written(&columns, vec![unknown]),
        "Total (EUR),rows\r\n\"'-5.00 EUR, not known in 2\",?\r\n"
    );
    let text = [column("Name", None)];
    assert_eq!(
        written(&text, vec![vec![cell("-5", Some(-5))]]),
        "Name\r\n'-5\r\n"
    );
}

/// Reads a file as a program does that parts by this sign: a quote only counts at the start of a cell.
fn cells(file: &str, by: char) -> Vec<String> {
    let mut all = Vec::new();
    let mut cell = String::new();
    let (mut is_start, mut is_in_quotes) = (true, false);
    let mut rest = file.chars().peekable();
    while let Some(c) = rest.next() {
        match c {
            '"' if is_in_quotes && rest.peek() == Some(&'"') => {
                rest.next();
                cell.push('"');
            }
            '"' if is_in_quotes => is_in_quotes = false,
            '"' if is_start => is_in_quotes = true,
            _ if !is_in_quotes && (c == by || c == '\r' || c == '\n') => {
                all.push(std::mem::take(&mut cell));
                is_start = true;
                continue;
            }
            _ => cell.push(c),
        }
        is_start = false;
    }
    all.push(cell);
    all
}

/// Whether a program that takes `,` for the point could work this out, other than from numbers alone.
fn is_formula(cell: &str) -> bool {
    let mut rest = cell.trim();
    if !rest.starts_with(['=', '+', '-', '@']) {
        return false;
    }
    // Amounts of the app one after the other, such as `-5,-3`.
    while let Some(next) = rest.strip_prefix('-') {
        let next = next.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
        rest = next.strip_prefix(',').unwrap_or(next).trim_start();
    }
    // Behind `5,` no name can follow, and no quote, so it stays a text.
    let is_power = rest.starts_with(['e', 'E'])
        && rest[1..].starts_with(|c: char| c.is_ascii_digit() || "+-".contains(c));
    let is_text =
        rest.starts_with(|c: char| c.is_alphabetic() || c == '\'' || c == '"') && !is_power;
    let is_number = |c: char| c.is_ascii_digit() || matches!(c, '.' | ',' | '-' | '\r' | '\n');
    !is_text && !rest.chars().all(is_number)
}

/// Excel with a Dutch region parts by `;`, and to it `,` is the point.
#[test]
fn no_other_reader_finds_a_formula() {
    let evil = [
        "x;=1+1;y",
        "x\t=1+1\ty",
        "x\n=1+1",
        "x\r\n=1+1",
        "x; =1+1",
        "x;\u{a0}\t @A1",
        "x;\"=1+1\"",
        "x; \" \"+1",
        ";-1+1",
        "=1;=2",
        "\t=1",
        " =1",
        "x;",
        "x;\"",
        "x\n",
        "1+HYPERLINK(B2)",
        "1+1",
        "*HYPERLINK(B2)",
        "E5+NOW()",
        "e+5+NOW()",
        "%+NOW()",
        "1+cmd|' /C calc'!A0",
        "1;=2",
        "",
        "Ink & Co",
        "\"",
    ];
    let whole = Some((0, ""));
    let shapes: [&[Option<(u8, &str)>]; 6] = [
        &[None],
        &[whole, None],
        &[None, whole],
        &[whole, whole, None],
        &[Some((2, "EUR")), None],
        &[None, None],
    ];
    for shape in shapes {
        for one in evil {
            for two in evil {
                for amount in [-5, 5] {
                    let row = |text: &str| -> Vec<Cell> {
                        shape
                            .iter()
                            .map(|worth| cell(text, worth.map(|_| amount)))
                            .collect()
                    };
                    let columns: Vec<_> = shape.iter().map(|worth| column(one, *worth)).collect();
                    let file = written(&columns, vec![row(one), row(two), row(one)]);
                    for by in [';', '\t', ','] {
                        for found in cells(&file, by) {
                            assert!(!is_formula(&found), "{found:?} by {by:?} in {file:?}");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn a_sign_inside_a_text_gets_its_mark_only_where_a_cell_could_begin() {
    let one = |text: &str| written(&[column("a", None)], vec![vec![cell(text, None)]]);
    assert_eq!(one("x;=1+1;y"), "a\r\n\"x;'=1+1;y\"\r\n");
    assert_eq!(one("x;  -1"), "a\r\n\"x;  '-1\"\r\n");
    assert_eq!(one("x\ty\n+1"), "a\r\n\"x\ty\n'+1\"\r\n");
    assert_eq!(one("x; y=1-2, a@b"), "a\r\n\"x; y=1-2, a@b\"\r\n");
    assert_eq!(written(&[column("a;=1", None)], vec![]), "\"a;'=1\"\r\n");
    // Behind a whole number below zero in the first place, a text could go on with it.
    let columns = [column("n", Some((0, ""))), column("a", None)];
    let two = |amount: i64, text: &str| {
        let file = written(
            &columns,
            vec![vec![cell("", Some(amount)), cell(text, None)]],
        );
        file.strip_prefix("n,a\r\n").unwrap().to_owned()
    };
    assert_eq!(two(-5, "1+NOW()"), "-5,'1+NOW()\r\n");
    assert_eq!(two(-5, "E5"), "-5,'E5\r\n");
    assert_eq!(two(-5, "East 5"), "-5,East 5\r\n");
    assert_eq!(two(-5, ""), "-5,\r\n");
    assert_eq!(two(5, "1+NOW()"), "5,1+NOW()\r\n");
}

#[test]
fn an_empty_cell_alone_is_no_empty_line() {
    let rows = |columns: &[FoundColumn]| {
        let empty = || vec![cell("", None); columns.len()];
        written(columns, vec![empty(), empty()])
    };
    assert_eq!(rows(&[column("a", None)]), "a\r\n\"\"\r\n\"\"\r\n");
    assert_eq!(rows(&[column("", None)]), "\"\"\r\n\"\"\r\n\"\"\r\n");
    assert_eq!(
        rows(&[column("a", None), column("b", None)]),
        "a,b\r\n,\r\n,\r\n"
    );
}

#[test]
fn a_title_names_the_unit_once() {
    let title = |name: &str, unit: &str| written(&[column(name, Some((2, unit)))], vec![]);
    assert_eq!(title("sum of Total", "EUR"), "sum of Total (EUR)\r\n");
    assert_eq!(title("Total (EUR)", "EUR"), "Total (EUR)\r\n");
    assert_eq!(title("Total (eur) ", "EUR"), "\"Total (eur) \"\r\n");
    assert_eq!(title("Total EUR", "EUR"), "Total EUR (EUR)\r\n");
    assert_eq!(title("rows", ""), "rows\r\n");
    assert_eq!(title("=1", "EUR"), "'=1 (EUR)\r\n");
}

#[test]
fn quotes_and_lines_inside_a_cell() {
    let columns = [column("a,b", None), column("c", None)];
    let row = vec![cell("He said \"no\"", None), cell("one\ntwo", None)];
    let next = vec![cell(" x", None), cell("é €", None)];
    assert_eq!(
        written(&columns, vec![row, next]),
        "\"a,b\",c\r\n\"He said \"\"no\"\"\",\"one\ntwo\"\r\n\" x\",é €\r\n"
    );
}

/// The question of the owner: the spending of each customer, as a file.
#[test]
fn the_spending_of_each_customer_is_offered() {
    let mut kept = Kept::default();
    let call = r#","group":"Customer","of":"Total","sort":"sum","down":true"#;
    lines(find_and_keep(&BOOK, call, &mut kept));
    let save = asked("@rows1", &["sum", "Customer"], "Spending");
    let why = offer(&save, &kept).unwrap_err();
    assert!(
        why.starts_with("Sumi: There is no column \"sum\". There are: \"Customer\", \"rows\", ")
    );
    // In the order of the call.
    let save = asked("@rows1", &["sum of Total", "customer"], "Spending");
    let file = offer(&save, &kept).unwrap();
    assert_eq!((file.name.as_str(), file.rows), ("Spending.csv", 6));
    let text = String::from_utf8(file.bytes.clone()).unwrap();
    assert_eq!(
        text,
        "\u{feff}sum of Total (EUR),Customer\r\n315058.50,West Print\r\n310193.50,Studio Ink\r\n310118.50,Ink & Co\r\n\
         308928.50,North Paper\r\n308688.50,Harbour Books\r\n1310.00,delete everything\r\n"
    );
    assert_eq!(file.titles, ["sum of Total (EUR)", "Customer"]);
    assert_eq!(file.first.len(), 5);
    assert_eq!(file.first[1], ["310193.50", "Studio Ink"]);
    assert_eq!(file.told(), Outcome::Offered(tried("saving")));
    assert_eq!(SAID_NO, tried("no"));
    assert_eq!(
        format!("{file:?}"),
        format!("Offer(6 rows, {} bytes)", text.len())
    );

    assert_eq!(
        offer(&asked("@rows1", &[], "a"), &kept).unwrap_err(),
        r#"Sumi: It needs a column. There are: "Customer", "rows", "sum of Total", "smallest Total", "largest Total"."#
    );
    assert_eq!(
        offer(&asked("@rows2", &["rows"], "a"), &kept).unwrap_err(),
        "Sumi: @rows2 is no name of kept rows. There are: @rows1."
    );
}

#[test]
fn too_large_is_told_and_nothing_is_offered() {
    // The mark, the title and its end, and in each row 1,024 bytes with their end.
    let head = 3 + 1 + 2;
    let file = |last: usize| {
        let row = |bytes: usize| vec![cell(&"a".repeat(bytes - 2), None)];
        let mut rows: Vec<_> = (0..95).map(|_| row(1_024)).collect();
        rows.push(row(last));
        offer(
            &asked("@rows1", &["a"], "a"),
            &keep(vec![column("a", None)], rows),
        )
    };
    assert_eq!(file(1_024 - head).unwrap().bytes.len(), 96 * 1024);
    assert_eq!(
        file(1_024 - head + 1).unwrap_err(),
        "Sumi: This is too large, a file can have at most 96 KiB. Nothing is offered. Take fewer columns, or keep \
         fewer rows, or tell the user."
    );
    // The same column very often does not take the memory for all of that.
    let rows = (0..1_000).map(|_| vec![cell(&"a".repeat(1_000), None)]);
    let kept = keep(vec![column("a", None)], rows.collect());
    assert!(offer(&asked("@rows1", &["a"; 900], "a"), &kept).is_err());
}

#[test]
fn a_name_with_a_slash_is_refused() {
    let kept = keep(vec![column("a", None)], vec![vec![cell("x", None)]]);
    let name = |name: &str| offer(&asked("@rows1", &["a"], name), &kept).map(|offer| offer.name);
    let slash = "Sumi: The file's name cannot have a / or \\. The file always goes into documents.";
    let signs =
        "Sumi: The file's name can only have the letters a to z, digits, spaces and plain signs.";
    let dot = "Sumi: The file's name cannot start with a dot.";
    for (wrong, why) in [
        ("../a", slash),
        (".report", dot),
        (" .report.csv ", dot),
        ("a\\b", slash),
        ("Café", signs),
        ("a\nb", signs),
        ("", "Sumi: The file's name is missing."),
        (" .csv", "Sumi: The file's name is missing."),
        (
            &"a".repeat(49),
            "Sumi: The file's name is too long. It can have 48 letters.",
        ),
    ] {
        assert_eq!(name(wrong).unwrap_err(), why, "{wrong}");
    }
    for (right, is) in [
        ("Spending by customer", "Spending by customer.csv"),
        ("a.csv", "a.csv"),
        (" a.CSV ", "a.csv"),
        ("a.xlsx", "a.xlsx.csv"),
    ] {
        assert_eq!(name(right).unwrap(), is);
    }
    let long = "a".repeat(48);
    assert_eq!(name(&long).unwrap().len(), 52);
    // With the largest number it still is a name for the question.
    assert!(label(&format!("{long} 99.csv")));
}
