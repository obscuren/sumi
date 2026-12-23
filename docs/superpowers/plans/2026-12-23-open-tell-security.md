# `open`, `tell` and `security` Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace Fude's `app` builtin with three programs in `/bin`: `open`, `tell` and `security`.

**Architecture:** Apps declare file types in `app.toml`. `appd` combines them with a system table and picks the app. When Suzuri's shell starts one of the three programs, Fude offers `appd` a private connection for that one process, and `appd` accepts it only from the system's own copy of the program. The programs share one client library, which Files will use later.

**Tech Stack:** Rust; `sumi-bundle`, `sumi-exchange`, `sumi-proto`, `appd`, Fude, `tools`, xtask guest checks.

**Spec:** `docs/superpowers/specs/2026-12-23-open-tell-design.md` (approved 2026-12-23). This plan covers its parts 1 and 2. Part 3 is `2026-12-23-open-save-back.md` and needs part 1 only.

## Global Constraints

- **Order:** Tasks 1–8 are part 1 and land together. Tasks 9–11 are part 2 and land together. `app` keeps working until Task 11, except for its defaults (Task 5).
- **Commits:** every "Commit" step means the AGENTS.md procedure at the **Full** tier: verifier, spec reviewer, quality reviewer, then commit. Merging and pushing need the owner's word.
- **Tests:** host tests by crate, never `cargo test --workspace`. `UT` below stands for `cargo test --manifest-path user-std/Cargo.toml`. Do not run any `cargo xtask` while another session uses it; take the QEMU lock with `mkdir .superpowers/qemu.lock`.
- Never read, print or change `conf/accounts.local`. Use disposable guest disks.
- Much of `appd` (`driver/`, `files.rs`, `picker.rs`), Fude's `src/sumi/mod.rs`, `sumi_bundle::guest`, `sumi_app::activation` and `kurafsd`'s `conn.rs` and `mount.rs` compile only for Sumi. Put every decision a test names in a module that also builds on the Mac, and keep the Sumi-only part thin. Build the changed Sumi-only code for the target before its commit.
- `open` never runs a file as a program. A request never carries a path.
- Only `/bin/open`, `/bin/tell` and `/bin/security` (or the same names in `/sys/bin`) ever get a connection.
- Installing an app never overrides a user's choice. An app cannot redefine a system type or extension.
- There is no `app` alias.
- Before Task 4, compare `fude/`, `SYSTEM_IMAGES` and `user-std/appd/` with `claude/phase13b-descriptors`, which also changes Fude and `appd/src/guest.rs`.

## Review Focus

1. A file name with spaces, control characters or a leading `-`: it opens, and neither the app nor the terminal receives raw control characters (Tasks 5 and 6).
2. A folder, a device, an unreadable file or a missing file among several: that one is reported, the others still open, exit status 1 (Task 6).
3. Ctrl+C, end of input or a wrong number at the "which app?" question: nothing opens and nothing is remembered (Task 6).
4. A file service that never answers: `open` fails after 5 seconds, and `appd` keeps serving everything else meanwhile (Task 5).
5. The screen locks, or the app is deleted, while the file is being read: nothing starts (Task 5).

---

### Task 1: File types

**Files:**
- Create: `user-std/sumi-bundle/src/types.rs`, `user-std/sumi-bundle/src/types/tests.rs`, `user-std/appd/data/types.toml`
- Modify: `docs/hierarchy.md` (`/sys/share/types.toml`), `user-std/sumi-bundle/src/lib.rs` (`Manifest`), `xtask/src/image.rs` (`made_sys_files`)

**Interfaces:**
- Produces, in `sumi_bundle::types`:

```rust
#[derive(Clone, Debug, Deserialize)] #[serde(deny_unknown_fields)]
pub struct TypeDef { pub name: String, #[serde(default)] pub extensions: Vec<String>, pub kind_of: Option<String> }
pub struct Types { /* private */ }
impl Types {
    pub fn system(source: &[u8]) -> Result<Self>;
    /// What a file name can mean. A system extension means its one type. Otherwise each app
    /// answers with its own longest match, and all answers are given.
    pub fn of_name<'a>(&self, apps: impl Iterator<Item = &'a Entry>, name: &str) -> Option<Named>;
    /// One type as the system's table knows it, for a type found from the contents.
    pub fn of_type(&self, mime: &str) -> Meaning;
    /// The human name, or the type itself if it has none.
    pub fn label<'a>(&self, apps: impl Iterator<Item = &'a Entry>, mime: &str) -> String;
}
/// `extension`: the longest that an app gave, none if the system's table decided. `meanings`: each type once.
pub struct Named { pub extension: Option<String>, pub meanings: Vec<Meaning> }
/// The endings of a name that an app could claim as an extension, longest first.
pub fn endings(name: &str) -> Vec<String>;
/// `lines`: the type and then its parents from near to far, once for each different statement.
pub struct Meaning { pub mime: String, pub lines: Vec<Vec<String>> }
/// `whole` is false when `head` is only the start of the file.
pub fn sniff(head: &[u8], whole: bool) -> Option<&'static str>;
pub const HEAD: usize = 4096;
```

- `Manifest` gains `#[serde(default)] pub types: BTreeMap<String, TypeDef>`.

Tasks 1 and 2 are reviewed and committed together: that installing never overrides a choice depends on both. In the tests below, `with_apps` and `lineage` stand for passing the apps to `of_name`, `of_type` and `label`.

- [ ] **Step 1: Write the failing tests** in `types/tests.rs`. `apps(&[(origin, directory, toml)])` is a helper that builds `Entry` values with `Entry::parse`; `sys()` is a small table with `text/plain` (`txt`), `application/gzip` (`gz`) and `application/x-tar+gzip` (`tar.gz`).

