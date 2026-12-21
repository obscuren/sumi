//! [`Volume`]: an opened FAT32 volume, and the files and directories it makes.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::bpb::{self, Geometry, Info};
use crate::dir::{ATTR_ARCHIVE, ATTR_DIR, DELETED, DirImage, Entry, MAX_SLOTS, SLOT, short_entry};
use crate::fat::{self, Fat};
use crate::name::{self, Short};
use crate::{CheckReason, Device, Error, FileTimes, MAX_FILE_SIZE, MAX_NAME_UNITS, le};

/// A directory of a volume: the handle [`Volume::root`], [`Volume::create_dir`] and
/// [`Volume::open_dir`] give.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dir(u32);

/// A file being written: made by [`Volume::create_file`], filled by [`Volume::write`] and
/// [`Volume::write_zeros`], ended by [`Volume::finish`] or [`Volume::abort`]. Until
/// [`Volume::finish`] its entry has length 0 and no clusters. A writer dropped without either
/// leaves that empty entry and its clusters lost, and [`Volume::close`] then leaves the volume
/// dirty ([`Error::WritersOpen`]), so a checker frees them: as a cut would. A
/// [`Volume::finish`] refused for space drops the file itself (see there).
///
/// Each writer carries a serial that the volume records for its entry's slot. Deleting that
/// entry (removing or renaming it) forgets the serial, and a new writer in the slot records
/// its own, so a writer whose entry went away can neither complete into nor delete a newer
/// entry that took the same slot (even one with the same name and no clusters):
/// [`Volume::finish`] answers [`Error::Stale`] and [`Volume::abort`] deletes nothing.
#[derive(Debug)]
pub struct FileWriter {
    dir: Dir,
    slot: usize,
    serial: u64,
    short: Short,
    first: u32,
    last: u32,
    clusters: u64,
    len: u64,
    buf: Vec<u8>,
    fill: usize,
}

impl FileWriter {
    /// Bytes written so far.
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// A file being read: made by [`Volume::open_reader`], read by [`Volume::read`].
#[derive(Debug, Clone)]
pub struct FileReader {
    first: u32,
    size: u64,
    pos: u64,
    /// The cluster holding byte `index * cluster_bytes`, when `index` is known.
    cluster: u32,
    index: Option<u64>,
}

impl FileReader {
    pub fn len(&self) -> u64 {
        self.size
    }

    pub fn is_empty(&self) -> bool {
        self.size == 0
    }

    pub fn position(&self) -> u64 {
        self.pos
    }

    /// Moves to byte `pos` (past the end reads nothing).
    pub fn seek(&mut self, pos: u64) {
        self.pos = pos;
    }
}

/// An opened FAT32 volume. See the crate documentation for the order of writes.
pub struct Volume<D: Device> {
    dev: D,
    g: Geometry,
    volume_id: u32,
    label: [u8; 11],
    fat: Fat,
    free: u32,
    hint: u32,
    read_only: bool,
    /// Rewrite every other FAT copy from the first before the first change.
    resync: bool,
    marked: bool,
    failed: bool,
    cache: Option<DirImage>,
    /// Optional per-directory planning bound, independent of FAT's
    /// physical maximum of 65,536 on-disk slots.
    directory_limit: Option<usize>,
    /// Writers made and not yet given to `finish` or `abort` (dropped ones stay counted).
    writers: usize,
    /// The last writer serial handed out.
    serial: u64,
    /// (directory, short entry slot) of each writer's entry, to the writer's serial.
    owners: BTreeMap<(u32, usize), u64>,
}

impl<D: Device> Volume<D> {
    /// Opens a FAT32 volume for writing. Refuses a volume that is not FAT32, one whose boot
    /// sector or FSInfo is bad, and one that needs a checker first (dirty, disk errors seen,
    /// FAT copies that differ). Reads the whole FAT once to count the free clusters; writes
    /// nothing.
    pub fn open(dev: D) -> Result<Self, Error> {
        Self::open_with(dev, Mode::Write)
    }

    /// Opens for writing a volume whose FAT copies may differ, taking the first FAT as the
    /// truth (as `fsck_msdos`, Linux and Windows read it). `fsck_msdos -y` repairs only the
    /// first FAT, so a volume it repaired opens only this way. Before the first change every
    /// other copy is rewritten from the first and flushed. Still refuses a dirty volume and one
    /// with disk errors.
    ///
    /// A test and tool path only. Owner ruling 2026-12-19 (K-E1): recovery does not open or
    /// trust a volume whose FAT copies disagree, and must not call this; the way out is to
    /// export again.
    pub fn open_trusting_first_fat(dev: D) -> Result<Self, Error> {
        Self::open_with(dev, Mode::TrustFirstFat)
    }

    /// Opens a FAT32 volume to read only: a dirty volume, or one whose FAT copies differ, is
    /// accepted (the first FAT is read). Every change answers [`Error::ReadOnly`].
    pub fn open_read_only(dev: D) -> Result<Self, Error> {
        Self::open_with(dev, Mode::ReadOnly)
    }

