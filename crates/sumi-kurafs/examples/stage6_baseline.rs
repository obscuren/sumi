//! Short C04 host sample. Run the same source and build profile on each revision.
//! cargo run --locked --offline -p sumi-kurafs --example stage6_baseline
//! Each row starts with a fresh in-memory disk. Times include engine and simulator
//! costs. Do not extrapolate physical I/O throughput or enforce budgets here.

use std::time::Instant;
use sumi_kurafs::{
    Disk, DiskError, FormatOptions, Mode, ObjKind, Owner, Pool, ROOT_OBJ, VolumeKind,
    sim::{Rng, SimDisk},
};

const SIZE: u64 = 64 << 20;
const SEED: u64 = 6;
const BLOCK: usize = 128 << 10;
const FILES: usize = 16;

struct Measured<'a> {
    disk: SimDisk,
    read_bytes: &'a std::cell::Cell<u64>,
}

impl Disk for Measured<'_> {
    fn size(&self) -> u64 {
        self.disk.size()
    }
    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        self.disk.read(off, buf)?;
        self.read_bytes
            .set(self.read_bytes.get() + buf.len() as u64);
        Ok(())
    }
    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        self.disk.write(off, buf)
    }
    fn flush(&mut self) -> Result<(), DiskError> {
        self.disk.flush()
    }
}

fn main() {
    let owner = Owner {
        uid: 1,
        gid: 1,
        mode: 0o700,
    };
    let names: Vec<_> = (0..FILES).map(|i| format!("item-{i:02}")).collect();
    let mut payload = vec![0; BLOCK * 4];
    Rng::new(SEED).fill(&mut payload);
    println!(
        "sample,disk_bytes,seed,files,payload_bytes,create_commit_ns,write_commit_ns,mount_ns,mount_read_bytes,lookup_ns,read_ns"
    );
    for sample in 1..=3 {
        let count = std::cell::Cell::new(0);
        let mut disk = Measured {
            disk: SimDisk::new(SIZE),
            read_bytes: &count,
        };
        let mut pool = Pool::format(
            &mut disk,
            &FormatOptions {
                pool_uuid: [1; 16],
                device_uuid: [2; 16],
                install_uuid: [0x49; 16],
                now_ns: 1,
            },
        )
        .unwrap();
        let vol = pool
            .create_volume("bench", [3; 16], VolumeKind::File, owner, 2)
            .unwrap();
        pool.commit(3).unwrap();
        let mut ids = Vec::with_capacity(FILES);
        let start = Instant::now();
        for name in &names {
            ids.push(
                pool.create(vol, ROOT_OBJ, name.as_bytes(), ObjKind::File, owner, 4)
                    .unwrap(),
            );
        }
        pool.commit(5).unwrap();
        let create = start.elapsed().as_nanos();

        let start = Instant::now();
        for (i, bytes) in payload.chunks_exact(BLOCK).enumerate() {
            assert_eq!(
                pool.write(vol, ids[0], (i * BLOCK) as u64, bytes, 6)
                    .unwrap(),
                BLOCK
            );
        }
        pool.commit(7).unwrap();
        let write = start.elapsed().as_nanos();
        drop(pool);

        count.set(0);
        let start = Instant::now();
        let mut pool = Pool::open(disk, Mode::ReadWrite).unwrap();
        let mount = start.elapsed().as_nanos();
        let mount_bytes = count.get();
        let start = Instant::now();
        for (name, id) in names.iter().zip(&ids) {
            assert_eq!(
                pool.lookup(vol, ROOT_OBJ, name.as_bytes()).unwrap(),
                Some(*id)
            );
        }
        let lookup = start.elapsed().as_nanos();
        let mut actual = vec![0; payload.len()];
        let start = Instant::now();
        for (i, bytes) in actual.chunks_exact_mut(BLOCK).enumerate() {
            assert_eq!(
                pool.read(vol, ids[0], (i * BLOCK) as u64, bytes).unwrap(),
                BLOCK
            );
        }
        let read = start.elapsed().as_nanos();
        assert_eq!(actual, payload);
        drop(pool);
        println!(
            "{sample},{SIZE},{SEED},{FILES},{},{create},{write},{mount},{},{lookup},{read}",
            payload.len(),
            mount_bytes
        );
    }
}
