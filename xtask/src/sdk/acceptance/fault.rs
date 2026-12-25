//! Fail a real appd publication between boots of applications-check.
//! The service-only volume stays inaccessible to the guest shell.
use super::{look, policy};
use crate::{
    guest::Guest,
    kura,
    qemu::{Step, Step::*},
};
use std::{os::unix::fs::MetadataExt, path::Path};
use sumi_kurafs::{Mode, ObjId, ObjKind, Owner, ROOT_OBJ, VolId, quota::Limits};

const TMP: &[u8] = b"policy.new";

fn error(e: sumi_kurafs::Error) -> String {
    format!("application policy fixture: {e:?}")
}

fn state(disk: &Path) -> Result<(kura::KuraPool, VolId, ObjId), String> {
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
    Ok((pool, v, parent))
}

// Only between completed QEMU runs. Compare the entire durable file before
// removing the exact empty directory we created in the previous mount.
fn obstruction(disk: &Path, remove: Option<(ObjId, Vec<u8>)>) -> Result<(ObjId, Vec<u8>), String> {
    let (mut pool, v, parent) = state(disk)?;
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
            "security apps > rights",
            " && grep '^No app has asked for anything$' rights",
            " && ! open -a Glaze && ! security apps 2> why",
            " && grep 'cannot use its list of permissions' why && ! open -a Glaze && exit\n",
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
        "security apps > rights",
        " && grep '^No app has asked for anything$' rights",
        " && open -a Glaze\n",
    )));
    recovered.extend(remember);
    recovered.push(Expect {
        tag: "windowd",
        text: glaze,
    });
    recovered.extend(policy::close());
    recovered.extend([
        Type(concat!(
            "security apps > rights",
            " && grep '^home Glaze[.]app allowed=geometry,desktop denied=- live=-$' rights",
            " && exit\n",
        )),
        Expect {
            tag: "windowd",
            text: "retired launch",
        },
        look::COUNTS,
    ]);
    recovered.extend(policy::logout());
    boot(&recovered)?;

    let mut full = policy::login("shelltest\n").to_vec();
    full.extend([Type("echo reopen=on > .sumi-desktop\n"), Pause(900)]);
    full.extend(policy::logout());
    let quota = exhaust(disk)?;
    let result = boot(&full);
    // Also remove our own cap after a failed guest run.
    let verified = clear(disk, quota, true);
    match (result, verified) {
        (Err(boot), Err(check)) => Err(format!("{boot}; checkpoint: {check}")),
        (run, check) => run.and(check),
    }
}

const WITNESS: &[u8] = b".sumi-checkpoint-full";

struct Quota {
    pool: [u8; 16],
    volume: VolId,
    limits: Limits,
    before: (ObjId, Vec<u8>),
    fillers: Vec<(String, ObjId)>,
}

fn checkpoint(
    pool: &mut kura::KuraPool,
    v: VolId,
    parent: ObjId,
) -> Result<(ObjId, Vec<u8>), String> {
    let file = pool
        .lookup(v, parent, b"reopen")
        .map_err(error)?
        .ok_or("missing checkpoint")?;
    let stat = pool.stat(v, file).map_err(error)?;
    if stat.kind != ObjKind::File || !(56..=8192).contains(&stat.size) {
        return Err("invalid checkpoint fixture".into());
    }
    let mut bytes = vec![0; stat.size as usize];
    if pool.read(v, file, 0, &mut bytes).map_err(error)? != bytes.len() {
        return Err("short checkpoint read".into());
    }
    Ok((file, bytes))
}

fn witness(pool: &mut kura::KuraPool) -> Result<bool, String> {
    let home = pool
        .volume("home/shelltest")
        .map_err(error)?
        .ok_or("missing shelltest home")?;
    let Some(id) = pool.lookup(home, ROOT_OBJ, WITNESS).map_err(error)? else {
        return Ok(false);
    };
    let stat = pool.stat(home, id).map_err(error)?;
    if stat.kind != ObjKind::File || stat.uid != 1002 || stat.size != 0 {
        return Err("unexpected checkpoint witness".into());
    }
    Ok(true)
}

