use super::*;
use std::io::Write;
use std::process::{Command, Output, Stdio};
use std::sync::OnceLock;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// A new scratch folder for one test.
fn scratch(name: &str) -> PathBuf {
    let dir = root().join("target/xtask-tests/awk").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn must(cmd: &mut Command) -> Output {
    let out = cmd.output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{cmd:?}: {said}");
    out
}

/// awk for the Mac, from the sources that Sumi's is built from. It stops at the first access
/// outside its memory and the first undefined step.
fn host_awk() -> &'static Path {
    static AWK: OnceLock<PathBuf> = OnceLock::new();
    AWK.get_or_init(|| {
        let dir = scratch("host");
        let files = sources(&root(), &dir.join("src")).unwrap();
        let awk = dir.join("awk");
        must(
            Command::new(crate::doctor::CLANG)
                .args(["-O1", "-g", "-w", "-fsanitize=address,undefined"])
                .arg("-fsanitize=float-cast-overflow")
                .arg("-fno-sanitize-recover=all")
                .args(files)
                .arg("-o")
                .arg(&awk)
                .arg("-lm"),
        );
        awk
    })
}

/// Runs awk with `args` in `dir` on `input`: its status, output and errors.
fn run_in(dir: &Path, args: &[&str], input: &[u8]) -> (i32, Vec<u8>, String) {
    let mut child = Command::new(host_awk())
        .args(args)
        .current_dir(dir)
        .env("LC_ALL", "en_US.UTF-8")
        .env("ASAN_OPTIONS", "detect_leaks=0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let input = input.to_vec();
    // A program that stops early leaves its input: no error of ours.
    let writer = std::thread::spawn(move || drop(stdin.write_all(&input)));
    let out = child.wait_with_output().unwrap();
    writer.join().unwrap();
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    (out.status.code().unwrap_or(-1), out.stdout, err)
}

fn run(args: &[&str], input: &[u8]) -> (i32, Vec<u8>, String) {
    run_in(&root().join("target"), args, input)
}

/// awk must end well and say nothing but `output`.
#[track_caller]
fn gives(args: &[&str], input: impl AsRef<[u8]>, output: &str) {
    let (status, out, err) = run(args, input.as_ref());
    assert_eq!((status, err.as_str()), (0, ""), "{args:?}");
    let out = String::from_utf8_lossy(&out);
    assert!(out == output, "{args:?} gave {:.300}", out);
}

#[test]
fn the_sources_are_upstreams_with_every_patch() {
    let dir = scratch("sources").join("src");
    // A second time over the first: a patch is never applied to a patched file.
    sources(&root(), &dir).unwrap();
    let files = sources(&root(), &dir).unwrap();
    let names: Vec<_> = files
        .iter()
        .map(|f| f.file_name().unwrap().to_str().unwrap())
        .collect();
    let all = "awkgram.tab.c b.c lex.c lib.c main.c math.c parse.c proctab.c run.c tran.c";
    assert_eq!(names.join(" "), all);
    let text = |dir: &Path| -> String {
        let read = |name| fs::read_to_string(dir.join(name)).unwrap();
        ["b.c", "lex.c", "lib.c", "run.c", "tran.c"]
            .map(read)
            .concat()
    };
    let (patched, upstream) = (text(&dir), text(&root().join(SOURCE)));
    assert!(!upstream.contains("Sumi"));
    let list = fs::read_to_string(root().join(SOURCE).join("SUMI.md")).unwrap();
    let patches = fs::read_dir(root().join(SOURCE).join(SUMI).join("patches")).unwrap();
    let mut patches: Vec<String> = patches
        .map(|p| p.unwrap().file_name().into_string().unwrap())
        .collect();
    patches.sort();
    for (n, name) in (1..).zip(&patches) {
        assert!(name.starts_with(&format!("{n:04}-")), "{name}");
        assert!(patched.contains(&format!("Sumi patch {n}")), "{name}");
        assert!(list.contains(&format!("\n{n}. **`{name}`**")), "{name}");
    }
    assert!(!list.contains(&format!("\n{}. **`", patches.len() + 1)));
}

/// `proctab.c` is what upstream's `maketab` makes of the kept `awkgram.tab.h`.
#[test]
fn the_table_of_functions_fits_the_grammar() {
    let dir = scratch("maketab");
    let (source, made) = (root().join(SOURCE), root().join(SOURCE).join(SUMI));
    let maketab = dir.join("maketab");
    let mut cc = Command::new(crate::doctor::CLANG);
    must(
        cc.arg("-I")
            .arg(&made)
            .arg(source.join(MAKETAB))
            .arg("-o")
            .arg(&maketab),
    );
    let table = must(Command::new(&maketab).arg(made.join("awkgram.tab.h"))).stdout;
    assert!(table == fs::read(made.join("proctab.c")).unwrap());
}

/// GPL code is never copied into the repository. A parser from bison would bring its notice.
#[test]
fn no_file_is_under_the_gpl() {
    let source = root().join(SOURCE);
    for dir in [
        source.clone(),
        source.join(SUMI),
        source.join(SUMI).join("patches"),
    ] {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                let text = String::from_utf8_lossy(&fs::read(&path).unwrap()).to_lowercase();
                assert!(!text.contains("general public"), "{}", path.display());
                assert!(!text.contains("bison parser"), "{}", path.display());
            }
        }
    }
}

