# Saving Back to an Opened File Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An app can save to the one file it was opened with, and a failed save never loses the old contents.

**Architecture:** A new file request, `REPLACE`, swaps a file's whole contents in one step if the file still has the version the app read. KuraFS gets one storage operation for it, and `ramfsd` the same for `/tmp`. `appd` limits the connection to reading and replacing before an app gets it.

**Tech Stack:** Rust; `sumi-kurafs`, `sumi-kurafs-serve`, `sumi-ramfs`, `sumi-proto`, `kurafsd`, `ramfsd`, `appd`, the `sumi` SDK, Kami, Edit.

**Spec:** `docs/superpowers/specs/2026-12-23-open-tell-design.md`, section 6. Needs Tasks 1–8 of `2026-12-23-open-tell-security.md`.

## Global Constraints

- The commit, test, xtask and account rules of `2026-12-23-open-tell-security.md` apply. Every task is **Full** tier.
- `kurafsd`'s `conn.rs`, `ramfsd` and `appd`'s `files.rs` and `picker.rs` have no tests on the Mac. Decisions go into modules that build there; the rest is checked in the guest (Task 7).
- The size limit is `dir::publish::LIMIT`, 96 KiB. The on-disk format does not change.
- The file keeps its identity, name, owner and mode.
- An app gets no folder and no path, and cannot write in place, cut, rename, delete or change the mode.
- An unknown outcome is never repeated blindly and never reported as saved.
- Access is not kept across a logout or restart.

## Review Focus

1. Saving twice without reopening: the second save must not see the first as someone else's change (Task 4).
2. A full disk during a save: the old contents stay, and the text stays unsaved in the tab (Tasks 1 and 6).
3. Saving an empty file, and one of exactly 96 KiB (Tasks 1 and 3).
4. The file was renamed while open: the save goes to the renamed file, without a conflict (Task 3).
5. The file service restarted while the file was open: the save is refused, and the text and Save As remain (Task 6).

---

### Task 1: Replace a file's contents in KuraFS

**Files:**
- Modify: `crates/sumi-kurafs/src/data.rs`
- Test: `crates/sumi-kurafs/src/tests/data.rs`, `crates/sumi-kurafs/src/tests/cut.rs`

**Interfaces:**
- Produces: `pub fn replace_contents(&mut self, vol: VolId, obj: ObjId, data: &[u8], now_ns: u64) -> Result<(), Error>` on `Pool<D>`.

- [ ] **Step 1: Write the failing tests.**
  - `replacing_changes_everything_but_who_and_what_the_file_is`: from each of an empty, a 100-byte (inline), a 5000-byte, a 128 KiB and a 3 MiB file, to each of 0, 1, `INLINE_MAX`, `INLINE_MAX + 1`, 4096, 4097 and 96 KiB bytes. The contents equal the new bytes before and after `commit` and after a reopen; object ID, owner, mode and `nlink` are equal; `mtime` and `ctime` are `now_ns`; `data_gen` grew by 1; the check is clean. Do each case also with uncommitted changes in the file.
  - `replacing_leaves_snapshots_and_clones_alone`: both still read the old bytes.
  - `a_replacement_that_does_not_fit_changes_nothing`: with the volume at its quota, and with the pool full, the result is `NoSpace` and the contents, size, times and `data_gen` are the old ones.
  - `replacing_the_same_file_forever_uses_no_more_space`: 500 replacements with a commit each; free space at the end equals that after the tenth.
  - `a_folder_is_refused`: `IsDir`.
  - In `cut.rs`, `a_cut_during_a_replacement_leaves_old_or_new`: a pool with a committed 40 KiB file; replace it with 70 KiB and commit; for every write count `k` up to the end and 4 seeds, reopen the cut disk. The contents are exactly the old or exactly the new bytes, and `whole` holds. Repeat for 70 KiB to 100 bytes.
- [ ] **Step 2: Run** `cargo test -p sumi-kurafs replac`. Expected: does not compile.
- [ ] **Step 3: Implement** as one staged change, never `set_size` followed by `write`: `stage_inline`, then a single `apply` with `cut = Some(0)` and `data = Some((0, data))`. `apply` drops all old pages before it puts the new ones, so the reservation must count the new pages (`data.len().div_ceil(PAGE)`) itself, both as data blocks and in the metadata part (`Need::call`); `need` with a cut at 0 counts none. Releases come from `retirement_need(vol, obj, 0)` plus `staged_releases`. Reserve with `Purpose::Normal`, after `admit`.
- [ ] **Step 4: Run** `cargo test -p sumi-kurafs`. Expected: PASS.
- [ ] **Step 5: Commit** `sumi-kurafs: replace a file's contents in one step`.

