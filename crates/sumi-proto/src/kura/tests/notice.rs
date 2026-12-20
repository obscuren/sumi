use super::*;
use crate::kura::notice::{
    DETAIL_MAX, FILE_DAMAGED, FILE_REPAIRED, LAST_REASON, UNASSIGNED_TEXT, cut_shown,
    escape_hidden, hidden,
};

/// Raw bytes, bypassing the encoder's own checks.
fn raw(id: u64, kind: u8, number: u64, utc: u64, detail: &[u8]) -> Vec<u8> {
    let mut b = [0; HEADER_LEN];
    Header::new(NOTICE).encode(&mut b).unwrap();
    let mut v = b.to_vec();
    v.extend_from_slice(&id.to_le_bytes());
    v.push(kind);
    v.extend_from_slice(&number.to_le_bytes());
    v.extend_from_slice(&utc.to_le_bytes());
    v.push(detail.len() as u8);
    v.extend_from_slice(detail);
    v
}

#[test]
fn file_integrity_notices_decode_and_can_be_acknowledged() {
    let mut b = [0; 256];
    let mut titles = Vec::new();
    for kind in [FILE_REPAIRED, FILE_DAMAGED] {
        // An unknown clock is zero, as for every other notice kind.
        for utc in [0, 1_800_000_000_000_000_000] {
            let n = Notice {
                id: 7,
                kind,
                utc,
                detail: "/home/test/a b.txt".into(),
                ..Default::default()
            };
            let len = n.encode(&mut b).unwrap();
            assert_eq!(Notice::decode(&b[..len]), Ok(n.clone()));
            assert_eq!(
                Notice::decode(&raw(7, kind, 0, utc, b"/home/test/a b.txt")),
                Ok(n.clone())
            );
            for end in 0..len {
                assert_eq!(Notice::decode(&b[..end]), Err(BAD_MESSAGE));
            }
            assert_eq!(Notice::decode(&b[..=len]), Err(BAD_MESSAGE));
            titles.push(n.text().unwrap());
        }
        // The client acknowledges exactly this row with kind zero.
        let ack = Notice {
            id: 7,
            ..Default::default()
        };
        let len = ack.encode(&mut b).unwrap();
        assert_eq!(Notice::decode(&b[..len]), Ok(ack));
    }
    assert_eq!(FILE_REPAIRED, 18);
    assert_eq!(FILE_DAMAGED, 19);
    // The owner's display leads with the file's own name.
    assert_eq!(titles[0], "a b.txt repaired");
    assert_eq!(titles[2], "a b.txt damaged");
}

#[test]
fn file_integrity_text_names_the_file_first() {
    for (detail, name) in [
        ("/home/test/deep/notes.txt", "notes.txt"),
        ("/home/test/dir/", "dir"),
        ("/", "/"),
    ] {
        let n = Notice {
            id: 7,
            kind: FILE_DAMAGED,
            detail: detail.into(),
            ..Default::default()
        };
        assert_eq!(n.file_name(), name);
        assert_eq!(n.text().unwrap(), format!("{name} damaged"));
        assert_eq!(n.detail, detail, "the full path stays in the detail");
    }
}

#[test]
fn a_long_name_keeps_the_verb_and_a_detail_without_a_path_shows_the_summary() {
    let n = |kind, detail: &str| Notice {
        id: 7,
        kind,
        detail: detail.into(),
        ..Default::default()
    };
    // 16 characters of the name at most: its start, an ellipsis, its end.
    let long = n(FILE_REPAIRED, "/home/test/quarterly-report-final.pdf");
    assert_eq!(long.text().unwrap(), "quarter…inal.pdf repaired");
    let exact = n(FILE_DAMAGED, "/home/test/sixteen-chars-ok");
    assert_eq!(exact.text().unwrap(), "sixteen-chars-ok damaged");
    let wide = n(
        FILE_DAMAGED,
        "/home/test/名前名前名前名前名前名前名前名前.txt",
    );
    let text = wide.text().unwrap();
    assert_eq!(text.chars().count(), 16 + " damaged".len(), "{text}");
    assert!(
        text.starts_with("名前名前名前名") && text.ends_with("前.txt damaged"),
        "{text}"
    );
    // The service's fixed text for a file it cannot name.
    for kind in [FILE_REPAIRED, FILE_DAMAGED] {
        let unnamed = n(kind, "(file no longer reachable)");
        assert_eq!(unnamed.text().unwrap(), unnamed.summary().unwrap());
    }
}