    fn open_with(mut dev: D, mode: Mode) -> Result<Self, Error> {
        let read_only = mode == Mode::ReadOnly;
        let mut s0 = vec![0u8; crate::SECTOR];
        dev.read(0, &mut s0)?;
        let (g, volume_id, label) = bpb::parse(&s0, dev.size())?;
        let mut fsi = vec![0u8; g.bps as usize];
        dev.read(u64::from(g.fsinfo) * u64::from(g.bps), &mut fsi)?;
        let (_, next) = bpb::parse_fsinfo(&fsi)?;

        // FAT entry 0 carries the media byte: a boot sector fault, named before the FATs are
        // compared.
        let mut f0 = vec![0u8; g.bps as usize];
        dev.read(g.fat_offset(0, 0), &mut f0)?;
        if le::u32(&f0, 0) & 0xFF != u32::from(g.media) {
            return Err(Error::BadBpb(crate::BpbFault::Media));
        }
        let (free, entry1) = scan(&mut dev, &g, mode == Mode::Write)?;
        if !read_only {
            if entry1 & fat::CLEAN == 0 {
                return Err(Error::NeedsCheck(CheckReason::Dirty));
            }
            if entry1 & fat::NO_HARD_ERROR == 0 {
                return Err(Error::NeedsCheck(CheckReason::HardErrors));
            }
        }
        let hint = if g.is_cluster(next) { next } else { 2 };
        Ok(Volume {
            dev,
            g,
            volume_id,
            label,
            fat: Fat::default(),
            free,
            hint,
            read_only,
            resync: mode == Mode::TrustFirstFat,
            marked: false,
            failed: false,
            cache: None,
            directory_limit: None,
            writers: 0,
            serial: 0,
            owners: BTreeMap::new(),
        })
    }

    /// The root directory.
    pub fn root(&self) -> Dir {
        Dir(self.g.root)
    }

    pub fn info(&self) -> Info {
        Info {
            cluster_bytes: self.g.cluster_bytes,
            clusters: self.g.clusters,
            free_clusters: self.free,
            volume_id: self.volume_id,
            label: self.label,
        }
    }

    /// The bytes of clusters a file of `len` bytes takes.
    pub fn bytes_for(&self, len: u64) -> u64 {
        len.div_ceil(u64::from(self.g.cluster_bytes)) * u64::from(self.g.cluster_bytes)
    }

    /// Whether a file of `len` bytes can be written now: [`Error::FileTooLarge`] past
    /// [`MAX_FILE_SIZE`], [`Error::NoSpace`] when the free clusters do not hold its data. Only
    /// the data is counted: a directory that must grow for the file's entry takes clusters
    /// too, which [`Volume::create_file`] checks itself.
    pub fn check_fits(&self, len: u64) -> Result<(), Error> {
        if len > MAX_FILE_SIZE {
            return Err(Error::FileTooLarge);
        }
        if len.div_ceil(u64::from(self.g.cluster_bytes)) > u64::from(self.free) {
            return Err(Error::NoSpace);
        }
        Ok(())
    }

    /// Recheck the session's device identity beneath the directory
    /// and FAT caches. Only guarded devices perform this check.
    pub fn revalidate_device(&mut self) -> Result<(), Error> {
        let r = self.dev.revalidate().map_err(Error::Device);
        self.guard(r)
    }

    /// The device, without closing (nothing is written; a changed volume stays dirty).
    pub fn into_device(self) -> D {
        self.dev
    }

    // ---- reading -----------------------------------------------------------------------

    /// Bound a read-only planning pass, including directory lookups.
    /// A larger directory fails with [`Error::DirectoryLimit`] before
    /// its entries are indexed. No truncated listing is returned.
    /// Set only before starting writers. New changes are refused
    /// with [`Error::ReadOnly`] until the limit is cleared with `None`.
    pub fn limit_directory_entries(&mut self, limit: Option<usize>) {
        if limit.is_some() {
            // An earlier unbounded lookup may already have cached it.
            self.cache = None;
        }
        self.directory_limit = limit;
    }

    /// Every entry of `dir` but `.`, `..` and the volume label.
    pub fn list(&mut self, dir: Dir) -> Result<Vec<Entry>, Error> {
        self.with_dir(dir, |img| img.entries().cloned().collect())
    }

    /// The entry named `name` (without case, long or short name) in `dir`.
    pub fn lookup(&mut self, dir: Dir, name: &str) -> Result<Option<Entry>, Error> {
        let folded = name::fold(name);
        self.with_dir(dir, |img| img.find(&folded).cloned())
    }

    /// Runs `f` on the directory's image (loaded or cached).
    fn with_dir<T>(&mut self, dir: Dir, f: impl FnOnce(&DirImage) -> T) -> Result<T, Error> {
        let r = self.take_dir(dir).map(|img| {
            let v = f(&img);
            self.cache = Some(img);
            v
        });
        self.guard(r)
    }

    /// The directory named `name` in `dir`.
    pub fn open_dir(&mut self, dir: Dir, name: &str) -> Result<Dir, Error> {
        let e = self.lookup(dir, name)?.ok_or(Error::NotFound)?;
        if !e.is_dir() {
            return Err(Error::NotDir);
        }
        if !self.g.is_cluster(e.first_cluster) {
            return self.guard(Err(Error::Corrupt("directory entry without a cluster")));
        }
        Ok(Dir(e.first_cluster))
    }

    /// `wanted` when no entry of `dir` has that name (without case, long or short), else the
    /// first free `stem (n).ext` from n = 2, the stem cut to keep 255 units.
    pub fn free_name(&mut self, dir: Dir, wanted: &str) -> Result<String, Error> {
        name::validate(wanted)?;
        self.with_dir(dir, |img| {
            let taken = |n: &str| img.name_taken(&name::fold(n), None);
            if !taken(wanted) {
                return Ok(String::from(wanted));
            }
            let (stem, ext) = name::split_ext(wanted);
            for n in 2..=99_999u32 {
                let suffix = format!(" ({n})");
                let room = MAX_NAME_UNITS
                    .saturating_sub(suffix.encode_utf16().count() + ext.encode_utf16().count());
                let mut cand = name::shorten(stem, room);
                cand.push_str(&suffix);
                cand.push_str(ext);
                if !taken(&cand) && name::validate(&cand).is_ok() {
                    return Ok(cand);
                }
            }
            Err(Error::DirectoryFull)
        })?
    }

    /// A reader of a file entry from [`Volume::list`] or [`Volume::lookup`].
    pub fn open_reader(&self, e: &Entry) -> Result<FileReader, Error> {
        if e.is_dir() {
            return Err(Error::IsDir);
        }
        Ok(FileReader {
            first: e.first_cluster,
            size: e.len(),
            pos: 0,
            cluster: 0,
            index: None,
        })
    }