/// The parser's stack grows from 200 levels to 10,000. Past that, and at a syntax error, awk
/// says so and runs nothing.
#[test]
fn it_refuses_what_it_cannot_parse() {
    let nested = |n: usize| format!("BEGIN {{ print {}1{} }}", "(".repeat(n), ")".repeat(n));
    for depth in [150, 250, 3000] {
        gives(&[&nested(depth)], "", "1\n");
    }
    for (program, says) in [
        (nested(12_000), "yacc stack overflow at source line 1"),
        (
            "BEGIN { print 1 }\nEND { print 2 +* 3 }".into(),
            "syntax error at source line 2",
        ),
        ("BEGIN { print 1; if (x print }".into(), "missing )"),
    ] {
        let (status, out, err) = run(&[&program], b"");
        assert_eq!((status, out.len()), (2, 0), "{says}");
        assert!(err.contains(says), "{says}: {err:.300}");
    }
}

const TOTALS: &str = "{ t[$1] += $2 } END { for (k in t) printf \"%s %.2f\\n\", k, t[k] }";

#[test]
fn it_adds_up_by_customer() {
    let rows = "Bakker\t12.50\nde Vries\t100\nBakker\t7.25\nde Vries\t0.75\n";
    let (status, out, _) = run(&["-F\t", TOTALS], rows.as_bytes());
    let out = String::from_utf8(out).unwrap();
    let mut lines: Vec<&str> = out.lines().collect();
    lines.sort();
    assert_eq!(
        (status, lines),
        (0, vec!["Bakker 19.75", "de Vries 100.75"])
    );
    gives(
        &["-F,", "{ s += $2 } END { print s }"],
        "a,1.5,x\nb,2,y\n",
        "3.5\n",
    );
    gives(
        &["--csv", "{ print $2 }"],
        "a,\"b, \"\"c\"\"\",d\n",
        "b, \"c\"\n",
    );
    let rows: String = (1..=5000).map(|i| format!("c{},{i}\n", i % 7)).collect();
    let count = "{ n[$1]++; t += $2 } END { print NR, length(n), t }";
    gives(&["-F,", count], rows, "5000 7 12502500\n");
}

#[test]
fn it_takes_odd_input() {
    gives(&["{ n++ } END { print n + 0, NR }"], "", "0 0\n");
    let long = format!("{}\t2.5\nz\t1\n", "x".repeat(1 << 20));
    gives(
        &["-F\t", "{ print length($1), $2 }"],
        long,
        "1048576 2.5\n1 1\n",
    );
    // Each byte that is no UTF-8 counts as a letter, and goes through as it is.
    let (status, out, err) = run(&["{ print length($1); print }"], b"a\xffb\xc3 2\n");
    assert_eq!(
        (status, out.as_slice(), err.as_str()),
        (0, &b"4\na\xffb\xc3 2\n"[..], "")
    );
    let (status, out, err) = run(&["{ print }", "no-such-file"], b"");
    assert_eq!((status, out.len()), (2, 0));
    assert!(err.contains("can't open file no-such-file"), "{err}");
}

/// The Mac's Dutch writes a comma in a number. awk must neither read nor write one.
#[test]
fn a_point_stays_a_point() {
    let out = must(
        Command::new(host_awk())
            .arg("BEGIN { x = \"1.5\"; print x * 2.5, 1 / 4; printf \"%.2f\\n\", \"3,7\" }")
            .env("LC_ALL", "nl_NL.UTF-8"),
    );
    assert_eq!(out.stdout, b"3.75 0.25\n3.00\n");
}