```rust
#[test]
fn the_longest_extension_wins_and_case_does_not_matter() {
    let t = sys();
    assert_eq!(t.of_name("A.TAR.GZ").unwrap(), (None, vec!["application/x-tar+gzip".into()])); // the system's: no extension
    assert_eq!(t.of_name("x.v2.gz").unwrap().1, ["application/gzip"]);
    for none in [".gz", "gz", "README", "a.", ".bashrc"] { assert_eq!(t.of_name(none), None, "{none}"); }
    assert_eq!(t.of_name(".notes.txt").unwrap().1, ["text/plain"]);
}
#[test]
fn an_app_cannot_take_a_system_type_or_extension() {
    // Evil.app defines text/plain again, and application/x-evil with extensions ["txt", "evil"].
    let t = sys().with_apps(evil().iter());
    assert_eq!(t.label("text/plain"), "Plain text");
    assert_eq!(t.of_name("a.txt").unwrap().1, ["text/plain"]);
    assert_eq!(t.of_name("a.evil").unwrap().1, ["application/x-evil"]);
}
// The same holds for longer forms of a system extension: an app's `notes.txt` and `v2.gz` are ignored.
#[test]
fn definitions_of_one_type_combine_and_applications_names_it() {
    // Home "A.app" (id org.a) names application/x-s "Home" with ["s1"];
    // System "B.app" (id org.b) names it "System" with ["s2"].
    let t = sys().with_apps(both().iter());
    assert_eq!(t.label("application/x-s"), "System");
    assert_eq!(t.of_name("f.s1").unwrap().1, ["application/x-s"]);
    assert_eq!(t.of_name("f.s2").unwrap().1, ["application/x-s"]);
}
#[test]
fn two_types_for_one_extension_are_both_reported() {
    assert_eq!(sys().with_apps(rivals().iter()).of_name("f.dup").unwrap().1,
        ["application/x-one", "application/x-two"]);
}
#[test]
fn parents_stop_at_a_loop_and_at_eight() {
    assert_eq!(looped().lineage("a/a"), ["a/a", "a/b"]);           // a/a -> a/b -> a/a
    assert_eq!(chain(12).lineage("c/0").len(), 9);                  // itself and 8 parents
    assert_eq!(sys().lineage("application/unknown"), ["application/unknown"]);
}
#[test]
fn contents_decide_when_the_name_does_not() {
    assert_eq!(sniff(b"\x89PNG\r\n\x1a\n", true), Some("image/png"));
    assert_eq!(sniff(b"\xff\xd8\xff\xe0", true), Some("image/jpeg"));
    assert_eq!(sniff(b"%PDF-1.7", true), Some("application/pdf"));
    assert_eq!(sniff(b"\x7fELF\x02", true), Some("application/x-elf"));
    assert_eq!(sniff(b"PK\x03\x04", true), Some("application/zip"));
    assert_eq!(sniff(b"\x1f\x8b\x08", true), Some("application/gzip"));
    assert_eq!(sniff(b"", true), Some("text/plain"));
    assert_eq!(sniff("犬\n".as_bytes(), true), Some("text/plain"));
    assert_eq!(sniff(b"a\0b", true), None);
    assert_eq!(sniff(&"犬".as_bytes()[..2], true), None);
    assert_eq!(sniff(&"犬".as_bytes()[..2], false), Some("text/plain")); // cut by the 4 KiB limit
}
#[test]
fn a_manifest_refuses_bad_types_and_reserved_actions() {
    // each: Manifest::parse(..) is Err(Error::Invalid("types")) or Err(Error::Limit)
    // extension ".rs", "RS", "a/b", "", 33 bytes long; kind_of not a MIME type; name with U+202E;
    // 65 types; 17 extensions in one type.
    // actions named "quit" and "activate": Err(Error::Invalid("action")).
}
#[test]
fn the_shipped_table_is_valid() {
    let t = Types::system(include_bytes!("../../../appd/data/types.toml")).unwrap();
    for (f, m) in [("a.txt","text/plain"),("a.md","text/markdown"),("a.rs","text/x-rust"),
        ("a.png","image/png"),("a.pdf","application/pdf"),("a.tar.gz","application/x-tar+gzip")] {
        assert_eq!(t.of_name(f).unwrap().1, [m], "{f}");
    }
    for source in ["text/markdown", "text/x-rust", "text/x-c", "text/x-shellscript", "application/toml", "application/json"] {
        assert!(t.lineage(source).contains(&"text/plain".to_string()), "{source}");
    }
}
```

- [ ] **Step 2: Run** `UT -p sumi-bundle --lib types`. Expected: does not compile, `types` is missing.
- [ ] **Step 3: Implement** the interface. Extensions are 1–32 bytes of `[a-z0-9.+_-]` that neither start nor end with `.`. Limits: `MAX_ITEMS` types per app, 16 extensions per type, and one type for each extension of a manifest. An app's extension is ignored when the system table has it or a shorter form of it. Nothing of one app is merged with or limited by another's: a parent is looked up in the system's table, then in the same manifest, and a parent that neither defines ends the line. Answers are ordered `Origin::System` before `Origin::Home`, then by application ID, then by location. The catalogue's own limits (256 bundles and 2 MiB of manifests per folder) bound the work; no table of all apps is built. `sniff` also knows GIF, WebP, xz, zstd and bzip2.
- [ ] **Step 4: Write** `user-std/appd/data/types.toml`: common text, source, configuration, image, audio, archive and document types. Every source and configuration type has `kind_of = "text/plain"`. Add it to `made_sys_files` as `share/types.toml` and extend that function's test with the new path.
- [ ] **Step 5: Run** `UT -p sumi-bundle --lib` and `cargo test -p xtask image`. Expected: PASS.
- [ ] **Step 6:** Continue with Task 2, which commits both.

### Task 2: Choosing the app

**Files:**
- Create: `user-std/appd/src/choices.rs`, `user-std/appd/src/open.rs`
- Delete (in Task 5, with their last user): `user-std/appd/src/associations.rs`

**Interfaces:**
- Consumes: `Types` (Task 1), `sumi_bundle::catalogue::{Catalogue, Entry, Location, Origin}`.
- Produces:

