//! Doom on Sumi (plan 7.5 Task 3; consoles spec §18.4, §18.5): doomgeneric's C, fetched at a
//! pinned commit into the git-ignored `third_party-fetched/doomgeneric` (`cargo xtask
//! fetch-doom`), built over musl with its platform functions in Rust (`user-std/doom-sumi`),
//! and the WAD the owner names in the git-ignored `conf/doom.local`. Neither the source nor the
//! WAD ever enters the repository, and an image with them is a local build only (invariant T6):
//! the Doom test image (`Ramdisk::Doom`, ruling 75-L11) and the normal image `cargo xtask
//! build` and `run` make.
//!
//! **`conf/doom.local`** holds one line `wad = /path/to/doom1.wad` (`~/` is the home folder;
//! blank lines and `#` comments are allowed). It is the owner's own file, linked in by hand:
//! xtask reads it and never writes, moves or prints it, and its errors name the file and the
//! line, never what is in it ([`parse_conf`]), as `accounts.rs` does for the accounts file.
//! **`cargo xtask test` reads it** (ruling 75-L19), a stated departure from the accounts rule
//! (the test never reads the owner's accounts): it holds a path, no secret, and the Doom boot
//! runs only where it is configured, so the suite differs between a machine with a WAD and one
//! without, and says so (`xtask: doom skipped (…)`). `SUMI_DOOM_CONF=none` runs the suite as
//! if nothing were configured; `SUMI_DOOM_CONF=<file>` reads another file.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Where doomgeneric comes from by default (`cargo xtask fetch-doom`, network once).
pub const DOOMGENERIC_URL: &str = "https://github.com/ozkl/doomgeneric";
/// The pinned commit: the newest on 2026-12-08, the day it was fetched (2026-10-11, "Merge pull
/// request #39 from yughias/compile-mingw"; GPL-2.0).
pub const DOOMGENERIC_COMMIT: &str = "e257a09527062bfb986b6e5e0780839b6cbd5b71";
/// The fetched source, relative to the repository root (git-ignored: invariant T6).
pub const FETCHED: &str = "third_party-fetched/doomgeneric";
/// The owner's file naming the WAD, relative to the repository root (git-ignored).
pub const CONF: &str = "conf/doom.local";
/// The variable that names another file instead, or `none` for "not configured".
pub const CONF_VAR: &str = "SUMI_DOOM_CONF";
/// What `cargo xtask test` (and `build`) print when Doom is not configured.
pub const SKIPPED: &str = "xtask: doom skipped (no conf/doom.local or no fetched source)";
/// Doom's Rust library: the platform functions over `sumi-posix` (ruling 75-L4).
pub const PACKAGE: &str = "doom-sumi";
/// The WAD's folder in the system image (`/sys/share/doom` on Sumi).
const WAD_DIR: &str = "share/doom";

