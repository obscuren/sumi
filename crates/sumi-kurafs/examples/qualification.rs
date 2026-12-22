//! Stage 7H host workloads. All storage is disposable SimDisk memory.
//! cargo run --locked --offline -p sumi-kurafs --example qualification -- smoke
//!
//! Only "smoke" is a development rehearsal. The three other scopes are
//! held for individual owner authorization on the separate test machine.
//! No path, external command, account, environment or resume inputs.
//! Exit success covers this workload alone. H/G/X sign-off is separate.

use std::{cell::RefCell, process::ExitCode, rc::Rc};
use sumi_kurafs::{
    BLOCK, DamageKind, Disk, DiskError, Error, FormatOptions, MIN_POOL_BYTES, Mode, ObjId, ObjKind,
    Owner, Pool, ROOT_OBJ, SnapshotId, SnapshotKind, SnapshotRequest, VolId, VolumeKind,
    quota::Limits,
    sim::{Rng, SimDisk},
};

#[path = "qualification/endurance.rs"]
mod endurance;
#[path = "qualification/faults.rs"]
mod faults;

const SEED: u64 = 7007;
const IMAGES: u64 = 100_000;
const SEQUENCES: u64 = 10_000;
const DAY: u64 = 24 * 60 * 60;
const OWNER: Owner = Owner {
    uid: 7,
    gid: 7,
    mode: 0o700,
};

#[derive(PartialEq, Debug)]
enum Scope {
    Smoke,
    Faults,
    Endurance(u64),
}

fn parse(args: &[&str]) -> Option<Scope> {
    match args {
        ["smoke"] => Some(Scope::Smoke),
        [scope, "--authorized-on-separate-machine", repeated] if scope == repeated => {
            match *scope {
                "faults" => Some(Scope::Faults),
                "endurance-24h" => Some(Scope::Endurance(DAY)),
                "endurance-72h" => Some(Scope::Endurance(3 * DAY)),
                _ => None,
            }
        }
        _ => None,
    }
}

fn main() -> ExitCode {
    let raw: Vec<_> = std::env::args_os().skip(1).collect();
    let args: Vec<_> = raw
        .iter()
        .map(|arg| arg.to_str().unwrap_or_default())
        .collect();
    let Some(scope) = parse(&args) else {
        eprintln!("Use qualification smoke. Campaigns require separate manual authorization.");
        return ExitCode::from(2);
    };
    let name = args[0];
    println!("qualification seed={SEED} scope={name} memory_disk_bytes={MIN_POOL_BYTES}");
    let mut fixture = Fixture::new();
    match scope {
        Scope::Smoke | Scope::Faults => {
            let (label, images, sequences) = match scope {
                Scope::Smoke => ("rehearsal", 4, 4),
                _ => ("faults", IMAGES, SEQUENCES),
            };
            faults::campaign(&mut fixture, images, sequences);
            if scope == Scope::Smoke {
                endurance::rehearse(fixture);
            }
            println!(
                "{label} complete images={images} sequences={sequences} lost_acknowledged_change=detected"
            );
        }
        Scope::Endurance(seconds) => {
            endurance::run(fixture, seconds);
            println!("{name} complete continuous_seconds_min={seconds}");
        }
    }
    ExitCode::SUCCESS
}

// The clone and saved root retain the original independent payload. Only
// "live" is patched. The model never learns expected bytes from the disk.
#[derive(Clone)]
struct Model {
    volume: VolId,
    live: ObjId,
    clone: ObjId,
    saved: SnapshotId,
    original: Vec<u8>,
    current: Vec<u8>,
}

struct Fixture {
    disk: SimDisk,
    model: Model,
    copies: [u64; 2],
}

impl Fixture {
    fn new() -> Self {
        let mut pool = Pool::format(
            SimDisk::new(MIN_POOL_BYTES),
            &FormatOptions {
                pool_uuid: [1; 16],
                device_uuid: [2; 16],
                install_uuid: [3; 16],
                now_ns: 1,
            },
        )
        .unwrap();
        let volume = pool
            .create_volume("test", [4; 16], VolumeKind::File, OWNER, 2)
            .unwrap();
        pool.commit(2).unwrap();
        pool.set_copy_policy(volume, pool.copy_policy(volume).unwrap(), 2, false, 3)
            .unwrap();
        let live = pool
            .create(volume, ROOT_OBJ, b"live", ObjKind::File, OWNER, 4)
            .unwrap();
        let mut original = vec![0; BLOCK];
        Rng::new(SEED).fill(&mut original);
        assert_eq!(pool.write(volume, live, 0, &original, 4), Ok(BLOCK));
        pool.commit(4).unwrap();
        let clone = pool
            .clone_file(volume, live, ROOT_OBJ, b"copy", OWNER, 5)
            .unwrap();
        let saved = pool
            .create_snapshot_set(
                SnapshotRequest {
                    members: &[volume],
                    principal: 7,
                    set: [5; 16],
                    kind: SnapshotKind::Manual,
                    utc_ns: None,
                    bucket: 0,
                    label: b"original",
                },
                6,
                || Ok([6; 16]),
            )
            .unwrap()
            .members[0];
        let disk = pool.into_disk();
        // Locate both physical targets by the known bytes, independently of
        // the engine's pointer decoding and logical-to-physical mapping.
        let copies = disk
            .image()
            .as_chunks::<BLOCK>()
            .0
            .iter()
            .enumerate()
            .filter(|(_, bytes)| bytes.as_slice() == original)
            .map(|(i, _)| (i * BLOCK) as u64)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let model = Model {
            volume,
            live,
            clone,
            saved,
            current: original.clone(),
            original,
        };
        Self {
            disk,
            model,
            copies,
        }
    }
}