### Task 2: The request, and a level that allows only it

**Files:**
- Create: `crates/sumi-proto/src/file/replace.rs`
- Modify: `crates/sumi-proto/src/file.rs`, `crates/sumi-proto/src/dir/confine.rs`

**Interfaces:**
- Produces:

```rust
pub const REPLACE: u32 = 0x1A;                         // 0x19 is CLONE_SOURCE
pub struct Replace<'a> { pub prior: dir::publish::Prior<'a>, pub bytes: &'a [u8] }
pub struct ReplaceReply { pub mtime_ns: u64 }          // the new version's time
pub const MAX_REQUEST: usize = dir::publish::MAX_REQUEST;
// dir::Access gains `Replace`, sent as 3
```

- A request over `MSG_MAX_BYTES` travels as `dir::publish::Part` messages on the file's own connection. The last answer is the `ReplaceReply`.
- Answers: `BUSY` for another version, `NOT_FOUND` for a deleted file, `ACCESS_DENIED` for a connection not opened for writing, `NO_SPACE`, and `IO` for an unknown outcome.

- [ ] **Step 1: Write the failing tests.** The codec: round-trip at 0 bytes and at `LIMIT` for both versions; every cut length, `LIMIT + 1`, `file == 0` and `service == 0` are refused. The level:

```rust
#[test]
fn a_replace_connection_reads_and_replaces_only() {
    let mut a = Access::Normal;
    assert_eq!(narrow(&mut a, Access::Replace), Some(OK));
    for op in [file::STAT, file::READ, file::REPLACE, publish::STAGE] {
        assert_eq!(a.intercept(Header::new(op), &[], 0), None);
    }
    for op in [file::WRITE, file::SET_SIZE, file::SET_TIMES, file::SYNC, SET_MODE, RENAME, UNLINK, MKDIR,
        READ_DIR, publish::PUBLISH, file::GET_SNAPSHOT, file::GET_SLICE, file::GET_VMO, 0xff] {
        assert_eq!(a.intercept(Header::new(op), &[], 0), Some(DENIED));
    }
    assert_eq!(a.child(0), Err(DENIED));
    assert_eq!(narrow(&mut a, Access::Data), Some(DENIED));
    assert_eq!(narrow(&mut a, Access::ReadOnly), Some(OK));      // may still be narrowed
    assert_eq!(narrow(&mut a, Access::Replace), Some(DENIED));   // never widened
}
```

  `Data` allows `REPLACE`; `ReadOnly` refuses it. A `Publish` assembled from parts is checked against the level again, as `PUBLISH`, so a folder limited to `Replace` cannot publish a large file that way.
- [ ] **Step 2: Run** `cargo test -p sumi-proto`. Expected: FAIL.
- [ ] **Step 3: Implement**, then run it again. Expected: PASS.
- [ ] **Step 4: Commit** `sumi-proto: replace a file's contents`.

### Task 3: Both file services

**Files:**
- Modify: `crates/sumi-kurafs-serve/src/tree.rs`, `user-std/kurafsd/src/conn.rs`, `crates/sumi-ramfs/src/lib.rs`, `user-std/ramfsd/src/main.rs`
- Create: `crates/sumi-proto/src/file/transfer.rs`: the table of unfinished transfers (at most two, five seconds between parts) that `kurafsd` keeps in `conn.rs` today, moved here so both services use it and it can be tested
- Test: `crates/sumi-kurafs-serve/src/tests/tree.rs`, `sumi-ramfs`'s tests, `transfer.rs`

**Interfaces:**
- Consumes: Tasks 1 and 2.
- Produces: `pub fn replace(&mut self, node: Node, q: Replace<'_>, now: u64) -> Result<ReplaceReply, Status>` on the KuraFS `Fs`; the same with `ino: Ino` on the ramfs `Fs`.

- [ ] **Step 1: Write the failing tests**, the same for both file systems:

