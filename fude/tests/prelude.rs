//! The prelude of an `&` list's Fude (phase 7.6 Task 5d, spec §5.5.3, §11 risk 1): the
//! shell's state written as shell text, applied to a fresh shell, gives the same state, as
//! brush's own builtins show it (`declare -p`, `declare -f`, `alias -p`, `set +o`,
//! `shopt -p`, `trap -p`, `pwd`, `"$@"`; not `umask`, the process's own, which reading
//! changes for a moment under the other tests). The states are those of brush's `declare`
//! fixtures (`brush-shell/tests/cases/compat/builtins/declare.yaml`: "Display vars with
//! interesting chars", "… adjacent single quotes", "… interesting chars 2", "Declare integer",
//! "Declare readonly variable", "Declare array", "Declare associative array", "Uppercase
//! attribute", "Lowercase attribute", "Capitalize attribute", "Nameref declare -p shows
//! nameref attribute", "Displaying functions", "Displaying a function with case patterns",
//! "declare -fx exports a function"), and what else a list may use: aliases, options,
//! positional parameters, ignored signals, the working directory (a caught signal is reset,
//! as in bash's subshell); values that look like code, names that are not shell names, and
//! quoted text over several lines and redirected compound commands in functions (brush patch
//! 20; the fixture "Displaying a function whose compound commands have redirections"). What
//! brush cannot write back as text (a here-document: the fixture "… with a quoted
//! here-document delimiter"), a NUL and an open coprocess make the list a task, with a line.

#![allow(clippy::unwrap_used, clippy::panic, clippy::missing_panics_doc)]

use std::sync::Arc;

use brush_core::extensions::{DefaultErrorFormatter, DefaultProcessLauncher, ShellExtensionsImpl};
use brush_core::openfiles::{OpenFile, OpenFiles};
use fude::launcher::{FudeLauncher, LaunchLog};
use fude::sumi::prelude;
use fude::{ShellOptions, build_shell};

type Host = ShellExtensionsImpl<DefaultErrorFormatter, DefaultProcessLauncher>;
type Shell = brush_core::Shell<Host>;

/// Variables whose value changes as it is read, or with the line being run: left out of the
/// comparison (both shells have them; neither value says anything about the prelude).
const VOLATILE: [&str; 9] = [
    "_",
    "PIPESTATUS",
    "LINENO",
    "RANDOM",
    "SRANDOM",
    "SECONDS",
    "EPOCHREALTIME",
    "EPOCHSECONDS",
    "BASH_COMMAND",
];

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

async fn fresh() -> Shell {
    build_shell::<Host>(&ShellOptions::default(), DefaultProcessLauncher)
        .await
        .unwrap()
}

async fn run(shell: &mut Shell, script: &str) {
    let params = shell.default_exec_params();
    let _ = shell
        .run_string(script, &brush_core::SourceInfo::default(), &params)
        .await;
}

/// Sends `shell`'s stderr to `path`.
fn errors_to(shell: &mut Shell, path: &std::path::Path) {
    let file = std::fs::File::create(path).unwrap();
    shell
        .open_files_mut()
        .set_fd(OpenFiles::STDERR_FD, OpenFile::File(Arc::new(file)));
}

