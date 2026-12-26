use super::*;

const NONE: [&str; 0] = [];

/// The start of a result.
const HEAD: &str = "5,000 rows, 428 match, as in the app. Rows 1 to 2 of 428:\n\
                    \"Total\" over all 428 rows: sum \"264,670.00 EUR\", smallest \"240.00 EUR\", largest \"1,310.00 EUR\"\n\
                    columns: \"Order\" (number), \"Customer\" (text), \"Total\" (amount in EUR)\n  \
                    \"1062\" \"North Paper\" \"€ 310.00\"\n  \"1067\" \"North Paper\" \"€ 240.00\"\n";

#[test]
fn the_wrong_sum_is_found() {
    let answer = "There are 428 orders of North Paper. Together they are €257,142.00.";
    assert_eq!(unfounded(answer, &[HEAD]), ["€257,142.00"]);
    let right = "There are 428 orders of North Paper. Together they are €264,670.00.";
    assert_eq!(unfounded(right, &[HEAD]), NONE);
    // Each once, in the order of the answer, as it is written there first.
    let two = "€ 99,999.01, 77.7 % and € 99,999.01, or 99,999.01.";
    assert_eq!(unfounded(two, &["11"]), ["€ 99,999.01", "77.7 %"]);
}

#[test]
fn a_difference_is_fine() {
    let told = ["1,000 rows, 428 match", "a \"80.00\" and \"120.00\""];
    assert_eq!(unfounded("572 do not match.", &told), NONE);
    assert_eq!(unfounded("Together € 200.00, or €200.", &told), NONE);
    assert_eq!(unfounded("573 do not match.", &told), ["573"]);
}

#[test]
fn a_share_is_fine() {
    let told = ["sum \"310,193.50 EUR\" of \"1,554,297.50 EUR\""];
    for right in ["19.96%", "20 %", "20 percent", "20.0 procent", "19,957 %"] {
        assert_eq!(unfounded(right, &told), NONE, "{right}");
    }
    assert_eq!(unfounded("19.97% or 21 %", &told), ["19.97%", "21 %"]);
    assert_eq!(unfounded("50%", &["0 and 0"]), ["50%"]);
    // Also of the smaller one.
    assert_eq!(unfounded("150 %", &["200 and 300"]), NONE);
}

#[test]
fn both_ways_of_writing() {
    let told = ["\"1,310.00 EUR\""];
    let ways = [
        "1.310,00",
        "1,310.00",
        "1310",
        "1310,0",
        "1.310",
        "1,310",
        "€1.310,00.",
    ];
    for right in ways {
        assert_eq!(unfounded(right, &told), NONE, "{right}");
        assert_eq!(unfounded("1310.00", &[right]), NONE, "{right}");
    }
    assert_eq!(unfounded("1.311", &told), ["1.311"]);
    assert_eq!(unfounded("1,310,000", &told), ["1,310,000"]);
    // With as many digits as the answer shows.
    let told = ["\"1,554,297.50 EUR\" and \"12.349\""];
    for right in ["1,554,298", "1.554.297,5", "12.35", "12.3", "12"] {
        assert_eq!(unfounded(right, &told), NONE, "{right}");
    }
    for wrong in ["1,554,299", "12.36", "12.4", "13"] {
        assert_eq!(unfounded(wrong, &told), [wrong]);
    }
}

#[test]
fn a_year_in_the_question_is_fine() {
    assert_eq!(unfounded("In 2024 it was 3.", &["What about 2024?"]), NONE);
    // Also if it is only in a date or a name of a result.
    let told = ["2024-11-03 IMG_2033.jpg"];
    assert_eq!(unfounded("In 2024 and 2033.", &told), NONE);
    let told = ["What about 2024?"];
    assert_eq!(unfounded("In 2025 it was 3.", &told), ["2025"]);
}

#[test]
fn an_order_number_is_fine() {
    let told = ["  \"4711\" \"West Print\" \"€ 4,980.00\""];
    let answer = "Order 4711 of West Print, €4,980.00.";
    assert_eq!(unfounded(answer, &told), NONE);
    assert_eq!(unfounded("Order 4712.", &told), ["4712"]);
}

#[test]
fn what_is_no_number_does_not_count() {
    for answer in [
        "",
        "3 of 10, or 9.99",
        "A4711x, IMG_2033.jpg, scan-033.pdf, @kqz12, 20th, x86, sha256, a-77",
        "On 2026-12-26 at 14:35, 26/12/2026 or 26.12.2026.",
        "On 26 December 2026, December 26, 2026, 26 dec. 2026, 26 mei or 26 december.",
        "Version 1.22.333.4 of 192.168.77.20",
        "11. West Print\n12) Ink & Co\n  13. Paper",
        "123456789012345678901234567890123456789012345678901234567890",
    ] {
        assert_eq!(unfounded(answer, &[]), NONE, "{answer}");
    }
    // But these do.
    for (answer, number) in [
        ("(4712)", "4712"),
        ("4712.", "4712"),
        ("1040–4712", "4712"),
        ("**4712**", "4712"),
        ("In May 77 orders came, and 4712 went.", "4712"),
        ("$4712", "$4712"),
        ("£ 4712", "£ 4712"),
    ] {
        assert_eq!(unfounded(answer, &["1040 77"]), [number], "{answer}");
    }
}

