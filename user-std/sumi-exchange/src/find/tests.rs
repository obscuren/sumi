use super::*;
use crate::semantics::{PART, TOTAL};
mod walks;

/// xorshift64*: deterministic, so a failure can be seen again.
struct Dice(u64);
impl Dice {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn roll(&mut self, sides: u64) -> u64 {
        self.next() % sides
    }
    fn chance(&mut self, of: u64) -> bool {
        self.roll(of) == 0
    }
}
fn euros() -> Worth {
    Worth {
        digits: 2,
        unit: "EUR".into(),
    }
}
fn cell(text: &str, amount: Option<i64>) -> Cell {
    Cell {
        text: text.into(),
        amount,
    }
}
fn named(name: &str, worth: Option<Worth>) -> FoundColumn {
    FoundColumn {
        name: name.into(),
        worth,
    }
}
/// Two of three rows, by the largest total.
fn found() -> Found {
    Found {
        all: 9,
        matching: 3,
        shares_first: 1,
        unknown: 2,
        walked: 9,
        complete: true,
        columns: vec![named("Customer", None), named("Total", Some(euros()))],
        totals: vec![Total {
            column: 1,
            sum: Some(700),
            smallest: 200,
            largest: 500,
            unknown: 1,
        }],
        rows: vec![
            vec![cell("Ink & Co", None), cell("€ 5.00", Some(500))],
            vec![cell("Café", None), cell("€ 2.00", Some(200))],
        ],
        kept: false,
    }
}
fn query() -> Query {
    Query {
        table: 6,
        filters: vec![
            Filter {
                column: 8,
                test: Test::Contains,
                value: Value::Text("ink".into()),
            },
            Filter {
                column: 9,
                test: Test::Above,
                value: Value::Amount(-20_000, euros()),
            },
        ],
        sort: Some((By::Column(9), true)),
        group: None,
        first: 10,
        skip: 20,
        keep: true,
    }
}
fn read(parts: &[Vec<u8>]) -> Result<Option<Answer>> {
    let mut a = Assembler::new();
    let mut last = None;
    for part in parts {
        assert!(last.is_none());
        last = a.push(part)?
    }
    Ok(last)
}
/// Both sides take it, and it stays the same.
fn passes(answer: &Answer) {
    let parts = parts(answer).unwrap();
    assert_eq!(read(&parts), Ok(Some(answer.clone())));
}
/// Neither the writer takes it nor a reader what a writer without the check would send.
fn refused(f: Found) {
    let why = f.check().expect_err("it was accepted");
    assert_eq!(parts(&Ok(f)), Err(why));
}
fn written(q: &Query) -> Vec<u8> {
    let mut b = Vec::new();
    q.write(&mut b).unwrap();
    b
}

