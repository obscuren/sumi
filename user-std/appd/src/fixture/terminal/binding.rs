//! Exercise the real ELF producer, kernel handoff, musl and frozen file view.
use super::*;
use std::{
    os::sumi::process::CommandExt,
    process::{Command, Stdio},
};
use sumi_abi::JOB_RIGHTS;
use sumi_bundle::{
    code::{Bound, Frozen},
    guest::pin,
};
use sumi_rt::handle_duplicate;
const MANIFEST: &str = r#"[application]
id = "org.sumi.binding"
name = "Binding"
version = "1.0"
executable = "bin/check"
"#;
fn run(mut cmd: Command, parent: Handle, expected: i32) -> Check<()> {
    let output = cmd
        .job(own(handle_duplicate(parent, JOB_RIGHTS).map_err(err)?))
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .stdout(Stdio::null())
        .output()
        .map_err(err)?;
    if output.status.code() != Some(expected) {
        return Err(format!(
            "{cmd:?}: {} {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}
pub(super) fn check(log: Handle, view: Handle, parent: Handle, path: &str) -> Check<()> {
    let dir = format!("{path}/Binding.app");
    for folder in [&dir, &format!("{dir}/bin"), &format!("{dir}/lib")] {
        fs::create_dir(folder).map_err(err)?;
    }
    fs::write(format!("{dir}/app.toml"), MANIFEST).map_err(err)?;
    let root = own(ns::open(view, path, 0, until()).map_err(err)?.0);
    let entry = sumi_bundle::catalogue::Entry::parse(
        Location::new(Origin::Home, "Binding.app").map_err(err)?,
        MANIFEST.as_bytes(),
    )
    .map_err(err)?;
    let build = |out: &str, src: &str, opts: &[&str]| -> Check<()> {
        fs::write(format!("{dir}/test.c"), src).map_err(err)?;
        let mut cc = Command::new("/bin/tcc");
        cc.current_dir(&dir).args(["-o", out, "test.c"]).args(opts);
        run(cc, parent, 0)?;
        fs::set_permissions(format!("{dir}/{out}"), fs::Permissions::from_mode(0o755)).map_err(err)
    };
    let verify = || pin(raw(&root), view, &entry, 4 << 20, until()).map_err(err);
    let execute = |program, expected| {
        let mut cmd = Command::new("binding");
        cmd.env_clear()
            .env("LD_LIBRARY_PATH", format!("{dir}/lib"))
            .current_dir("/");
        let _view = crate::guest::runtime::bind(&mut cmd, program).map_err(err)?;
        run(cmd, parent, expected)
    };
    let exe = "bin/check";
    for opts in [&["-static"][..], &[]] {
        build(exe, "int main(void){return 21;}", opts)?;
        let set = verify()?;
        require(set.requires_loader() == opts.is_empty())?;
        let digest = set.digest();
        execute(set.into_bound(entry.source, digest).map_err(err)?, 21)?;
    }
    build("lib/libleaf.so", "int leaf(void){return 41;}", &["-shared"])?;
    build(
        "lib/libdraw.so",
        "extern int leaf(void); int draw(void){return leaf()+1;}",
        &["-shared", "-Llib", "-lleaf"],
    )?;
    build(
        exe,
        r#"#include <dlfcn.h>
extern int draw(void);
int main(void){ if(dlopen("liblate.so",RTLD_NOW)) return 1; return draw(); }"#,
        &["-Llib", "-ldraw"],
    )?;
    // Loss of the directory connection must invalidate fresh verification.
    let (a, b) = channel_create().map_err(err)?;
    let lost = own(a);
    drop(own(b));
    require(matches!(
        pin(raw(&lost), view, &entry, 4 << 20, until()),
        Err(sumi_bundle::Error::Unavailable)
    ))?;
    let set = verify()?;
    let digest = set.digest();
    let bound = set.into_bound(entry.source, digest).map_err(err)?;
    let Bound::Dynamic {
        interpreter,
        libraries,
        ..
    } = &bound
    else {
        return Err("missing interpreter".into());
    };
    require(
        libraries.contains_key("libdraw.so")
            && libraries.contains_key("libleaf.so")
            && !libraries.contains_key("liblate.so"),
    )?;
    let mut hash = blake3::Hasher::new();
    let mut block = [0; 4096];
    for start in (0..interpreter.size()).step_by(block.len()) {
        let n = (interpreter.size() - start).min(block.len() as u64) as usize;
        interpreter
            .read_exact(start, &mut block[..n])
            .map_err(err)?;
        hash.update(&block[..n]);
    }
    let _ = debug_write(
        log,
        &format!(
            "runtime {} {}",
            sumi_abi::INTERP_PATH,
            hash.finalize().to_hex()
        ),
    );
    fs::rename(
        format!("{dir}/lib/libleaf.so"),
        format!("{dir}/lib/liblate.so"),
    )
    .map_err(err)?;
    require(verify().is_err())?;
    build("lib/libleaf.so", "int leaf(void){return 6;}", &["-shared"])?;
    require(matches!(
        verify()?.into_bound(entry.source, digest),
        Err(sumi_bundle::Error::Changed)
    ))?;
    for name in ["lib/libdraw.so", exe] {
        fs::write(format!("{dir}/{name}"), b"replaced").map_err(err)?;
    }
    execute(bound, 42)?;
    let _ = debug_write(log, "bound runtime passed");
    Ok(())
}