fn exhaust(disk: &Path) -> Result<Quota, String> {
    let (mut pool, v, parent) = state(disk)?;
    let before = checkpoint(&mut pool, v, parent)?;
    // The previous boot logged out with reopen disabled and no saved roles.
    if before.1.len() != 56
        || &before.1[..8] != b"SUMIRE\0\x01"
        || before.1[8..12] != 1002u32.to_le_bytes()
        || before.1[12..24] != [0; 12]
        || witness(&mut pool)?
    {
        return Err("expected disabled checkpoint and no witness".into());
    }
    let usage = pool.volume_usage(v, pool.last_commit()).map_err(error)?;
    if usage.limits != Limits::default() || usage.charged() == 0 {
        return Err("expected unlimited nonempty desktop state".into());
    }
    let limits = Limits {
        limit: usage.charged(),
        ..Limits::default()
    };
    if pool
        .lookup(v, parent, b"reopen.new")
        .map_err(error)?
        .is_some()
    {
        return Err("unexpected staging file".into());
    }
    pool.set_limits(v, limits, kura::now_ns()).map_err(error)?;
    let mut quota = Quota {
        pool: pool.uuid(),
        volume: v,
        limits,
        before,
        fillers: vec![],
    };
    if let Err(e) = fill(&mut pool, v, parent, &mut quota.fillers) {
        drop(pool);
        clear(disk, quota, false)?;
        return Err(e);
    }
    Ok(quota)
}

// Small checkpoints fit inline, so a cap alone need not reject a write.
// Fill only leftover metadata space. Commit the fillers, then discard
// the uncommitted staging probe by dropping this mount.
fn fill<D: sumi_kurafs::Disk>(
    pool: &mut sumi_kurafs::Pool<D>,
    v: VolId,
    parent: ObjId,
    fillers: &mut Vec<(String, ObjId)>,
) -> Result<(), String> {
    let owner = Owner {
        uid: 1002,
        gid: 1002,
        mode: 0o600,
    };
    let now = kura::now_ns();
    let mut created = vec![];
    for i in 0..64 {
        let name = format!("quota-{i:04}");
        match pool.create(v, parent, name.as_bytes(), ObjKind::File, owner, now) {
            Ok(id) => created.push((name, id)),
            Err(sumi_kurafs::Error::NoSpace) if pool.take_quota_refusal() => continue,
            Err(e) => return Err(error(e)),
        }
    }
    pool.commit(now).map_err(error)?;
    *fillers = created;
    // Version 1 header + one terminal record + checksum.
    let probe = pool
        .create(v, parent, b"reopen.new", ObjKind::File, owner, now)
        .and_then(|id| pool.write(v, id, 0, &[0; 229], now));
    if probe != Err(sumi_kurafs::Error::NoSpace) || !pool.take_quota_refusal() {
        return Err(format!("checkpoint probe did not hit quota: {probe:?}"));
    }
    Ok(())
}

fn clear(disk: &Path, quota: Quota, require_witness: bool) -> Result<(), String> {
    let (mut pool, v, parent) = state(disk)?;
    if pool.uuid() != quota.pool
        || v != quota.volume
        || pool.limits(v).map_err(error)? != quota.limits
    {
        return Err("desktop quota fixture changed".into());
    }
    let verified = (|| -> Result<(), String> {
        if checkpoint(&mut pool, v, parent)? != quota.before {
            return Err("full logout replaced the durable checkpoint".into());
        }
        if require_witness && !witness(&mut pool)? {
            return Err("missing StorageFull proof for terminal checkpoint".into());
        }
        Ok(())
    })();
    remove_fillers(&mut pool, v, parent, quota.fillers)?;
    verified
}

fn remove_fillers<D: sumi_kurafs::Disk>(
    pool: &mut sumi_kurafs::Pool<D>,
    v: VolId,
    parent: ObjId,
    fillers: Vec<(String, ObjId)>,
) -> Result<(), String> {
    for (name, id) in fillers {
        let stat = pool.stat(v, id).map_err(error)?;
        if pool.lookup(v, parent, name.as_bytes()).map_err(error)? != Some(id)
            || stat.kind != ObjKind::File
            || stat.uid != 1002
            || stat.size != 0
        {
            return Err("quota filler changed".into());
        }
        pool.unlink(v, parent, name.as_bytes(), kura::now_ns())
            .map_err(error)?;
    }
    pool.set_limits(v, Limits::default(), kura::now_ns())
        .map_err(error)?;
    Ok(())
}

