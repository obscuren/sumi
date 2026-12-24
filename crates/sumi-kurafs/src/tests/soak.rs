//! The soaks (Task 10).
//!
//! - `random_ops_with_power_cuts` (K1, K3, K4, K7): per seed, random calls of every kind on a
//!   64 MiB pool against a model: volumes of both kinds made and removed; files and directories
//!   made, unlinked and renamed (over taken names too, and refused by the rules); writes inline,
//!   in small and in big extents; cuts and growths of every kind; whole contents replaced; modes,
//!   owners and times; reads, listings, lookups and stats. Commits come 5–10 s apart (R11: released blocks wait ≥ 64
//!   commits and ≥ 300 s), with reopens, read-only reopens and rewinds now and then. Two power
//!   cuts per seed, one before the ring wraps (at a random write of a commit) and one after (one
//!   to three writes after the commit's first or second flush: `CutDisk`), each followed by a
//!   power loss that drops, tears or keeps each unflushed write: the cut disk reopens at the last
//!   commit that returned `Ok` or at the one in progress,
//!   exactly as the model has it (K3); a kept root picked at random reads as its commit did (K1);
//!   the check is clean with nothing repaired, by it or by the open (R23); then the run goes on
//!   with the reopened pool and the model of the commit it opened at. A call refused for room
//!   (`NoSpace`, nothing changed) is made once more after a commit (R18); a freeing call (K7,
//!   R19) must then go through. No commit draws more than was reserved or meets `NoSpace`.
//! - `damaged_images_never_panic` (K8): a busy pool's image damaged (random bytes, random whole
//!   blocks, zeroed ranges, a copy of another block), or a wholly random image, opened in both
//!   modes; where it opens: the check, every volume and directory listed, every file read (at
//!   most `MAX_ENTRIES` entries and `MAX_READ` bytes an image: a hostile image can name
//!   huge directories and files), then read-write a change committed and the space rebuilt,
//!   read-only the oldest kept root walked too; all inside `catch_unwind`. No panic: every error
//!   is an `Err`. The slowest image's time is printed; the long twin fails one over 5 s.
//!
//! A failure prints the seed (and the operation or the image) to run again with `KURAFS_SEED`.

use super::check::clean;
use super::pool::{MIB, S, allocated, opts};
use super::volume::ROOT;
use crate::pool::Pool;
use crate::sim::{Rng, SimDisk};
use crate::{
    BIG, BLOCK, Disk, DiskError, Error, Event, INLINE_MAX, Mode, ObjId, ObjKind, Owner, ROOT_OBJ,
    Stat, VolId, VolumeInfo, VolumeKind,
};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::format;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::rc::Rc;
use std::string::String;
use std::time::{Duration, Instant};
use std::vec;
use std::vec::Vec;

const KIB: u64 = 1024;
const PAGE: u64 = BLOCK as u64;
const WINDOW: u64 = PAGE * BIG as u64;

/// Random bytes, a word at a time (`Rng::fill` goes byte by byte, slow in debug for megabytes).
fn fill(rng: &mut Rng, buf: &mut [u8]) {
    let (words, rest) = buf.as_chunks_mut::<8>();
    for w in words {
        *w = rng.next_u64().to_le_bytes();
    }
    rng.fill(rest);
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

// --- The model ------------------------------------------------------------------------------

/// An object as it should be.
#[derive(Debug, Clone, PartialEq)]
struct MObj {
    kind: ObjKind,
    uid: u32,
    gid: u32,
    mode: u32,
    mtime: u64,
    ctime: u64,
    btime: u64,
    /// A file's bytes, shared by the models of the commits that have them.
    data: Rc<Vec<u8>>,
    /// What every write and size change adds 1 to (R87).
    data_gen: u64,
}

impl MObj {
    fn new(kind: ObjKind, o: Owner, now: u64) -> MObj {
        MObj {
            kind,
            uid: o.uid,
            gid: o.gid,
            mode: o.mode & 0o7777,
            mtime: now,
            ctime: now,
            btime: now,
            data: Rc::new(Vec::new()),
            data_gen: 0,
        }
    }
}

/// A volume as it should be.
#[derive(Debug, Clone)]
struct MVol {
    info: VolumeInfo,
    objs: BTreeMap<u64, MObj>,
    /// Directory -> its entries (name -> object).
    dirs: BTreeMap<u64, BTreeMap<Vec<u8>, u64>>,
    /// Directory -> its parent (not for the root).
    parent: BTreeMap<u64, u64>,
}

/// The pool as it should be: its live volumes by id.
type World = BTreeMap<u64, MVol>;

impl MVol {
    fn new(info: VolumeInfo, root: Owner, now: u64) -> MVol {
        let mut v = MVol {
            info,
            objs: BTreeMap::new(),
            dirs: BTreeMap::new(),
            parent: BTreeMap::new(),
        };
        v.objs
            .insert(ROOT_OBJ.0, MObj::new(ObjKind::Dir, root, now));
        v.dirs.insert(ROOT_OBJ.0, BTreeMap::new());
        v
    }

    fn nlink(&self, o: u64) -> u32 {
        match self.dirs.get(&o) {
            Some(es) => 2 + es.values().filter(|c| self.is_dir(**c)).count() as u32,
            None => 1,
        }
    }

    fn stat(&self, o: u64) -> Stat {
        let m = &self.objs[&o];
        Stat {
            kind: m.kind,
            size: m.data.len() as u64,
            nlink: self.nlink(o),
            uid: m.uid,
            gid: m.gid,
            mode: m.mode,
            mtime_ns: m.mtime,
            ctime_ns: m.ctime,
            btime_ns: m.btime,
            data_gen: m.data_gen,
        }
    }

    fn is_dir(&self, o: u64) -> bool {
        self.dirs.contains_key(&o)
    }

    /// Whether `t` is `s` or below it.
    fn within(&self, mut t: u64, s: u64) -> bool {
        loop {
            if t == s {
                return true;
            }
            match self.parent.get(&t) {
                Some(&up) => t = up,
                None => return false,
            }
        }
    }

    fn touch(&mut self, d: u64, now: u64) {
        let m = self.objs.get_mut(&d).unwrap();
        m.mtime = now;
        m.ctime = now;
    }

    fn remove_obj(&mut self, o: u64) {
        self.objs.remove(&o);
        self.dirs.remove(&o);
        self.parent.remove(&o);
    }

    fn create(&self, d: u64, name: &[u8]) -> Result<(), Error> {
        let es = self.dirs.get(&d).ok_or(Error::NotDir)?;
        if es.contains_key(name) {
            return Err(Error::Exists);
        }
        Ok(())
    }

    fn unlink(&self, d: u64, name: &[u8]) -> Result<u64, Error> {
        let es = self.dirs.get(&d).ok_or(Error::NotDir)?;
        let &o = es.get(name).ok_or(Error::NotFound)?;
        if self.dirs.get(&o).is_some_and(|c| !c.is_empty()) {
            return Err(Error::NotEmpty);
        }
        Ok(o)
    }

    /// The outcome of a rename: `Ok(None)` for a no-op, `Ok(Some(replaced))` otherwise.
    fn rename(
        &self,
        fd: u64,
        fname: &[u8],
        td: u64,
        tname: &[u8],
    ) -> Result<Option<Option<u64>>, Error> {
        let fes = self.dirs.get(&fd).ok_or(Error::NotDir)?;
        let tes = self.dirs.get(&td).ok_or(Error::NotDir)?;
        let &s = fes.get(fname).ok_or(Error::NotFound)?;
        if fd == td && fname == tname {
            return Ok(None);
        }
        if self.is_dir(s) && self.within(td, s) {
            return Err(Error::Invalid);
        }
        match tes.get(tname) {
            None => Ok(Some(None)),
            Some(&t) => match (self.is_dir(s), self.is_dir(t)) {
                (false, true) => Err(Error::IsDir),
                (true, false) => Err(Error::NotDir),
                (true, true) if !self.dirs[&t].is_empty() => Err(Error::NotEmpty),
                _ => Ok(Some(Some(t))),
            },
        }
    }

    fn files(&self) -> Vec<u64> {
        self.objs
            .iter()
            .filter(|(_, m)| m.kind == ObjKind::File)
            .map(|(&o, _)| o)
            .collect()
    }
}

/// Every entry of `dir`, read in pages of `page`.
fn list<D: Disk>(
    p: &mut Pool<D>,
    v: VolId,
    dir: ObjId,
    page: usize,
    what: &str,
) -> BTreeMap<Vec<u8>, (u64, ObjKind)> {
    let mut out = BTreeMap::new();
    let mut start = 0;
    loop {
        let pg = p
            .read_dir(v, dir, start, page)
            .unwrap_or_else(|e| panic!("{what}: read_dir {dir:?}: {e:?}"));
        assert!(pg.entries.len() <= page, "{what}");
        for e in pg.entries {
            assert!(
                out.insert(e.name, (e.obj.0, e.kind)).is_none(),
                "{what}: a name listed twice in {dir:?}"
            );
        }
        match pg.next {
            Some(n) => start = n,
            None => return out,
        }
    }
}

/// The pool shows exactly the model: its volumes, every directory's entries, every object's
/// stat and every file's bytes.
fn compare<D: Disk>(p: &mut Pool<D>, w: &World, what: &str) {
    let got = p
        .volumes()
        .unwrap_or_else(|e| panic!("{what}: volumes: {e:?}"));
    let want: Vec<VolumeInfo> = w.values().map(|v| v.info.clone()).collect();
    assert_eq!(got, want, "{what}: volumes");
    for v in w.values() {
        let id = v.info.id;
        assert_eq!(p.volume(&v.info.name), Ok(Some(id)), "{what}");
        for (&d, es) in &v.dirs {
            let got = list(p, id, ObjId(d), 5, what);
            let want: BTreeMap<Vec<u8>, (u64, ObjKind)> = es
                .iter()
                .map(|(n, &o)| (n.clone(), (o, v.objs[&o].kind)))
                .collect();
            assert_eq!(got, want, "{what}: volume {}, directory {d}", v.info.name);
        }
        for (&o, m) in &v.objs {
            let st = p
                .stat(id, ObjId(o))
                .unwrap_or_else(|e| panic!("{what}: stat {o}: {e:?}"));
            assert_eq!(st, v.stat(o), "{what}: volume {}, object {o}", v.info.name);
            if m.kind == ObjKind::File {
                let mut buf = vec![0xEE; m.data.len() + 7];
                let n = p
                    .read(id, ObjId(o), 0, &mut buf)
                    .unwrap_or_else(|e| panic!("{what}: read {o}: {e:?}"));
                assert!(
                    n == m.data.len() && buf[..n] == m.data[..],
                    "{what}: volume {}, file {o} differs",
                    v.info.name
                );
            }
        }
    }
}

/// The check clean, and nothing repaired since the pool opened, by its reads or by the check:
/// in an honest image every copy of every kept block is whole (K1, R23); no bitmap page was
/// rebuilt either (each is a block of a kept root).
fn whole<D: Disk>(p: &mut Pool<D>, what: &str) {
    let r = clean(p, what);
    assert!(r.repaired.is_empty(), "{what}: repaired {:?}", r.repaired);
    let healed: Vec<Event> = p
        .take_events()
        .into_iter()
        .filter(|e| !matches!(e, Event::KeepShortened { .. }))
        .collect();
    assert!(healed.is_empty(), "{what}: {healed:?}");
}

// --- The random run with power cuts ---------------------------------------------------------

/// Names a directory may hold: few, so that creates meet `Exists` and renames land on taken
/// names; one not UTF-8 and one of 255 bytes.
fn names() -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = ["a", "b", "c", "d", "e", "f"]
        .iter()
        .map(|n| n.as_bytes().to_vec())
        .collect();
    out.push(vec![0xC3, 0x28]);
    out.push(vec![b'L'; 255]);
    out
}

