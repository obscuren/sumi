# Applications

An app is a folder whose name ends in `.app`. It holds a program, an `app.toml`
that describes it, and its icon and other files. Copying the folder to
`~/applications` or `/applications` installs it.

Three commands work with apps:

- **`open`** opens a file in the app for its type, or starts an app.
- **`tell`** lists the running apps and tells one of them to do something.
- **`security`** shows what each app may do and takes a permission back.

They ask `appd`, the program that runs the apps of one desktop session. `appd`
answers them only when they are typed in Suzuri, the terminal of the desktop.

The system's file types are in `user-std/appd/data/types.toml`. Apps add their
own in `app.toml`.

## Reading paths

Start with the page for your role. All pages were checked against the code. Much of
what the users' pages describe was also tried in test builds of Sumi, but not every
command and message. The developers' page says at its end what was tried.

<!-- sumi:topics:start -->

- users · [Install, replace or remove an app](../../users/applications/install-apps.md) (current)
- users · [Open files and start apps](../../users/applications/open-files.md) (current)
- users · [Control a running app](../../users/applications/control-apps.md) (current)
- users · [See and take back what apps may do](../../users/applications/app-permissions.md) (current)
- developers · [Open files in your app](../../developers/applications/file-types.md) (current)

<!-- sumi:topics:end -->

The pages about bundles as a whole and about how `appd` starts an app are not
written yet. Until then, use
[the desktop guide](../../desktop.md#build-a-rust-application-from-the-host).

## Contracts and evidence

The standing rules are in [the invariants](../../invariants.md). The paths are in
the [file hierarchy](../../hierarchy.md).

Approved decisions are in the
[open and tell design](../../superpowers/specs/2026-12-23-open-tell-design.md) and
the [desktop design](../../superpowers/specs/2026-12-16-sumi-phase9-11-desktop-design.md).