    /// Reads from the reader's position into `buf`; answers the bytes read (0 at the end).
    pub fn read(&mut self, r: &mut FileReader, buf: &mut [u8]) -> Result<usize, Error> {
        let res = self.read_inner(r, buf);
        self.guard(res)
    }

    fn read_inner(&mut self, r: &mut FileReader, buf: &mut [u8]) -> Result<usize, Error> {
        let cb = u64::from(self.g.cluster_bytes);
        let mut done = 0usize;
        let mut tmp = Vec::new();
        while done < buf.len() && r.pos < r.size {
            let idx = r.pos / cb;
            self.seek_cluster(r, idx)?;
            let within = r.pos % cb;
            let want = (buf.len() - done) as u64;
            let take = want.min(cb - within).min(r.size - r.pos);
            let start = within / crate::SECTOR as u64 * crate::SECTOR as u64;
            let end = (within + take).div_ceil(crate::SECTOR as u64) * crate::SECTOR as u64;
            tmp.resize((end - start) as usize, 0);
            self.dev
                .read(self.g.cluster_offset(r.cluster) + start, &mut tmp)?;
            let from = (within - start) as usize;
            let src = tmp
                .get(from..from + take as usize)
                .ok_or(Error::Corrupt("read past a cluster"))?;
            buf.get_mut(done..done + take as usize)
                .ok_or(Error::Corrupt("read past the buffer"))?
                .copy_from_slice(src);
            done += take as usize;
            r.pos += take;
        }
        Ok(done)
    }

    /// Makes `r.cluster` the cluster with index `idx` in the file's chain.
    fn seek_cluster(&mut self, r: &mut FileReader, idx: u64) -> Result<(), Error> {
        let (mut c, mut at) = match r.index {
            Some(i) if i <= idx => (r.cluster, i),
            _ => (r.first, 0),
        };
        if !self.g.is_cluster(c) {
            return Err(Error::Corrupt("file without a valid first cluster"));
        }
        while at < idx {
            c = self
                .next(c)?
                .ok_or(Error::Corrupt("chain shorter than the file"))?;
            at += 1;
        }
        r.cluster = c;
        r.index = Some(idx);
        Ok(())
    }

    // ---- writing -----------------------------------------------------------------------

    /// Makes the directory `name` in `dir`.
    pub fn create_dir(&mut self, dir: Dir, name: &str, times: FileTimes) -> Result<Dir, Error> {
        let r = self.create_dir_inner(dir, name, times);
        self.guard(r)
    }

    fn create_dir_inner(&mut self, dir: Dir, name: &str, times: FileTimes) -> Result<Dir, Error> {
        self.begin()?;
        let mut img = self.take_dir(dir)?;
        let plan = self.plan(&img, name, None, None)?;
        // One cluster for the new directory, and whatever the parent must grow by.
        if u64::from(plan.grow) + 1 > u64::from(self.free) {
            self.cache = Some(img);
            return Err(Error::NoSpace);
        }
        // The parent grows first (zeros, then the link), so the new directory's cluster is
        // not taken by the growth.
        self.grow(&mut img, plan.grow)?;
        let c = self.find_free(self.hint)?;
        let mut first = vec![0u8; self.g.cluster_bytes as usize];
        let parent = if dir.0 == self.g.root { 0 } else { dir.0 };
        let dot = short_entry(b".          ", ATTR_DIR, c, 0, &times);
        let dotdot = short_entry(b"..         ", ATTR_DIR, parent, 0, &times);
        if let Some(s) = first.get_mut(..SLOT) {
            s.copy_from_slice(&dot);
        }
        if let Some(s) = first.get_mut(SLOT..2 * SLOT) {
            s.copy_from_slice(&dotdot);
        }
        self.dev.write(self.g.cluster_offset(c), &first)?;
        self.claim(c, None)?;
        self.barrier()?;
        let short = short_entry(&plan.short, ATTR_DIR, c, 0, &times);
        self.place(&mut img, &plan, short)?;
        self.cache = Some(img);
        Ok(Dir(c))
    }

    /// Makes the empty file `name` in `dir` and answers its writer.
    pub fn create_file(
        &mut self,
        dir: Dir,
        name: &str,
        times: FileTimes,
    ) -> Result<FileWriter, Error> {
        let r = self.create_file_inner(dir, name, times);
        self.guard(r)
    }

    fn create_file_inner(
        &mut self,
        dir: Dir,
        name: &str,
        times: FileTimes,
    ) -> Result<FileWriter, Error> {
        self.begin()?;
        let mut img = self.take_dir(dir)?;
        let plan = self.plan(&img, name, None, None)?;
        if plan.grow > self.free {
            self.cache = Some(img);
            return Err(Error::NoSpace);
        }
        self.grow(&mut img, plan.grow)?;
        let short = short_entry(&plan.short, ATTR_ARCHIVE, 0, 0, &times);
        let slot = self.place(&mut img, &plan, short)?;
        self.cache = Some(img);
        self.serial += 1;
        self.owners.insert((dir.0, slot), self.serial);
        self.writers += 1;
        Ok(FileWriter {
            dir,
            slot,
            serial: self.serial,
            short: plan.short,
            first: 0,
            last: 0,
            clusters: 0,
            len: 0,
            buf: vec![0u8; self.g.cluster_bytes as usize],
            fill: 0,
        })
    }

    /// Appends `data` to the file. Refuses the whole call, writing none of its data, when the
    /// file would pass [`MAX_FILE_SIZE`] ([`Error::FileTooLarge`]) or the free clusters cannot
    /// hold it ([`Error::NoSpace`]); see [`Error`] for the only writes a refused call may make.
    pub fn write(&mut self, w: &mut FileWriter, data: &[u8]) -> Result<(), Error> {
        let r = self.append(w, data.len() as u64, Some(data));
        self.guard(r)
    }