const VOLUME_NAMES: [&str; 6] = ["v0", "v1", "v2", "v3", "home/a", "srv/x"];
/// A file grows no larger than this; in a seed that fills the pool, `BIG_END`.
const MAX_END: u64 = MIB;
const BIG_END: u64 = 2 * MIB;
/// The bytes writes take their data from (a random place in it each time).
const JUNK: usize = 4 << 20;
/// Most live volumes, and objects per volume.
const MAX_VOLUMES: usize = 4;
const MAX_OBJECTS: usize = 40;

/// What a call came to.
enum Outcome<T> {
    /// It went through.
    Done(T),
    /// The model's rules refused it (the same error).
    Refused,
    /// Refused for room twice, nothing changed.
    NoRoom,
    /// A power cut came in the commit before its retry: the model is the reopened pool's.
    Cut,
}

/// Counts per call: went through, refused by the rules, refused for room, through on the retry
/// after a commit.
type Calls = BTreeMap<&'static str, [u64; 4]>;

#[derive(Debug, Default)]
struct Tally {
    calls: Calls,
    commits: u64,
    cuts: u64,
    /// Cuts after which the pool opened at the commit in progress.
    in_progress: u64,
    /// Cuts after a commit's slot was durable that the commit returned `Ok` through (a cut in
    /// its wipe of released service blocks: R26).
    stood: u64,
    shortened: u64,
    reopens: u64,
    rewinds: u64,
}

impl Tally {
    fn add(&mut self, o: &Tally) {
        for (k, c) in &o.calls {
            let e = self.calls.entry(k).or_default();
            for i in 0..4 {
                e[i] += c[i];
            }
        }
        self.commits += o.commits;
        self.cuts += o.cuts;
        self.in_progress += o.in_progress;
        self.stood += o.stood;
        self.shortened += o.shortened;
        self.reopens += o.reopens;
        self.rewinds += o.rewinds;
    }
}

/// A [`SimDisk`] that can also be cut a few writes after a flush: `after_flush = Some((f, w))`
/// lets `f` more flushes through, then `w` writes; the next write and every later call are
/// `Gone`. A commit flushes its trees, writes its slot, flushes, and then wipes released service
/// blocks (flushed): a cut a few writes after its first or second flush lands in those writes,
/// which a cut at a random write rarely meets.
struct CutDisk {
    sim: SimDisk,
    after_flush: Option<(u64, u64)>,
    gone: bool,
}

impl CutDisk {
    fn new(sim: SimDisk) -> CutDisk {
        CutDisk {
            sim,
            after_flush: None,
            gone: false,
        }
    }
}

impl Disk for CutDisk {
    fn size(&self) -> u64 {
        self.sim.size()
    }

    fn read(&mut self, off: u64, buf: &mut [u8]) -> Result<(), DiskError> {
        if self.gone {
            return Err(DiskError::Gone);
        }
        self.sim.read(off, buf)
    }

    fn write(&mut self, off: u64, buf: &[u8]) -> Result<(), DiskError> {
        if self.gone {
            return Err(DiskError::Gone);
        }
        if let Some((0, w)) = self.after_flush {
            if w == 0 {
                self.gone = true;
                return Err(DiskError::Gone);
            }
            self.after_flush = Some((0, w - 1));
        }
        self.sim.write(off, buf)
    }