impl Model {
    // A mismatch is distinguished from every error and short read. This
    // lets the loss control prove the same comparison used on every reopen.
    fn matches<D: Disk>(&self, pool: &mut Pool<D>, both_bad: bool) -> bool {
        assert_eq!(pool.volume("test"), Ok(Some(self.volume)));
        let saved = pool.open_snapshot(self.saved).unwrap();
        for (name, id, want) in [
            (b"live", self.live, &self.current),
            (b"copy", self.clone, &self.original),
        ] {
            assert_eq!(pool.lookup(self.volume, ROOT_OBJ, name), Ok(Some(id)));
            assert_eq!(pool.snapshot_lookup(&saved, ROOT_OBJ, name), Ok(Some(id)));
            for historical in [false, true] {
                let mut out = [0; BLOCK + 1];
                let result = if historical {
                    pool.snapshot_read(&saved, id, 0, &mut out)
                } else {
                    pool.read(self.volume, id, 0, &mut out)
                };
                if both_bad {
                    assert!(
                        matches!(result, Err(Error::Damaged(d)) if d.what == DamageKind::Checksum)
                    );
                    continue;
                }
                assert_eq!(result, Ok(BLOCK));
                let expected = if historical { &self.original } else { want };
                if &out[..BLOCK] != expected {
                    return false;
                }
            }
        }
        true
    }

    // Queue one repair through the live clone. Reading the snapshot
    // first can queue additional hints for the same physical allocation.
    fn read_clone(&self, pool: &mut Pool<Device>) {
        let mut bytes = [0; BLOCK];
        assert_eq!(pool.read(self.volume, self.clone, 0, &mut bytes), Ok(BLOCK));
        assert!(bytes == self.original[..]);
    }

    fn verify<D: Disk>(&self, pool: &mut Pool<D>) {
        assert!(self.matches(pool, false), "durable bytes differ");
        let report = pool.check().unwrap();
        assert!(
            report.is_clean() && report.repaired.is_empty(),
            "unexpected damage or reuse"
        );
    }

    fn pressure(&self, p: &mut Pool<Device>, now: u64) {
        let vol = self.volume;
        // Exercise real quota pressure, then make sure the refused append
        // never becomes visible, even after a later successful commit.
        p.set_limits(
            vol,
            Limits {
                limit: 1,
                ..Limits::default()
            },
            now,
        )
        .unwrap();
        assert_eq!(
            p.write(vol, self.live, BLOCK as u64, b"x", now),
            Err(Error::NoSpace)
        );
        assert!(p.take_quota_refusal());
        p.set_limits(vol, Limits::default(), now).unwrap();
    }

    // The caller owns a *tentative* model until commit acknowledges it.
    fn patch<D: Disk>(&mut self, pool: &mut Pool<D>, rng: &mut Rng, trace: bool) {
        let start = rng.below(BLOCK as u64) as usize;
        let len = 1 + rng.below((BLOCK - start) as u64) as usize;
        if trace {
            println!("qualification op=write offset={start} bytes={len}");
        }
        let bytes = &mut self.current[start..start + len];
        let first = bytes[0];
        rng.fill(bytes);
        bytes[0] = !first;
        assert_eq!(
            pool.write(self.volume, self.live, start as u64, bytes, 10),
            Ok(len)
        );
    }
}

// Worker scan views clone a read handle to the same serialized device.
type Shared = Rc<RefCell<SimDisk>>;
struct Device {
    disk: Shared,
    writer: bool,
    cut: Option<faults::Cut>,
    writes: usize,
    flushes: usize,
}

impl Device {
    fn new(disk: SimDisk) -> Self {
        Self {
            disk: Rc::new(RefCell::new(disk)),
            writer: true,
            cut: None,
            writes: 0,
            flushes: 0,
        }
    }
}

impl Clone for Device {
    fn clone(&self) -> Self {
        Self {
            disk: self.disk.clone(),
            writer: false,
            cut: None,
            writes: 0,
            flushes: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_manual_scope_only() {
        let flag = "--authorized-on-separate-machine";
        assert_eq!(parse(&["smoke"]), Some(Scope::Smoke));
        assert_eq!(parse(&["faults", flag, "faults"]), Some(Scope::Faults));
        assert_eq!((IMAGES, SEQUENCES), (100_000, 10_000));
        for (name, seconds) in [("endurance-24h", 86400), ("endurance-72h", 259200)] {
            assert_eq!(parse(&[name, flag, name]), Some(Scope::Endurance(seconds)));
            assert_eq!(parse(&[name]), None);
            assert_eq!(parse(&[name, flag, "faults"]), None);
        }
        for args in [
            &[][..],
            &["faults"],
            &["smoke", "faults"],
            &["faults", flag, "faults", "1"],
            &["endurance-72h", flag, "endurance-24h"],
            &["endurance-1h", flag, "endurance-1h"],
        ] {
            assert_eq!(parse(args), None);
        }
    }
}