/// Patch 1: at once, with a message and a status, and what was printed before is not lost.
#[test]
fn it_says_that_it_starts_no_programs() {
    let dir = scratch("programs");
    for (program, command) in [
        ("{ print $1 | \"touch made\" }", "touch made"),
        ("{ \"touch made\" | getline x }", "touch made"),
        ("{ \"touch made\" | getline }", "touch made"),
        ("{ system(\"touch made\") }", "touch made"),
        ("{ system(\"\") }", ""),
    ] {
        let program = format!(
            "BEGIN {{ print \"kept\" > \"file\"; print \"first\" }} {program} END {{ print \"after\" }}"
        );
        let (status, out, err) = run_in(&dir, &[&program], b"row\n");
        assert_eq!((status, out.as_slice()), (2, &b"first\n"[..]), "{program}");
        let says = format!("cannot run \"{command}\": awk cannot start other programs on Sumi yet");
        assert!(err.contains(&says), "{program}: {err}");
        assert_eq!(fs::read(dir.join("file")).unwrap(), b"kept\n", "{program}");
        assert!(!dir.join("made").exists(), "{program}");
    }
}

/// Patches 2 to 8: each of these left awk's memory, or read what was freed, before its patch.
#[test]
fn it_stays_inside_its_memory() {
    // 2: a long field with letters of two bytes, and a format that ends in a `%`.
    let e = "é".repeat(20_000);
    gives(
        &["{ printf \"%-3s|%2s\\n\", $1, $1 }"],
        &e,
        &format!("{e}|{e}\n"),
    );
    let wide = format!("{}é\n", " ".repeat(89_999));
    gives(&["BEGIN { printf \"%0+90000s\\n\", \"é\" }"], "", &wide);
    gives(&["BEGIN { printf \"%0+90000c\\n\", \"é\" }"], "", &wide);
    gives(&["BEGIN { printf \"%.-99999s|\\n\", \"é\" }"], "", "é|\n");
    gives(&["BEGIN { printf \"%.-9c|\\n\", \"é\" }"], "", "é|\n");
    let row = "é".repeat(4000);
    gives(
        &["{ s = s $0 } END { printf \"%-3s\\n\", s }"],
        format!("{row}\n").repeat(4),
        &format!("{}\n", row.repeat(4)),
    );
    let (status, out, err) = run(&["BEGIN { printf \"%\", 3 }"], b"");
    assert_eq!((status, out.as_slice()), (0, &b"%3"[..]), "{err}");
    // 3: a function whose last value is in its own array.
    gives(
        &["function f(a, l) { l[1] = 2 } BEGIN { f(1); print \"done\" }"],
        "",
        "done\n",
    );
    // 4: a row that fills the room for fields to the last byte.
    let row = "a\t".repeat(4096);
    gives(&["-F\t", "{ print NF }"], &row, "4097\n");
    let mixed = format!("{0}a,\nb\n{0}a,\n", "a,".repeat(5000));
    gives(
        &["BEGIN { FS = \",+\" } { print NF; FS = \",\" }"],
        &mixed,
        "5002\n1\n5002\n",
    );
    // 5: classes of every length, a `\` at the end, and one that is never closed.
    let classes =
        "BEGIN { for (i = 0; i < 300; i++) { s = s \"z\"; r = \"[[:print:][:alnum:]\" s \"]\"
        n += \"b\" ~ r; n += \"z\" ~ (\"[\" s \"]\") } print n, \"a\\\\\" ~ \"a\\\\\" }";
    gives(&[classes], "", "600 1\n");
    let range = "BEGIN { for (i = 80; i < 220; i++) n += \"Ā\" ~ (\"[Ā-\" sprintf(\"%c\", 256 + i) \"]\"); print n }";
    gives(&[range], "", "140\n");
    // The room for a class grows and stays, so each length needs a new awk.
    for n in 0..12 {
        let class = format!(
            "BEGIN {{ print \"😀\" ~ /[[:print:]{}😀]/ }}",
            "z".repeat(n)
        );
        gives(&[&class], "", "1\n");
    }
    for open in ["[[.", "[[="] {
        let (status, _, err) = run(&[&format!("BEGIN {{ print \"a\" ~ \"{open}\" }}")], b"");
        assert_eq!(status, 2, "{err}");
        assert!(err.contains("nonterminated character class"), "{err}");
    }
    // 6: a loop over an array that deletes others, or all.
    let others = "BEGIN { for (i = 0; i < 60; i++) a[i]; for (k in a) { n++; for (j in a) if (j != k) delete a[j] }
        print n, length(a); for (k in a) delete a; print length(a) }";
    gives(&[others], "", "1 1\n0\n");
    let leaves = "BEGIN { a[1]; a[2]; for (i = 0; i < 3; i++) { for (k in a) { n++; break } m++ } print n, m }";
    gives(&[leaves], "", "3 3\n");
    // 7: a number as RS and CONVFMT, where a text was before.
    let rs = "{ RS = \"x\"; RS = 5; print $2 }";
    gives(&["-F\t", rs], "a\tb\nc\td5", "b\nd\n");
    let convfmt = "BEGIN { CONVFMT = \"%d\"; CONVFMT = 5; print (0.5 \"\") }";
    gives(&[convfmt], "", "0.5\n");
    // 8: names, numbers and texts of every length around the first room for them.
    for word in ["abcd", "abcde", "abcdef", "1234", "12345", "123456"] {
        gives(&[word], "", "");
    }
    for n in 90..110 {
        let name = "n".repeat(n);
        gives(
            &[&format!(
                "BEGIN {{ {name} = 1{}; print {name} > 0 }}",
                "0".repeat(n)
            )],
            "",
            "",
        );
    }
    for n in 480..520 {
        let text = "t".repeat(n);
        gives(
            &[&format!("BEGIN {{ print \"{text}\\u1F600\" }}")],
            "",
            &format!("{text}😀\n"),
        );
    }
}

