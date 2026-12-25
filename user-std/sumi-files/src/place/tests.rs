use super::*;

fn place(text: &str) -> Place {
    let root = Place::root();
    Place::parse(text, &root, &root).unwrap()
}

fn parsed(text: &str) -> Result<String, BadPlace> {
    Place::parse(text, &place("/home/ann"), &place("/tmp/work")).map(|p| p.as_str().to_owned())
}

#[test]
fn an_address_is_absolute_from_the_home_or_from_here() {
    for (text, is) in [
        ("/", "/"),
        ("/etc", "/etc"),
        ("//etc///motd/", "/etc/motd"),
        ("~", "/home/ann"),
        ("~/", "/home/ann"),
        ("~/a b", "/home/ann/a b"),
        ("~/../bob", "/home/bob"),
        ("notes", "/tmp/work/notes"),
        ("./notes/.", "/tmp/work/notes"),
        ("..", "/tmp"),
        (".", "/tmp/work"),
        // Files can have these names.
        ("~bob", "/tmp/work/~bob"),
        ("./~", "/tmp/work/~"),
        ("a/~", "/tmp/work/a/~"),
        (" a ", "/tmp/work/ a "),
        ("...", "/tmp/work/..."),
        // Nobody can make this one, but it is there.
        ("~/.versions/a", "/home/ann/.versions/a"),
    ] {
        assert_eq!(parsed(text).as_deref(), Ok(is), "{text:?}");
    }
}

#[test]
fn a_place_never_leaves_the_root() {
    for text in [
        "/..",
        "/../..",
        "/a/../..",
        "/a/../../b/..",
        "../../../../..",
    ] {
        assert_eq!(parsed(text).as_deref(), Ok("/"), "{text}");
    }
    assert_eq!(parsed("/../etc").as_deref(), Ok("/etc"));
    assert_eq!(Place::root().parent(), None);
    assert_eq!(Place::root().name(), None);
}

#[test]
fn a_text_that_is_no_place_is_refused() {
    assert_eq!(parsed(""), Err(BadPlace::Empty));
    assert_eq!(parsed("a\0b"), Err(BadPlace::Name(Bad::Nul)));
    let name = "é".repeat(128);
    assert_eq!(parsed(&name), Err(BadPlace::Name(Bad::TooLong)));
    // 4 names of 254 bytes and their slashes are 1,020 bytes.
    let long = ("/".to_owned() + &"é".repeat(127)).repeat(4);
    assert_eq!(parsed(&(long.clone() + "/abc")).unwrap().len(), 1024);
    assert_eq!(parsed(&(long.clone() + "/abcd")), Err(BadPlace::TooLong));
    // What counts is the place, not the text.
    assert_eq!(parsed(&(long.clone() + "/abcd/..")).unwrap(), long);
}

#[test]
fn up_and_down_by_one_name() {
    let a = Place::root().join("a").unwrap();
    assert_eq!(a.as_str(), "/a");
    let b = a.join("b\nc").unwrap();
    assert_eq!(b.as_str(), "/a/b\nc");
    assert_eq!(b.name(), Some("b\nc"));
    assert_eq!(b.parent(), Some(a.clone()));
    assert_eq!(a.parent(), Some(Place::root()));
    for (name, bad) in [
        ("", Bad::Empty),
        ("..", Bad::Dots),
        (".", Bad::Dots),
        ("x/y", Bad::Slash),
        ("/etc", Bad::Slash),
    ] {
        assert_eq!(a.join(name), Err(BadPlace::Name(bad)), "{name:?}");
    }
    assert_eq!(a.join(".versions").unwrap().as_str(), "/a/.versions");
    let mut deep = Place::root();
    for _ in 0..4 {
        deep = deep.join(&"x".repeat(254)).unwrap();
    }
    assert_eq!(deep.join("abc").unwrap().as_str().len(), PATH_MAX);
    assert_eq!(deep.join("abcd"), Err(BadPlace::TooLong));
}

#[test]
fn a_folder_does_not_hold_its_neighbour_with_a_longer_name() {
    let folder = place("/a/b");
    for (other, holds) in [
        ("/a/b", true),
        ("/a/b/c", true),
        ("/a/b/c/d", true),
        ("/a/bc", false),
        ("/a/b.old/c", false),
        ("/a", false),
        ("/", false),
        ("/b/a/b", false),
    ] {
        assert_eq!(folder.holds(&place(other)), holds, "{other}");
    }
    assert!(Place::root().holds(&folder) && Place::root().holds(&Place::root()));
}

fn completed(text: &str, names: &[&str]) -> (String, bool) {
    let names: Vec<_> = names.iter().map(|&n| n.to_owned()).collect();
    let Completion { text, more } = complete(text, &names);
    (text, more)
}

#[test]
fn completion_goes_as_far_as_all_names_agree() {
    for (text, names, is, more) in [
        ("~/do", &["documents", "downloads", "x"][..], "~/do", true),
        ("~/d", &["documents", "downloads", "x"], "~/do", true),
        ("~/doc", &["documents", "downloads"], "~/documents", false),
        ("/a/", &["one"], "/a/one", false),
        ("", &["one", "only"], "on", true),
        ("re", &["report", "report (2)"], "report", true),
        ("report", &["report", "report (2)"], "report", true),
        ("report", &["report"], "report", false),
        // Nothing fits, or there is nothing.
        ("a/z", &["one"], "a/z", false),
        ("a/", &[], "a/", false),
        ("..", &["one"], "..", false),
        ("D", &["documents"], "D", false),
    ] {
        assert_eq!(completed(text, names), (is.to_owned(), more), "{text}");
    }
}

#[test]
fn completion_ends_between_two_letters() {
    // Their first bytes are equal.
    assert_eq!(completed("n", &["né", "nè"]), ("n".to_owned(), true));
    assert_eq!(completed("", &["字a", "孖b"]), (String::new(), true));
    assert_eq!(completed("", &["é1", "é2"]), ("é".to_owned(), true));
}

#[test]
fn completion_offers_hidden_names_after_a_dot_only() {
    let names = [".config", "code"];
    assert_eq!(completed("~/", &names), ("~/code".to_owned(), false));
    for typed in ["~/.", "~/.co"] {
        assert_eq!(completed(typed, &names), ("~/.config".to_owned(), false));
    }
}