    fn flush(&mut self) -> Result<(), DiskError> {
        if self.gone {
            return Err(DiskError::Gone);
        }
        self.sim.flush()?;
        if let Some((f, w)) = self.after_flush
            && f > 0
        {
            self.after_flush = Some((f - 1, w));
        }
        Ok(())
    }
}

/// Commits per seed: past 64, so the second cut lands on a wrapped ring (live recent slots
/// overwritten, released blocks reused).
const COMMITS: u64 = 80;

struct Soak<'a> {
    seed: u64,
    /// (operation, commit): what a failure names.
    at: &'a Cell<(u64, u64)>,
    rng: Rng,
    p: Option<Pool<CutDisk>>,
    /// The model as the calls so far left it.
    m: World,
    /// The model of every kept root (by commit).
    kept: BTreeMap<u64, World>,
    t: u64,
    /// The soak's commits that returned `Ok`.
    commits: u64,
    /// Before which of its commits a cut is armed.
    cut_at: Vec<u64>,
    armed: bool,
    last_writes: u64,
    op: u64,
    names: Vec<Vec<u8>>,
    /// How large a file grows (a seed in four fills the pool: `BIG_END`).
    max_end: u64,
    junk: Vec<u8>,
    tally: Tally,
}

impl Soak<'_> {
    fn p(&mut self) -> &mut Pool<CutDisk> {
        self.p.as_mut().unwrap()
    }

    fn what(&self) -> String {
        format!(
            "seed {}, op {}, commit {}",
            self.seed, self.op, self.commits
        )
    }

    fn count(&mut self, kind: &'static str, i: usize) {
        self.tally.calls.entry(kind).or_default()[i] += 1;
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> Option<T> {
        if from.is_empty() {
            None
        } else {
            Some(from[self.rng.below(from.len() as u64) as usize])
        }
    }

    fn name(&mut self) -> Vec<u8> {
        let i = self.rng.below(self.names.len() as u64) as usize;
        self.names[i].clone()
    }

    fn owner(&mut self) -> Owner {
        Owner {
            uid: self.rng.below(4) as u32 * 500,
            gid: self.rng.below(4) as u32 * 500,
            mode: self.rng.below(0o10000) as u32,
        }
    }

    fn vol(&mut self) -> Option<u64> {
        let ids: Vec<u64> = self.m.keys().copied().collect();
        self.pick(&ids)
    }

    /// A directory of `v`, now and then a file (`NotDir`).
    fn dir(&mut self, v: u64) -> u64 {
        let all: Vec<u64> = self.m[&v].objs.keys().copied().collect();
        let dirs: Vec<u64> = self.m[&v].dirs.keys().copied().collect();
        if self.rng.below(20) == 0 {
            self.pick(&all).unwrap()
        } else {
            self.pick(&dirs).unwrap()
        }
    }

    /// Mostly an entry that exists, else any name in any directory.
    fn entry(&mut self, v: u64) -> (u64, Vec<u8>) {
        let entries: Vec<(u64, Vec<u8>)> = self.m[&v]
            .dirs
            .iter()
            .flat_map(|(&d, es)| es.keys().map(move |n| (d, n.clone())))
            .collect();
        if entries.is_empty() || self.rng.below(3) == 0 {
            let d = self.dir(v);
            (d, self.name())
        } else {
            entries[self.rng.below(entries.len() as u64) as usize].clone()
        }
    }

    fn file(&mut self) -> Option<(u64, u64)> {
        let all: Vec<(u64, u64)> = self
            .m
            .iter()
            .flat_map(|(&v, m)| m.files().into_iter().map(move |o| (v, o)))
            .collect();
        self.pick(&all)
    }

    /// Makes a mutating call; on `NoSpace` commits and makes it once more (kurafsd's rule,
    /// R18). `None` when a power cut came in that commit.
    fn call<T>(
        &mut self,
        kind: &'static str,
        freeing: bool,
        f: &mut dyn FnMut(&mut Pool<CutDisk>) -> Result<T, Error>,
    ) -> Option<Result<T, Error>> {
        let r = f(self.p());
        if !matches!(r, Err(Error::NoSpace)) {
            return Some(r);
        }
        self.count(kind, 2);
        if self.commit() {
            return None;
        }
        let r = f(self.p());
        match &r {
            Err(Error::NoSpace) => assert!(
                !freeing,
                "{}: K7: a freeing {kind} refused for room after a commit",
                self.what()
            ),
            _ => self.count(kind, 3),
        }
        Some(r)
    }

    /// The call's result against the model's `want`: a refusal must be the model's own; a
    /// refusal for room only where the model says the call is allowed.
    fn settle<T>(
        &mut self,
        kind: &'static str,
        got: Option<Result<T, Error>>,
        want: Result<(), Error>,
    ) -> Outcome<T> {
        let what = self.what();
        match got {
            None => Outcome::Cut,
            Some(Err(Error::NoSpace)) => {
                assert_eq!(want, Ok(()), "{what}: {kind} refused for room");
                Outcome::NoRoom
            }
            Some(Err(e)) => {
                assert_eq!(Err(e), want, "{what}: {kind}");
                self.count(kind, 1);
                Outcome::Refused
            }
            Some(Ok(x)) => {
                assert_eq!(want, Ok(()), "{what}: {kind} went through");
                self.count(kind, 0);
                Outcome::Done(x)
            }
        }
    }

    /// What the pool logged: never a repair or a rebuilt bitmap in an honest run.
    fn events(&mut self) {
        let what = self.what();
        for e in self.p().take_events() {
            match e {
                Event::KeepShortened { floor: 4 } => self.tally.shortened += 1,
                e => panic!("{what}: {e:?}"),
            }
        }
    }

    /// The kept roots of the pool are commits the soak has models of; models of roots no
    /// longer kept are dropped.
    fn prune(&mut self) {
        let roots: BTreeSet<u64> = self.p().kept_roots().iter().map(|r| r.commit).collect();
        for c in &roots {
            assert!(
                self.kept.contains_key(c),
                "{}: kept root {c} unknown",
                self.what()
            );
        }
        self.kept.retain(|c, _| roots.contains(c));
    }

    /// Commits at the soak's time; a cut armed for this commit (or still armed from an earlier
    /// one) may end it: then the disk is cut and reopened ([`Soak::cut`]). Whether that
    /// happened.
    fn commit(&mut self) -> bool {
        if !self.armed && self.cut_at.first() == Some(&self.commits) {
            self.cut_at.remove(0);
            // The first cut at a write of this commit (or of the next, when this one writes
            // fewer than the last). The second inside its slot writes (the recent position in
            // ring A and ring B, then a timed one: one to three writes after its first flush),
            // or one to three writes after its second flush (in the wipe of released service
            // blocks, else in the next commit's first writes).
            if self.cut_at.is_empty() {
                let (f, w) = (1 + self.rng.below(2), 1 + self.rng.below(3));
                self.p().disk_mut().after_flush = Some((f, w));
            } else {
                let w = self.last_writes;
                let k = self.rng.below(w + w / 2 + 4);
                self.p().disk_mut().sim.arm_cut_after(k);
            }
            self.armed = true;
        }
        let ok = self.p().last_commit();
        let n = self.p().next_commit().unwrap();
        let w0 = self.p().disk_mut().sim.writes();
        let t = self.t;
        let r = self.p().commit(t);
        self.t += (5 + self.rng.below(6)) * S;
        let what = self.what();
        match r {
            Ok(c) => {
                assert_eq!(c, n, "{what}");
                assert_eq!(
                    self.p().overruns(),
                    0,
                    "{what}: a commit drew more than reserved"
                );
                assert_eq!(self.p().fallbacks(), 0, "{what}: a commit met NoSpace");
                self.events();
                self.last_writes = self.p().disk_mut().sim.writes() - w0;
                self.commits += 1;
                self.tally.commits += 1;
                self.at.set((self.op, self.commits));
                self.kept.insert(c, self.m.clone());
                self.prune();
                if self.p().disk_mut().gone {
                    // The cut came after the slot was durable (in the wipe of released service
                    // blocks): the commit stands (R26), and the disk is cut there.
                    self.tally.stood += 1;
                    self.cut(c, c);
                    return true;
                }
                false
            }
            Err(e) => {
                assert!(
                    self.armed && e == Error::Disk(DiskError::Gone),
                    "{what}: commit {n}: {e:?}"
                );
                self.cut(ok, n);
                true
            }
        }
    }

    /// The disk after a power cut in commit `n` (the pool stood on `ok`; `ok == n` when the cut
    /// came after `n`'s slot was durable and `n` returned `Ok`): it opens at `ok`, as the model
    /// of `ok` has it, or at `n`, as the calls left the model (K3); a kept root picked
    /// at random reads as its commit did (K1); the check is clean with nothing repaired (R23).
    /// The run goes on with the reopened pool.
    fn cut(&mut self, ok: u64, n: u64) {
        self.armed = false;
        self.tally.cuts += 1;
        let mut p = self.p.take().unwrap();
        // A commit that failed part way fails the pool (decision 10), and every call says so
        // (R26); one cut after its slot was durable returned `Ok` and failed nothing.
        if ok == n {
            assert!(!p.is_failed(), "{}", self.what());
        } else {
            assert_eq!(p.commit(0), Err(Error::Failed), "{}", self.what());
        }
        let mut disk = p.into_disk().sim.power_cut(&mut self.rng);
        let what = format!("{}, cut in commit {n}", self.what());
        let roots: Vec<u64> = {
            let q = Pool::open(&mut disk, Mode::ReadOnly)
                .unwrap_or_else(|e| panic!("{what}: open: {e:?}"));
            let last = q.last_commit();
            if last == n && n != ok {
                self.tally.in_progress += 1;
                self.kept.insert(n, self.m.clone());
            } else {
                assert_eq!(last, ok, "{what}: opened at {last}");
            }
            q.kept_roots().iter().map(|r| r.commit).collect()
        };
        for c in &roots {
            assert!(self.kept.contains_key(c), "{what}: kept root {c} unknown");
        }
        let c = self.pick(&roots).unwrap();
        {
            let mut q = Pool::open_at(&mut disk, c, Mode::ReadOnly)
                .unwrap_or_else(|e| panic!("{what}: open_at {c}: {e:?}"));
            compare(&mut q, &self.kept[&c], &format!("{what}, kept root {c}"));
        }
        let mut q = Pool::open(CutDisk::new(disk), Mode::ReadWrite)
            .unwrap_or_else(|e| panic!("{what}: open: {e:?}"));
        let last = q.last_commit();
        self.m = self.kept[&last].clone();
        compare(&mut q, &self.m, &what);
        whole(&mut q, &what);
        self.p = Some(q);
        self.prune();
    }

    /// Reopens the pool in `mode` (then read-write again): the model, and the check clean.
    fn reopen(&mut self, mode: Mode) {
        self.tally.reopens += 1;
        let what = format!("{}, reopened {mode:?}", self.what());
        let disk = self.p.take().unwrap().into_disk();
        let mut q = Pool::open(disk, mode).unwrap_or_else(|e| panic!("{what}: {e:?}"));
        compare(&mut q, &self.m, &what);
        if mode == Mode::ReadOnly {
            whole(&mut q, &what);
            assert_eq!(q.commit(self.t), Err(Error::ReadOnly), "{what}");
            q = Pool::open(q.into_disk(), Mode::ReadWrite).unwrap();
        }
        self.p = Some(q);
    }

    /// Rewinds to a kept root picked at random (not the newest): its model, the newer roots'
    /// models dropped, the check clean.
    fn rewind(&mut self) {
        let roots: Vec<u64> = self.p().kept_roots().iter().map(|r| r.commit).collect();
        let Some(c) = self.pick(&roots[..roots.len() - 1]) else {
            return;
        };
        self.tally.rewinds += 1;
        let what = format!("{}, rewound to {c}", self.what());
        let disk = self.p.take().unwrap().into_disk();
        let mut q =
            Pool::open_at(disk, c, Mode::ReadWrite).unwrap_or_else(|e| panic!("{what}: {e:?}"));
        self.m = self.kept[&c].clone();
        self.kept.retain(|&k, _| k <= c);
        compare(&mut q, &self.m, &what);
        whole(&mut q, &what);
        self.p = Some(q);
        self.prune();
    }

    // --- The calls ---

    fn create_volume(&mut self) {
        if self.m.len() >= MAX_VOLUMES {
            return;
        }
        let name = VOLUME_NAMES[self.rng.below(VOLUME_NAMES.len() as u64) as usize];
        let kind = if self.rng.below(2) == 0 {
            VolumeKind::File
        } else {
            VolumeKind::Service
        };
        let uuid = [self.rng.below(256) as u8; 16];
        let owner = self.owner();
        let now = self.t;
        let want = if self.m.values().any(|v| v.info.name == name) {
            Err(Error::Exists)
        } else {
            Ok(())
        };
        let got = self.call("create_volume", false, &mut |p| {
            p.create_volume(name, uuid, kind, owner, now)
        });
        let Outcome::Done(id) = self.settle("create_volume", got, want) else {
            return;
        };
        let what = self.what();
        let info = self
            .p()
            .volumes()
            .unwrap()
            .into_iter()
            .find(|i| i.id == id)
            .unwrap();
        assert_eq!(
            (info.name.as_str(), info.kind, info.uuid),
            (name, kind, uuid)
        );
        assert!(!self.m.contains_key(&id.0), "{what}: id {id:?} taken");
        self.m.insert(id.0, MVol::new(info, owner, now));
    }

    fn remove_volume(&mut self) {
        if self.m.len() < 2 {
            return;
        }
        let v = self.vol().unwrap();
        let got = self.call("remove_volume", true, &mut |p| p.remove_volume(VolId(v)));
        if let Outcome::Done(()) = self.settle("remove_volume", got, Ok(())) {
            self.m.remove(&v);
        }
    }

    fn create(&mut self) {
        let Some(v) = self.vol() else { return };
        if self.m[&v].objs.len() >= MAX_OBJECTS {
            return;
        }
        let d = self.dir(v);
        let name = self.name();
        let kind = if self.rng.below(3) == 0 {
            ObjKind::Dir
        } else {
            ObjKind::File
        };
        let owner = self.owner();
        let now = self.t;
        let want = self.m[&v].create(d, &name);
        let got = self.call("create", false, &mut |p| {
            p.create(VolId(v), ObjId(d), &name, kind, owner, now)
        });
        let Outcome::Done(o) = self.settle("create", got, want) else {
            return;
        };
        let what = self.what();
        let m = self.m.get_mut(&v).unwrap();
        assert!(!m.objs.contains_key(&o.0), "{what}: object {o:?} taken");
        m.objs.insert(o.0, MObj::new(kind, owner, now));
        if kind == ObjKind::Dir {
            m.dirs.insert(o.0, BTreeMap::new());
            m.parent.insert(o.0, d);
        }
        m.dirs.get_mut(&d).unwrap().insert(name, o.0);
        m.touch(d, now);
    }

    fn unlink(&mut self) {
        let Some(v) = self.vol() else { return };
        let (d, name) = self.entry(v);
        let now = self.t;
        let want = self.m[&v].unlink(d, &name);
        let got = self.call("unlink", true, &mut |p| {
            p.unlink(VolId(v), ObjId(d), &name, now)
        });
        if let Outcome::Done(()) = self.settle("unlink", got, want.map(|_| ())) {
            let m = self.m.get_mut(&v).unwrap();
            m.dirs.get_mut(&d).unwrap().remove(&name);
            m.remove_obj(want.unwrap());
            m.touch(d, now);
        }
    }

    fn rename(&mut self) {
        let Some(v) = self.vol() else { return };
        let (fd, fname) = self.entry(v);
        let td = self.dir(v);
        let tname = self.name();
        let now = self.t;
        let want = self.m[&v].rename(fd, &fname, td, &tname);
        // A rename over a name frees what it named (K7); one to a free name only adds.
        let freeing = matches!(want, Ok(Some(Some(_))));
        let got = self.call("rename", freeing, &mut |p| {
            p.rename(VolId(v), ObjId(fd), &fname, ObjId(td), &tname, now)
        });
        if let Outcome::Done(()) = self.settle("rename", got, want.map(|_| ()))
            && let Ok(Some(replaced)) = want
        {
            let m = self.m.get_mut(&v).unwrap();
            let s = m.dirs.get_mut(&fd).unwrap().remove(&fname).unwrap();
            if let Some(t) = replaced {
                m.remove_obj(t);
            }
            m.dirs.get_mut(&td).unwrap().insert(tname, s);
            if m.is_dir(s) {
                m.parent.insert(s, td);
            }
            m.touch(fd, now);
            m.touch(td, now);
            m.objs.get_mut(&s).unwrap().ctime = now;
        }
    }

    fn write(&mut self) {
        let Some((v, o)) = self.file() else { return };
        let size = self.m[&v].objs[&o].data.len() as u64;
        let len = 1 + match self.rng.below(10) {
            0..=2 => self.rng.below(1100),
            3..=4 => self.rng.below(3 * PAGE),
            5..=6 => self.rng.below(64 * KIB),
            7 => WINDOW - 1,
            _ => self.rng.below(300 * KIB),
        };
        // A seed that fills the pool rewrites 1–2 MiB from the start half the time: what it
        // replaces waits 64 commits, so the pending blocks fill the pool while the live data
        // (which every check reads) stays small.
        let churn = self.max_end == BIG_END && self.rng.below(2) == 0;
        let (len, pick) = if churn {
            (MIB + self.rng.below(MIB), 0)
        } else {
            (len, self.rng.below(6))
        };
        let off = match pick {
            0 => 0,
            1 => self.rng.below(4) * WINDOW,
            2 => self.rng.below(64) * PAGE,
            3 => size.saturating_sub(self.rng.below(8 * KIB)),
            4 => size,
            _ => self.rng.below(600 * KIB),
        }
        .min(self.max_end - 1);
        let len = len.min(self.max_end - off);
        let from = self.rng.below((JUNK as u64 - len) / 8) as usize * 8;
        let data = self.junk[from..from + len as usize].to_vec();
        let now = self.t;
        let got = self.call("write", false, &mut |p| {
            p.write(VolId(v), ObjId(o), off, &data, now)
        });
        match self.settle("write", got, Ok(())) {
            Outcome::Done(n) => {
                assert_eq!(n, data.len(), "{}", self.what());
                let m = self.m.get_mut(&v).unwrap().objs.get_mut(&o).unwrap();
                let f = Rc::make_mut(&mut m.data);
                let end = (off + len) as usize;
                if f.len() < end {
                    f.resize(end, 0);
                }
                f[off as usize..end].copy_from_slice(&data);
                m.data_gen += 1;
                m.mtime = now;
                m.ctime = now;
            }
            Outcome::NoRoom => {
                let what = self.what();
                let st = self.p().stat(VolId(v), ObjId(o)).unwrap();
                assert_eq!(st.size, size, "{what}: a write refused for room");
            }
            Outcome::Refused | Outcome::Cut => {}
        }
    }

    fn set_size(&mut self) {
        let Some((v, o)) = self.file() else { return };
        let size = self.m[&v].objs[&o].data.len() as u64;
        let to = match self.rng.below(8) {
            0 => 0,
            1 => self.rng.below(INLINE_MAX as u64 + 1),
            2 => self.rng.below(size / WINDOW + 1) * WINDOW,
            3 => self.rng.below(size / PAGE + 1) * PAGE,
            4 => self.rng.below(size + 1),
            5 => size,
            _ => (size + self.rng.below(256 * KIB)).min(self.max_end),
        };
        // A cut to nothing or to a window's edge (always an extent's edge) needs metadata only
        // (K7, R19 amended); any other cut may be refused for room.
        let freeing = to < size && to.is_multiple_of(WINDOW);
        let now = self.t;
        let got = self.call("set_size", freeing, &mut |p| {
            p.set_size(VolId(v), ObjId(o), to, now)
        });
        match self.settle("set_size", got, Ok(())) {
            Outcome::Done(()) => {
                let m = self.m.get_mut(&v).unwrap().objs.get_mut(&o).unwrap();
                if to != size {
                    Rc::make_mut(&mut m.data).resize(to as usize, 0);
                    m.data_gen += 1;
                    m.mtime = now;
                    m.ctime = now;
                }
            }
            Outcome::NoRoom => {
                let what = self.what();
                let st = self.p().stat(VolId(v), ObjId(o)).unwrap();
                assert_eq!(st.size, size, "{what}: a cut refused for room");
            }
            Outcome::Refused | Outcome::Cut => {}
        }
    }

    fn replace(&mut self) {
        let Some((v, o)) = self.file() else { return };
        let len = match self.rng.below(6) {
            0 => 0,
            1 => self.rng.below(INLINE_MAX as u64 + 1),
            2 => self.rng.below(3 * PAGE),
            3..=4 => self.rng.below(96 * KIB + 1),
            _ => self.rng.below(300 * KIB),
        };
        let from = self.rng.below((JUNK as u64 - len) / 8) as usize * 8;
        let data = self.junk[from..from + len as usize].to_vec();
        let now = self.t;
        let got = self.call("replace", false, &mut |p| {
            p.replace_contents(VolId(v), ObjId(o), &data, now)
        });
        match self.settle("replace", got, Ok(())) {
            Outcome::Done(()) => {
                let m = self.m.get_mut(&v).unwrap().objs.get_mut(&o).unwrap();
                m.data = Rc::new(data);
                m.data_gen += 1;
                m.mtime = now;
                m.ctime = now;
            }
            Outcome::NoRoom => {
                let what = self.what();
                let want = self.m[&v].stat(o);
                let st = self.p().stat(VolId(v), ObjId(o)).unwrap();
                assert_eq!(st, want, "{what}: a replacement refused for room");
            }
            Outcome::Refused | Outcome::Cut => {}
        }
    }

    fn attr(&mut self) {
        let Some(v) = self.vol() else { return };
        let all: Vec<u64> = self.m[&v].objs.keys().copied().collect();
        let o = self.pick(&all).unwrap();
        let now = self.t;
        let (vol, obj) = (VolId(v), ObjId(o));
        match self.rng.below(3) {
            0 => {
                // Bits above 0o7777 are cut.
                let mode = self.rng.below(0o20000) as u32;
                let got = self.call("set_mode", false, &mut |p| p.set_mode(vol, obj, mode, now));
                if let Outcome::Done(()) = self.settle("set_mode", got, Ok(())) {
                    let m = self.m.get_mut(&v).unwrap().objs.get_mut(&o).unwrap();
                    m.mode = mode & 0o7777;
                    m.ctime = now;
                }
            }
            1 => {
                let (uid, gid) = (self.rng.next_u64() as u32, self.rng.next_u64() as u32);
                let got = self.call("set_owner", false, &mut |p| {
                    p.set_owner(vol, obj, uid, gid, now)
                });
                if let Outcome::Done(()) = self.settle("set_owner", got, Ok(())) {
                    let m = self.m.get_mut(&v).unwrap().objs.get_mut(&o).unwrap();
                    m.uid = uid;
                    m.gid = gid;
                    m.ctime = now;
                }
            }
            _ => {
                let mtime = self.rng.next_u64();
                let got = self.call("set_mtime", false, &mut |p| {
                    p.set_mtime(vol, obj, mtime, now)
                });
                if let Outcome::Done(()) = self.settle("set_mtime", got, Ok(())) {
                    let m = self.m.get_mut(&v).unwrap().objs.get_mut(&o).unwrap();
                    m.mtime = mtime;
                    m.ctime = now;
                }
            }
        }
    }

    fn read(&mut self) {
        let Some((v, o)) = self.file() else { return };
        let data = self.m[&v].objs[&o].data.clone();
        let size = data.len() as u64;
        let (off, len) = if self.rng.below(4) == 0 {
            (0, size + 7)
        } else {
            (
                self.rng.below(size + 8 * KIB),
                1 + self.rng.below(300 * KIB),
            )
        };
        let mut buf = vec![0xEE; len as usize];
        let what = self.what();
        let n = self
            .p()
            .read(VolId(v), ObjId(o), off, &mut buf)
            .unwrap_or_else(|e| panic!("{what}: read: {e:?}"));
        let (lo, hi) = (off.min(size) as usize, (off + len).min(size) as usize);
        assert!(
            n == hi - lo && buf[..n] == data[lo..hi],
            "{what}: read {off} +{len} of {o} in volume {v}"
        );
        self.count("read", 0);
    }

    fn look(&mut self) {
        let Some(v) = self.vol() else { return };
        let what = self.what();
        match self.rng.below(3) {
            0 => {
                let (d, name) = self.entry(v);
                let m = &self.m[&v];
                let want = match m.dirs.get(&d) {
                    Some(es) => Ok(es.get(&name).map(|&o| ObjId(o))),
                    None => Err(Error::NotDir),
                };
                let got = self.p().lookup(VolId(v), ObjId(d), &name);
                assert_eq!(got, want, "{what}: lookup");
                self.count("lookup", 0);
            }
            1 => {
                let all: Vec<u64> = self.m[&v].objs.keys().copied().collect();
                let o = self.pick(&all).unwrap();
                let want = self.m[&v].stat(o);
                assert_eq!(self.p().stat(VolId(v), ObjId(o)), Ok(want), "{what}: stat");
                self.count("stat", 0);
            }
            _ => {
                let dirs: Vec<u64> = self.m[&v].dirs.keys().copied().collect();
                let d = self.pick(&dirs).unwrap();
                let page = 1 + self.rng.below(8) as usize;
                let got = list(self.p.as_mut().unwrap(), VolId(v), ObjId(d), page, &what);
                let m = &self.m[&v];
                let want: BTreeMap<Vec<u8>, (u64, ObjKind)> = m.dirs[&d]
                    .iter()
                    .map(|(n, &o)| (n.clone(), (o, m.objs[&o].kind)))
                    .collect();
                assert_eq!(got, want, "{what}: read_dir");
                self.count("read_dir", 0);
            }
        }
    }

    /// One call picked at random.
    fn step(&mut self) {
        match self.rng.below(100) {
            0..=1 => self.create_volume(),
            2 => self.remove_volume(),
            3..=14 => self.create(),
            15..=20 => self.unlink(),
            21..=27 => self.rename(),
            28..=54 => self.write(),
            55..=64 => self.set_size(),
            65..=69 => self.attr(),
            70..=84 => self.read(),
            85..=88 => self.replace(),
            _ => self.look(),
        }
    }

    /// A commit, and now and then a full comparison, a reopen or a rewind.
    fn commit_point(&mut self) {
        if self.commit() {
            return;
        }
        if self.commits.is_multiple_of(16) {
            let what = self.what();
            let m = self.m.clone();
            compare(self.p(), &m, &what);
            whole(self.p(), &what);
        }
        // Not while a cut is armed: a rewind writes (its zeroed slots), and the cut belongs to a
        // commit.
        match self.rng.below(60) {
            _ if self.armed => {}
            0 | 1 => self.reopen(Mode::ReadWrite),
            2 => self.reopen(Mode::ReadOnly),
            3 => self.rewind(),
            _ => {}
        }
    }
}

