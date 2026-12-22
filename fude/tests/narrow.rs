//! `only`, `reach`, `profile`, `always`, tested against Fude's recording
//! launcher wrapped around a fake that starts nothing.

mod common;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use brush_core::ExecutionResult;
use brush_core::extensions::{DefaultErrorFormatter, ProcessLauncher, ShellExtensionsImpl};
use brush_core::openfiles::{OpenFile, OpenFiles};
use brush_core::processes::{ChildProcess, LaunchRequest};
use fude::builtins::HasPolicy as _;
use fude::launcher::{FudeLauncher, HasView, LaunchLog, LaunchRecord, PEEK_VAR};
use fude::narrow::{NETWORK, NO_NETWORK, Narrowing, ONLY_VAR, Policy, ShellView, quote};

/// A launch's environment.
type Env = Vec<(String, String)>;

/// What a console session's view has.
const CONSOLE: &[&str] = sumi_config::session_view::KEEP;

/// What a desktop terminal's view has (`appd::terminal::VIEW`): no `/boot`.
const DESKTOP: &[&str] = &[
    "/bin",
    "/usr",
    "/applications",
    "/sys",
    "/etc",
    "/home",
    "/tmp",
    "/svc/accounts",
    "/svc/privilege",
    "/svc/net",
    "/svc/dns",
];