```rust
// appd::choices
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App { pub id: String, pub at: Location }
#[derive(Default)]
pub struct Choices { pub types: BTreeMap<String, App>, pub extensions: BTreeMap<String, String> }
impl Choices {
    pub fn load(dir: &Path, uid: u32) -> io::Result<Self>;  // missing, damaged or another user's: empty; a failed read: Err
    pub fn save(&self, dir: &Path, uid: u32) -> io::Result<()>;
}
// appd::open
/// `endings`: all of the name's, since a remembered meaning counts even while no app claims that
/// ending. `extension`: as in `Named`, none if the contents decided. No `meanings`: unknown.
pub struct Found { pub endings: Vec<String>, pub extension: Option<String>, pub meanings: Vec<Meaning> }
pub struct Candidate { pub at: Location, pub mime: String }
#[derive(Debug, PartialEq, Eq)]
pub enum Pick { App(Candidate), Ask(Vec<Candidate>), Nothing, Unknown, Unsupported }
pub fn find(types: &Types, apps: &Catalogue, name: &str, head: &[u8], whole: bool) -> Found;
/// `ask`: offer every app that accepts a type or a parent, nearest first, if there are several.
pub fn pick(apps: &Catalogue, choices: &Choices, found: &Found, wanted: Option<&Location>, ask: bool) -> Pick;
pub fn remember(choices: &mut Choices, found: &Found, app: &Entry, mime: &str);
/// Drops what every ending of the name means, and the apps for those types and for the types found.
pub fn forget(choices: &mut Choices, found: &Found);
```

- [ ] **Step 1: Write the failing tests** in both modules. Apps used: Edit accepts `text/plain`; Rusty accepts `text/x-rust`; Two accepts `text/plain`; Sketch accepts `application/x-sketch`.

| Test | Assertion |
| --- | --- |
| `a_parent_type_is_enough` | `a.rs` with only Edit: `App(Edit, text/x-rust)` |
| `the_nearest_app_wins_without_a_choice` | `a.rs` with Edit and Rusty: `App(Rusty)` |
| `a_choice_for_a_parent_beats_a_nearer_app` | choice `text/plain → Edit`, Rusty installed: `App(Edit)` |
| `a_nearer_choice_beats_a_choice_for_a_parent` | choices for both types: the `text/x-rust` one |
| `equals_are_asked_about` | `a.txt` with Edit and Two: `Ask` with both, `/applications` first, then by directory |
| `a_choice_survives_an_update` | same ID and place, other version and executable: still `App` |
| `a_useless_choice_is_skipped_and_kept` | app missing, other ID at that place, or no longer accepting the type: falls through to the next rule, and `choices` is unchanged |
| `a_named_app_must_accept_the_type` | `wanted = Sketch` for `a.txt`: `Unsupported`; for an unknown type: `App(Sketch, "")`; an app with no `accepts`: `Unsupported` |
| `asking_again_really_asks` | `ask` for `a.rs` after `forget`: with choice `text/plain → Edit` and Rusty installed, and again with no choice, `Ask` with Rusty then Edit; with only one app, `App` |
| `installing_never_overrides_a_choice` | for many generated sets of added bundles (missing, other and looping parents, longer and shorter extensions, copied IDs, 256 bundles, both folders): a file with an extension that was already defined, which a choice for its type or a parent opened, afterwards gives an app the user chose, or `Ask` with the chosen apps first and the earlier one among them, unless an older, more exact choice applies again and takes over. An app the user never chose never opens it unasked and is never listed above a chosen one |
| `the_last_answer_wins` | after `remember` of any offered app, `pick` gives exactly that app, without asking, and still does after any apps are added or copied back, as long as it and an app that states the definition it relied on are there. Generated, with `remember` and `forget` in the sequences, and both reviewers' traces by name |
| `a_changed_definition_can_end_a_choice` | the defining app is deleted, or loses its `kind_of`: the choice is skipped, not deleted, and applies again when the definition returns |
| `an_extension_keeps_its_remembered_meaning` | `sketch` was settled; an app then claims `notes.sketch`: `x.notes.sketch` still opens as settled |
| `a_named_app_beats_the_remembered_meaning` | `wanted = Rival` for `f.dup` settled as Dup's type: `App(Rival)` with Rival's type; if the named app accepts both, the settled type |
| `an_unknown_type_opens_nothing` | bytes `00 01` without extension: `Unknown` |
| `rival_types_are_offered_together_and_both_answers_kept` | `f.dup`: `Ask` with the apps of both types; after `remember`, `extensions["dup"]` and `types[mime]` are set and `pick` returns `App`; after `forget`, `Ask` again |
| `choices_are_private_to_one_user_and_survive_damage` | save and load round-trips; another uid, one flipped byte, and a cut file each load as empty; `save` refuses a 257th row and leaves the old file |

- [ ] **Step 2: Run** `UT -p appd --lib choices open::`. Expected: does not compile.
- [ ] **Step 3: Implement.** `Choices` uses the file `choices`, magic `SAC1`, length-prefixed strings, and the checksum, uid check and atomic replacement that `associations.rs` has. For each type, a choice for the type itself that is valid on any line is the only answer. Otherwise every line looks for the nearest valid choice for a parent; if any line has one, those apps are the answer for that type, and if not, the nearest apps over all lines are. A choice is valid on a line if its app accepts the chosen type or anything that follows it on that line. The answers for all types are combined, chosen apps first in `Ask`. The remembered meaning is looked up for every ending of the file's name, longest first, also for one that no app claims at the moment, and counts only while the app chosen for that type is there and accepts it; `remember` stores the longest whenever only apps define the extension, also when they agree, and drops a meaning stored for a longer ending of the file's name. So no older answer for that file can win later. `forget` clears the meanings of all those endings with the apps for their types, and the apps for the types found. Index what apps accept once per call, so that 512 bundles with rival types stay quick. `remember` for an unknown type stores nothing. `save` also removes the old `handlers` file.
- [ ] **Step 4: Run** the same command. Expected: PASS.
- [ ] **Step 5: Commit** Tasks 1 and 2 as `Apps declare file types, and appd can choose an app by type`.

### Task 3: An opened file arrives with its name

