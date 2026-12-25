use super::*;
use crate::{Profile, STARTUP, Session, delivery::Transfer, launch::Destination};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    time::Duration,
};
use sumi_bundle::{
    Error,
    catalogue::Origin::{self as Folder, Home, System},
    types::Types,
};

const TABLE: &str = r#"
[types."text/plain"]
name = "Plain text"
extensions = ["txt"]
[types."image/png"]
name = "PNG image"
extensions = ["png"]
"#;
/// The folder, the bundle's name, the app's name and the rest of its manifest.
type Bundle = (Folder, &'static str, &'static str, &'static str);
const EDIT: Bundle = (
    System,
    "Edit.app",
    "Edit",
    "[files]\naccepts=[\"text/plain\"]",
);
const OTHER: Bundle = (Home, "Other.app", "Other", EDIT.3);
const CLOCK: Bundle = (Home, "Clock.app", "Clock", "");
const NEEDY: Bundle = (
    Home,
    "Needy.app",
    "Needy",
    "[files]\naccepts=[\"text/plain\"]\n[permissions.essential]\ncamera=\"See you\"",
);
/// These two disagree about `.dup`.
const DUP: Bundle = (
    Home,
    "Dup.app",
    "Dup",
    "[files]\naccepts=[\"a/dup\"]\n[types.\"a/dup\"]\nname=\"Dup\"\nextensions=[\"dup\"]",
);
const RIVAL: Bundle = (
    Home,
    "Rival.app",
    "Rival",
    "[files]\naccepts=[\"a/rival\"]\n[types.\"a/rival\"]\nname=\"Rival\"\nextensions=[\"dup\"]",
);

fn manifest(name: &str, rest: &str) -> String {
    let id = name.to_lowercase().replace(' ', "-");
    format!(
        "[application]\nid=\"org.{id}\"\nname=\"{name}\"\nversion=\"1\"\nexecutable=\"bin/a\"\n{rest}\n"
    )
}
fn apps(list: &[Bundle]) -> Catalogue {
    let mut apps = Catalogue::default();
    for root in [System, Home] {
        let items: Vec<_> = list
            .iter()
            .filter(|b| b.0 == root)
            .map(|b| (b.1, manifest(b.2, b.3)))
            .collect();
        apps.refresh(root, items.iter().map(|(n, t)| Ok((*n, t.as_bytes()))))
            .unwrap();
        assert!(apps.rejected(root).is_empty(), "{:?}", apps.rejected(root));
    }
    apps
}
fn at(app: Bundle) -> Location {
    Location::new(app.0, app.1).unwrap()
}

/// What stands behind an opened file.
#[derive(Clone)]
struct Fake {
    is_file: Option<bool>,
    limits: bool,
    bytes: Vec<u8>,
    /// What the first reads say instead of the truth.
    says: Vec<Option<usize>>,
    calls: Arc<AtomicUsize>,
    limited: Arc<AtomicUsize>,
    reads: Arc<AtomicUsize>,
    /// Blocks every read until something comes or the other end is gone.
    gate: Option<Arc<Mutex<Receiver<()>>>>,
}
impl Fake {
    fn new(bytes: &[u8]) -> Self {
        Self {
            is_file: Some(true),
            limits: true,
            bytes: bytes.into(),
            says: Vec::new(),
            calls: Default::default(),
            limited: Default::default(),
            reads: Default::default(),
            gate: None,
        }
    }
    fn silent() -> (Self, Sender<()>) {
        let (open, gate) = channel();
        let gate = Some(Arc::new(Mutex::new(gate)));
        (
            Self {
                gate,
                ..Self::new(b"")
            },
            open,
        )
    }
    fn call(&self) {
        self.calls.fetch_add(1, Ordering::SeqCst);
    }
}
impl File for Fake {
    fn is_file(&self, _: u64) -> Option<bool> {
        self.call();
        self.is_file
    }
    fn limit(&self, _: u64) -> bool {
        self.call();
        self.limited.fetch_add(1, Ordering::SeqCst);
        self.limits
    }
    fn read(&self, at: u64, b: &mut [u8], _: u64) -> Option<usize> {
        self.call();
        assert_eq!(self.limited.load(Ordering::SeqCst), 1, "read before limit");
        let nth = self.reads.fetch_add(1, Ordering::SeqCst);
        if let Some(said) = self.says.get(nth) {
            return *said;
        }
        if let Some(gate) = &self.gate {
            let _ = gate.lock().unwrap().recv();
        }
        // In small pieces, as a file service may.
        let rest = &self.bytes[(at as usize).min(self.bytes.len())..];
        let n = rest.len().min(b.len()).min(1000);
        b[..n].copy_from_slice(&rest[..n]);
        Some(n)
    }
}

/// A desktop with its private folder.
struct Desktop {
    dir: PathBuf,
    scans: Scans,
    workers: Workers,
    /// The apps of the system that the boot image has.
    sealed: Vec<Entry>,
    wake: Sender<()>,
    woken: Receiver<()>,
}
impl Drop for Desktop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
fn sealed(name: &str) -> Entry {
    let at = Location::new(System, &format!("{name}.app")).unwrap();
    Entry::parse(at, manifest(name, "").as_bytes()).unwrap()
}
fn desktop() -> Desktop {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("sumi-opening-{}-{n}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let (wake, woken) = channel();
    Desktop {
        dir,
        wake,
        woken,
        scans: Default::default(),
        workers: Default::default(),
        sealed: vec![sealed("Suzuri")],
    }
}
const FILE: Request = Request::File {
    serial: 1,
    name: "notes.txt",
    app: None,
    mime: None,
    keep: Keep::No,
};
fn file<'a>(name: &'a str, app: Option<&'a str>, mime: Option<&'a str>, keep: Keep) -> Request<'a> {
    let app = app.map(|directory| App {
        origin: None,
        directory,
    });
    Request::File {
        serial: 1,
        name,
        app,
        mime,
        keep,
    }
}
fn start(directory: &str) -> Request<'_> {
    let origin = None;
    let app = App { origin, directory };
    Request::Start { serial: 1, app }
}
impl Desktop {
    /// Hand a request to a worker.
    fn begin(&mut self, q: &Request, f: Fake, apps: Catalogue) -> Option<Opening<Fake>> {
        self.begin_at(q, f, 1, apps).ok()
    }
    /// The same, with the time on the clock when the worker has read everything.
    fn begin_at(
        &mut self,
        q: &Request,
        f: Fake,
        now: u64,
        apps: Catalogue,
    ) -> Result<Opening<Fake>, Answer> {
        let f = (q.handles() == 1).then_some(f);
        let numbers = self.scans.numbers();
        let work = move |stop: &_| {
            let apps = || numbers.read(|| apps);
            let types = || Some(Arc::new(Types::system(TABLE.as_bytes()).unwrap()));
            search(f, stop, TIME, || now, apps, types)
        };
        let wake = self.wake.clone();
        let wake = move || {
            let _ = wake.send(());
        };
        Ok(Opening {
            asked: q.into(),
            job: self.workers.start(TIME, work, wake)?,
        })
    }
    /// The main loop reads the folders for itself.
    fn read(&mut self, apps: Catalogue) {
        let list = self.scans.numbers().read(|| apps);
        self.scans.finish(list).unwrap();
    }
    /// Wait for one more worker of this desktop to be done. Each wakes once, after
    /// its result is there.
    fn finished(&self) {
        self.woken.recv_timeout(Duration::from_secs(5)).unwrap();
    }
    /// The user has chosen this app for text before.
    fn chose(&mut self, app: Bundle) -> Choices {
        self.done(&file("a.txt", Some(app.1), None, Keep::Always), &[app]);
        let choices = self.choices();
        assert_eq!(choices.types["text/plain"].at, at(app));
        self.finished();
        choices
    }
    fn next(&mut self, o: &Opening<Fake>, now: u64, allowed: bool) -> Next<Fake> {
        let desk = Desk {
            scans: &mut self.scans,
            sealed: &self.sealed.iter().collect::<Vec<_>>(),
            dir: &self.dir,
            uid: 7,
        };
        o.next(now, allowed, desk)
    }
    /// As `next`, once the worker is done.
    fn wait(&mut self, o: &Opening<Fake>) -> Next<Fake> {
        for _ in 0..2_000 {
            match self.next(o, 1, true) {
                Next::Wait => std::thread::sleep(Duration::from_millis(1)),
                next => return next,
            }
        }
        panic!("the worker never finished")
    }
    fn ask(&mut self, q: &Request, list: &[Bundle]) -> Next<Fake> {
        self.over(q, apps(list))
    }
    fn over(&mut self, q: &Request, apps: Catalogue) -> Next<Fake> {
        let o = self.begin(q, Fake::new(b"\0\x01"), apps).unwrap();
        self.wait(&o)
    }
    /// The whole way, if the app does as asked.
    fn done(&mut self, q: &Request, list: &[Bundle]) -> Answer {
        match self.ask(q, list) {
            Next::Answer(a) => a,
            Next::Start(c, _) => c.answer(HANDLED, true, &self.dir, 7),
            Next::Wait => unreachable!(),
        }
    }
    fn choices(&self) -> Choices {
        Choices::load(&self.dir, 7).unwrap()
    }
    /// Every file in the private folder, as it is.
    fn stored(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let files = std::fs::read_dir(&self.dir).unwrap();
        let mut files: Vec<_> = files
            .map(|f| f.unwrap().path())
            .map(|p| (p.clone(), std::fs::read(p).unwrap()))
            .collect();
        files.sort();
        files
    }
}
const HANDLED: Outcome = Outcome::Replied(Reply::Handled);
fn answer(next: Next<Fake>) -> Answer {
    match next {
        Next::Answer(a) => a,
        other => panic!("{other:?}"),
    }
}
fn started(next: Next<Fake>) -> (Box<Chosen>, Option<Named<Fake>>) {
    match next {
        Next::Start(c, f) => (c, f),
        other => panic!("{other:?}"),
    }
}
impl std::fmt::Debug for Fake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Fake")
    }
}
fn opened(app: &str) -> Answer {
    Answer::Opened {
        app: app.into(),
        unsaved: None,
    }
}
fn broken(reason: &str) -> Answer {
    let reason = reason.into();
    Answer::Broken { reason }
}

