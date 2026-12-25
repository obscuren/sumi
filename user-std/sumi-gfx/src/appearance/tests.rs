use super::*;
#[test]
fn replacing_a_snapshot_is_atomic() {
    let mut a = Appearance::new(1);
    let old = a.snapshot();
    assert!(a.update(1, 1, "locale=nl-NL").is_err());
    assert!(a.update(2, 2, "locale=nl-NL").is_err());
    for bad in [
        "font=200",
        "seal=ffffff",
        "locale=en-US\nlocale=nl-NL",
        "file=/home/ink",
        "locale=../en",
        "seal=cccccc",
    ] {
        assert!(a.update(1, 2, bad).is_err());
        assert_eq!(a.snapshot(), old);
    }
    let changes = a
        .update(1, 2, "locale=nl-NL\nfont=14\nseal=773322")
        .unwrap();
    assert!(changes.locale && changes.layout && changes.paint);
    assert_eq!(a.snapshot().theme.ui_size, 14);
    // Letters to read go with them.
    assert_eq!(
        (old.theme.reading_size, a.snapshot().theme.reading_size),
        (18, 19)
    );
    assert_eq!(old.theme.ui_size, 13);
    let changes = a.update(1, 3, "locale=nl-NL\nfont=14").unwrap();
    assert!(changes.paint && !changes.layout && !changes.locale);
    assert_eq!(
        Appearance::load(2, Some(b"bad=abc")).snapshot(),
        Appearance::new(2).snapshot()
    );
}
#[test]
fn translations_and_regions() {
    let nl = Locale::parse("nl-NL").unwrap();
    let table = [
        ("nl-NL", "exit", "Sluiten"),
        ("nl", "exit", "Afsluiten"),
        ("nl", "cancel", "Annuleren"),
        ("en", "help", "Help"),
    ];
    assert_eq!(nl.text("exit", &table), "Sluiten");
    assert_eq!(nl.text("cancel", &table), "Annuleren");
    assert_eq!(nl.text("help", &table), "Help");
    assert_eq!(nl.text("unknown", &table), "unknown");
    assert_eq!(nl.number(-1200456), "-1.200.456");
    assert_eq!(nl.number(i64::MIN), "-9.223.372.036.854.775.808");
    assert_eq!(nl.time(12, 5).as_deref(), Some("12:05"));
    assert_eq!(nl.date(2028, 2, 29).as_deref(), Some("29-02-2028"));
    assert!(nl.date(2027, 2, 29).is_none());
    let us = Locale::parse("en-US").unwrap();
    assert_eq!(us.date(2027, 1, 16).as_deref(), Some("01/16/2027"));
    assert_eq!(us.time(0, 0).as_deref(), Some("12:00 AM"));
    assert!(us.time(24, 0).is_none());
    let ar = Locale::parse("ar").unwrap();
    assert_eq!(ar.leading(100, 30, 4), 66);
    assert_eq!(us.leading(100, 30, 4), 4);
    assert_eq!(ar.leading(10, 30, 4), 0);
}
#[test]
fn each_cursor_has_a_hotspot_ink_and_outline() {
    for c in Cursor::ALL {
        let (x, y) = c.hotspot();
        assert!(x < 24 && y < 24);
        let mut mask = Vec::new();
        for j in 0..24 {
            for i in 0..24 {
                mask.push(c.sample(i, j))
            }
        }
        assert!(mask.contains(&Some(true)) && mask.contains(&Some(false)) && mask.contains(&None));
        assert_eq!(c.sample(255, 255), None);
    }
}
