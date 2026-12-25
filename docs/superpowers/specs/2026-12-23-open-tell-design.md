# `open`, `tell` and `security` instead of `app` (design)

Written 2026-12-23, on main at 5ea70a4f. Status: checked once by a fresh reviewer, and
**approved by the owner on 2026-12-23**, including that all three are programs and that only they
get desktop access from the shell (§3).
**[decided]** is the owner's (design talk of 2026-12-23). **[proposed]** is a call made while
writing, which the approval covers. **[added while building]** is a rule written after the
approval, which does not cover it: these await the owner's word.

**What is built (25 December 2026).** Parts 1 and 2 (§8), so `open`, `tell` and `security`, are
built, have run in a guest, and land on main together. Of part 3,
saving back, only two pieces land with them: the storage operation that replaces a file's contents in
KuraFS, and the request for it in `sumi-proto` with its access level. Nothing uses either yet.
**Still open** in part 3: both file services answering the request, the SDK's document type, and
saving in Edit. Until then an app cannot change the file that it was opened with.

## 1. Intent

`app` is one Fude builtin with four jobs: installing, starting, controlling running apps, and
permissions. Its owner could not tell what it was for. Starting something, talking to something
and reviewing permissions are different things to a person, so each gets its own plain command.
Opening a file also has to behave the same from the shell and from a double-click in Files.

**Goals**

- `app` is gone. `open` starts apps and opens files, `tell` controls running apps, and
  `security` shows and takes back what the user has chosen to trust, starting with the
  permissions of apps. [decided]
- `open notes.txt` needs no type and no app name. [decided]
- One open API serves the command, Files and later other apps. [decided]
- An app may save back to the file it was opened with. [decided]

**Not included**

- Files, Settings, disk images (`.dmg`-like), an app manager, and updates.
- `tell` from script files, other languages, or to programs outside the desktop. That needs its
  own design for who may control what. The name and basic form stay when it comes. [decided]
- A personal file for types no app declares. [proposed]
- Any part of `security` beyond `security apps` (§3 lists what may come), and a Settings page.
- Editing files over 96 KiB in Edit. That limit exists today and stays.

**It has failed if** `open` and Files can choose different apps for one file, if `open` ever runs
a file as a program, or if a failed save can lose the old contents.

## 2. Approaches considered

**Replacing `app`**

| Approach | Trade-off |
| --- | --- |
| **Split now, grow `tell` later** (picked by the owner) | The confusing command goes soon. `tell` starts small. |
| Build the full `tell` first | One change instead of two, but `app` stays until a much larger design is done. |
| Wait for Files and Settings | Least work now, but more checks and docs come to depend on `app`. |

**Reviewing app permissions**

| Approach | Trade-off |
| --- | --- |
| **`security`, with app permissions as its first part** (picked by the owner) | One place for every trust decision, as macOS has in Settings. It starts with a single part. |
| A command of its own, `permissions` | Smallest, but too little for a command, and the name suggests `chmod`. |
| No command until Settings exists | Nothing to build, but a remembered answer could not be seen or undone until then. |

**Finding a file's type**

| Approach | Trade-off |
| --- | --- |
| **Extension first, declared by apps, as on macOS** (picked by the owner) | Predictable, and new types arrive with their app. A wrong extension opens the wrong app. |
| Contents first | Copes with wrong names, but reads every file and cannot tell Markdown from Rust. |
| A type stored on the file (BeOS) | KuraFS has no file attributes yet. |

**Saving back** [proposed: the first]

| Approach | Trade-off |
| --- | --- |
| **A new file request that replaces the whole contents at once** | Old or new contents, never a mix. The app holds only the file. The most work: a new operation in the KuraFS storage library, `sumi-proto`, `kurafsd` and `ramfsd`. |
| Write into the file in place | Works today, but a crash during a save can leave half a file, and it cannot notice another program's change. |
| `appd` keeps the parent folder and publishes for the app | Reuses `PUBLISH`, but every caller must hand over a folder, and every save goes through `appd`. |

## 3. Commands

```sh
open Edit                     # start an app
open notes.txt todo.md        # open files, each in the app for its type
open -a Edit notes.txt        # this app, this time
open -a Edit --always x.rs    # this app for this type from now on
open --ask x.rs               # forget the choice for this type and choose again
open --read-only notes.txt    # the app cannot change the file
open /applications/Edit.app   # start exactly this copy

tell                          # running apps, and their number when one runs twice
tell Edit                     # what Edit can do
tell Edit quit
tell Player set-volume 60
tell --instance 3 Edit quit

security                      # what it can show, with a short summary of each
security apps                 # what each app may do, as `app permissions` today
security apps reset Glaze geometry
```

