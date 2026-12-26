//! The apps that come with the system and start sealed, from the boot image, and
//! what each of them may do that no other app may.
//!
//! Such a right belongs to an instance that was started like that, and to nothing
//! else. A name, an id or a path gives none, and neither does [`Origin::System`]:
//! `/applications`, where an administrator copies apps, has it too.
use crate::{
    Profile,
    policy::{Ledger, Policy},
    programs::Choice,
};
use sumi_bundle::{
    Error, Result,
    catalogue::{Entry, Location, Origin},
    code::{CodeSet, Digest, Frozen},
    installation::{Record, Registry, SYSTEM_APPS},
};
use sumi_proto::app::control::ResultCode as Code;

#[derive(Debug)]
pub struct Rights {
    /// Start a shell, with the channels that belong to one.
    pub shell: bool,
    /// Get the list of windows, and what is in one.
    pub reads_windows: bool,
    /// Start with the desktop, closed, in the sheet at the top of it.
    pub sheet: bool,
    /// Start the programs in place of the launcher, as long as it works ([`crate::starter`]). Only for
    /// the app of the sheet.
    pub programs: bool,
    /// Offer a new file, which the person puts in `documents` in a box of Sumi. It never replaces one,
    /// and it sees neither the folder nor the name that the file got.
    pub saves: bool,
    /// What its view keeps of `appd`'s own.
    pub view: &'static [&'static str],
}
#[derive(Debug)]
pub struct SystemApp {
    /// In `/boot/applications`.
    pub directory: &'static str,
    pub id: &'static str,
    pub executable: &'static str,
    /// Whether there is only one instance of it.
    pub single: bool,
    /// In bytes.
    pub code_limit: u64,
    pub rights: Rights,
}
impl SystemApp {
    /// Whether it may ask for a box about files: one to `save` a file, or one to open one.
    pub fn asks_for_files(&self, save: bool) -> bool {
        save && self.rights.saves
    }
}
/// The terminal comes first.
pub static APPS: [SystemApp; SYSTEM_APPS] = [
    SystemApp {
        directory: "Suzuri.app",
        id: "org.sumi.suzuri",
        executable: "bin/suzuri",
        single: false,
        code_limit: 4 << 20,
        rights: Rights {
            shell: true,
            reads_windows: false,
            sheet: false,
            programs: false,
            saves: false,
            view: crate::terminal::VIEW,
        },
    },
    SystemApp {
        directory: "Kokoro.app",
        id: "org.sumi.kokoro",
        executable: "bin/kokoro",
        single: true,
        code_limit: 6 << 20,
        rights: Rights {
            shell: false,
            reads_windows: true,
            sheet: true,
            programs: true,
            saves: true,
            view: &["/svc/llm"],
        },
    },
];
/// There is no desktop without it.
pub fn terminal() -> &'static SystemApp {
    &APPS[0]
}
/// The desktop does without each of these if it is missing or not as in the table.
pub fn others() -> &'static [SystemApp] {
    &APPS[1..]
}
/// The app of the sheet at the top of the desktop.
pub fn sheet() -> Option<&'static SystemApp> {
    APPS.iter().find(|app| app.rights.sheet)
}

/// Whether the bundle is as the table says.
pub fn fits(app: &SystemApp, entry: &Entry) -> bool {
    let m = &entry.manifest;
    entry.location.origin == Origin::System
        && entry.location.directory == app.directory
        && m.application.id == app.id
        && m.application.executable == app.executable
        && m.lifecycle.single_instance == app.single
        && !m.lifecycle.background
        && m.supported(&[]).is_ok()
}
/// Whether this is the app of the table, unchanged since it was registered. It says
/// nothing about the code: [`sealed`] compares that too.
pub fn verifies(app: &SystemApp, entry: &Entry, record: &Record) -> bool {
    fits(app, entry)
        && record.id == entry.manifest.application.id
        && record.manifest == entry.source
}
/// The program to start, if the table, the manifest and the code still agree with what
/// was registered. `code` must come from the boot image.
pub fn sealed<F: Frozen>(
    app: &'static SystemApp,
    entry: &Entry,
    record: &Record,
    registry: &Registry,
    code: CodeSet<F>,
) -> Result<Ready<F>> {
    if !verifies(app, entry, record) {
        return Err(Error::Changed);
    }
    let program = registry.launch_static(&entry.location, record, code)?;
    Ok(Ready { app, program })
}
/// A sealed app whose code was compared for one start. Only [`sealed`] makes one, and
/// nothing gets the rights of the table without one.
#[derive(Debug)]
pub struct Ready<F> {
    app: &'static SystemApp,
    program: F,
}
impl<F> Ready<F> {
    pub fn app(&self) -> &'static SystemApp {
        self.app
    }
    pub fn into_parts(self) -> (&'static SystemApp, F) {
        (self.app, self.program)
    }
}