/// `paths` without `lacking`.
fn without(paths: &[&'static str], lacking: &[&str]) -> Vec<&'static str> {
    let has = |p: &&&'static str| !lacking.contains(*p);
    paths.iter().filter(has).copied().collect()
}

/// The names in the directory `dir` of a view that has `paths`. In `/etc`, where there is one,
/// are the certificates' folder, which `kurafsd` makes, and a file.
fn names(paths: &[&str], dir: &str) -> Vec<String> {
    if dir == "/etc" && paths.contains(&dir) {
        return ["certs", "passwd"].map(String::from).to_vec();
    }
    let below = |p: &&str| {
        std::path::Path::new(p)
            .strip_prefix(dir)
            .ok()?
            .iter()
            .next()?
            .to_str()
            .map(String::from)
    };
    let mut names: Vec<String> = paths.iter().filter_map(below).collect();
    names.dedup();
    names
}

/// A shell's view that has `paths`, as Fude reads it for `n`.
fn view(n: &Narrowing, paths: &[&str]) -> ShellView {
    ShellView::read(n, |dir| Ok(names(paths, dir))).unwrap()
}

/// What a view for `n` keeps in a shell whose own view has `paths`.
fn keeps_in(n: &Narrowing, paths: &[&str]) -> Vec<String> {
    n.keeps(&view(n, paths))
}

/// Starts nothing; remembers the environment each launch got. The shell's own view has
/// `view`; without one it cannot be read.
#[derive(Clone)]
struct Fake {
    env: Arc<Mutex<Vec<Env>>>,
    view: Option<Vec<&'static str>>,
}

impl Default for Fake {
    fn default() -> Self {
        Self {
            env: Arc::default(),
            view: Some(CONSOLE.to_vec()),
        }
    }
}

impl HasView for Fake {
    fn shell_view(&self, n: &Narrowing) -> std::io::Result<ShellView> {
        ShellView::read(n, |dir| match &self.view {
            Some(paths) => Ok(names(paths, dir)),
            None => Err(std::io::Error::other("nsd answered nothing")),
        })
    }
}

impl Fake {
    /// The value of `name` in the environment of each launch.
    fn values(&self, name: &str) -> Vec<Option<String>> {
        let env = self.env.lock().unwrap();
        env.iter()
            .map(|e| e.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone()))
            .collect()
    }
}

impl ProcessLauncher for Fake {
    fn spawn(&self, request: LaunchRequest) -> Result<ChildProcess, std::io::Error> {
        self.env.lock().unwrap().push(request.env.clone());
        Ok(ChildProcess::from_future(std::future::ready(Ok(
            ExecutionResult::new(0),
        ))))
    }
}

type Host = ShellExtensionsImpl<DefaultErrorFormatter, FudeLauncher<Fake>>;

struct T {
    shell: brush_core::Shell<Host>,
    launcher: FudeLauncher<Fake>,
    fake: Fake,
    dir: tempfile::TempDir,
}

impl T {
    async fn new() -> Self {
        Self::with_launcher(Fake::default(), |l| l).await
    }

    /// With a launcher that hands each narrowing on, as it does on Sumi.
    async fn handing_off() -> Self {
        Self::with_launcher(Fake::default(), |l| l.handing_off(true)).await
    }

    /// [`Self::handing_off`], in a shell whose own view has `view` (`None`: cannot be read).
    async fn in_view(view: Option<Vec<&'static str>>) -> Self {
        let fake = Fake {
            view,
            ..Fake::default()
        };
        Self::with_launcher(fake, |l| l.handing_off(true)).await
    }

    async fn with_launcher(
        fake: Fake,
        f: impl FnOnce(FudeLauncher<Fake>) -> FudeLauncher<Fake>,
    ) -> Self {
        let launcher = f(FudeLauncher::new(fake.clone(), LaunchLog::default(), false));
        let mut shell =
            fude::build_fude_shell::<Host>(&fude::ShellOptions::default(), launcher.clone())
                .await
                .unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("project")).unwrap();
        shell.set_working_dir(dir.path()).unwrap();
        Self {
            shell,
            launcher,
            fake,
            dir,
        }
    }

    fn cwd(&self) -> PathBuf {
        self.shell.working_dir().to_owned()
    }

    /// Runs `script`; returns (status, stdout, stderr).
    async fn run(&mut self, script: &str) -> (u8, String, String) {
        let out = self.dir.path().join("out");
        let err = self.dir.path().join("err");
        let f = |p: &PathBuf| OpenFile::File(Arc::new(std::fs::File::create(p).unwrap()));
        self.shell
            .open_files_mut()
            .set_fd(OpenFiles::STDOUT_FD, f(&out));
        self.shell
            .open_files_mut()
            .set_fd(OpenFiles::STDERR_FD, f(&err));
        let params = self.shell.default_exec_params();
        let _ = self
            .shell
            .run_string(script, &brush_core::SourceInfo::default(), &params)
            .await
            .unwrap();
        (
            self.shell.last_exit_status(),
            std::fs::read_to_string(out).unwrap(),
            std::fs::read_to_string(err).unwrap(),
        )
    }

    fn launches(&self) -> Vec<LaunchRecord> {
        self.launcher.log().records()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_gives_what_is_listed_and_says_it_is_not_enforced() {
    let mut t = T::new().await;
    let (code, _, err) = t.run("only . project net -- ./prog a 'b c'").await;
    assert_eq!(code, 0);
    assert!(err.contains("narrowing not enforced on this host"), "{err}");

    let l = t.launches();
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].program.to_str(), Some("./prog"));
    assert_eq!(l[0].args, ["a", "b c"]);
    let cwd = t.cwd();
    assert_eq!(
        l[0].narrowing,
        Some(Narrowing {
            folders: vec![cwd.clone(), cwd.join("project")],
            net: true
        })
    );
    assert!(!l[0].by_rule);
    // Fude's marker variable never reaches the program.
    assert!(
        !t.fake.env.lock().unwrap()[0]
            .iter()
            .any(|(n, _)| n.starts_with("__FUDE"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn only_with_nothing_listed_gives_only_the_terminal() {
    let mut t = T::new().await;
    let (_, _, err) = t.run("only -- ./prog").await;
    assert!(err.contains("not enforced"));
    assert_eq!(t.launches()[0].narrowing, Some(Narrowing::default()));
    assert!(Narrowing::default().describe().ends_with("+terminal"));
}

/// Final review I3: `only` narrows programs. A builtin, function, keyword or alias would run
/// in the shell itself with the shell's whole view while looking narrowed, so `only` refuses
/// it, naming what it is; nothing is launched or recorded.
#[tokio::test(flavor = "multi_thread")]
async fn only_refuses_what_is_not_a_program() {
    let mut t = T::new().await;
    t.run("f() { ./inner; }\nalias ll=./prog").await;
    for (script, what) in [
        ("only project -- source x", "source is a shell builtin"),
        ("only project -- . x", ". is a shell builtin"),
        ("only project -- f", "f is a shell function"),
        ("only project -- eval ./prog", "eval is a shell builtin"),
        ("only project -- cd /", "cd is a shell builtin"),
        ("only project -- exec ./prog", "exec is a shell builtin"),
        (
            "only project -- command ./prog",
            "command is a shell builtin",
        ),
        ("only project -- builtin cd /", "builtin is a shell builtin"),
        ("only project -- reach ./prog", "reach is a shell builtin"),
        ("only project -- if", "if is a shell keyword"),
        ("only project -- ll", "ll is an alias"),
    ] {
        let (code, _, err) = t.run(script).await;
        assert_eq!(code, 2, "{script}: {err}");
        assert!(
            err.contains(&format!("only: {what}; only narrows programs")),
            "{script}: {err}"
        );
        assert!(
            !err.contains("failed to execute command"),
            "{script}: {err}"
        );
    }
    let (_, _, err) = t.run("only project -- cd /").await;
    assert!(err.contains("(give its path, e.g. /bin/cd)"), "{err}");
    assert!(t.launches().is_empty());
    assert!(t.fake.env.lock().unwrap().is_empty());
    // A path is never a function or builtin: the way around a function named like a program.
    t.run("ls() { ./inner; }; only project -- ./ls").await;
    let l = t.launches();
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].program.to_str(), Some("./ls"));
    assert_eq!(
        l[0].narrowing.as_ref().unwrap().folders,
        [t.cwd().join("project")]
    );
    // A function named `only` is not Fude's `only`: refused like any other function.
    let (code, _, err) = t
        .run("only() { ./prog; }; builtin only project -- only x -- ./p")
        .await;
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("only: only is a shell function"), "{err}");
    assert_eq!(t.launches().len(), 1);
}

/// Final re-review (ruling F2-I3): every word after `--` crosses as the word it was, so an
/// assignment word before the command never reaches the shell as an assignment. `only`
/// refuses it, naming it, instead of running what follows it (a builtin, a function,
/// `source`, another `only`) in the shell, or setting the narrowing's own variable.
#[tokio::test(flavor = "multi_thread")]
async fn an_assignment_before_the_command_is_refused() {
    let mut t = T::new().await;
    t.run("f() { ./inner; }").await;
    for (script, word) in [
        ("only project -- V=1 source x", "V=1"),
        ("only project -- V=1 cd /", "V=1"),
        ("only project -- V=1 f", "V=1"),
        ("only project -- V=1 W=2 eval ./prog", "V=1"),
        ("only project -- __FUDE_ONLY=net ./prog", "__FUDE_ONLY=net"),
        ("only project -- V+=1 ./prog", "V+=1"),
        ("only project -- 'a[$(./x)]=1' ./prog", "a[$(./x)]=1"),
        ("only project -- V=1", "V=1"),
    ] {
        let (code, _, err) = t.run(script).await;
        assert_eq!(code, 2, "{script}: {err}");
        assert!(
            err.contains(&format!(
                "only: {word} is an assignment; only narrows programs"
            )),
            "{script}: {err}"
        );
        assert!(
            !err.contains("failed to execute command"),
            "{script}: {err}"
        );
    }
    assert_eq!(
        t.run("echo \"[$V]\"").await.1,
        "[]\n",
        "no assignment reached the shell"
    );
    assert_eq!(t.cwd(), t.dir.path(), "cd never ran");
    assert!(t.launches().is_empty());
    assert!(t.fake.env.lock().unwrap().is_empty());
}

/// Ruling F2-I3: a nested `only` behind an assignment never runs, so it cannot widen the
/// enclosing one; without the assignment it intersects as before.
#[tokio::test(flavor = "multi_thread")]
async fn a_nested_only_behind_an_assignment_does_not_run() {
    let mut t = T::new().await;
    let cwd = t.cwd();
    std::fs::create_dir_all(cwd.join("project/b")).unwrap();
    for script in [
        "only project/b -- V=1 only project -- ./prog",
        "only project -- __FUDE_ONLY= only / net -- ./prog",
    ] {
        let (code, _, err) = t.run(script).await;
        assert_eq!(code, 2, "{script}: {err}");
        assert!(err.contains("is an assignment"), "{script}: {err}");
    }
    assert!(t.launches().is_empty());
    let (code, _, err) = t.run("only project/b -- only project -- ./prog").await;
    assert_eq!(code, 0, "{err}");
    let n = t.launches().pop().unwrap().narrowing.unwrap();
    assert_eq!(n.folders, [cwd.join("project/b")]);
}

/// Ruling F2-I3: a word with `=` crosses quoted, so it reaches the program as written.
#[tokio::test(flavor = "multi_thread")]
async fn a_word_with_an_equals_sign_reaches_the_program_as_written() {
    let mut t = T::new().await;
    let (code, _, err) = t.run("only project -- ./prog V=1 __FUDE_ONLY=net").await;
    assert_eq!(code, 0, "{err}");
    let l = t.launches();
    assert_eq!(l.len(), 1);
    assert_eq!(
        l[0].narrowing.as_ref().unwrap().folders,
        [t.cwd().join("project")]
    );
    assert!(!l[0].narrowing.as_ref().unwrap().net);
    assert_eq!(l[0].args, ["V=1", "__FUDE_ONLY=net"]);
    assert_eq!(t.fake.values("V"), [None]);
}

/// Final review I2: an `only` inside another narrows it further and never widens it: a
/// folder inside one of the other's keeps the deeper one, a folder in neither is left out
/// (and Fude says so), `net` only if both give it.
#[tokio::test(flavor = "multi_thread")]
async fn nested_only_intersects() {
    let mut t = T::new().await;
    let cwd = t.cwd();
    for d in ["project/b", "other"] {
        std::fs::create_dir_all(cwd.join(d)).unwrap();
    }
    let narrowing = |t: &T| t.launches().pop().unwrap().narrowing.unwrap();
    let (code, _, err) = t.run("only project -- only / -- ./prog").await;
    assert_eq!(code, 0, "{err}");
    assert_eq!(narrowing(&t).folders, [cwd.join("project")]);
    t.run("only project -- only project/b -- ./prog").await;
    assert_eq!(narrowing(&t).folders, [cwd.join("project/b")]);
    t.run("only project/b -- only project -- ./prog").await;
    assert_eq!(narrowing(&t).folders, [cwd.join("project/b")]);
    let (code, _, err) = t.run("only project -- only other -- ./prog").await;
    assert_eq!(code, 0, "{err}");
    let n = narrowing(&t);
    assert!(n.folders.is_empty());
    assert_eq!(
        keeps_in(&n, CONSOLE),
        ["/bin", "/boot", "/svc/accounts", "/sys"]
    );
    assert!(
        err.contains(&format!(
            "only: {}: outside the enclosing only; left out",
            cwd.join("other").display()
        )),
        "{err}"
    );
    // Three deep, and through a profile.
    t.run("profile p = project net\nonly @p -- only project/b other net -- only / net -- ./prog")
        .await;
    assert_eq!(
        narrowing(&t),
        Narrowing {
            folders: vec![cwd.join("project/b")],
            net: true
        }
    );
    for (script, net) in [
        ("only project net -- only project -- ./prog", false),
        ("only project -- only project net -- ./prog", false),
        ("only project net -- only project net -- ./prog", true),
    ] {
        t.run(script).await;
        assert_eq!(narrowing(&t).net, net, "{script}");
    }
    // An enclosing narrowing that does not decode refuses: never run with more.
    let before = t.launches().len();
    let (code, _, err) = t.run("__FUDE_ONLY=all only project -- ./prog").await;
    assert_eq!(code, 2, "{err}");
    assert!(
        err.contains("only: __FUDE_ONLY does not say what to give"),
        "{err}"
    );
    assert_eq!(t.launches().len(), before);
}

/// Task 4 M3: `only` takes a file as well as a folder; the view keeps exactly that file.
#[tokio::test(flavor = "multi_thread")]
async fn only_takes_a_file() {
    let mut t = T::handing_off().await;
    let cwd = t.cwd();
    std::fs::write(cwd.join("project/f.txt"), "x").unwrap();
    let (code, _, err) = t.run("only project/f.txt -- ./prog").await;
    assert_eq!(code, 0, "{err}");
    let file = cwd.join("project/f.txt");
    let handed = Narrowing::decode(&t.fake.values(ONLY_VAR).remove(0).unwrap()).unwrap();
    assert_eq!(handed.folders, std::slice::from_ref(&file));
    let mut want = vec![
        "/bin".to_owned(),
        "/boot".to_owned(),
        "/svc/accounts".to_owned(),
        "/sys".to_owned(),
        file.display().to_string(),
    ];
    want.sort_by(|a, b| std::path::Path::new(a).cmp(std::path::Path::new(b)));
    assert_eq!(keeps_in(&handed, CONSOLE), want);
    let (code, _, err) = t.run("only project/nope.txt -- ./prog").await;
    assert_eq!(code, 2);
    assert!(
        err.contains("project/nope.txt: no such file or folder"),
        "{err}"
    );
    assert_eq!(t.launches().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_refuses_bad_input_and_runs_nothing() {
    let mut t = T::new().await;
    for (script, msg) in [
        ("only . ./prog", "usage"),
        ("only . --", "no command"),
        ("only @nope -- ./prog", "no profile @nope"),
        ("only ./missing -- ./prog", "no such file or folder"),
    ] {
        let (code, _, err) = t.run(script).await;
        assert_eq!(code, 2, "{script}");
        assert!(err.contains(msg), "{script}: {err}");
    }
    assert!(t.launches().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn profiles_name_sets_and_can_nest() {
    let mut t = T::new().await;
    t.run("profile web = net\nprofile claude = project @web")
        .await;
    let (_, out, _) = t.run("profile").await;
    assert_eq!(out, "profile claude = project @web\nprofile web = net\n");
    let (_, out, _) = t.run("profile claude").await;
    assert_eq!(out, "profile claude = project @web\n");

    t.run("only @claude -- ./prog").await;
    let n = t.launches()[0].narrowing.clone().unwrap();
    assert_eq!(
        n,
        Narrowing {
            folders: vec![t.cwd().join("project")],
            net: true
        }
    );

    let (code, _, err) = t.run("profile loop = @loop; only @loop -- ./prog").await;
    assert_eq!(code, 2);
    assert!(err.contains("refers to itself"));
    let (code, _, _) = t.run("profile missing").await;
    assert_eq!(code, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn always_rules_narrow_matching_commands_and_say_so() {
    let mut t = T::new().await;
    t.run("always prog npx = .").await;
    let (_, _, err) = t.run("./prog; ./sub/prog; ./other").await;
    let l = t.launches();
    assert_eq!(l.len(), 3);
    for rec in &l[..2] {
        assert_eq!(
            rec.narrowing,
            Some(Narrowing {
                folders: vec![t.cwd()],
                net: false
            })
        );
        assert!(rec.by_rule);
    }
    assert_eq!(l[2].narrowing, None);
    assert_eq!(err.matches("not enforced on this host").count(), 2, "{err}");

    // An explicit `only` wins over the rule.
    t.run("only project -- ./prog").await;
    let last = t.launches().pop().unwrap();
    assert!(!last.by_rule);
    assert_eq!(last.narrowing.unwrap().folders, [t.cwd().join("project")]);

    let (_, out, _) = t.run("always").await;
    assert_eq!(out, "always prog npx = .\n");
    t.run("always -r prog").await;
    let (_, out, _) = t.run("always").await;
    assert_eq!(out, "always npx = .\n");
    let (code, _, _) = t.run("always -r prog").await;
    assert_eq!(code, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_rules_by_default() {
    let mut t = T::new().await;
    assert!(t.launcher.policy().lock().unwrap().rules().is_empty());
    t.run("./npm install").await;
    assert_eq!(t.launches()[0].narrowing, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn reach_shows_what_a_command_would_get() {
    let mut t = T::new().await;
    let (_, out, _) = t.run("reach npm install").await;
    assert_eq!(out, "npm: everything your account can reach (no rule)\n");

    t.run("always npm = . net").await;
    let (_, out, _) = t.run("reach npm install").await;
    let cwd = t.cwd().display().to_string();
    assert!(
        out.starts_with(&format!(
            "npm: ◇ {cwd} net +terminal  (rule: always npm = . net)\n"
        )),
        "{out}"
    );
    assert!(out.contains("not enforced on this host"));

    let (_, out, _) = t.run("reach only project -- claude").await;
    assert!(
        out.starts_with(&format!(
            "claude: ◇ {cwd}/project +terminal  (only project)\n"
        )),
        "{out}"
    );
    // reach launches nothing.
    assert!(t.launches().is_empty());
}

#[test]
fn the_line_marks_narrowed_commands() {
    let mut p = Policy::default();
    p.add_rule(fude::narrow::Rule {
        commands: vec!["npm".into(), "npx".into()],
        items: vec![".".into()],
    });
    assert_eq!(fude::editor::markers("npm install", &p), "◇ .");
    assert_eq!(
        fude::editor::markers("ls | npx foo && only ~/p net -- claude", &p),
        "◇ .  ◇ ~/p net"
    );
    assert_eq!(fude::editor::markers("only -- sh", &p), "◇ terminal only");
    assert_eq!(fude::editor::markers("ls -l", &p), "");
}

#[test]
fn narrowing_round_trips_and_words_are_quoted() {
    let n = Narrowing {
        folders: vec!["/a b".into(), "/c".into()],
        net: true,
    };
    assert_eq!(Narrowing::decode(&n.encode()), Some(n));
    assert_eq!(quote("plain-word_1.txt"), "plain-word_1.txt");
    assert_eq!(quote("it's $x"), "'it'\\''s $x'");
    // A word with `=` would read back as an assignment (ruling F2-I3).
    assert_eq!(quote("V=1"), "'V=1'");
    for word in [
        "V=1",
        "_a=",
        "V+=1",
        "a[1]=x",
        "a[$(./x)]=1",
        "__FUDE_ONLY=net",
    ] {
        assert!(fude::narrow::looks_like_an_assignment(word), "{word}");
    }
    for word in ["./a=b", "/bin/x=1", "=1", "1a=b", "a-b=1", "prog", "a[1=x"] {
        assert!(!fude::narrow::looks_like_an_assignment(word), "{word}");
    }
    assert_eq!(quote(""), "''");
}

#[tokio::test(flavor = "multi_thread")]
async fn profiles_and_rules_come_from_the_init_file() {
    let mut t = T::new().await;
    let init = t.dir.path().join("init");
    std::fs::write(
        &init,
        "profile claude = ~/project net\nalways npm npx = .\n",
    )
    .unwrap();
    fude::config::load_init(&mut t.shell, &init).await;
    let p = t.launcher.policy().lock().unwrap().clone();
    let home = std::env::var("HOME").unwrap();
    assert_eq!(
        p.profiles()["claude"],
        [format!("{home}/project"), "net".to_owned()]
    );
    assert_eq!(p.rules().len(), 1);
    assert!(p.rule_for("npx").is_some());
}

/// Phase 7.7 Task 3: a narrowed program always gets the system image too: `/sys` (its
/// libraries, and the loader that maps them) and `/bin` (the image's programs), whatever
/// `only` lists. Without them no program of the image could start narrowed.
#[test]
fn only_always_keeps_sys_and_bin() {
    assert_eq!(
        fude::narrow::ALWAYS_KEPT,
        ["/boot", "/sys", "/bin", "/svc/accounts"]
    );
    let keeps = |folders: &[&str]| {
        let n = Narrowing {
            folders: folders.iter().map(PathBuf::from).collect(),
            net: false,
        };
        keeps_in(&n, CONSOLE)
    };
    for folders in [&[][..], &["/tmp/a"], &["/home/test", "/tmp"]] {
        let kept = keeps(folders);
        assert!(kept.iter().any(|k| k == "/sys"), "{kept:?}");
        assert!(kept.iter().any(|k| k == "/bin"), "{kept:?}");
    }
    // A folder inside either goes, as one inside `/boot` does (a view's keeps may not
    // overlap); and neither is taken for a longer name that starts the same.
    assert_eq!(
        keeps(&["/sys/lib", "/bin/ls", "/sysroot", "/binary"]),
        [
            "/bin",
            "/binary",
            "/boot",
            "/svc/accounts",
            "/sys",
            "/sysroot"
        ]
    );
    // What the status line shows of a narrowed view.
    assert_eq!(keeps(&["/a"]).join(" "), "/a /bin /boot /svc/accounts /sys");
    let n = Narrowing {
        folders: vec!["/a".into()],
        net: false,
    };
    assert_eq!(
        n.describe_view(&view(&n, CONSOLE)),
        "◇ /a /bin /boot /svc/accounts /sys +terminal"
    );
}

/// Plan 7e Task 4: the paths a narrowed program's view keeps on Sumi: the folders, and what a
/// program always gets (programs, the system image, the account query); a folder inside
/// another, or inside what is always kept, goes (a view's keeps may not overlap), and `/`
/// keeps everything.
#[test]
fn a_narrowed_view_keeps_the_folders_and_what_a_program_always_gets() {
    assert_eq!(
        fude::narrow::ALWAYS_KEPT,
        ["/boot", "/sys", "/bin", "/svc/accounts"]
    );
    let keeps = |folders: &[&str]| {
        let n = Narrowing {
            folders: folders.iter().map(PathBuf::from).collect(),
            net: false,
        };
        keeps_in(&n, CONSOLE)
    };
    assert_eq!(keeps(&[]), ["/bin", "/boot", "/svc/accounts", "/sys"]);
    assert_eq!(
        keeps(&["/tmp/a"]),
        ["/bin", "/boot", "/svc/accounts", "/sys", "/tmp/a"]
    );
    assert_eq!(
        keeps(&[
            "/tmp/a/b",
            "/home/test/src",
            "/tmp/a",
            "/tmp/ab",
            "/boot/bin",
            "/tmp/a"
        ]),
        [
            "/bin",
            "/boot",
            "/home/test/src",
            "/svc/accounts",
            "/sys",
            "/tmp/a",
            "/tmp/ab"
        ]
    );
    assert_eq!(keeps(&["/svc"]), ["/bin", "/boot", "/svc", "/sys"]);
    assert_eq!(keeps(&["/tmp", "/"]), ["/"]);
    // What the builtin or a rule resolved is absolute and normalised already, and a handed-on
    // folder with a `.`, `..` or empty name never gets here: it doesn't decode
    // (`a_hand_off_that_is_not_plain_does_not_decode`), so the command is refused.
}

/// What the shell's own view lacks of the paths kept unasked is left out (a desktop
/// terminal's view has no `/boot`), and nothing takes its place; a folder the user named is
/// kept whether the view has it or not, so that `nsd` refuses the view.
#[test]
fn only_what_the_shells_view_has_is_kept_unasked() {
    let n = |folders: &[&str]| Narrowing {
        folders: folders.iter().map(PathBuf::from).collect(),
        net: false,
    };
    let keeps = |folders: &[&str], paths: &[&str]| keeps_in(&n(folders), paths);
    assert_eq!(keeps(&[], DESKTOP), ["/bin", "/svc/accounts", "/sys"]);
    assert_eq!(
        keeps(&["/tmp"], DESKTOP),
        ["/bin", "/svc/accounts", "/sys", "/tmp"]
    );
    assert_eq!(
        n(&["/tmp"]).describe_view(&view(&n(&["/tmp"]), DESKTOP)),
        "◇ /bin /svc/accounts /sys /tmp +terminal"
    );
    // No service directory at all, and a view with nothing.
    assert_eq!(keeps(&["/a"], &["/sys", "/a"]), ["/a", "/sys"]);
    assert!(keeps(&[], &[]).is_empty());
    // Named, so required: `/boot` itself, a path inside it, a folder nothing has.
    for named in ["/boot", "/boot/bin", "/nowhere", "/svc/net"] {
        let kept = keeps(&[named], &without(DESKTOP, &["/svc/net"]));
        assert!(kept.iter().any(|k| k == named), "{named}: {kept:?}");
    }
    // Inside one the view has, it goes, as before; and `/` keeps everything.
    assert_eq!(
        keeps(&["/bin/ls", "/svc"], DESKTOP),
        ["/bin", "/svc", "/sys"]
    );
    assert_eq!(keeps(&["/", "/tmp"], DESKTOP), ["/"]);
    // A name that only starts the same is not the path.
    assert_eq!(
        keeps(&[], &["/system", "/bin2", "/svc/accounts2", "/boot"]),
        ["/boot"]
    );
}

/// `net` gives the socket service, the name service and the certificates, each if the shell's
/// view has it, and never the privilege service; without `net` none is kept unless the user
/// named it or a folder above it.
#[test]
fn net_keeps_the_network_services_the_shell_has() {
    let n = |folders: &[&str], net: bool| Narrowing {
        folders: folders.iter().map(PathBuf::from).collect(),
        net,
    };
    assert_eq!(
        keeps_in(&n(&[], true), DESKTOP),
        [
            "/bin",
            "/etc/certs",
            "/svc/accounts",
            "/svc/dns",
            "/svc/net",
            "/sys"
        ]
    );
    assert_eq!(
        keeps_in(&n(&["/tmp"], true), CONSOLE),
        [
            "/bin",
            "/boot",
            "/etc/certs",
            "/svc/accounts",
            "/svc/dns",
            "/svc/net",
            "/sys",
            "/tmp"
        ]
    );
    for (lacking, kept, lacks) in [
        (
            &["/svc/dns"][..],
            "/bin /boot /etc/certs /svc/accounts /svc/net /sys",
            false,
        ),
        (
            &["/svc/net"],
            "/bin /boot /etc/certs /svc/accounts /svc/dns /sys",
            true,
        ),
        (
            &["/etc"],
            "/bin /boot /svc/accounts /svc/dns /svc/net /sys",
            false,
        ),
        (
            &["/svc/net", "/svc/dns", "/etc"],
            "/bin /boot /svc/accounts /sys",
            true,
        ),
    ] {
        let has = view(&n(&[], true), &without(CONSOLE, lacking));
        assert_eq!(
            n(&[], true).keeps(&has).join(" "),
            kept,
            "without {lacking:?}"
        );
        assert_eq!(n(&[], true).lacks_network(&has), lacks, "{lacking:?}");
        assert!(!n(&[], false).lacks_network(&has), "not asked for");
    }
    for paths in [CONSOLE, DESKTOP] {
        for folders in [&[][..], &["/tmp"], &["/home", "/svc/log"]] {
            let kept = keeps_in(&n(folders, false), paths);
            assert!(!kept.iter().any(|k| NETWORK.contains(&&**k)), "{kept:?}");
            let kept = keeps_in(&n(folders, true), paths);
            assert!(!kept.iter().any(|k| k == "/svc/privilege"), "{kept:?}");
        }
        assert!(!n(&[], true).lacks_network(&view(&n(&[], true), paths)));
    }
    // Named by the user: the path itself, or a folder above it, which holds what is in it once.
    assert_eq!(
        keeps_in(&n(&["/svc/net"], false), DESKTOP),
        ["/bin", "/svc/accounts", "/svc/net", "/sys"]
    );
    assert_eq!(
        keeps_in(&n(&["/svc"], true), DESKTOP),
        ["/bin", "/etc/certs", "/svc", "/sys"]
    );
    assert_eq!(
        keeps_in(&n(&["/etc"], true), DESKTOP),
        [
            "/bin",
            "/etc",
            "/svc/accounts",
            "/svc/dns",
            "/svc/net",
            "/sys"
        ]
    );
    assert_eq!(keeps_in(&n(&["/"], true), DESKTOP), ["/"]);
}

/// An `/etc` without the certificates' folder, or with only a name that starts the same, gives
/// `net` the two services and no more: the program starts without it.
#[test]
fn net_without_certificates_keeps_the_services() {
    let n = Narrowing {
        folders: Vec::new(),
        net: true,
    };
    for etc in [&[][..], &["passwd", "certs.old"]] {
        let shell = ShellView::read(&n, |dir| match dir {
            "/etc" => Ok(etc.iter().map(|name| (*name).to_owned()).collect()),
            _ => Ok(names(DESKTOP, dir)),
        })
        .unwrap();
        assert_eq!(
            n.keeps(&shell),
            ["/bin", "/svc/accounts", "/svc/dns", "/svc/net", "/sys"]
        );
    }
}

/// The view is read from its directories `/` and `/svc`, and for a narrowing with `net` from
/// `/etc` too, each only where there is one. One that cannot be read is an error, never a guess
/// at what the view has: so an `/etc` that fails stops only what gets the network.
#[test]
fn a_view_that_cannot_be_read_is_an_error() {
    let asked = Mutex::new(Vec::new());
    let read = |net: bool, paths: &'static [&'static str], failing: &'static str| {
        asked.lock().unwrap().clear();
        let n = Narrowing {
            folders: Vec::new(),
            net,
        };
        ShellView::read(&n, |dir| {
            asked.lock().unwrap().push(dir.to_owned());
            if dir == failing {
                return Err(std::io::Error::other("nsd answered nothing"));
            }
            Ok(names(paths, dir))
        })
    };
    for net in [false, true] {
        assert!(read(net, CONSOLE, "/").is_err());
        assert!(read(net, CONSOLE, "/svc").is_err());
    }
    assert!(read(true, CONSOLE, "/etc").is_err());
    assert!(read(false, CONSOLE, "/etc").is_ok());
    assert_eq!(*asked.lock().unwrap(), ["/", "/svc"]);
    assert!(read(true, CONSOLE, "").is_ok());
    assert_eq!(*asked.lock().unwrap(), ["/", "/svc", "/etc"]);
    assert!(read(true, &["/bin"], "/svc").is_ok(), "no /svc to read");
    assert_eq!(*asked.lock().unwrap(), ["/"]);
}

/// What Fude keeps unasked, and what `net` adds, is in every session's view: a console's, and
/// `appd`'s, which a desktop terminal's is made from (its own has no `/boot`). So a narrowed
/// command lacks one only where the session does.
#[test]
fn every_session_has_what_only_keeps_unasked() {
    use sumi_config::session_view::{DESKTOP_VIEW, KEEP};
    let holds = |view: &[&str], path: &str| {
        let path = std::path::Path::new(path);
        view.iter().any(|kept| path.starts_with(kept))
    };
    for path in fude::narrow::ALWAYS_KEPT.iter().chain(&NETWORK) {
        assert!(holds(KEEP, path), "a console session: {path}");
        assert!(holds(DESKTOP_VIEW, path), "appd: {path}");
    }
}

/// Where narrowing is enforced, `net` in a session without the network runs the command
/// without it, and says so once on the command's stderr: from `only`, nested or not, and from
/// a rule. With the network, or without `net`, nothing is said.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_without_the_network_says_so_once() {
    let mut t = T::in_view(Some(without(DESKTOP, &["/svc/net", "/svc/dns"]))).await;
    t.run("always ruled = net").await;
    for (script, line) in [
        ("only net -- ./prog", "only: "),
        ("only net project -- only net -- ./prog", "only: "),
        ("__FUDE_ONLY=net ./prog", "only: "),
        ("./ruled", "fude: ./ruled: "),
    ] {
        let before = t.launches().len();
        let (code, _, err) = t.run(script).await;
        assert_eq!(code, 0, "{script}: {err}");
        assert_eq!(err, format!("{line}{NO_NETWORK}\n"), "{script}");
        assert_eq!(t.launches().len(), before + 1, "{script}");
    }
    let (_, _, err) = t.run("only project -- ./prog").await;
    assert_eq!(err, "");
    // After the line that says a rule is replaced, on a line of its own.
    let (_, _, err) = t.run("only net -- ./ruled").await;
    assert_eq!(err.lines().count(), 2, "{err}");
    assert!(err.ends_with(&format!("only: {NO_NETWORK}\n")), "{err}");

    let mut t = T::in_view(Some(DESKTOP.to_vec())).await;
    t.run("always ruled = net").await;
    let (code, _, err) = t.run("only net -- ./prog; ./ruled").await;
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(t.launches().len(), 2);
}

/// A peek of a command narrowed with `net` says nothing about a session without the network,
/// whether an `only` or a rule narrowed it, and gets the same narrowing as the command would.
#[tokio::test(flavor = "multi_thread")]
async fn a_peek_is_quiet_about_a_missing_network() {
    let mut t = T::in_view(Some(without(DESKTOP, &["/svc/net", "/svc/dns"]))).await;
    t.run("always ruled = net").await;
    for script in ["only net -- ./prog", "./ruled"] {
        let (_, _, err) = t.run(script).await;
        assert!(
            err.ends_with(&format!(": {NO_NETWORK}\n")),
            "{script}: {err}"
        );
        let (code, _, err) = t.run(&format!("{PEEK_VAR}=1 {script}")).await;
        assert_eq!((code, err.as_str()), (0, ""), "{script}");
        let launches = t.launches();
        let [.., run, peek] = &launches[..] else {
            panic!("{launches:?}")
        };
        assert!(!run.peek && peek.peek, "{script}");
        assert!(peek.narrowing.as_ref().is_some_and(|n| n.net), "{script}");
        assert_eq!(run.narrowing, peek.narrowing, "{script}");
    }
}

/// A shell that cannot read its own view starts nothing narrowed, and names what narrowed it:
/// `only`, or the program whose rule it is, with the network or without.
#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_view_is_said_by_who_narrows() {
    const CANNOT: &str = "cannot tell what this shell's view has: nsd answered nothing";
    let mut t = T::in_view(None).await;
    t.run("always ruled = net; always held = project").await;
    for (script, who) in [
        ("./ruled", "fude: ./ruled: "),
        ("./held", "fude: ./held: "),
        ("only net -- ./ruled", "only: "),
        ("only project -- ./prog", "only: "),
    ] {
        let (code, _, err) = t.run(script).await;
        assert_ne!(code, 0, "{script}");
        assert!(err.contains(&format!("{who}{CANNOT}")), "{script}: {err}");
        assert_eq!(err.matches(CANNOT).count(), 1, "{script}: {err}");
        assert_eq!(err.contains("only: "), who == "only: ", "{script}: {err}");
    }
    assert!(t.fake.env.lock().unwrap().is_empty());
}

/// `reach` of an `only` inside another shows what the program at the end gets: the narrowing
/// the launcher is handed for the same line, with the folders left out named, as `only` names
/// them; and no line for one that would not start, since a folder is not there.
#[tokio::test(flavor = "multi_thread")]
async fn reach_follows_an_only_inside_another() {
    let mut t = T::in_view(Some(DESKTOP.to_vec())).await;
    std::fs::create_dir(t.dir.path().join("other")).unwrap();
    std::fs::create_dir(t.dir.path().join("project/src")).unwrap();
    for (line, why, left_out) in [
        (
            "only . net -- only project -- ./prog",
            "only . net -- only project",
            None,
        ),
        (
            "only project/src net -- only . net -- ./prog",
            "only project/src net -- only . net",
            None,
        ),
        (
            "only project -- only other net -- ./prog",
            "only project -- only other net",
            Some("other"),
        ),
        (
            "only . net -- only project net -- only project/src -- ./prog",
            "only . net -- only project net -- only project/src",
            None,
        ),
    ] {
        let (code, _, said) = t.run(line).await;
        assert_eq!(code, 0, "{line}: {said}");
        let handed = t.fake.values(ONLY_VAR).pop().unwrap().unwrap();
        let given = Narrowing::decode(&handed).unwrap();
        let mut want = format!(
            "./prog: {}  ({why})\n",
            given.describe_view(&view(&given, DESKTOP))
        );
        if let Some(name) = left_out {
            let path = t.cwd().join(name);
            let line = format!("{}: outside the enclosing only; left out\n", path.display());
            assert_eq!(said, format!("only: {line}"));
            want.push_str(&format!("reach: {line}"));
        }
        let (code, out, err) = t.run(&format!("reach {line}")).await;
        assert_eq!((code, err.as_str()), (0, ""), "{line}");
        assert_eq!(out, want, "{line}");
    }

    let before = t.launches().len();
    t.run("always ruled = project/nope").await;
    for (line, why) in [
        ("only project/nope -- ./prog", "project/nope does not exist"),
        ("only . -- only nope -- ./prog", "nope does not exist"),
        ("./ruled", "project/nope does not exist"),
        ("only . -- only project --", "only: no command after --"),
    ] {
        let (code, _, _) = t.run(line).await;
        assert_ne!(code, 0, "{line}");
        let (code, out, err) = t.run(&format!("reach {line}")).await;
        assert_eq!((code, out.as_str()), (2, ""), "{line}");
        assert_eq!(err, format!("reach: {why}\n"), "{line}");
    }
    assert_eq!(t.launches().len(), before);
}

/// `reach`, where narrowing is enforced, shows the very paths the launcher asks `nsd` for,
/// and says when the session has no network to give; a view it cannot read is an error.
#[tokio::test(flavor = "multi_thread")]
async fn reach_shows_what_the_view_would_keep() {
    let mut t = T::in_view(Some(DESKTOP.to_vec())).await;
    t.run("always npm = /tmp net").await;
    let (code, out, err) = t.run("reach npm install").await;
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(
        out,
        "npm: ◇ /bin /etc/certs /svc/accounts /svc/dns /svc/net /sys /tmp +terminal  (rule: always npm = /tmp net)\n"
    );
    let (_, out, _) = t.run("reach only /tmp -- claude").await;
    assert_eq!(
        out,
        "claude: ◇ /bin /svc/accounts /sys /tmp +terminal  (only /tmp)\n"
    );

    // The line the guest boot `fude-net` waits for (xtask/src/net_tools.rs).
    let mut t = T::in_view(Some(CONSOLE.to_vec())).await;
    let (code, out, _) = t.run("reach only net -- ping").await;
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "ping: ◇ /bin /boot /etc/certs /svc/accounts /svc/dns /svc/net /sys +terminal  (only net)\n"
    );

    let mut t = T::in_view(Some(without(CONSOLE, &["/svc/net", "/svc/dns"]))).await;
    let (code, out, _) = t.run("reach only net -- claude").await;
    assert_eq!(code, 0);
    assert_eq!(
        out,
        format!(
            "claude: ◇ /bin /boot /etc/certs /svc/accounts /sys +terminal  (only net)\nreach: {NO_NETWORK}\n"
        )
    );

    let mut t = T::in_view(None).await;
    let (code, out, err) = t.run("reach only net -- claude").await;
    assert_eq!((code, out.as_str()), (2, ""));
    assert_eq!(
        err,
        "reach: cannot tell what this shell's view has: nsd answered nothing\n"
    );
    // `only net` cannot say whether there is a network: it starts nothing.
    let (code, _, err) = t.run("only net -- ./prog").await;
    assert_ne!(code, 0);
    assert!(
        err.contains("only: cannot tell what this shell's view has: nsd answered nothing"),
        "{err}"
    );
    assert!(t.fake.env.lock().unwrap().is_empty());
    // Nothing narrows it: nothing to read.
    let (code, out, _) = t.run("reach claude").await;
    assert_eq!(code, 0, "{out}");
    assert!(t.launches().is_empty());
}

/// Plan 7e Task 4 review I1: a folder whose name holds a newline (or a backslash) is one
/// folder, however the hand-off splits its text; the view keeps exactly it.
#[test]
fn any_name_crosses_the_hand_off_as_one_folder() {
    for name in ["x\n..", "x\n", "x\nhome", "\n", "a\\nb", "back\\", "x\n\n"] {
        let folder = PathBuf::from("/tmp/dl").join(name);
        let n = Narrowing {
            folders: vec![folder.clone()],
            net: false,
        };
        let back = Narrowing::decode(&n.encode());
        assert_eq!(back.as_ref(), Some(&n), "{name:?}");
        let keeps = keeps_in(&back.unwrap(), CONSOLE);
        assert_eq!(
            keeps,
            [
                "/bin",
                "/boot",
                "/svc/accounts",
                "/sys",
                folder.to_str().unwrap()
            ],
            "{name:?}"
        );
    }
}

/// Decoding is strict: anything [`Narrowing::encode`] would not make is refused, never read
/// as something wider.
#[test]
fn a_hand_off_that_is_not_plain_does_not_decode() {
    assert_eq!(Narrowing::decode("-"), Some(Narrowing::default()));
    assert_eq!(
        Narrowing::decode("net\n/"),
        Some(Narrowing {
            folders: vec![PathBuf::from("/")],
            net: true
        })
    );
    for bad in [
        "",
        "all",
        "-\n",
        "-\nrelative",
        "-\n/a/../b",
        "-\n/a/..",
        "-\n/a/./b",
        "-\n/a//b",
        "-\n/a/",
        "-\n/a\n",
        "-\n/a\\x",
        "-\n/a\\",
    ] {
        assert_eq!(Narrowing::decode(bad), None, "{bad:?}");
    }
}

/// End to end: `only` with a folder named `x<newline>..` gives the program that folder and
/// nothing beside it.
#[tokio::test(flavor = "multi_thread")]
async fn only_with_a_newline_in_a_name_keeps_exactly_that_folder() {
    let mut t = T::handing_off().await;
    for name in ["x\n..", "y\n", "z\nhome"] {
        std::fs::create_dir(t.cwd().join(name)).unwrap();
    }
    let (code, _, err) = t.run("only x$'\\n'.. y$'\\n' z$'\\n'home -- ./prog").await;
    assert_eq!(code, 0, "{err}");
    let cwd = t.cwd();
    let want = Narrowing {
        folders: ["x\n..", "y\n", "z\nhome"].map(|n| cwd.join(n)).to_vec(),
        net: false,
    };
    assert_eq!(t.launches()[0].narrowing.as_ref(), Some(&want));
    let handed = t.fake.values(ONLY_VAR).remove(0).expect("handed on");
    let got = Narrowing::decode(&handed).unwrap();
    assert_eq!(got, want);
    let mut keeps = vec![
        "/bin".to_owned(),
        "/boot".to_owned(),
        "/svc/accounts".to_owned(),
        "/sys".to_owned(),
    ];
    keeps.extend(want.folders.iter().map(|f| f.to_str().unwrap().to_owned()));
    keeps.sort_by(|a, b| std::path::Path::new(a).cmp(std::path::Path::new(b)));
    assert_eq!(keeps_in(&got, CONSOLE), keeps);
}

/// Plan 7e Task 4 review M1: an `__FUDE_ONLY` that doesn't decode refuses the command.
#[tokio::test(flavor = "multi_thread")]
async fn an_undecodable_narrowing_starts_nothing() {
    let mut t = T::handing_off().await;
    for script in [
        "__FUDE_ONLY=all ./prog",
        "__FUDE_ONLY=$'-\\nrelative' ./prog",
        "__FUDE_ONLY=$'-\\n/a/../..' ./prog",
    ] {
        let (code, _, err) = t.run(script).await;
        assert_ne!(code, 0, "{script}");
        assert!(
            err.contains("__FUDE_ONLY does not say what to give"),
            "{script}: {err}"
        );
    }
    assert!(t.launches().is_empty());
    assert!(t.fake.env.lock().unwrap().is_empty());
}

/// Plan 7e Task 4 review I2: a rule that doesn't resolve refuses the command, naming the
/// rule; it never runs with everything. Since phase 7.6 (spec §5.5.8) its line is
/// [`fude::narrow::Rule::refusal`]'s, alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_rule_that_does_not_resolve_starts_nothing() {
    let mut t = T::handing_off().await;
    t.run("always prog = . @nope\nprofile loop = @loop\nalways other = @loop")
        .await;
    for (script, msg) in [
        (
            "./prog a",
            "fude: ./prog: not run: the rule \"always prog = . @nope\" cannot be applied: no profile @nope\n",
        ),
        (
            "./sub/other",
            "fude: ./sub/other: not run: the rule \"always other = @loop\" cannot be applied: profile @loop refers to itself\n",
        ),
    ] {
        let (code, _, err) = t.run(script).await;
        // Phase 7.6 spec §5.5.8: one plain line, and 126.
        assert_eq!(code, 126, "{script}");
        assert!(err.contains(msg), "{script}: {err}");
    }
    assert!(t.launches().is_empty());
    assert!(t.fake.env.lock().unwrap().is_empty());
    // Once the profile exists, the rule applies.
    t.run("profile nope = project").await;
    let (code, _, err) = t.run("./prog").await;
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        t.launches()[0].narrowing.as_ref().unwrap().folders,
        [t.cwd(), t.cwd().join("project")]
    );
}

/// Plan 7e Task 4 review M5: on Sumi the launcher hands the narrowing on, from `only` and
/// from a rule alike; without one nothing is handed on.
#[tokio::test(flavor = "multi_thread")]
async fn the_narrowing_is_handed_on_whichever_way_it_came() {
    let mut t = T::handing_off().await;
    t.run("always prog = . net").await;
    t.run("./prog; only project -- ./other; ./other").await;
    let cwd = t.cwd();
    let handed: Vec<_> = t
        .fake
        .values(ONLY_VAR)
        .into_iter()
        .map(|v| v.map(|v| Narrowing::decode(&v).unwrap()))
        .collect();
    assert_eq!(
        handed,
        [
            Some(Narrowing {
                folders: vec![cwd.clone()],
                net: true
            }),
            Some(Narrowing {
                folders: vec![cwd.join("project")],
                net: false
            }),
            None,
        ]
    );
    // Each variable once: the request's own `__FUDE_ONLY` is replaced, not added to.
    for env in t.fake.env.lock().unwrap().iter() {
        assert!(env.iter().filter(|(n, _)| n == ONLY_VAR).count() <= 1);
    }
}

/// 7e final re-review (carried into 7.5): `only`'s refusal of an assignment, and its help, say
/// how to give the program a variable: through `env`, which is a program.
#[tokio::test(flavor = "multi_thread")]
async fn the_assignment_refusal_says_how_to_give_a_variable() {
    let mut t = T::new().await;
    for (script, hint) in [
        ("only project -- V=1 ./prog a", "only … -- env V=1 ./prog"),
        ("only project -- V=1 W=2 ./prog", "only … -- env V=1 ./prog"),
        ("only project -- V=1", "only … -- env V=1 <program>"),
    ] {
        let (code, _, err) = t.run(script).await;
        assert_eq!(code, 2, "{script}: {err}");
        assert!(
            err.contains(&format!("to give the program a variable: {hint}")),
            "{script}: {err}"
        );
        assert_eq!(err.lines().count(), 1, "{script}: {err}");
    }
    assert!(t.launches().is_empty());
    let (code, out, err) = t.run("help only").await;
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("env V=1"), "{out}");
}

/// 7e final re-review (carried into 7.5): a rule only ever applies to a program the launcher
/// starts, so `always` refuses a name the shell runs itself (a builtin, `only` included, a
/// function, an alias or a keyword), naming what it is, rather than keep a rule that never
/// applies. The whole rule is refused: nothing is added.
#[tokio::test(flavor = "multi_thread")]
async fn always_refuses_what_is_not_a_program() {
    let mut t = T::new().await;
    t.run("f() { ./inner; }\nalias ll=./prog").await;
    for (script, what) in [
        ("always cd = .", "cd is a shell builtin"),
        ("always source = .", "source is a shell builtin"),
        ("always only = .", "only is a shell builtin"),
        ("always always = .", "always is a shell builtin"),
        ("always prog f = .", "f is a shell function"),
        ("always ll = .", "ll is an alias"),
        ("always if = .", "if is a shell keyword"),
    ] {
        let (code, _, err) = t.run(script).await;
        assert_eq!(code, 2, "{script}: {err}");
        assert!(
            err.contains(&format!(
                "always: {what}; a rule narrows programs, and this never starts one"
            )),
            "{script}: {err}"
        );
    }
    assert_eq!(t.run("always").await.1, "", "no rule was added");
    let (code, _, err) = t.run("cd project").await;
    assert_eq!(code, 0, "{err}");
    assert!(err.is_empty(), "{err}");
    // A program's name is still taken.
    let (code, _, err) = t.run("always prog = .").await;
    assert_eq!(code, 0, "{err}");
    assert_eq!(t.run("always").await.1, "always prog = .\n");
}

impl T {
    /// [`Self::new`], where Fude ships a function `prog` (a file in `$FUDE_FUNCTIONS`) and a
    /// program `prog` is on `$PATH`.
    async fn shipping_prog() -> Self {
        use std::os::unix::fs::PermissionsExt;
        let mut t = Self::new().await;
        for folder in ["functions", "bin"] {
            std::fs::create_dir(t.dir.path().join(folder)).unwrap();
        }
        std::fs::write(t.dir.path().join("functions/prog"), "").unwrap();
        let prog = t.dir.path().join("bin/prog");
        std::fs::write(&prog, "").unwrap();
        std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o755)).unwrap();
        let dir = t.dir.path().display().to_string();
        t.run(&format!(
            "FUDE_FUNCTIONS='{dir}/functions' PATH='{dir}/bin'"
        ))
        .await;
        t
    }
}

/// A function Fude ships dresses up the program of its name (`ls`), so `only` narrows the
/// program itself, never the function: also when the user has put another function or an alias
/// in its place.
#[tokio::test(flavor = "multi_thread")]
async fn only_runs_the_program_behind_a_shipped_function() {
    for put in ["prog() { ./inner; }", "alias prog=./inner"] {
        let mut t = T::shipping_prog().await;
        t.run("shopt -s expand_aliases").await;
        t.run(put).await;
        let (code, _, err) = t.run("only project -- prog a 'b c'").await;
        assert_eq!(code, 0, "{put}: {err}");
        let l = t.launches();
        assert_eq!(l.len(), 1, "{put}: {l:?}");
        assert_eq!(l[0].program.file_name().unwrap(), "prog", "{put}");
        assert_eq!(l[0].args, ["a", "b c"], "{put}");
        assert_eq!(
            l[0].narrowing.as_ref().unwrap().folders,
            [t.cwd().join("project")],
            "{put}"
        );
        // Fude's marker variable never reaches the program.
        assert!(
            !t.fake.env.lock().unwrap()[0]
                .iter()
                .any(|(n, _)| n.starts_with("__FUDE")),
            "{put}"
        );
    }
}

/// `always` takes such a name too: its rule applies to the program, which the function starts.
#[tokio::test(flavor = "multi_thread")]
async fn always_takes_a_shipped_functions_name() {
    let mut t = T::shipping_prog().await;
    t.run("prog() { command prog x; }").await;
    let (code, _, err) = t.run("always prog = project").await;
    assert_eq!(code, 0, "{err}");
    t.run("prog").await;
    let l = t.launches();
    assert_eq!(l.len(), 1, "{l:?}");
    assert_eq!(l[0].args, ["x"]);
    assert!(l[0].by_rule);
    assert_eq!(
        l[0].narrowing.as_ref().unwrap().folders,
        [t.cwd().join("project")]
    );
}

/// `only` reaches past the function through `command`; a function or alias of that name would
/// run in the shell itself, with the shell's whole view, so `only` refuses. (An interactive
/// shell expands aliases in the text `only` runs.)
#[tokio::test(flavor = "multi_thread")]
async fn only_refuses_when_command_is_not_the_builtin() {
    for (put, what) in [
        ("command() { ./inner; }", "a shell function"),
        ("alias command=eval", "an alias"),
        ("alias command='eval '", "an alias"),
    ] {
        let mut t = T::shipping_prog().await;
        t.run("shopt -s expand_aliases; prog() { ./inner; }").await;
        t.run(put).await;
        let (code, _, err) = t.run("only project -- prog").await;
        assert_eq!(code, 2, "{put}: {err}");
        assert!(
            err.contains(&format!("only: command is {what}")),
            "{put}: {err}"
        );
        assert!(t.launches().is_empty(), "{put}");
    }
}

/// Nor does `only` start whatever program is called `command` when the builtin is off.
#[tokio::test(flavor = "multi_thread")]
async fn only_refuses_when_the_command_builtin_is_off() {
    let mut t = T::shipping_prog().await;
    t.run("prog() { ./inner; }; enable -n command").await;
    let (code, _, err) = t.run("only project -- prog").await;
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("only: command is turned off"), "{err}");
    assert!(t.launches().is_empty());
}