    /// Appends `len` zero bytes (a sparse range of the source), with the same refusals as
    /// [`Volume::write`].
    pub fn write_zeros(&mut self, w: &mut FileWriter, len: u64) -> Result<(), Error> {
        let r = self.append(w, len, None);
        self.guard(r)
    }

    fn append(&mut self, w: &mut FileWriter, len: u64, data: Option<&[u8]>) -> Result<(), Error> {
        self.begin()?;
        let total = w.len.checked_add(len).ok_or(Error::FileTooLarge)?;
        if total > MAX_FILE_SIZE {
            return Err(Error::FileTooLarge);
        }
        let cb = u64::from(self.g.cluster_bytes);
        if total.div_ceil(cb) - w.clusters > u64::from(self.free) {
            return Err(Error::NoSpace);
        }
        let mut left = len;
        let mut at = 0usize;
        while left > 0 {
            let room = w.buf.len() - w.fill;
            let n = (room as u64).min(left) as usize;
            let dst = w
                .buf
                .get_mut(w.fill..w.fill + n)
                .ok_or(Error::Corrupt("writer buffer"))?;
            match data {
                Some(d) => dst.copy_from_slice(d.get(at..at + n).ok_or(Error::Corrupt("data"))?),
                None => dst.fill(0),
            }
            w.fill += n;
            at += n;
            left -= n as u64;
            w.len += n as u64;
            if w.fill == w.buf.len() {
                self.spill(w)?;
            }
        }
        Ok(())
    }

    /// Writes the writer's full buffer into a new cluster, then claims it after the last one.
    fn spill(&mut self, w: &mut FileWriter) -> Result<(), Error> {
        let prev = (w.last != 0).then_some(w.last);
        let start = prev.map_or(self.hint, |p| p + 1);
        let c = self.find_free(start)?;
        self.dev.write(self.g.cluster_offset(c), &w.buf)?;
        self.claim(c, prev)?;
        if w.first == 0 {
            w.first = c;
        }
        w.last = c;
        w.clusters += 1;
        w.fill = 0;
        Ok(())
    }

    /// Ends the file and makes it complete: writes its last cluster (zero padded), makes the
    /// chain durable, then records the first cluster and the length in its entry. The entry is
    /// in the device's cache until the next barrier or [`Volume::flush`]; the file is
    /// *published* once a flush has returned after this call: from then on a cut loses it
    /// only while it is being renamed or removed.
    ///
    /// The file is made complete whole or not at all. [`Error::NoSpace`] comes only when the last,
    /// partly filled cluster finds no free cluster (another writer took the rest after this
    /// file's last [`Volume::write`]): the file is then dropped as [`Volume::abort`] drops it,
    /// its empty entry removed and its clusters freed, so nothing of it is left, not even lost
    /// clusters. [`Error::Stale`] (the entry was removed or renamed underneath, or another
    /// entry took its slot) frees the clusters the same way and leaves that other entry alone.
    pub fn finish(&mut self, mut w: FileWriter) -> Result<Entry, Error> {
        self.writers = self.writers.saturating_sub(1);
        let r = self.finish_inner(&mut w);
        self.guard(r)
    }

    /// Whether the volume still records `w` as the owner of its entry's slot.
    fn owns(&self, w: &FileWriter) -> bool {
        self.owners.get(&(w.dir.0, w.slot)) == Some(&w.serial)
    }

    fn finish_inner(&mut self, w: &mut FileWriter) -> Result<Entry, Error> {
        self.begin()?;
        if w.fill > 0 {
            if self.free == 0 {
                self.abort_inner(w)?;
                return Err(Error::NoSpace);
            }
            if let Some(rest) = w.buf.get_mut(w.fill..) {
                rest.fill(0);
            }
            self.spill(w)?;
        }
        self.barrier()?;
        let mut img = self.take_dir(w.dir)?;
        let intact = self.owns(w)
            && img.entry_at(w.slot).is_some_and(|e| {
                e.short == w.short && !e.is_dir() && e.first_cluster == 0 && e.size == 0
            });
        if !intact {
            self.cache = Some(img);
            if w.first != 0 {
                self.free_chain(w.first)?;
            }
            return Err(Error::Stale);
        }
        let size = u32::try_from(w.len).map_err(|_| Error::FileTooLarge)?;
        self.owners.remove(&(w.dir.0, w.slot));
        img.set_extent(w.slot, w.first, size)
            .ok_or(Error::Corrupt("finished entry not found"))?;
        let from = w.slot * SLOT;
        self.write_dir(&img, from, from + SLOT)?;
        let e = img
            .entry_at(w.slot)
            .cloned()
            .ok_or(Error::Corrupt("finished entry not found"));
        self.cache = Some(img);
        e
    }

    /// Drops a file being written: its clusters are freed and its empty entry removed (unless
    /// the entry is gone or another took its slot: that one is left alone).
    pub fn abort(&mut self, w: FileWriter) -> Result<(), Error> {
        self.writers = self.writers.saturating_sub(1);
        let r = self.abort_inner(&w);
        self.guard(r)
    }

    fn abort_inner(&mut self, w: &FileWriter) -> Result<(), Error> {
        self.begin()?;
        let mut img = self.take_dir(w.dir)?;
        let owned = self.owns(w);
        let found = img
            .entry_at(w.slot)
            .filter(|e| owned && e.short == w.short && e.first_cluster == 0)
            .cloned();
        if let Some(e) = found {
            self.delete(&mut img, &e)?;
        }
        self.cache = Some(img);
        if w.first != 0 {
            self.dev.flush()?;
            self.free_chain(w.first)?;
        }
        Ok(())
    }

    /// Removes the file `name` from `dir`: its entries first (flushed), then its clusters.
    pub fn remove_file(&mut self, dir: Dir, name: &str) -> Result<(), Error> {
        let r = self.remove_inner(dir, name);
        self.guard(r)
    }