| Test | Expected |
| --- | --- |
| the version read is still there | new contents; `mtime_ns` in the answer equals a following `STAT`; mode, owner and `file_id` unchanged |
| other bytes with the same time, or other time, size, `file_id` or `service_id` | `BUSY`, nothing changed |
| the file was deleted, or another file renamed over it | `NOT_FOUND`; the new file is untouched |
| the file was renamed | succeeds, and the new name reads the new contents |
| empty contents, and exactly 96 KiB | succeed |
| no room | `NO_SPACE`, old contents |
| a sealed file, a snapshot | refused, nothing changed |

  On the KuraFS `Fs`, a watcher of the folder sees one change (`/tmp` has no watches). In `transfer.rs`: 96 KiB in parts works; a part out of order drops the transfer; a third unfinished transfer gets `BUSY`; one left for five seconds is dropped; any other request on the connection drops its transfer.
  Only the guest shows these, in Task 7: a connection opened without `WRITE` gets `ACCESS_DENIED`, and on KuraFS a save that was answered survives a power cut right after it. A failing sync (`IO`) is read from the code only, because no guest check can make the disk fail there.
- [ ] **Step 2: Run** `cargo test -p sumi-kurafs-serve replace`, `cargo test -p sumi-ramfs replace`, `cargo test -p sumi-proto transfer`. Expected: FAIL.
- [ ] **Step 3: Implement.** Compare as `Fs::publish` does. `kurafsd` goes through `with_room` and then `sync`. Both services probe the heap for `REPLACE` and `STAGE` on file connections, so a full heap answers `NO_SPACE` and never ends the service. On a file connection the assembled parts are a `Replace`, on a folder a `Publish`. `ramfsd` has no transfers in parts today and gains them for files only. `ramfs` allocates all new pages before it changes the file. Every other file service keeps answering "unsupported".
- [ ] **Step 4: Run** the same commands plus `UT -p kurafsd`, and build both services for Sumi. Expected: PASS.
- [ ] **Step 5: Commit** `kurafsd, ramfsd: replace a file's contents`.

### Task 4: Documents that save to the opened file

**Files:**
- Create: `user-std/sumi/src/document/opened.rs`
- Modify: `user-std/sumi/src/document.rs`, `document/selected.rs`, `user-std/kami/src/runtime.rs`, `user-std/kami/src/document.rs`

**Interfaces:**
- Produces:

```rust
pub trait Contents: Send + Sync {                       // the file connection, or a test's fake
    fn stat(&self) -> Result<StatReply>;
    fn read(&self, len: usize) -> Result<Vec<u8>>;
    fn replace(&self, prior: Prior<'_>, bytes: &[u8]) -> Result<u64>;    // the new mtime_ns
}
pub enum File { Selected(Selected), Opened(Opened), Private(PrivateFile) }
impl Opened { pub fn new(link: Arc<dyn Contents>, name: &str) -> Result<Self>; }
impl Document<File> {
    pub fn is_opened(&self) -> bool;
    /// After Error::Uncertain: did the save work?
    pub fn settle(&mut self, sent: &[u8]) -> Result<Settled>;
}
pub enum Settled { Saved, NotSaved, Changed }
// Kami's on_document handler receives File instead of Selected.
// kami::DocumentApp: pub fn refresh(&mut self, id: DocumentId, file: Document<H>) -> Result<Refreshed>;
pub enum Refreshed { Reloaded, Kept, KeptButChanged }
```

- [ ] **Step 1: Write the failing tests** with a fake `Contents`: open, save, save again, and read back; a change between read and save is `Conflict` and leaves `version()` alone; `NOT_FOUND` becomes `Stale`; more than 96 KiB is `TooLarge` before anything is sent; `settle` gives `Saved`, `NotSaved` and `Changed` for the sent bytes, the old version and anything else, and after `NotSaved` a save works again; a further save after `Uncertain` without `settle` is `Uncertain`; `bookmark()` of an opened file is `Denied`. In Kami: `refresh` reloads a clean tab, keeps a dirty one, and reports a dirty one whose file changed. In all three the new access replaces the old. **For a dirty tab the version stays the one its text came from**, so after `KeptButChanged` a save is `Conflict` and the other program's contents survive. While a save is running, `refresh` is `Busy` and the new access is not lost: Edit applies it when the save ends. A tab whose last save is `Uncertain` keeps the bytes it sent. `refresh` compares them with the freshly read document, which the worker already loaded, and reads nothing itself.
- [ ] **Step 2: Run** `UT -p sumi -p kami --lib document`. Expected: FAIL.
- [ ] **Step 3: Implement.** The version after a save is built from the sent bytes and the returned time, not from a new `STAT`. `private_snapshot` carries an `Opened` file to the writer thread through its `Arc`. A delivery with `writable: false` stays `Selected`.
- [ ] **Step 4: Run** the same command. Expected: PASS.
- [ ] **Step 5: Commit** `sumi: save to the file that was opened`.

