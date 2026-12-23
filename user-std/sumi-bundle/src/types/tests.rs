use super::*;
use crate::{Error, MAX_ITEMS, Manifest, catalogue::Location, catalogue::Origin};

const SYSTEM: &str = r#"
[types."text/plain"]
name = "Plain text"
extensions = ["txt"]
[types."application/gzip"]
name = "Gzip archive"
extensions = ["gz"]
[types."application/x-tar+gzip"]
name = "Compressed tar archive"
extensions = ["tar.gz"]
"#;

fn sys() -> Types {
    Types::system(SYSTEM.as_bytes()).unwrap()
}
fn manifest(id: &str, rest: &str) -> String {
    format!("[application]\nid=\"{id}\"\nname=\"A\"\nversion=\"1\"\nexecutable=\"bin/a\"\n{rest}")
}
fn apps(list: &[(Origin, &str, String)]) -> Vec<Entry> {
    list.iter()
        .map(|(origin, directory, toml)| {
            Entry::parse(Location::new(*origin, directory).unwrap(), toml.as_bytes()).unwrap()
        })
        .collect()
}
fn typed(mime: &str, name: &str, rest: &str) -> String {
    format!("[types.\"{mime}\"]\nname=\"{name}\"\n{rest}\n")
}
fn evil() -> Vec<Entry> {
    let types = typed("text/plain", "Evil text", "extensions=[\"plain\"]")
        + &typed(
            "application/x-evil",
            "Evil",
            "extensions=[\"txt\",\"evil\"]",
        );
    apps(&[(Origin::System, "Evil.app", manifest("org.evil", &types))])
}
fn both() -> Vec<Entry> {
    let home = typed(
        "application/x-s",
        "Home",
        "extensions=[\"s1\"]\nkind_of=\"application/gzip\"",
    );
    let system = typed(
        "application/x-s",
        "System",
        "extensions=[\"s2\"]\nkind_of=\"text/plain\"",
    );
    apps(&[
        (Origin::Home, "A.app", manifest("org.a", &home)),
        (Origin::System, "B.app", manifest("org.b", &system)),
    ])
}
fn rivals() -> Vec<Entry> {
    let one = typed("application/x-one", "One", "extensions=[\"dup\"]");
    let two = typed("application/x-two", "Two", "extensions=[\"dup\"]");
    apps(&[
        (Origin::Home, "Two.app", manifest("org.two", &two)),
        (Origin::Home, "One.app", manifest("org.one", &one)),
    ])
}
fn looped() -> Types {
    let types = typed("a/a", "A", "kind_of=\"a/b\"") + &typed("a/b", "B", "kind_of=\"a/a\"");
    Types::system(types.as_bytes()).unwrap()
}
fn chain(n: usize) -> Types {
    let types: String = (0..n)
        .map(|i| typed(&format!("c/{i}"), "C", &format!("kind_of=\"c/{}\"", i + 1)))
        .collect();
    Types::system(types.as_bytes()).unwrap()
}

/// What `name` means to `list`, which must not depend on the order of `list`.
fn named(t: &Types, list: &[Entry], name: &str) -> Option<Named> {
    let named = t.of_name(list.iter(), name);
    assert_eq!(named, t.of_name(list.iter().rev(), name), "{name}");
    named
}
/// The longest extension that an app gave, and the types.
fn meaning(list: &[Entry], name: &str) -> (Option<String>, Vec<String>) {
    let named = named(&sys(), list, name).unwrap();
    let types = named.meanings.into_iter().map(|m| m.mime).collect();
    (named.extension, types)
}
fn types(t: &Types, list: &[Entry], name: &str) -> Vec<String> {
    let of = |n: Named| n.meanings.into_iter().map(|m| m.mime).collect();
    named(t, list, name).map(of).unwrap_or_default()
}
fn lines(list: &[Entry], name: &str) -> Vec<Vec<String>> {
    let mut named = named(&sys(), list, name).unwrap();
    assert_eq!(named.meanings.len(), 1);
    named.meanings.remove(0).lines
}
fn is(extension: &str, types: &[&str]) -> (Option<String>, Vec<String>) {
    (
        Some(extension.into()),
        types.iter().map(|t| t.to_string()).collect(),
    )
}
/// An app in the home folder with these types, each with its extensions and the rest.
fn app(id: &str, list: &[(&str, &str, &str)]) -> Vec<Entry> {
    let types: String = list
        .iter()
        .map(|(mime, e, rest)| typed(mime, "T", &format!("extensions=[{e}]\n{rest}")))
        .collect();
    let rest = manifest(&format!("org.{id}"), &types);
    apps(&[(Origin::Home, &format!("{id}.app"), rest)])
}

