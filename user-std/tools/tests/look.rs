//! What `ls` shows of a name's kind (`tools::look`): marks, colours, and when colour is on.

use tools::look::{Colours, Kind, When};

#[test]
fn defaults() {
    let c = Colours::new(None);
    assert_eq!(c.code(Kind::Folder, "d"), Some("01;34"));
    assert_eq!(c.code(Kind::Program, "p"), Some("01;32"));
    assert_eq!(c.code(Kind::Service, "s"), Some("01;35"));
    assert_eq!(c.code(Kind::Link, "l"), Some("01;36"));
    assert_eq!(c.code(Kind::Pipe, "q"), Some("33"));
    assert_eq!(c.code(Kind::Other, "f"), None);
}

#[test]
fn marks() {
    assert_eq!(Kind::Folder.mark(), Some('/'));
    assert_eq!(Kind::Program.mark(), Some('*'));
    assert_eq!(Kind::Service.mark(), Some('='));
    assert_eq!(Kind::Link.mark(), Some('@'));
    assert_eq!(Kind::Pipe.mark(), Some('|'));
    assert_eq!(Kind::Other.mark(), None);
}

#[test]
fn ls_colors_changes_what_it_names() {
    let c = Colours::new(Some("di=35:*.md=33:*.tar.gz=31:zz=1:fi=2:ex="));
    // The kind wins over the extension.
    assert_eq!(c.code(Kind::Folder, "x.md"), Some("35"));
    assert_eq!(c.code(Kind::Other, "x.md"), Some("33"));
    assert_eq!(c.code(Kind::Other, "x.tar.gz"), Some("31"));
    assert_eq!(c.code(Kind::Other, "x"), Some("2"));
    // An empty value: no colour. A kind left out: its default.
    assert_eq!(c.code(Kind::Program, "x"), None);
    assert_eq!(c.code(Kind::Link, "x"), Some("01;36"));
    // Of two that match, the last.
    let c = Colours::new(Some("*.gz=31:*.tar.gz=32:*.gz=33"));
    assert_eq!(c.code(Kind::Other, "x.tar.gz"), Some("33"));
}

/// The variable cannot send the terminal anything but colours.
#[test]
fn ls_colors_cannot_send_other_escapes() {
    let c = Colours::new(Some("di=1\x1b]0;x\x07:ex=31m:*.md=a:ln"));
    assert_eq!(c.code(Kind::Folder, "d"), Some("01;34"));
    assert_eq!(c.code(Kind::Program, "p"), Some("01;32"));
    assert_eq!(c.code(Kind::Other, "x.md"), None);
    assert_eq!(c.code(Kind::Link, "l"), Some("01;36"));
}

#[test]
fn when() {
    assert!(When::parse("auto").unwrap().on(true, None));
    assert!(When::Auto.on(true, Some("".as_ref())));
    assert!(!When::Auto.on(true, Some("1".as_ref())));
    assert!(!When::Auto.on(false, None));
    assert!(When::Always.on(false, Some("1".as_ref())));
    assert!(!When::Never.on(true, None));
    assert_eq!(When::parse("always"), Some(When::Always));
    assert_eq!(When::parse("never"), Some(When::Never));
    assert!(When::parse("yes").is_none());
}

#[test]
fn columns_line_up_by_what_is_seen() {
    let cells = [
        ("\x1b[31ma\x1b[0m".to_owned(), 1),
        ("bb".to_owned(), 2),
        ("c".to_owned(), 1),
    ];
    assert_eq!(tools::columns_of(&cells, 8), ["\x1b[31ma\x1b[0m   c", "bb"]);
}
