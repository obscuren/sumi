//! Opt-in desktop-pressure coverage. Use only a newly created test tree,
//! an unprivileged source connection and ordinary application APIs.
use std::fs::{self, File};
use std::io::{Read, Write};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};
use sumi_proto::kura::recovery::AS_COPY;
use sumi_recovery::guest::connect;
const HOME: &str = "/home/shelltest";
const N: u64 = 1000;
const CHUNK: usize = 65536;
fn data(i: usize) -> Vec<u8> {
    (0..CHUNK).map(|p| ((p * 17 + i * 7) % 251) as u8).collect()
}

pub fn prepare() -> Result<(), String> {
    let setup = || -> std::io::Result<()> {
        let path = format!("{HOME}/m7-files");
        fs::create_dir(&path)?;
        for i in 0..N {
            let mut f = File::create_new(format!("{path}/item-{i}"))?;
            f.write_all(&i.to_le_bytes())?;
            if i % 100 == 99 {
                f.sync_all()?
            }
        }
        let mut f = File::create_new(format!("{HOME}/m7-data"))?;
        for i in 0..128 {
            f.write_all(&data(i))?;
            if i % 8 == 7 {
                f.sync_all()?
            }
        }
        Ok(())
    };
    setup().map_err(|e| format!("restore setup {e}"))
}
fn copy(name: &str) -> Result<String, String> {
    let src = format!("{HOME}/{name}");
    let target = format!("{src}-copy");
    let start = Instant::now();
    let mut api = connect(&src).map_err(|e| format!("connect {e}"))?;
    api.history().map_err(|e| format!("list {e}"))?;
    let page = start.elapsed();
    let id = api
        .groups
        .first()
        .and_then(|g| g.first())
        .ok_or("no saved entries")?
        .id;
    api.select(id).map_err(|e| format!("select {e}"))?;
    let stop = Arc::new(AtomicBool::new(false));
    let done = stop.clone();
    let progress = Arc::new(AtomicUsize::new(0));
    let completed = progress.clone();
    let reader = std::thread::spawn(move || -> Result<_, String> {
        let mut max = Duration::ZERO;
        let mut reads = 0;
        while !done.load(Ordering::Acquire) {
            let start = Instant::now();
            if fs::read("/home/shelltest/k5-note").map_err(|e| e.to_string())? != b"original\n" {
                return Err("unrelated file changed".into());
            }
            max = max.max(start.elapsed());
            reads += 1;
            completed.fetch_add(1, Ordering::Release);
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok((reads, max))
    });
    std::thread::sleep(Duration::from_millis(35));
    let before = progress.load(Ordering::Acquire);
    let result = (|| {
        let t = Instant::now();
        let plan = api
            .review("", AS_COPY, Some(&target), false, vec![])
            .map_err(|e| format!("plan {name}: {e}"))?;
        let plan_time = t.elapsed();
        let t = Instant::now();
        let r = api
            .commit(plan.prepared, false, false)
            .map_err(|e| format!("commit {name}: {e}"))?;
        let elapsed = t.elapsed();
        if r.destination != target
            || r.undo != [0; 16]
            || api.result(r.op).map_err(|e| format!("receipt {e}"))?.phase != AS_COPY
        {
            return Err("wrong copy result".to_string());
        }
        Ok((plan_time, elapsed))
    })();
    let during = progress.load(Ordering::Acquire) - before;
    stop.store(true, Ordering::Release);
    let (count, latency) = reader.join().map_err(|_| "reader failed")??;
    let (review, elapsed) = result?;
    // Require multiple independent reads within the transaction window.
    // Do not mistake startup reads for progress or gate on host clock jitter.
    if count == 0 || (review + elapsed > Duration::from_millis(100) && during < 3) {
        return Err("concurrent read unavailable".into());
    }
    let t = Instant::now();
    api.cancel().map_err(|e| format!("release {e}"))?;
    Ok(format!(
        "{name} first={page:?} review={review:?} apply={elapsed:?} release={:?} reads={count} during={during} max={latency:?}\n",
        t.elapsed()
    ))
}
pub fn verify() -> Result<(), String> {
    let a = copy("m7-files")?;
    let b = copy("m7-data")?;
    let verify = || -> std::io::Result<()> {
        let path = format!("{HOME}/m7-files-copy");
        if fs::read_dir(&path)?
            .collect::<std::io::Result<Vec<_>>>()?
            .len()
            != N as usize
        {
            return Err(std::io::Error::other("partial directory"));
        }
        for i in 0..N {
            if fs::read(format!("{path}/item-{i}"))? != i.to_le_bytes() {
                return Err(std::io::Error::other("item differs"));
            }
        }
        let mut f = File::open(format!("{HOME}/m7-data-copy"))?;
        let mut block = vec![0; CHUNK];
        for i in 0..128 {
            f.read_exact(&mut block)?;
            if block != data(i) {
                return Err(std::io::Error::other("data differs"));
            }
        }
        if f.read(&mut block)? != 0 {
            return Err(std::io::Error::other("long output"));
        }
        let mut proof = File::create_new(format!("{HOME}/m7-proof"))?;
        proof.write_all(a.as_bytes())?;
        proof.write_all(b.as_bytes())?;
        proof.sync_all()
    };
    verify().map_err(|e| format!("readback {e}"))
}