**Files:**
- Modify: `crates/sumi-proto/src/app.rs`; the delivery code in `user-std/appd/src/guest.rs`; the receiving side in `user-std/sumi-app/src/activation.rs` (`Connection::incoming`, `Delivery`, and `read`, whose buffer holds 48 bytes today); `user-std/sumi/src/document/selected.rs`; `user-std/kami/src/runtime.rs` (both `Selected::read` calls); `user-std/windowtest/src/bundle.rs`

**Interfaces:**
- Produces, in `sumi_proto::app`:

```rust
pub const NAME_MAX: usize = 255;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Document<'a> { pub writable: bool, pub name: &'a str }
impl<'a> Document<'a> {
    pub fn encode(self, packet: &Packet, out: &mut [u8]) -> Result<usize, Status>;
    pub fn decode(bytes: &'a [u8], handles: usize) -> Result<(Packet, Self), Status>;
}
```

- `Selected::read(connection, name: &str)`; `Delivery` gains `document: Option<(String, bool)>`. Add `pub fn label(name: &str) -> String`: the name with every control and text-direction character replaced by `U+FFFD`, cut to `NAME_MAX` bytes at a character boundary. `writable` is always false until the saving plan.

- [ ] **Step 1: Write the failing tests.** In `sumi-proto`: `a_delivered_document_carries_its_name` round-trips `"犬 notes.txt"`; every shorter and one longer length, a second handle, no handle, a name of 0 or 256 bytes, and names with `/`, NUL or a control character give `BAD_MESSAGE`; every other event still encodes to exactly `SIZE` bytes; `label` makes any file name deliverable. In `sumi`: a `Selected` read as `todo.md` opens as a `Document` whose `name()` is `todo.md`.
- [ ] **Step 2: Run** `cargo test -p sumi-proto app` and `UT -p sumi --lib document`. Expected: FAIL.
- [ ] **Step 3: Implement.** Only `Deliver(Intent::Documents)` has the extra part. Super+O sends the leaf name the picker chose, so `picker::browse_until` returns `Option<(OwnedHandle, String)>`.
- [ ] **Step 4: Run** the same commands plus `UT -p sumi-app -p kami -p appd --lib`. Expected: PASS. Edit's tab now shows the real name, and highlighting follows it.
- [ ] **Step 5: Commit** `Deliver opened documents with their name`. State in the message that bundles built with an older SDK must be rebuilt.

### Task 4: A connection for each of the three programs

**Files:**
- Create: `crates/sumi-proto/src/app/tool.rs`, `user-std/appd/src/tool.rs`, `user-std/appd/src/driver/desktop/tools.rs`
- Create: `fude/src/desktop.rs` (`wants_apps`, built on the Mac too)
- Modify: `crates/sumi-abi/src/lib.rs` (`SYSTEM_IMAGES`), `user-std/dispd/src/adminbox.rs` (`monogram`), `fude/src/sumi/mod.rs` (`spawn`), `fude/src/application.rs` (share the issuer), `user-std/appd/src/driver/desktop.rs` (key ranges), `user-std/appd/src/driver/desktop/commands.rs`

**Interfaces:**
- Produces:

```rust
// sumi_proto::app::tool: message on Fude's `app-issuer`, with [channel, process handle WAIT|TRANSFER]
pub struct Offer(pub u64);                      // pid; magic "ST01", same shape as window::direct::Offer
pub const HANDLE: &str = "apps";               // the program's startup handle
pub const BUSY: &[u8; 4] = b"STB1";            // the only message on a connection over the limit
// appd::tool
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool { Open, Tell, Security }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { Open, Running, Describe, Send, Activate, Quit, Rights }
impl Tool { pub fn of(image_tag: u64) -> Option<Self>; pub fn may(self, kind: Kind) -> bool; }
pub fn accept(shell: Owner, offered: u64, sender: Owner, image_tag: u64) -> Option<Tool>;
pub const LIMIT: usize = 8;                     // live connections per shell
```

- [ ] **Step 1: Write the failing tests.**

```rust
#[test]
fn each_program_can_do_only_its_own_job() {
    use Kind::*;
    let may = |t: Tool| [Open, Running, Describe, Send, Activate, Quit, Rights].map(|k| t.may(k));
    assert_eq!(may(Tool::Open), [true, false, false, false, false, false, false]);
    assert_eq!(may(Tool::Tell), [false, true, true, true, true, true, false]);
    assert_eq!(may(Tool::Security), [false, false, false, false, false, false, true]);
}
#[test]
fn only_the_offered_system_program_is_accepted() {
    let shell = Owner { app: 23, pid: 7, uid: 1000 };
    let tool = Owner { pid: 9, ..shell };
    let open = tag("open");
    assert_eq!(accept(shell, 9, tool, open), Some(Tool::Open));
    for (pid, who, tag) in [
        (9, Owner { pid: 10, ..tool }, open), (9, Owner { uid: 1, ..tool }, open),
        (9, Owner { app: 24, ..tool }, open), (7, shell, open),
        (9, tool, 0), (9, tool, tag("sudo")),
    ] { assert_eq!(accept(shell, pid, who, tag), None); }
}
```

  In `sumi-abi`, extend the append-only test: `nc` keeps 15, then `open` 16, `tell` 17, `security` 18. In Fude, `offers_the_desktop_to_three_programs_only` tests `fn wants_apps(program: &Path, session: bool) -> bool`: true for the six paths, false for `/home/jeff/open`, `/bin/ls`, `/bin/../bin/open`, and for every path when `session` is false.