/// One seed of the soak: its tally. `at` names where a failure happened.
fn soak_seed(seed: u64, at: &Cell<(u64, u64)>) -> Tally {
    let mut rng = Rng::new(seed);
    // One cut before the ring wraps (64 recent roots), one after.
    let cut_at = vec![2 + rng.below(38), 66 + rng.below(10)];
    let mut s = Soak {
        seed,
        at,
        rng,
        p: Some(Pool::format(CutDisk::new(SimDisk::new(64 * MIB)), &opts(0)).unwrap()),
        m: World::new(),
        kept: BTreeMap::from([(0, World::new())]),
        t: 5 * S,
        commits: 0,
        cut_at,
        armed: false,
        last_writes: 0,
        op: 0,
        names: names(),
        max_end: if seed.is_multiple_of(4) {
            BIG_END
        } else {
            MAX_END
        },
        junk: vec![0u8; JUNK],
        tally: Tally::default(),
    };
    fill(&mut s.rng, &mut s.junk);
    while s.commits < COMMITS || s.armed || !s.cut_at.is_empty() {
        s.op += 1;
        s.at.set((s.op, s.commits));
        s.step();
        if s.rng.below(6) == 0 {
            s.commit_point();
        }
        if s.commits >= COMMITS && !s.armed && !s.cut_at.is_empty() {
            // A cut whose commit went by while the cut before it was still armed: arm it now.
            s.cut_at = vec![s.commits];
        }
    }
    s.commit();
    let what = format!("{}, the end", s.what());
    let m = s.m.clone();
    compare(s.p(), &m, &what);
    whole(s.p(), &what);
    s.reopen(Mode::ReadWrite);
    assert_eq!(s.tally.cuts, 2, "{what}");
    s.tally
}