#[test]
fn file_integrity_notices_name_one_file_within_the_detail_limit() {
    let mut b = [0; 256];
    let longest = "a".repeat(DETAIL_MAX);
    for kind in [FILE_REPAIRED, FILE_DAMAGED] {
        let n = Notice {
            id: 7,
            kind,
            utc: 1,
            detail: longest.clone(),
            ..Default::default()
        };
        let len = n.encode(&mut b).unwrap();
        assert_eq!(Notice::decode(&b[..len]), Ok(n));
        let mut long = raw(7, kind, 0, 1, &[b'a'; DETAIL_MAX + 1]);
        assert_eq!(Notice::decode(&long), Err(BAD_MESSAGE));
        long.truncate(long.len() - 1);
        long[HEADER_LEN + 25] = DETAIL_MAX as u8;
        assert!(Notice::decode(&long).is_ok());
    }
}

#[test]
fn file_integrity_notices_refuse_blank_or_control_details_and_counts() {
    let mut b = [0; 256];
    for kind in [FILE_REPAIRED, FILE_DAMAGED] {
        for (id, number, detail) in [
            (0, 0, &b"/home/test/a"[..]),
            (7, 1, b"/home/test/a"),
            (7, u64::MAX, b"/home/test/a"),
            (7, 0, b""),
            (7, 0, b" "),
            (7, 0, b"/home/test/a\nb"),
            (7, 0, b"/home/test/\x1b[2Ja"),
            (7, 0, b"/home/test/a\0"),
            (7, 0, b"/home/test/\x7f"),
            (7, 0, "/home/test/\u{85}".as_bytes()),
        ] {
            assert_eq!(
                Notice::decode(&raw(id, kind, number, 1, detail)),
                Err(BAD_MESSAGE),
                "kind {kind} id {id} number {number} detail {detail:?}"
            );
            let n = Notice {
                id,
                kind,
                number,
                utc: 1,
                detail: String::from_utf8(detail.to_vec()).unwrap(),
            };
            assert_eq!(n.encode(&mut b), Err(BAD_MESSAGE), "{n:?}");
        }
    }
    // Older kinds keep their detail and number, and may leave it empty.
    for detail in ["/home/test/a", ""] {
        let n = Notice {
            id: 3,
            kind: 13,
            number: 2,
            utc: 1,
            detail: detail.into(),
        };
        let len = n.encode(&mut b).unwrap();
        assert_eq!(Notice::decode(&b[..len]), Ok(n.clone()));
        assert_eq!(n.text().as_deref(), Some("File purged"));
    }
}

#[test]
fn admin_history_kinds_never_cross_the_wire_and_newer_ones_only_decode() {
    let mut b = [0; 256];
    // Every reason the service assigns (1 to 22) that owners do not get is
    // administrator history only, even with a detail: it never decodes,
    // so a client never shows it.
    let owners = [3, 11, 12, 13, 15, FILE_REPAIRED, FILE_DAMAGED];
    for kind in (1..=LAST_REASON).filter(|k| !owners.contains(k)) {
        assert_eq!(Notice::decode(&raw(7, kind, 0, 1, b"")), Err(BAD_MESSAGE));
        assert_eq!(Notice::decode(&raw(7, kind, 0, 1, b"/a")), Err(BAD_MESSAGE));
        let n = Notice {
            id: 7,
            kind,
            utc: 1,
            ..Default::default()
        };
        assert_eq!(n.text(), None);
        assert_eq!(n.encode(&mut b), Err(BAD_MESSAGE), "kind {kind}");
    }
    assert_eq!(LAST_REASON, 22);
    // A kind newer than this build (above the last reason it knows) still
    // decodes with a generic line, so a client can show and acknowledge it
    // and the owner's queue, oldest first, never wedges behind it. A
    // service only sends kinds it knows.
    for kind in [LAST_REASON + 1, 100, u8::MAX] {
        for detail in [&b""[..], b"/a"] {
            let n = Notice::decode(&raw(7, kind, 4, 1, detail)).unwrap();
            assert_eq!((n.id, n.kind, n.number), (7, kind, 4));
            assert_eq!(n.summary(), None);
            assert_eq!(n.text().as_deref(), Some(UNASSIGNED_TEXT));
        }
        assert_eq!(Notice::decode(&raw(0, kind, 0, 1, b"")), Err(BAD_MESSAGE));
        // The detail rules are the same as for every kind.
        assert_eq!(
            Notice::decode(&raw(7, kind, 0, 1, b"a\nb")),
            Err(BAD_MESSAGE)
        );
        assert_eq!(
            Notice::decode(&raw(7, kind, 0, 1, &[0xff])),
            Err(BAD_MESSAGE)
        );
        let n = Notice {
            id: 7,
            kind,
            utc: 1,
            ..Default::default()
        };
        assert_eq!(n.encode(&mut b), Err(BAD_MESSAGE), "kind {kind}");
    }
    // Empty replies carry nothing but an optional acknowledged ID.
    assert_eq!(Notice::decode(&raw(0, 0, 0, 1, b"")), Err(BAD_MESSAGE));
    assert_eq!(Notice::decode(&raw(0, 0, 0, 0, b"x")), Err(BAD_MESSAGE));
    assert_eq!(Notice::decode(&raw(7, 3, 0, 0, b"a\nb")), Err(BAD_MESSAGE));
    // Over-long and non-UTF-8 details are malformed.
    let mut long = raw(7, 3, 0, 0, &[b'a'; 161]);
    assert_eq!(Notice::decode(&long), Err(BAD_MESSAGE));
    long.truncate(long.len() - 161 + 160);
    long[HEADER_LEN + 25] = 160;
    assert!(Notice::decode(&long).is_ok());
    assert_eq!(Notice::decode(&raw(7, 3, 0, 0, &[0xff])), Err(BAD_MESSAGE));
    let n = Notice {
        id: 7,
        kind: 3,
        detail: "a".repeat(161),
        ..Default::default()
    };
    assert_eq!(n.encode(&mut b), Err(BAD_MESSAGE));
}