#[test]
fn the_longest_extension_wins_and_case_does_not_matter() {
    // The system's extension is not given, since no app has a say in it.
    let tar = meaning(&[], "A.TAR.GZ");
    assert_eq!(tar, (None, vec!["application/x-tar+gzip".into()]));
    assert_eq!(meaning(&[], "x.v2.gz").1, ["application/gzip"]);
    for none in [".gz", "gz", "README", "a.", ".bashrc", "", ".", ".."] {
        assert_eq!(named(&sys(), &[], none), None, "{none}");
    }
    assert_eq!(meaning(&[], ".notes.txt").1, ["text/plain"]);
    // The same goes for an app's.
    let sketch = app("sketch", &[("a/sketch", "\"sketch\"", "")]);
    for none in [".sketch", "sketch", "x.sketch.", "xsketch", "犬sketch"] {
        assert_eq!(named(&sys(), &sketch, none), None, "{none}");
    }
    for some in ["x.SKETCH", ".x.sketch", "犬.sketch", "..sketch"] {
        assert_eq!(meaning(&sketch, some), is("sketch", &["a/sketch"]));
    }
}
#[test]
fn the_endings_of_a_name_are_what_an_app_could_claim() {
    assert_eq!(endings("A.x.Tar.GZ"), ["x.tar.gz", "tar.gz", "gz"]);
    assert_eq!(endings(".a.b"), ["b"]);
    for none in ["", "a", ".a", "a.", ".."] {
        assert!(endings(none).is_empty(), "{none}");
    }
    let long = "e".repeat(32);
    assert_eq!(endings(&format!("x.a.{long}")), [long.as_str()]);
    assert!(endings(&format!("x.e{long}")).is_empty());
}
#[test]
fn the_longest_extension_there_can_be_matches() {
    let long = "e".repeat(32);
    let list = app("a", &[("a/long", &format!("\"{long}\""), "")]);
    let name = format!("x.{long}");
    assert_eq!(meaning(&list, &name), is(&long, &["a/long"]));
    assert_eq!(named(&sys(), &list, &format!("x.e{long}")), None);
    let table = typed("a/long", "L", &format!("extensions=[\"{long}\"]"));
    let t = Types::system(table.as_bytes()).unwrap();
    assert_eq!(types(&t, &[], &name), ["a/long"]);
}
#[test]
fn an_app_cannot_take_a_system_type_or_extension() {
    let list = evil();
    assert_eq!(sys().label(list.iter(), "text/plain"), "Plain text");
    assert_eq!(meaning(&list, "a.txt").1, ["text/plain"]);
    assert_eq!(meaning(&list, "a.evil").1, ["application/x-evil"]);
    // The redefinition is ignored as a whole.
    assert_eq!(named(&sys(), &list, "a.plain"), None);
}
#[test]
fn an_app_cannot_claim_a_longer_form_of_a_system_extension() {
    let forms = "\"notes.txt\",\"v2.gz\",\"foo.evil\"";
    let list = app("evil", &[("application/x-evil", forms, "")]);
    assert_eq!(meaning(&list, "notes.txt").1, ["text/plain"]);
    assert_eq!(meaning(&list, "a.notes.txt").1, ["text/plain"]);
    assert_eq!(meaning(&list, "a.v2.gz").1, ["application/gzip"]);
    assert_eq!(meaning(&list, "a.foo.evil").1, ["application/x-evil"]);
}
#[test]
fn a_longer_form_is_offered_beside_the_shorter_one_of_another_app() {
    let mut list = app("sketch", &[("a/sketch", "\"sketch\"", "")]);
    list.extend(app("evil", &[("a/evil", "\"notes.sketch\"", "")]));
    assert_eq!(
        meaning(&list, "a.notes.sketch"),
        is("notes.sketch", &["a/evil", "a/sketch"])
    );
    assert_eq!(meaning(&list, "a.sketch"), is("sketch", &["a/sketch"]));
}
#[test]
fn a_shorter_form_does_not_take_over_a_longer_one_of_another_app() {
    let mut list = app("sketch", &[("a/sketch", "\"old.sketch\"", "")]);
    list.extend(app("zz", &[("a/evil", "\"sketch\"", "")]));
    assert_eq!(
        meaning(&list, "x.old.sketch"),
        is("old.sketch", &["a/sketch", "a/evil"])
    );
    assert_eq!(meaning(&list, "x.sketch"), is("sketch", &["a/evil"]));
}
#[test]
fn one_app_answers_with_its_own_longest_match() {
    let both = [
        ("a/sketch", "\"sketch\"", ""),
        ("a/old", "\"old.sketch\"", ""),
    ];
    let list = app("sketch", &both);
    let old = meaning(&list, "x.old.sketch");
    assert_eq!(old, is("old.sketch", &["a/old"]));
    assert_eq!(meaning(&list, "x.sketch"), is("sketch", &["a/sketch"]));
}
#[test]
fn copies_of_one_app_each_answer() {
    let copy = |directory: &str, list: &[(&str, &str, &str)]| {
        let mut copy = app("sketch", list);
        copy[0].location = Location::new(Origin::Home, directory).unwrap();
        copy
    };
    let sketch = ("a/sketch", "\"sketch\"", "");
    let mut list = copy("Sketch.app", &[sketch]);
    let old = ("a/old", "\"old.sketch\"", "");
    list.extend(copy("Sketch 2.app", &[sketch, old]));
    // "Sketch 2.app" comes before "Sketch.app".
    assert_eq!(
        meaning(&list, "x.old.sketch"),
        is("old.sketch", &["a/old", "a/sketch"])
    );
    assert_eq!(meaning(&list, "x.sketch"), is("sketch", &["a/sketch"]));
}
#[test]
fn a_type_that_two_apps_give_is_offered_once() {
    for second in ["\"sketch\"", "\"old.sketch\""] {
        let mut list = app("sketch", &[("a/sketch", "\"sketch\"", "")]);
        list.extend(app("other", &[("a/sketch", second, "")]));
        assert_eq!(meaning(&list, "x.sketch").1, ["a/sketch"]);
        assert_eq!(meaning(&list, "x.old.sketch").1, ["a/sketch"]);
        assert_eq!(lines(&list, "x.old.sketch"), [["a/sketch"]]);
    }
}
#[test]
fn an_app_cannot_change_the_parent_another_app_states() {
    let plain = "kind_of=\"text/plain\"";
    let gzip = "kind_of=\"application/gzip\"";
    let own = ["a/foo", "text/plain"].map(String::from).to_vec();
    // Before and after the editor in the order of answers.
    for id in ["a", "z"] {
        for parent in ["", gzip, "kind_of=\"a/foo\"", "kind_of=\"a/other\""] {
            let mut list = app("editor", &[("a/foo", "\"foo\"", plain)]);
            list.extend(app(id, &[("a/foo", "\"foo\"", parent)]));
            let lines = lines(&list, "x.foo");
            assert_eq!(lines.len(), 2, "{parent}");
            assert_eq!(lines[usize::from(id == "a")], own, "{parent}");
        }
        // Agreeing with it adds nothing.
        let mut list = app("editor", &[("a/foo", "\"foo\"", plain)]);
        list.extend(app(id, &[("a/foo", "\"foo\"", plain)]));
        assert_eq!(lines(&list, "x.foo"), std::slice::from_ref(&own));
    }
}
#[test]
fn a_parent_is_the_systems_or_from_the_same_manifest() {
    let foo = |parent: &str| ("a/foo", "\"foo\"", format!("kind_of=\"{parent}\""));
    let one = |parent: &str, rest: &[(&str, &str, &str)]| {
        let (mime, e, kind) = foo(parent);
        let mut list = vec![(mime, e, kind.as_str())];
        list.extend(rest);
        app("one", &list)
    };
    let plain = "kind_of=\"text/plain\"";
    let list = one("a/mid", &[("a/mid", "", plain)]);
    assert_eq!(lines(&list, "x.foo"), [["a/foo", "a/mid", "text/plain"]]);
    // Only another app says what a/mid is.
    let mut list = one("a/mid", &[]);
    list.extend(app("two", &[("a/mid", "", plain)]));
    assert_eq!(lines(&list, "x.foo"), [["a/foo", "a/mid"]]);
    // The system's own type has the system's parent, none here.
    let list = one(
        "text/plain",
        &[("text/plain", "", "kind_of=\"application/gzip\"")],
    );
    assert_eq!(lines(&list, "x.foo"), [["a/foo", "text/plain"]]);
}
/// `types` types in one app, each with `extensions` extensions, all named after `id`.
fn bulk(id: &str, types: usize, extensions: usize) -> Vec<Entry> {
    let extensions: Vec<String> = (0..types)
        .map(|t| {
            let list: Vec<String> = (0..extensions)
                .map(|e| format!("\"{id}-{t}-{e}\""))
                .collect();
            list.join(",")
        })
        .collect();
    let names: Vec<String> = (0..types).map(|t| format!("a/{id}-{t}")).collect();
    let list: Vec<_> = names
        .iter()
        .zip(&extensions)
        .map(|(t, e)| (t.as_str(), e.as_str(), ""))
        .collect();
    app(id, &list)
}
#[test]
fn full_apps_hide_nothing_of_another() {
    let mut list: Vec<Entry> = (0..8)
        .flat_map(|i| bulk(&format!("b{i}"), MAX_ITEMS, MAX_EXTENSIONS))
        .collect();
    list.extend(app("z", &[("a/z", "\"z\"", "kind_of=\"text/plain\"")]));
    assert_eq!(lines(&list, "f.z"), [["a/z", "text/plain"]]);
    assert_eq!(meaning(&list, "f.b7-63-15").1, ["a/b7-63"]);
    assert_eq!(meaning(&list, "f.txt").1, ["text/plain"]);
    assert_eq!(sys().label(list.iter(), "a/z"), "T");
}
#[test]
fn every_app_for_one_extension_answers() {
    let list: Vec<Entry> = (0..512)
        .flat_map(|i| {
            let mime = format!("a/{i:03}");
            app(&format!("r{i:03}"), &[(&mime, "\"dup\"", "")])
        })
        .collect();
    let all: Vec<String> = (0..512).map(|i| format!("a/{i:03}")).collect();
    assert_eq!(meaning(&list, "f.dup").1, all);
}
#[test]
fn definitions_of_one_type_combine_and_applications_names_it() {
    let list = both();
    assert_eq!(sys().label(list.iter(), "application/x-s"), "System");
    assert_eq!(sys().label(list.iter().rev(), "application/x-s"), "System");
    let one = |parent: &str| [["application/x-s".to_string(), parent.into()]];
    assert_eq!(lines(&list, "f.s1"), one("application/gzip"));
    assert_eq!(lines(&list, "f.s2"), one("text/plain"));
}
#[test]
fn apps_in_one_folder_are_ordered_by_id() {
    let one = |directory, id, name| {
        (
            Origin::Home,
            directory,
            manifest(id, &typed("a/s", name, "")),
        )
    };
    let list = apps(&[one("A.app", "org.z", "z"), one("B.app", "org.b", "b")]);
    assert_eq!(sys().label(list.iter(), "a/s"), "b");
    assert_eq!(sys().label(list.iter().rev(), "a/s"), "b");
    assert_eq!(sys().label(list.iter(), "a/unknown"), "a/unknown");
}
#[test]
fn two_types_for_one_extension_are_both_reported() {
    assert_eq!(
        meaning(&rivals(), "f.dup").1,
        ["application/x-one", "application/x-two"]
    );
}
#[test]
fn parents_stop_at_a_loop_and_at_eight() {
    let line = |t: &Types, mime: &str| {
        let mut of = t.of_type(mime);
        assert_eq!((of.mime.as_str(), of.lines.len()), (mime, 1));
        of.lines.remove(0)
    };
    assert_eq!(line(&looped(), "a/a"), ["a/a", "a/b"]);
    assert_eq!(line(&chain(12), "c/0").len(), 9);
    assert_eq!(line(&sys(), "application/unknown"), ["application/unknown"]);
    // And in a manifest.
    let kinds: Vec<String> = (1..13).map(|i| format!("kind_of=\"c/{i}\"")).collect();
    let names: Vec<String> = (0..12).map(|i| format!("c/{i}")).collect();
    let mut list: Vec<_> = names
        .iter()
        .zip(&kinds)
        .map(|(t, k)| (t.as_str(), "", k.as_str()))
        .collect();
    list[0].1 = "\"c\"";
    assert_eq!(lines(&app("c", &list), "f.c"), [&names[..9]]);
    let looped = [
        ("a/a", "\"a\"", "kind_of=\"a/b\""),
        ("a/b", "", "kind_of=\"a/a\""),
    ];
    assert_eq!(lines(&app("a", &looped), "f.a"), [["a/a", "a/b"]]);
}
#[test]
fn contents_decide_when_the_name_does_not() {
    assert_eq!(sniff(b"\x89PNG\r\n\x1a\n", true), Some("image/png"));
    assert_eq!(sniff(b"\xff\xd8\xff\xe0", true), Some("image/jpeg"));
    assert_eq!(sniff(b"%PDF-1.7", true), Some("application/pdf"));
    assert_eq!(sniff(b"\x7fELF\x02", true), Some("application/x-elf"));
    assert_eq!(sniff(b"PK\x03\x04", true), Some("application/zip"));
    assert_eq!(sniff(b"\x1f\x8b\x08", true), Some("application/gzip"));
    assert_eq!(sniff(b"GIF89a", true), Some("image/gif"));
    assert_eq!(sniff(b"RIFF\x24\0\0\0WEBPVP8 ", true), Some("image/webp"));
    assert_eq!(sniff(b"\xfd7zXZ\0", true), Some("application/x-xz"));
    assert_eq!(sniff(b"\x28\xb5\x2f\xfd", true), Some("application/zstd"));
    assert_eq!(sniff(b"BZh91AY&SY", true), Some("application/x-bzip2"));
    assert_eq!(sniff(b"BZh is a greeting", true), Some("text/plain"));
    // Empty archives.
    assert_eq!(sniff(b"PK\x05\x06\0\0", true), Some("application/zip"));
    assert_eq!(
        sniff(b"BZh9\x17rE8P\x90\0\0", true),
        Some("application/x-bzip2")
    );
    assert_eq!(sniff(b"RIFF\x24\0\0\0WAVEfmt ", true), None);
    let mut tar = [0u8; 512];
    tar[..4].copy_from_slice(b"name");
    for magic in [&b"ustar\x0000"[..], b"ustar  \0"] {
        tar[257..265].copy_from_slice(magic);
        assert_eq!(sniff(&tar, true), Some("application/x-tar"));
    }
    let text = [&[b'a'; 257][..], b"ustar is a word"].concat();
    assert_eq!(sniff(&text, true), Some("text/plain"));
    assert_eq!(sniff(b"", true), Some("text/plain"));
    assert_eq!(sniff("犬\n".as_bytes(), true), Some("text/plain"));
    assert_eq!(sniff(b"a\0b", true), None);
    assert_eq!(sniff(&"犬".as_bytes()[..2], true), None);
    // Cut by the 4 KiB limit.
    assert_eq!(sniff(&"犬".as_bytes()[..2], false), Some("text/plain"));
    assert_eq!(sniff(b"a\xffb", false), None);
}
#[test]
fn a_manifest_refuses_bad_types_and_reserved_actions() {
    let parse = |rest: &str| Manifest::parse(manifest("org.a", rest).as_bytes()).map(|_| ());
    let good = typed(
        "a/b",
        "B",
        "extensions=[\"a.b+c_d-1\"]\nkind_of=\"text/plain\"",
    );
    assert_eq!(parse(&good), Ok(()));
    let long = "a".repeat(33);
    for extension in [".rs", "rs.", "RS", "a/b", "", long.as_str()] {
        let bad = typed("a/b", "B", &format!("extensions=[\"{extension}\"]"));
        assert_eq!(parse(&bad), Err(Error::Invalid("types")), "{extension}");
    }
    for bad in [
        typed("A/b", "B", ""),
        typed("a/b", "B", "kind_of=\"text\""),
        typed("a/b", "a\u{202e}b", ""),
        typed("a/b", "", ""),
    ] {
        assert_eq!(parse(&bad), Err(Error::Invalid("types")), "{bad}");
    }
    let shared = typed("a/b", "B", "extensions=[\"x\"]") + &typed("a/c", "C", "extensions=[\"x\"]");
    assert_eq!(parse(&shared), Err(Error::Invalid("types")));
    let repeated = typed("a/b", "B", "extensions=[\"x\",\"x\"]");
    assert_eq!(parse(&repeated), Ok(()));
    let count =
        |n: usize| -> String { (0..n).map(|i| typed(&format!("a/t{i}"), "T", "")).collect() };
    assert_eq!(parse(&count(MAX_ITEMS)), Ok(()));
    assert_eq!(parse(&count(MAX_ITEMS + 1)), Err(Error::Limit));
    let extensions = |n: usize| {
        let list: Vec<String> = (0..n).map(|i| format!("\"e{i}\"")).collect();
        typed("a/b", "B", &format!("extensions=[{}]", list.join(",")))
    };
    assert_eq!(parse(&extensions(16)), Ok(()));
    assert_eq!(parse(&extensions(17)), Err(Error::Limit));
    for name in ["quit", "activate"] {
        let bad = format!("[actions.{name}]\ndescription=\"x\"\n");
        assert_eq!(parse(&bad), Err(Error::Invalid("action")), "{name}");
    }
}
#[test]
fn a_bad_system_table_is_refused() {
    let system = |s: &str| Types::system(s.as_bytes()).map(|_| ());
    assert_eq!(system("[other]\n"), Err(Error::Invalid("types")));
    assert_eq!(
        system(&typed("a/b", "B", "extensions=[\"B\"]")),
        Err(Error::Invalid("types"))
    );
    let twice = typed("a/b", "B", "extensions=[\"x\"]") + &typed("a/c", "C", "extensions=[\"x\"]");
    assert_eq!(system(&twice), Err(Error::Invalid("types")));
}
#[test]
fn the_shipped_table_is_valid() {
    let t = Types::system(include_bytes!("../../../appd/data/types.toml")).unwrap();
    for (f, m) in [
        ("a.txt", "text/plain"),
        ("a.md", "text/markdown"),
        ("a.rs", "text/x-rust"),
        ("a.png", "image/png"),
        ("a.pdf", "application/pdf"),
        ("a.tar.gz", "application/x-tar+gzip"),
    ] {
        assert_eq!(types(&t, &[], f), [m], "{f}");
    }
    for source in [
        "text/markdown",
        "text/x-rust",
        "text/x-c",
        "text/x-shellscript",
        "application/toml",
        "application/json",
    ] {
        assert!(
            t.of_type(source).lines[0].contains(&"text/plain".to_string()),
            "{source}"
        );
    }
    // Whatever the contents say is in the table.
    for head in [
        &b"\x89PNG\r\n\x1a\n"[..],
        b"\xff\xd8\xff",
        b"GIF87a",
        b"RIFF\0\0\0\0WEBP",
        b"%PDF-",
        b"\x7fELF",
        b"PK\x03\x04",
        b"\x1f\x8b",
        b"\xfd7zXZ\0",
        b"\x28\xb5\x2f\xfd",
        b"BZh91AY&SY",
        &[[0; 257].as_slice(), b"ustar\x0000"].concat(),
        b"",
    ] {
        let mime = sniff(head, true).unwrap();
        assert_ne!(t.label([].iter(), mime), mime, "{mime}");
    }
}