/// With so many numbers nearly each one is a sum of two, so only those that are of all rows are paired.
#[test]
fn of_many_numbers_only_the_totals_are_paired() {
    let rows = |n: usize| -> String {
        let row = |at| format!("  \"{}\"\n", 100_000 + 7 * at);
        (0..n).map(row).collect()
    };
    let head = "5,000 rows, 428 match\n";
    let few = [head, &rows(300)].concat();
    let many = [head, &rows(500)].concat();
    assert_eq!(unfounded("200,007 and 4,572", &[&few]), NONE);
    let answer = "200,007 and 4,572 and 100,007";
    assert_eq!(unfounded(answer, &[&many]), ["200,007"]);
    // It takes no long time, whatever the model writes, and the list stays short.
    let long: String = (0..20_000)
        .map(|n| format!("{}.5 ", 9_000_000 + n))
        .collect();
    assert_eq!(unfounded(&long, &[&few]).len(), LINES);
}

/// A cell can hold any number, such as that of a parcel, and must not switch this off.
#[test]
fn a_long_number_is_only_equal_to_itself() {
    for digits in [13, 16, 20, 24, 32] {
        let long = "4".repeat(digits);
        let other = format!("{}5", &long[1..]);
        let row = format!("  \"{long}\" \"{other}\" \"-{long}\" \"{long}.25\"\n");
        let told = [HEAD, &row];
        let answer = format!("{long}, {other}, €257,142.00, 1234 and 77.7%");
        let wrong = ["€257,142.00", "1234", "77.7%"];
        assert_eq!(unfounded(&answer, &told), wrong, "{digits}");
        // Neither the next one nor the sum with 1.
        let next = format!("{}6", &long[1..]);
        assert_eq!(unfounded(&next, &[&row, "1 2"]), [next.as_str()]);
    }
    // With two of them in a row, nearly each wrong number is still found.
    let long = ["99999999999999999999", "88888888888888888888"].map(|n| format!("\"{n}\" "));
    let told = [HEAD, &long.concat()];
    let missed = (11..100_000)
        .step_by(97)
        .filter(|n| unfounded(&n.to_string(), &told).is_empty());
    let missed = missed.count();
    assert!(missed < 9, "{missed}");

    let told = ["4111111111111111"];
    let wrong = "4111111111111112";
    assert_eq!(unfounded(wrong, &told), [wrong]);
    // Not rounded either, and nothing is made of two.
    assert_eq!(unfounded("4111111111111000", &told), ["4111111111111000"]);
    let told = ["4111111111111111 4111111111111148 9111111111111111"];
    assert_eq!(unfounded("37 and 45.12%", &told), ["37", "45.12%"]);
    // But it can be the sum of two that are shorter.
    let told = ["900,000,000,000 and 800,000,000,000"];
    assert_eq!(unfounded("1,700,000,000,000", &told), NONE);
    // The largest that are read, with everything that is done with them.
    let ends = [
        "9".repeat(32),
        "9".repeat(12),
        "0".repeat(40),
        "9".repeat(33),
        "1".into(),
    ];
    let ends = ends.map(|n| format!("{n}.999999 -{n} {n}% "));
    let _ = unfounded(&ends.concat(), &[&ends.concat()]);
}

/// Small miscounts are what a model gets wrong.
#[test]
fn a_number_is_not_paired_with_itself() {
    let told = ["5,000 rows, all match. Rows 1 to 2 of 5,000:"];
    for wrong in ["5,005", "4,995", "5,001", "4,999", "10,000"] {
        assert_eq!(unfounded(wrong, &told), [wrong]);
    }
    assert_eq!(unfounded("1,311", &["\"1,310\""]), ["1,311"]);
    assert_eq!(unfounded("1.311", &["\"1.310\" \"1.310\""]), ["1.311"]);
    // The first one is always 1310 in a sum. As 1.31 it would make 429.31 of these.
    assert_eq!(unfounded("429", &["1,310 rows, 428 match"]), ["429"]);
    // Both can be written in the other way.
    let told = ["\"1.310,00\" \"2.500\""];
    assert_eq!(unfounded("3810", &told), NONE);
    // Two rows can have the same amount.
    let rows = ["  \"a\" \"€ 80.00\"\n  \"b\" \"€ 80.00\""];
    assert_eq!(unfounded("Together €160.00.", &rows), NONE);
}

