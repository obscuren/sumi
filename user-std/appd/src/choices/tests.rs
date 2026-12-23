use super::*;
#[test]
fn choices_are_private_to_one_user_and_survive_damage() {
    let dir = std::env::temp_dir().join(format!("sumi-choices-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join(NAME);
    let app = |origin, name: &str| App {
        id: "org.edit".into(),
        at: Location::new(origin, name).unwrap(),
    };
    assert_eq!(Choices::load(&dir, 7).unwrap(), Choices::default());
    std::fs::write(dir.join("handlers"), b"old").unwrap();
    let mut c = Choices::default();
    c.types
        .insert("text/plain".into(), app(Origin::System, "Edit.app"));
    c.types
        .insert("text/x-rust".into(), app(Origin::Home, "Édit mine.app"));
    c.extensions
        .insert("dup".into(), "application/x-dup".into());
    c.save(&dir, 7).unwrap();
    assert!(!dir.join("handlers").exists());
    assert_eq!(Choices::load(&dir, 7).unwrap(), c);
    assert_eq!(Choices::load(&dir, 8).unwrap(), Choices::default());
    let good = std::fs::read(&file).unwrap();
    for at in 0..good.len() {
        let mut bad = good.clone();
        bad[at] ^= 1;
        std::fs::write(&file, bad).unwrap();
        assert_eq!(
            Choices::load(&dir, 7).unwrap(),
            Choices::default(),
            "byte {at}"
        );
        std::fs::write(&file, &good[..at]).unwrap();
        assert_eq!(
            Choices::load(&dir, 7).unwrap(),
            Choices::default(),
            "cut at {at}"
        );
    }
    // Both kinds of row count towards the limit.
    for n in c.types.len() + c.extensions.len()..LIMIT {
        c.types
            .insert(format!("text/t{n}"), app(Origin::Home, "Two.app"));
    }
    c.save(&dir, 7).unwrap();
    assert_eq!(Choices::load(&dir, 7).unwrap(), c);
    let mut more = c.clone();
    more.extensions.insert("more".into(), "text/plain".into());
    assert_eq!(
        more.save(&dir, 7).unwrap_err().kind(),
        io::ErrorKind::StorageFull
    );
    assert_eq!(Choices::load(&dir, 7).unwrap(), c);
    // The longest names there can be still fit.
    let long = "x".repeat(251) + ".app";
    c.types.clear();
    c.extensions.clear();
    for n in 0..LIMIT {
        let mut a = app(Origin::Home, &long);
        a.id = "i".repeat(255);
        c.types.insert(format!("{n:0>255}"), a);
    }
    c.save(&dir, 7).unwrap();
    assert_eq!(Choices::load(&dir, 7).unwrap(), c);
    c.extensions.clear();
    c.types.pop_first();
    c.extensions.insert("e".repeat(256), "text/plain".into());
    assert!(c.save(&dir, 7).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}
#[test]
fn a_failed_read_is_not_an_empty_table() {
    let dir = std::env::temp_dir().join(format!("sumi-choices-read-{}", std::process::id()));
    // Opening or reading a folder as a file fails.
    std::fs::create_dir_all(dir.join(NAME)).unwrap();
    assert!(Choices::load(&dir, 7).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}
/// The check before a trial system starts reads these records too
/// (crates/sumi-kurafs/src/pool/compat/data/desktop.rs) and must agree.
#[test]
fn every_example_is_read_as_the_storage_check_reads_it() {
    for (what, good, payload) in examples() {
        let mut b = MAGIC.to_vec();
        b.extend(7u32.to_le_bytes());
        b.extend(&payload);
        b.extend(blake3::hash(&b).as_bytes());
        assert_eq!(decode(&b, 7).is_some(), good, "{what}: {payload:?}");
    }
}
/// Records of `choices` after its tag and user ID, and whether they are good.
/// The same list is in crates/sumi-kurafs/src/pool/compat/tests.rs.
/// Change both together: a record that only one side accepts either blocks a trial system
/// for a healthy account or lets a damaged one pass.
fn examples() -> Vec<(&'static str, bool, Vec<u8>)> {
    // One app for a type: its type, ID, origin and folder. Then one extension.
    let app = |b: &mut Vec<u8>, mime: &[u8], id: &[u8], origin: u8, folder: &[u8]| {
        for text in [mime, id] {
            b.push(text.len() as u8);
            b.extend(text);
        }
        b.push(origin);
        b.push(folder.len() as u8);
        b.extend(folder);
    };
    let one = |mime: &[u8], id: &[u8], origin, folder: &[u8]| {
        let mut b = [1, 0, 0, 0].to_vec();
        app(&mut b, mime, id, origin, folder);
        b
    };
    let folder = |name: &[u8]| one(b"text/plain", b"org.edit", 0, name);
    let many = |apps: u16, extensions: u16| {
        let mut b = apps.to_le_bytes().to_vec();
        b.extend(extensions.to_le_bytes());
        for n in 0..apps {
            app(&mut b, &n.to_be_bytes(), b"org.two", 0, b"Two.app");
        }
        for n in 0..extensions {
            b.push(2);
            b.extend([b'a' + (n >> 5) as u8, b'A' + (n & 31) as u8]);
            b.extend(b"\x0atext/plain");
        }
        b
    };
    let long = [&[b'x'; 251][..], b".app"].concat();
    let mut list = [
        ("empty", true, [0, 0, 0, 0].to_vec()),
        ("types and extensions", true, many(2, 2)),
        ("extensions only", true, many(0, 3)),
        ("as many rows as fit", true, many(100, 156)),
        ("one type too many", false, many(101, 156)),
        ("one extension too many", false, many(100, 157)),
        ("counts that overflow", false, [0xff; 4].to_vec()),
        (
            "a system app",
            true,
            one(b"text/plain", b"org.edit", 1, b"Edit.app"),
        ),
        (
            "an unknown origin",
            false,
            one(b"text/plain", b"org.edit", 2, b"Edit.app"),
        ),
        // appd compares these with real apps and types later, so any text is good.
        ("empty texts", true, one(b"", b"", 0, b"Edit.app")),
        (
            "a type with a line end",
            true,
            one(b"a\nb", b"no id", 0, b"Edit.app"),
        ),
        (
            "a type that is no text",
            false,
            one(b"\xff", b"org.edit", 0, b"Edit.app"),
        ),
        (
            "an ID that is no text",
            false,
            one(b"text/plain", b"\xc3", 0, b"Edit.app"),
        ),
        ("the longest folder", true, folder(&long)),
        (
            "a folder with other letters",
            true,
            folder("\u{c9}dit mine.app".as_bytes()),
        ),
        ("the same type twice", false, {
            let mut b = [2, 0, 0, 0].to_vec();
            app(&mut b, b"text/plain", b"org.edit", 0, b"Edit.app");
            app(&mut b, b"text/plain", b"org.two", 1, b"Two.app");
            b
        }),
        (
            "the same extension twice",
            false,
            b"\0\0\x02\0\x01a\x01b\x01a\x01c".to_vec(),
        ),
        ("the same text as type and extension", true, {
            let mut b = [1, 0, 1, 0].to_vec();
            app(&mut b, b"a", b"b", 0, b"Edit.app");
            b.extend(b"\x01a\x01b");
            b
        }),
        (
            "an extension that is no text",
            false,
            b"\0\0\x01\0\x01\xff\x01b".to_vec(),
        ),
        (
            "a meaning that is no text",
            false,
            b"\0\0\x01\0\x01a\x01\xff".to_vec(),
        ),
        ("a byte too many", false, [0, 0, 0, 0, 0].to_vec()),
        ("a row too many", false, {
            let mut b = many(1, 0);
            b.extend(b"\x01a\x01b");
            b
        }),
    ]
    .to_vec();
    for name in [
        &b"Edit"[..],
        b"",
        b".app",
        b" .app",
        b"..app",
        b".Edit.app",
        b"a/b.app",
        b"a\\b.app",
        b"a\nb.app",
        b"\xff.app",
        "a\u{202e}b.app".as_bytes(),
        "a\u{200e}b.app".as_bytes(),
        "a\u{2028}b.app".as_bytes(),
        "a\u{2066}b.app".as_bytes(),
        "a\u{61c}b.app".as_bytes(),
        "a\u{feff}b.app".as_bytes(),
    ] {
        list.push(("a bad folder", false, folder(name)));
    }
    let whole = many(2, 1);
    for n in 0..whole.len() {
        list.push(("cut short", false, whole[..n].to_vec()));
    }
    list
}