- [ ] **Step 2: Run** `UT -p appd --lib tool`, `cargo test -p sumi-abi`, `cargo test --manifest-path fude/Cargo.toml wants_apps`. Expected: FAIL.
- [ ] **Step 3: Implement.** Fude follows `direct_child`/`offer_direct`; a failed offer never stops the program from starting. In `appd`, the new keys start at `TOOLS = 5 << 59`. That is inside today's shell range, so the shells' range now ends at `TOOLS`, and the tools' runs from there to `CONSOLE`. The image tag comes from `sumi_rt::process_image` on the terminal's job, read when the first message arrives. A connection closes when its process or shell ends, on an invalid message, or when `Tool::may` refuses. A ninth connection gets one message, `sumi_proto::app::tool::BUSY`, and is closed. The client reads that before its first answer, so every one of the three programs can say "too many at once". When a program exits during a request, its ticket goes to `panel_tickets` as `settle_shells` does for a shell, so repeated Ctrl+C cannot use up the session's launches. The lock, ending and policy checks in `Shell::request` apply unchanged.
- [ ] **Step 4:** Add monograms for the three names. `dispd`'s test and xtask's `every_system_image_has_a_monogram` must pass with unique marks.
- [ ] **Step 5: Run** Step 2's commands, `UT -p dispd --lib` and `cargo test -p xtask monogram`. Expected: PASS.
- [ ] **Step 6: Commit** `appd: a private connection for each desktop program`.

### Task 5: The open API

**Files:**
- Create: `user-std/sumi-exchange/src/open.rs`, `user-std/appd/src/driver/open.rs`, crate `user-std/sumi-apps` (`src/lib.rs`)
- Modify: `user-std/appd/src/lib.rs` (`reserve`), `driver/launch.rs` (`Source`, and the file checks in `submit`), `driver.rs`, `user-std/Cargo.toml` (`members`, `default-members`)
- Delete: `user-std/sumi-exchange/src/association.rs`, `user-std/appd/src/associations.rs`, `Source::Default`, and `app default` and `app open --default` in `fude/src/application.rs`

**Interfaces:**
- Consumes: Tasks 1, 2, 3 and 4.
- Produces:

```rust
// sumi_exchange::open
pub struct App<'a> { pub origin: Option<Origin>, pub directory: &'a str }
pub enum Keep { No, Always, Forget }
pub enum Request<'a> {
    File { serial: u64, name: &'a str, app: Option<App<'a>>, mime: Option<&'a str>, keep: Keep }, // one handle
    Start { serial: u64, app: App<'a> },                                                            // none
}
pub enum Answer {
    Opened { app: String, unsaved: Option<String> }, // why a choice could not be kept or forgotten as asked
    Choose { apps: Vec<Choice>, more: bool, unsaved: Option<String> }, // the same, for `Keep::Forget`
    Ambiguous(Vec<Place>), Nothing { kind: String },
    Unknown, Unsupported { kind: String }, Broken { reason: String }, Missing, Refused, Expired, Uncertain,
    Busy, // tool::BUSY, or too many files being opened at once
    Outdated { app: String }, // it runs and is built with an older SDK
    Ended { app: String },    // it ended before it took the file: old, or crashed
}
pub struct Place { pub origin: Origin, pub directory: String }
pub struct Choice { pub place: Place, pub name: String, pub mime: String }
// sumi_apps
pub struct Client { /* the `apps` handle and the last serial */ }
impl Client {
    pub fn take() -> Option<Self>;                                                  // None: no connection
    pub fn open(&mut self, file: OwnedHandle, request: File<'_>) -> io::Result<Answer>;
    pub fn start(&mut self, app: App<'_>) -> io::Result<Answer>;
}
pub struct File<'a> { pub name: &'a str, pub app: Option<App<'a>>, pub mime: Option<&'a str>, pub keep: Keep }
```

- [ ] **Step 1: Write the failing tests.**
  - `sumi-exchange`: both requests and every answer round-trip; wrong handle counts, cut messages, more than 16 choices, a name with `/` and an unknown `keep` are refused.
  - `appd` `reserve`: `a_multiple_app_gets_an_instance_per_file` (two `Documents` requests with `multiple: true` give two instances) and `a_single_app_reuses_its_instance`.
  - `appd` `open_worker_*`, on the host with a fake file: `never_answers` ends as `Expired` after the deadline while a second open completes first; `answer_after_lock` and `answer_after_the_app_was_removed` start nothing; `a_folder_is_refused`; `stops_answering_after_the_worker` still opens without another request to the file.
  - A request whose `mime` is not one of the types `find` returned is refused and remembers nothing. A file named `a\x1b[2J.txt` opens, and is delivered as `a\u{fffd}[2J.txt`.
- [ ] **Step 2: Run** `UT -p sumi-exchange -p appd --lib`. Expected: FAIL.
- [ ] **Step 3: Implement the worker** after `driver/picker.rs`: a thread with a channel, a cancel flag and `port_queue`. It checks that the handle is a file, reads `HEAD` bytes, confines the connection to `ReadOnly`, and scans both applications folders into a fresh `Catalogue`, all within 5 seconds. A folder full of large manifests takes about 80 ms on a fast Mac, too long for the main loop. At most 4 run at once; more are `Busy`.
- [ ] **Step 4: Implement the main-loop half.** Take over the worker's catalogue if no newer scan has finished since it started. `Types` is read once from `/sys/share/types.toml`. Refuse if either folder could not be read, and check a named app for missing or broken, then call `find` and `pick`. Before `submit`, check again: not locked, not ending, the caller alive, the picked entry unchanged. `submit` takes a file the worker already checked and limited, and sends it no request of its own: its `stat_full` and `confine` calls go. So no route may hand it a file that was not limited: `app open` and the fixture's issuer go through the worker as well, and Super+O keeps limiting files in its own worker. Make that a type: a document travels in its `Source` as `Limited(OwnedHandle)`, which only the code that limited the file can build. `submit`'s `transfer` stays for the action channel, and a `Documents` request there is refused. With `Keep::Forget`, `pick` gets the choices without the forgotten ones and `ask: true`, and nothing is stored yet. If the answer is `Choose`, the choices are forgotten and stored at once. If an app is picked, that happens only after it reported success, on choices read again, and so does `Keep::Always`. A refusal, a failure and `Uncertain` leave the stored choices as they are. If the choices cannot be stored, `Choose` or `Opened` says why in `unsaved`. If `load` failed, answer `Broken` with the reason and never `save`; log a damaged file. If 256 rows are full, say so. `Choose` holds the first 16 of `Ask` and `more: bool`. An outcome that was lost after dispatch is `Uncertain` and is never repeated.
- [ ] **Step 5: Implement `sumi-apps`.** It has no path anywhere in its interface.
- [ ] **Step 6: Run** Step 2's command plus `UT -p sumi-apps --lib` and Fude's tests. Expected: PASS.
- [ ] **Step 7:** Remove `app default` and `app open --default` from the guest scripts (`xtask/src/sdk/acceptance.rs` near 400, 484, 803 and 843). Task 8 puts the same coverage back with `open`.
- [ ] **Step 8: Commit** `appd: open files by type for the desktop's programs`.

