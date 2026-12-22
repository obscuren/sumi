//! Narrowing: giving a command only what is listed (Fude spec §3).
//!
//! - `only <what> -- <command>` gives the command exactly the listed folders,
//!   the network (`net`) and, always, the terminal it runs in.
//! - `profile NAME = <what>` names a set, used as `only @NAME -- …`.
//! - `always CMD… = <what>` narrows every run of those commands.
//! - `reach <command>` shows what a command would get.
//!
//! On the host nothing can be enforced: macOS processes reach whatever the
//! account can. Fude says so every time narrowing would apply, records what the
//! command would have got, and runs it normally. On Sumi it is enforced (plan 7e
//! Task 4): the launcher asks `nsd` for a view of the shell's own that keeps only
//! [`Narrowing::keeps`] and gives it to the program as its `ns`, beside its terminal
//! and standard streams. The view keeps:
//! - the folders and files named. `only` and a rule look first, and refuse the start naming
//!   one that is not there. One that gets past them (gone since, or named by an [`ONLY_VAR`]
//!   set by hand) is `nsd`'s to refuse if no service's mount holds it; inside a mount, which
//!   `nsd` never looks into, the program starts and finds nothing there;
//! - [`ALWAYS_KEPT`], each if the shell's own view has it ([`ShellView`]): a desktop
//!   terminal's has no `/boot`;
//! - with `net`, [`NETWORK`] (sockets, names and certificates), each if the shell's own view has
//!   it. In a session without the network the command runs without it, and Fude says so
//!   ([`NO_NETWORK`]). Without `net` none is kept, unless a folder named covers it.
//!
//! `net` never adds `/svc/privilege`, which is where a program asks for a listen grant or
//! to change network settings. So under `only net` a listener outside loopback (`nc -l`)
//! and any change to the network stay refused.
//!
//! A shell that cannot read its own view starts nothing narrowed: it never guesses what to
//! keep.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The variable carrying an explicit `only` to the launcher (stripped before launch).
pub const ONLY_VAR: &str = "__FUDE_ONLY";

/// The marker for a narrowed command.
pub const MARK: char = '◇';

/// What a narrowed program always gets in its view on Sumi besides the folders named, where
/// the shell's own view has it (plan 7e Task 4, decided): programs (`/boot`) and the account
/// query (`/svc/accounts`); and, since phase 7.7, the system image, read-only: `/sys` (the
/// libraries a program is linked to, and the loader) and `/bin` (the image's programs).
/// Its terminal comes as handles (`tty`, `fd:0`–`fd:2`), not paths.
pub const ALWAYS_KEPT: [&str; 4] = ["/boot", "/sys", "/bin", "/svc/accounts"];

/// What `net` adds to a narrowed program's view on Sumi, where the shell's own view has it:
/// `netd`'s sockets, `dnsd`'s names, and the certificates the admin added and blocked (phase 12
/// part B). *Why the last:* a program that cannot see those folders refuses every secure
/// connection. Their modes protect them here as in any view.
pub const NETWORK: [&str; 3] = ["/svc/net", "/svc/dns", "/etc/certs"];

/// What Fude says on Sumi when a narrowing lists `net` and the shell's own view has no
/// `/svc/net` ([`Narrowing::lacks_network`]).
pub const NO_NETWORK: &str = "this session has no network to give";

/// Which of [`ALWAYS_KEPT`] and, read for a narrowing with `net`, of [`NETWORK`] the shell's own
/// view has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellView {
    has: Vec<&'static str>,
}