#[test]
fn a_question_decodes_back() {
    let sorts = [
        None,
        Some((By::Column(9), false)),
        Some((By::Column(9), true)),
        Some((By::Rows, true)),
        Some((By::Sum, false)),
        Some((By::Smallest, true)),
        Some((By::Largest, true)),
    ];
    for sort in sorts {
        for group in [None, Some((8, None)), Some((8, Some(9)))] {
            let q = Query {
                sort,
                group,
                ..query()
            };
            let of = group.is_some_and(|(_, of)| of.is_some());
            let good = match sort {
                None | Some((By::Column(_), _)) => true,
                Some((By::Rows, _)) => group.is_some(),
                _ => of,
            };
            assert_eq!(q.check().is_ok(), good, "{q:?}");
            if !good {
                assert!(q.write(&mut Vec::new()).is_err());
                continue;
            }
            let b = written(&q);
            assert_eq!(Query::read(&mut &b[..]).as_ref(), Ok(&q));
            for i in 0..b.len() {
                assert!(Query::read(&mut &b[..i]).is_err());
            }
        }
    }
    for test in Test::ALL {
        let mut q = query();
        q.filters[0].test = test;
        assert_eq!(Query::read(&mut &written(&q)[..]), Ok(q));
    }
}
#[test]
fn a_question_that_breaks_a_rule_is_refused() {
    type Change = fn(&mut Query);
    let bad: [(Change, Error); 14] = [
        (|q| q.table = 0, Error::Invalid),
        (|q| q.filters[1].column = 0, Error::Invalid),
        (
            |q| {
                let digits = 7;
                let unit = String::new();
                q.filters[1].value = Value::Amount(1, Worth { digits, unit })
            },
            Error::Invalid,
        ),
        (|q| q.sort = Some((By::Column(0), true)), Error::Invalid),
        (|q| q.group = Some((0, None)), Error::Invalid),
        (|q| q.group = Some((8, Some(0))), Error::Invalid),
        (|q| q.sort = Some((By::Rows, true)), Error::Invalid),
        (
            |q| q.filters[0].value = Value::Amount(1, euros()),
            Error::Invalid,
        ),
        (
            |q| q.filters = vec![q.filters[1].clone(); 5],
            Error::TooLarge,
        ),
        (
            |q| q.filters[0].value = Value::Text("x".repeat(257)),
            Error::TooLarge,
        ),
        (|q| q.first = 51, Error::TooLarge),
        (|q| q.skip = 19_991, Error::TooLarge),
        (|q| q.skip = u32::MAX, Error::TooLarge),
        (
            |q| (q.sort, q.group) = (Some((By::Sum, true)), Some((8, None))),
            Error::Invalid,
        ),
    ];
    for (i, (change, why)) in bad.into_iter().enumerate() {
        let mut q = query();
        change(&mut q);
        assert_eq!(q.check(), Err(why), "{i}");
        assert_eq!(q.write(&mut Vec::new()), Err(why), "{i}");
    }
    let good: [Change; 5] = [
        |q| q.skip = 19_990,
        // Without a sort, or with groups, nothing before the page is held.
        |q| (q.sort, q.skip) = (None, u32::MAX),
        |q| (q.group, q.sort, q.skip) = (Some((8, None)), None, u32::MAX),
        |q| q.filters = vec![q.filters[1].clone(); 4],
        |q| q.filters[0].value = Value::Text("x".repeat(256)),
    ];
    for change in good {
        let mut q = query();
        change(&mut q);
        assert_eq!(Query::read(&mut &written(&q)[..]), Ok(q));
    }
    // What nobody here would write: each byte of a good one, changed.
    let b = written(&query());
    for at in 0..b.len() {
        for value in [0, 1, 6, 7, 255] {
            let mut b = b.clone();
            b[at] = value;
            if let Ok(q) = Query::read(&mut &b[..]) {
                assert_eq!(q.check(), Ok(()));
                assert_eq!(written(&q), b, "{at} {value}");
            }
        }
    }
}
#[test]
fn an_answer_decodes_back() {
    passes(&Ok(found()));
    passes(&Ok(Found::default()));
    for why in [
        Refused::NoTable,
        Refused::NoColumn(0),
        Refused::NoColumn(7),
        Refused::NoWorth(8),
        Refused::Letters(u64::MAX),
        Refused::TooManyGroups,
        Refused::Private,
        Refused::Changed,
    ] {
        passes(&Err(why));
    }
    let mut largest = found();
    largest.totals[0] = Total {
        column: 1,
        sum: Some(i128::from(i64::MIN) * 3),
        smallest: i64::MIN,
        largest: i64::MAX,
        unknown: 0,
    };
    passes(&Ok(largest));
    let part = parts(&Ok(found())).unwrap().remove(0);
    for i in 0..part.len() {
        assert!(Assembler::new().push(&part[..i]).is_err());
    }
    let mut more = part;
    more.push(0);
    assert!(Assembler::new().push(&more).is_err());
}
#[test]
fn an_answer_that_makes_no_sense_is_refused() {
    type Change = fn(&mut Found);
    let bad: [Change; 26] = [
        |f| f.unknown = 7,
        |f| f.unknown = u64::MAX,
        |f| f.walked = 10,
        |f| f.matching = 10,
        |f| f.shares_first = 4,
        |f| f.matching = 1,
        |f| f.walked = 8,
        // Half a walk has no largest, no sum and nothing to keep.
        |f| (f.complete, f.shares_first) = (false, 0),
        |f| (f.complete, f.totals) = (false, vec![]),
        |f| (f.complete, f.shares_first, f.totals, f.kept) = (false, 0, vec![], true),
        |f| f.totals[0].column = 0,
        |f| f.totals[0].column = 2,
        |f| f.totals = vec![f.totals[0]; 2],
        |f| f.totals[0].unknown = 4,
        |f| f.totals[0].sum = None,
        |f| f.totals[0].unknown = 3,
        |f| f.totals[0].sum = Some(1001),
        |f| f.totals[0].sum = Some(399),
        |f| f.totals[0].smallest = 501,
        |f| f.rows[0].truncate(1),
        |f| f.rows[0].push(Cell::default()),
        |f| f.rows[0][0].amount = Some(1),
        |f| f.rows[0][0].text = "x".repeat(CELL + 1),
        |f| f.columns[0].name = "x".repeat(NAME + 10),
        |f| {
            f.columns[1].worth = Some(Worth {
                digits: 7,
                unit: String::new(),
            })
        },
        |f| f.columns = vec![f.columns[0].clone(); 17],
    ];
    for (i, change) in bad.into_iter().enumerate() {
        let mut f = found();
        change(&mut f);
        assert!(f.check().is_err(), "{i}");
        refused(f);
    }
    let mut many = found();
    (many.all, many.walked, many.matching) = (30_000, 30_000, 30_000);
    many.totals.clear();
    many.rows = vec![many.rows[0].clone(); ROWS + 1];
    refused(many);
    let mut none = found();
    (none.columns, none.rows) = (vec![], vec![vec![]; 2]);
    none.totals.clear();
    refused(none);
    // A part that says so all the same.
    let good = parts(&Ok(found())).unwrap().remove(0);
    let mut b = good.clone();
    // All rows, matching, shares_first, unknown, walked, complete, kept.
    assert_eq!(
        b[8 + 1..][..40]
            .iter()
            .step_by(8)
            .copied()
            .collect::<Vec<_>>(),
        [9, 3, 1, 2, 9]
    );
    b[8 + 1 + 32] = 8;
    assert_eq!(Assembler::new().push(&b), Err(Error::Invalid));
}
#[test]
fn an_answer_has_to_fit_the_question() {
    let q = Query {
        first: 2,
        skip: 0,
        keep: false,
        ..query()
    };
    let fits = |f: &Found, q: &Query| f.check().and(f.answers(q)).is_ok();
    assert!(fits(&found(), &q));
    assert!(!fits(
        &found(),
        &Query {
            first: 1,
            ..q.clone()
        }
    ));
    assert!(!fits(
        &found(),
        &Query {
            sort: None,
            ..q.clone()
        }
    ));
    let kept = Found {
        kept: true,
        matching: 2,
        totals: vec![Total {
            unknown: 0,
            ..found().totals.remove(0)
        }],
        ..found()
    };
    assert!(!fits(&kept, &q));
    let keep = Query {
        first: 1,
        keep: true,
        ..q.clone()
    };
    assert!(fits(&kept, &keep));
    // A part of the rows is not all of them, and a page is as long as it can be.
    let less = |f: &Found, rows: usize| {
        let mut f = f.clone();
        f.rows.truncate(rows);
        f
    };
    for rows in [0, 1] {
        assert!(!fits(&less(&kept, rows), &keep));
        assert!(!fits(&less(&found(), rows), &q));
    }
    let last = Query {
        first: 2,
        skip: 2,
        ..q.clone()
    };
    assert!(fits(&less(&found(), 1), &last));
    assert!(!fits(&found(), &last));
    // Only a filter by an amount leaves out what is not known.
    let texts = Query {
        filters: vec![q.filters[0].clone()],
        ..q.clone()
    };
    assert!(!fits(&found(), &texts));
    assert!(fits(
        &Found {
            unknown: 0,
            ..found()
        },
        &texts
    ));
    // Rows by the largest, but of a part of the table.
    let half = Found {
        complete: false,
        shares_first: 0,
        totals: vec![],
        ..found()
    };
    assert!(!fits(&half, &q));
    assert!(fits(
        &half,
        &Query {
            sort: None,
            ..q.clone()
        }
    ));
    // Groups have columns of their own, and together they have all rows.
    let groups = Query {
        group: Some((8, None)),
        sort: None,
        ..q
    };
    let mut group = Found {
        kept: true,
        shares_first: 0,
        totals: vec![],
        ..found()
    };
    group.columns[1] = named("rows", Some(Worth::default()));
    group.rows[0][1] = cell("2", Some(2));
    group.rows[1][1] = cell("1", Some(1));
    assert!(fits(&group, &groups));
    let not_kept = Found {
        kept: false,
        ..group.clone()
    };
    assert!(!fits(&not_kept, &groups));
    for rows in [0, 1] {
        assert!(!fits(&less(&group, rows), &groups));
    }
    for wrong in [None, Some(0), Some(-1), Some(2), Some(i64::MAX)] {
        let mut group = group.clone();
        group.rows[1][1].amount = wrong;
        assert!(!fits(&group, &groups), "{wrong:?}");
    }
    let mut first = group.clone();
    first.shares_first = 3;
    let by_rows = Query {
        sort: Some((By::Rows, true)),
        ..groups.clone()
    };
    assert!(!fits(&first, &by_rows));
    first.shares_first = 1;
    assert!(fits(&first, &by_rows));
    let sums = Query {
        group: Some((8, Some(9))),
        ..groups
    };
    assert!(!fits(&group, &sums));
}
/// The totals are of all rows found, so none of them can be more than the largest.
#[test]
fn rows_and_totals_have_to_agree() {
    let q = Query {
        first: 2,
        skip: 0,
        keep: false,
        ..query()
    };
    let fits = |f: &Found, q: &Query| f.check().and(f.answers(q)).is_ok();
    assert!(fits(&found(), &q));
    // Without them nobody would hear of what is missing in the page.
    let none = Found {
        totals: vec![],
        ..found()
    };
    assert!(!fits(&none, &q));
    for amount in [501, 199, i64::MAX, i64::MIN] {
        let mut f = found();
        f.rows[1][1].amount = Some(amount);
        assert!(!fits(&f, &q), "{amount}");
    }
    let mut f = found();
    f.rows[1][1].amount = None;
    assert!(fits(&f, &q));
    // No amount is known, and still a row has one.
    let unknown = Total {
        column: 1,
        sum: None,
        smallest: 0,
        largest: 0,
        unknown: 3,
    };
    let mut f = Found {
        shares_first: 0,
        totals: vec![unknown],
        ..found()
    };
    f.rows[0][1].amount = Some(0);
    f.rows[1][1].amount = None;
    assert!(!fits(&f, &q));
    f.rows[0][1].amount = None;
    assert!(fits(&f, &q));
    // In groups a sum can be more than the largest amount. The smallest and the largest one of a group cannot.
    let sums = Query {
        filters: vec![],
        group: Some((8, Some(9))),
        sort: None,
        ..q
    };
    let columns = ["sum of Total", "smallest Total", "largest Total"];
    let mut group = Found {
        kept: true,
        unknown: 0,
        shares_first: 0,
        totals: vec![Total {
            column: 2,
            sum: Some(900),
            smallest: 200,
            largest: 500,
            unknown: 0,
        }],
        columns: vec![
            named("Customer", None),
            named("rows", Some(Worth::default())),
        ],
        rows: [("A", 2, [700, 200, 500]), ("B", 1, [200; 3])]
            .map(|(name, rows, numbers)| {
                let numbers = numbers.map(|n| cell(&n.to_string(), Some(n)));
                let first = [cell(name, None), cell(&rows.to_string(), Some(rows))];
                first.into_iter().chain(numbers).collect()
            })
            .to_vec(),
        ..found()
    };
    group
        .columns
        .extend(columns.map(|c| named(c, Some(euros()))));
    assert!(fits(&group, &sums));
    for (column, amount) in [(3, 199), (3, 501), (4, 501), (4, 199)] {
        let mut wrong = group.clone();
        wrong.rows[1][column].amount = Some(amount);
        assert!(!fits(&wrong, &sums), "{column} {amount}");
    }
    group.totals.clear();
    assert!(!fits(&group, &sums));
}
#[test]
fn a_refusal_has_to_fit_the_question() {
    use Refused::*;
    let q = query();
    let groups = Query {
        filters: vec![],
        group: Some((11, Some(12))),
        sort: None,
        ..q.clone()
    };
    for why in [NoTable, Private, Changed] {
        assert!(why.answers(&q).is_ok() && why.answers(&groups).is_ok());
    }
    // Only groups can be too many.
    assert!(TooManyGroups.answers(&q).is_err());
    assert!(TooManyGroups.answers(&groups).is_ok());
    for why in [NoColumn, NoWorth, Letters] {
        for column in 0..15 {
            assert_eq!(why(column).answers(&q).is_ok(), [8, 9].contains(&column));
            assert_eq!(
                why(column).answers(&groups).is_ok(),
                [11, 12].contains(&column)
            );
        }
    }
}
/// Two parts and a bit.
fn long() -> Answer {
    let mut f = found();
    (f.all, f.walked, f.matching, f.kept) = (9_000, 9_000, 200, true);
    f.totals.clear();
    let row = |n| {
        vec![
            cell(&format!("{n} {}", "é".repeat(300)), None),
            cell("€ 5.00", Some(500)),
        ]
    };
    f.rows = (0..200).map(row).collect();
    Ok(f)
}
#[test]
fn a_missing_doubled_or_swapped_part_drops_the_answer() {
    let answer = long();
    let all = parts(&answer).unwrap();
    assert_eq!(all.len(), 3);
    assert!(all.iter().all(|p| p.len() <= PART));
    passes(&answer);
    let (a, b, c) = (&all[0], &all[1], &all[2]);
    for wrong in [&[a, c][..], &[a, a], &[b], &[a, b, b], &[c, b, a]] {
        let mut set = Assembler::new();
        let last = wrong.len() - 1;
        for (i, part) in wrong.iter().enumerate() {
            if set.push(part).is_err() {
                break;
            }
            assert!(i < last);
        }
        // It takes a whole one after that.
        assert_eq!(set.push(a), Ok(None));
        assert_eq!(set.push(b), Ok(None));
        assert_eq!(set.push(c), Ok(Some(answer.clone())));
    }
    // One of another set.
    let mut other = b.clone();
    other[6] = 4;
    let mut set = Assembler::new();
    set.push(a).unwrap();
    assert_eq!(set.push(&other), Err(Error::Invalid));
}
#[test]
fn an_answer_is_held_to_one_mib() {
    let part = |at: u16, of: u16, len: usize| {
        let mut b = b"SFA1".to_vec();
        b.extend(at.to_le_bytes());
        b.extend(of.to_le_bytes());
        b.resize(8 + len, 0);
        b
    };
    assert_eq!(PARTS, 22);
    for (at, of, len, why) in [
        (0, 23, 1, Error::TooLarge),
        (0, u16::MAX, 1, Error::TooLarge),
        (0, 0, 1, Error::Invalid),
        (0, 1, 0, Error::Invalid),
        (1, 2, 1, Error::Invalid),
        (0, 1, PART, Error::TooLarge),
    ] {
        assert_eq!(Assembler::new().push(&part(at, of, len)), Err(why));
    }
    // The one that passes the limit is refused, and nothing is held then.
    let mut set = Assembler::new();
    let mut held = 0;
    for at in 0..22 {
        let part = part(at, 22, PART - 8);
        held += part.len();
        if at < 21 {
            assert_eq!(set.push(&part), Ok(None));
        } else {
            assert!(held > TOTAL);
            assert_eq!(set.push(&part), Err(Error::TooLarge));
        }
    }
    assert_eq!(set.push(&part(21, 22, 1)), Err(Error::Invalid));
    // Many rows are said before one byte of them is there.
    let mut f = found();
    (f.rows, f.totals) = (vec![], vec![]);
    let mut b = parts(&Ok(f)).unwrap().remove(0);
    let end = b.len();
    for rows in [1, 20_000, 20_001, u32::MAX] {
        b[end - 4..].copy_from_slice(&rows.to_le_bytes());
        assert!(Assembler::new().push(&b).is_err());
    }
    // Rows without a cell take no bytes at all, so none is made.
    let mut b = parts(&Ok(Found::default())).unwrap().remove(0);
    let end = b.len();
    for rows in [1, 20_000, u32::MAX] {
        b[end - 4..].copy_from_slice(&rows.to_le_bytes());
        assert_eq!(Assembler::new().push(&b), Err(Error::TooLarge));
    }
}
#[test]
fn random_bytes_never_panic() {
    let mut dice = Dice(11);
    let question = written(&query());
    let answers = [Ok(found()), Err(Refused::NoWorth(3))];
    let parts: Vec<_> = answers.iter().flat_map(|a| parts(a).unwrap()).collect();
    let (mut read, mut refused) = (0, 0);
    for round in 0..60_000 {
        let whole = match round % 3 {
            0 => &question,
            1 => &parts[0],
            _ => &parts[1],
        };
        let mut b = whole.clone();
        for _ in 0..1 + dice.roll(4) {
            let at = dice.roll(b.len() as u64) as usize;
            b[at] = [0, 1, 255, dice.next() as u8][dice.roll(4) as usize]
        }
        if dice.chance(4) {
            b.truncate(dice.roll(b.len() as u64 + 1) as usize)
        }
        if dice.chance(8) {
            let start = if round % 3 == 0 { 0 } else { 8.min(b.len()) };
            b[start..].fill_with(|| dice.next() as u8)
        }
        // What is taken keeps the rules, and can be sent on.
        let good = if round % 3 == 0 {
            Query::read(&mut &b[..]).is_ok_and(|q| q.check().is_ok())
        } else {
            match Assembler::new().push(&b) {
                Ok(Some(answer)) => {
                    passes(&answer);
                    true
                }
                Ok(None) => true,
                Err(_) => false,
            }
        };
        *if good { &mut read } else { &mut refused } += 1
    }
    assert!(read > 1_000 && refused > 1_000, "{read} {refused}");
}
#[test]
fn a_debug_line_tells_no_text() {
    let mut q = query();
    q.filters[0].value = Value::Text("Heron".into());
    let mut f = found();
    f.rows[0][0].text = "Heron".into();
    f.columns[0].name = "Heron".into();
    let all = format!("{q:?} {f:?} {:?} {:?} {:?}", f.rows, f.columns, f.totals);
    assert!(!all.contains("Heron") && !all.contains("20000") && !all.contains("500"));
}