/// `iters` seeds from `first`; a failure names its seed and operation.
fn soak(first: u64, iters: u64) -> Tally {
    let mut total = Tally::default();
    for seed in first..first + iters {
        let at = Cell::new((0, 0));
        match catch_unwind(AssertUnwindSafe(|| soak_seed(seed, &at))) {
            Ok(t) => total.add(&t),
            Err(e) => {
                let (op, commit) = at.get();
                std::eprintln!(
                    "random_ops_with_power_cuts: seed {seed} failed at op {op} (after commit \
                     {commit}); again with KURAFS_SEED={seed} KURAFS_ITERS=1"
                );
                resume_unwind(e);
            }
        }
    }
    std::eprintln!(
        "random_ops_with_power_cuts: seeds {first}..{}: {total:?}",
        first + iters
    );
    total
}

#[test]
fn random_ops_with_power_cuts() {
    let iters = env_u64("KURAFS_ITERS", 40);
    let t = soak(env_u64("KURAFS_SEED", 1), iters);
    assert_eq!(t.cuts, 2 * iters);
    if iters < 40 {
        return;
    }
    // Every kind of call went through, and the rules refused the calls they should; calls were
    // refused for room, the keep shortened under pressure, and cuts came after a slot was
    // durable as well as before.
    for kind in [
        "create_volume",
        "remove_volume",
        "create",
        "unlink",
        "rename",
        "write",
        "set_size",
        "replace",
        "set_mode",
        "set_owner",
        "set_mtime",
    ] {
        assert!(t.calls.get(kind).is_some_and(|c| c[0] > 0), "{kind}: {t:?}");
    }
    for kind in ["create", "unlink", "rename"] {
        assert!(t.calls[kind][1] > 0, "{kind} never refused: {t:?}");
    }
    assert!(t.calls["write"][2] > 0 && t.shortened > 0, "{t:?}");
    assert!(t.in_progress > 0 && t.in_progress < t.cuts, "{t:?}");
}

