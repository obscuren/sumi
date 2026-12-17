use super::*;
use sumi::document::{Destination, Prior, StatReply, Version};

struct Text {
    bytes: Vec<u8>,
    dirty: bool,
}
impl Model for Text {
    fn load(bytes: &[u8]) -> Result<Self> {
        std::str::from_utf8(bytes).map_err(|_| Error::Invalid)?;
        Ok(Self {
            bytes: bytes.to_vec(),
            dirty: false,
        })
    }
    fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    fn dirty(&self) -> bool {
        self.dirty
    }
    fn saved(&mut self) {
        self.dirty = false;
    }
}
type App = DocumentApp<Text, u64>;
fn edit(a: &mut App, id: DocumentId) {
    let m = a.model_mut(id).unwrap();
    m.bytes.push(b'!');
    m.dirty = true;
}
#[derive(Default)]
struct Files {
    files: BTreeMap<u64, Vec<u8>>,
    pick: Option<Result<u64>>,
    fail: bool,
    commits: usize,
}
fn stat(id: u64, bytes: &[u8]) -> StatReply {
    StatReply {
        kind: sumi_proto::kind::FILE,
        file_id: id,
        service_id: 9,
        size: bytes.len() as u64,
        ..Default::default()
    }
}
impl Files {
    fn snapshot(&self, id: u64) -> Result<Option<Version>> {
        self.files
            .get(&id)
            .map(|b| Version::new(stat(id, b), b.clone()))
            .transpose()
    }
}
impl Provider for Files {
    type Handle = u64;
    fn read(&mut self, id: &mut u64) -> Result<(String, Version)> {
        Ok((
            "same name".into(),
            self.snapshot(*id)?.ok_or(Error::Denied)?,
        ))
    }
    fn pick_save(&mut self) -> Result<Destination<u64>> {
        let id = self.pick.take().ok_or(Error::Cancelled)??;
        Ok(Destination {
            handle: id,
            display_name: "chosen".into(),
            prior: self.snapshot(id)?,
        })
    }
    fn publish(
        &mut self,
        id: &mut u64,
        prior: Option<Prior<'_>>,
        bytes: &[u8],
    ) -> Result<StatReply> {
        if self.snapshot(*id)?.as_ref().map(Version::prior) != prior {
            return Err(Error::Conflict);
        }
        if self.fail {
            return Err(Error::Failed);
        }
        self.files.insert(*id, bytes.to_owned());
        self.commits += 1;
        Ok(stat(*id, bytes))
    }
}
fn prompt(p: Progress) -> Ticket {
    assert_eq!(p.vote(), Vote::Defer);
    let Progress::Prompt(ticket, _) = p else {
        panic!()
    };
    ticket
}
fn ready(p: Progress) -> Ticket {
    assert_eq!(p.vote(), Vote::Allow);
    let Progress::Ready(ticket) = p else { panic!() };
    ticket
}

#[test]
fn cold_open_deduplicates_by_identity_and_reopens_last_view() {
    let mut files = Files::default();
    let mut app = App::default();
    assert_eq!(app.open(1, &mut files, 7), Err(Error::Denied));
    assert!(app.views().is_empty());
    files.files.insert(7, vec![255]);
    assert_eq!(app.open(1, &mut files, 7), Err(Error::Invalid));
    assert!(app.views().is_empty());
    files.files.insert(7, b"first".to_vec());
    files.files.insert(8, b"second".to_vec());
    let a = app.open(1, &mut files, 7).unwrap();
    assert_eq!(app.views(), &[a]);
    edit(&mut app, a.document);
    let b = app.open(2, &mut files, 8).unwrap();
    assert_ne!(a.document, b.document);
    assert_eq!(app.open(3, &mut files, 7), Ok(a));
    assert_eq!(app.views(), &[b, a]);
    assert_eq!(app.launch(4), Ok(a));
    assert_eq!(app.model(a.document).unwrap().bytes(), b"first!");
    files.pick = Some(Ok(8));
    assert_eq!(app.save_as(a.document, &mut files), Err(Error::Conflict));
    assert_eq!(files.commits, 0);
}