**`open`** [proposed unless noted]

- A word that names an existing file or folder, or contains `/`, is a path. Any other word is an
  app. `-a` always means an app, so `open -a Edit` works beside a file called `Edit`.
- An app's name works with or without `.app`. If both applications folders have it, `open` lists
  the two paths and starts neither.
- A bundle outside the two applications folders is refused, with the reason. So is a bundle that
  cannot be used, with what is wrong with it, as `app list` shows today.
- An app that may run more than once gets a new instance for each opened file. Others are reused.
- `open FOLDER` says that nothing opens folders yet. Files takes that over: the desktop design
  (§8.13) already has `open .` open Files.
- With several files, each is tried. The exit status is 1 if any failed.
- When there is a choice to make, `open` on a terminal lists the apps by number, asks, and
  remembers the answer. Without a terminal it lists them, opens nothing and fails.
- The path as it is written says which folder is meant, also if one of the two folders is a link to
  the other. If that does not decide and both are the same folder, the app is refused, and the
  message asks for a path that begins with the one that is meant. This also holds for `security apps
  reset`. [added while building]
- `--ask` takes exactly one file, and its word is always a file. With a second file of the same
  type, the second question would forget the answer to the first. More than one is a usage error
  (exit status 2), before anything is sent. [added while building]
- A program is never run. `open build.sh` opens the script as text.

**`tell`** covers today's `send`, `actions`, `quit`, `activate` and `list --running`. Values are
typed as they are for `app send`. `quit` and `activate` work on every app, so a manifest may not
declare actions with those names. `--instance` picks the running app by its number alone, so it also
works when both applications folders hold an app of that name. [proposed]

- An app's name beside `--instance` must be the name of that app, or nothing is sent. [added while
  building]
- A request goes to the app as it runs, also if its bundle was replaced or removed since it started.
  The request neither reads nor registers the bundle, so it changes no permission. The replacement
  itself still does (§7), as soon as `appd` reads the folders again. [added while building]
- The running apps are read by number, so none is missed when another one ends meanwhile. [added
  while building]
- When two copies of an app run, their rows have the number and the path. The system's terminal has
  only its number, because its bundle is not in `/applications`. [added while building]
- Ctrl+C takes back a request that the app does not have yet. An app that has it goes on. [added
  while building]
- A result is one line on standard output. A new line or a control character in a text is written
  out, as `\n` or `\u{1b}`. [added while building]
- `tell` cannot pass on a document, so it refuses an action that takes or gives one. [added while
  building]

**`security`** has one rule: it only shows and changes what the user trusts. Passwords and accounts
stay with `passwd` and `useradd`, and file permissions with `chmod`. This design builds only
`security apps`, which does what `app permissions` and `app reset` do. [decided]

It never grants anything. Rights are still given only on the protected sheet. Possible later parts,
each with its own design: the authorities `https` trusts (`certs`), admin approvals that are still
remembered (`approvals`), which scripts may control which apps (`scripts`), and the keyring
(`keys`). Settings would get a Privacy & Security page with the same parts. That page is not in the
desktop design's list (§8.10) and needs adding there when Settings is designed. [proposed]

- `security apps` shows only apps with a right that is allowed, denied or live. A row ends in three
  fields without spaces, so a script can split it from the right although an app's name can have
  spaces. [added while building]
- `security apps reset Glaze`, without a right, resets all three. [added while building]
- An app that is in both folders is refused with both paths, also if only one of them has a right.
  The path of one picks it, by the rule that `open -a` has. [added while building]
- A reset also ends the right of a running app, at once. Resetting a right that nobody decided about
  succeeds. If the app was replaced after `security` looked and the desktop has read the folders
  since, nothing is reset. [added while building]
- The apps are read by folder and name, so none is missed when another one goes meanwhile. [added
  while building]
- The list holds the apps that the desktop knows. A bundle that was only just copied, or that is
  broken, may not be in it yet. [added while building]
- A reset between a replacement and the next reading of the folders forgets the old copy's answer. It
  never touches the new one. [added while building]
- If a decision cannot be stored, no app has any of these rights until the next login. If the stored
  list itself cannot be read, a login does not help. [added while building]

