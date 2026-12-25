//! Host Cargo subcommand. The SDK paths are tied to the checkout that built it.
pub(crate) mod acceptance;
mod launch;
pub(crate) mod measure;
mod package;
pub(crate) mod shop;
use crate::{
    guest::{self, Guest},
    image, lock_dir, lock_esp, std_toolchain, workspace_root,
};
use std::{fs, path::Path};

const USAGE: &str = "usage: cargo sumi new <directory>\n       cargo sumi run [--arch aarch64|x86_64] [--gpu auto|virtio|bochs|vga] [--headless]\n       cargo sumi bundle --release [--arch aarch64|x86_64]";

/// Build Sumi Edit for `guest` and return its bundle files under `Edit.app/`.
/// `slow` selects the slow-storage test build, in its own target directory.
pub(crate) fn editor_files(
    root: &Path,
    guest: Guest,
    slow: bool,
) -> Result<Vec<image::SysFile>, String> {
    if slow {
        let features = ["--features", "slow-storage-test"];
        app_files(root, guest, "Edit", "target/slow-storage", &features)
    } else {
        app_files(root, guest, "Edit", "target", &[])
    }
}

/// Build Print Shop, the test app of `elements-check`, for `guest` and return its bundle files
/// under `Shop.app/`. No image that a user gets has them.
pub(crate) fn shop_files(root: &Path, guest: Guest) -> Result<Vec<image::SysFile>, String> {
    app_files(root, guest, "Shop", "target", &[])
}

/// Build the app in `apps/NAME`, with its output in `out` there, and return its bundle files under
/// `NAME.app/`.
fn app_files(
    root: &Path,
    guest: Guest,
    name: &str,
    out: &str,
    options: &[&str],
) -> Result<Vec<image::SysFile>, String> {
    let project = root.join("apps").join(name);
    let tools = std_toolchain::ensure_for(root, guest)?;
    let out = project.join(out);
    let status = std_toolchain::build_command(root, &tools, &project.join("Cargo.toml"), &out)?
        .args(options)
        .args(["--bin", name, "--locked"])
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("{name} build failed: {status}"));
    }
    let binary = out.join(format!("{}-unknown-sumi/release/{name}", guest.name()));
    Ok(package::collect(&project, name, &binary, guest)?
        .into_iter()
        .map(|(path, data)| image::SysFile {
            path: format!("{name}.app/{path}"),
            mode: if path.starts_with("bin/") {
                0o755
            } else {
                0o644
            },
            data,
        })
        .collect())
}

pub fn run(mut args: impl Iterator<Item = String>) -> Result<(), String> {
    if args.next().as_deref() != Some("sumi") {
        return Err(USAGE.into());
    }
    let (selected, gpu, args) = guest::options(args)?;
    if args.first().is_some_and(|cmd| cmd == "run") {
        crate::gpu::select(gpu, selected, &args)?;
    } else if gpu != crate::gpu::Gpu::Auto {
        return Err("--gpu requires cargo sumi run".into());
    }
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let root = workspace_root();
    let headless = match args.as_slice() {
        [] | ["--help"] | ["-h"] => {
            println!("{USAGE}");
            return Ok(());
        }
        ["new", path] if selected.is_none() => return create(&root, Path::new(path)),
        ["run"] => Some(false),
        ["run", "--headless"] => Some(true),
        ["bundle", "--release"] => None,
        _ => return Err(USAGE.into()),
    };
    let guest = selected.map_or_else(Guest::native, Ok)?;
    let project = std::env::current_dir().map_err(|e| e.to_string())?;
    let manifest = project.join("Cargo.toml");
    let cargo = fs::read_to_string(&manifest)
        .map_err(|e| format!("{}: {e}", manifest.display()))?
        .parse::<toml::Table>()
        .map_err(|e| e.to_string())?;
    let name = cargo
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(|n| n.as_str())
        .ok_or("expected [package].name in Cargo.toml")?;
    validate_name(name)?;
    let _lock = match guest {
        Guest::Arm => lock_dir(root.join("target/sumi/aarch64/desktop-lock"))?,
        Guest::X86 => lock_esp(&root)?,
    };
    let tools = std_toolchain::ensure_for(&root, guest)?;
    let output = project.join("target");
    let status = std_toolchain::build_command(&root, &tools, &manifest, &output)?
        .args(["--bin", name])
        .status()
        .map_err(|e| format!("building {name}: {e}"))?;
    if !status.success() {
        return Err(format!("build failed for {name} ({status})"));
    }
    let release = output.join(format!("{}-unknown-sumi/release", guest.name()));
    let binary = release.join(name);
    if let Some(headless) = headless {
        let files = package::collect(&project, name, &binary, guest)?;
        launch::run(&root, guest, name, files, headless)
    } else {
        let app = package::publish(&project, name, &binary, &release, guest)?;
        println!("{}", app.display());
        Ok(())
    }
}

fn validate_name(name: &str) -> Result<(), String> {
    if name.len() > 63
        || !name.starts_with(|c: char| c.is_ascii_alphabetic())
        || name.ends_with(['-', '_'])
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err("use a project name of 1–63 ASCII letters, digits, hyphens or underscores, starting with a letter and ending with a letter or digit".into());
    }
    Ok(())
}

fn create(root: &Path, project: &Path) -> Result<(), String> {
    let name = project.file_name().and_then(|p| p.to_str()).ok_or(USAGE)?;
    validate_name(name)?;
    let id = name.to_ascii_lowercase().replace('_', "-");
    let path = |crate_name: &str| -> Result<String, String> {
        let dir = root.join("user-std").join(crate_name);
        let path = dir.to_str().ok_or("SDK checkout path is not UTF-8")?;
        Ok(format!("{path:?}"))
    };
    let cargo = format!(
        r#"[package]
name = "{name}"
version = "0.1.0"
edition = "2024"

[workspace]

[dependencies]
sumi = {{ path = {} }}
kami = {{ path = {} }}

[profile.release]
panic = "abort"
"#,
        path("sumi")?,
        path("kami")?
    );
    let app = format!(
        r#"[application]
id = "local.sumi.{id}"
name = "{name}"
version = "0.1.0"
executable = "bin/{name}"
icon = "resources/icon.svg"
"#
    );
    sumi_bundle::Manifest::parse(app.as_bytes()).map_err(|e| format!("manifest: {e:?}"))?;
    let main = include_str!("../../user-std/kami/examples/hello.rs")
        .replace("\"Hello\"", &format!("\"{name}\""));
    let icon = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><rect x="2" y="3" width="28" height="26" rx="5" fill="#34658a"/><path d="M8 11h16M8 16h10M8 21h13" stroke="white" stroke-width="2"/></svg>
"##;
    fs::create_dir(project).map_err(|e| format!("{}: {e}", project.display()))?;
    for sub in ["src", "resources"] {
        fs::create_dir(project.join(sub)).map_err(|e| e.to_string())?;
    }
    for (file, contents) in [
        ("Cargo.toml", cargo.as_str()),
        ("app.toml", &app),
        ("src/main.rs", &main),
        ("resources/icon.svg", icon),
        (".gitignore", "/target/\n"),
    ] {
        fs::write(project.join(file), contents).map_err(|e| format!("{file}: {e}"))?;
    }
    println!(
        "Created {}. Run cargo sumi run in that directory.",
        project.display()
    );
    Ok(())
}
