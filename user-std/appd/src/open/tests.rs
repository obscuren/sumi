use super::*;
use crate::choices::App;
use sumi_bundle::catalogue::Origin::{self, Home, System};
mod answering;
mod installing;
mod world;

const TABLE: &str = r#"
[types."text/plain"]
name = "Plain text"
extensions = ["txt"]
[types."text/x-rust"]
name = "Rust source"
extensions = ["rs"]
kind_of = "text/plain"
[types."image/png"]
name = "PNG image"
extensions = ["png"]
"#;
const EDIT: Bundle = (System, "Edit.app", "org.edit", r#"accepts=["text/plain"]"#);
const RUSTY: Bundle = (Home, "Rusty.app", "org.rusty", r#"accepts=["text/x-rust"]"#);
const TWO: Bundle = (Home, "Two.app", "org.two", r#"accepts=["text/plain"]"#);
const SKETCH: Bundle = (
    Home,
    "Sketch.app",
    "org.sketch",
    r#"accepts=["application/x-sketch"]
[types."application/x-sketch"]
name="Sketch drawing"
extensions=["sketch"]"#,
);
/// Dup and Rival disagree about `.dup`.
const DUP: Bundle = (
    Home,
    "Dup.app",
    "org.dup",
    r#"accepts=["application/x-dup"]
[types."application/x-dup"]
name="Dup"
extensions=["dup"]
kind_of="text/plain""#,
);
const RIVAL: Bundle = (
    System,
    "Rival.app",
    "org.rival",
    r#"accepts=["application/x-rival"]
[types."application/x-rival"]
name="Rival"
extensions=["dup"]
kind_of="text/plain""#,
);

/// The folder, the bundle's name, the app's ID and its `[files]`.
type Bundle = (Origin, &'static str, &'static str, &'static str);
struct Desk {
    types: Types,
    apps: Catalogue,
    choices: Choices,
    /// What every file holds.
    contents: &'static [u8],
}
/// Of no known type.
const BINARY: &[u8] = b"\0\x01";
fn desk(list: &[Bundle]) -> Desk {
    versioned(list, "1", "bin/a")
}
fn versioned(list: &[Bundle], version: &str, executable: &str) -> Desk {
    let mut apps = Catalogue::default();
    for root in [System, Home] {
        let items: Vec<_> = list
            .iter()
            .filter(|b| b.0 == root)
            .map(|(_, directory, id, files)| {
                (
                    directory.to_string(),
                    manifest(id, version, executable, files),
                )
            })
            .collect();
        scan(&mut apps, root, &items);
    }
    Desk {
        types: Types::system(TABLE.as_bytes()).unwrap(),
        apps,
        choices: Choices::default(),
        contents: BINARY,
    }
}
fn manifest(id: &str, version: &str, executable: &str, files: &str) -> String {
    format!(
        "[application]\nid=\"{id}\"\nname=\"A\"\nversion=\"{version}\"\nexecutable=\"{executable}\"\n[files]\n{files}\n"
    )
}
/// Read a folder of bundles, each a name and an `app.toml`.
fn scan(apps: &mut Catalogue, root: Origin, items: &[(String, String)]) {
    let items = items.iter().map(|(d, t)| Ok((d.as_str(), t.as_bytes())));
    apps.refresh(root, items).unwrap();
    assert!(apps.rejected(root).is_empty(), "{:?}", apps.rejected(root));
}
impl Desk {
    fn found(&self, name: &str) -> Found {
        find(&self.types, &self.apps, name, self.contents, true)
    }
    fn pick(&self, name: &str) -> Pick {
        self.full(name, None, false)
    }
    fn ask(&self, name: &str) -> Pick {
        self.full(name, None, true)
    }
    fn with(&self, name: &str, app: Bundle) -> Pick {
        self.full(name, Some(&at(app)), false)
    }
    fn full(&self, name: &str, wanted: Option<&Location>, ask: bool) -> Pick {
        let found = self.found(name);
        pick(&self.apps, &self.choices, &found, wanted, ask)
    }
    fn choose(mut self, mime: &str, app: Bundle) -> Self {
        let id = app.2.into();
        self.choices
            .types
            .insert(mime.into(), App { id, at: at(app) });
        self
    }
    fn remember(&mut self, name: &str, app: Bundle, mime: &str) {
        let found = self.found(name);
        let app = self.apps.get(&at(app)).unwrap();
        remember(&mut self.choices, &found, app, mime);
    }
    fn forget(&mut self, name: &str) {
        let found = self.found(name);
        forget(&mut self.choices, &found);
    }
}
fn at(app: Bundle) -> Location {
    Location::new(app.0, app.1).unwrap()
}
fn one(app: Bundle, mime: &str) -> Candidate {
    Candidate {
        at: at(app),
        mime: mime.into(),
    }
}
fn app(app: Bundle, mime: &str) -> Pick {
    Pick::App(one(app, mime))
}
fn several(list: &[(Bundle, &str)]) -> Pick {
    Pick::Ask(list.iter().map(|(app, mime)| one(*app, mime)).collect())
}

#[test]
fn the_name_decides_before_the_contents() {
    let d = desk(&[DUP, RIVAL]);
    let found = |name, head, whole| {
        let found = find(&d.types, &d.apps, name, head, whole);
        let types = found.meanings.into_iter().map(|m| m.mime).collect();
        (found.extension, types)
    };
    let of = |extension: Option<&str>, types: &[&str]| -> (Option<String>, Vec<String>) {
        let types = types.iter().map(|t| t.to_string()).collect();
        (extension.map(Into::into), types)
    };
    // The extension is given only where an app decides what it means.
    assert_eq!(found("A.RS", b"%PDF-", true), of(None, &["text/x-rust"]));
    let dup = of(Some("dup"), &["application/x-rival", "application/x-dup"]);
    assert_eq!(found("f.dup", b"", true), dup);
    assert_eq!(found("README", b"hello", true), of(None, &["text/plain"]));
    assert_eq!(found("README", b"\0", true), of(None, &[]));
    // Only the start of a longer file may end inside a character.
    assert_eq!(found("README", b"\xc3", false), of(None, &["text/plain"]));
    assert_eq!(found("README", b"\xc3", true), of(None, &[]));
}
#[test]
fn a_parent_type_is_enough() {
    assert_eq!(desk(&[EDIT]).pick("a.rs"), app(EDIT, "text/x-rust"));
}
#[test]
fn no_app_for_a_known_type_opens_nothing() {
    assert_eq!(desk(&[SKETCH]).pick("a.txt"), Pick::Nothing);
    assert_eq!(desk(&[SKETCH]).ask("a.txt"), Pick::Nothing);
    // An app for a more exact type does not open its parent.
    assert_eq!(desk(&[RUSTY]).pick("a.txt"), Pick::Nothing);
}
#[test]
fn the_nearest_app_wins_without_a_choice() {
    assert_eq!(desk(&[EDIT, RUSTY]).pick("a.rs"), app(RUSTY, "text/x-rust"));
}
#[test]
fn a_choice_for_a_parent_beats_a_nearer_app() {
    let d = desk(&[EDIT, RUSTY]).choose("text/plain", EDIT);
    assert_eq!(d.pick("a.rs"), app(EDIT, "text/x-rust"));
}
#[test]
fn a_nearer_choice_beats_a_choice_for_a_parent() {
    let d = desk(&[EDIT, RUSTY, TWO])
        .choose("text/plain", EDIT)
        .choose("text/x-rust", TWO);
    assert_eq!(d.pick("a.rs"), app(TWO, "text/x-rust"));
    assert_eq!(d.pick("a.txt"), app(EDIT, "text/plain"));
}
#[test]
fn equals_are_asked_about() {
    const ALSO: Bundle = (Home, "Also.app", "org.also", EDIT.3);
    let d = desk(&[TWO, ALSO, EDIT]);
    let t = "text/plain";
    assert_eq!(d.pick("a.txt"), several(&[(EDIT, t), (ALSO, t), (TWO, t)]));
    // A farther app is no equal.
    assert_eq!(
        desk(&[TWO, EDIT, RUSTY]).pick("a.rs"),
        app(RUSTY, "text/x-rust")
    );
}
#[test]
fn a_choice_survives_an_update() {
    let mut d = versioned(&[EDIT, TWO], "2", "bin/other");
    d.choices = desk(&[EDIT, TWO]).choose("text/plain", TWO).choices;
    assert_eq!(d.pick("a.txt"), app(TWO, "text/plain"));
}
#[test]
fn a_useless_choice_is_skipped_and_kept() {
    const OTHER: Bundle = (TWO.0, TWO.1, "org.other", TWO.3);
    const PICKY: Bundle = (TWO.0, TWO.1, TWO.2, RUSTY.3);
    let chosen = desk(&[EDIT, TWO])
        .choose("text/x-rust", TWO)
        .choose("text/plain", EDIT)
        .choices;
    let with = |list: &[Bundle]| Desk {
        choices: chosen.clone(),
        ..desk(list)
    };
    // Missing, or another app in its place: the choice for the parent is next.
    assert_eq!(with(&[EDIT]).pick("a.rs"), app(EDIT, "text/x-rust"));
    assert_eq!(with(&[EDIT, OTHER]).pick("a.rs"), app(EDIT, "text/x-rust"));
    // Then the apps that accept the type.
    assert_eq!(with(&[OTHER]).pick("a.rs"), app(OTHER, "text/x-rust"));
    // The app is there and no longer accepts what it was chosen for.
    let d = desk(&[EDIT, PICKY]).choose("text/plain", TWO);
    assert_eq!(d.pick("a.txt"), app(EDIT, "text/plain"));
    let d = desk(&[EDIT, RUSTY, PICKY]).choose("text/plain", TWO);
    let t = "text/x-rust";
    assert_eq!(d.pick("a.rs"), several(&[(RUSTY, t), (PICKY, t)]));
    // It counts again when the app is back.
    assert_eq!(with(&[EDIT, TWO]).pick("a.rs"), app(TWO, "text/x-rust"));
}
#[test]
fn a_named_app_must_accept_the_type() {
    const PLAIN: Bundle = (Home, "Plain.app", "org.plain", "");
    let d = desk(&[EDIT, RUSTY, SKETCH, PLAIN]).choose("text/plain", EDIT);
    assert_eq!(d.with("a.txt", SKETCH), Pick::Unsupported);
    assert_eq!(d.with("a.rs", RUSTY), app(RUSTY, "text/x-rust"));
    assert_eq!(d.with("a.rs", EDIT), app(EDIT, "text/x-rust"));
    assert_eq!(d.with("unknown", SKETCH), app(SKETCH, ""));
    for name in ["a.txt", "unknown"] {
        assert_eq!(d.with(name, PLAIN), Pick::Unsupported);
        assert_eq!(d.with(name, TWO), Pick::Unsupported, "not installed");
    }
    // The name is the answer, so there is nothing to ask.
    assert_eq!(
        d.full("a.rs", Some(&at(EDIT)), true),
        app(EDIT, "text/x-rust")
    );
}
#[test]
fn asking_again_really_asks() {
    let t = "text/x-rust";
    let mut d = desk(&[EDIT, RUSTY])
        .choose("text/plain", EDIT)
        .choose(t, EDIT);
    d.forget("a.rs");
    assert!(!d.choices.types.contains_key(t));
    assert!(d.choices.types.contains_key("text/plain"));
    assert_eq!(d.ask("a.rs"), several(&[(RUSTY, t), (EDIT, t)]));
    d.choices = Choices::default();
    assert_eq!(d.ask("a.rs"), several(&[(RUSTY, t), (EDIT, t)]));
    assert_eq!(desk(&[EDIT]).ask("a.rs"), app(EDIT, t));
}
#[test]
fn an_unknown_type_opens_nothing() {
    let mut d = desk(&[EDIT, SKETCH]);
    assert_eq!(d.pick("unknown"), Pick::Unknown);
    assert_eq!(d.ask("unknown"), Pick::Unknown);
    d.remember("unknown", SKETCH, "");
    assert_eq!(d.choices, Choices::default());
}
#[test]
fn rival_types_are_offered_together_and_both_answers_kept() {
    let (dup, rival) = ("application/x-dup", "application/x-rival");
    let both = several(&[(RIVAL, rival), (DUP, dup)]);
    let mut d = desk(&[DUP, RIVAL]);
    assert_eq!(d.pick("f.dup"), both);
    d.remember("f.dup", DUP, dup);
    assert_eq!(d.choices.extensions["dup"], dup);
    assert_eq!(d.choices.types[dup].id, DUP.2);
    assert_eq!(d.choices.types[dup].at, at(DUP));
    assert_eq!(d.pick("f.dup"), app(DUP, dup));
    // The remembered meaning is no answer to being asked again.
    assert_eq!(d.ask("f.dup"), both);
    d.forget("f.dup");
    assert_eq!(d.choices, Choices::default());
    assert_eq!(d.pick("f.dup"), both);
}
#[test]
fn what_an_extension_means_is_remembered_if_apps_define_it() {
    let mut d = desk(&[EDIT, TWO, SKETCH, RUSTY]);
    // Even if there is only one answer.
    d.remember("a.sketch", SKETCH, "application/x-sketch");
    assert_eq!(d.choices.extensions["sketch"], "application/x-sketch");
    d.choices = Choices::default();
    d.remember("a.txt", TWO, "text/plain");
    assert!(d.choices.extensions.is_empty());
    assert_eq!(d.pick("a.txt"), app(TWO, "text/plain"));
    // A type the file does not have is not remembered.
    let before = d.choices.clone();
    d.remember("a.txt", RUSTY, "text/x-rust");
    assert_eq!(d.choices, before);
}
#[test]
fn a_choice_for_one_rival_does_not_settle_the_other() {
    let (dup, rival) = ("application/x-dup", "application/x-rival");
    let d = desk(&[DUP, RIVAL, EDIT]).choose(dup, DUP);
    // The chosen app comes first.
    assert_eq!(d.pick("f.dup"), several(&[(DUP, dup), (RIVAL, rival)]));
    // One app for both leaves nothing to ask, and it appears once.
    let d = desk(&[DUP, RIVAL, EDIT]).choose("text/plain", EDIT);
    assert_eq!(d.pick("f.dup"), app(EDIT, dup));
    assert_eq!(
        d.ask("f.dup"),
        several(&[(RIVAL, rival), (DUP, dup), (EDIT, dup)])
    );
}
#[test]
fn forgetting_leaves_no_answer_for_the_file() {
    let (dup, rival) = ("application/x-dup", "application/x-rival");
    let mut d = desk(&[DUP, RIVAL])
        .choose(rival, RIVAL)
        .choose("text/plain", EDIT);
    d.remember("f.dup", DUP, dup);
    // Whether or not an app defines the extension now.
    for list in [&[DUP, RIVAL][..], &[RIVAL], &[]] {
        let mut d = Desk {
            choices: d.choices.clone(),
            ..desk(list)
        };
        d.forget("f.dup");
        assert!(d.choices.extensions.is_empty());
        assert!(!d.choices.types.contains_key(dup));
        assert_eq!(d.choices.types.contains_key(rival), list.is_empty());
        // This one is also for other files.
        assert!(d.choices.types.contains_key("text/plain"));
    }
}
#[test]
fn a_named_app_beats_the_remembered_meaning() {
    let (dup, rival) = ("application/x-dup", "application/x-rival");
    let mut d = desk(&[DUP, RIVAL, SKETCH]);
    d.remember("f.dup", DUP, dup);
    assert_eq!(d.with("f.dup", RIVAL), app(RIVAL, rival));
    assert_eq!(d.with("f.dup", SKETCH), Pick::Unsupported);
    // Naming it once changes nothing.
    assert_eq!(d.pick("f.dup"), app(DUP, dup));
    d.remember("f.dup", RIVAL, rival);
    assert_eq!(d.choices.extensions["dup"], rival);
    assert_eq!(d.choices.types[rival].at, at(RIVAL));
    assert_eq!(d.pick("f.dup"), app(RIVAL, rival));
}
#[test]
fn the_remembered_meaning_wins_if_the_named_app_accepts_it() {
    const BOTH: Bundle = (
        Home,
        "Both.app",
        "org.both",
        r#"accepts=["application/x-dup", "text/plain"]"#,
    );
    let (dup, rival) = ("application/x-dup", "application/x-rival");
    let mut d = desk(&[DUP, RIVAL, BOTH]);
    assert_eq!(d.with("f.dup", BOTH), app(BOTH, dup), "the nearest");
    // It accepts only the parent of this one, which is enough.
    d.remember("f.dup", RIVAL, rival);
    assert_eq!(d.with("f.dup", BOTH), app(BOTH, rival));
}
#[test]
fn an_extension_keeps_its_remembered_meaning() {
    const NOTES: Bundle = (
        System,
        "Notes.app",
        "org.notes",
        r#"accepts=["application/x-notes"]
[types."application/x-notes"]
name="Notes"
extensions=["notes.sketch"]"#,
    );
    let (sketch, notes) = ("application/x-sketch", "application/x-notes");
    let mut d = desk(&[SKETCH, NOTES]);
    d.choices
        .extensions
        .insert("sketch".into(), sketch.to_string());
    let mut d = d.choose(sketch, SKETCH);
    assert_eq!(d.pick("x.notes.sketch"), app(SKETCH, sketch));
    // An answer for the longer form is about that form only.
    d.remember("x.notes.sketch", NOTES, notes);
    assert_eq!(d.choices.extensions["notes.sketch"], notes);
    assert_eq!(d.pick("x.notes.sketch"), app(NOTES, notes));
    assert_eq!(d.pick("x.sketch"), app(SKETCH, sketch));
    // The answer for the shorter form would win next, so forgetting clears both.
    d.forget("x.notes.sketch");
    assert_eq!(d.choices, Choices::default());
    assert_eq!(
        d.pick("x.notes.sketch"),
        several(&[(NOTES, notes), (SKETCH, sketch)])
    );
}
#[test]
fn a_meaning_nobody_claims_any_more_does_not_count() {
    let mut d = desk(&[DUP, RIVAL]);
    d.remember("f.dup", DUP, "application/x-dup");
    let d = Desk {
        choices: d.choices,
        ..desk(&[RIVAL])
    };
    assert_eq!(d.pick("f.dup"), app(RIVAL, "application/x-rival"));
}
#[test]
fn a_folder_that_could_not_be_read_offers_nothing() {
    let mut d = desk(&[EDIT, TWO]).choose("text/plain", TWO);
    let failed = [Err(sumi_bundle::Error::Unavailable)];
    assert!(d.apps.refresh(Home, failed).is_err());
    assert_eq!(d.pick("a.txt"), app(EDIT, "text/plain"));
    assert_eq!(d.ask("a.txt"), app(EDIT, "text/plain"));
    assert_eq!(d.with("a.txt", TWO), Pick::Unsupported);
}