impl ShellView {
    /// Reads it for the narrowing `n`, from the directories `/` and `/svc` of the shell's own
    /// view, whose names `names_in` gives. Opening the services themselves would reach them.
    /// With `net` it reads `/etc` too, and only then: an `/etc` that cannot be listed stops
    /// what gets the network, not every narrowed program.
    ///
    /// # Errors
    ///
    /// `names_in`'s, saying what was not found out: nothing may be started on a guess.
    pub fn read(
        n: &Narrowing,
        names_in: impl Fn(&str) -> io::Result<Vec<String>>,
    ) -> io::Result<Self> {
        let names = |dir| {
            names_in(dir).map_err(|e| {
                io::Error::new(
                    e.kind(),
                    format!("cannot tell what this shell's view has: {e}"),
                )
            })
        };
        let root = names("/")?;
        let in_root = |dir: &str| root.iter().any(|name| name == dir);
        let svc = if in_root("svc") {
            names("/svc")?
        } else {
            Vec::new()
        };
        let etc = if n.net && in_root("etc") {
            names("/etc")?
        } else {
            Vec::new()
        };
        let has = ALWAYS_KEPT
            .into_iter()
            .chain(n.network().iter().copied())
            .filter(|path| {
                if let Some(service) = path.strip_prefix("/svc/") {
                    svc.iter().any(|name| name == service)
                } else if let Some(file) = path.strip_prefix("/etc/") {
                    etc.iter().any(|name| name == file)
                } else {
                    in_root(&path[1..])
                }
            })
            .collect();
        Ok(Self { has })
    }

    fn has(&self, path: &str) -> bool {
        self.has.contains(&path)
    }
}

/// What a narrowed command is given (besides its terminal, which it always gets).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Narrowing {
    /// Folders (or files: Task 4 M3), absolute.
    pub folders: Vec<PathBuf>,
    /// Whether it gets the network.
    pub net: bool,
}

impl Narrowing {
    /// Encodes for [`ONLY_VAR`]: `net` or `-`, then one folder per line, each escaped (`\` as
    /// `\\`, a newline as `\n`), so that any name, one holding a newline included, stays one
    /// folder (plan 7e Task 4 review I1).
    #[must_use]
    pub fn encode(&self) -> String {
        let mut s = String::from(if self.net { "net" } else { "-" });
        for f in &self.folders {
            s.push('\n');
            for c in f.to_string_lossy().chars() {
                match c {
                    '\\' => s.push_str("\\\\"),
                    '\n' => s.push_str("\\n"),
                    c => s.push(c),
                }
            }
        }
        s
    }

    /// Decodes what [`Self::encode`] made, strictly: `None` for anything else, so that a
    /// narrowing never comes out wider than it went in. Each folder must be absolute and
    /// plain: `/`, or `/` and names, none empty, `.` or `..`; an escape is `\\` or `\n`.
    #[must_use]
    pub fn decode(s: &str) -> Option<Self> {
        let mut lines = s.split('\n');
        let net = match lines.next()? {
            "net" => true,
            "-" => false,
            _ => return None,
        };
        let folders = lines
            .map(|line| {
                unescape(line)
                    .filter(|p| is_plain_absolute(p))
                    .map(PathBuf::from)
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self { folders, net })
    }

    /// [`NETWORK`] with `net`, else nothing.
    const fn network(&self) -> &'static [&'static str] {
        if self.net { &NETWORK } else { &[] }
    }

    /// The paths a view for this narrowing keeps on Sumi: the folders, and what `shell`, the
    /// shell's own view read for it, has of [`ALWAYS_KEPT`] and, with `net`, of [`NETWORK`];
    /// normalised, in order, leaving out any path at or inside another one (a view's keeps may
    /// not overlap: `nsd` refuses them); only `/` if it is among them. A folder is here whether
    /// the shell's view has it or not, never dropped: the module docs say who refuses one that
    /// is missing.
    #[must_use]
    pub fn keeps(&self, shell: &ShellView) -> Vec<String> {
        let root = Path::new("/");
        let mut paths: Vec<PathBuf> = ALWAYS_KEPT
            .iter()
            .chain(self.network())
            .filter(|path| shell.has(path))
            .map(PathBuf::from)
            .chain(self.folders.iter().map(|f| absolute(root, f)))
            .collect();
        // By components, so a path comes right before the paths inside it.
        paths.sort();
        let mut kept: Vec<PathBuf> = Vec::new();
        for path in paths {
            if !kept.iter().any(|k| path.starts_with(k)) {
                kept.push(path);
            }
        }
        kept.iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect()
    }