#[test]
fn a_number_with_its_unit_or_sign_is_one() {
    for (answer, wrong) in [
        ("EUR257,142.00", "EUR257,142.00"),
        ("257,142.00EUR", "257,142.00EUR"),
        ("512MB", "512MB"),
        ("It is -264,670.00.", "-264,670.00"),
        ("It is \u{2212}264,670.00.", "\u{2212}264,670.00"),
        ("It is -€264,670.00.", "-€264,670.00"),
        ("It is €-264,670.00.", "€-264,670.00"),
        ("_257,142.00_", "257,142.00"),
        ("**257,142.00**", "257,142.00"),
        ("257,142.00/428", "257,142.00"),
        ("1040-4712", "4712"),
        ("4,712/5,000", "4,712"),
    ] {
        assert_eq!(unfounded(answer, &[HEAD, "1040"]), [wrong], "{answer}");
    }
    assert_eq!(unfounded("In March, 28 orders came.", &["428"]), ["28"]);
    let told = ["\"-50.00 EUR\" \"20.00 EUR\""];
    for right in [
        "It is -50.00.",
        "A loss of 50.00.",
        "It is -30.00.",
        "It is -70.",
        "The two are 70 apart.",
        // At the start of a line it can be the sign of a list.
        "-20.00",
        "  -20.00",
    ] {
        assert_eq!(unfounded(right, &told), NONE, "{right}");
    }
    let told = ["\"-50.00\" \"-20.00\""];
    assert_eq!(unfounded("A loss of 70.00.", &told), NONE);
}

#[test]
fn other_ways_to_write_thousands() {
    let told = [HEAD, "\"1,554,297.50 EUR\""];
    for right in [
        "1 554 297,50 €",
        "1\u{202f}554\u{202f}297,50",
        "1\u{a0}554\u{a0}297.5",
        "1'554'297.50",
        "1\u{2019}554\u{2019}297.50",
        "1 554 298",
        // Two numbers that only stand side by side.
        "Of North Paper 310 428 times.",
    ] {
        assert_eq!(unfounded(right, &told), NONE, "{right}");
    }
    assert_eq!(unfounded("1 554 312", &told), ["1 554 312"]);
    // And in a result.
    assert_eq!(unfounded("1,310.00", &["\"1 310,00 €\""]), NONE);
    // No group begins with 0.
    assert_eq!(unfounded("012,345", &["12345"]), ["012,345"]);
    assert_eq!(unfounded("0 310", &[]), ["310"]);
}

#[test]
fn a_rounded_number_is_fine() {
    for right in ["About €265,000.", "265.000", "€ 265 000"] {
        assert_eq!(unfounded(right, &[HEAD]), NONE, "{right}");
    }
    // One that is not round, or too round to say anything.
    for wrong in ["267,000", "264,700", "260,000", "300,000"] {
        assert_eq!(unfounded(wrong, &[HEAD]), [wrong]);
    }
}

#[test]
fn what_is_no_claim_does_not_count() {
    for answer in [
        "12 million, 1.55 miljoen, 257 mln, €12M, 15k, 15 thousand",
        "14–16 November, 14-16 november, November 14–16, 14 to 16 November, 14 t/m 16 november",
        "14.35 uur, 14:35, 14 uur, 11 am, 11 o'clock, 24 hours, 24/7, 365 days, 12 months",
        "2024-2025, 2026/12, 12/2026, 020-1234567, 06-12345678, 978-90-12345-67-1",
        "100% of them, 100 %",
    ] {
        assert_eq!(unfounded(answer, &[]), NONE, "{answer}");
    }
    assert_eq!(unfounded("77 uur", &[]), ["77"]);
    // Letters that change their length in lower case.
    assert_eq!(unfounded("77 İ 78İ 79 Kİ", &[]), ["77", "79"]);
}

#[test]
fn a_place_in_a_list_does_not_count() {
    for line in [
        "12. x",
        "12) x",
        "  112. x",
        "| 12 | x |",
        "|12| x |",
        "| **12** | x |",
        "**12.** x",
        "**12**. x",
        "12\\. x",
        "#12 x",
        "- 12. x",
        "> 12. x",
        "(12) x",
    ] {
        assert_eq!(unfounded(line, &[]), NONE, "{line}");
    }
    // One with more digits is none, and neither is the next one in the line.
    for (line, wrong) in [
        ("1234. x", "1234"),
        ("12. 13. x", "13"),
        ("**428** orders", "428"),
        ("| x | 428 |", "428"),
        ("428 orders", "428"),
        ("428.", "428"),
    ] {
        assert_eq!(unfounded(line, &[]), [wrong], "{line}");
    }
}

