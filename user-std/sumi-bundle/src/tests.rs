use super::*;
#[test]
fn copies_have_distinct_records_and_only_verified_moves_preserve_identity() {
    use crate::installation::Registry;
    let old = notes();
    let mut r = Registry::new(1, [2; 32]).unwrap();
    let verify = |entry: &Entry, t| CodeSet::verify(entry, [("bin/notes".into(), elf(t))]).unwrap();
    let (id, prior) = r.install(&old, &verify(&old, 1)).unwrap();
    assert!(prior.is_none());
    let saved = r.get(&old.location).unwrap().clone();
    let copy = Entry::parse(Location::new(Home, "Copy.app").unwrap(), NOTES.as_bytes()).unwrap();
    let (other, _) = r.install(&copy, &verify(&copy, 1)).unwrap();
    assert_ne!(id, other);
    assert_eq!(
        r.relocate(&old.location, id, &copy, &verify(&copy, 1)),
        Err(Error::Ambiguous)
    );
    r.remove(&copy.location);
    assert_eq!(
        r.relocate(&old.location, id, &copy, &verify(&copy, 2)),
        Err(Error::Changed)
    );
    r.relocate(&old.location, id, &copy, &verify(&copy, 1))
        .unwrap();
    assert!(
        r.launch_static(&old.location, &saved, verify(&old, 1))
            .is_err()
    );
    assert_eq!(
        r.launch_static(&copy.location, &saved, verify(&copy, 1))
            .unwrap()[512],
        1
    );
    let wording = NOTES.replace("Create a note", "Start a note");
    let changed = Entry::parse(copy.location.clone(), wording.as_bytes()).unwrap();
    assert_eq!(r.install(&changed, &verify(&old, 1)), Err(Error::Changed));
    r.relocate(&copy.location, id, &changed, &verify(&changed, 1))
        .unwrap();
    assert_eq!(r.get(&copy.location).unwrap().installation, id);
    assert_eq!(
        r.launch_static(&copy.location, &saved, verify(&old, 1)),
        Err(Error::Changed)
    );
    let (new, retired) = r.install(&changed, &verify(&changed, 2)).unwrap();
    assert_ne!(id, new);
    assert_eq!(retired.unwrap().installation, id);
    assert!(
        r.launch_static(&copy.location, &saved, verify(&copy, 1))
            .is_err()
    );
}
#[test]
fn path_and_metadata_limits_are_applied_to_untrusted_display_names() {
    for name in [
        "..app",
        "../x.app",
        "/bad.app",
        "a\\b.app",
        "x\n.app",
        "x\u{2067}.app",
        "x.APP",
    ] {
        assert!(Location::new(Home, name).is_err(), "{name:?}")
    }
    for path in ["./a", "//a", "a/..", "a/", "a\\b", "a\0b", &"x".repeat(256)] {
        assert!(!relative_path(path))
    }
    assert!(Manifest::parse(NOTES.replace("Notes", &"N".repeat(129)).as_bytes()).is_err());
    let mut many = NOTES.to_owned();
    for i in 0..MAX_ITEMS {
        many.push_str(&format!("\n[actions.more-{i}]\ndescription=\"more\"\n"));
    }
    assert_eq!(Manifest::parse(many.as_bytes()).unwrap_err(), Error::Limit);
}
use crate::{
    catalogue::{Catalogue, Entry, Location, MAX_ENTRIES, Origin::*},
    code::{CodeSet, Frozen, MAX_CODE_BYTES, icon_present},
};
fn notes() -> Entry {
    Entry::parse(Location::new(Home, "Notes.app").unwrap(), NOTES.as_bytes()).unwrap()
}
#[test]
fn refresh_is_atomic_and_never_redirects_ambiguous_names() {
    let mut c = Catalogue::default();
    let notes = Ok(("Notes.app", NOTES.as_bytes()));
    c.refresh(
        Home,
        [notes.clone(), Ok(("Bad.app", b"bad")), Ok(("read.me", b""))],
    )
    .unwrap();
    assert_eq!(c.rejected(Home).len(), 1);
    assert_eq!(c.resolve("org.sumi.notes").unwrap_err(), Error::Unavailable);
    c.refresh(System, [notes.clone()]).unwrap();
    assert_eq!(c.resolve("org.sumi.notes").unwrap_err(), Error::Ambiguous);
    assert_eq!(c.handler("text/plain", None).unwrap_err(), Error::Ambiguous);
    let loc = Location::new(Home, "Notes.app").unwrap();
    assert_eq!(c.handler("text/plain", Some(&loc)).unwrap().location, loc);
    assert!(c.handler("text/csv", Some(&loc)).is_err());
    assert_eq!(
        c.refresh(Home, [Err(Error::Unavailable)]),
        Err(Error::Unavailable)
    );
    assert_eq!(c.list(Home).count(), 1);
    assert!(c.resolve("org.sumi.notes").is_err() && c.get(&loc).is_err());
    c.refresh(Home, []).unwrap();
    assert_eq!(c.resolve("org.sumi.notes").unwrap().location.origin, System);
    assert!(c.handler("text/plain", Some(&loc)).is_err());
    c.refresh(Home, [notes.clone(), Ok(("Copy.app", NOTES.as_bytes()))])
        .unwrap();
    c.refresh(System, []).unwrap();
    assert_eq!(c.resolve("org.sumi.notes").unwrap_err(), Error::Ambiguous);
    assert_eq!(
        c.refresh(Home, [notes.clone(), notes]),
        Err(Error::Ambiguous)
    );
    assert_eq!(
        c.refresh(
            Home,
            std::iter::repeat_n(Ok(("read.me", "".as_bytes())), MAX_ENTRIES + 1)
        ),
        Err(Error::Limit)
    );
}
fn elf(tag: u8) -> Box<[u8]> {
    let mut b = vec![0u8; 1024];
    b[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    for (at, value) in [(16, 2u16), (18, 62), (52, 64), (54, 56), (56, 1)] {
        b[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }
    for (at, value) in [(20, 1u32), (64, 1), (68, 5)] {
        b[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    for (at, value) in [
        (24, 0x400200u64),
        (32, 64),
        (80, 0x400000),
        (88, 0x400000),
        (96, 1024),
        (104, 1024),
        (112, 4096),
    ] {
        b[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }
    b[512] = tag;
    b.into_boxed_slice()
}
/// `cp -r` can be anywhere when the app is started.
#[test]
fn an_app_without_its_named_icon_does_not_start() {
    let named = notes();
    let gone = |path: &str| {
        assert_eq!(path, "icon.svg");
        Err(Error::Missing)
    };
    assert_eq!(icon_present(&named, gone), Err(Error::Missing));
    assert_eq!(icon_present(&named, |_| Ok(())), Ok(()));
    // Whatever else is wrong with it is said as it is.
    let folder = Err(Error::Invalid("node kind"));
    assert_eq!(icon_present(&named, |_| folder.clone()), folder);

    let text = NOTES.replace("icon = \"icon.svg\"\n", "");
    let plain = Entry::parse(named.location.clone(), text.as_bytes()).unwrap();
    assert_eq!(plain.manifest.application.icon, None);
    let never = |path: &str| panic!("asked for {path}");
    assert_eq!(icon_present(&plain, never), Ok(()));
}
#[test]
fn approval_is_bound_to_the_actual_frozen_executable_and_library_set() {
    let n = notes();
    let exe = || ("bin/notes".to_owned(), elf(1));
    let lib = |v| {
        let mut b = elf(v);
        b[16] = 3;
        ("lib/draw.so".to_owned(), b)
    };
    let ready = CodeSet::verify(&n, [exe()]).unwrap();
    let digest = ready.digest();
    assert_eq!(ready.into_static(n.source, digest).unwrap()[512], 1);
    let replaced = CodeSet::verify(&n, [("bin/notes".into(), elf(2))]).unwrap();
    assert_eq!(
        replaced.into_static(n.source, digest).unwrap_err(),
        Error::Changed
    );
    let changed = CodeSet::verify(&n, [exe()]).unwrap();
    assert_eq!(
        changed.into_static([0; 32], digest).unwrap_err(),
        Error::Changed
    );
    let original = CodeSet::verify(&n, [exe(), lib(7)]).unwrap();
    let reverse = CodeSet::verify(&n, [lib(7), exe()]).unwrap();
    assert_eq!(original.digest(), reverse.digest());
    assert_ne!(
        original.digest(),
        CodeSet::verify(&n, [exe(), lib(9)]).unwrap().digest()
    );
    assert!(original.into_static(n.source, reverse.digest()).is_err());
    assert!(CodeSet::verify(&n, [exe(), exe()]).is_err());
    assert!(CodeSet::verify(&n, [exe(), ("lib/../notes".into(), elf(4))]).is_err());
    assert!(
        CodeSet::verify(
            &n,
            [("bin/notes".into(), b"invalid".to_vec().into_boxed_slice())]
        )
        .is_err()
    );
}
#[test]
fn refuse_over_budget_inventory_before_reading_any_object() {
    struct Huge;
    impl Frozen for Huge {
        fn size(&self) -> u64 {
            MAX_CODE_BYTES + 1
        }
        fn read_exact(&self, _: u64, _: &mut [u8]) -> Result<()> {
            panic!("read past budget")
        }
    }
    assert!(matches!(
        CodeSet::verify(&notes(), [("bin/notes".into(), Huge)]),
        Err(Error::Limit)
    ));
}
const NOTES: &str = include_str!("../fixtures/Notes.app/app.toml");
#[test]
fn approved_manifest_and_minimal_launch_defaults() {
    let n = Manifest::parse(NOTES.as_bytes()).unwrap();
    assert!(n.lifecycle.single_instance && !n.lifecycle.background);
    assert_eq!(n.application.id, "org.sumi.notes");
    assert_eq!(n.actions["new-document"].caller, Caller::Private);
    assert_eq!(n.actions["new-document"].result, ValueType::Unit);
    assert_eq!(n.files.accepts, ["text/plain", "text/markdown"]);
    let m = Manifest::parse(NOTES.split("[lifecycle]").next().unwrap().as_bytes()).unwrap();
    assert!(m.lifecycle.single_instance && m.permissions.optional.is_empty());
}
#[test]
fn geometry_restore_requires_an_explicit_boolean() {
    assert!(
        !Manifest::parse(NOTES.as_bytes())
            .unwrap()
            .lifecycle
            .restore_geometry
    );
    let with = |value| {
        let text = NOTES.replace(
            "[lifecycle]",
            &format!("[lifecycle]\nrestore_geometry = {value}"),
        );
        Manifest::parse(text.as_bytes())
    };
    assert!(with("true").unwrap().lifecycle.restore_geometry);
    assert!(!with("false").unwrap().lifecycle.restore_geometry);
    assert!(with("'true'").is_err());
}
#[test]
fn invalid_manifests_are_refused_before_discovery() {
    for (old, new) in [
        ("org.sumi.notes", "one"),
        ("org.sumi.notes", "foo..bar"),
        ("bin/notes", "/bin/notes"),
        ("bin/notes", "bin/../x"),
        ("bin/notes", "bin//notes"),
        ("bin/notes", "bin/./some"),
        ("bin/notes", "bin/path\\\\arg"),
        ("bin/notes", "lib/notes"),
        ("icon.svg", "../../icon"),
        ("icon.svg", "bin/notes"),
        ("Notes", "a\\u202eb"),
        ("text/plain", "text/"),
        ("arguments = []", "arguments = [\"unit\"]"),
        (
            "background = false",
            "background = false\nbackground = true",
        ),
        ("[application]", "[application]\nschema = 2"),
        ("[application]", "[application]\nscript = \"run\""),
    ] {
        assert!(
            Manifest::parse(NOTES.replace(old, new).as_bytes()).is_err(),
            "accepted {new:?}"
        );
    }
    assert!(Manifest::parse(&[0xff]).is_err());
    assert_eq!(
        Manifest::parse(&vec![0; MAX_SOURCE + 1]).unwrap_err(),
        Error::Limit
    );
    assert!(Manifest::parse(format!("{NOTES}\n[application]\n").as_bytes()).is_err());
}
#[test]
fn essential_unknown_blocks_launch_optional_unknown_stays_unavailable() {
    let n =
        Manifest::parse(format!("{NOTES}\n[permissions.essential]\nnext = \"explain\"").as_bytes())
            .unwrap();
    assert_eq!(
        n.supported(&["hotkey"]),
        Err(Error::Unsupported("next".into()))
    );
    let n = Manifest::parse(NOTES.as_bytes()).unwrap();
    assert!(n.supported(&[]).unwrap().is_empty());
    assert_eq!(n.supported(&["hotkey"]).unwrap(), ["hotkey"]);
    assert!(
        Manifest::parse(format!("{NOTES}\n[permissions.essential]\nhotkey = \"again\"").as_bytes())
            .is_err()
    );
}

mod runtime;

#[test]
fn registry_fits_both_catalogue_roots_and_the_apps_of_the_system_at_once() {
    use crate::installation::{Registry, SYSTEM_APPS};
    let mut entry = notes();
    let code = CodeSet::verify(&entry, [("bin/notes".into(), elf(1))]).unwrap();
    let mut registry = Registry::new(1, [9; 32]).unwrap();
    entry.location = Location::new(System, "Boot.app").unwrap();
    let (boot, _) = registry.install(&entry, &code).unwrap();
    let mut other = Registry::new(2, [9; 32]).unwrap();
    assert_ne!(other.install(&entry, &code).unwrap().0, boot);
    for i in 1..SYSTEM_APPS {
        entry.location = Location::new(System, &format!("Boot{i}.app")).unwrap();
        assert!(registry.install(&entry, &code).unwrap().1.is_none());
    }
    for origin in [System, Home] {
        for i in 0..MAX_ENTRIES {
            entry.location = Location::new(origin, &format!("App{i}.app")).unwrap();
            assert!(registry.install(&entry, &code).unwrap().1.is_none());
        }
    }
    let old = registry.get(&entry.location).unwrap().clone();
    let (replacement, retired) = registry.install(&entry, &code).unwrap();
    assert_eq!(retired, Some(old.clone()));
    assert_ne!(replacement, old.installation);
    let at = entry.location.clone();
    entry.location = Location::new(Home, "New.app").unwrap();
    let issuer = registry.issuer();
    assert_eq!(registry.install(&entry, &code), Err(Error::Limit));
    assert_eq!(registry.issuer(), issuer);
    assert_eq!(registry.remove(&at).unwrap().installation, replacement);
    let (fresh, prior) = registry.install(&entry, &code).unwrap();
    assert!(prior.is_none());
    assert_ne!(fresh, replacement);
}

#[test]
fn document_reopen_is_explicit_and_needs_a_single_document_instance() {
    let source = "[application]\nid=\"org.test.edit\"\nname=\"Editor\"\nversion=\"1.0.0\"\nexecutable=\"bin/Edit\"\n";
    assert!(
        !Manifest::parse(source.as_bytes())
            .unwrap()
            .lifecycle
            .restore_documents
    );
    let settings = "[lifecycle]\nrestore_documents=true\nrestore_geometry=true\n";
    assert!(Manifest::parse(format!("{source}{settings}").as_bytes()).is_err());
    let full = format!("{source}[files]\naccepts=[\"text/plain\"]\n{settings}");
    assert!(
        Manifest::parse(full.as_bytes())
            .unwrap()
            .lifecycle
            .restore_documents
    );
    assert!(Manifest::parse(format!("{full}single_instance=false\n").as_bytes()).is_err());
}