    /// Whether it lists the network and `shell`, the shell's own view read for it, has none to
    /// give: the command runs without it, and Fude says [`NO_NETWORK`].
    #[must_use]
    pub fn lacks_network(&self, shell: &ShellView) -> bool {
        self.net && !shell.has("/svc/net")
    }

    /// This narrowing inside `outer`, for an `only` run inside another (final review I2): never
    /// wider than either. Each path of this one that lies at or inside a path of `outer` stays;
    /// each path of `outer` inside one of this one's stays in its place (the deeper of the
    /// two wins); `net` only if both give it. Returns the result and this narrowing's paths that
    /// meet none of `outer`'s, which are left out.
    #[must_use]
    pub fn within(&self, outer: &Self) -> (Self, Vec<PathBuf>) {
        let mut folders: Vec<PathBuf> = Vec::new();
        let mut left_out = Vec::new();
        for inner in &self.folders {
            let mut met = false;
            for o in &outer.folders {
                let deeper = if inner.starts_with(o) {
                    inner
                } else if o.starts_with(inner) {
                    o
                } else {
                    continue;
                };
                met = true;
                if !folders.contains(deeper) {
                    folders.push(deeper.clone());
                }
            }
            if !met {
                left_out.push(inner.clone());
            }
        }
        let n = Self {
            folders,
            net: self.net && outer.net,
        };
        (n, left_out)
    }

    /// What a view for it holds ([`Self::keeps`]), in one line:
    /// `◇ /a /bin /boot /svc/accounts /sys +terminal`.
    #[must_use]
    pub fn describe_view(&self, shell: &ShellView) -> String {
        format!("{MARK} {} +terminal", self.keeps(shell).join(" "))
    }

    /// A one-line description: `◇ /a /b net`, always ending with the terminal.
    #[must_use]
    pub fn describe(&self) -> String {
        let mut s = String::from(MARK);
        for f in &self.folders {
            let _ = write!(s, " {}", f.display());
        }
        if self.net {
            s.push_str(" net");
        }
        s.push_str(" +terminal");
        s
    }
}

/// A line of [`Narrowing::encode`] without its escapes; `None` for a bad escape.
fn unescape(line: &str) -> Option<String> {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next()? {
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                _ => return None,
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

/// Whether `p` is `/`, or `/` and names none of which is empty, `.` or `..`.
fn is_plain_absolute(p: &str) -> bool {
    match p.strip_prefix('/') {
        Some("") => true,
        Some(rest) => rest.split('/').all(|name| !matches!(name, "" | "." | "..")),
        None => false,
    }
}

/// A user rule: `always CMD… = ITEMS…`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    /// Command names it applies to.
    pub commands: Vec<String>,
    /// What they get, as written.
    pub items: Vec<String>,
}

/// The status of a command a rule refused (phase 7.6 spec §5.5.8): bash's "cannot execute".
pub const REFUSED_STATUS: u8 = 126;

impl Rule {
    /// The line that says `command` was not run because this rule cannot be applied, for
    /// `cause` ([`Policy::resolve_existing`]'s word): `fude: ls: not run: the rule "always ls =
    /// ~/x" cannot be applied: ~/x does not exist` (phase 7.6 spec §5.5.8), with its newline.
    #[must_use]
    pub fn refusal(&self, command: &str, cause: &str) -> String {
        format!(
            "fude: {command}: not run: the rule \"always {} = {}\" cannot be applied: {cause}\n",
            self.commands.join(" "),
            self.items.join(" ")
        )
    }
}

/// What a command line would be given ([`Policy::reach`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reach {
    /// The program, after every `only` before it.
    pub command: String,
    /// What it would get.
    pub narrowing: Narrowing,
    /// What says so, as written: `only . -- only src`, or `rule: always npm = .`.
    pub why: String,
    /// What an `only` lists outside the one around it, and so gives nothing of.
    pub left_out: Vec<PathBuf>,
}

/// Profiles and rules, shared by the builtins, the launcher and the editor.
#[derive(Clone, Debug, Default)]
pub struct Policy {
    profiles: BTreeMap<String, Vec<String>>,
    rules: Vec<Rule>,
}