/// Each part of a line is looked at a few times at most, whatever the model writes. So four times the length takes
/// about four times as long, and not sixteen times. Seconds would say more about the Mac.
#[test]
fn a_long_line_takes_no_long_time() {
    let lines = |n: usize| {
        let gap = " ".repeat(3 * n);
        [
            [&gap, &*"1. ".repeat(n)].concat(),
            [&gap, &*"-1 ".repeat(n)].concat(),
            ["1 jan", &gap, &*"2000 ".repeat(n)].concat(),
            "1-".repeat(2 * n),
            "1 000 ".repeat(n),
            "100 ".repeat(n),
            ["a".repeat(3 * n), "1a ".repeat(n)].concat(),
            "- ".repeat(n) + "11",
        ]
    };
    let time = |line: &str| {
        let start = std::time::Instant::now();
        let _ = unfounded(line, &[line]);
        start.elapsed()
    };
    for (short, long) in lines(1_000).iter().zip(&lines(4_000)) {
        // The shortest of some, as other programs run too. More of them if that does not do.
        let mut least = [std::time::Duration::MAX; 2];
        let is_fine = (1..=8).any(|round| {
            least = [least[0].min(time(short)), least[1].min(time(long))];
            round >= 3 && least[1] < least[0] * 8
        });
        assert!(is_fine, "{:?} {least:?}", &short[..short.len().min(9)]);
    }
}

/// `m` can be million and metre. It is a unit if the results have it as one.
#[test]
fn a_unit_of_one_letter_is_not_a_million() {
    let told = [r#""Length" over all 2 rows: sum "97,000.000 m", largest "60,000.000 m""#];
    assert_eq!(unfounded("98,000.000 m in all", &told), ["98,000.000"]);
    assert!(unfounded("97,000.000 m, and 37,000.000 m less", &told).is_empty());
    // It is no unit there, so this is about 12.5 million.
    assert!(unfounded("€12.5 m, or 12.5 M", &["12,500,000 EUR"]).is_empty());
    assert!(unfounded("98,000 k, or 15 M", &told).is_empty());
    assert_eq!(unfounded("15 k", &["12 k"]), ["15"]);
    // Neither is it one in a word.
    assert!(unfounded("15 m", &["12 men, 12, m"]).is_empty());
}

#[test]
fn what_a_result_has_in_words_and_dates_is_not_paired() {
    let told = ["2024-11-03 IMG_2033.jpg A4711x \"100\""];
    for wrong in ["4,057", "2,124", "2,133", "4,811"] {
        assert_eq!(unfounded(wrong, &told), [wrong]);
    }
    assert_eq!(unfounded("_2033_ and IMG_2034.", &["1"]), ["2033"]);
}

/// However many are told, each one that stands there is fine, and so is a sum of the totals.
#[test]
fn of_very_many_numbers_each_one_is_known() {
    let row = |at| format!("  \"{}\"\n", 1_000_000 + 7 * at);
    let rows: String = (0..20_000).map(row).collect();
    let told = ["5,000 rows, 428 match\n", &rows];
    // Also where one part of them ends and the next begins.
    for at in [0, 12_345, 19_999]
        .into_iter()
        .chain(AT_ONCE - 9..AT_ONCE + 9)
    {
        let there = (1_000_000 + 7 * at).to_string();
        assert_eq!(unfounded(&there, &told), NONE);
    }
    assert_eq!(unfounded("4,572 and 1,000,001", &told), ["1,000,001"]);
}

/// A person can paste a list. Nobody can say then what is a sum of two in it, and no true sum gets a line.
#[test]
fn of_too_many_numbers_nothing_is_said() {
    let list = |n: usize| -> String { (0..n).map(|at| format!("{} ", 1_000 + at * at)).collect() };
    assert_eq!(unfounded("9,999,999.5", &[&list(PAIRED)]), ["9,999,999.5"]);
    assert_eq!(unfounded("9,999,999.5", &[&list(PAIRED + 1)]), NONE);
}

/// The sum and the largest one of a single row are one amount, also if the row has it too.
#[test]
fn an_amount_told_twice_is_one() {
    let told = ["sum 1,310.00\nlargest 1,310.00\n", "  \"1,310.00\"\n"];
    assert_eq!(unfounded("2,620.00", &told), ["2,620.00"]);
}

/// A chain of any length is one name, and what is in it can stand in the answer.
#[test]
fn a_long_chain_is_a_name() {
    let chain = vec!["4711"; 3 * JOINED + 1].join("-");
    assert_eq!(unfounded(&chain, &["1"]), NONE);
    assert_eq!(unfounded("4711 or 4712", &[&chain]), ["4712"]);
}