    fn remove_inner(&mut self, dir: Dir, name: &str) -> Result<(), Error> {
        self.begin()?;
        let mut img = self.take_dir(dir)?;
        let folded = name::fold(name);
        let Some(e) = img.find(&folded).cloned() else {
            self.cache = Some(img);
            return Err(Error::NotFound);
        };
        if e.is_dir() {
            self.cache = Some(img);
            return Err(Error::IsDir);
        }
        self.delete(&mut img, &e)?;
        self.cache = Some(img);
        self.dev.flush()?;
        if e.first_cluster != 0 {
            self.free_chain(e.first_cluster)?;
        }
        Ok(())
    }

    /// Gives the file `from` in `from_dir` the name `to` in `to_dir` (a file only); this is
    /// how the export moves a complete staging file to its final name. The old entries are
    /// deleted and flushed before the new ones are written: a cut in between leaves the file's
    /// clusters lost, never reachable from two names, so a published file can be lost while
    /// it is being renamed. It is published under the new name once a flush has returned
    /// after this call. Renaming to the same name in another case is allowed.
    pub fn rename_file(
        &mut self,
        from_dir: Dir,
        from: &str,
        to_dir: Dir,
        to: &str,
    ) -> Result<(), Error> {
        let r = self.rename_inner(from_dir, from, to_dir, to);
        self.guard(r)
    }

    fn rename_inner(
        &mut self,
        from_dir: Dir,
        from: &str,
        to_dir: Dir,
        to: &str,
    ) -> Result<(), Error> {
        self.begin()?;
        name::validate(to)?;
        let folded = name::fold(from);
        let src = self
            .with_dir(from_dir, |img| img.find(&folded).cloned())?
            .ok_or(Error::NotFound)?;
        if src.is_dir() {
            return Err(Error::IsDir);
        }
        let same = from_dir == to_dir;
        let mut img = self.take_dir(to_dir)?;
        let except = same.then_some(src.short_slot);
        let freed = same.then_some((src.first_slot, src.short_slot + 1));
        let plan = match self.plan(&img, to, except, freed) {
            Ok(p) => p,
            Err(e) => {
                self.cache = Some(img);
                return Err(e);
            }
        };
        if plan.grow > self.free {
            self.cache = Some(img);
            return Err(Error::NoSpace);
        }
        let mut short = src.raw;
        if let Some(n) = short.get_mut(..11) {
            n.copy_from_slice(&plan.short);
        }
        if let Some(nt) = short.get_mut(12) {
            *nt = 0;
        }
        if same {
            self.delete(&mut img, &src)?;
            self.dev.flush()?;
        } else {
            self.cache = Some(img);
            let mut from_img = self.take_dir(from_dir)?;
            self.delete(&mut from_img, &src)?;
            self.cache = Some(from_img);
            self.dev.flush()?;
            img = self.take_dir(to_dir)?;
        }
        self.grow(&mut img, plan.grow)?;
        self.place(&mut img, &plan, short)?;
        self.cache = Some(img);
        Ok(())
    }

    /// Makes every change so far durable, with the FSInfo counts. The volume stays marked
    /// dirty until [`Volume::close`]. Any failure here (the device's, or an FSInfo sector
    /// that no longer reads as one) stops every later change ([`Error::Failed`]).
    pub fn flush(&mut self) -> Result<(), Error> {
        if self.failed {
            return Err(Error::Failed);
        }
        if self.read_only || !self.marked {
            return Ok(());
        }
        let r = self.flush_inner();
        if r.is_err() {
            self.failed = true;
            self.cache = None;
        }
        r
    }

    fn flush_inner(&mut self) -> Result<(), Error> {
        self.barrier()?;
        self.write_fsinfo()?;
        self.dev.flush()?;
        Ok(())
    }

    /// Flushes everything, then marks the volume clean (the last write) and flushes again.
    /// A volume that was never changed is not written at all.
    ///
    /// While a writer is open (made by [`Volume::create_file`] and never given to
    /// [`Volume::finish`] or [`Volume::abort`], for instance dropped on an early return), its
    /// empty entry and lost clusters are on the volume: `close` then flushes every change but
    /// does not mark the volume clean, and answers [`Error::WritersOpen`]. A checker frees the
    /// lost clusters, and [`Volume::open`] refuses the volume until one has.
    ///
    /// On an error the failure is reported and the clean mark is not guaranteed: a checker
    /// must look at the volume.
    pub fn close(mut self) -> Result<D, Error> {
        if self.failed {
            return Err(Error::Failed);
        }
        if self.read_only || !self.marked {
            return Ok(self.dev);
        }
        self.flush_inner()?;
        if self.writers > 0 {
            return Err(Error::WritersOpen);
        }
        let e1 = self.fat.raw(&mut self.dev, &self.g, 1)?;
        self.fat
            .set_raw(&mut self.dev, &self.g, 1, e1 | fat::CLEAN)?;
        self.fat.commit(&mut self.dev, &self.g)?;
        self.dev.flush()?;
        Ok(self.dev)
    }

    // ---- internals ---------------------------------------------------------------------

    /// Stops changes after a device error or corruption.
    fn guard<T>(&mut self, r: Result<T, Error>) -> Result<T, Error> {
        if matches!(r, Err(Error::Device(_) | Error::Corrupt(_))) {
            self.failed = true;
            self.cache = None;
        }
        r
    }

    /// Before the first change: refuse when read-only or failed; mark the volume dirty (after
    /// rewriting the other FAT copies, when trusting the first). Every changing call starts
    /// here, before its own checks, so a call refused by those checks may still have written
    /// the dirty mark and the FAT resync, never anything else.
    fn begin(&mut self) -> Result<(), Error> {
        if self.read_only || self.directory_limit.is_some() {
            return Err(Error::ReadOnly);
        }
        if self.failed {
            return Err(Error::Failed);
        }
        if self.resync {
            self.copy_first_fat()?;
            self.resync = false;
        }
        if !self.marked {
            let e1 = self.fat.raw(&mut self.dev, &self.g, 1)?;
            self.fat
                .set_raw(&mut self.dev, &self.g, 1, e1 & !fat::CLEAN)?;
            self.barrier()?;
            self.marked = true;
        }
        Ok(())
    }