**Built in two changes**, each reviewed and committed by itself.

*5a* has what is decided or written on a wire, all tested on the host: `sumi_exchange::open`, `appd::opening` (the worker and every decision), `sumi-apps`, and the KuraFS check for the file `choices`. Nothing called it yet, so the desktop worked as before.

*5b* connects it:

- [ ] `driver/open.rs`: the guest's `File` (stat, limit, read), where every call ends by its deadline and a count above the space asked for is refused. Nothing in a worker may panic on what a user controls, because a panic ends `appd`. A channel end cannot be duplicated, so the worker opens its own view and scans through it. A missing `~/applications` is an empty folder, as in `Driver::catalogue`. `Types` is read once. The worker wakes the main loop with `port_queue`.
- [ ] No free worker is `Busy`; a thread or port that cannot be made is `Broken`, with that reason. `allowed` is false if the screen is locked, the session is ending or has ended, or the caller, its process or its shell is gone.
- [ ] `submit_chosen` takes a `Chosen` and the `Limited` file, and shares its last steps with `submit`. `stat_full` and `confine` go, and `submit` refuses `Documents`. The app gets the file's real name. An error from `pin_application` reaches `Chosen::refused` as `Unstarted::Code` with its reason, not as `Denied`; an entry that the newest list has no more, or with another manifest, is `Changed`.
- [ ] Every list of the apps gets its number from `Scans` just before the folders are read, on the main loop and in a worker, and `removals` and `persist` run on a list that is taken over.
- [ ] `Line` holds a request that is with its worker, and drops it with the program, the shell, the lock and the session. If an app is still being started for the request, `Session::abandon` stops that too, also at the lock. What `app run` or the launcher started goes on after a lock, as before. The deadlines of the jobs go into `port_wait`. `Session` records `Outcome::Outdated` itself when it cannot deliver a file, so the answer is the same once the instance is retired.
- [ ] `appd::tool::kind` allows `open` the new requests and nothing else. The old `Launch` stays with the shell. Nothing sends the old `Documents` any more.
- [ ] `Session::reserve` for `Documents`, with its two tests from Step 1.
- [ ] The fixture never scans `/applications`, and `Scans::finish` refuses a list without one of the folders. So the fixture must refresh that folder as empty, as `refresh(Origin::System, [])` does, or no start in it works.
- [ ] Fude's `app open`, the fixture's issuer and its `ns` line for `/sys`, and `windowtest`, which then expects the real name. `check_file` in `driver/actions.rs` stays on the main loop: the test issuer reaches it, and an app that returns a file from an action.
- [ ] The removals above, Step 7, `docs/desktop.md`, and D7f in `docs/invariants.md`.
- [ ] Fude's tests, and the build of the Sumi-only code for its target.

### Task 6: `open`

**Files:**
- Create: `user-std/tools/src/bin/open.rs`, `user-std/tools/src/open.rs` (the logic), `user-std/tools/tests/open.rs`
- Modify: `user-std/tools/Cargo.toml`, `user-std/tools/src/specs.rs`, `user-std/sumi-args/tests/args.rs`, `xtask/src/user.rs` (`Program`, placed as `bin/open`)

**Interfaces:**
- Consumes: `sumi_apps::{Client, File}`.
- Produces: `trait Desk { fn open(..) -> io::Result<Answer>; fn start(..) -> io::Result<Answer>; }`, implemented by `Client` and by the tests' fake; `fn run(args: &Args, desk: Option<&mut dyn Desk>, input: &mut dyn BufRead, tty: bool, out: &mut dyn Write, err: &mut dyn Write) -> ExitCode`.

- [ ] **Step 1: Write the failing tests** against a fake `Desk` and a temporary folder:

| Input | Expected |
| --- | --- |
| `Edit`, and `Edit.app` | `start` with `Edit.app`, any place |
| `Edit` when a file `Edit` exists | the file is opened; with `-a Edit notes.txt`, the app is used |
| `/applications/Edit.app` | `start` with `Origin::System` |
| `./Edit.app` elsewhere | exit 1, "is not in /applications or ~/applications" |
| `docs/` | exit 1, "Nothing opens folders yet" |
| `missing.txt notes.txt` | first reported, second opened, exit 1 |
| `-- -odd.txt`, `"a b.txt"` | opened with that exact name |
| a name containing `ESC [2J` | the message shows it escaped, never raw |
| `-a Edit --always x.rs` | `Keep::Always` |
| `--ask x.rs` | `Keep::Forget`, then the question |
| `Choose` on a terminal, answer `2` | numbered list, then a second `open` with that app, its type and `Keep::Always` |
| `Choose`, then end of input, `0`, `9` or `x` | exit 1, no second `open` |
| `Choose` without a terminal | the list on standard error, exit 1 |
| `Unknown` | exit 1, suggests `open -a APP` |
| `Broken`, `Ambiguous`, `Uncertain` | exit 1, with the reason, both paths, or "may have opened" |
| no `Desk` | exit 1, "has no connection to the desktop. Run it directly in a Suzuri window, not from a script or a background list." |
| too many at once | exit 1, says so |
| `--always` or `--ask` without a file, `--always` without `-a` | usage error, exit 2 |

- [ ] **Step 2: Run** `UT -p tools --test open`. Expected: does not compile.
- [ ] **Step 3: Implement**, opening each file for reading only. Ctrl+C at the question ends the program, which sends nothing. Copy `safe` from `fude/src/application.rs` into `user-std/tools/src/lib.rs`, with its tests: every name, type and reason that comes from an app or a file name goes through it. Fude keeps its own copy until Task 11 deletes it. `--read-only` is accepted now and changes nothing until the saving plan.
- [ ] **Step 4: Run** `UT -p tools -p sumi-args` and `cargo test -p xtask`. Expected: PASS, including the test that every tool has completions.
- [ ] **Step 5: Commit** `tools: open`.