/// Patch 9: numbers that fit in no `int`. The answers are the same on both of Sumi's processors.
#[test]
fn it_takes_numbers_too_large_for_an_int() {
    let part = |args: &str| format!("{{ print \"[\" substr(\"abcdef\", {args}) \"]\" }}");
    for (args, says) in [
        ("2, $1", "[bcdef]\n"),
        ("$1", "[]\n"),
        ("$1, 2", "[]\n"),
        ("-$1", "[abcdef]\n"),
        ("2, -$1", "[]\n"),
        ("1.9, 2.9", "[ab]\n"),
        ("7", "[]\n"),
        ("6, 1", "[f]\n"),
        ("\"+nan\" + 0, 2", "[ab]\n"),
        ("2, \"+nan\" + 0", "[]\n"),
    ] {
        for n in ["1e10\n", "2147483648\n", "1e300\n"] {
            gives(&[&part(args)], n, says);
        }
    }
    gives(
        &["BEGIN { printf \"%*d|%-*d|%*d|%.*f\\n\", 3, 7, 3, 7, -3, 7, 1, 2.75 }"],
        "",
        "  7|7  |7  |2.8\n",
    );
    let width = "a width of";
    let field = "out of range field";
    for (program, input, says) in [
        ("{ printf \"%*s\", $1, 1 }", "2147483647", width),
        ("{ printf \"%*s\", $1, 1 }", "-2147483648", width),
        ("{ printf \"%*s\", $1, 1 }", "1e10", width),
        ("{ printf \"%2147483647s\", 1 }", "x", width),
        ("{ printf \"%-2147483648s\", 1 }", "x", width),
        ("{ printf \"%99999999999999999999s\", \"é\" }", "x", width),
        ("{ print $($1) }", "2147483647", field),
        ("{ print $($1) }", "1e10", field),
        ("{ print $($1) }", "-1e10", field),
        ("{ NF = $1 }", "2147483647", field),
    ] {
        let (status, out, err) = run(&[program], input.as_bytes());
        assert_eq!((status, out.len()), (2, 0), "{program} {input}: {err}");
        assert!(err.contains(says), "{program} {input}: {err}");
    }
}

/// Patch 9: joining two texts of 1 GiB wrote the second one past its room.
#[test]
#[ignore = "takes about 8 GiB of memory"]
fn it_refuses_a_text_of_2_gib() {
    let program = "BEGIN { s = \"x\"; for (i = 0; i < 31; i++) s = s s; print length(s) }";
    let (status, out, err) = run(&[program], b"");
    assert_eq!((status, out.len()), (2, 0), "{err}");
    assert!(err.contains("a text of 2 GiB or more is too long"), "{err}");
}

/// A patch that does not fit stops the build, with its name.
#[test]
fn a_patch_that_does_not_fit_is_an_error() {
    let dir = scratch("misfit");
    let patches = dir.join(SOURCE).join(SUMI).join("patches");
    fs::create_dir_all(&patches).unwrap();
    fs::write(dir.join(SOURCE).join("run.c"), "int one;\n").unwrap();
    let patch = "--- a/run.c\n+++ b/run.c\n@@ -1 +1 @@\n-int two;\n+int three;\n";
    fs::write(patches.join("0001-misfit.patch"), patch).unwrap();
    let err = sources(&dir, &dir.join("out")).unwrap_err();
    assert!(err.contains("0001-misfit.patch"), "{err}");
}

/// The two targets may be built side by side, so neither writes over the other's copy.
#[test]
fn each_target_has_its_own_copy() {
    let (arm, x86) = (out_dir(Guest::Arm), out_dir(Guest::X86));
    assert!(!Path::new(arm).starts_with(x86) && !Path::new(x86).starts_with(arm));
}