    /// Rewrites every other FAT copy from the first (the sectors holding entries), then
    /// flushes. Only the first FAT's entries reach any chain, so this changes nothing a reader
    /// of the first FAT sees.
    fn copy_first_fat(&mut self) -> Result<(), Error> {
        const BATCH: u32 = 32;
        let sectors = self.g.used_fat_sectors();
        let mut buf = vec![0u8; self.g.bps as usize * BATCH as usize];
        let mut s = 0u32;
        while s < sectors {
            let n = BATCH.min(sectors - s);
            let b = buf
                .get_mut(..n as usize * self.g.bps as usize)
                .ok_or(Error::Corrupt("copy buffer"))?;
            self.dev.read(self.g.fat_offset(0, s), b)?;
            for copy in 1..self.g.fats {
                self.dev.write(self.g.fat_offset(copy, s), b)?;
            }
            s += n;
        }
        self.dev.flush()?;
        Ok(())
    }

    /// Writes the FAT changes to every copy (the device flushed first), then flushes.
    fn barrier(&mut self) -> Result<(), Error> {
        self.fat.commit(&mut self.dev, &self.g)?;
        self.dev.flush()?;
        Ok(())
    }

    fn write_fsinfo(&mut self) -> Result<(), Error> {
        let off = u64::from(self.g.fsinfo) * u64::from(self.g.bps);
        let mut s = vec![0u8; self.g.bps as usize];
        self.dev.read(off, &mut s)?;
        bpb::parse_fsinfo(&s)?;
        le::put32(&mut s, bpb::FSI_FREE, self.free);
        le::put32(&mut s, bpb::FSI_NEXT, self.hint);
        self.dev.write(off, &s)?;
        Ok(())
    }

    /// The cluster after `c` in its chain, `None` at the end.
    fn next(&mut self, c: u32) -> Result<Option<u32>, Error> {
        let v = self.fat.get(&mut self.dev, &self.g, c)?;
        if v >= fat::EOC_MIN {
            Ok(None)
        } else if v == fat::BAD || !self.g.is_cluster(v) {
            Err(Error::Corrupt("bad link in a cluster chain"))
        } else {
            Ok(Some(v))
        }
    }

    /// A free cluster, searching from `start` and wrapping. Claims nothing.
    fn find_free(&mut self, start: u32) -> Result<u32, Error> {
        if self.free == 0 {
            return Err(Error::NoSpace);
        }
        let max = self.g.max_cluster();
        let start = if self.g.is_cluster(start) { start } else { 2 };
        for c in (start..=max).chain(2..start) {
            if self.fat.get(&mut self.dev, &self.g, c)? == 0 {
                return Ok(c);
            }
        }
        Err(Error::Corrupt("free count above the free clusters"))
    }

    /// Ends a chain at `c` (after `prev` when given). `c`'s contents are already written.
    fn claim(&mut self, c: u32, prev: Option<u32>) -> Result<(), Error> {
        self.fat.set(&mut self.dev, &self.g, c, fat::EOC)?;
        if let Some(p) = prev {
            self.fat.set(&mut self.dev, &self.g, p, c)?;
        }
        self.free -= 1;
        self.hint = if c >= self.g.max_cluster() { 2 } else { c + 1 };
        Ok(())
    }

    /// Frees a chain no entry reaches any more. The whole chain is walked first and refused,
    /// with nothing freed, when it is broken, loops or reaches the root directory's cluster
    /// ([`Error::Corrupt`]). Other cross-links (a chain running into another file's or
    /// directory's clusters) are not detected: finding them needs every chain of the volume.
    fn free_chain(&mut self, first: u32) -> Result<(), Error> {
        let mut c = first;
        let mut steps = 0u32;
        loop {
            if !self.g.is_cluster(c) {
                return Err(Error::Corrupt("bad cluster in a chain being freed"));
            }
            if c == self.g.root {
                return Err(Error::Corrupt(
                    "a chain being freed reaches the root directory",
                ));
            }
            steps += 1;
            match self.next(c)? {
                Some(n) if steps <= self.g.clusters => c = n,
                Some(_) => return Err(Error::Corrupt("loop in a cluster chain")),
                None => break,
            }
        }
        let mut c = first;
        loop {
            let next = self.next(c)?;
            self.fat.set(&mut self.dev, &self.g, c, 0)?;
            self.free += 1;
            match next {
                Some(n) => c = n,
                None => return Ok(()),
            }
        }
    }

    /// The directory's image, from the cache when it holds this directory.
    fn take_dir(&mut self, d: Dir) -> Result<DirImage, Error> {
        if let Some(img) = self.cache.take()
            && img.first == d.0
        {
            return Ok(img);
        }
        if !self.g.is_cluster(d.0) {
            return Err(Error::Corrupt("directory outside the volume"));
        }
        let cb = self.g.cluster_bytes as usize;
        let max = (MAX_SLOTS * SLOT).div_ceil(cb);
        let mut clusters = vec![d.0];
        let mut bytes = vec![0u8; cb];
        self.dev.read(self.g.cluster_offset(d.0), &mut bytes)?;
        let mut c = d.0;
        while let Some(n) = self.next(c)? {
            if clusters.len() >= max {
                return Err(Error::Corrupt("directory longer than FAT allows"));
            }
            let at = bytes.len();
            bytes.resize(at + cb, 0);
            let dst = bytes
                .get_mut(at..)
                .ok_or(Error::Corrupt("directory buffer"))?;
            self.dev.read(self.g.cluster_offset(n), dst)?;
            clusters.push(n);
            c = n;
        }
        // The raw directory is already bounded to 2 MiB by MAX_SLOTS.
        // Its decoded names and lookup indexes can be much larger.
        if self
            .directory_limit
            .is_some_and(|max| DirImage::exceeds_limit(&bytes, max))
        {
            return Err(Error::DirectoryLimit);
        }
        Ok(DirImage::new(d.0, clusters, bytes))
    }