### Task 7: Copying an app is enough

**Files:**
- Modify: `user-std/kurafsd/src/mount.rs` (`skel_files`), `crates/sumi-kurafs-serve/src/homes.rs` (the list of skeleton folders), `appd`'s session start, `user-std/sumi-bundle/src/code.rs` and `guest.rs` (`pin`)
- Test: `crates/sumi-kurafs-serve/src/tests/homes.rs`, `user-std/sumi-bundle/src/tests.rs`

- [ ] **Step 1: Write the failing tests.** `pub fn skel_dirs() -> Vec<SkelEntry>` in `homes.rs` holds the folder, and the tests use it: `a_new_home_has_an_applications_folder` (mode `0755`, owned by the account), `an_untouched_home_with_the_folder_counts_as_skeleton_only`. In `sumi-bundle`, `an_app_without_its_named_icon_does_not_start` tests a host-built check that `pin` calls (`Error::Missing`; an app that names no icon still starts).
- [ ] **Step 2: Run** `cargo test -p sumi-kurafs-serve homes` and `UT -p sumi-bundle --lib`. Expected: FAIL.
- [ ] **Step 3: Implement.** `skel_files` adds `skel_dirs()`, which holds `applications`. For older accounts, `appd` creates `~/applications` when a desktop session starts, before it sets its watches. It leaves an existing file or link with that name alone and logs it.
- [ ] **Step 4: Run** the same commands plus `UT -p kurafsd`. Expected: PASS. Task 8 checks the new and the old account in a guest.
- [ ] **Step 5: Commit** `Every account has ~/applications`.

An older account that has only ever used the text console gets the folder at its first desktop session.

### Task 8: Prove part 1 in a guest, and document it

**Files:**
- Modify: `xtask/src/sdk/acceptance.rs`, `docs/desktop.md`, `docs/invariants.md` (D7f, issuer half), `apps/Edit/README.md`, plus what the documentation assessment finds

- [ ] **Step 1:** Add these steps to the applications check, all typed in Suzuri: `cp -r` a bundle to `~/applications`, once from `/tmp` and once from a folder in `~`, then find it in the launcher and `open` it without a refresh; the same for an account made before this change, whose `~/applications` was removed; open by extension, by contents (`README`) and by parent type (`x.rs` in Edit); install a second text app, choose once, and see the second `open` not ask; replace the chosen app with a newer build, and the choice holds. This reverses the old step near line 484 on purpose.
- [ ] **Step 2:** Add the refusals. Each must fail and change nothing: `open` started by another program, through `only`, from a copy at `~/open`, and on the text console. Also check that an app opened with one file cannot open its folder or a neighbour.
- [ ] **Step 3:** Check what Task 5 could only type-check on the Mac. Put it in the applications check or the disposable desktop boot where a script can do it. Do the rest by hand, and record each result in the report. Unless it says otherwise, use `open`.

| What | Expected |
| --- | --- |
| A cold and a running app, a system and a home app | the app has the file, and shows its real name |
| Super+O, the launcher, `app run`, activate, quit, restoring apps at login | work as before |
| The disposable desktop boot (11 threads, 3088 frames, needs `/sys/share/types.toml`) | two workers fit; three files and a bare launch reach one instance |
| A file whose service never answers | the desktop stays usable; "did not answer in time" after 5 s |
| Five such files at once | the fifth is told at once that too many files are being opened |
| `~/applications` missing; unreadable | counts as empty; "~/applications cannot be read" |
| `/sys/share/types.toml` unreadable | no file opens, with that reason; an app without a file still starts; once it can be read again, files open without a new login |
| An app that needs a permission: allow, deny | the app has the file; "not allowed", and nothing starts |
| The same, but its start fails after "allow" | the app "could not open the file" |
| Two files at once for such an app, not running. Ctrl+C on the first, then allow. Again with Ctrl+C on the second | the one that still waits is opened, also if the user takes longer than 8 s |
| The same, with Ctrl+C on both | the question leaves the screen, and nothing starts |
| Lock the screen, log out, end the shell, close the window, Ctrl+C: each while a worker runs, and while a question is shown | nothing starts or is remembered, the question goes, and later requests are not held up |
| Lock while an app is starting without a question, once with a file and once without | "not allowed, or not now", and the app is gone after unlock. An app that `app run` or the launcher was starting goes on |
| Lock while an app has the file, and unlock with a message waiting on the shell's or the program's channel | the message is not carried out, and that connection is closed; no ticket stays |
| The app is changed or removed while a worker runs | it says so, and nothing starts |
| Remove an app and install it again | the launcher's list follows, and the app has none of its old permissions |
| An app is copied in while `open -a` for it waits for a slow file | it is found, and keeps its permissions |
| An app built with an older SDK, running and not running | "built with an older SDK"; "ended before it took the file" or the same |
| A bundle `Suzuri.app` that accepts text, in either folder | never offered or used for a file |

- [ ] **Step 4: Run** `cargo xtask applications-check` and `cargo xtask editor-check`. Expected: PASS on a fresh disk.
- [ ] **Step 5:** Update the docs. D7f now says "an authorised Fude, or one of the three system programs it started and connected". Run `cargo xtask docs check` and `cargo xtask docs build`. Expected: PASS.
- [ ] **Step 6: Commit** `Check and document open`. Part 1 is ready for the owner.

### Task 9: `tell`

**Files:**
- Create: `user-std/tools/src/bin/tell.rs`, `user-std/tools/src/tell.rs`, `user-std/tools/tests/tell.rs`
- Modify: `user-std/sumi-apps/src/lib.rs`, `user-std/appd/src/driver/{actions,launch}.rs`, and the registration files of Task 6