#[test]
fn hidden_characters_are_escaped_for_display_and_nothing_else() {
    // Controls, bidi embeddings, overrides and isolates, zero-width and
    // other format (Cf) characters, line separators and tags.
    for c in [
        '\n',
        '\u{1b}',
        '\u{7f}',
        '\u{85}',
        '\u{ad}',
        '\u{600}',
        '\u{61c}',
        '\u{70f}',
        '\u{180e}',
        '\u{200b}',
        '\u{200e}',
        '\u{2028}',
        '\u{202a}',
        '\u{202e}',
        '\u{2066}',
        '\u{2069}',
        '\u{feff}',
        '\u{fffb}',
        '\u{110bd}',
        '\u{1d173}',
        '\u{e0001}',
        '\u{e0041}',
        '\u{e007f}',
        // Default ignorable: combining grapheme joiner, Hangul fillers,
        // variation selectors; and the blank Braille pattern.
        '\u{34f}',
        '\u{115f}',
        '\u{3164}',
        '\u{ffa0}',
        '\u{fe0f}',
        '\u{e0100}',
        '\u{e01ef}',
        '\u{2800}',
    ] {
        assert!(hidden(c), "{:x}", c as u32);
        let shown = escape_hidden(&format!("a{c}b"));
        assert_eq!(shown, format!("a\\u{{{:x}}}b", c as u32));
        assert!(!shown.chars().any(hidden));
        // Escaping what was escaped changes nothing.
        assert_eq!(escape_hidden(&shown), shown);
    }
    for c in ['a', ' ', '\\', '·', 'é', '名', '…', '\u{2030}', '\u{1f600}'] {
        assert!(!hidden(c), "{c:?}");
    }
    assert_eq!(escape_hidden("/home/me/a\\b · c"), "/home/me/a\\b · c");
}

#[test]
fn a_cut_never_splits_an_escape() {
    // "a" then 8-byte escapes: 1 + 8k never lands on 95.
    let s = escape_hidden(&format!("a{}", "\u{202e}".repeat(20)));
    for max in [95, 90, 89, 2, 1] {
        let cut = cut_shown(&s, max);
        assert!(cut.len() <= max, "{max}");
        assert_eq!((cut.len() - 1) % 8, 0, "{max}: {cut}");
    }
    assert_eq!(cut_shown(&s, 95).len(), 89);
    // A cut right after an escape keeps it whole.
    assert_eq!(cut_shown(&s, 89).len(), 89);
    // A cut inside a character still lands on a boundary; plain text and
    // a whole string are cut as before.
    assert_eq!(cut_shown("éé", 3), "é");
    assert_eq!(cut_shown("abcdef", 4), "abcd");
    assert_eq!(cut_shown(&s, s.len()), s);
    // A backslash that starts no escape is kept.
    assert_eq!(cut_shown("a\\bc", 3), "a\\b");
}