#[test]
#[ignore = "2 000 seeds; run in release"]
fn random_ops_with_power_cuts_long() {
    soak(env_u64("KURAFS_SEED", 1), env_u64("KURAFS_ITERS", 2_000));
}

// --- Damaged and random images --------------------------------------------------------------

/// What one image may cost at most: `MAX_ENTRIES` directory entries listed and `MAX_READ` bytes
/// of files read (a hostile image may name huge directories and files).
const MAX_ENTRIES: u64 = 10_000;
const MAX_READ: u64 = 64 << 20;
const DAMAGED_POOL: u64 = 32 * MIB;

/// A busy 32 MiB pool: two live volumes (file and service) with nested directories and files
/// inline, in small and big extents and sparse; a third (with 150 small files more) removed
/// part way through its walk (6 blocks a commit); 80 commits 5 s apart (the ring wrapped, timed
/// roots kept) with rewrites, so pending lists exist. Returns its image and the pool blocks
/// worth damaging most.
fn busy_image() -> (Vec<u8>, Hot) {
    let mut p = Pool::format(SimDisk::new(DAMAGED_POOL), &opts(0)).unwrap();
    p.set_free_budget(6);
    let mut rng = Rng::new(77);
    let mut t = S;
    let mut files = Vec::new();
    for (name, kind) in [
        ("home", VolumeKind::File),
        ("svc", VolumeKind::Service),
        ("gone", VolumeKind::File),
    ] {
        let v = p.create_volume(name, [9; 16], kind, ROOT, t).unwrap();
        let a = p.create(v, ROOT_OBJ, b"a", ObjKind::Dir, ROOT, t).unwrap();
        let b = p.create(v, a, b"b", ObjKind::Dir, ROOT, t).unwrap();
        for (d, n, len) in [
            (ROOT_OBJ, "inline", 600),
            (a, "small", 3 * PAGE + 9),
            (b, "big", WINDOW + 1000),
            (a, "two", 2 * WINDOW),
        ] {
            let o = p
                .create(v, d, n.as_bytes(), ObjKind::File, ROOT, t)
                .unwrap();
            let mut data = vec![0u8; len as usize];
            rng.fill(&mut data);
            p.write(v, o, 0, &data, t).unwrap();
            files.push((v, o));
        }
        let sparse = p.create(v, b, b"sparse", ObjKind::File, ROOT, t).unwrap();
        p.write(v, sparse, 4 * MIB, b"far", t).unwrap();
        p.commit(t).unwrap();
        t += 5 * S;
    }
    // The doomed volume gets many small files: its tree many leaves, its walk many commits.
    let gone = p.volume("gone").unwrap().unwrap();
    for i in 0..150u64 {
        let o = p
            .create(
                gone,
                ROOT_OBJ,
                format!("f{i}").as_bytes(),
                ObjKind::File,
                ROOT,
                t,
            )
            .unwrap();
        p.write(gone, o, 0, &[i as u8; 300], t).unwrap();
        if i % 10 == 9 {
            p.commit(t).unwrap();
        }
    }
    for c in 0..80u64 {
        let (v, o) = files[rng.below(files.len() as u64) as usize];
        if p.vol(v).is_ok() {
            let mut data = vec![0u8; (1 + rng.below(3 * PAGE)) as usize];
            rng.fill(&mut data);
            p.write(v, o, rng.below(2 * WINDOW), &data, t).unwrap();
            p.set_mode(v, o, (c as u32) & 0o777, t).unwrap();
        }
        if c == 74 {
            p.remove_volume(gone).unwrap();
        }
        p.commit(t).unwrap();
        t += 5 * S;
    }
    assert!(!p.dead_volumes().is_empty(), "the walk is over");
    let n = DAMAGED_POOL / PAGE;
    let hot = Hot {
        rings: [0, n - 1]
            .into_iter()
            .chain(1..=74)
            .chain(n - 75..=n - 2)
            .collect(),
        used: allocated(&p).0.into_iter().collect(),
    };
    (p.into_disk().image().to_vec(), hot)
}