#[test]
fn failed_save_as_and_external_changes_preserve_dirty_buffer_and_origin() {
    let mut files = Files::default();
    let mut app = App::default();
    let id = app.launch(1).unwrap().document;
    edit(&mut app, id);
    files.pick = Some(Err(Error::Denied));
    assert_eq!(app.save(id, &mut files), Err(Error::Denied));
    assert!(app.file(id).is_none());
    assert!(app.model(id).unwrap().dirty());
    files.pick = Some(Ok(5));
    app.save(id, &mut files).unwrap();
    assert!(!app.model(id).unwrap().dirty());
    assert_eq!(files.files[&5], b"!");
    let old = app.file(id).unwrap().identity();
    edit(&mut app, id);
    files.files.insert(5, b"external".to_vec());
    assert_eq!(app.save(id, &mut files), Err(Error::Conflict));
    assert_eq!(files.files[&5], b"external");
    files.pick = Some(Ok(6));
    files.fail = true;
    assert_eq!(app.save_as(id, &mut files), Err(Error::Failed));
    assert_eq!(app.file(id).unwrap().identity(), old);
    assert_eq!(app.model(id).unwrap().bytes(), b"!!");
    assert!(app.model(id).unwrap().dirty());
    files.fail = false;
    files.pick = Some(Ok(6));
    app.save_as(id, &mut files).unwrap();
    assert_ne!(app.file(id).unwrap().identity(), old);
    assert_eq!(files.files[&6], b"!!");
}

#[test]
fn closing_one_of_two_views_keeps_the_shared_dirty_document() {
    let mut files = Files::default();
    let mut app = App::default();
    let v = app.launch(1).unwrap();
    edit(&mut app, v.document);
    let second = app.show(View { window: 2, ..v }).unwrap();
    let t = ready(app.begin(Close::Window(1)).unwrap());
    app.commit(t).unwrap();
    assert_eq!(app.views(), &[second]);
    assert!(app.model(second.document).unwrap().dirty());
    let t = prompt(app.begin(Close::Tab(second)).unwrap());
    assert_eq!(
        app.decide(t, Decision::Save, &mut files),
        Err(Error::Cancelled)
    );
    assert!(app.model_mut(second.document).unwrap().dirty());
    assert_eq!(app.views(), &[second]);
}

#[test]
fn retry_quit_defers_once_for_two_views_and_rejects_the_cancelled_ticket() {
    let mut files = Files::default();
    let mut app = App::default();
    let first = app.launch(1).unwrap();
    let second = app.show(View { window: 2, ..first }).unwrap();
    edit(&mut app, first.document);

    let old = prompt(app.begin(Close::Quit).unwrap());
    assert_eq!(app.begin(Close::Quit), Err(Error::Busy));
    assert_eq!(
        app.decide(old, Decision::Cancel, &mut files),
        Ok(Progress::Cancelled)
    );
    assert_eq!(app.views(), &[first, second]);
    assert!(app.model(first.document).unwrap().dirty());

    let retry = prompt(app.begin(Close::Quit).unwrap());
    assert_eq!(
        app.decide(old, Decision::Discard, &mut files),
        Err(Error::Stale)
    );
    files.pick = Some(Ok(9));
    let done = ready(app.decide(retry, Decision::Save, &mut files).unwrap());
    assert_eq!(files.commits, 1);
    assert_eq!(files.files[&9], b"!");
    assert_eq!(app.views(), &[first, second]);
    assert_eq!(app.commit(done), Ok(Close::Quit));
    assert!(app.views().is_empty());
}