### Task 5: Hand apps a writable file

**Files:**
- Modify: `user-std/sumi-exchange/src/open.rs`, `user-std/sumi-apps/src/lib.rs`, `user-std/tools/src/open.rs`, `user-std/appd/src/driver/open.rs`, `user-std/appd/src/driver/launch.rs`, `user-std/appd/src/files.rs`, `user-std/appd/src/picker.rs`
- Create: `user-std/appd/src/level.rs`

**Interfaces:**
- `Request::File` and `sumi_apps::File` gain `writable: bool`. `files::limit(h: Handle, writable: bool, until: u64) -> Result<bool, Error>` returns what the app really gets. Its order of attempts is `level::settle(writable: bool, ask: impl FnMut(Access) -> Result<(), Status>) -> Option<bool>`, which builds on the Mac.

- [ ] **Step 1: Write the failing tests.** `open` opens for writing first and falls back to reading when that is refused; `--read-only` never asks for writing. `level::settle` asks for `Access::Replace`; when the service does not know it, it asks for `ReadOnly` and returns false; when both fail, nothing is delivered. The picker's Open uses the same function. Nothing after `limit` limits the file again, so a delivered writable file still accepts `REPLACE` (checked in the guest).
- [ ] **Step 2: Run** `UT -p tools --test open` and `UT -p appd --lib`. Expected: FAIL.
- [ ] **Step 3: Implement.** Opening for writing must not create, cut or touch the file. `Document.writable` in the delivery is `limit`'s answer, never the caller's claim.
- [ ] **Step 4: Run** the same commands. Expected: PASS.
- [ ] **Step 5: Commit** `appd: an opened file can be saved`.

### Task 6: Edit

**Files:**
- Modify: `apps/Edit/src/workspace.rs`, `apps/Edit/src/workspace/io.rs`, `apps/Edit/src/main.rs`
- Test: `apps/Edit/src/tests.rs`

- [ ] **Step 1: Write the failing tests:**

| Situation | Expected |
| --- | --- |
| Save on an opened file | writes to it; the tab is clean; no picker and no private copy |
| Save twice | both succeed |
| conflict, refusal, no space, deleted file, lost connection | the text stays, the tab is unsaved, the status names the reason, Save As is offered |
| unknown outcome | Edit reads again: "Saved", or "Not saved", or the conflict message |
| a read-only file | as today: Save makes a private copy |
| the same file opened again, tab clean | same tab, reloaded, now writable if the new access is |
| the same file opened again, tab unsaved | text kept; "The file changed" only if it did, and then Save is refused as a conflict |
| the same file opened again during a save | the new access is used once the save has ended |
| closing with unsaved text, choosing Save, and the save fails | the tab stays open |

- [ ] **Step 2: Run** `cargo test --manifest-path apps/Edit/Cargo.toml`. Expected: FAIL.
- [ ] **Step 3: Implement.** Saves and the read after an unknown outcome run in the existing worker, never on the drawing thread.
- [ ] **Step 4: Run** it again. Expected: PASS.
- [ ] **Step 5: Commit** `Edit: save to the opened file`.

### Task 7: Prove it in a guest, and document it

**Files:**
- Modify: `xtask/src/sdk/acceptance.rs`, `docs/invariants.md` (D7f, D7h), `docs/desktop.md`, `apps/Edit/README.md`, plus what the documentation assessment finds

- [ ] **Step 1:** Add to the editor check, for a file in `~` and one in `/tmp`: `open`, edit, save, then `cat` shows the change and `ls -l` the same owner and mode. Then: a file the user cannot write and `--read-only` stay unchanged; a file changed, deleted or replaced by the shell while open is not overwritten; a file picked with Super+O can be saved; after stopping QEMU without a shutdown right after "Saved", the next boot shows the saved contents; a file opened without write access refuses `REPLACE`. A test app that tries `WRITE`, `SET_SIZE`, `SET_MODE`, rename, delete and the parent folder is refused each time, and so is `REPLACE` on a file it was given read-only.
- [ ] **Step 2: Run** `cargo xtask editor-check` and `cargo xtask applications-check`. Expected: PASS.
- [ ] **Step 3:** Update the invariants. D7f: a selected file carries no parent, and may be replaceable when the user opened it so. D7h: a save to a file opened for writing needs no picker, and saving anywhere else still does. Name the tests that check each. Run `cargo xtask docs check` and `cargo xtask docs build`. Expected: PASS.
- [ ] **Step 4: Commit** `Check and document saving to an opened file`.
