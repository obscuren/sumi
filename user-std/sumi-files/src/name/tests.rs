use super::*;
use std::cell::RefCell;

#[test]
fn a_mark_stands_for_each_character_that_breaks_or_turns_a_name() {
    assert_eq!(shown("a\nb\u{202e}txt.exe"), "a\u{fffd}b\u{fffd}txt.exe");
    for c in [
        '\0', '\t', '\r', '\u{1b}', '\u{7f}', '\u{85}', '\u{61c}', '\u{200e}', '\u{200f}',
        '\u{2028}', '\u{2029}', '\u{202a}', '\u{202e}', '\u{2066}', '\u{2069}',
    ] {
        assert_eq!(shown(&format!("a{c}{c}b")), "a\u{fffd}\u{fffd}b", "{c:?}");
    }
}

#[test]
fn an_ordinary_name_is_shown_as_it_is() {
    // The last two need what joins their signs.
    for name in [
        "",
        "report.txt",
        " two  spaces ",
        "Übung.odt",
        "ملف",
        "👩‍💻",
        "می‌خواهم",
    ] {
        assert!(
            matches!(shown(name), Cow::Borrowed(s) if s == name),
            "{name}"
        );
    }
}

#[test]
fn a_name_that_a_person_gives_is_checked() {
    let long = "é".repeat(127) + "x";
    for good in [
        "a",
        "...",
        ".hidden",
        ".versions2",
        " ",
        "a\nb",
        "~",
        "-rf",
        &long,
    ] {
        assert_eq!(check(good), Ok(()), "{good:?}");
    }
    for (name, bad) in [
        ("", Bad::Empty),
        (".", Bad::Dots),
        ("..", Bad::Dots),
        ("a/b", Bad::Slash),
        ("/", Bad::Slash),
        ("a\0", Bad::Nul),
        (&(long.clone() + "x"), Bad::TooLong),
        (".versions", Bad::Reserved),
    ] {
        assert_eq!(check(name), Err(bad), "{name:?}");
    }
}

#[test]
fn a_file_service_takes_the_same_names() {
    let long = "x".repeat(255);
    let longer = "x".repeat(256);
    for name in [
        "", ".", "..", "...", "a", "a/b", "/", "\0", "a\0b", "\n", " ", &long, &longer,
    ] {
        assert_eq!(
            check(name).is_ok(),
            sumi_proto::path::check_name(name).is_ok(),
            "{name:?}"
        );
    }
}

#[test]
fn the_number_goes_before_the_ending() {
    for (name, second) in [
        ("report.txt", "report (2).txt"),
        ("a.txt", "a (2).txt"),
        ("report", "report (2)"),
        ("a.tar.gz", "a.tar (2).gz"),
        (".profile", ".profile (2)"),
        (".profile.old", ".profile (2).old"),
        ("..", ".. (2)"),
        ("ends.", "ends. (2)"),
        ("Dr. No", "Dr. No (2)"),
        ("a.an-ending-that-is-none", "a.an-ending-that-is-none (2)"),
        ("Photo (1999).jpg", "Photo (1999) (2).jpg"),
    ] {
        assert_eq!(beside(name, |_| false), second);
    }
}

#[test]
fn a_second_copy_gets_a_number_and_stays_within_255_bytes() {
    // The cut falls into a letter of two, three and four bytes, whatever the number's length.
    for letter in ["x", "é", "字", "😀"] {
        for ending in ["", ".txt", ".док"] {
            for lead in ["", "a", "ab", "abc"] {
                let mut name = lead.to_owned();
                while name.len() + letter.len() + ending.len() <= NAME_MAX {
                    name += letter;
                }
                name += ending;
                let there = RefCell::new(vec![name.clone()]);
                for number in 2..=101 {
                    let next = beside(&name, |n| there.borrow().iter().any(|t| t == n));
                    assert!(
                        next.len() <= NAME_MAX && next.len() + 4 > NAME_MAX,
                        "{next}"
                    );
                    assert_eq!(check(&next), Ok(()));
                    let end = format!(" ({number}){ending}");
                    let start = next.strip_suffix(&end).expect("number and ending");
                    assert!(name.starts_with(start), "{next}");
                    there.borrow_mut().push(next);
                }
            }
        }
    }
}