#[test]
fn quit_prompts_once_per_document_and_cancel_invalidates_old_decisions() {
    let mut files = Files::default();
    let mut app = App::default();
    let first = app.launch(1).unwrap();
    app.show(View { window: 2, ..first }).unwrap();
    edit(&mut app, first.document);
    let second = app.untitled(2).unwrap();
    edit(&mut app, second.document);
    let a = prompt(app.begin(Close::Quit).unwrap());
    assert!(matches!(app.model_mut(first.document), Err(Error::Busy)));
    let b = prompt(app.decide(a, Decision::Discard, &mut files).unwrap());
    assert_eq!(app.decide(a, Decision::Save, &mut files), Err(Error::Stale));
    assert_eq!(
        app.decide(b, Decision::Cancel, &mut files).unwrap().vote(),
        Vote::Cancel
    );
    assert_eq!(app.views().len(), 3);
    assert!(app.model(first.document).unwrap().dirty());
    let c = prompt(app.begin(Close::Quit).unwrap());
    files.pick = Some(Ok(9));
    let d = prompt(app.decide(c, Decision::Save, &mut files).unwrap());
    let done = ready(app.decide(d, Decision::Discard, &mut files).unwrap());
    assert_eq!(files.commits, 1);
    assert_eq!(app.commit(done), Ok(Close::Quit));
    assert_eq!(app.commit(done), Err(Error::Stale));
    assert!(app.views().is_empty());
}

#[test]
fn session_abort_at_prompt_or_after_vote_keeps_all_views() {
    let mut files = Files::default();
    let mut app = App::default();
    let v = app.launch(1).unwrap();
    edit(&mut app, v.document);
    let first = Attempt {
        session: 3,
        number: 8,
    };
    let second = Attempt {
        session: 3,
        number: 9,
    };
    let ticket = prompt(app.begin(Close::Session(first)).unwrap());
    assert!(!app.abort_session(second));
    assert!(app.abort_session(first));
    let t = prompt(app.begin(Close::Session(second)).unwrap());
    assert_eq!(
        app.decide(ticket, Decision::Discard, &mut files),
        Err(Error::Stale)
    );
    let done = ready(app.decide(t, Decision::Discard, &mut files).unwrap());
    assert!(app.abort_session(second));
    assert_eq!(app.commit(done), Err(Error::Stale));
    assert!(app.model_mut(v.document).unwrap().dirty());
    assert_eq!(app.focused(), Some(v));
}

#[test]
fn save_as_resumes_the_same_quit_without_replaying_discards() {
    let mut app = App::default();
    let mut files = Files::default();
    let a = app.untitled(1).unwrap().document;
    let b = app.untitled(1).unwrap().document;
    edit(&mut app, a);
    edit(&mut app, b);
    let first = prompt(app.begin(Close::Quit).unwrap());
    let second = prompt(app.decide(first, Decision::Discard, &mut files).unwrap());
    files.pick = Some(Ok(7));
    assert_eq!(app.decide_save_as(first, &mut files), Err(Error::Stale));
    let done = ready(app.decide_save_as(second, &mut files).unwrap());
    assert_eq!(files.files[&7], b"!");
    assert_eq!(files.commits, 1);
    assert!(app.model(a).unwrap().dirty());
    assert!(!app.model(b).unwrap().dirty());
    assert_eq!(app.commit(done), Ok(Close::Quit));
}

#[test]
fn close_others_requires_a_live_view_and_only_affects_its_window() {
    let mut app = App::default();
    let keep = app.untitled(1).unwrap();
    let shared = app.untitled(1).unwrap();
    edit(&mut app, shared.document);
    let sibling = app
        .show(View {
            window: 2,
            ..shared
        })
        .unwrap();
    assert_eq!(
        app.begin(Close::Others(View { window: 2, ..keep })),
        Err(Error::Stale)
    );
    let ticket = ready(app.begin(Close::Others(keep)).unwrap());
    assert_eq!(app.commit(ticket), Ok(Close::Others(keep)));
    assert_eq!(app.views(), &[keep, sibling]);
    assert!(app.model(shared.document).unwrap().dirty());
    assert_eq!(app.begin(Close::Others(keep)), Err(Error::Stale));
}