    /// Writes the device sectors holding bytes `from..to` of the directory, in order.
    fn write_dir(&mut self, img: &DirImage, from: usize, to: usize) -> Result<(), Error> {
        let bps = self.g.bps as usize;
        let mut s = from / bps * bps;
        while s < to {
            let off = self.dir_offset(img, s)?;
            let data = img
                .bytes
                .get(s..s + bps)
                .ok_or(Error::Corrupt("directory write past its bytes"))?;
            self.dev.write(off, data)?;
            s += bps;
        }
        Ok(())
    }

    /// Marks an entry's slots deleted and writes them, sector by sector from the first with a
    /// flush between: the long name's head goes first, so no cut leaves long-name entries
    /// that no short entry follows.
    fn delete(&mut self, img: &mut DirImage, e: &Entry) -> Result<(), Error> {
        img.delete(e);
        // A writer whose entry this was is stale from now on.
        self.owners.remove(&(img.first, e.short_slot));
        let bps = self.g.bps as usize;
        let (from, to) = (e.first_slot * SLOT, (e.short_slot + 1) * SLOT);
        for sec in from / bps..=(to - 1) / bps {
            if sec > from / bps {
                self.dev.flush()?;
            }
            self.write_dir(img, sec * bps, sec * bps + 1)?;
        }
        Ok(())
    }

    /// Checks a new name against the directory and works out its entries: the short name,
    /// the long-name entries, and how many clusters the directory must grow by. `except` is an
    /// entry the name may match (a rename to itself); `freed` are slots that will be free.
    fn plan(
        &mut self,
        img: &DirImage,
        name: &str,
        except: Option<usize>,
        freed: Option<(usize, usize)>,
    ) -> Result<Plan, Error> {
        name::validate(name)?;
        let folded = name::fold(name);
        if img.name_taken(&folded, except) {
            return Err(Error::Exists);
        }
        let taken = |s: &Short| img.short_taken(s, except);
        let mut tail = None;
        let (short, lfn) = match name::exact_short(name) {
            Some(s) => (s, Vec::new()),
            None => {
                let (base, ext) = name::basis(name);
                let mut plain = [b' '; 11];
                for (d, b) in plain.iter_mut().zip(base.iter()) {
                    *d = *b;
                }
                for (d, b) in plain.iter_mut().skip(8).zip(ext.iter()) {
                    *d = *b;
                }
                // Only the case differs: the plain basis, no tail (as Windows does).
                let lossless = name::fold(&name::short_display(&plain, 0)) == folded;
                let short = if lossless && !taken(&plain) {
                    plain
                } else {
                    // Any free tail will do; start where the last one for this basis ended.
                    let hint = img.tail_hint(&plain).clamp(1, 999_999);
                    let n = (hint..=999_999u32)
                        .chain(1..hint)
                        .find(|&n| !taken(&name::with_tail(&base, &ext, n)))
                        .ok_or(Error::DirectoryFull)?;
                    tail = Some((plain, n + 1));
                    name::with_tail(&base, &ext, n)
                };
                (short, name::lfn_entries(name, &short))
            }
        };
        let need = lfn.len() + 1;
        let per = self.g.cluster_bytes as usize / SLOT;
        let grow = if img.find_run(need, freed).is_some() {
            0
        } else {
            let tail = img.free_tail(freed);
            (need - tail.min(need)).div_ceil(per)
        };
        if img.slots() + grow * per > MAX_SLOTS {
            return Err(Error::DirectoryFull);
        }
        Ok(Plan {
            short,
            lfn,
            grow: grow as u32,
            tail,
        })
    }

    /// Adds `n` zeroed clusters to the directory: each written, then linked; then a barrier.
    fn grow(&mut self, img: &mut DirImage, n: u32) -> Result<(), Error> {
        if n == 0 {
            return Ok(());
        }
        let cb = self.g.cluster_bytes as usize;
        let zeros = vec![0u8; cb];
        for _ in 0..n {
            let last = *img
                .clusters
                .last()
                .ok_or(Error::Corrupt("empty directory"))?;
            let c = self.find_free(last + 1)?;
            self.dev.write(self.g.cluster_offset(c), &zeros)?;
            self.claim(c, Some(last))?;
            img.push_cluster(c, cb);
        }
        self.barrier()
    }

    /// Writes the planned entries into the first free run (the directory already grew).
    /// Answers the short entry's slot.
    fn place(
        &mut self,
        img: &mut DirImage,
        plan: &Plan,
        short: [u8; SLOT],
    ) -> Result<usize, Error> {
        let n = plan.lfn.len() + 1;
        let end = img.end();
        let at = img
            .find_run(n, None)
            .ok_or(Error::Corrupt("no room after growing the directory"))?;
        if at + n > end {
            // Slots past the end marker may hold old bytes (another writer's, or a deleted
            // directory's). Zero them, durably, in every sector the run touches and in the
            // slot just after the run, before any slot of the run is written: then no cut
            // in `write_run` can show them as entries.
            let bps = self.g.bps as usize;
            let to = (at + n) * SLOT;
            let stop = (to.div_ceil(bps) * bps)
                .max(to + SLOT)
                .min(img.slots() * SLOT);
            self.zero_after_end(img, end * SLOT, stop)?;
        }
        let mut all = plan.lfn.clone();
        all.push(short);
        img.put(at, &all)
            .ok_or(Error::Corrupt("slot past the directory"))?;
        if let Some((basis, next)) = plan.tail {
            img.set_tail_hint(basis, next);
        }
        self.write_run(img, at * SLOT, (at + n) * SLOT)?;
        Ok(at + n - 1)
    }