/// `shell`'s state as brush's builtins print it, the volatile variables left out.
async fn state(shell: &mut Shell, dir: &std::path::Path, name: &str) -> String {
    let out = dir.join(name);
    run(
        shell,
        &format!(
            "{{ builtin declare -p; builtin declare -f; builtin alias -p; builtin set +o; \
             builtin shopt -p; builtin trap -p; builtin pwd; \
             builtin printf '<%s>' \"$@\"; builtin echo; }} > '{}' 2>&1",
            out.display()
        ),
    )
    .await;
    std::fs::read_to_string(&out)
        .unwrap()
        .lines()
        .filter(|line| {
            !VOLATILE.iter().any(|v| {
                line.split_whitespace()
                    .nth(2)
                    .is_some_and(|w| w == *v || w.starts_with(&format!("{v}=")))
            })
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The lines of `before` missing from `after` (`-`) and those of `after` missing from `before`
/// (`+`): empty when the states hold the same lines (the whole states hold the host's
/// environment, too long to read in a failure).
fn differences(before: &str, after: &str) -> String {
    let b: Vec<&str> = before.lines().collect();
    let a: Vec<&str> = after.lines().collect();
    let mut out = String::new();
    for line in b.iter().filter(|l| !a.contains(l)) {
        out.push_str(&format!("- {line}\n"));
    }
    for line in a.iter().filter(|l| !b.contains(l)) {
        out.push_str(&format!("+ {line}\n"));
    }
    // The same lines, as often (`trap -p` lists the traps in no set order).
    let (mut a, mut b) = (a, b);
    a.sort_unstable();
    b.sort_unstable();
    if out.is_empty() && a != b {
        out.push_str("a line as often in both\n");
    }
    out
}

/// Sets `setup` up in a shell, writes its prelude, applies that to a fresh shell: both
/// states, and what applying it said on stderr.
fn round_trip(setup: &str) -> (String, String, String) {
    let dir = tempfile::tempdir().unwrap();
    runtime().block_on(async {
        let mut from = fresh().await;
        run(&mut from, setup).await;
        let text = prelude::write(&from).unwrap_or_else(|e| panic!("{setup}: {e}"));
        let before = state(&mut from, dir.path(), "before").await;
        let mut to = fresh().await;
        let errors = dir.path().join("errors");
        errors_to(&mut to, &errors);
        prelude::apply(&mut to, &text).await.unwrap();
        let after = state(&mut to, dir.path(), "after").await;
        (before, after, std::fs::read_to_string(&errors).unwrap())
    })
}

/// The states set up from brush's `declare` fixtures and the rest a list may use.
fn setups(dir: &str) -> Vec<(&'static str, String)> {
    vec![
        (
            "quotes",
            String::from(
                r#"q="\"abc\""; s="a b c"; t="'"; u="a''b"; v="''"; w="'a"; x="a'"; bs='a\b'"#,
            ),
        ),
        (
            "newlines, control characters, UTF-8, empty and unset",
            String::from(
                r#"nl=$'a\nb'; ctl=$'\x03'; back=$'\x08'; esc=$(printf '\033[34mabc\033[0m'); utf='ünï 筆'; empty=''; declare unset_one; declare -a unset_arr; declare -A unset_map"#,
            ),
        ),
        (
            "indexed and associative arrays with odd keys",
            String::from(
                r#"declare -a arr=("a''b" "'" $'x\ny' ""); sparse[3]=x; sparse[10]=y; declare -A m=([k]="a''b" ["x2"]=2); m["a b"]=1; m["]"]=2; m['$x']=3; m["*"]=4; m['"']=5; m[$'n\nl']=6; m["q'q"]=7; m[ü]=8; m['\']=9; m['[']=10; m['']=11; declare -Ar ro_map=([k]=v)"#,
            ),
        ),
        (
            "attributes, readonly kept readonly",
            String::from(
                "declare -i n=10; declare -u up=abc; declare -l low=ABC; declare -c cap=hello; \
                 declare -r ro=readonly; declare -rx rox=1; declare -x ex=1; target=hello; \
                 declare -n ref=target; declare -ai ints=(1 2); declare -ra roarr=(a b)",
            ),
        ),
        (
            "functions",
            String::from(
                r#"f() { echo "$1"; }; g() { case "$1" in a|b|c) echo abc;; (d|e) echo de;; *) ;; esac; }; h() { local x=1; for i in 1 2; do echo "$i" > /dev/null; done; while false; do :; done; }; declare -fx f; declare() { builtin declare "$@"; }; set() { builtin set "$@"; }"#,
            ),
        ),
        (
            "aliases",
            String::from(r#"alias ll='ls -l' q="echo 'hi'" multi=$'echo a\necho b'"#),
        ),
        (
            "values that look like code (review of Task 5d, Minor 1 and I2)",
            String::from(
                r#"d='$HOME'; b='`id`'; c='$(echo x)'; dollar='$'; nlv=$'x\n$(y)\n`z`'; ff=$'\xff'; hv=('$(a)' '`b`' '$'); declare -A hm; hm[k]='`v`'; hm[j]='$(v)'; alias v='echo $(x) `y` $z' w=$'a\n$(b)'"#,
            ),
        ),
        (
            "functions with quoted text over lines and redirected compound commands \
             (review of Task 5d, I3)",
            String::from(
                "u() {\n  echo \"usage: u\n    -a  all\n\" 'x\n  y'\n}; \
                 r() { { :; } > /dev/null 2>&1; while false; do :; done 2>/dev/null; \
                 if true; then :; fi 2>&1; }; \
                 s() { case x in x) echo \"a\n  b\";; esac; } 3>&2",
            ),
        ),
        (
            "set -o and shopt options",
            String::from(
                "set -o errexit -o nounset -o noglob -o pipefail -o allexport; \
                 shopt -s extglob nullglob dotglob globstar; shopt -u sourcepath; \
                 e() { case x in @(a|b)) ;; esac; }",
            ),
        ),
        (
            "positional parameters",
            String::from(r#"set -- 'a b' '' $'c\nd' "'" '*'"#),
        ),
        ("ignored signals", String::from("trap '' USR1; trap '' INT")),
        ("the working directory", format!("cd '{dir}'; cd /")),
    ]
}

/// Spec §5.5.3: state in, prelude, applied to a fresh shell, state out, equal; nothing said
/// on stderr while it was applied.
#[test]
fn prelude_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path().to_str().unwrap().to_owned();
    for (what, setup) in setups(&dir) {
        let (before, after, errors) = round_trip(&setup);
        assert_eq!(differences(&before, &after), "", "{what}: {setup}");
        assert_eq!(errors, "", "{what}: {setup}");
    }
    // All at once, too.
    let all: Vec<String> = setups(&dir).into_iter().map(|(_, s)| s).collect();
    let all = all.join("; ");
    let (before, after, errors) = round_trip(&all);
    assert_eq!(differences(&before, &after), "", "{all}");
    assert_eq!(errors, "", "{all}");
}

/// As bash's subshell, the list's Fude keeps an ignored signal ignored and resets a caught
/// one: the shell's `EXIT` and `ERR` traps are not the list's.
#[test]
fn caught_traps_are_not_carried() {
    let setup = r#"trap 'echo "bye"; echo '"'"'x'"'"'' EXIT; trap 'echo err' ERR; trap '' USR1"#;
    let dir = tempfile::tempdir().unwrap();
    runtime().block_on(async {
        let mut from = fresh().await;
        run(&mut from, setup).await;
        let text = prelude::write(&from).unwrap();
        let traps: Vec<&str> = text
            .split_terminator('\0')
            .filter(|u| u.starts_with("builtin trap"))
            .collect();
        assert_eq!(traps, ["builtin trap -- '' SIGUSR1"]);
        let mut to = fresh().await;
        prelude::apply(&mut to, &text).await.unwrap();
        let out = dir.path().join("traps");
        run(&mut to, &format!("trap -p > '{}'", out.display())).await;
        assert_eq!(
            std::fs::read_to_string(&out).unwrap(),
            "trap -- '' SIGUSR1\n"
        );
    });
}

/// A readonly variable is readonly in the new shell: an assignment to it fails.
#[test]
fn readonly_stays_readonly() {
    runtime().block_on(async {
        let mut from = fresh().await;
        run(&mut from, "declare -r ro=1").await;
        let text = prelude::write(&from).unwrap();
        let mut to = fresh().await;
        let dir = tempfile::tempdir().unwrap();
        errors_to(&mut to, &dir.path().join("errors"));
        prelude::apply(&mut to, &text).await.unwrap();
        run(&mut to, "ro=2").await;
        assert_ne!(to.last_exit_status(), 0);
        assert_eq!(to.env_str("ro").as_deref(), Some("1"));
    });
}

/// What brush does not write back as it read it (a here-document: brush-parser's `Display`
/// writes its body where the line goes on and its closing word with its quotes) is not
/// carried: the list stays a task, with a line naming the function and the cause (review of
/// Task 5d, I3; ruling 76-T5d-fb).
#[test]
fn what_brush_cannot_write_stays_a_task() {
    runtime().block_on(async {
        for setup in [
            "f() {\n  cat <<EOF\nx $y\nEOF\n}",
            "f() {\n  cat <<'EOF'\nx $y\nEOF\n}",
            "f() {\n  cat <<-EOF\n\tx\n\tEOF\n}",
        ] {
            let mut from = fresh().await;
            run(&mut from, setup).await;
            let refused = prelude::write(&from).unwrap_err();
            assert_eq!(
                refused.line(),
                "fude: the list runs inside this shell: f: a here-document cannot be passed on yet",
                "{setup}"
            );
            assert_eq!(refused.function.as_deref(), Some("f"), "{setup}");
        }
        // A list's text is as brush writes it (`ao_list.to_string()`).
        let from = fresh().await;
        let written = |text: &str| {
            let program = from.parse_string(text).unwrap();
            program.complete_commands[0].0[0].0.to_string()
        };
        for list in [
            "{ echo a; sleep 1; }",
            "a && b || c",
            "f",
            "for i in 1 2; do echo $i; done",
            "{ make; } > log 2>&1",
            "while false; do :; done 2>/dev/null",
            "{ echo \"a\n  b\"; }",
        ] {
            assert!(
                prelude::carries_list(&from, &written(list)).is_ok(),
                "{list}"
            );
        }
        let refused = prelude::carries_list(&from, &written("{ cat <<EOF\nx\nEOF\n}")).unwrap_err();
        assert_eq!(
            refused.line(),
            "fude: the list runs inside this shell: a here-document cannot be passed on yet"
        );
        assert_eq!(refused.function, None);
    });
}

/// Review of Task 5d, I2 (ruling of fix round 1): names are data. A variable whose name is not
/// a shell name (brush takes any name from its environment) is left out, and an alias is
/// written as one quoted word, so no name or value runs as code in the list's Fude: nothing
/// is touched, nothing is said, and the aliases come back as they were.
#[test]
fn hostile_names_run_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().display().to_string();
    runtime().block_on(async {
        let mut from = fresh().await;
        let odd = [
            format!("x;touch {d}/p1"),
            format!("$(touch {d}/p2)"),
            format!("`touch {d}/p3`"),
            String::from("my-var"),
            String::from("a.b"),
            String::from("x\ny"),
            String::from("$"),
            String::from("1x"),
        ];
        for name in &odd {
            from.env_mut()
                .set_global(name, brush_core::variables::ShellVariable::new("v"))
                .unwrap();
        }
        run(
            &mut from,
            &format!(
                "alias 'a;touch {d}/p4=ls' '$(touch {d}/p5)=ls' '`touch {d}/p6`=ls' \
                 \"v=echo \\$(touch {d}/p7) \\`touch {d}/p8\\` \\$x\" $'n\\nl=a\\nb' 'q=it'\\''s'"
            ),
        )
        .await;
        let text = prelude::write(&from).unwrap();
        for name in &odd {
            let written = format!(" {name}=");
            assert!(!text.contains(&written), "{name:?} is written: {text:?}");
        }
        let before = state(&mut from, dir.path(), "before").await;
        let mut to = fresh().await;
        let errors = dir.path().join("errors");
        errors_to(&mut to, &errors);
        prelude::apply(&mut to, &text).await.unwrap();
        let after = state(&mut to, dir.path(), "after").await;
        for n in 1..=8 {
            assert!(
                !dir.path().join(format!("p{n}")).exists(),
                "p{n} was touched"
            );
        }
        assert_eq!(std::fs::read_to_string(&errors).unwrap(), "");
        let aliases = |s: &str| -> Vec<String> {
            s.lines()
                .filter(|l| l.starts_with("alias "))
                .map(String::from)
                .collect()
        };
        assert_eq!(aliases(&before), aliases(&after));
        assert!(aliases(&after).len() >= 6, "{after}");
    });
}

/// Review of Task 5d, I2: a unit that holds a NUL would be cut in two where the units are
/// split, and what follows the NUL run as a unit of its own; and brush keeps a NUL in a value
/// (`printf -v`) but reads `$'\0'` back as the string's end. So a state with a NUL is not
/// written: the list stays a task, with a line naming where it is.
#[test]
fn a_nul_is_not_written() {
    runtime().block_on(async {
        for (setup, line) in [
            ("printf -v x 'a\\0b'", "the variable x holds a NUL"),
            (
                "printf -v x 'a\\0b'; declare -a arr=(\"$x\"); unset x",
                "the variable arr holds a NUL",
            ),
            (
                "printf -v x 'a\\0b'; declare -A m=([\"$x\"]=1); unset x",
                "the variable m holds a NUL",
            ),
            (
                "printf -v x 'a\\0b'; alias \"n=$x\"; unset x",
                "the alias n holds a NUL",
            ),
            (
                "printf -v x 'a\\0b'; set -- \"$x\"; unset x",
                "a positional parameter holds a NUL",
            ),
            (
                "printf -v x 'a\\0b'; eval \"f() { echo '$x'; }\"; unset x",
                "f: it holds a NUL",
            ),
        ] {
            let mut from = fresh().await;
            run(&mut from, setup).await;
            assert_eq!(
                prelude::write(&from).unwrap_err().line(),
                format!("fude: the list runs inside this shell: {line}"),
                "{setup}"
            );
        }
    });
    let mut policy = fude::narrow::Policy::default();
    policy.set_profile("work", vec![String::from("a\0b")]);
    assert_eq!(
        prelude::policy_text(&policy).unwrap_err().line(),
        "fude: the list runs inside this shell: the shell's state holds a NUL"
    );
}

/// Spec §5.5.3 step 4: a coprocess cannot be carried; while one is open the list runs as a
/// task, with a line saying so.
#[test]
fn coprocess_falls_back_to_a_task() {
    runtime().block_on(async {
        let mut shell = fresh().await;
        assert!(prelude::write(&shell).is_ok());
        run(&mut shell, "coproc { read -r x; }").await;
        let refused = prelude::write(&shell).unwrap_err();
        assert_eq!(
            refused.line(),
            "fude: the list runs inside this shell: a coprocess is open"
        );
    });
}

/// Fude's `profile`s and `always` rules as the units Fude's launcher puts before a prelude:
/// lines a Fude reads back, its words quoted.
#[test]
fn the_policy_is_written_as_lines() {
    let mut policy = fude::narrow::Policy::default();
    policy.set_profile("work", vec![String::from("~/w"), String::from("a b")]);
    policy.add_rule(fude::narrow::Rule {
        commands: vec![String::from("ls")],
        items: vec![String::from("@work")],
    });
    assert_eq!(
        prelude::policy_text(&policy).as_deref(),
        Ok("builtin profile work = '~/w' 'a b'\0builtin always ls = @work\0")
    );
}

/// `fude --list` (phase 7.6 Task 5d): what comes on its `list` is `LEN\n`, the prelude and the
/// list; the prelude is applied, then the list runs, `exit` and its `EXIT` trap included; its
/// status is the list's. A text that is not whole runs nothing.
#[test]
fn a_list_runs_after_its_prelude() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    runtime().block_on(async {
        let mut from = fresh().await;
        run(
            &mut from,
            "x=5; f() { echo \"f$x\"; }; trap 'echo shell-exit' EXIT",
        )
        .await;
        let prelude = prelude::write(&from).unwrap();
        let list = format!(
            "trap 'echo list-exit >> {0}' EXIT; f > {0}; exit 3",
            out.display()
        );
        let text = format!("{}\n{prelude}{list}", prelude.len());
        let mut to = fresh().await;
        assert_eq!(prelude::run_list(&mut to, &text).await, Ok(3));
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "f5\nlist-exit\n");

        let mut to = fresh().await;
        let torn = &text[..text.len() - list.len() - 1];
        assert_eq!(
            prelude::run_list(&mut to, torn).await,
            Err(String::from("fude: --list: the list did not come whole"))
        );
        assert_eq!(
            prelude::run_list(&mut to, "x\ny").await,
            Err(String::from("fude: --list: the list did not come whole"))
        );
    });
}

/// Final fix wave, T5d re-review: after the functions every unit runs its builtin with
/// `builtin`, so a function named `builtin` would run at each of them (and, once
/// `expand_aliases` is set, an alias named so): while one exists, the list runs inside the
/// shell, with a line saying why, and nothing of it runs at the list's start.
#[test]
fn a_builtin_named_builtin_keeps_the_list_in_the_shell() {
    runtime().block_on(async {
        let mut from = fresh().await;
        run(&mut from, "builtin() { command builtin \"$@\"; }").await;
        let refused = prelude::write(&from).unwrap_err();
        assert_eq!(
            refused.line(),
            "fude: the list runs inside this shell: builtin: a function named builtin would run in \
             the prelude's place"
        );
        assert_eq!(refused.function.as_deref(), Some("builtin"));
        let mut from = fresh().await;
        run(
            &mut from,
            "shopt -s expand_aliases; alias builtin='echo x; builtin'",
        )
        .await;
        let refused = prelude::write(&from).unwrap_err();
        assert_eq!(
            refused.line(),
            "fude: the list runs inside this shell: an alias named builtin would run in the \
             prelude's place"
        );
        // Other names are carried as before.
        let mut from = fresh().await;
        run(&mut from, "built() { :; }; alias built=ls").await;
        assert!(prelude::write(&from).is_ok());
    });
}

/// Final fix wave, T5d m3 (the narrowing invariant is fail-closed): a policy unit (`builtin
/// profile`, `builtin always`) that fails in the list's Fude stops the list before it runs,
/// with a line and status 126, so none of its programs runs un-narrowed. Here the list's
/// Fude has `always` turned off (`enable -n`, a state a prelude does not carry).
#[test]
fn a_failed_policy_unit_stops_the_list() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    let errors = dir.path().join("errors");
    runtime().block_on(async {
        let mut policy = fude::narrow::Policy::default();
        policy.add_rule(fude::narrow::Rule {
            commands: vec![String::from("ls")],
            items: vec![String::from("/tmp")],
        });
        let from = fresh().await;
        let prelude = prelude::policy_text(&policy).unwrap() + &prelude::write(&from).unwrap();
        let list = format!("echo ran > {}", out.display());
        let text = format!("{}\n{prelude}{list}", prelude.len());
        // A Fude with its own builtins (`profile`, `always`).
        type Fude =
            ShellExtensionsImpl<DefaultErrorFormatter, FudeLauncher<DefaultProcessLauncher>>;
        let fude = || async {
            let launcher = FudeLauncher::new(DefaultProcessLauncher, LaunchLog::default(), false);
            fude::build_fude_shell::<Fude>(&ShellOptions::default(), launcher)
                .await
                .unwrap()
        };
        // Whole, the list runs.
        let mut to = fude().await;
        assert_eq!(prelude::run_list(&mut to, &text).await, Ok(0));
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "ran\n");
        std::fs::remove_file(&out).unwrap();
        let mut to = fude().await;
        let params = to.default_exec_params();
        let _ = to
            .run_string(
                "enable -n always",
                &brush_core::SourceInfo::default(),
                &params,
            )
            .await;
        let file = std::fs::File::create(&errors).unwrap();
        to.open_files_mut()
            .set_fd(OpenFiles::STDERR_FD, OpenFile::File(Arc::new(file)));
        assert_eq!(prelude::run_list(&mut to, &text).await, Ok(126));
        assert!(!out.exists());
        let said = std::fs::read_to_string(&errors).unwrap();
        assert!(
            said.contains("fude: --list: the policy could not be set; the list does not run"),
            "{said}"
        );
    });
}