/// The pool blocks worth damaging most.
struct Hot {
    /// The labels and both rings.
    rings: Vec<u64>,
    /// Every block allocated (both copies of metadata).
    used: Vec<u64>,
}

impl Hot {
    fn ring(&self, rng: &mut Rng) -> u64 {
        self.rings[rng.below(self.rings.len() as u64) as usize]
    }

    /// A pool block to damage: a label or ring block (3 in 10), an allocated one (6 in 10) or
    /// any.
    fn target(&self, rng: &mut Rng, blocks: u64) -> u64 {
        match rng.below(10) {
            0..=2 => self.ring(rng),
            3..=8 => self.used[rng.below(self.used.len() as u64) as usize],
            _ => rng.below(blocks),
        }
    }
}

/// Damages `image` in one to three ways; says how.
fn damage(image: &mut [u8], rng: &mut Rng, hot: &Hot) -> Vec<String> {
    let blocks = image.len() as u64 / PAGE;
    let mut how = Vec::new();
    for _ in 0..1 + rng.below(3) {
        match rng.below(4) {
            0 => {
                let mut at = Vec::new();
                for _ in 0..1 + rng.below(16) {
                    let off = hot.target(rng, blocks) * PAGE + rng.below(PAGE);
                    image[off as usize] ^= 1 + rng.below(255) as u8;
                    at.push(off);
                }
                how.push(format!("bytes at {at:?}"));
            }
            1 => {
                let mut at = Vec::new();
                for _ in 0..1 + rng.below(4) {
                    let b = hot.target(rng, blocks);
                    let off = (b * PAGE) as usize;
                    fill(rng, &mut image[off..off + BLOCK]);
                    at.push(b);
                }
                how.push(format!("random blocks {at:?}"));
            }
            2 => {
                let from = hot.target(rng, blocks) * PAGE + rng.below(8) * 512;
                let len = (1 + rng.below(64 * 8)) * 512;
                let to = (from + len).min(image.len() as u64);
                image[from as usize..to as usize].fill(0);
                how.push(format!("zeroed {from}..{to}"));
            }
            _ => {
                let mut at = Vec::new();
                for _ in 0..1 + rng.below(4) {
                    // Half the time a slot or a label put where another was (a stale or
                    // misplaced root).
                    let (a, b) = if rng.below(2) == 0 {
                        (hot.ring(rng), hot.ring(rng))
                    } else {
                        (hot.target(rng, blocks), hot.target(rng, blocks))
                    };
                    let (a, b) = ((a * PAGE) as usize, (b * PAGE) as usize);
                    image.copy_within(a..a + BLOCK, b);
                    at.push((a / BLOCK, b / BLOCK));
                }
                how.push(format!("blocks copied (from, to) {at:?}"));
            }
        }
    }
    how
}