#[cfg(test)]
fn checkpoint_fixture() -> (
    sumi_kurafs::Pool<sumi_kurafs::sim::SimDisk>,
    VolId,
    Owner,
    ObjId,
) {
    use sumi_kurafs::{FormatOptions, MIN_POOL_BYTES, Pool, VolumeKind, sim::SimDisk};
    let mut p = Pool::format(
        SimDisk::new(MIN_POOL_BYTES),
        &FormatOptions {
            pool_uuid: [1; 16],
            device_uuid: [2; 16],
            install_uuid: [0x49; 16],
            now_ns: 0,
        },
    )
    .unwrap();
    let owner = Owner {
        uid: 1002,
        gid: 1002,
        mode: 0o700,
    };
    let v = p
        .create_volume("desktop/state", [4; 16], VolumeKind::Service, owner, 1)
        .unwrap();
    let file = p
        .create(v, ROOT_OBJ, b"reopen", ObjKind::File, owner, 2)
        .unwrap();
    p.write(v, file, 0, &[7; 56], 3).unwrap();
    p.commit(4).unwrap();
    (p, v, owner, file)
}

#[test]
fn checkpoint_publication_survives_power_loss_around_rename() {
    use sumi_kurafs::{Pool, sim::Rng};
    for step in 0..3 {
        let (mut p, v, owner, old) = checkpoint_fixture();
        let next = p
            .create(v, ROOT_OBJ, b"reopen.new", ObjKind::File, owner, 5)
            .unwrap();
        p.write(v, next, 0, &[8; 229], 6).unwrap();
        p.commit(7).unwrap();
        let mut rng = Rng::new(17);
        if step >= 1 {
            p.rename(v, ROOT_OBJ, b"reopen.new", ROOT_OBJ, b"reopen", 8)
                .unwrap();
        }
        if step == 2 {
            p.commit(9).unwrap();
        }
        let disk = p.into_disk();
        let mut mounted = Pool::open(disk.power_cut(&mut rng), Mode::ReadOnly).unwrap();
        let (expected, bytes) = if step == 2 {
            (next, vec![8; 229])
        } else {
            (old, vec![7; 56])
        };
        assert_eq!(
            mounted.lookup(v, ROOT_OBJ, b"reopen").unwrap(),
            Some(expected)
        );
        let mut buf = vec![0; 230];
        let n = mounted.read(v, expected, 0, &mut buf).unwrap();
        assert_eq!(&buf[..n], bytes);
    }
}

#[test]
fn quota_blocks_inline_checkpoint_after_remount() {
    use sumi_kurafs::Pool;
    let (mut p, v, owner, file) = checkpoint_fixture();
    let limit = p.volume_usage(v, p.last_commit()).unwrap().charged();
    let limits = Limits {
        limit,
        ..Default::default()
    };
    p.set_limits(v, limits, 5).unwrap();
    let mut fillers = vec![];
    fill(&mut p, v, ROOT_OBJ, &mut fillers).unwrap();
    let mut p = Pool::open(p.into_disk(), Mode::ReadWrite).unwrap();
    assert_eq!(p.lookup(v, ROOT_OBJ, b"reopen.new").unwrap(), None);
    let outcome = p
        .create(v, ROOT_OBJ, b"reopen.new", ObjKind::File, owner, 6)
        .and_then(|id| p.write(v, id, 0, &[8; 229], 7));
    assert_eq!(outcome, Err(sumi_kurafs::Error::NoSpace));
    assert!(p.take_quota_refusal());
    remove_fillers(&mut p, v, ROOT_OBJ, fillers).unwrap();
    let mut p = Pool::open(p.into_disk(), Mode::ReadOnly).unwrap();
    assert_eq!(p.limits(v).unwrap(), Limits::default());
    let mut bytes = [0; 56];
    assert_eq!(p.read(v, file, 0, &mut bytes).unwrap(), bytes.len());
    assert_eq!(bytes, [7; 56]);
}
