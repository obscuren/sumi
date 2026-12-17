//! Fail a real appd publication between boots of applications-check.
//! The service-only volume stays inaccessible to the guest shell.
use super::policy;
use crate::{
    guest::Guest,
    kura,
    qemu::{Step, Step::*},
};
use std::{os::unix::fs::MetadataExt, path::Path};
use sumi_kurafs::{Mode, ObjId, ObjKind, Owner, ROOT_OBJ};

const TMP: &[u8] = b"policy.new";

fn error(e: sumi_kurafs::Error) -> String {
    format!("application policy fixture: {e:?}")
}

// Only between completed QEMU runs. Compare the entire durable file before
// removing the exact empty directory we created in the previous mount.
fn obstruction(disk: &Path, remove: Option<(ObjId, Vec<u8>)>) -> Result<(ObjId, Vec<u8>), String> {
    let dir = format!("apps-{}", std::process::id());
    let path = disk.canonicalize().map_err(|e| e.to_string())?;
    let meta = disk.symlink_metadata().map_err(|e| e.to_string())?;
    if !meta.is_file()
        || meta.nlink() != 1
        || ![Guest::Arm, Guest::X86].into_iter().any(|g| {
            path == crate::workspace_root()
                .join(crate::boot_parent(g))
                .join(&dir)
                .join("disk.img")
        })
    {
        return Err("expected this process's disposable applications disk".into());
    }
    let mut pool = kura::open_pool(disk, Mode::ReadWrite)?;
    let v = pool
        .volume("desktop/state")
        .map_err(error)?
        .ok_or("missing desktop state")?;
    let mut parent = ROOT_OBJ;
    for name in ["user-1002", "1002"] {
        parent = pool
            .lookup(v, parent, name.as_bytes())
            .map_err(error)?
            .ok_or("missing shelltest policy directory")?;
    }
    let file = pool
        .lookup(v, parent, b"policy")
        .map_err(error)?
        .ok_or("missing shelltest policy")?;
    let stat = pool.stat(v, file).map_err(error)?;
    if stat.kind != ObjKind::File || !(1..=512 * 1024).contains(&stat.size) {
        return Err("invalid policy fixture".into());
    }
    let mut bytes = vec![0; stat.size as usize];
    if pool.read(v, file, 0, &mut bytes).map_err(error)? != bytes.len() {
        return Err("short policy read".into());
    }
    let now = kura::now_ns();
    let blocker = if let Some((id, before)) = remove {
        if before != bytes {
            return Err("failed Remember changed durable policy".into());
        }
        if pool.lookup(v, parent, TMP).map_err(error)? != Some(id)
            || pool.stat(v, id).map_err(error)?.kind != ObjKind::Dir
        {
            return Err("policy obstruction changed".into());
        }
        pool.unlink(v, parent, TMP, now).map_err(error)?;
        id
    } else {
        let owner = Owner {
            uid: stat.uid,
            gid: stat.gid,
            mode: 0o700,
        };
        pool.create(v, parent, TMP, ObjKind::Dir, owner, now)
            .map_err(error)?
    };
    pool.commit(now).map_err(error)?;
    Ok((blocker, bytes))
}

pub(super) fn check(
    disk: &Path,
    mut boot: impl FnMut(&[Step<'static>]) -> Result<(), String>,
) -> Result<(), String> {
    let remember = [
        Expect {
            tag: "dispd",
            text: "protected review shown",
        },
        Pause(450),
        Monitor("sendkey r"),
    ];
    let glaze = "size=380x190 serial=1";
    let mut failed = policy::login("shelltest\n").to_vec();
    failed.extend([
        Forbid {
            tag: "windowd",
            text: glaze,
        },
        // Only retire Suzuri after the failed Remember has disabled the
        // ledger and a second launch has failed without another prompt.
        Type(concat!(
            "app permissions > rights",
            " && grep '^home Glaze[.]app allowed=- denied=- live=-$' rights",
            " && ! app run Glaze && ! app permissions && ! app run Glaze && exit\n",
        )),
    ]);
    failed.extend(remember);
    failed.extend([
        Forbid {
            tag: "dispd",
            text: "protected review shown",
        },
        Expect {
            tag: "windowd",
            text: "retired launch",
        },
        Pause(750),
        Allow {
            tag: "dispd",
            text: "protected review shown",
        },
        Allow {
            tag: "windowd",
            text: glaze,
        },
    ]);
    failed.extend(policy::logout());
    let original = obstruction(disk, None)?;
    boot(&failed)?;
    obstruction(disk, Some(original))?;

    let mut recovered = policy::login("shelltest\n").to_vec();
    recovered.push(Type(concat!(
        "app permissions > rights",
        " && grep '^home Glaze[.]app allowed=- denied=- live=-$' rights",
        " && app run Glaze\n",
    )));
    recovered.extend(remember);
    recovered.push(Expect {
        tag: "windowd",
        text: glaze,
    });
    recovered.extend(policy::close());
    recovered.extend([
        Type(concat!(
            "app permissions > rights",
            " && grep '^home Glaze[.]app allowed=geometry,desktop denied=- live=-$' rights",
            " && exit\n",
        )),
        Expect {
            tag: "windowd",
            text: "retired launch",
        },
        Pause(750),
    ]);
    recovered.extend(policy::logout());
    boot(&recovered)
}