    /// Zeroes the non-zero bytes of `from..to` (at or past the end marker) in `img` and on
    /// the device, sector by sector, then flushes if anything was written.
    fn zero_after_end(&mut self, img: &mut DirImage, from: usize, to: usize) -> Result<(), Error> {
        let bps = self.g.bps as usize;
        let mut wrote = false;
        let mut sec = from / bps;
        while sec * bps < to {
            let lo = from.max(sec * bps);
            let hi = to.min((sec + 1) * bps);
            if img.zero_after_end(lo, hi) {
                self.write_dir(img, sec * bps, sec * bps + 1)?;
                wrote = true;
            }
            sec += 1;
        }
        if wrote {
            self.dev.flush()?;
        }
        Ok(())
    }

    /// Writes a new name's slots (bytes `from..to` of the directory, already in `img`).
    ///
    /// One sector: one write. A run over several sectors is never left, at any cut, with a
    /// live entry past an end marker (hidden until some writer appends there) or with long-name
    /// entries that no short entry follows (`fsck_msdos` crashes on those). So, flushing after
    /// each step: the sectors before the last get the run's slots as deleted placeholders, in
    /// order; the last sector (the short entry) gets its real slots; then the earlier sectors
    /// get their real long-name slots, from the last back to the first. [`Volume::place`] has
    /// already zeroed, durably, every byte past the old end marker in the sectors the run
    /// touches and the slot after it, so a placeholder that replaces the end marker exposes
    /// only zeros (a new end marker) until the last sector is written. Every state between is a
    /// valid directory, at worst a short name whose long name a checker drops.
    fn write_run(&mut self, img: &DirImage, from: usize, to: usize) -> Result<(), Error> {
        let bps = self.g.bps as usize;
        let first = from / bps;
        let last = (to - 1) / bps;
        if first == last {
            return self.write_dir(img, from, to);
        }
        for sec in first..last {
            let mut b = img
                .bytes
                .get(sec * bps..(sec + 1) * bps)
                .ok_or(Error::Corrupt("directory write past its bytes"))?
                .to_vec();
            for slot in (from.max(sec * bps)..to.min((sec + 1) * bps)).step_by(SLOT) {
                let at = slot - sec * bps;
                if let Some(e) = b.get_mut(at..at + SLOT) {
                    e.fill(0);
                    if let Some(x) = e.first_mut() {
                        *x = DELETED;
                    }
                }
            }
            let off = self.dir_offset(img, sec * bps)?;
            self.dev.write(off, &b)?;
            self.dev.flush()?;
        }
        self.write_dir(img, last * bps, last * bps + 1)?;
        for sec in (first..last).rev() {
            self.dev.flush()?;
            self.write_dir(img, sec * bps, sec * bps + 1)?;
        }
        Ok(())
    }

    /// The device offset of byte `at` (a sector start) of the directory.
    fn dir_offset(&self, img: &DirImage, at: usize) -> Result<u64, Error> {
        let cb = self.g.cluster_bytes as usize;
        let c = *img
            .clusters
            .get(at / cb)
            .ok_or(Error::Corrupt("directory write past its clusters"))?;
        Ok(self.g.cluster_offset(c) + (at % cb) as u64)
    }
}

/// The entries a new name needs.
struct Plan {
    short: Short,
    lfn: Vec<[u8; SLOT]>,
    grow: u32,
    /// The basis a numeric tail was used for, and the tail to try next time.
    tail: Option<(Short, u32)>,
}

/// How a volume is opened.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Write,
    TrustFirstFat,
    ReadOnly,
}

/// Reads the FAT once: with `compare`, checks that the other copies agree; counts free
/// clusters, and answers that count with entry 1 of the first copy.
fn scan<D: Device>(dev: &mut D, g: &Geometry, compare: bool) -> Result<(u32, u32), Error> {
    const BATCH: u32 = 32;
    let bps = g.bps as usize;
    let max = g.max_cluster();
    let per = g.entries_per_sector();
    let sectors = g.used_fat_sectors();
    let mut free = 0u32;
    let mut e1 = 0;
    let mut first = vec![0u8; bps * BATCH as usize];
    let mut other = vec![0u8; bps * BATCH as usize];
    let mut s = 0u32;
    while s < sectors {
        let n = BATCH.min(sectors - s);
        let len = n as usize * bps;
        let a = first.get_mut(..len).ok_or(Error::Corrupt("scan buffer"))?;
        dev.read(g.fat_offset(0, s), a)?;
        // Only entries 0 to max_cluster are compared and counted.
        let entries = (u64::from(n) * u64::from(per))
            .min(u64::from(max) + 1 - u64::from(s) * u64::from(per)) as usize;
        if compare {
            // Entries 0 and 1 are not compared: checkers set the clean bit in the first FAT
            // only (`fsck_msdos -y` does), and only the first FAT's flags are read.
            let from = if s == 0 { 8 } else { 0 };
            for copy in 1..g.fats {
                let b = other.get_mut(..len).ok_or(Error::Corrupt("scan buffer"))?;
                dev.read(g.fat_offset(copy, s), b)?;
                if first.get(from..entries * 4) != other.get(from..entries * 4) {
                    return Err(Error::NeedsCheck(CheckReason::FatMismatch));
                }
            }
        }
        let a = first.get(..entries * 4).unwrap_or(&[]);
        for (i, e) in a.as_chunks::<4>().0.iter().enumerate() {
            let c = s * per + i as u32;
            let v = u32::from_le_bytes(*e);
            match c {
                0 => {}
                1 => e1 = v,
                _ if v & fat::MASK == 0 => free += 1,
                _ => {}
            }
        }
        s += n;
    }
    Ok((free, e1))
}