**Gone without a replacement:** `install`, `remove`, `info`, `list` and `refresh`. `cp -r`,
`rm -r` and `ls` do those jobs. [decided] There is no `app` alias. [proposed]

**All three are programs in `/bin`, not Fude builtins.** [decided] `app` was a builtin because only
the shell in a Suzuri window can reach the desktop, and it keeps that connection to itself. That
stays the source of the right, and the shell passes on a small part of it: [proposed]

- When the shell in a Suzuri window starts one of the three from `/bin`, it gives that process a
  connection of its own to `appd`. Fude already does this for drawing: each program it starts gets
  a separate `direct` channel, which the desktop ties to that process.
- That is all the shell can do on its own connection. `appd` closes it if it gets anything but such an
  offer. [added while building]
- `appd` accepts the connection only from the system's own copy of the program, recognised by its
  code as `privd` recognises who is asking. The connection ends with the process.
- No other program gets one. A program that starts `tell` itself gets a `tell` without access, so
  it cannot control apps through it. Neither does a command narrowed with `only`.
- Without a connection, each says that it was not started from a desktop shell, and fails. So for
  now they do not work from a text console, a separate script or `sudo`. Giving scripts access is
  the later work on `tell`.
- A later part of `security` that is not about desktop apps needs no such connection, and can then
  work on a console and with `sudo`.

## 4. Types

An app states what it opens, and may define types, in its `app.toml`: [decided]

```toml
[files]
accepts = ["image/png", "application/x-sketch"]

[types."application/x-sketch"]
name = "Sketch drawing"
extensions = ["sketch"]

[types."text/x-rust"]
name = "Rust source"
extensions = ["rs"]
kind_of = "text/plain"
```

- **The system's table** ships in the sealed `/sys` in the same `[types]` format. It covers common
  text, source, image, audio, archive and document types.
- **There is no registry to write to.** `appd` builds the list from the system table and the
  bundles in the two applications folders. Copying an app in adds its types; deleting it removes
  them. [decided]
- **An app cannot redefine a type or claim an extension the system table has**, nor a longer form
  of one: with `txt` in the table, no app can claim `notes.txt`. Such an entry is
  ignored, and the app still works. [decided for the rule, proposed for the handling] A longer form
  of another app's extension was refused too in the approved text. It is allowed now.
  [added while building]
- **Each app speaks only for itself.** Its definitions are never merged with another app's, so an
  app can add an answer but cannot change or remove one. This replaces the approved rule for two
  apps that define one new type: "their extensions are combined", with the parent from one of them.
  [added while building]
- `kind_of` names one parent. A loop or a chain longer than 8 is ignored from that point. [proposed]
  The parent is looked up in the system's table and then in the same manifest. Another app's type
  can be a parent, but the chain ends there. [added while building]
- A type that several apps define is shown under the name given in `/applications`, before one in
  `~/applications`, then by app ID. [proposed] The name is only for display. [added while building]
- Declaring a type gives an app no access to anything. [decided]

**Working out a file's type**, always in `appd`:

1. The extension, ignoring case, longest match first (`tar.gz` before `gz`). A leading dot does
   not start an extension. [proposed] For extensions only apps define, each app answers with its own
   longest match and what it says that type is a kind of. All the answers count.
   [added while building]
2. If that finds nothing, the first 4 KiB: known signatures (PNG, JPEG, PDF, ELF, archives), then
   `text/plain` for valid UTF-8 without zero bytes. An empty file is text.
3. Otherwise the type is unknown, and `open` says so and suggests `-a`.

**Choosing the app**, first match wins:

1. `-a`. The app must accept the type or one of its parents. For an unknown type any app that
   opens files may be named.
2. The user's choice for the type, then for its parents from near to far.
3. The apps that accept the type, then its parents from near to far. One app: use it. Several at
   the same distance: ask.

The terminal opens no files. An app in a bundle with the terminal's name, `Suzuri.app`, is never
offered or used for one, in either folder and whatever it accepts. [added while building]

So a newly installed Rust editor opens `.rs` files if the user never chose an app for them or for
plain text. If they chose Edit for plain text, Edit stays. Installing never overrides a choice.
[decided] In exact terms, for a file whose extension is already defined and that a choice opens:
after any app is added, it opens in an app the user chose for it, or `open` asks, with the apps the
user chose first and the earlier one among them. The exception is an older, more exact choice that
applies again, for example because its app was copied back: it takes over from the earlier one. An app
that is the first to define an extension does give those files a type of their own. It then also
wins over `--always` on such a file, whose type had come from its contents. [added while building]