/// What a walk of one image may still spend.
struct Budget {
    entries: u64,
    read: u64,
}

/// Lists every volume and directory and reads every file of the pool, within `b`; every error
/// is only an answer.
fn walk<D: Disk>(p: &mut Pool<D>, b: &mut Budget) {
    let _ = (p.kept_roots(), p.last_commit(), p.usage());
    let Ok(vols) = p.volumes() else { return };
    let mut buf = vec![0u8; 256 * KIB as usize];
    for v in vols {
        let _ = p.volume(&v.name);
        let mut todo = vec![ROOT_OBJ];
        let mut seen = BTreeSet::from([ROOT_OBJ.0]);
        while let Some(d) = todo.pop() {
            let _ = p.stat(v.id, d);
            let mut start = 0;
            loop {
                if b.entries == 0 {
                    return;
                }
                let Ok(page) = p.read_dir(v.id, d, start, 16) else {
                    break;
                };
                for e in &page.entries {
                    b.entries = b.entries.saturating_sub(1);
                    let _ = p.lookup(v.id, d, &e.name);
                    match p.stat(v.id, e.obj) {
                        Ok(st) if st.kind == ObjKind::Dir => {
                            if seen.insert(e.obj.0) {
                                todo.push(e.obj);
                            }
                        }
                        Ok(st) => {
                            let _ = p.read(v.id, e.obj, st.size.saturating_sub(PAGE), &mut buf);
                            let mut off = 0;
                            while off < st.size && b.read > 0 {
                                match p.read(v.id, e.obj, off, &mut buf) {
                                    Ok(n) if n > 0 => {
                                        off += n as u64;
                                        b.read = b.read.saturating_sub(n as u64);
                                    }
                                    _ => break,
                                }
                            }
                        }
                        Err(_) => {}
                    }
                }
                match page.next {
                    Some(n) if n > start => start = n,
                    _ => break,
                }
            }
        }
    }
}

/// What the check of an image that opened said.
#[derive(Debug, Default)]
struct Seen {
    opened: u64,
    clean: u64,
    /// Damage named, a leak or a double use found, or copies repaired.
    found: u64,
    refused: u64,
}

/// Opens `image` in `mode`; where it opens: the check, the walk; read-write, a change committed,
/// the space rebuilt, the check again; read-only, the oldest kept root walked too. Counts what
/// the first check said in `seen`.
fn poke(image: Vec<u8>, mode: Mode, seen: &mut Seen) {
    let mut b = Budget {
        entries: MAX_ENTRIES,
        read: MAX_READ,
    };
    let Ok(mut p) = Pool::open(SimDisk::from_image(image), mode) else {
        return;
    };
    seen.opened += 1;
    match p.check() {
        Ok(r) if r.is_clean() && r.repaired.is_empty() => seen.clean += 1,
        Ok(_) => seen.found += 1,
        Err(_) => seen.refused += 1,
    }
    walk(&mut p, &mut b);
    let t = 1 << 50;
    match mode {
        Mode::ReadWrite => {
            if let Ok(vols) = p.volumes() {
                for v in vols {
                    if let Ok(o) = p.create(v.id, ROOT_OBJ, b"soak", ObjKind::File, ROOT, t) {
                        let _ = p.write(v.id, o, 0, &[7; 5000], t);
                    }
                    let _ = p.unlink(v.id, ROOT_OBJ, b"inline", t);
                }
            }
            let _ = p.create_volume("new", [1; 16], VolumeKind::Service, ROOT, t);
            for i in 0..3 {
                let _ = p.commit(t + i * 10 * S);
            }
            let _ = p.rebuild_space();
            let _ = p.commit(t + 40 * S);
            let _ = p.check();
            walk(&mut p, &mut b);
        }
        Mode::ReadOnly => {
            let oldest = p.kept_roots().first().map(|r| r.commit);
            if let Some(c) = oldest
                && let Ok(mut q) = Pool::open_at(p.into_disk(), c, Mode::ReadOnly)
            {
                let _ = q.check();
                walk(&mut q, &mut b);
            }
        }
    }
}

/// Images from `first` to `first + iters`: damaged copies of a busy pool's, and every 50th a
/// random one (every other of those keeping the busy pool's labels). Returns the slowest image's
/// time (both modes) and what the checks of the read-only opens said.
fn damaged(first: u64, iters: u64) -> (Duration, Seen) {
    let (busy, hot) = busy_image();
    let mut slowest = (Duration::ZERO, first);
    let mut seen = [Seen::default(), Seen::default()];
    let mut failed = Vec::new();
    for i in first..first + iters {
        let mut rng = Rng::new(i.wrapping_mul(0x9E37_79B9) ^ 0x5EED);
        let (image, how) = match i % 50 {
            0 => {
                let mut image = vec![0u8; DAMAGED_POOL as usize];
                fill(&mut rng, &mut image);
                (image, vec![String::from("random")])
            }
            25 => {
                let mut image = vec![0u8; DAMAGED_POOL as usize];
                fill(&mut rng, &mut image);
                let last = image.len() - BLOCK;
                image[..BLOCK].copy_from_slice(&busy[..BLOCK]);
                image[last..].copy_from_slice(&busy[last..]);
                (image, vec![String::from("random, the labels kept")])
            }
            _ => {
                let mut image = busy.clone();
                let how = damage(&mut image, &mut rng, &hot);
                (image, how)
            }
        };
        let start = Instant::now();
        let copy = image.clone();
        let [ro, rw] = &mut seen;
        for (mode, image, seen) in [(Mode::ReadOnly, copy, ro), (Mode::ReadWrite, image, rw)] {
            if catch_unwind(AssertUnwindSafe(|| poke(image, mode, seen))).is_err() {
                failed.push(format!("image {i} ({mode:?}): {how:?}"));
            }
        }
        let took = start.elapsed();
        if took > slowest.0 {
            slowest = (took, i);
        }
        if failed.len() >= 5 {
            break;
        }
    }
    assert!(
        failed.is_empty(),
        "damaged_images_never_panic: panics (again with KURAFS_SEED=<image> KURAFS_ITERS=1):\n{}",
        failed.join("\n")
    );
    let [ro, rw] = seen;
    std::eprintln!(
        "damaged_images_never_panic: images {first}..{}: read-only {ro:?}, read-write {rw:?}; \
         the slowest, image {}, took {:?}",
        first + iters,
        slowest.1,
        slowest.0
    );
    (slowest.0, ro)
}

#[test]
fn damaged_images_never_panic() {
    let iters = env_u64("KURAFS_ITERS", 300);
    let (_, ro) = damaged(env_u64("KURAFS_SEED", 1), iters);
    // Most damage leaves a pool that opens (a good copy, an older root, the other label), and
    // the check of many of those finds it.
    assert!(
        ro.opened * 2 > iters && ro.found * 4 > iters,
        "{ro:?} of {iters}"
    );
}

#[test]
#[ignore = "50 000 images; run in release"]
fn damaged_images_never_panic_long() {
    let (slowest, _) = damaged(env_u64("KURAFS_SEED", 1), env_u64("KURAFS_ITERS", 50_000));
    // A hang is a failure no harness catches: no image may take long (decision 3).
    if !cfg!(debug_assertions) {
        assert!(slowest < Duration::from_secs(5), "{slowest:?}");
    }
}