/// An app of the boot image that agreed with its entry in the table when it was looked
/// for. Only [`seal`] makes one.
#[derive(Debug)]
pub struct Sealed {
    app: &'static SystemApp,
    entry: Entry,
    record: Record,
}
/// Registers the app as the boot image has it, if it is as the table says. `read` gets the
/// code from the boot image, and no more bytes than it is told.
///
/// An ordinary app may have had this place, with rights that a user gave it. They go with
/// its record. If `save` fails, an app that the desktop can do without is left out, and the
/// others keep what they are allowed. The terminal starts all the same, but then no app has
/// any extras, and the apps after it start too, as there is nothing left to keep.
pub fn seal<F: Frozen>(
    app: &'static SystemApp,
    entry: Entry,
    registry: &mut Registry,
    policy: &mut Policy,
    read: impl FnOnce(&Entry, u64) -> Result<CodeSet<F>>,
    save: impl FnOnce(&Registry, &Ledger) -> bool,
) -> std::result::Result<Sealed, LeftOut> {
    if !fits(app, &entry) {
        return Err(Error::Changed.into());
    }
    let code = read(&entry, app.code_limit)?;
    let same = |r: &&Record| verifies(app, &entry, r) && r.code == code.digest();
    if let Some(record) = registry.get(&entry.location).filter(same).cloned() {
        return Ok(Sealed { app, entry, record });
    }
    let mut next = registry.clone();
    let (_, old) = next.install(&entry, &code)?;
    let record = next.get(&entry.location).ok_or(Error::Missing)?.clone();
    if !policy.replace(old.as_ref(), |ledger| save(&next, ledger)) {
        if !std::ptr::eq(app, terminal()) {
            return Err(LeftOut::Store);
        }
        policy.storage_lost();
    }
    *registry = next;
    Ok(Sealed { app, entry, record })
}
/// Why [`seal`] has no app.
#[derive(Debug, PartialEq, Eq)]
pub enum LeftOut {
    Bundle(Error),
    /// Its registration could not be stored.
    Store,
}
impl From<Error> for LeftOut {
    fn from(why: Error) -> Self {
        Self::Bundle(why)
    }
}
/// The line for the log.
pub fn left_out(app: &SystemApp, why: LeftOut) -> String {
    let why = match why {
        LeftOut::Bundle(Error::Missing) => "the boot image does not have it, or not all of it",
        LeftOut::Bundle(Error::Changed) => "it is not as the system expects it",
        LeftOut::Bundle(Error::Limit) => "it is too large, or too many apps are registered",
        LeftOut::Bundle(_) => "it cannot be read or used",
        LeftOut::Store => "that it is there could not be stored, perhaps for lack of space",
    };
    format!("the desktop goes on without {}: {why}", app.directory)
}
/// Who asks for a sealed app, and for what. The default is a user who only starts it.
#[derive(Default)]
pub struct Asked<'a> {
    /// An app asks, and not the user.
    pub by_app: bool,
    /// What was chosen in the launcher.
    pub choice: Option<&'a Choice>,
    /// Something else than to start it, such as an action.
    pub other: bool,
    /// It is to open a file.
    pub file: bool,
}
/// What a start opens.
#[derive(Debug, PartialEq, Eq)]
pub enum Opens {
    Shell,
    Window,
}
/// Whether it starts for this request. `None` stands for one that the boot image does not
/// have.
pub fn opens(app: Option<&Sealed>, asked: &Asked) -> std::result::Result<Opens, Code> {
    if asked.by_app {
        return Err(Code::Denied);
    }
    let app = app.ok_or(Code::Stale)?;
    if let Some(choice) = asked.choice
        && !choice.matches(&app.entry, app.record.code)
    {
        return Err(Code::Stale);
    }
    if asked.other || asked.file {
        return Err(Code::Unsupported);
    }
    Ok(if app.app.rights.shell {
        Opens::Shell
    } else {
        Opens::Window
    })
}
impl Sealed {
    pub fn entry(&self) -> &Entry {
        &self.entry
    }
    pub fn record(&self) -> &Record {
        &self.record
    }
    /// The code for one start. `read` is as for [`seal`], and it is compared again.
    pub fn ready<F: Frozen>(
        &self,
        registry: &Registry,
        read: impl FnOnce(&Entry, u64) -> Result<CodeSet<F>>,
    ) -> Result<Ready<F>> {
        let code = read(&self.entry, self.app.code_limit)?;
        sealed(self.app, &self.entry, &self.record, registry, code)
    }
    /// No sealed app opens files.
    pub fn profile(&self) -> Profile {
        Profile {
            installation: self.record.installation,
            multiple: !self.app.single,
            document: false,
            background: false,
        }
    }
}
/// What a sealed app may do with its window beyond an ordinary one, as the bits of
/// `sumi_proto::app::consent`. That it reads other windows is not among them.
pub const EXTRAS: u16 = 0;
pub fn find<'a>(sealed: &'a [Sealed], app: &SystemApp) -> Option<&'a Sealed> {
    sealed.iter().find(|s| s.app.id == app.id)
}
pub fn at<'a>(sealed: &'a [Sealed], place: &Location) -> Option<&'a Sealed> {
    sealed.iter().find(|s| s.entry.location == *place)
}
/// What a running copy was started from. `app` is what it has for itself if it is a sealed one, and
/// `ordinary` the entry that is kept for the others.
pub fn started_from<'a>(
    sealed: &'a [Sealed],
    app: Option<&SystemApp>,
    ordinary: Option<&'a Entry>,
) -> Option<&'a Entry> {
    match app {
        Some(app) => find(sealed, app).map(Sealed::entry),
        None => ordinary,
    }
}
/// Their rows in the launcher, for [`crate::programs::Book::publish`].
pub fn rows(sealed: &[Sealed]) -> impl Iterator<Item = (&Entry, Option<Digest>, Option<Digest>)> {
    sealed.iter().map(|s| {
        let r = &s.record;
        (&s.entry, Some(r.code), Some(r.installation))
    })
}

