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
use fude::launcher::{FudeLauncher, LaunchLog, LaunchRecord};
use fude::narrow::{Narrowing, ONLY_VAR, Policy, quote};

/// A launch's environment.
type Env = Vec<(String, String)>;

/// Starts nothing; remembers the environment each launch got.
#[derive(Clone, Default)]
struct Fake {
    env: Arc<Mutex<Vec<Env>>>,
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
        Self::with_launcher(|l| l).await
    }

    /// With a launcher that hands each narrowing on, as it does on Sumi.
    async fn handing_off() -> Self {
        Self::with_launcher(|l| l.handing_off(true)).await
    }

    async fn with_launcher(f: impl FnOnce(FudeLauncher<Fake>) -> FudeLauncher<Fake>) -> Self {
        let fake = Fake::default();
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

#[tokio::test(flavor = "multi_thread")]
async fn only_reaches_programs_started_by_functions() {
    let mut t = T::new().await;
    t.run("f() { ./inner; }; only project -- f").await;
    let l = t.launches();
    assert_eq!(l.len(), 1);
    assert_eq!(
        l[0].narrowing.as_ref().unwrap().folders,
        [t.cwd().join("project")]
    );
    // Outside `only`, the same function's program is not narrowed.
    t.run("f").await;
    assert_eq!(t.launches()[1].narrowing, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_refuses_bad_input_and_runs_nothing() {
    let mut t = T::new().await;
    for (script, msg) in [
        ("only . ./prog", "usage"),
        ("only . --", "no command"),
        ("only @nope -- ./prog", "no profile @nope"),
        ("only ./missing -- ./prog", "no such folder"),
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

/// Plan 7e Task 4: the paths a narrowed program's view keeps on Sumi: the folders, and what a
/// program always gets (programs, the account query); a folder inside another, or inside what
/// is always kept, goes (a view's keeps may not overlap), and `/` keeps everything.
#[test]
fn a_narrowed_view_keeps_the_folders_and_what_a_program_always_gets() {
    assert_eq!(fude::narrow::ALWAYS_KEPT, ["/boot", "/svc/accounts"]);
    let keeps = |folders: &[&str]| {
        Narrowing {
            folders: folders.iter().map(PathBuf::from).collect(),
            net: true,
        }
        .keeps()
    };
    assert_eq!(keeps(&[]), ["/boot", "/svc/accounts"]);
    assert_eq!(keeps(&["/tmp/a"]), ["/boot", "/svc/accounts", "/tmp/a"]);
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
            "/boot",
            "/home/test/src",
            "/svc/accounts",
            "/tmp/a",
            "/tmp/ab"
        ]
    );
    assert_eq!(keeps(&["/svc"]), ["/boot", "/svc"]);
    assert_eq!(keeps(&["/tmp", "/"]), ["/"]);
    // What the builtin or a rule resolved is absolute and normalised already, and a handed-on
    // folder with a `.`, `..` or empty name never gets here: it doesn't decode
    // (`a_hand_off_that_is_not_plain_does_not_decode`), so the command is refused.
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
        let keeps = back.unwrap().keeps();
        assert_eq!(
            keeps,
            ["/boot", "/svc/accounts", folder.to_str().unwrap()],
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
    let mut keeps = vec!["/boot".to_owned(), "/svc/accounts".to_owned()];
    keeps.extend(want.folders.iter().map(|f| f.to_str().unwrap().to_owned()));
    keeps.sort_by(|a, b| std::path::Path::new(a).cmp(std::path::Path::new(b)));
    assert_eq!(got.keeps(), keeps);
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
/// rule; it never runs with everything.
#[tokio::test(flavor = "multi_thread")]
async fn a_rule_that_does_not_resolve_starts_nothing() {
    let mut t = T::handing_off().await;
    t.run("always prog = . @nope\nprofile loop = @loop\nalways other = @loop")
        .await;
    for (script, msg) in [
        ("./prog a", "rule `always prog = . @nope`: no profile @nope"),
        (
            "./sub/other",
            "rule `always other = @loop`: profile @loop refers to itself",
        ),
    ] {
        let (code, _, err) = t.run(script).await;
        assert_ne!(code, 0, "{script}");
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