/// A name that `command` would read as its option is no shipped one: the word after it would
/// run in the shell itself, a builtin too.
#[tokio::test(flavor = "multi_thread")]
async fn a_shipped_name_is_never_an_option() {
    for name in ["-p", "--"] {
        let mut t = T::shipping_prog().await;
        std::fs::write(t.dir.path().join("functions").join(name), "").unwrap();
        t.run(&format!("alias -- {name}=x")).await;
        let (code, _, err) = t
            .run(&format!("only project -- {name} eval 'echo ran > outside'"))
            .await;
        assert_eq!(code, 2, "{name}: {err}");
        assert!(!t.cwd().join("outside").exists(), "{name}");
        assert!(t.launches().is_empty(), "{name}");
    }
}

/// The folder may change while `only` runs: the function is refused or passed by, never run.
#[tokio::test(flavor = "multi_thread")]
async fn a_changing_folder_never_lets_the_function_run() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let mut t = T::shipping_prog().await;
    t.run("prog() { echo ran >> outside; }").await;
    let file = t.dir.path().join("functions/prog");
    let done = std::sync::Arc::new(AtomicBool::new(false));
    let flipping = std::thread::spawn({
        let done = done.clone();
        move || {
            while !done.load(Ordering::Relaxed) {
                let _ = std::fs::remove_file(&file);
                let _ = std::fs::write(&file, "");
            }
        }
    });
    for _ in 0..2000 {
        t.run("only project -- prog").await;
    }
    done.store(true, Ordering::Relaxed);
    flipping.join().unwrap();
    assert!(!t.cwd().join("outside").exists());
}

