//! Exercise Cargo's actual plugin lookup outside both Sumi workspaces.
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

struct Project(PathBuf);
impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn cargo(dir: &Path, args: &[&str], ok: bool) {
    let bin = Path::new(env!("CARGO_BIN_EXE_cargo-sumi"))
        .parent()
        .unwrap();
    let path = env::var_os("PATH").unwrap();
    let path =
        env::join_paths(std::iter::once(bin.to_owned()).chain(env::split_paths(&path))).unwrap();
    let result = Command::new("cargo")
        .current_dir(dir)
        .env("PATH", path)
        .arg("sumi")
        .args(args)
        .status()
        .unwrap();
    assert_eq!(result.success(), ok, "cargo sumi {args:?}: {result}");
}
fn project() -> Project {
    let base = env::temp_dir().join(format!(
        "sumi sdk {}-{}",
        std::process::id(),
        std::thread::current().name().unwrap()
    ));
    fs::create_dir(&base).unwrap();
    let project = Project(base);
    cargo(&project.0, &["new", "Sketch"], true);
    project
}
#[test]
fn scaffold_is_standalone_and_does_not_replace_files() {
    let tmp = project();
    let dir = tmp.0.join("Sketch");
    let app = sumi_bundle::Manifest::parse(&fs::read(dir.join("app.toml")).unwrap()).unwrap();
    assert_eq!(app.application.executable, "bin/Sketch");
    assert!(dir.join(app.application.icon.unwrap()).is_file());
    let manifest = fs::read_to_string(dir.join("Cargo.toml"))
        .unwrap()
        .parse::<toml::Table>()
        .unwrap();
    assert!(manifest.contains_key("workspace"));
    for dep in ["sumi", "kami"] {
        assert!(
            Path::new(manifest["dependencies"][dep]["path"].as_str().unwrap())
                .join("Cargo.toml")
                .is_file()
        );
    }
    fs::write(dir.join("src/main.rs"), "keep").unwrap();
    cargo(&tmp.0, &["new", "Sketch"], false);
    assert_eq!(fs::read_to_string(dir.join("src/main.rs")).unwrap(), "keep");
    cargo(&tmp.0, &["new", "../bad name"], false);
    cargo(&dir, &["bundle"], false);
    cargo(&dir, &["run", "--arch", "wrong"], false);
}

#[test]
#[ignore = "builds two Sumi targets and boots two disposable QEMU guests"]
fn external_build_bundle_run() {
    let tmp = project();
    let dir = tmp.0.join("Sketch");
    fs::create_dir(dir.join("resources/data")).unwrap();
    fs::write(dir.join("resources/data/title"), "Sketch").unwrap();
    let main = dir.join("src/main.rs");
    let source = fs::read_to_string(&main).unwrap().replace(
        "    App::new",
        r#"    assert_eq!(std::fs::read_to_string("/resources/data/title").unwrap(), "Sketch");
    assert!(std::fs::write("/resources/data/title", "changed").is_err());
    App::new"#,
    );
    assert!(source.contains("/resources/data/title"));
    fs::write(main, source).unwrap();
    let manifest = dir.join("app.toml");
    let valid = fs::read(&manifest).unwrap();
    for (arch, machine) in [("aarch64", 183), ("x86_64", 62)] {
        let bundle = ["bundle", "--release", "--arch", arch];
        let app = dir.join(format!("target/{arch}-unknown-sumi/release/Sketch.app"));
        cargo(&dir, &bundle, true);
        assert_eq!(fs::read_dir(&app).unwrap().count(), 3);
        assert_eq!(
            fs::read(app.join("resources/data/title")).unwrap(),
            b"Sketch"
        );
        let binary = fs::read(app.join("bin/Sketch")).unwrap();
        assert_eq!(&binary[..4], b"\x7fELF");
        assert_eq!(u16::from_le_bytes([binary[18], binary[19]]), machine);
        fs::write(&manifest, "[application]\nexecutable = '../bad'").unwrap();
        cargo(&dir, &bundle, false);
        assert_eq!(fs::read(app.join("app.toml")).unwrap(), valid);
        assert_eq!(fs::read(app.join("bin/Sketch")).unwrap(), binary);
        fs::write(&manifest, &valid).unwrap();
        cargo(&dir, &["run", "--headless", "--arch", arch], true);
    }
}