/// Whether the image file `path` is the owner's WAD (it lies in [`WAD_DIR`]), whose host
/// path is never printed (invariant T6): an error about it names [`CONF`] instead.
pub fn is_wad(path: &str) -> bool {
    path.strip_prefix(WAD_DIR)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// doomgeneric's C files (in its `doomgeneric/` folder) Doom is built from: its `Makefile`'s
/// `SRC_DOOM` less the X11 port, `doomgeneric_xlib` (ruling 75-L12). The other ports, the SDL
/// and Allegro sound and music, and the helpers the `Makefile` leaves out are not built.
pub const SOURCES: &[&str] = &[
    "dummy",
    "am_map",
    "doomdef",
    "doomstat",
    "dstrings",
    "d_event",
    "d_items",
    "d_iwad",
    "d_loop",
    "d_main",
    "d_mode",
    "d_net",
    "f_finale",
    "f_wipe",
    "g_game",
    "hu_lib",
    "hu_stuff",
    "info",
    "i_cdmus",
    "i_endoom",
    "i_joystick",
    "i_scale",
    "i_sound",
    "i_system",
    "i_timer",
    "memio",
    "m_argv",
    "m_bbox",
    "m_cheat",
    "m_config",
    "m_controls",
    "m_fixed",
    "m_menu",
    "m_misc",
    "m_random",
    "p_ceilng",
    "p_doors",
    "p_enemy",
    "p_floor",
    "p_inter",
    "p_lights",
    "p_map",
    "p_maputl",
    "p_mobj",
    "p_plats",
    "p_pspr",
    "p_saveg",
    "p_setup",
    "p_sight",
    "p_spec",
    "p_switch",
    "p_telept",
    "p_tick",
    "p_user",
    "r_bsp",
    "r_data",
    "r_draw",
    "r_main",
    "r_plane",
    "r_segs",
    "r_sky",
    "r_things",
    "sha1",
    "sounds",
    "statdump",
    "st_lib",
    "st_stuff",
    "s_sound",
    "tables",
    "v_video",
    "wi_stuff",
    "w_checksum",
    "w_file",
    "w_main",
    "w_wad",
    "z_zone",
    "w_file_stdc",
    "i_input",
    "i_video",
    "doomgeneric",
];

/// Doom's own C flags, after [`crate::c::C_FLAGS`] (ruling 75-L12): the picture borrowed
/// (320×200, not doomgeneric's 640×400 default), Unix paths, and no warnings (doomgeneric is
/// built as it comes, as musl is: its warnings are upstream's).
pub const C_FLAGS: &[&str] = &[
    "-DDOOMGENERIC_RESX=320",
    "-DDOOMGENERIC_RESY=200",
    "-DNORMALUNIX",
    "-DLINUX",
    "-D_DEFAULT_SOURCE",
    "-w",
];

/// Doom configured: the fetched source and the owner's WAD.
#[derive(Debug, PartialEq, Eq)]
pub struct Doom {
    /// The fetched doomgeneric (its root, [`FETCHED`]).
    pub source: PathBuf,
    /// The WAD on the host (never printed).
    pub wad: PathBuf,
    /// Its file name, lowercased (`doom1.wad`): Doom tells the game by the IWAD's name.
    pub wad_name: String,
}

impl Doom {
    /// The WAD's path in the system image.
    pub fn image_wad(&self) -> String {
        format!("{WAD_DIR}/{}", self.wad_name)
    }

    /// The WAD's path on Sumi, for `doom -iwad`.
    pub fn iwad_arg(&self) -> String {
        format!("/sys/{}", self.image_wad())
    }
}

/// [`CONF_VAR`] from the environment, if set.
pub fn conf_var() -> Result<Option<String>, String> {
    match std::env::var(CONF_VAR) {
        Ok(v) => Ok(Some(v)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(e) => Err(format!("{CONF_VAR}: {e}")),
    }
}

/// Doom, if it is configured under `root`: the file `var` names ([`CONF_VAR`]: `none` is
/// "not configured"; unset, [`CONF`]) exists and names a WAD that exists, and the source is
/// fetched. `None` otherwise (Doom is skipped, not failed: plan 7.5 Task 3). A file that is
/// there but breaks its rules is an error ([`parse_conf`]).
pub fn configured(root: &Path, var: Option<&str>) -> Result<Option<Doom>, String> {
    let conf = match var {
        Some("none") => return Ok(None),
        Some(path) => root.join(path),
        None => root.join(CONF),
    };
    // A link to nowhere is "not configured" too.
    if !conf.is_file() {
        return Ok(None);
    }
    let shown = conf.strip_prefix(root).unwrap_or(&conf);
    let text = fs::read_to_string(&conf).map_err(|e| format!("{}: {e}", shown.display()))?;
    let wad = parse_conf(shown, &text)?;
    let source = root.join(FETCHED);
    if !source.is_dir() || !wad.is_file() {
        return Ok(None);
    }
    let wad_name = wad
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| format!("{}: the WAD's file name is not UTF-8", shown.display()))?;
    Ok(Some(Doom {
        source,
        wad,
        wad_name,
    }))
}

/// The WAD `text` (the file `conf`'s) names. Errors name `conf` and the line, and never quote
/// the text (ruling 75-L19).
pub fn parse_conf(conf: &Path, text: &str) -> Result<PathBuf, String> {
    let mut wad = None;
    for (i, line) in text.lines().enumerate() {
        let err = |why: &str| format!("{}:{}: {why}", conf.display(), i + 1);
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| err("no `=` (a line is `wad = /path/to/doom1.wad`)"))?;
        if key.trim() != "wad" {
            return Err(err("unknown key (only `wad` is known)"));
        }
        if wad.is_some() {
            return Err(err("`wad` given twice"));
        }
        let value = value.trim();
        let path = match value.strip_prefix("~/") {
            Some(rest) => {
                let home = std::env::var("HOME").map_err(|_| err("`~/` but no HOME"))?;
                Path::new(&home).join(rest)
            }
            None => PathBuf::from(value),
        };
        if !path.is_absolute() {
            return Err(err("the WAD's path must be absolute (or start with `~/`)"));
        }
        if !path
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("wad"))
        {
            return Err(err("the WAD's file name must end in .wad"));
        }
        wad = Some(path);
    }
    wad.ok_or_else(|| format!("{}: names no wad", conf.display()))
}