/// Every other function is refused as before, and a file in the folder does not make a program
/// of a builtin.
#[tokio::test(flavor = "multi_thread")]
async fn a_shipped_name_excuses_no_other() {
    let mut t = T::shipping_prog().await;
    std::fs::write(t.dir.path().join("functions/cd"), "").unwrap();
    t.run("f() { ./inner; }; cd() { ./inner; }").await;
    for (script, says) in [
        ("only project -- f", "only: f is a shell function"),
        ("only project -- cd /", "only: cd is a shell builtin"),
        ("always f = project", "always: f is a shell function"),
        ("always cd = project", "always: cd is a shell builtin"),
    ] {
        let (code, _, err) = t.run(script).await;
        assert_eq!(code, 2, "{script}: {err}");
        assert!(err.contains(says), "{script}: {err}");
    }
    assert!(t.launches().is_empty());
}

/// 7e final re-review (carried into 7.5): an explicit narrowing (a typed `only`, or a
/// `__FUDE_ONLY=` value) replaces the command's `always` rule rather than narrowing it
/// further, so Fude says so in one line; with no rule for the command, or no explicit
/// narrowing, it says nothing of the kind.
#[tokio::test(flavor = "multi_thread")]
async fn an_explicit_narrowing_over_a_rule_says_it_replaces_it() {
    let mut t = T::new().await;
    t.run("always prog = .").await;
    let notice = "fude: ./prog: this narrowing replaces the rule `always prog = .` for this run";
    let (code, _, err) = t.run("only project -- ./prog").await;
    assert_eq!(code, 0, "{err}");
    assert_eq!(err.matches(notice).count(), 1, "{err}");
    assert!(!t.launches().pop().unwrap().by_rule);

    let n = Narrowing {
        folders: vec![t.cwd().join("project")],
        net: false,
    };
    let (code, _, err) = t
        .run(&format!("{ONLY_VAR}={} ./prog", quote(&n.encode())))
        .await;
    assert_eq!(code, 0, "{err}");
    assert_eq!(err.matches(notice).count(), 1, "{err}");
    assert_eq!(t.launches().pop().unwrap().narrowing, Some(n));

    for script in ["./prog", "only project -- ./other"] {
        let (_, _, err) = t.run(script).await;
        assert!(!err.contains("replaces the rule"), "{script}: {err}");
    }
}

