use super::*;
struct Console {
    stat: StatReply,
    bytes: Vec<u8>,
    calls: usize,
    fail: bool,
    lose_reply: bool,
}

impl Provider for Console {
    type Handle = ();
    fn read(&mut self, _: &mut ()) -> Result<(String, Version)> {
        Ok(("draft".into(), Version::new(self.stat, self.bytes.clone())?))
    }
    fn pick_save(&mut self) -> Result<Destination<()>> {
        let (display_name, version) = self.read(&mut ())?;
        Ok(Destination {
            handle: (),
            display_name,
            prior: Some(version),
        })
    }
    fn publish(&mut self, _: &mut (), prior: Option<Prior<'_>>, bytes: &[u8]) -> Result<StatReply> {
        self.calls += 1;
        if prior != Some(self.read(&mut ())?.1.prior()) {
            return Err(Error::Conflict);
        }
        if self.fail {
            return Err(Error::Failed);
        }
        self.bytes = bytes.to_owned();
        self.stat.size = bytes.len() as u64;
        if self.lose_reply {
            Err(Error::Uncertain)
        } else {
            Ok(self.stat)
        }
    }
}

#[test]
fn console_can_publish_and_detect_changes_even_at_same_size_and_timestamp() {
    let mut p = Console {
        stat: StatReply {
            kind: sumi_proto::kind::FILE,
            service_id: 1,
            file_id: 0,
            size: 3,
            ..Default::default()
        },
        bytes: b"one".to_vec(),
        calls: 0,
        fail: true,
        lose_reply: false,
    };
    assert!(matches!(Document::open(&mut p, ()), Err(Error::Invalid)));
    p.stat.file_id = 1;
    let mut d = Document::open(&mut p, ()).unwrap();
    assert_eq!(d.save(&mut p, b"two"), Err(Error::Failed));
    assert_eq!(p.bytes, b"one");
    assert_eq!(d.version().bytes(), b"one");
    p.fail = false;
    d.save(&mut p, b"two").unwrap();
    p.bytes = b"six".to_vec();
    assert_eq!(d.save(&mut p, b"new"), Err(Error::Conflict));
    assert!(matches!(
        Document::save_as(&mut p, Some(&d), b"new", |_| false),
        Err(Error::Conflict)
    ));
    assert_eq!(p.bytes, b"six");
    assert_eq!(d.version().bytes(), b"two");
    p.bytes = b"two".to_vec();
    p.stat.file_id = 2;
    assert_eq!(d.save(&mut p, b"new"), Err(Error::Conflict));
    let mut d = Document::open(&mut p, ()).unwrap();
    assert_eq!(d.save(&mut p, &vec![0; LIMIT + 1]), Err(Error::TooLarge));
    p.lose_reply = true;
    assert_eq!(d.save(&mut p, b"committed"), Err(Error::Uncertain));
    assert_eq!(d.save(&mut p, b"retry"), Err(Error::Uncertain));
    assert_eq!(p.calls, 5);
    assert_eq!(p.bytes, b"committed");
}

#[test]
fn selected_documents_are_consumed_once_and_never_grant_write_access() {
    use selected::{File, Files, Selected};
    let stat = StatReply {
        kind: sumi_proto::kind::FILE,
        file_id: 12,
        service_id: 6,
        size: 2,
        ..Default::default()
    };
    let selected = || {
        Selected::capture(
            "todo.md",
            || Ok(stat),
            |limit| {
                assert_eq!(limit, 2);
                Ok(b"ok".to_vec())
            },
        )
        .unwrap()
    };
    let mut files = Files::default();
    let mut h = File::Selected(selected());
    let (name, version) = files.read(&mut h).unwrap();
    assert_eq!((name.as_str(), version.bytes()), ("todo.md", &b"ok"[..]));
    assert_eq!(files.read(&mut h), Err(Error::Stale));
    let mut d = Document::open(&mut files, File::Selected(selected())).unwrap();
    assert!(d.is_selected());
    assert_eq!(d.identity(), selected().identity());
    assert_eq!(d.save(&mut files, b"modified"), Err(Error::Denied));
    assert_eq!(d.version().bytes(), b"ok");
    files.choose("copy.txt").unwrap();
    let destination = files.pick_save().unwrap();
    assert!(matches!(destination.handle, File::Private(_)));
    assert!(destination.prior.is_none());
}