An answer for a file with an extension that only apps define also settles what that extension means.
So after `--always`, that app opens the file without a question, whatever is added or copied back
later. What the promise does not cover is a change to the app that defines the type. If that app is
deleted, or an update of it no longer calls the type a kind of what the chosen app opens, the
choice no longer applies, and the rules above decide as if it had not been made.
[added while building]

If two apps claim one new extension for different types, the apps for both are offered together.
[proposed] The same goes for types that come from different endings of the name, such as `sketch` in
one app and `old.sketch` in another. [added while building]

The answer remembers two things: which type the extension means, and the app for that type.
`--always` writes both and `--ask` clears both. [proposed]

What `--ask` clears, in exact terms: [added while building]

- Both answers for every ending of the file's name, so asking again about `x.notes.sketch` also
  forgets the answer for `sketch`. Also the apps for every other type that the file can have now.
- If the user is asked, that happens before the question. If an app is used without a question, it
  happens once the app has taken the file. A request that is refused, fails or ends without a clear
  answer clears nothing.
- If another request stores an answer for one of these types while an `--ask` is still under way, the
  `--ask` clears that answer too once it succeeds: the last request wins.

What the extension means counts only while the app chosen for that type is there and accepts it or
one of its parents. [added while building]

`--ask` always asks when more than one app accepts the type or one of its parents, even if a choice
for a parent, or a nearer app, would otherwise decide. [proposed]

**Remembered choices** name the app's ID and its place (which applications folder, which bundle
name), so an update keeps them. [decided] A choice whose app is missing, has another ID there or
no longer accepts the type is skipped, not deleted. The old table, which names one exact version,
is dropped rather than converted. [proposed]

## 5. The open API

```
open notes.txt  ─┐
double-click    ─┼─► shared library ─► appd: type → app → start it or reuse it
another app     ─┘
```

- The library is what `open` uses. Files uses it as it is, so nothing is decided in Fude.
- A caller sends the opened file, its name without the folder, whether it is read-only, and
  optionally an app. It never sends a path. The name picks the type and labels the tab, and it is
  only a hint: a false one can only choose a different app. Control characters in it are replaced
  before an app sees it.
- The answer is one of: opened, these apps can open it, nothing opens this type, unknown type,
  refused, or the outcome is unknown. A caller can show each properly. An unknown outcome is not
  retried, as today.
- A file that cannot be read is an error with the reason, and nothing starts. [added while building]
- A file whose service cannot limit the access to it (§6) is refused. [added while building]
- An app whose manifest names an icon needs it only when a new process would start (§7). An app that
  runs only once at a time, and runs already, still takes files if its icon is gone. An app that may
  run several times gets a new process for each file, and that needs the icon. `tell` reaches any
  copy that runs. [added while building]
- A caller can only pass on access it already has. [proposed]
- `appd` reads the file away from its main loop and within a deadline, because a caller controls
  what is behind the connection.
- **Who may call:** `open`, when Suzuri's shell started it (§3). Files gets its own connection when it is built. Ordinary
  apps get none until a later design gives them a permission for it. [proposed]

## 6. Saving back

- The caller opens the file for writing if the user may write it, and otherwise for reading.
  `--read-only` always opens it for reading. The app is told which it got.
- `appd` limits the connection to that one file before passing it on. The app never gets the folder
  or the path, and cannot rename or delete the file or change its mode.
- The app can read the file and replace its contents, but not write into it or cut it short. That
  makes the rules below hold for every app, not only careful ones. It needs a new level beside
  `Data` and `ReadOnly` in `CONFINE`. Apps that must edit large files in place come later. [proposed]
- **New request: replace contents.** It carries the version the app last read and the new bytes.
  If the file still has that version, its contents change in one step; otherwise nothing changes
  and the app is told. The file keeps its identity, name, owner and mode. The size limit is that of
  `PUBLISH` (96 KiB), so a save can take several messages.
- A file that was deleted, or replaced by a new one under its name, is refused. The app must not
  report success for a save nobody can find.
- `kurafsd` and `ramfsd` implement it, for `/home` and `/tmp`. Where a file service does not, the
  file is read-only for the app.