#[test]
fn open_worker_never_answers() {
    let mut d = desktop();
    let (silent, _open) = Fake::silent();
    let stuck = d.begin(&FILE, silent, apps(&[EDIT])).unwrap();
    let second = d.begin(&FILE, Fake::new(b"hi"), apps(&[EDIT])).unwrap();
    assert_eq!(started(d.wait(&second)).0.at, at(EDIT));
    assert!(matches!(d.next(&stuck, TIME - 1, true), Next::Wait));
    assert_eq!(answer(d.next(&stuck, TIME, true)), Answer::Expired);
    // The main loop looks again at the deadline, and before it if a wake-up is lost.
    assert!(stuck.job.deadline(0) < TIME);
    assert_eq!(stuck.job.deadline(TIME - 1), TIME);
}
#[test]
fn open_worker_answer_after_lock() {
    let mut d = desktop();
    let chosen = d.chose(EDIT);
    let mut s = Session::<()>::new(1, 7).unwrap();
    let o = d.begin(
        &file("a.txt", None, None, Keep::Forget),
        Fake::new(b""),
        apps(&[EDIT]),
    );
    let o = o.unwrap();
    d.finished();
    let _ = s.lock(true);
    let allowed = s.check_launch().is_ok();
    assert_eq!(answer(d.next(&o, 1, allowed)), Answer::Refused);
    assert_eq!(d.choices(), chosen);
    // Only the lock was in the way.
    let _ = s.lock(false);
    let allowed = s.check_launch().is_ok();
    let (app, _) = started(d.next(&o, 1, allowed));
    assert_eq!((&app.at, d.choices()), (&at(EDIT), chosen));
    assert_eq!(app.answer(HANDLED, true, &d.dir, 7), opened("Edit"));
    assert_eq!(d.choices(), Choices::default());
}
#[test]
fn an_app_that_took_the_file_after_the_lock_is_not_remembered() {
    let mut d = desktop();
    let list = [EDIT, OTHER];
    d.done(&file("a.txt", Some("Edit.app"), None, Keep::Always), &list);
    let before = d.stored();
    for keep in [Keep::Always, Keep::Forget] {
        let q = file("a.txt", Some("Other.app"), None, keep);
        let (chosen, _) = started(d.ask(&q, &list));
        let a = chosen.answer(HANDLED, false, &d.dir, 7);
        let Answer::Opened {
            app,
            unsaved: Some(why),
        } = a
        else {
            panic!("{a:?}")
        };
        assert!(app == "Other" && why.contains("locked"), "{why}");
        assert_eq!(d.stored(), before);
    }
}
#[test]
fn an_app_is_asked_only_as_the_newest_list_has_it() {
    let mut d = desktop();
    let (chosen, _) = started(d.ask(&FILE, &[EDIT, CLOCK]));
    assert_eq!(chosen.entry(&apps(&[EDIT])).unwrap().location, at(EDIT));
    // Gone, replaced by another version, or in a folder that cannot be read.
    let newer: Bundle = (System, "Edit.app", "Edit", "[files]\naccepts=[\"a/b\"]");
    let mut unread = apps(&[EDIT]);
    let _ = unread.refresh(System, [Err(Error::Unavailable)]);
    for list in [apps(&[OTHER]), apps(&[newer]), unread] {
        let why = chosen.entry(&list).unwrap_err();
        assert!(matches!(why, Unstarted::Code(Error::Changed)), "{why:?}");
    }
}
#[test]
fn a_file_that_cannot_be_limited_is_refused_unread() {
    let mut d = desktop();
    let chosen = d.chose(EDIT);
    let f = Fake {
        limits: false,
        ..Fake::new(b"hello")
    };
    let (limited, reads) = (f.limited.clone(), f.reads.clone());
    let q = file("a.txt", None, None, Keep::Forget);
    let o = d.begin(&q, f, apps(&[EDIT])).unwrap();
    assert_eq!(answer(d.wait(&o)), Answer::Refused);
    assert_eq!(limited.load(Ordering::SeqCst), 1);
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    assert_eq!(d.choices(), chosen);
}
#[test]
fn a_file_that_cannot_be_read_is_told_and_starts_nothing() {
    let mut d = desktop();
    let chosen = d.chose(EDIT);
    let f = |is_file, says: &[Option<usize>]| Fake {
        is_file,
        says: says.into(),
        ..Fake::new(b"hello")
    };
    for f in [
        f(None, &[]),
        f(Some(true), &[None]),
        f(Some(true), &[Some(5), None]),
    ] {
        let q = file("a.txt", None, None, Keep::Forget);
        let o = d.begin(&q, f, apps(&[EDIT])).unwrap();
        assert_eq!(answer(d.wait(&o)), broken("The file cannot be read"));
        assert_eq!(d.choices(), chosen);
    }
}
#[test]
fn a_file_service_that_lies_about_a_read_does_no_harm() {
    let f = Fake {
        says: vec![Some(1), Some(usize::MAX)],
        ..Fake::new(b"")
    };
    let seen = look(f, TIME).unwrap();
    assert!(seen.head.len() == 4_096 && !seen.whole);
}
#[test]
fn a_result_that_was_in_time_counts_however_late_the_main_loop_looks() {
    let mut d = desktop();
    let o = d.begin(&FILE, Fake::new(b""), apps(&[EDIT])).unwrap();
    d.finished();
    assert_eq!(started(d.next(&o, 2 * TIME, true)).0.at, at(EDIT));
}
#[test]
fn a_worker_that_ends_without_a_result_was_not_slow() {
    let mut d = desktop();
    let mut o = d.begin(&FILE, Fake::new(b""), apps(&[EDIT])).unwrap();
    // Here only the thread ends. In a guest this would end `appd`.
    o.job = d
        .workers
        .start(TIME, |_| panic!("on purpose"), || ())
        .unwrap();
    let expected = broken("The desktop could not finish this, try again");
    assert_eq!(answer(d.wait(&o)), expected);
}
#[test]
fn a_newer_list_without_a_folder_is_not_taken_over() {
    let mut d = desktop();
    let list = [EDIT, OTHER];
    let newer = |d: &mut Desktop| {
        let mut half = apps(&list);
        let _ = half.refresh(Home, [Err(sumi_bundle::Error::Unavailable)]);
        let half = d.scans.numbers().read(|| half);
        let expected = broken("~/applications cannot be read");
        assert_eq!(d.scans.finish(half).err(), Some(expected));
    };
    let o = d.begin(&FILE, Fake::new(b""), apps(&list)).unwrap();
    newer(&mut d);
    let a = answer(d.wait(&o));
    assert!(matches!(a, Answer::Choose { .. }), "{a:?}");
    let q = file("a.txt", Some("Other.app"), None, Keep::No);
    let o = d.begin(&q, Fake::new(b""), apps(&list)).unwrap();
    newer(&mut d);
    assert_eq!(started(d.wait(&o)).0.at, at(OTHER));
}
#[test]
fn a_refusal_forgets_nothing() {
    let mut d = desktop();
    let mut chosen = d.chose(EDIT);
    // One for a type that nobody defines any more.
    let edit = chosen.types["text/plain"].clone();
    chosen.types.insert("a/bin".into(), edit);
    chosen.extensions.insert("bin".into(), "a/bin".into());
    chosen.save(&d.dir, 7).unwrap();
    let kind = || "Plain text".to_owned();
    let twin: Bundle = (Home, "Edit.app", "Edit too", EDIT.3);
    let ask = |name, app| file(name, app, None, Keep::Forget);
    let cases: [(Request, &[Bundle], Answer); 8] = [
        (
            ask("a.txt", Some("Clock.app")),
            &[EDIT, CLOCK],
            Answer::Unsupported { kind: kind() },
        ),
        (
            ask("a.txt", Some("Suzuri.app")),
            &[EDIT],
            Answer::Unsupported { kind: kind() },
        ),
        (ask("a.txt", Some("Gone.app")), &[EDIT], Answer::Missing),
        (
            ask("a.txt", Some("Edit.app")),
            &[EDIT, twin],
            Answer::Ambiguous(vec![
                Place {
                    origin: Origin::System,
                    directory: "Edit.app".into(),
                },
                Place {
                    origin: Origin::Home,
                    directory: "Edit.app".into(),
                },
            ]),
        ),
        (
            ask("a.txt", None),
            &[NEEDY],
            broken("Needy: Check required permissions"),
        ),
        (
            ask("a.txt", None),
            &[CLOCK],
            Answer::Nothing { kind: kind() },
        ),
        (ask("a.bin", None), &[EDIT], Answer::Unknown),
        (
            file("a.txt", None, Some("image/png"), Keep::Forget),
            &[EDIT],
            Answer::Refused,
        ),
    ];
    for (q, list, expected) in cases {
        assert_eq!(answer(d.ask(&q, list)), expected);
        assert_eq!(d.choices(), chosen, "{expected:?}");
    }
    // It is forgotten when the file opens.
    assert_eq!(
        d.done(&ask("a.bin", Some("Edit.app")), &[EDIT]),
        opened("Edit")
    );
    assert!(d.choices().extensions.is_empty());
}
#[test]
fn an_app_that_did_not_take_the_file_changes_no_choice() {
    use Code::*;
    let mut d = desktop();
    d.chose(EDIT);
    let before = d.stored();
    assert_eq!(before.len(), 1);
    let unstarted = [
        Handled,
        Unsupported,
        Cancelled,
        Failed,
        Expired,
        Lost,
        Uncertain,
        Denied,
        Busy,
        Ambiguous,
        Stale,
        Reset,
    ];
    let code = [
        Error::Limit,
        Error::Invalid("it"),
        Error::Unsupported("it".into()),
        Error::Ambiguous,
        Error::Missing,
        Error::Changed,
        Error::Unavailable,
    ];
    let unstarted = unstarted.map(Unstarted::Submit).into_iter();
    let unstarted: Vec<_> = unstarted.chain(code.map(Unstarted::Code)).collect();
    let ends = [
        Outcome::Denied,
        Outcome::Cancelled,
        Outcome::Expired,
        Outcome::Lost,
        Outcome::Uncertain,
        Outcome::Replied(Reply::Unsupported),
        Outcome::Replied(Reply::Cancelled),
        Outcome::Replied(Reply::Failed),
    ];
    let list = [EDIT, OTHER];
    for keep in [Keep::Forget, Keep::Always] {
        let q = file("a.txt", Some("Other.app"), None, keep);
        let (chosen, _) = started(d.ask(&q, &list));
        assert_eq!(d.stored(), before, "{keep:?}");
        for why in &unstarted {
            chosen.refused(why);
            assert_eq!(d.stored(), before, "{keep:?} {why:?}");
        }
        for outcome in ends {
            for outdated in [false, true] {
                let (chosen, _) = started(d.ask(&q, &list));
                chosen.answer(outcome, outdated, &d.dir, 7);
                assert_eq!(d.stored(), before, "{keep:?} {outcome:?}");
            }
        }
    }
    // Only this one does.
    let q = file("a.txt", Some("Other.app"), None, Keep::Forget);
    assert_eq!(d.done(&q, &list), opened("Other"));
    assert_eq!(d.choices(), Choices::default());
}
#[test]
fn a_choice_that_was_kept_meanwhile_for_another_type_survives() {
    let mut d = desktop();
    d.chose(EDIT);
    let paint: Bundle = (
        Home,
        "Paint.app",
        "Paint",
        "[files]\naccepts=[\"image/png\"]",
    );
    let list = [EDIT, OTHER, paint];
    for keep in [Keep::Forget, Keep::Always] {
        let q = file("a.txt", Some("Other.app"), None, keep);
        let (chosen, _) = started(d.ask(&q, &list));
        // Another request ends while the user decides about this app.
        let png = file("a.png", None, None, Keep::Always);
        assert_eq!(d.done(&png, &list), opened("Paint"));
        assert_eq!(chosen.answer(HANDLED, true, &d.dir, 7), opened("Other"));
        let kept = d.choices().types;
        assert_eq!(kept["image/png"].at, at(paint));
        assert_eq!(kept.contains_key("text/plain"), keep == Keep::Always);
        d.done(&file("a.png", None, None, Keep::Forget), &list);
        d.done(&file("a.txt", Some("Edit.app"), None, Keep::Always), &list);
    }
}
#[test]
fn open_worker_answer_after_the_app_was_removed() {
    let mut d = desktop();
    let o = d.begin(&FILE, Fake::new(b""), apps(&[EDIT])).unwrap();
    d.finished();
    // The launcher reads the folders after the worker, and the app is gone.
    d.read(apps(&[]));
    let kind = "Plain text".into();
    assert_eq!(answer(d.wait(&o)), Answer::Nothing { kind });
}
#[test]
fn a_newer_list_of_apps_is_taken_over() {
    let mut d = desktop();
    d.read(apps(&[]));
    assert_eq!(d.done(&FILE, &[EDIT]), opened("Edit"));
    assert!(d.scans.newest().unwrap().get(&at(EDIT)).is_ok());
}
#[test]
fn a_list_is_as_new_as_its_reading_however_slow_the_file_was() {
    let mut d = desktop();
    let (slow, answers) = Fake::silent();
    let q = file("a.txt", Some("Other.app"), None, Keep::No);
    // The app is copied in after the launcher has read the folders, and before
    // the worker does.
    let o = d.begin(&q, slow, apps(&[EDIT, OTHER])).unwrap();
    d.read(apps(&[EDIT]));
    drop(answers);
    assert_eq!(started(d.wait(&o)).0.at, at(OTHER));
    assert!(d.scans.newest().unwrap().get(&at(OTHER)).is_ok());
}
#[test]
fn what_there_was_no_time_for_is_not_blamed_on_the_apps() {
    let mut d = desktop();
    let half = |root| {
        let mut list = apps(&[EDIT]);
        let _ = list.refresh(root, [Err(sumi_bundle::Error::Unavailable)]);
        list
    };
    for (now, late) in [(TIME - 1, false), (TIME, true)] {
        let unreadable = Fake {
            is_file: None,
            ..Fake::new(b"")
        };
        for (f, list, reason) in [
            (Fake::new(b""), half(System), "/applications cannot be read"),
            (Fake::new(b""), half(Home), "~/applications cannot be read"),
            (unreadable, apps(&[EDIT]), "The file cannot be read"),
        ] {
            let o = d.begin_at(&FILE, f, now, list).unwrap();
            let expected = if late {
                Answer::Expired
            } else {
                broken(reason)
            };
            assert_eq!(answer(d.wait(&o)), expected);
        }
    }
}
#[test]
fn open_worker_a_folder_is_refused() {
    let mut d = desktop();
    let f = Fake {
        is_file: Some(false),
        ..Fake::new(b"")
    };
    let limited = f.limited.clone();
    let o = d.begin(&FILE, f, apps(&[EDIT])).unwrap();
    assert_eq!(answer(d.wait(&o)), Answer::Refused);
    assert_eq!(limited.load(Ordering::SeqCst), 0);
}
#[test]
fn open_worker_stops_answering_after_the_worker() {
    let mut d = desktop();
    let f = Fake::new(b"hello");
    let calls = f.calls.clone();
    let o = d.begin(&FILE, f, apps(&[EDIT])).unwrap();
    // It is found again by the clock alone, without the main loop asking the file.
    let next = d.wait(&o);
    let asked = calls.load(Ordering::SeqCst);
    let (chosen, named) = started(next);
    let mut s = Session::new(1, 7).unwrap();
    let named = named.unwrap();
    let profile = Profile {
        installation: [1; 32],
        multiple: true,
        document: true,
        background: false,
    };
    let payload = Transfer::document(named.file, &named.name);
    s.admit(
        Destination::Bundle(profile, None),
        Intent::Documents,
        1,
        STARTUP,
        payload,
    )
    .unwrap();
    assert_eq!(chosen.answer(HANDLED, true, &d.dir, 7), opened("Edit"));
    assert_eq!(calls.load(Ordering::SeqCst), asked);
}
#[test]
fn only_so_many_workers_run_even_if_nobody_waits_for_them() {
    let mut d = desktop();
    let (silent, open) = Fake::silent();
    for _ in 0..WORKERS {
        let f = Fake {
            limited: Default::default(),
            ..silent.clone()
        };
        // Dropped at once, as when the caller ends.
        assert!(d.begin(&FILE, f, apps(&[])).is_some());
    }
    assert!(d.begin(&FILE, Fake::new(b""), apps(&[])).is_none());
    drop(open);
    let free = (0..2_000).any(|_| {
        std::thread::sleep(Duration::from_millis(1));
        d.begin(&FILE, Fake::new(b""), apps(&[])).is_some()
    });
    assert!(free);
}
#[test]
fn only_a_lack_of_workers_is_told_as_too_many_files() {
    let mut d = desktop();
    let (silent, _open) = Fake::silent();
    // No thread can have a stack of this size.
    let odd = d.workers.start_with(1 << 60, TIME, |_| (), || ());
    let expected = broken("The desktop could not start this, try again");
    assert_eq!(odd.err(), Some(expected));
    for _ in 0..WORKERS {
        let f = Fake {
            limited: Default::default(),
            ..silent.clone()
        };
        assert!(d.begin(&FILE, f, apps(&[])).is_some());
    }
    let one_more = d.begin_at(&FILE, Fake::new(b""), 1, apps(&[]));
    assert_eq!(one_more.err(), Some(Answer::Busy));
}
#[test]
fn a_dropped_job_tells_its_worker_to_stop() {
    let (send, stopped) = channel();
    let workers = Workers::default();
    let (go, wait) = channel::<()>();
    let job = workers
        .start(
            TIME,
            move |stop| {
                let _ = wait.recv();
                send.send(stop.load(Ordering::SeqCst)).unwrap();
            },
            || (),
        )
        .unwrap();
    drop(job);
    go.send(()).unwrap();
    assert!(stopped.recv().unwrap());
    // It then reads no folders.
    let (apps, types) = (|| panic!("read"), || panic!("read"));
    let found = search(Some(Fake::new(b"")), &true.into(), TIME, || 1, apps, types);
    assert!(found.is_err());
}
#[test]
fn a_worker_has_room_for_the_deepest_manifest() {
    let workers = Workers::default();
    // As deep as the largest `app.toml` allows.
    let deep = sumi_bundle::MAX_SOURCE / 2 - 2;
    let toml = format!("a={}{}", "[".repeat(deep), "]".repeat(deep));
    let dotted = format!("{}=1", vec!["a"; deep].join("."));
    let tables = format!("a={}1{}", "{a=".repeat(deep / 2), "}".repeat(deep / 2));
    let job = workers.start(
        TIME,
        move |_| {
            for text in [toml, dotted, tables] {
                assert!(text.len() <= sumi_bundle::MAX_SOURCE);
                let e = Entry::parse(at(EDIT), text.as_bytes());
                assert!(e.is_err());
                assert!(Types::system(text.as_bytes()).is_err());
            }
        },
        || (),
    );
    let job = job.unwrap();
    let result = loop {
        match job.poll(1) {
            None => std::thread::sleep(Duration::from_millis(1)),
            Some(result) => break result,
        }
    };
    assert_eq!(result, Ok(()));
}
#[test]
fn the_head_is_read_to_its_end_and_no_further() {
    let long: Vec<u8> = (0..10_000u32).map(|n| n as u8).collect();
    for (len, whole) in [(0, true), (1, true), (4_095, true), (10_000, false)] {
        let f = Fake::new(&long[..len]);
        let seen = look(f, TIME).unwrap();
        assert_eq!(seen.head, long[..len.min(4_096)]);
        assert_eq!(seen.whole, whole, "{len}");
    }
}
#[test]
fn the_contents_decide_when_the_name_does_not() {
    let mut d = desktop();
    let q = file("README", None, None, Keep::No);
    let o = d.begin(&q, Fake::new(b"hello"), apps(&[EDIT])).unwrap();
    assert_eq!(started(d.wait(&o)).0.at, at(EDIT));
    assert_eq!(answer(d.ask(&q, &[EDIT])), Answer::Unknown);
}
#[test]
fn the_app_gets_the_real_name_without_control_characters() {
    let mut d = desktop();
    let q = file("a\x1b[2J.txt", None, None, Keep::No);
    let (_, named) = started(d.ask(&q, &[EDIT]));
    let named = named.unwrap();
    let t = Transfer::document(named.file, &named.name);
    assert_eq!(t.details().unwrap().name, "a\u{fffd}[2J.txt");
}
#[test]
fn only_a_type_of_this_file_can_be_asked_for() {
    let mut d = desktop();
    for keep in [Keep::No, Keep::Always, Keep::Forget] {
        let before = d.choices();
        let q = file("a.txt", Some("Edit.app"), Some("image/png"), keep);
        assert_eq!(d.done(&q, &[EDIT]), Answer::Refused);
        assert_eq!(d.choices(), before);
        // A type nobody knows, for a file nobody knows.
        let q = file("a.bin", Some("Edit.app"), Some("text/plain"), keep);
        assert_eq!(d.done(&q, &[EDIT]), Answer::Refused);
        assert_eq!(d.choices(), before);
        d.done(&file("a.txt", None, None, Keep::Always), &[EDIT]);
    }
    let list = [DUP, RIVAL];
    let q = file("f.dup", Some("Rival.app"), Some("a/rival"), Keep::No);
    assert_eq!(d.done(&q, &list), opened("Rival"));
    // Dup says it is something else.
    let q = file("f.dup", Some("Dup.app"), Some("a/rival"), Keep::No);
    let kind = "Rival".into();
    assert_eq!(d.done(&q, &list), Answer::Unsupported { kind });
}
#[test]
fn a_choice_is_kept_once_the_app_has_the_file() {
    let mut d = desktop();
    let list = [EDIT, OTHER];
    let q = file("a.txt", Some("Other.app"), None, Keep::Always);
    // Not if the app did not take it.
    for lost in [Outcome::Lost, Outcome::Uncertain, Outcome::Denied] {
        let (chosen, _) = started(d.ask(&q, &list));
        chosen.answer(lost, true, &d.dir, 7);
        assert_eq!(d.choices(), Choices::default());
    }
    assert_eq!(d.done(&q, &list), opened("Other"));
    let plain = file("a.txt", None, None, Keep::No);
    assert_eq!(d.done(&plain, &list), opened("Other"));
    // And forgetting asks again.
    let ask = file("a.txt", None, None, Keep::Forget);
    let Answer::Choose {
        apps,
        more,
        unsaved: None,
    } = d.done(&ask, &list)
    else {
        panic!()
    };
    let names: Vec<_> = apps.iter().map(|a| (&*a.name, &*a.mime)).collect();
    assert_eq!(names, [("Edit", "text/plain"), ("Other", "text/plain")]);
    assert_eq!(apps[1].place.origin, Origin::Home);
    assert_eq!(apps[1].place.directory, "Other.app");
    assert!(!more);
    assert_eq!(d.choices(), Choices::default());
}
#[test]
fn a_choice_that_cannot_be_kept_is_told_and_does_not_stop_the_file() {
    let mut d = desktop();
    let reason = |a: Answer| match a {
        Answer::Opened {
            unsaved: Some(why), ..
        } => why,
        other => panic!("{other:?}"),
    };
    let always = file("a.txt", Some("Edit.app"), None, Keep::Always);
    // Full.
    let mut full = Choices::default();
    for n in 0..256 {
        full.extensions.insert(format!("e{n}"), "a/b".into());
    }
    full.save(&d.dir, 7).unwrap();
    assert!(reason(d.done(&always, &[EDIT])).contains("256"));
    assert_eq!(d.choices(), full);
    // A folder in place of the file that `save` writes first.
    std::fs::create_dir(d.dir.join("choices.new")).unwrap();
    std::fs::remove_file(d.dir.join("choices")).unwrap();
    reason(d.done(&always, &[EDIT]));
    assert_eq!(d.choices(), Choices::default());
    // Nothing to keep it for.
    let q = file("a.bin", Some("Edit.app"), None, Keep::Always);
    reason(d.done(&q, &[EDIT]));
    // Forgetting nothing writes nothing.
    let q = file("a.txt", None, None, Keep::Forget);
    assert_eq!(d.done(&q, &[EDIT]), opened("Edit"));
}
#[test]
fn a_choice_that_may_not_last_is_told_until_it_does() {
    use std::os::unix::fs::PermissionsExt;
    let mut d = desktop();
    let list = [EDIT, OTHER];
    let set = |d: &Desktop, mode| {
        std::fs::set_permissions(&d.dir, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let always = file("a.txt", Some("Other.app"), None, Keep::Always);
    let forget = file("a.txt", Some("Other.app"), None, Keep::Forget);
    for q in [always, forget] {
        // The new file is in place, but the folder cannot be synced.
        set(&d, 0o300);
        for _ in 0..2 {
            let a = d.done(&q, &list);
            assert!(
                matches!(
                    a,
                    Answer::Opened {
                        unsaved: Some(_),
                        ..
                    }
                ),
                "{a:?}"
            );
        }
        set(&d, 0o700);
        let stored = d.stored();
        assert_eq!(d.done(&q, &list), opened("Other"));
        assert_eq!(d.stored(), stored);
    }
}
#[test]
fn a_choice_that_cannot_be_forgotten_is_told() {
    let mut d = desktop();
    d.done(&file("a.txt", None, None, Keep::Always), &[EDIT]);
    let before = d.choices();
    assert_ne!(before, Choices::default());
    std::fs::create_dir(d.dir.join("choices.new")).unwrap();
    let q = file("a.txt", None, None, Keep::Forget);
    let a = d.done(&q, &[EDIT]);
    assert!(
        matches!(
            a,
            Answer::Opened {
                unsaved: Some(_),
                ..
            }
        ),
        "{a:?}"
    );
    assert_eq!(d.choices(), before);
    // Also if the user is asked now.
    let a = d.done(&q, &[EDIT, OTHER]);
    let Answer::Choose {
        apps,
        unsaved: Some(why),
        ..
    } = a
    else {
        panic!("{a:?}")
    };
    assert!(apps.len() == 2 && !why.is_empty());
    assert_eq!(d.choices(), before);
}
#[test]
fn choices_that_cannot_be_read_stop_the_file_and_stay() {
    let mut d = desktop();
    std::fs::create_dir(d.dir.join("choices")).unwrap();
    for keep in [Keep::No, Keep::Always, Keep::Forget] {
        let a = d.done(&file("a.txt", None, None, keep), &[EDIT]);
        assert!(matches!(a, Answer::Broken { .. }), "{a:?}");
    }
    assert!(d.dir.join("choices").is_dir());
    // Starting an app needs none.
    assert_eq!(d.done(&start("Edit.app"), &[EDIT]), opened("Edit"));
}
#[test]
fn a_folder_of_apps_that_cannot_be_read_stops_the_request() {
    let mut d = desktop();
    for (root, name) in [(System, "/applications"), (Home, "~/applications")] {
        for q in [FILE, start("Edit.app")] {
            let mut list = apps(&[EDIT]);
            let _ = list.refresh(root, [Err(sumi_bundle::Error::Unavailable)]);
            let a = answer(d.over(&q, list));
            let Answer::Broken { reason } = a else {
                panic!("{a:?}")
            };
            assert!(reason.starts_with(name), "{reason}");
        }
    }
    // One bundle too many counts as that too.
    let mut list = apps(&[EDIT]);
    let names: Vec<String> = (0..257).map(|n| format!("A{n}.app")).collect();
    let _ = list.refresh(Home, names.iter().map(|n| Ok((&**n, &b""[..]))));
    assert!(matches!(answer(d.over(&FILE, list)), Answer::Broken { .. }));
}
#[test]
fn a_list_that_was_begun_earlier_does_not_take_over() {
    let mut d = desktop();
    let numbers = d.scans.numbers();
    // The second reading begins and ends while the first one is still going on.
    let mut second = None;
    let first = numbers.read(|| {
        second = Some(numbers.read(|| apps(&[EDIT])));
        apps(&[])
    });
    d.scans.finish(second.unwrap()).unwrap();
    assert!(d.scans.finish(first).unwrap().get(&at(EDIT)).is_ok());
    assert!(d.scans.newest().unwrap().get(&at(EDIT)).is_ok());
}
#[test]
fn without_the_system_table_no_file_is_opened() {
    let mut d = desktop();
    for (q, stops) in [(FILE, true), (start("Edit.app"), false)] {
        let mut o = d.begin(&q, Fake::new(b""), apps(&[])).unwrap();
        let f = (q.handles() == 1).then(|| look(Fake::new(b""), TIME).unwrap());
        let apps = apps(&[EDIT]);
        let apps = d.scans.numbers().read(|| apps);
        let work = |_: &_| {
            Ok(Look {
                file: f,
                apps,
                types: None,
            })
        };
        o.job = d.workers.start(TIME, work, || ()).unwrap();
        let next = d.wait(&o);
        assert_eq!(matches!(next, Next::Answer(Answer::Broken { .. })), stops);
    }
}
#[test]
fn a_named_app_that_is_missing_or_broken_is_told_apart() {
    let mut d = desktop();
    let list = || {
        let mut list = apps(&[EDIT, NEEDY]);
        let home = [
            (NEEDY.1, manifest(NEEDY.2, NEEDY.3)),
            ("Bad.app", "nonsense".into()),
        ];
        list.refresh(Home, home.iter().map(|(n, t)| Ok((*n, t.as_bytes()))))
            .unwrap();
        list
    };
    for (app, expected) in [
        ("Gone.app", Answer::Missing),
        ("Bad.app", broken("Check app.toml")),
        ("Needy.app", broken("Needy: Check required permissions")),
    ] {
        let q = file("a.txt", Some(app), None, Keep::Forget);
        assert_eq!(answer(d.over(&q, list())), expected);
        assert_eq!(answer(d.over(&start(app), list())), expected);
    }
}
#[test]
fn an_app_that_the_type_chose_is_named_if_it_is_broken() {
    let mut d = desktop();
    let expected = broken("Needy: Check required permissions");
    assert_eq!(answer(d.ask(&FILE, &[NEEDY])), expected);
}
#[test]
fn an_app_in_both_folders_needs_its_folder() {
    let mut d = desktop();
    let twin: Bundle = (Home, "Edit.app", "Edit too", EDIT.3);
    let list = [EDIT, twin];
    let place = |origin| Place {
        origin,
        directory: "Edit.app".into(),
    };
    let both = Answer::Ambiguous(vec![place(Origin::System), place(Origin::Home)]);
    assert_eq!(d.done(&start("Edit.app"), &list), both);
    assert_eq!(
        d.done(&file("a.txt", Some("Edit.app"), None, Keep::No), &list),
        both
    );
    for (origin, name) in [(Origin::System, "Edit"), (Origin::Home, "Edit too")] {
        let app = App {
            origin: Some(origin),
            directory: "Edit.app",
        };
        let q = Request::Start { serial: 1, app };
        assert_eq!(d.done(&q, &list), opened(name));
    }
}
#[test]
fn the_terminal_can_be_started_and_opens_no_file() {
    let mut d = desktop();
    let terminal = d.sealed[0].location.clone();
    let (chosen, f) = started(d.ask(&start("Suzuri.app"), &[]));
    assert!(chosen.at == terminal && f.is_none());
    let q = file("a.txt", Some("Suzuri.app"), None, Keep::No);
    let kind = "Plain text".to_owned();
    assert_eq!(d.done(&q, &[EDIT]), Answer::Unsupported { kind });
    // Another one of its name in the home folder is not taken for it.
    let fake: Bundle = (Home, "Suzuri.app", "Fake", "");
    let a = d.done(&start("Suzuri.app"), &[fake]);
    assert!(matches!(a, Answer::Ambiguous(_)), "{a:?}");
}
#[test]
fn a_sealed_app_is_never_the_one_in_the_applications_folder() {
    const TEXT: &str = "[files]\naccepts=[\"text/plain\"]";
    let there: Bundle = (System, "Kokoro.app", "Fake", TEXT);
    let mine: Bundle = (Home, "Kokoro.app", "Mine", TEXT);
    let from = |origin| Request::Start {
        serial: 1,
        app: App {
            origin,
            directory: "Kokoro.app",
        },
    };
    let mut d = desktop();
    // The boot image does not have it. Its place stays empty.
    for list in [&[][..], &[there]] {
        for origin in [None, Some(Origin::System)] {
            assert_eq!(d.done(&from(origin), list), Answer::Missing);
        }
    }
    let a = d.done(&from(None), &[there, mine]);
    assert!(matches!(a, Answer::Ambiguous(_)), "{a:?}");
    // The boot image has it.
    d.sealed.push(sealed("Kokoro"));
    for origin in [None, Some(Origin::System)] {
        assert_eq!(d.done(&from(origin), &[there]), opened("Kokoro"));
    }
    // A copy in the home folder is started if the user says so, and opens no files.
    assert_eq!(
        d.done(&from(Some(Origin::Home)), &[there, mine]),
        opened("Mine")
    );
    let a = d.done(&FILE, &[there, mine]);
    assert!(matches!(a, Answer::Nothing { .. }), "{a:?}");
    assert_eq!(d.done(&FILE, &[there, mine, EDIT]), opened("Edit"));
}
#[test]
fn nothing_with_the_name_of_the_terminal_is_chosen_for_a_file() {
    // It accepts the type itself, so it would be the nearest.
    const LOG: &str = "[files]\naccepts=[\"text/plain\",\"text/x-log\"]\n[types.\"text/x-log\"]\nname=\"Log\"\nextensions=[\"log\"]\nkind_of=\"text/plain\"";
    let in_system: Bundle = (System, "Suzuri.app", "Suzuri", LOG);
    let in_home: Bundle = (Home, "Suzuri.app", "Suzuri", LOG);
    for lies in [&[in_system][..], &[in_home], &[in_system, in_home]] {
        let mut d = desktop();
        let with = |more: &[Bundle]| [lies, more].concat();
        for keep in [Keep::No, Keep::Forget] {
            for name in ["a.txt", "a.log"] {
                let a = d.done(&file(name, None, None, keep), &with(&[]));
                assert!(matches!(a, Answer::Nothing { .. }), "{a:?}");
                let a = d.done(&file(name, None, None, keep), &with(&[EDIT]));
                assert_eq!(a, opened("Edit"));
                let a = d.done(&file(name, None, None, keep), &with(&[EDIT, OTHER]));
                let Answer::Choose { apps, .. } = a else {
                    panic!("{a:?}")
                };
                let names: Vec<_> = apps.iter().map(|c| &*c.name).collect();
                assert_eq!(names, ["Edit", "Other"]);
            }
        }
        // Not even if the user names it, or chose it at a time when that worked.
        for origin in [Origin::System, Origin::Home] {
            let app = Some(App {
                origin: Some(origin),
                directory: "Suzuri.app",
            });
            let q = Request::File {
                serial: 1,
                name: "a.txt",
                app,
                mime: None,
                keep: Keep::Always,
            };
            let a = d.done(&q, &with(&[EDIT]));
            assert!(
                matches!(a, Answer::Unsupported { .. } | Answer::Missing),
                "{a:?}"
            );
        }
        let mut old = Choices::default();
        let app = crate::choices::App {
            id: "org.suzuri".into(),
            at: at(lies[0]),
        };
        old.types.insert("text/plain".into(), app);
        old.save(&d.dir, 7).unwrap();
        assert_eq!(d.done(&FILE, &with(&[EDIT])), opened("Edit"));
    }
}
#[test]
fn an_app_that_does_not_open_the_type_is_refused_with_the_name_of_the_type() {
    let mut d = desktop();
    let kind = |s: &str| s.to_owned();
    let q = file("a.txt", Some("Clock.app"), None, Keep::No);
    let expected = Answer::Unsupported {
        kind: kind("Plain text"),
    };
    assert_eq!(d.done(&q, &[EDIT, CLOCK]), expected);
    let q = file("a.bin", Some("Clock.app"), None, Keep::No);
    let expected = Answer::Unsupported { kind: kind("") };
    assert_eq!(d.done(&q, &[EDIT, CLOCK]), expected);
    let q = file("a.png", None, None, Keep::No);
    let expected = Answer::Nothing {
        kind: kind("PNG image"),
    };
    assert_eq!(d.done(&q, &[EDIT, CLOCK]), expected);
}
#[test]
fn at_most_sixteen_apps_are_offered() {
    let mut d = desktop();
    let list: Vec<(String, String)> = (0..17)
        .map(|n| {
            (
                format!("A{n:02}.app"),
                manifest(&format!("A{n:02}"), EDIT.3),
            )
        })
        .collect();
    for (n, expected) in [(16, false), (17, true)] {
        let mut some = apps(&[]);
        let items = list[..n].iter().map(|(n, t)| Ok((&**n, t.as_bytes())));
        some.refresh(Home, items).unwrap();
        let Answer::Choose { apps, more, .. } = answer(d.over(&FILE, some)) else {
            panic!()
        };
        assert_eq!((apps.len(), more), (16, expected));
        assert_eq!(apps[15].name, "A15");
    }
}
#[test]
fn every_end_of_a_request_has_its_answer() {
    let mut d = desktop();
    let app = || "Edit".to_owned();
    let kind = "Plain text".to_owned();
    let both: [(Outcome, Answer); 8] = [
        (HANDLED, opened("Edit")),
        (Outcome::Uncertain, Answer::Uncertain),
        (Outcome::Expired, Answer::Expired),
        (Outcome::Denied, Answer::Refused),
        (Outcome::Cancelled, Answer::Refused),
        (Outcome::Replied(Reply::Cancelled), Answer::Refused),
        (Outcome::Lost, Answer::Ended { app: app() }),
        (Outcome::Outdated, Answer::Outdated { app: app() }),
    ];
    let failed = Outcome::Replied(Reply::Failed);
    for (q, why) in [
        (FILE, "Edit could not open the file"),
        (start("Edit.app"), "Edit could not be started or shown"),
    ] {
        let (chosen, _) = started(d.ask(&q, &[EDIT]));
        assert_eq!(chosen.answer(failed, true, &d.dir, 7), broken(why));
    }
    for q in [FILE, start("Edit.app")] {
        for (outcome, expected) in both.clone() {
            // With nothing to remember, a lock changes nothing.
            for allowed in [true, false] {
                let (chosen, _) = started(d.ask(&q, &[EDIT]));
                assert_eq!(chosen.answer(outcome, allowed, &d.dir, 7), expected);
            }
        }
    }
    let unsupported = Outcome::Replied(Reply::Unsupported);
    let (chosen, _) = started(d.ask(&FILE, &[EDIT]));
    assert_eq!(
        chosen.answer(unsupported, true, &d.dir, 7),
        Answer::Unsupported { kind }
    );
    // No file is part of a plain start.
    let (chosen, _) = started(d.ask(&start("Edit.app"), &[EDIT]));
    assert_eq!(
        chosen.answer(unsupported, true, &d.dir, 7),
        broken("Edit could not be started or shown")
    );
    let (chosen, _) = started(d.ask(&FILE, &[EDIT]));
    let changed = "Edit changed while it was being opened, try again";
    for (why, expected) in [
        (Unstarted::Submit(Code::Busy), Answer::Busy),
        (Unstarted::Submit(Code::Expired), Answer::Expired),
        (
            Unstarted::Submit(Code::Stale),
            broken("Edit changed or could not be checked, try again"),
        ),
        (
            Unstarted::Submit(Code::Failed),
            broken("The desktop could not get Edit ready"),
        ),
        (Unstarted::Submit(Code::Denied), Answer::Refused),
        (Unstarted::Code(Error::Changed), broken(changed)),
        (
            Unstarted::Code(Error::Missing),
            broken("Edit is missing its executable, its icon or a library"),
        ),
        (
            Unstarted::Code(Error::Unavailable),
            broken("A part of Edit, or a library that it needs, could not be read"),
        ),
        (
            Unstarted::Code(Error::Limit),
            broken("Edit: Check code, libraries and icon"),
        ),
    ] {
        assert_eq!(chosen.refused(&why), expected);
    }
}

/// The app that gets the file starts, and never says that it is ready. Whoever ran `open` waits for an
/// answer, also if nobody comes back to the screen.
#[test]
fn a_file_for_an_app_that_never_comes_has_an_answer() {
    use sumi_proto::window::starting::Shown;
    const HOUR: u64 = 3_600_000_000_000;
    const QUESTION: u64 = 121_000_000_000;
    for q in [file("a.txt", None, None, Keep::No), start("Edit.app")] {
        for asked in [false, true] {
            for (lock, expected) in [(true, Answer::Refused), (false, Answer::Expired)] {
                let mut d = desktop();
                let (chosen, _) = started(d.ask(&q, &[EDIT]));
                let mut s = Session::new(1, 7).unwrap();
                let p = Profile {
                    installation: [1; 32],
                    multiple: true,
                    document: true,
                    background: false,
                };
                let to = Destination::Bundle(p, None);
                let t = s.admit(to, chosen.intent(), 1, STARTUP, ()).unwrap();
                let mut limit = STARTUP;
                if asked {
                    // The person is asked for a permission first.
                    limit = QUESTION;
                    s.hold(t, limit).unwrap();
                }
                if lock {
                    assert!(s.lock(true).is_empty())
                }
                let away = Shown {
                    time_ns: 0,
                    now: false,
                };
                let mut now = 1;
                let outcome = loop {
                    if let Some(outcome) = s.take(t.id) {
                        break outcome;
                    }
                    let next = s.deadline().unwrap();
                    assert!(now < next && next < HOUR);
                    now = next;
                    s.expire(now, |_| Ok(away));
                };
                assert!(now <= limit, "{now}");
                assert_eq!(chosen.answer(outcome, !lock, &d.dir, 7), expected);
            }
        }
    }
}