#[test]
fn invalid_or_changed_selections_never_reach_the_editor() {
    use selected::Selected;
    let stat = StatReply {
        kind: sumi_proto::kind::FILE,
        file_id: 12,
        service_id: 6,
        size: 2,
        ..Default::default()
    };
    for bad in [
        StatReply {
            kind: sumi_proto::kind::DIR,
            ..stat
        },
        StatReply {
            service_id: 0,
            ..stat
        },
        StatReply { file_id: 0, ..stat },
    ] {
        assert!(matches!(
            Selected::capture("a", || Ok(bad), |_| panic!("invalid source read")),
            Err(Error::Invalid)
        ));
    }
    assert!(matches!(
        Selected::capture(
            "todo.md",
            || Ok(StatReply {
                size: u64::MAX,
                ..stat
            }),
            |_| panic!("oversized file read")
        ),
        Err(Error::TooLarge)
    ));
    let mut versions = [
        stat,
        StatReply {
            file_id: 13,
            ..stat
        },
    ]
    .into_iter();
    assert!(matches!(
        Selected::capture("a", || Ok(versions.next().unwrap()), |n| Ok(vec![0; n])),
        Err(Error::Conflict)
    ));
    assert!(matches!(
        Selected::capture("a", || Ok(stat), |_| Ok(vec![0])),
        Err(Error::Conflict)
    ));
    assert!(matches!(
        Selected::capture("a", || Ok(stat), |_| Err(Error::Failed)),
        Err(Error::Failed)
    ));
}

#[cfg(unix)]
#[test]
fn a_selected_document_has_the_name_it_was_read_with() {
    use selected::{File, Files, Selected};
    use std::fs;

    // The connection's own name says nothing. Only the given one counts.
    let path = std::env::temp_dir().join(format!("sumi-selected-{}", std::process::id()));
    fs::write(&path, b"text").unwrap();
    let selected = Selected::read(fs::File::open(&path).unwrap(), "todo.md").unwrap();
    fs::remove_file(path).unwrap();
    let mut files = Files::default();
    let d = Document::open(&mut files, File::Selected(selected)).unwrap();
    assert_eq!(d.name(), "todo.md");
    assert_eq!(d.version().bytes(), b"text");
    assert!(d.is_selected());
}

#[cfg(unix)]
#[test]
fn console_save_as_uses_edits_provider_and_consumes_each_choice() {
    use selected::{File, Files, Selected};
    use std::fs;

    let root = std::env::temp_dir().join(format!("sumi-console-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let original = root.join("original");
    fs::write(&original, b"before").unwrap();
    let selected = Selected::read(fs::File::open(&original).unwrap(), "original").unwrap();
    let mut files = Files::for_preview(root.clone());
    let source = Document::open(&mut files, File::Selected(selected)).unwrap();
    let save_as = |files: &mut Files| Document::save_as(files, Some(&source), b"after", |_| false);

    files.choose("original").unwrap();
    assert!(matches!(save_as(&mut files), Err(Error::Conflict)));
    assert!(matches!(save_as(&mut files), Err(Error::Cancelled)));

    // The chosen folder disappears before publication. Never fall back to the root.
    let folder = files.create_folder(&Default::default(), "folder").unwrap();
    files.choose_in(&folder, "copy").unwrap();
    fs::remove_dir(root.join("folder")).unwrap();
    assert!(matches!(save_as(&mut files), Err(Error::Denied)));
    assert!(matches!(save_as(&mut files), Err(Error::Cancelled)));
    assert!(!root.join("copy").exists());
    assert!(source.is_selected());
    assert_eq!(source.version().bytes(), b"before");

    files.choose("copy").unwrap();
    let saved = save_as(&mut files).unwrap();
    assert!(!saved.is_selected());
    assert_ne!(saved.identity(), source.identity());
    let reopened = Document::open(&mut files, Files::file("copy").unwrap()).unwrap();
    assert_eq!(reopened.identity(), saved.identity());
    assert_eq!(reopened.version().bytes(), b"after");
    assert_eq!(fs::read(original).unwrap(), b"before");
    fs::remove_dir_all(root).unwrap();
}