**Interfaces:**
- Produces, on `Client`: `running() -> io::Result<Vec<Running>>`, `describe(&Target) -> io::Result<Vec<Method>>`, `send(&Target, &str, &[Value]) -> io::Result<Option<Value>>`, `activate(&Target)`, `quit(&Target)`; `Running { instance: u64, place: Place, background: bool, ready: bool }`; `Target { app: Option<String>, instance: Option<u64> }`. They reuse `action::ACTION` and `control::OPEN`.

- [ ] **Step 1: Write the failing tests** against a fake. Move the client tests from `fude/src/application.rs` that cover value typing and answers.

| Input | Expected |
| --- | --- |
| `tell` | one line per running app; the number only for apps that run twice |
| `tell Edit` | its actions with arguments and result, then `activate` and `quit` |
| `tell Meter add 19 23` | prints `42` |
| `tell Meter add 19 x` | exit 1, names the expected type, sends nothing |
| `tell Edit quit` with two running | exit 1, lists both numbers |
| `tell --instance 3 Edit quit` | exactly instance 3 |
| `tell Nope pause` | exit 1, "is not running" |
| outcome unknown | exit 1, "may have happened", not repeated |

  In `appd`: `an_instance_number_finds_its_own_copy`, with an app of one name in both folders, reaches the numbered one.
- [ ] **Step 2: Run** `UT -p tools --test tell` and `UT -p appd --lib`. Expected: FAIL.
- [ ] **Step 3: Implement.** In `appd`, a non-zero instance decides the place before the name is resolved; a name that does not match it is refused. That rule lives in `appd::programs`, which builds on the Mac. Every name, description, value and reason from an app goes through `safe` (Task 6); a test sends `ESC` and `U+202E` through each.
- [ ] **Step 4: Run** the same commands. Expected: PASS.
- [ ] **Step 5: Commit** `tools: tell`.

### Task 10: `security`

**Files:**
- Create: `user-std/tools/src/bin/security.rs`, `user-std/tools/src/security.rs`, `user-std/tools/tests/security.rs`
- Modify: `user-std/sumi-apps/src/lib.rs`, and the registration files of Task 6

**Interfaces:**
- Produces, on `Client`: `rights() -> io::Result<Vec<Rights>>`, `reset(&Place, Option<&str>) -> io::Result<()>`; `Rights { place: Place, allowed: Vec<String>, denied: Vec<String>, live: Vec<String> }`. They reuse `permissions::INSPECT`.

- [ ] **Step 1: Write the failing tests:** `security` prints one line, `apps`, with its summary, and works without a connection; `security apps` prints `home Glaze.app allowed=geometry,desktop denied=- live=geometry,desktop`, or "No app has asked for anything" when empty; `security apps reset Glaze geometry` resets one right and `security apps reset Glaze` all of them; an unknown right, an app in both folders and an unknown app each exit 1 and reset nothing; no argument grants anything (`security apps allow Glaze geometry` is a usage error, exit 2). An app named with `ESC` or `U+202E` is printed through `safe`.
- [ ] **Step 2: Run** `UT -p tools --test security`. Expected: does not compile.
- [ ] **Step 3: Implement.** Only `security apps` asks for the connection.
- [ ] **Step 4: Run** the same command. Expected: PASS.
- [ ] **Step 5: Commit** `tools: security`.

### Task 11: Remove `app`

**Files:**
- Delete: `fude/src/application.rs` and its `mod` line in `fude/src/lib.rs`, `fude/src/application/install.rs`, the `app` entry in `fude/src/builtins.rs`
- Modify: `docs/invariants.md` (D7f: Fude itself can now only offer a connection to the three programs), `user-std/appd/src/driver/desktop/commands.rs`, `user-std/appd/src/fixture/actions.rs`, `user-std/sumi-shell/src/launcher.rs` and `tests.rs`, `xtask/src/sdk/acceptance.rs`, `xtask/src/sdk/acceptance/{fault,policy}.rs`, `xtask/src/desktop/login.rs`, `xtask/src/shutdown.rs`, `docs/desktop.md`, `apps/Edit/README.md`, `docs/names.md`

- [ ] **Step 1: Write the failing tests.** Shift+Enter in the launcher drafts `open /applications/Edit.app` or `open ~/applications/'My App.app'` (the tilde stays outside the quotes). On the shell's channel, everything except an `Offer` closes it; that decision is a function in `appd::tool`.
- [ ] **Step 2: Run** `UT -p sumi-shell -p appd --lib`. Expected: FAIL.
- [ ] **Step 3: Implement**, moving the small part that takes `app-issuer` into `fude/src/sumi/mod.rs`. The `appd` fixture uses `sumi-apps` directly, and gains a case where an unoffered process is refused.
- [ ] **Step 4: Move the guest checks:**

| Old | New |
| --- | --- |
| `app install`, `sudo fude -c 'app install --system …'` | `cp -r`, `sudo cp -r` |
| `app remove` | `rm -r` |
| `app list`, `app refresh` | `ls`, the launcher, or `appd`'s log |
| `app list --running`, `send`, `actions`, `quit`, `activate` | `tell` |
| `app run`, `app open` | `open` |
| `app permissions`, `app reset` | `security apps`, `security apps reset` |

  Add `x=$(tell Meter add 19 23)`, and `tell` and `security` to the refusal cases of Task 8. List any check that loses coverage, with the reason, in the review evidence.
- [ ] **Step 5:** `git grep -nE '(^|[^a-z_.-])app (list|run|open|send|quit|activate|actions|default|install|remove|info|refresh|permissions|reset)([^a-z_-]|$)'` outside `docs/superpowers` finds no use of the command. Commands typed by guest scripts end in `\n`, which this pattern also finds. What may remain is prose: "app permissions" in `dispd` (`status.rs`, `state/consent.rs`) and `docs/invariants.md`. That is the protected sheet's title. It names what the sheet is about, not a command, so it stays, although the design (§8) lists it among the texts to move.
- [ ] **Step 6: Run** Fude's tests, `cargo test -p xtask`, Step 2's command, then `cargo xtask applications-check`, `editor-check`, the login and shutdown checks that changed, and `docs check` and `docs build`. Expected: PASS.
- [ ] **Step 7: Commit** `Remove the app command`. Part 2 is ready for the owner.