/// The policy as Fude's parts share it.
pub type SharedPolicy = Arc<Mutex<Policy>>;

/// Locks a shared policy (a poisoned lock still holds a usable policy).
pub fn lock(p: &SharedPolicy) -> std::sync::MutexGuard<'_, Policy> {
    p.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Joins `path` to `base` and removes `.` and `..` without touching the disk.
#[must_use]
pub fn absolute(base: &Path, path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_owned()
    } else {
        base.join(path)
    };
    let mut out = PathBuf::new();
    for c in joined.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Splits `only`'s words at the first `--` into what to give and the command.
///
/// # Errors
///
/// When there is no `--` or no command after it.
pub fn split_only(args: &[String]) -> Result<(&[String], &[String]), String> {
    let Some(dd) = args.iter().position(|a| a == "--") else {
        return Err(String::from(
            "usage: only <folders|net|@profile>... -- <command> [args...]",
        ));
    };
    let (what, rest) = (&args[..dd], &args[dd + 1..]);
    if rest.is_empty() {
        return Err(String::from("only: no command after --"));
    }
    Ok((what, rest))
}

/// Whether `word` would read as an assignment were it not quoted: a name (a letter or `_`,
/// then letters, digits and `_`), maybe a `[...]` subscript, maybe `+`, then `=`. `only`
/// refuses such a word as its command (ruling F2-I3); [`quote`] keeps it from being read as
/// one anyway. A program given by path never matches.
#[must_use]
pub fn looks_like_an_assignment(word: &str) -> bool {
    let Some((left, _)) = word.split_once('=') else {
        return false;
    };
    let left = left.strip_suffix('+').unwrap_or(left);
    let name = match left.split_once('[') {
        Some((name, sub)) if sub.ends_with(']') => name,
        Some(_) => return false,
        None => left,
    };
    name.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl Policy {
    /// Defines (or replaces) a profile.
    pub fn set_profile(&mut self, name: &str, items: Vec<String>) {
        self.profiles.insert(name.to_owned(), items);
    }

    /// The profiles, by name.
    #[must_use]
    pub const fn profiles(&self) -> &BTreeMap<String, Vec<String>> {
        &self.profiles
    }

    /// Adds a rule; a later rule for the same command replaces the earlier one.
    pub fn add_rule(&mut self, rule: Rule) {
        for existing in &mut self.rules {
            existing.commands.retain(|c| !rule.commands.contains(c));
        }
        self.rules.retain(|r| !r.commands.is_empty());
        self.rules.push(rule);
    }

    /// Removes the rules for `command`; returns whether there were any.
    pub fn remove_rule(&mut self, command: &str) -> bool {
        let before = self.rules.iter().map(|r| r.commands.len()).sum::<usize>();
        for r in &mut self.rules {
            r.commands.retain(|c| c != command);
        }
        self.rules.retain(|r| !r.commands.is_empty());
        before != self.rules.iter().map(|r| r.commands.len()).sum::<usize>()
    }

    /// The rules, in the order written.
    #[must_use]
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// The rule for a command (by name, or the last part of its path).
    #[must_use]
    pub fn rule_for(&self, command: &str) -> Option<&Rule> {
        let name = Path::new(command)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(command);
        self.rules
            .iter()
            .rev()
            .find(|r| r.commands.iter().any(|c| c == name))
    }

    /// Resolves items (`net`, `@profile`, folders) against `cwd`.
    ///
    /// # Errors
    ///
    /// For an unknown or self-referencing profile.
    pub fn resolve(&self, items: &[String], cwd: &Path) -> Result<Narrowing, String> {
        let mut n = Narrowing::default();
        self.resolve_into(items, cwd, &mut n, &mut Vec::new(), false)?;
        Ok(n)
    }

    /// [`Policy::resolve`], for a rule (`always`, phase 7.6 spec §5.5.8): every folder or file
    /// it names must be there, as `only` asks of its own; the cause names the item as written
    /// (in the rule, or in the profile it came from).
    ///
    /// # Errors
    ///
    /// For an unknown or self-referencing profile, or `<item> does not exist`.
    pub fn resolve_existing(&self, items: &[String], cwd: &Path) -> Result<Narrowing, String> {
        let mut n = Narrowing::default();
        self.resolve_into(items, cwd, &mut n, &mut Vec::new(), true)?;
        Ok(n)
    }

    fn resolve_into(
        &self,
        items: &[String],
        cwd: &Path,
        n: &mut Narrowing,
        seen: &mut Vec<String>,
        existing: bool,
    ) -> Result<(), String> {
        for item in items {
            if item == "net" {
                n.net = true;
            } else if let Some(name) = item.strip_prefix('@') {
                if seen.iter().any(|s| s == name) {
                    return Err(format!("profile @{name} refers to itself"));
                }
                let Some(sub) = self.profiles.get(name) else {
                    return Err(format!("no profile @{name}"));
                };
                seen.push(name.to_owned());
                self.resolve_into(sub, cwd, n, seen, existing)?;
                seen.pop();
            } else {
                let folder = absolute(cwd, Path::new(item));
                if existing && !folder.exists() {
                    return Err(format!("{item} does not exist"));
                }
                if !n.folders.contains(&folder) {
                    n.folders.push(folder);
                }
            }
        }
        Ok(())
    }

    /// What `words` (a command line, already split) would be given, run in `cwd`: by an
    /// explicit `only`, one inside another included; by a rule; or `None` for everything.
    ///
    /// It is what the launcher would be handed for the line. What it does not look at: whether
    /// `only` would refuse the command itself (a name the shell runs, an assignment), and an
    /// [`ONLY_VAR`] set by hand.
    ///
    /// # Errors
    ///
    /// For what keeps the command from starting: a malformed `only`, a bad profile, a folder
    /// or file that does not exist.
    pub fn reach(&self, words: &[String], cwd: &Path) -> Result<Option<Reach>, String> {
        let Some(first) = words.first() else {
            return Ok(None);
        };
        if first != "only" {
            let Some(rule) = self.rule_for(first) else {
                return Ok(None);
            };
            return Ok(Some(Reach {
                command: first.clone(),
                narrowing: self.resolve_existing(&rule.items, cwd)?,
                why: format!(
                    "rule: always {} = {}",
                    rule.commands.join(" "),
                    rule.items.join(" ")
                ),
                left_out: Vec::new(),
            }));
        }
        let (mut what, mut command) = split_only(&words[1..])?;
        let mut narrowing = self.resolve_existing(what, cwd)?;
        let mut why = format!("only {}", what.join(" "));
        let mut left_out = Vec::new();
        while command[0] == "only" {
            (what, command) = split_only(&command[1..])?;
            let (inside, outside) = self.resolve_existing(what, cwd)?.within(&narrowing);
            narrowing = inside;
            left_out.extend(outside);
            why.push_str(&format!(" -- only {}", what.join(" ")));
        }
        Ok(Some(Reach {
            command: command[0].clone(),
            narrowing,
            why,
            left_out,
        }))
    }

    /// The marker shown in the line for a command whose first word is `first`
    /// (and whose words after `only` are `rest`), e.g. `◇ .`; items as written.
    #[must_use]
    pub fn marker(&self, words: &[&str]) -> Option<String> {
        let first = *words.first()?;
        let items: Vec<String> = if first == "only" {
            let dd = words.iter().position(|w| *w == "--")?;
            words[1..dd].iter().map(|s| (*s).to_owned()).collect()
        } else {
            self.rule_for(first)?.items.clone()
        };
        let mut s = String::from(MARK);
        if items.is_empty() {
            s.push_str(" terminal only");
        }
        for i in items {
            s.push(' ');
            s.push_str(&i);
        }
        Some(s)
    }
}

/// Quotes a word so the shell reads it back as exactly that word: a command name, an
/// argument, never an assignment (a word with `=` is quoted, ruling F2-I3).
#[must_use]
pub fn quote(word: &str) -> String {
    if !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:@%+,".contains(c))
    {
        return word.to_owned();
    }
    format!("'{}'", word.replace('\'', "'\\''"))
}