/// Whether a sealed app has this name. No bundle with it opens files: one in the home
/// folder could be taken for the app of the system.
pub fn named(directory: &str) -> bool {
    APPS.iter().any(|app| app.directory == directory)
}
/// Whether the place is kept for a sealed app. A bundle of that name in `/applications`
/// is neither listed nor started, even if the boot image has no such app. A copy in the
/// home folder is an ordinary app.
pub fn reserved(at: &Location) -> bool {
    at.origin == Origin::System && named(&at.directory)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        Owner,
        policy::{Decision, Scope, Subject, store},
        programs::{Book, bare, removals},
        terminal::{ORDINARY, Role, Route, Selection, VIEW},
    };
    use std::{collections::BTreeMap, path::Path};
    use sumi_bundle::catalogue::{Catalogue, MAX_ENTRIES};
    use sumi_config::session_view::bound_or_all;
    use sumi_exchange::program::{Message, SessionAction};

    const SUZURI: &[u8] = include_bytes!("../../suzuri/Suzuri.app/app.toml");
    const KOKORO: &[u8] = include_bytes!("../../kokoro/Kokoro.app/app.toml");
    fn at(origin: Origin, directory: &str) -> Location {
        Location::new(origin, directory).unwrap()
    }
    fn entry(origin: Origin, directory: &str, manifest: &[u8]) -> Entry {
        Entry::parse(at(origin, directory), manifest).unwrap()
    }
    /// The smallest static program. Two with another `tag` have another digest.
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
    fn code(entry: &Entry, tag: u8) -> CodeSet<Box<[u8]>> {
        let main = entry.manifest.application.executable.clone();
        CodeSet::verify(entry, [(main, elf(tag))]).unwrap()
    }
    /// The entry as an app is registered at login.
    fn installed(registry: &mut Registry, entry: &Entry) -> Record {
        registry.install(entry, &code(entry, 1)).unwrap();
        registry.get(&entry.location).unwrap().clone()
    }

    fn kokoro() -> &'static SystemApp {
        let mut found = APPS.iter().filter(|app| app.directory == "Kokoro.app");
        let app = found.next().unwrap();
        assert!(found.next().is_none());
        app
    }
    /// Both apps as they are in the boot image, and how they are registered.
    struct Boot {
        registry: Registry,
        suzuri: (Entry, Record),
        kokoro: (Entry, Record),
    }
    fn boot() -> Boot {
        let mut registry = Registry::new(7, [1; 32]).unwrap();
        let mut install = |directory, manifest| {
            let entry = entry(Origin::System, directory, manifest);
            let record = installed(&mut registry, &entry);
            (entry, record)
        };
        Boot {
            suzuri: install("Suzuri.app", SUZURI),
            kokoro: install("Kokoro.app", KOKORO),
            registry,
        }
    }
    /// What the launcher gets for the app if these are sealed.
    fn chosen(
        entry: &Entry,
        code: [u8; 32],
        sealed: &[(&Entry, &Record)],
    ) -> std::result::Result<Selection, Code> {
        let mut book = Book::default();
        let id = book.refresh(vec![(entry, Some(code))]).unwrap()[0].id;
        let owner = Owner {
            uid: 7,
            app: 2,
            pid: 3,
        };
        let mut route = Route::new(owner, Role::Launcher).unwrap();
        let session = crate::Session::<()>::new(6, 7).unwrap();
        let packet = Message::Open(1, id).encode().unwrap();
        session
            .receive_program(&mut route, &book, owner, &packet, sealed)
            .unwrap()
            .1
    }
    /// The code of `appd` that builds only for Sumi, without comments and spaces. The
    /// parts of a path are joined by `/`. What can be decided without Sumi is tested as
    /// it runs. These tests see only that the rest asks for the decisions.
    pub(crate) fn plain(text: &str) -> String {
        let code = text.lines().map(|l| l.split("//").next().unwrap());
        let code: String = code.flat_map(str::split_whitespace).collect();
        // `rustfmt` puts these where it breaks a line.
        [",)", ",}", ",]"]
            .iter()
            .fold(code, |s, end| s.replace(end, &end[1..]))
    }
    /// All of that code, by its file.
    pub(crate) fn guest_code() -> BTreeMap<String, String> {
        fn read(dir: &Path, name: &str, found: &mut BTreeMap<String, String>) {
            for file in std::fs::read_dir(dir).unwrap() {
                let path = file.unwrap().path();
                let name = format!("{name}{}", path.file_name().unwrap().to_str().unwrap());
                if path.is_dir() {
                    read(&path, &format!("{name}/"), found);
                } else {
                    let text = std::fs::read_to_string(path).unwrap();
                    found.insert(name, plain(&text));
                }
            }
        }
        let mut found = BTreeMap::new();
        read(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            "",
            &mut found,
        );
        let guest = ["driver", "guest", "fixture", "files.rs", "main.rs"];
        found.retain(|name, _| guest.iter().any(|g| name.starts_with(g)));
        for name in ["driver/desktop.rs", "driver/launch.rs", "guest.rs"] {
            assert!(found.contains_key(name), "{name}");
        }
        found
    }
    /// How often the text is in which file.
    fn places(code: &BTreeMap<String, String>, text: &str) -> Vec<(String, usize)> {
        let count = code
            .iter()
            .map(|(name, s)| (name.clone(), s.matches(text).count()));
        count.filter(|(_, n)| *n > 0).collect()
    }
    fn once(name: &str) -> Vec<(String, usize)> {
        vec![(name.into(), 1)]
    }
    /// What is in the brackets after `head`, which is there once.
    pub(crate) fn body<'a>(code: &'a str, head: &str) -> &'a str {
        assert_eq!(code.matches(head).count(), 1, "{head}");
        let (_, rest) = code.split_once(head).unwrap();
        let (_, rest) = rest.split_once('{').unwrap();
        let mut depth = 1;
        let end = rest.find(|c| {
            depth += i32::from(c == '{') - i32::from(c == '}');
            depth == 0
        });
        &rest[..end.unwrap()]
    }
    fn ledger_of(records: &[&Record]) -> Ledger {
        let mut ledger = Ledger::default();
        for r in records {
            let who = Subject {
                user: 7,
                installation: r.installation,
                code: r.code,
            };
            ledger
                .choices
                .insert((who, Scope::Overlay), Decision::Allow);
        }
        ledger
    }
    /// A desktop at login. An ordinary app is in `~/applications`, and another one has had
    /// Kokoro's place. The user has allowed both something.
    struct Login {
        registry: Registry,
        policy: Policy,
        ordinary: Record,
        before: Record,
    }
    fn login() -> Login {
        const NOTES: &[u8] = include_bytes!("../../sumi-bundle/fixtures/Notes.app/app.toml");
        let mut registry = Registry::new(7, [1; 32]).unwrap();
        let ordinary = installed(&mut registry, &entry(Origin::Home, "Notes.app", NOTES));
        let before = installed(&mut registry, &entry(Origin::System, "Kokoro.app", NOTES));
        let ledger = ledger_of(&[&ordinary, &before]);
        Login {
            policy: Policy::new(7, 1, Some(ledger)),
            registry,
            ordinary,
            before,
        }
    }
    fn records(registry: &Registry) -> Vec<(Location, Record)> {
        let all = registry.entries();
        all.map(|(at, r)| (at.clone(), r.clone())).collect()
    }
    /// As found in the boot image, with code of this `tag`.
    fn find_in_boot(
        app: &'static SystemApp,
        manifest: &[u8],
        tag: u8,
        login: &mut Login,
        save: impl FnOnce(&Registry, &Ledger) -> bool,
    ) -> std::result::Result<Sealed, LeftOut> {
        let entry = entry(Origin::System, app.directory, manifest);
        let read = |e: &Entry, limit| {
            assert_eq!(limit, app.code_limit);
            Ok(code(e, tag))
        };
        seal(
            app,
            entry,
            &mut login.registry,
            &mut login.policy,
            read,
            save,
        )
    }
    fn both() -> [Sealed; 2] {
        let mut login = login();
        [(terminal(), SUZURI), (kokoro(), KOKORO)]
            .map(|(app, m)| find_in_boot(app, m, 1, &mut login, |_, _| true).unwrap())
    }
    #[cfg(unix)]
    fn folder(name: &str) -> std::path::PathBuf {
        let id = std::process::id();
        let dir = std::env::temp_dir().join(format!("appd-{name}-{id}"));
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn suzuri_is_the_only_shell() {
        let shells: Vec<_> = APPS.iter().filter(|app| app.rights.shell).collect();
        let [suzuri] = shells[..] else {
            panic!("{shells:?}")
        };
        assert!(std::ptr::eq(suzuri, terminal()));
        assert_eq!(suzuri.directory, "Suzuri.app");
        assert_eq!(suzuri.id, "org.sumi.suzuri");
        assert_eq!(suzuri.executable, "bin/suzuri");
        assert!(!suzuri.single);
        assert_eq!(suzuri.code_limit, 4 << 20);
        assert!(!suzuri.rights.reads_windows);
        assert_eq!(suzuri.rights.view, crate::terminal::VIEW);
    }
    #[test]
    fn every_location_in_the_table_is_reserved() {
        for app in &APPS {
            let (system, home) = (
                at(Origin::System, app.directory),
                at(Origin::Home, app.directory),
            );
            assert!(reserved(&system) && !reserved(&home), "{system:?}");
            let mut registry = Registry::new(7, [1; 32]).unwrap();
            for origin in [Origin::System, Origin::Home] {
                installed(&mut registry, &entry(origin, app.directory, SUZURI));
            }
            // Neither folder has anything, and the boot image is not in the list.
            let mut list = Catalogue::default();
            list.refresh(Origin::System, []).unwrap();
            list.refresh(Origin::Home, []).unwrap();
            assert_eq!(removals(&list, &registry), vec![home]);
            assert_eq!(bare(&list, true, app.directory), Ok(system.clone()));
            // One in the home folder does not take the name.
            list.refresh(Origin::Home, [Ok((app.directory, SUZURI))])
                .unwrap();
            assert_eq!(removals(&list, &registry), []);
            assert_eq!(bare(&list, true, app.directory), Err(Code::Ambiguous));
        }
        for other in ["Suzuri2.app", "suzuri.app", "Notes.app"] {
            assert!(!reserved(&at(Origin::System, other)), "{other}");
        }
    }
    #[test]
    fn verifies_needs_directory_id_program_and_digest() {
        let suzuri = terminal();
        let mut registry = Registry::new(7, [1; 32]).unwrap();
        let real = entry(Origin::System, "Suzuri.app", SUZURI);
        let record = installed(&mut registry, &real);
        assert!(verifies(suzuri, &real, &record));
        assert!(sealed(suzuri, &real, &record, &registry, code(&real, 1)).is_ok());

        let text = std::str::from_utf8(SUZURI).unwrap();
        let changed = |from: &str, to: &str| {
            let other = text.replacen(from, to, 1);
            assert_ne!(other, text, "{from}");
            entry(Origin::System, "Suzuri.app", other.as_bytes())
        };
        let wrong = [
            entry(Origin::System, "Copy.app", SUZURI),
            entry(Origin::Home, "Suzuri.app", SUZURI),
            changed("org.sumi.suzuri", "org.sumi.other"),
            changed("bin/suzuri", "bin/other"),
            changed("single_instance = false", "single_instance = true"),
            changed("background = false", "background = true"),
            changed(
                "[lifecycle]",
                "[permissions.essential]\noverlay = \"To draw\"\n[lifecycle]",
            ),
            // Only another digest.
            changed("1.0", "1.1"),
        ];
        for other in &wrong {
            assert!(!verifies(suzuri, other, &record), "{other:?}");
            assert!(sealed(suzuri, other, &record, &registry, code(other, 1)).is_err());
        }
        // Being registered does not help what is not in the table.
        for other in &wrong[..7] {
            let mut registry = Registry::new(7, [1; 32]).unwrap();
            let record = installed(&mut registry, other);
            assert!(!verifies(suzuri, other, &record), "{other:?}");
            assert!(sealed(suzuri, other, &record, &registry, code(other, 1)).is_err());
        }
        // Other code under the same manifest.
        assert!(sealed(suzuri, &real, &record, &registry, code(&real, 2)).is_err());
        // The place was registered anew since.
        let old = record;
        installed(&mut registry, &real);
        assert!(verifies(suzuri, &real, &old));
        assert!(sealed(suzuri, &real, &old, &registry, code(&real, 1)).is_err());
    }

    #[test]
    fn only_kokoro_reads_windows() {
        let readers: Vec<_> = APPS.iter().filter(|app| app.rights.reads_windows).collect();
        let [reader] = readers[..] else {
            panic!("{readers:?}")
        };
        assert_eq!(reader.directory, "Kokoro.app");
        assert_eq!(reader.id, "org.sumi.kokoro");
        assert_eq!(reader.executable, "bin/kokoro");
        assert!(reader.single && !reader.rights.shell);
        assert_eq!(reader.code_limit, 6 << 20);
        // Its manifest agrees with the table.
        let Boot { kokoro, .. } = boot();
        assert!(verifies(reader, &kokoro.0, &kokoro.1));
    }
    #[test]
    fn only_kokoro_saves() {
        for app in &APPS {
            let its = std::ptr::eq(app, kokoro());
            assert_eq!(app.rights.saves, its, "{}", app.id);
            assert_eq!(app.asks_for_files(true), its, "{}", app.id);
        }
        // The right counts for a running copy that was started as this app, and for a new file only.
        let code = guest_code();
        let picker = &code["driver/picker.rs"];
        let asker = body(picker, "fnasker(");
        assert!(asker.contains("matchself.children.get(&i)?.system(){Some(app)=>"));
        assert!(asker.contains(
            "(app.asks_for_files(save)&&self.sealed_asks(i,app)).then_some(Asker::Sealed(app))"
        ));
        assert_eq!(picker.matches("Asker::Sealed(").count(), 2);
        let how = body(picker, "fntaken(");
        assert_eq!(
            how,
            "matchself{Self::Installed(..)=>Taken::Replace,Self::Sealed(_)=>Taken::Number}"
        );
        assert_eq!(places(&code, "Taken::"), [("driver/picker.rs".into(), 2)]);
        assert!(body(picker, "fnprepare(").contains("&name,asker.taken(),"));
        // While the box is up it has to stay so.
        let still = body(picker, "fnstill_asks(");
        assert!(still.contains("Asker::Sealed(app)=>self.sealed_asks(i,app)"));
        assert!(
            body(picker, "fnsettle_pick(")
                .contains("||!self.still_asks(pending.instance,&pending.asker)")
        );
        let sealed = body(picker, "fnsealed_asks(");
        for part in [
            "self.can_ask(i)",
            "child.owner.uid==self.owner.uid",
            ".is_some_and(|its|std::ptr::eq(its,app))",
            "instance==i&&ready",
        ] {
            assert_eq!(sealed.matches(part).count(), 1, "{part}");
        }
        let now = body(picker, "fncan_ask(");
        for part in [
            "i.session==self.generation",
            "is_some_and(|d|!d.locked)",
            "self.access.pending.is_none()",
            "self.access.optional.is_none()",
            "self.broker.check_launch().is_ok()",
        ] {
            assert_eq!(now.matches(part).count(), 1, "{part}");
        }
        assert!(body(picker, "fnpicker_subject(").starts_with("if!self.can_ask(i){returnNone;}"));
    }
    #[test]
    fn a_sealed_app_still_opens_nothing() {
        for app in &APPS {
            assert!(!app.asks_for_files(false), "{}", app.id);
        }
        let code = guest_code();
        let start = body(&code["driver/picker.rs"], "fnstart_picker(");
        assert!(start.contains("self.asker(i,matches!(request,Request::Save{..}))else{return;}"));
        assert_eq!(places(&code, "self.asker("), once("driver/picker.rs"));
        assert_eq!(
            places(&code, "self.start_picker("),
            [("driver/picker.rs".into(), 2)]
        );
    }
    /// A press in its window comes first, and one that was for saving.
    #[test]
    fn no_proof_no_question() {
        let code = guest_code();
        let start = body(&code["driver/picker.rs"], "fnstart_picker(");
        let at = |text| {
            assert_eq!(start.matches(text).count(), 1, "{text}");
            start.find(text).unwrap()
        };
        let proof = ".exchange(proof,deadline_after(STARTUP)).is_err(){return;}";
        assert!(at("self.asker(") < at(proof) && at(proof) < at("prepare("));
        at("Request::Save{..}=>Purpose::SaveAs");
        assert_eq!(places(&code, "prepare(request,"), once("driver/picker.rs"));
    }
    /// And only the one that comes with the desktop, not one that the person starts.
    #[test]
    fn only_kokoro_gets_the_sheet() {
        let with: Vec<_> = APPS.iter().filter(|app| app.rights.sheet).collect();
        let [app] = with[..] else { panic!("{with:?}") };
        assert!(std::ptr::eq(app, kokoro()) && std::ptr::eq(app, sheet().unwrap()));
        let code = guest_code();
        let desktop = "driver/desktop/sheet.rs";
        assert_eq!(places(&code, "Lease::sheet"), once("guest.rs"));
        assert_eq!(
            places(&code, "open_window(ready,ticket,true,"),
            once(desktop)
        );
        assert_eq!(places(&code, "SUMI_SHEET"), once("guest.rs"));
        let guest = &code["guest.rs"];
        assert!(guest.contains("ifextras.sheet{cmd.env(\"SUMI_SHEET\""));
        assert_eq!(guest.matches("sheet:").count(), 2);
        assert!(!code["driver/access.rs"].contains("sheet"));
        assert_eq!(places(&code, "self.broker.sheet=Some("), once(desktop));
    }
    /// The list of apps, and with it every start, goes over a channel that only one app gets, and only
    /// the instance that comes with the desktop. `Route` then takes it from no other process.
    #[test]
    fn only_the_right_gives_the_list() {
        let with: Vec<_> = APPS.iter().filter(|app| app.rights.programs).collect();
        let [app] = with[..] else { panic!("{with:?}") };
        assert!(std::ptr::eq(app, kokoro()) && app.rights.sheet);
        let code = guest_code();
        assert_eq!(places(&code, "\"programs\""), once("guest.rs"));
        let guest = &code["guest.rs"];
        assert!(guest.contains("ifletSome(end)=extras.programs{cmd.handle(\"programs\",end)"));
        assert!(guest.contains("programs.is_none()||sheet&&app.rights.programs"));
        // The fixture has to name the role too, and starts nothing in it.
        assert_eq!(
            places(&code, "Role::Sheet"),
            [
                ("driver/desktop/sheet.rs".into(), 1),
                ("fixture/editor.rs".into(), 1)
            ]
        );
        assert!(code["fixture/editor.rs"].contains("Role::Sheet=>returnErr("));
        let sheet = &code["driver/desktop/sheet.rs"];
        assert!(sheet.contains("Launcher::new(child.owner,Role::Sheet,"));
    }
    /// The bar shows them and knows no app. So whoever has the list says which there are, and hears of a
    /// click on one.
    #[test]
    fn favourites_still_reach_the_bar() {
        let code = guest_code();
        let programs = &code["driver/programs.rs"];
        let all = "(Menu::Pins(rev,names),Some(d))if!l.invalidated=>{d.publish_pins(rev,names)";
        assert!(programs.contains(all));
        // Kokoro's channel stands in the launcher's place, so all that goes for that one goes for this.
        let sheet = &code["driver/desktop/sheet.rs"];
        assert!(sheet.contains("self.launcher=Some(programs)"));
        assert_eq!(places(&code, "l.send_menu(m)"), once("driver/desktop.rs"));
    }
    /// It starts without any network in round 2. That is where it starts, not a rule for
    /// ever (assistant design §4.8).
    #[test]
    fn round_2_gives_kokoro_no_network() {
        assert_eq!(kokoro().rights.view, ["/svc/llm"]);
    }
    #[test]
    fn a_copy_of_kokoro_has_no_rights() {
        let app = kokoro();
        let Boot {
            registry,
            suzuri,
            kokoro: (real, record),
        } = boot();
        let suzuri = (&suzuri.0, &suzuri.1);
        let both = [suzuri, (&real, &record)];
        let place = at(Origin::System, "Kokoro.app");
        assert_eq!(
            chosen(&real, record.code, &both),
            Ok(Selection::Sealed(place))
        );

        // A copy in the home folder, byte for byte, is an ordinary app.
        let mine = entry(Origin::Home, "Kokoro.app", KOKORO);
        assert!(!reserved(&mine.location) && !verifies(app, &mine, &record));
        let started = chosen(&mine, record.code, &both);
        assert!(matches!(started, Ok(Selection::Ordinary(c)) if c.location == mine.location));

        // One in `/applications` while the boot image has none.
        assert!(reserved(&real.location));
        assert_eq!(chosen(&real, record.code, &[suzuri]), Err(Code::Denied));

        // Another id, also if it was registered with it.
        let text = std::str::from_utf8(KOKORO).unwrap();
        let other = text.replace("org.sumi.kokoro", "org.sumi.kokoro2");
        let other = entry(Origin::System, "Kokoro.app", other.as_bytes());
        assert!(!fits(app, &other) && fits(app, &real));
        let mut theirs = Registry::new(7, [1; 32]).unwrap();
        let false_record = installed(&mut theirs, &other);
        let pair = [suzuri, (&other, &false_record)];
        assert_eq!(chosen(&other, false_record.code, &pair), Err(Code::Denied));
        assert!(sealed(app, &other, &false_record, &theirs, code(&other, 1)).is_err());

        // Other code.
        assert!(sealed(app, &real, &record, &registry, code(&real, 1)).is_ok());
        let changed = code(&real, 2);
        assert_eq!(chosen(&real, changed.digest(), &both), Err(Code::Stale));
        assert!(sealed(app, &real, &record, &registry, changed).is_err());
    }

    #[test]
    fn a_sealed_app_is_registered_once_and_again_if_it_changed() {
        let mut login = login();
        let app = kokoro();
        let first = find_in_boot(app, KOKORO, 1, &mut login, |_, _| true).unwrap();
        assert_eq!(
            login.registry.get(&first.entry.location),
            Some(&first.record)
        );
        assert_ne!(first.record.installation, login.before.installation);
        // The app that had the place is gone with its rights, and the other one is not.
        assert_eq!(login.policy.list(), Some(&ledger_of(&[&login.ordinary])));

        let not_again = |_: &Registry, _: &Ledger| -> bool { panic!("saved again") };
        let next = find_in_boot(app, KOKORO, 1, &mut login, not_again).unwrap();
        assert_eq!(next.record, first.record);
        // Another program, or another manifest: what was there before is replaced.
        let changed = std::str::from_utf8(KOKORO).unwrap().replace("1.0", "1.1");
        let mut last = first.record.clone();
        for (manifest, tag) in [(KOKORO, 2), (changed.as_bytes(), 2)] {
            let new = find_in_boot(app, manifest, tag, &mut login, |_, _| true).unwrap();
            assert_ne!(new.record.installation, last.installation);
            assert_eq!(login.registry.get(&new.entry.location), Some(&new.record));
            last = new.record;
        }
        assert_eq!(last.code, code(&first.entry, 2).digest());
    }
    #[test]
    fn what_does_not_fit_the_table_is_neither_read_nor_registered() {
        let mut login = login();
        let was = records(&login.registry);
        let text = std::str::from_utf8(KOKORO).unwrap();
        let other = text.replace("org.sumi.kokoro", "org.sumi.other");
        let other = entry(Origin::System, "Kokoro.app", other.as_bytes());
        let read = |_: &Entry, _| -> Result<CodeSet<Box<[u8]>>> { panic!("read") };
        let (registry, policy) = (&mut login.registry, &mut login.policy);
        let left = seal(kokoro(), other, registry, policy, read, |_, _| {
            panic!("saved")
        });
        assert_eq!(left.unwrap_err(), LeftOut::Bundle(Error::Changed));

        // Nor is one whose code cannot be read, or is too large.
        let real = entry(Origin::System, "Kokoro.app", KOKORO);
        let read = |_: &Entry, _| -> Result<CodeSet<Box<[u8]>>> { Err(Error::Limit) };
        let left = seal(kokoro(), real, registry, policy, read, |_, _| {
            panic!("saved")
        });
        assert_eq!(left.unwrap_err(), LeftOut::Bundle(Error::Limit));
        assert_eq!(records(registry), was);
    }
    /// Kokoro must never cost the others their rights.
    #[cfg(unix)]
    #[test]
    fn kokoro_is_left_out_if_it_cannot_be_stored_and_the_others_keep_their_rights() {
        let mut login = login();
        let allowed = ledger_of(&[&login.ordinary, &login.before]);
        let was = records(&login.registry);
        let dir = folder("left-out");
        store::save(&dir, &login.registry, &allowed).unwrap();
        // As on a full volume, no new file can be written.
        std::fs::create_dir(dir.join("policy.new")).unwrap();
        let save = |r: &Registry, l: &Ledger| store::save(&dir, r, l).is_ok();
        let left = find_in_boot(kokoro(), KOKORO, 1, &mut login, save);
        assert_eq!(left.unwrap_err(), LeftOut::Store);
        assert_eq!(login.policy.list(), Some(&allowed));
        assert_eq!(records(&login.registry), was);
        let stored = || store::load(&dir, 7).unwrap().unwrap();
        assert_eq!((records(&stored().0), stored().1), (was, allowed));
        // There is room again: what goes on like that can be stored.
        std::fs::remove_dir(dir.join("policy.new")).unwrap();
        assert!(store::save(&dir, &login.registry, login.policy.list().unwrap()).is_ok());
        let found = find_in_boot(kokoro(), KOKORO, 1, &mut login, save).unwrap();
        assert_eq!(stored().0.get(&found.entry.location), Some(&found.record));
        assert_eq!(stored().1, ledger_of(&[&login.ordinary]));
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// There is no desktop without it, but it must not go on with rights that a file on the
    /// disk may give to another app.
    #[test]
    fn a_terminal_that_cannot_be_stored_starts_and_no_app_has_extras() {
        let mut login = login();
        let found = find_in_boot(terminal(), SUZURI, 1, &mut login, |_, _| false).unwrap();
        assert_eq!(
            login.registry.get(&found.entry.location),
            Some(&found.record)
        );
        assert_eq!(login.policy.list(), None);
        // Without a store nothing is saved or lost, and Kokoro starts too.
        let none = |_: &Registry, _: &Ledger| -> bool { panic!("saved") };
        assert!(find_in_boot(kokoro(), KOKORO, 1, &mut login, none).is_ok());
        assert_eq!(login.policy.list(), None);
    }
    #[cfg(unix)]
    #[test]
    fn full_folders_leave_room_for_every_sealed_app() {
        let mut login = login();
        login.registry = Registry::new(7, [1; 32]).unwrap();
        for origin in [Origin::System, Origin::Home] {
            for i in 0..MAX_ENTRIES {
                let app = entry(origin, &format!("App{i}.app"), SUZURI);
                installed(&mut login.registry, &app);
            }
        }
        let rights: Vec<_> = login.registry.entries().map(|(_, r)| r).collect();
        login.policy = Policy::new(7, 1, Some(ledger_of(&rights)));
        let dir = folder("full-folders");
        for (app, manifest) in [(terminal(), SUZURI), (kokoro(), KOKORO)] {
            let save = |r: &Registry, l: &Ledger| store::save(&dir, r, l).is_ok();
            find_in_boot(app, manifest, 1, &mut login, save).unwrap();
        }
        let (stored, rights) = store::load(&dir, 7).unwrap().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(stored.entries().count(), 2 * MAX_ENTRIES + APPS.len());
        assert_eq!(rights.records().count(), 2 * MAX_ENTRIES);
        for app in &APPS {
            assert!(stored.get(&at(Origin::System, app.directory)).is_some());
        }
    }
    #[test]
    fn every_start_reads_the_code_again_within_the_limit() {
        let mut login = login();
        for (app, manifest) in [(terminal(), SUZURI), (kokoro(), KOKORO)] {
            let found = find_in_boot(app, manifest, 1, &mut login, |_, _| true).unwrap();
            let start = |tag| {
                found.ready(&login.registry, |entry, limit| {
                    assert_eq!(entry.location, found.entry.location);
                    assert_eq!(limit, app.code_limit);
                    Ok(code(entry, tag))
                })
            };
            let ready = start(1).unwrap();
            assert!(std::ptr::eq(ready.app(), app));
            assert!(std::ptr::eq(ready.into_parts().0, app));
            assert_eq!(start(2).unwrap_err(), Error::Changed);
        }
    }
    #[test]
    fn a_sealed_window_has_no_extras_and_opens_no_files() {
        assert_eq!(EXTRAS, 0);
        for (app, multiple) in both().iter().zip([true, false]) {
            let expected = Profile {
                installation: app.record.installation,
                multiple,
                document: false,
                background: false,
            };
            assert_eq!(app.profile(), expected);
        }
    }
    #[test]
    fn only_the_user_starts_a_sealed_app_and_only_that() {
        let [suzuri, kokoro] = both();
        let choice = |app: &Sealed, code| {
            let mut book = Book::default();
            let id = book.refresh(vec![(&app.entry, Some(code))]).unwrap()[0].id;
            book.select(id).unwrap().clone()
        };
        for (app, what) in [(&suzuri, Opens::Shell), (&kokoro, Opens::Window)] {
            let plain = Asked::default();
            assert_eq!(opens(Some(app), &plain), Ok(what));
            assert_eq!(opens(None, &plain), Err(Code::Stale));
            let refused = |asked: Asked, why| assert_eq!(opens(Some(app), &asked), Err(why));
            let by_app = || Asked {
                by_app: true,
                ..Default::default()
            };
            refused(by_app(), Code::Denied);
            assert_eq!(opens(None, &by_app()), Err(Code::Denied));
            let (other, file) = (true, true);
            refused(Asked { other, ..plain }, Code::Unsupported);
            let plain = Asked::default();
            refused(Asked { file, ..plain }, Code::Unsupported);
        }
        for (app, not) in [(&suzuri, &kokoro), (&kokoro, &suzuri)] {
            let right = choice(app, app.record.code);
            let old = choice(app, [9; 32]);
            let ask = |choice| Asked {
                choice: Some(choice),
                ..Default::default()
            };
            assert!(opens(Some(app), &ask(&right)).is_ok());
            assert_eq!(opens(Some(app), &ask(&old)), Err(Code::Stale));
            assert_eq!(opens(Some(not), &ask(&right)), Err(Code::Stale));
        }
    }
    #[test]
    fn each_sealed_app_is_found_and_has_its_row() {
        let all = both();
        for (app, sealed) in APPS.iter().zip(&all) {
            assert!(std::ptr::eq(find(&all, app).unwrap(), sealed));
            let place = Location::new(Origin::System, app.directory).unwrap();
            assert!(std::ptr::eq(super::at(&all, &place).unwrap(), sealed));
        }
        assert!(find(&all[..1], kokoro()).is_none());
        assert!(super::at(&all, &at(Origin::Home, "Kokoro.app")).is_none());
        let expected = all.each_ref().map(|s| {
            let r = &s.record;
            (&s.entry.location, Some(r.code), Some(r.installation))
        });
        let found: Vec<_> = rows(&all).map(|(e, c, i)| (&e.location, c, i)).collect();
        assert_eq!(found, expected);
        // The launcher can start both from these rows.
        let rows = Book::default()
            .publish(rows(&all).collect(), vec![])
            .unwrap();
        assert!(rows.len() == 2 && rows.iter().all(|row| row.available));
    }
    /// The panel's own requests belong to the terminal. Kokoro alone gives none.
    #[test]
    fn only_a_sealed_terminal_lets_the_panel_ask() {
        let [suzuri, kokoro] = both();
        let ask = |role, message: Message, app: &Sealed| {
            let owner = Owner {
                uid: 7,
                app: 2,
                pid: 3,
            };
            let mut route = Route::new(owner, role).unwrap();
            let session = crate::Session::<()>::new(6, 7).unwrap();
            let sealed = [(&app.entry, &app.record)];
            let packet = message.encode().unwrap();
            let book = Book::default();
            let answer = session.receive_program(&mut route, &book, owner, &packet, &sealed);
            answer.unwrap().1
        };
        for (role, message) in [
            (Role::Panel, Message::Session(1, SessionAction::Shutdown)),
            (Role::Panel, Message::Shortcut(1)),
            (Role::Panel, Message::Terminal(1, None)),
            (Role::Launcher, Message::Terminal(1, Some("ls".into()))),
        ] {
            assert!(ask(role, message.clone(), &suzuri).is_ok(), "{message:?}");
            let refused = ask(role, message.clone(), &kokoro);
            assert_eq!(refused, Err(Code::Denied), "{message:?}");
        }
    }
    #[test]
    fn the_log_says_why_an_app_is_left_out() {
        let missing = left_out(kokoro(), Error::Missing.into());
        let start = "the desktop goes on without Kokoro.app: ";
        assert!(missing.starts_with(start) && missing.contains("boot image"));
        assert!(left_out(kokoro(), LeftOut::Store).contains("stored"));
        assert!(left_out(kokoro(), Error::Limit.into()).contains("too large"));
    }

    /// `ChildJob::system` is private to `guest.rs`, and `ChildJob::sealed` needs a
    /// [`Ready`]. This sees that nothing in `guest.rs` goes round that, and where the code comes
    /// from.
    #[test]
    fn rights_are_set_only_at_the_sealed_start() {
        let code = guest_code();
        let guest = &code["guest.rs"];
        for (name, text) in code.iter().filter(|(name, _)| name.starts_with("guest")) {
            let expected = usize::from(name == "guest.rs");
            assert_eq!(text.matches(".system=").count(), expected, "{name}");
            assert_eq!(text.matches("system:None").count(), expected, "{name}");
            for other in ["system:Some(", "&mutself.system", "&mutthis.system"] {
                assert!(!text.contains(other), "{name}: {other}");
            }
        }
        let start = body(guest, "pubfnsealed(");
        for part in [
            "ready.into_parts()",
            ".system=Some(app)",
            "Some((window_view,EXTRAS))",
            "Interactive{clipboard:Some(clipboard),sheet,programs,..Default::default()}",
            "ifapp.rights.shell=>",
            "if!app.rights.shell&&(app.rights.sheet||!sheet)&&(programs.is_none()||sheet&&app.rights.programs)=>",
        ] {
            assert_eq!(start.matches(part).count(), 1, "{part}");
        }
        assert!(guest.contains(",system:Option<&'staticSystemApp>"));
        // At login and at every start the code is from the boot image.
        let read = "|entry,limit|pin_boot(root,entry,limit,until)";
        let expected = [("driver/desktop.rs".into(), 2)];
        assert_eq!(places(&code, "pin_boot("), expected);
        assert_eq!(places(&code, read), expected);
        for (name, text) in code.iter().filter(|(name, _)| name.starts_with("driver")) {
            for other in ["system::sealed(", "terminal::pin(", "pin_static("] {
                assert!(!text.contains(other), "{name}: {other}");
            }
        }
        let seal = body(&code["driver/desktop.rs"], "fnseal(");
        assert!(seal.contains("=(d.root,"));
        // Whether it was stored is what decides that an app is left out.
        assert!(seal.contains("store::save(dir,registry,ledger).is_ok())"));
        assert_eq!(code["driver/desktop.rs"].matches(",self.root,").count(), 2);
    }
    /// An app that is not in the boot image can be in `/applications` under a reserved name.
    #[test]
    fn nothing_in_the_applications_folder_takes_a_reserved_place() {
        let code = guest_code();
        // All code of ordinary apps for a start is read here.
        let text = &code["driver/catalogue.rs"];
        let read = body(text, "fnbundle<T>(");
        let guard = "self.desktop.is_some()&&reserved(&entry.location)";
        assert!(read.find(guard).unwrap() < read.find("self.applications(").unwrap());
        for part in ["guest::pin(", "guest::pin_code("] {
            assert_eq!(text.matches(part).count(), 1, "{part}");
        }
        for (name, text) in code.iter().filter(|(name, _)| name.starts_with("driver")) {
            // The picker only compares it with an app that runs.
            let reads = ["driver/catalogue.rs", "driver/picker.rs"].contains(&name.as_str());
            assert!(reads || !text.contains("guest::pin"), "{name}");
        }
        // The list has the sealed apps in place of what is in the folder.
        assert!(text.contains("self.desktop.is_some()&&reserved(&e.location){continue"));
        assert!(text.contains("self.desktop.is_none()||!reserved(&at)"));
        assert_eq!(
            places(&code, "system::rows(&d.sealed)"),
            once("driver/catalogue.rs")
        );
    }
    #[test]
    fn a_sealed_app_opens_as_what_it_is_and_shares_the_clipboard() {
        let code = guest_code();
        let desktop = &code["driver/desktop.rs"];
        let open = body(desktop, "fnopen_sealed(");
        assert!(open.contains("==Opens::Shell{returnself.open_terminal(None);}"));
        assert_eq!(open.matches("open_terminal(").count(), 1);
        assert!(body(desktop, "fnopen_window(").contains(".attach_application(&child,"));
    }
    /// An action is registered for an app that is started from a bundle in the ordinary way. A sealed one
    /// is not among those, so it is refused, and it ends: nothing can be asked of it by `tell`.
    #[test]
    fn a_sealed_app_cannot_export_an_action() {
        let code = guest_code();
        let actions = &code["driver/actions.rs"];
        let (_, register) = actions.split_once("Body::Register(ms)=>{").unwrap();
        let (register, _) = register.split_once("Body::Result(").unwrap();
        let (known, kept) = register.split_once("Exports::register(").unwrap();
        assert!(
            known.ends_with(
                "letentry=self.access.entries.get(&i).ok_or(Error::AccessDenied)?;lete="
            )
        );
        assert!(kept.contains("self.actions.exports.insert(i,e);"));
        let driver: String = code.values().map(String::as_str).collect();
        assert_eq!(driver.matches("exports.insert(").count(), 1);
        // Only an ordinary start puts one there.
        assert_eq!(driver.matches("entries.insert(").count(), 1);
        assert!(
            code["driver/access.rs"].contains("self.access.entries.insert(ticket.instance,entry);")
        );
        // Their own manifests name none.
        for app in &APPS {
            let (name, _) = app.directory.split_once('.').unwrap();
            let bundle = format!("../{}/{}/app.toml", name.to_lowercase(), app.directory);
            let bundle = Path::new(env!("CARGO_MANIFEST_DIR")).join(bundle);
            let manifest = sumi_bundle::Manifest::parse(&std::fs::read(bundle).unwrap()).unwrap();
            assert_eq!(manifest.application.id, app.id);
            assert!(manifest.actions.is_empty(), "{}", app.id);
        }
    }

    /// The other side of [`opens`]: every request says the truth about itself.
    #[test]
    fn every_request_for_a_sealed_app_says_who_asks_and_for_what() {
        let mut code = guest_code();
        code.retain(|name, _| name.starts_with("driver"));
        let all: String = code.into_values().collect();
        let all = all.replace("asked:&Asked", "");
        let asked: Vec<_> = all.split("Asked{").skip(1).collect();
        let asked: Vec<_> = asked.iter().map(|s| s.split('}').next().unwrap()).collect();
        assert!(asked.iter().any(|a| a.contains("by_app:matches!(")));
        assert!(asked.iter().any(|a| a.contains("file:file.is_some()")));
        for a in &asked {
            assert!(!a.contains(":false") && !a.contains("None"), "{a}");
        }
        // Without anything to say only what the user chose in the launcher.
        let plain: Vec<_> = all.match_indices("Default::default())").collect();
        let plain = plain
            .iter()
            .filter(|(i, _)| all[..*i].ends_with("open_sealed(&at,&"));
        assert_eq!(plain.count(), 1);
        let (_, chosen) = all.split_once("Selection::Sealed(").unwrap();
        let (_, call) = chosen.split_once("self.").unwrap();
        assert!(call.starts_with("open_sealed("));
        // What runs has the name of the app that it was started from.
        let (_, name) = all.split_once(".system(){Some(app)=>").unwrap();
        let (name, _) = name.split_once("None=>").unwrap();
        assert!(name.contains("system::find(") && name.contains(",app)"));
    }
    #[test]
    fn the_desktop_starts_without_kokoro() {
        // Only Suzuri is there. It can still be started, and nothing gets the other place.
        let Boot { suzuri, kokoro, .. } = boot();
        let left = [(&suzuri.0, &suzuri.1)];
        let start = chosen(&suzuri.0, suzuri.1.code, &left);
        assert_eq!(start, Ok(Selection::Terminal(None)));
        assert_eq!(chosen(&kokoro.0, kokoro.1.code, &left), Err(Code::Denied));
        assert!(reserved(&kokoro.0.location));
        // The terminal is needed, and the others are looked for once the login is through.
        assert!(std::ptr::eq(terminal(), &APPS[0]) && APPS[0].rights.shell);
        assert_eq!(others().len(), APPS.len() - 1);
        assert!(others().iter().all(|app| !app.rights.shell));
        let code = guest_code();
        let serve = body(&code["driver/desktop.rs"], "fnserve(");
        let at = |text| {
            assert_eq!(serve.matches(text).count(), 1, "{text}");
            serve.find(text).unwrap()
        };
        let (needed, ready) = (at("system::terminal()"), at("Kind::Ready"));
        let rest = at("system::others()");
        assert!(needed < ready && ready < rest);
        // A failure there ends nothing, and is told.
        let rest = body(&serve[rest..], "system::others()");
        assert!(!rest.contains('?') && !rest.contains("return"));
        assert!(rest.contains("system::left_out("));
    }
    #[test]
    fn kokoro_starts_without_the_model_service() {
        let view = kokoro().rights.view;
        let names = |names: &[&str]| Ok::<_, ()>(names.iter().map(|&n| n.into()).collect());
        let (kept, missing, _) = bound_or_all(view, |_| names(&["net", "dns"]));
        assert!(kept.is_empty());
        assert_eq!(missing, ["/svc/llm"]);
        let (kept, ..) = bound_or_all(view, |_| names(&["llm", "net", "dns"]));
        assert_eq!(kept, ["/svc/llm"]);
    }
    /// The model service costs time and money and gets whatever it is asked, so of what the
    /// desktop starts only a terminal, for `ask`, and Kokoro have it. The other applications
    /// and the shell's components start from an empty view, and an application's additions do
    /// not name it.
    #[test]
    fn only_a_terminal_and_kokoro_get_the_model() {
        let with = APPS
            .iter()
            .filter(|app| app.rights.view.contains(&"/svc/llm"));
        let with: Vec<_> = with.map(|app| app.directory).collect();
        assert_eq!(with, ["Suzuri.app", "Kokoro.app"]);
        assert_eq!(terminal().rights.view, VIEW);
        assert!(ORDINARY.is_empty());
        // These make the views from the lists. They build only for Sumi, so no test here
        // runs them.
        let mut code = guest_code();
        code.retain(|name, _| !name.starts_with("fixture"));
        let text = &code["files.rs"];
        assert_eq!(text.matches("ns::derive(").count(), 1);
        assert!(text.contains("ns::derive(root,appd::terminal::ORDINARY,&adds,"));
        let text = &code["driver/desktop.rs"];
        assert_eq!(text.matches("ns::derive(").count(), 2);
        assert!(text.contains("ns::derive(self.view,&[],&[],"));
        assert!(text.contains("ns::derive(self.view,&keep,&[],"));
        assert_eq!(text.matches("bound_or_all(").count(), 1);
        assert!(body(text, "fnstart_sealed(").contains("letview=ready.app().rights.view;"));
        assert!(text.contains("let(keep,..)=session_view::bound_or_all(view,"));
        let derives = places(&code, "ns::derive(");
        let expected = [("driver/desktop.rs".into(), 2), ("files.rs".into(), 1)];
        assert_eq!(derives, expected);
        assert_eq!(places(&code, "/svc/llm"), []);
    }
}