/// `cargo xtask fetch-doom [--from <url or path>]`'s arguments: where to clone from.
pub fn fetch_args(args: &mut dyn Iterator<Item = String>) -> Result<String, String> {
    let mut from = DOOMGENERIC_URL.to_string();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--from" => from = args.next().ok_or("--from needs a URL or a path")?,
            _ => {
                return Err(format!(
                    "unknown argument `{arg}` (fetch-doom [--from <url or path>])"
                ));
            }
        }
    }
    Ok(from)
}

/// The commit the clone at `dir` has checked out.
fn head(dir: &Path) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "HEAD"])
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        return Err(format!("{} is not a git clone", dir.display()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// `cargo xtask fetch-doom`: clones doomgeneric from `from` into [`FETCHED`] and checks out
/// [`DOOMGENERIC_COMMIT`]. A folder already there at that commit is kept; at another one it is
/// refused (remove it to fetch again). Cloning from GitHub needs the network, once; `--from` a
/// local clone does not (ruling 75-L14).
pub fn fetch(root: &Path, from: &str) -> Result<(), String> {
    let dir = root.join(FETCHED);
    if dir.exists() {
        let at = head(&dir)?;
        if at != DOOMGENERIC_COMMIT {
            return Err(format!(
                "refusing: {FETCHED} is at {at}, not the pinned {DOOMGENERIC_COMMIT}; remove it to fetch again"
            ));
        }
        println!("xtask: {FETCHED} is already at {DOOMGENERIC_COMMIT}");
        return Ok(());
    }
    let parent = dir.parent().expect("FETCHED has a parent");
    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let git = |args: &[&str]| -> Result<(), String> {
        let status = Command::new("git")
            .args(args)
            .status()
            .map_err(|e| format!("cannot run git: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("git {} failed with {status}", args.join(" ")))
        }
    };
    let dir_str = dir.to_str().ok_or("the repository's path is not UTF-8")?;
    git(&["clone", "--quiet", "--no-checkout", from, dir_str])?;
    git(&[
        "-C",
        dir_str,
        "-c",
        "advice.detachedHead=false",
        "checkout",
        "--quiet",
        DOOMGENERIC_COMMIT,
    ])?;
    let at = head(&dir)?;
    if at != DOOMGENERIC_COMMIT {
        return Err(format!("{FETCHED} is at {at} after the checkout"));
    }
    println!("xtask: doomgeneric {DOOMGENERIC_COMMIT} in {FETCHED} (GPL-2.0; never committed)");
    Ok(())
}

/// How Doom is linked: static (phase 7.7 Task 9, spec section 5). Its glue, `doom-sumi`, is a
/// Rust library that holds its own `sumi-posix`, so it cannot run on the one inside `libc.so`.
pub const LINK: crate::c::Link = crate::c::Link::Static;

/// Builds Doom for Sumi: `doom-sumi` (with `sumi-posix` in it) and doomgeneric's [`SOURCES`]
/// over musl, linked into `target/user-c/bin/doom`; its path.
pub fn build(root: &Path, doom: &Doom) -> Result<PathBuf, String> {
    let toolchain = crate::std_toolchain::ensure(root)?;
    let sysroot = crate::musl::build(&root.join(crate::musl::OUT))?;
    let rust_lib = crate::c::build_rust_lib(root, &toolchain, PACKAGE, LINK)?;
    let dir = doom.source.join("doomgeneric");
    let sources: Vec<PathBuf> = SOURCES.iter().map(|s| dir.join(format!("{s}.c"))).collect();
    // Static, as it was (phase 7.7 Task 6: Doom stays so).
    crate::c::build_c(
        root,
        &sysroot,
        "doom",
        &sources,
        LINK,
        &rust_lib,
        &[],
        C_FLAGS,
    )
}

/// The files Doom adds to a system image: `(image path, host file)` for `bin/doom` (built
/// here) and the WAD.
pub fn image_files(root: &Path, doom: &Doom) -> Result<Vec<(String, PathBuf)>, String> {
    let elf = build(root, doom)?;
    Ok(vec![
        ("bin/doom".to_string(), elf),
        (doom.image_wad(), doom.wad.clone()),
    ])
}

/// Checks QEMU's screendump of Doom's title screen (a binary PPM, `P6`, of the whole screen):
/// the picture is not one colour; how many colours it has.
pub fn check_title(ppm: &[u8]) -> Result<String, String> {
    // The header: `P6`, width, height, the largest value, each after white space, then one
    // white space byte and the pixels.
    let mut fields = Vec::new();
    let mut at = 0;
    while fields.len() < 4 {
        while ppm.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        let start = at;
        while ppm.get(at).is_some_and(|b| !b.is_ascii_whitespace()) {
            at += 1;
        }
        if start == at {
            return Err("not a PPM: its header ends early".into());
        }
        fields.push(&ppm[start..at]);
    }
    at += 1;
    if fields[0] != b"P6" {
        return Err("not a binary PPM (P6)".into());
    }
    let number = |f: &[u8]| -> Result<usize, String> {
        std::str::from_utf8(f)
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| "not a PPM: a bad number in its header".to_string())
    };
    let (width, height, max) = (number(fields[1])?, number(fields[2])?, number(fields[3])?);
    if max != 255 || width == 0 || height == 0 {
        return Err(format!("a PPM of {width}x{height}, max {max}"));
    }
    let pixels = ppm
        .get(at..)
        .filter(|p| p.len() >= width * height * 3)
        .ok_or_else(|| format!("a PPM of {width}x{height} with too few pixels"))?;
    let colours: std::collections::BTreeSet<&[u8]> = pixels[..width * height * 3]
        .as_chunks::<3>()
        .0
        .iter()
        .map(|p| &p[..])
        .collect();
    if colours.len() < 2 {
        return Err(format!("the {width}x{height} screen is one colour"));
    }
    Ok(format!("{width}x{height}, {} colours", colours.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// A fresh, empty folder under `target/` for one test.
    fn scratch(name: &str) -> PathBuf {
        let dir = crate::workspace_root()
            .join("target/xtask-tests/doom")
            .join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Plan 7.5 Task 3 Step 1: with no `conf/doom.local`, or no fetched source, or a WAD that
    /// is not there, Doom is skipped (not failed), and the line says so; `SUMI_DOOM_CONF=none`
    /// is "not configured" whatever is in `conf/`.
    #[test]
    fn doom_skipped_without_config() {
        let root = scratch("skipped");
        // Nothing at all.
        assert_eq!(configured(&root, None).unwrap(), None);
        assert_eq!(
            SKIPPED,
            "xtask: doom skipped (no conf/doom.local or no fetched source)"
        );
        // A WAD named and there, but no fetched source.
        let wad = root.join("DOOM1.WAD");
        fs::write(&wad, b"IWAD").unwrap();
        fs::create_dir_all(root.join("conf")).unwrap();
        fs::write(
            root.join(CONF),
            format!("# the owner's\nwad = {}\n", wad.display()),
        )
        .unwrap();
        assert_eq!(configured(&root, None).unwrap(), None);
        // The source too: configured, the WAD's name lowercased.
        fs::create_dir_all(root.join(FETCHED)).unwrap();
        let doom = configured(&root, None).unwrap().expect("configured");
        assert_eq!(doom.wad, wad);
        assert_eq!(doom.wad_name, "doom1.wad");
        assert_eq!(doom.image_wad(), "share/doom/doom1.wad");
        // The WAD's image path marks it as the owner's (never printed: invariant T6).
        assert!(is_wad(&doom.image_wad()));
        assert!(!is_wad("bin/doom") && !is_wad("share/doomed"));
        assert_eq!(doom.iwad_arg(), "/sys/share/doom/doom1.wad");
        // `SUMI_DOOM_CONF=none`: not configured, the owner's file untouched.
        assert_eq!(configured(&root, Some("none")).unwrap(), None);
        // Another file named by the variable.
        let other = root.join("other.local");
        fs::write(&other, "wad = /nowhere/doom2.wad\n").unwrap();
        assert_eq!(
            configured(&root, Some(other.to_str().unwrap())).unwrap(),
            None,
            "a WAD that is not there: skipped"
        );
        // The WAD gone: skipped.
        fs::remove_file(&wad).unwrap();
        assert_eq!(configured(&root, None).unwrap(), None);
    }

    /// The file's rules (ruling 75-L19): errors name the file and the line, never what is in
    /// it (it holds a path of the owner's).
    #[test]
    fn doom_conf_errors_name_the_line_not_the_text() {
        let conf = Path::new("conf/doom.local");
        assert_eq!(
            parse_conf(conf, "\n# c\n  wad = /a/Doom.WAD  \n").unwrap(),
            PathBuf::from("/a/Doom.WAD")
        );
        let secret = "/Users/someone/secret-place/doom.wad";
        for (text, line, why) in [
            (format!("wad {secret}\n"), 1, "no `=`"),
            (format!("\nwads = {secret}\n"), 2, "unknown key"),
            (format!("wad = {secret}\nwad = {secret}\n"), 2, "twice"),
            ("wad = relative/doom.wad\n".to_string(), 1, "absolute"),
            ("wad = /a/doom.txt\n".to_string(), 1, ".wad"),
            ("wad =\n".to_string(), 1, "absolute"),
        ] {
            let e = parse_conf(conf, &text).unwrap_err();
            assert!(e.starts_with(&format!("conf/doom.local:{line}: ")), "{e}");
            assert!(e.contains(why), "{why}: {e}");
            assert!(!e.contains("secret"), "{e}");
        }
        // The committed example follows the rules.
        let example = include_str!("../../conf/doom.local.example");
        assert!(
            parse_conf(Path::new("conf/doom.local.example"), example)
                .unwrap()
                .ends_with("doom1.wad")
        );
        let e = parse_conf(conf, "# nothing\n").unwrap_err();
        assert!(e.contains("names no wad"), "{e}");
        // `~/` is the home folder.
        let home = std::env::var("HOME").unwrap();
        assert_eq!(
            parse_conf(conf, "wad = ~/w/doom1.wad\n").unwrap(),
            Path::new(&home).join("w/doom1.wad")
        );
    }

    /// Invariant T6: Doom's source and the owner's WAD file are ignored by git.
    #[test]
    fn third_party_fetched_ignored() {
        let root = crate::workspace_root();
        // `git check-ignore` succeeds if any one path is ignored: each is asked alone.
        for path in [
            "third_party-fetched/x",
            "third_party-fetched/doomgeneric/doomgeneric/d_main.c",
            "conf/doom.local",
        ] {
            let status = std::process::Command::new("git")
                .current_dir(&root)
                .args(["check-ignore", "-q", path])
                .status()
                .unwrap();
            assert!(status.success(), "git check-ignore {path}: {status}");
        }
        assert_eq!(FETCHED, "third_party-fetched/doomgeneric");
    }

    /// Ruling 75-L12: exactly doomgeneric's `SRC_DOOM` less the X11 port; the build defines
    /// the picture's size and the Unix paths.
    #[test]
    fn doom_sources_are_the_makefiles_without_x11() {
        assert_eq!(SOURCES.len(), 80);
        assert!(SOURCES.contains(&"doomgeneric") && SOURCES.contains(&"d_main"));
        assert!(SOURCES.contains(&"i_video") && SOURCES.contains(&"w_file_stdc"));
        for other in [
            "doomgeneric_xlib",
            "doomgeneric_sdl",
            "i_sdlsound",
            "mus2mid",
            "icon",
        ] {
            assert!(!SOURCES.contains(&other), "{other}");
        }
        let mut sorted = SOURCES.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), SOURCES.len());
        for flag in [
            "-DDOOMGENERIC_RESX=320",
            "-DDOOMGENERIC_RESY=200",
            "-DNORMALUNIX",
            "-DLINUX",
            "-D_DEFAULT_SOURCE",
        ] {
            assert!(C_FLAGS.contains(&flag), "{flag}");
        }
    }

    /// `fetch-doom`: the pinned commit, a full 40-digit one; `--from` a path or URL.
    #[test]
    fn fetch_doom_pins_one_commit() {
        assert_eq!(DOOMGENERIC_COMMIT.len(), 40);
        assert!(DOOMGENERIC_COMMIT.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(DOOMGENERIC_URL, "https://github.com/ozkl/doomgeneric");
        assert_eq!(
            fetch_args(&mut ["--from".to_string(), "/x/doomgeneric".to_string()].into_iter())
                .unwrap(),
            "/x/doomgeneric"
        );
        assert_eq!(
            fetch_args(&mut std::iter::empty()).unwrap(),
            DOOMGENERIC_URL
        );
        assert!(fetch_args(&mut ["--from".to_string()].into_iter()).is_err());
        assert!(fetch_args(&mut ["--to".to_string()].into_iter()).is_err());
    }
    /// The title screen's dump: a PPM of one colour fails, a picture passes with its count.
    /// Phase 7.7 Task 9: Doom stays static (its glue is a Rust library holding its own
    /// `sumi-posix`: spec section 5): it is built as [`LINK`] says, and the link command of that
    /// is a static-pie with no run-time linker.
    #[test]
    fn doom_links_static() {
        assert_eq!(LINK, crate::c::Link::Static);
        let cmd = crate::c::link_command(
            Path::new("/t/rust-lld"),
            Path::new("/r/c.ld"),
            &[PathBuf::from("/o/doom.o")],
            Path::new("/m/lib/libc.a"),
            Path::new("/d/libdoom_sumi.a"),
            Path::new("/b/doom"),
        );
        let a: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        for flag in ["-static", "--no-dynamic-linker"] {
            assert!(a.iter().any(|x| x == flag), "{flag}: {a:?}");
        }
        assert!(
            !a.iter().any(|x| x.starts_with("--dynamic-linker")),
            "{a:?}"
        );
        assert!(!a.iter().any(|x| x.ends_with("libc.so")), "{a:?}");
    }

    #[test]
    fn title_dump_must_not_be_uniform() {
        let ppm = |w: usize, h: usize, px: &dyn Fn(usize) -> [u8; 3]| {
            let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
            for i in 0..w * h {
                out.extend_from_slice(&px(i));
            }
            out
        };
        let black = ppm(4, 3, &|_| [0, 0, 0]);
        assert!(check_title(&black).unwrap_err().contains("one colour"));
        let picture = ppm(4, 3, &|i| [i as u8, 0, 255]);
        assert_eq!(check_title(&picture).unwrap(), "4x3, 12 colours");
        // QEMU's header with a comment-free, single-space layout and odd white space.
        let mut spaced = b"P6 4\t3\r\n255\n".to_vec();
        spaced.extend_from_slice(&picture[picture.len() - 36..]);
        assert_eq!(check_title(&spaced).unwrap(), "4x3, 12 colours");
        assert!(check_title(b"P3\n1 1\n255\n0 0 0").is_err());
        assert!(
            check_title(b"P6\n4 3\n255\n\0\0\0")
                .unwrap_err()
                .contains("too few")
        );
        assert!(check_title(b"P6\n4").is_err());
        assert!(check_title(b"").is_err());
    }
}