/// Phase 7.6 spec §5.5.8: a rule that cannot be applied refuses its command (it still fails
/// closed) with one plain line, the cause as `resolve` gives it, and status 126, without
/// brush's `error: failed to execute command` prefix; nothing is launched or logged.
#[tokio::test(flavor = "multi_thread")]
async fn always_refusal_line() {
    let mut t = T::handing_off().await;
    t.run("always prog = ./nope").await;
    let (code, out, err) = t.run("./prog a").await;
    assert_eq!(code, 126);
    assert_eq!(out, "");
    assert_eq!(
        err,
        "fude: ./prog: not run: the rule \"always prog = ./nope\" cannot be applied: ./nope does not exist\n"
    );
    // Through a profile, the item as the profile wrote it; an unknown profile, `resolve`'s
    // own word.
    t.run("profile p = project ./gone; always prog = @p").await;
    let (code, _, err) = t.run("./prog").await;
    assert_eq!(code, 126);
    assert_eq!(
        err,
        "fude: ./prog: not run: the rule \"always prog = @p\" cannot be applied: ./gone does not exist\n"
    );
    t.run("always prog = @missing").await;
    let (code, _, err) = t.run("./prog").await;
    assert_eq!(code, 126);
    assert_eq!(
        err,
        "fude: ./prog: not run: the rule \"always prog = @missing\" cannot be applied: no profile @missing\n"
    );
    assert!(t.launches().is_empty());
    assert!(t.fake.values(ONLY_VAR).is_empty());
    // A folder that is there: the rule applies, and the program starts.
    t.run("always prog = project").await;
    let (code, _, _) = t.run("./prog").await;
    assert_eq!(code, 0);
    assert_eq!(t.launches().len(), 1);
}
