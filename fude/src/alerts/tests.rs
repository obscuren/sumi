//! The console's storage lines: alert text, the catch-up state and owner
//! notices by name, never the raw item number or time.
use super::*;
use sumi_proto::kura::{
    Alert, PoolState,
    alert::{DAMAGE, DEGRADED, READ_ONLY, STOPPED},
    notice::{FILE_DAMAGED, FILE_REPAIRED},
};

fn alert(class: u8) -> Event {
    Event::Alert(Alert {
        seq: 1,
        pool: 0,
        class,
        state: PoolState::Degraded,
        read_only: false,
        utc: 1_800_000_000_000_000_000,
        suppressed: 3,
    })
}

#[test]
fn alerts_print_their_text_only() {
    assert_eq!(
        event_line(&alert(DEGRADED)).unwrap(),
        "Kura: Storage degraded"
    );
    assert_eq!(
        event_line(&alert(STOPPED)).unwrap(),
        "Kura: Storage stopped"
    );
    assert_eq!(
        event_line(&alert(READ_ONLY)).unwrap(),
        "Kura: Storage read-only"
    );
    assert_eq!(
        event_line(&alert(DAMAGE)).unwrap(),
        "Kura: Storage damage found"
    );
    // A reserved class prints nothing.
    assert_eq!(event_line(&alert(9)), None);
}

#[test]
fn the_catch_up_state_and_a_gap_have_a_line_and_the_rest_none() {
    assert_eq!(
        event_line(&Event::State(PoolState::Unavailable)).unwrap(),
        "Kura: Storage unavailable"
    );
    assert_eq!(event_line(&Event::State(PoolState::Healthy)), None);
    assert_eq!(
        event_line(&Event::Lost).unwrap(),
        "Kura: Earlier storage alerts were missed"
    );
    for e in [Event::Notices, Event::Restarted, Event::Timeout] {
        assert_eq!(event_line(&e), None);
    }
}

#[test]
fn a_file_notice_names_the_file_and_gives_its_path() {
    let n = Notice {
        detail: "/home/ann/Documents/notes.txt".into(),
        utc: 1_800_000_000_000_000_000,
        id: 4,
        kind: FILE_DAMAGED,
        number: 0,
    };
    let line = notice_line(&n).unwrap();
    assert_eq!(
        line,
        "Kura #4: notes.txt damaged (/home/ann/Documents/notes.txt)"
    );
    assert!(!line.contains("item") && !line.contains("time"));
    let n = Notice {
        kind: FILE_REPAIRED,
        detail: "not a path".into(),
        ..n
    };
    assert_eq!(
        notice_line(&n).unwrap(),
        "Kura #4: File repaired (not a path)"
    );
}

#[test]
fn other_notices_print_their_summary_and_any_detail() {
    let n = Notice {
        detail: String::new(),
        utc: 5,
        id: 9,
        kind: 15,
        number: 80,
    };
    assert_eq!(notice_line(&n).unwrap(), "Kura #9: Quota warning");
    let n = Notice {
        detail: "Documents".into(),
        ..n
    };
    assert_eq!(
        notice_line(&n).unwrap(),
        "Kura #9: Quota warning (Documents)"
    );
    // A detail that is the text itself is not repeated.
    let n = Notice {
        detail: "Quota warning".into(),
        ..n
    };
    assert_eq!(notice_line(&n).unwrap(), "Kura #9: Quota warning");
    // A kind this build does not know gets a generic line, so it is
    // printed and acknowledged and the notices behind it still come; an
    // administrator-only kind (never sent to an owner) has none.
    let n = Notice { kind: 99, ..n };
    assert_eq!(
        notice_line(&n).unwrap(),
        "Kura #9: Storage notice (Quota warning)"
    );
    let n = Notice { kind: 16, ..n };
    assert_eq!(notice_line(&n), None);
}

#[test]
fn hidden_characters_in_a_notice_are_printed_as_escapes() {
    // The service escapes them; a line never prints one raw anyway.
    let n = Notice {
        detail: "/home/ann/a\u{202e}txt.exe".into(),
        utc: 5,
        id: 4,
        kind: FILE_DAMAGED,
        number: 0,
    };
    assert_eq!(
        notice_line(&n).unwrap(),
        "Kura #4: a\\u{202e}txt.exe damaged (/home/ann/a\\u{202e}txt.exe)"
    );
    let n = Notice {
        detail: "old\u{2066}name\u{200b}".into(),
        kind: 13,
        ..n
    };
    assert_eq!(
        notice_line(&n).unwrap(),
        "Kura #4: File purged (old\\u{2066}name\\u{200b})"
    );
}