- **In Edit:** the tab shows the real name, and Save writes to the file. After a conflict or a
  refusal the text stays in the tab as unsaved, with the reason and Save As. After an unknown
  outcome Edit reads the file again before it says whether the save worked. Read-only files keep
  today's behaviour, where Save makes a private copy.
- **Opening a file that already has a tab** shows that tab and gives it the new access, so a file
  first opened with `--read-only` becomes writable after a normal `open`. A tab without unsaved
  changes reloads the file. One with unsaved changes keeps them, and says so if the file changed.
  [proposed]
- A file picked with Super+O gets the same treatment, because the user chose it just as
  deliberately. [proposed]
- The access lasts while the app has the file open. It is not kept across a logout or restart.

The risk the owner accepted: an app can damage the file it was opened with, but nothing else.

## 7. Constraints

- **Invariants.** D7f keeps "a selected file carries no parent", and gains that it may be writable
  when the user opened it so. D7h says the protected picker controls publication even for an
  authorised Save. That needs an amendment: a save to a file opened for writing needs no picker,
  while saving anywhere else still does. D7f also says that only an authorised Fude can issue user
  actions. That becomes: an authorised Fude, or one of the three system programs it started and
  connected (§3). The owner's approval of this design covers all three changes.
- **Copying must be enough to install.** After `cp -r Edit.app ~/applications` from `/home` or
  `/tmp`, the launcher and `open` find the app without a refresh. `appd` hears of a change in the
  folder, such as the start of a copy, but not of one inside a bundle. So each opening of the
  launcher asks for a new list, and one that is already open shows such a change at the next opening.
  Its window takes text at once, but shows no app before that list is there. Enter before then
  closes the launcher and starts nothing, as before. [added while building] Two things change for it:
  - `~/applications` always exists, for old accounts too. Before this branch only `app install`
    created it, and without it `cp` would turn the bundle itself into `~/applications`.
  - An app does not start until the icon its manifest names is there. An app started in the middle
    of a copy can still miss other resources. Starting it again after the copy puts that right.
    Files will copy under a temporary name and rename, which closes the gap. [proposed]
- **Replacing contents is new to KuraFS.** Writing and changing the size are separate steps today,
  and running out of space between them can store a mixture. `PUBLISH` makes a new file with new
  permissions. This needs one operation in the storage library, with its own crash tests.
- `appd` handles an open in one uninterrupted step today. Reading the file elsewhere splits it, so
  the lock state, the caller and the app are checked again before the start.
- Updating an app still forgets its permissions. That belongs to the talk on updates.
- Every part touches shared interfaces or permissions, so each needs the Full review tier.
- Other branches are changing `kurafsd`, `appd` and Fude's builtins. Check them before starting.

## 8. Parts and checks

Three parts, each landing on its own:

1. **Types and `open`:** the `[types]` format, the system table, type and app selection, remembered
   choices, the shared library, the connection the shell gives its three programs, and `open`.
2. **`tell` and `security apps`, and `app` removed:** move the launcher's Shift+Enter draft, the text
   in `dispd`, the desktop checks in `xtask` and the docs. Delete Fude's installer.
3. **Saving back:** the new request, both file services, the SDK's document type, and Edit.

What must be shown to work, beyond host tests of the rules above. **Shown** means in a guest, by
`cargo xtask open-check`. What concerns saving belongs to part 3 and has not run in a guest.

- **Shown.** Open by extension, by contents and by parent type; choose once and be remembered;
  keep the choice after the app is replaced with a newer build.
- In a guest: edit a file in `~` with `open`, save, and read the change back with `cat`; its mode and
  owner are unchanged. Repeat for a file in `/tmp`, a file the user cannot write, and `--read-only`.
- A save after another program changed, deleted or replaced the file does not overwrite anything.
- A crash at any point of a save leaves the old or the new contents.
- **Shown.** `open`, `tell` and `security` work when typed in Suzuri. Started by another program,
  through `only`, or as a copy outside `/bin`, they get no connection and change nothing.
- **Shown.** An app opened with one file cannot reach its folder or any other file. Until part 3 it
  cannot change the file either.
- No desktop check loses coverage without a stated reason. Starting, scripting and permission checks
  move to the new commands. Refresh, listing and removal checks move to the launcher, `ls`, `rm` or
  `appd`'s log. The check that a remembered choice stops working after the app changes is reversed
  on purpose (§4).

## 9. Left to the builder

Message encodings, crate names and where the shared library lives, the format of the choices file,
the exact system table, wording of messages, and how the parts are cut into tasks.
