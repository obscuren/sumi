//! How much memory a move of very many files takes. An app has 22 MiB for everything.
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    time::Instant,
};
use sumi_files::{
    disk::Disk,
    list::{Identity, Kind, Meta, Trouble},
    place::Place,
    work::{Answer, Asker, Clash, Item, Request, Why, run},
};

/// Counts what is allocated. While something grows, its old place and its new one both count.
struct Counting;

static NOW: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);

#[global_allocator]
static COUNTING: Counting = Counting;

// SAFETY: every call goes on to the system's allocator with the same arguments.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        MOST.fetch_max(
            NOW.fetch_add(layout.size(), Relaxed) + layout.size(),
            Relaxed,
        );
        // SAFETY: as the caller has to see to it.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        NOW.fetch_sub(layout.size(), Relaxed);
        // SAFETY: as the caller has to see to it.
        unsafe { System.dealloc(at, layout) }
    }
}

/// `/apps/t` with `folders` folders and `files` files in each, or with files only if there are no
/// folders. Nothing of it is in memory: a path says what is there.
struct Computed {
    home: Place,
    folders: u64,
    files: u64,
    /// The copy has its name.
    named: Cell<bool>,
    copy: Cell<bool>,
    /// The entry of the copy that was made last. Those before it are there too.
    last: Cell<u64>,
    source: Cell<bool>,
    /// How many files and folders of the source went.
    removed: Cell<u64>,
}

const COPY: u64 = 1 << 40;

/// The entries are copied in the order of their names, and so in the order of these.
fn order(at: &Place) -> u64 {
    let number = |name: &str| {
        let digits = name.trim_matches(|c: char| !c.is_ascii_digit());
        digits.parse().map_or(0, |n: u64| n + 1)
    };
    let mut names = at.as_str().split('/').skip(3).map(number);
    let mut next = || names.next().unwrap_or(0);
    next() << 32 | next()
}

impl Computed {
    fn new(folders: u64, files: u64) -> Self {
        Self {
            home: place("/home/me"),
            folders,
            files,
            named: Cell::new(false),
            copy: Cell::new(false),
            last: Cell::new(0),
            source: Cell::new(true),
            removed: Cell::new(0),
        }
    }

    /// Which one this is, and whether it is a folder.
    fn find(&self, at: &Place) -> Result<(Identity, bool), Trouble> {
        let path = at.as_str();
        let root = |service| Ok((Identity { service, file: 1 }, true));
        let copy = if self.named.get() {
            "/tmp/t"
        } else {
            "/tmp/.t.part-1"
        };
        let (service, start, there, below) = match path {
            "/" => return root(9),
            "/home/me" => return root(1),
            "/apps" => return root(2),
            "/tmp" => return root(3),
            _ => {
                if let Some(below) = path.strip_prefix(copy) {
                    (3, COPY, self.copy.get(), below)
                } else {
                    let below = path.strip_prefix("/apps/t").ok_or(Trouble::Gone)?;
                    (2, 0, self.source.get(), below)
                }
            }
        };
        if !there {
            return Err(Trouble::Gone);
        }
        let mut number = 2;
        let mut folder = true;
        for name in below.split('/').filter(|name| !name.is_empty()) {
            folder = name.starts_with("folder");
            let digits = name.trim_matches(|c: char| !c.is_ascii_digit());
            let digits: u64 = digits.parse().map_err(|_| Trouble::Gone)?;
            number = number * (1 << 19) + digits + 2;
        }
        if service == 3 && order(at) > self.last.get() {
            return Err(Trouble::Gone);
        }
        let id = Identity {
            service,
            file: start + number,
        };
        Ok((id, folder))
    }

    fn make(&self, at: &Place) {
        self.copy.set(true);
        self.last.set(order(at));
    }

    fn change(&self, at: &Place) -> Result<bool, Trouble> {
        let source = at.as_str().starts_with("/apps/");
        if source {
            self.removed.set(self.removed.get() + 1);
        }
        Ok(source)
    }
}

impl Disk for Computed {
    fn home(&self) -> &Place {
        &self.home
    }

    fn random(&self) -> Result<u64, Trouble> {
        Ok(1)
    }

    fn look(&self, at: &Place) -> Result<(Kind, Meta), Trouble> {
        let (id, folder) = self.find(at)?;
        let meta = Meta {
            size: 10,
            mtime_ns: 1,
            mode: 0o700,
            id,
        };
        Ok((if folder { Kind::Folder } else { Kind::File }, meta))
    }

    fn names(&self, at: &Place, each: &mut dyn FnMut(&str) -> bool) -> Result<(), Trouble> {
        let (id, _) = self.find(at)?;
        let root = at.name().is_some_and(|name| !name.starts_with("folder"));
        let (what, end, count) = if root && self.folders > 0 {
            ("folder", "", self.folders)
        } else {
            ("source-file-", ".rs", self.files)
        };
        let mut name = String::new();
        for n in (0..count).rev() {
            use std::fmt::Write;
            name.clear();
            let _ = write!(name, "{what}{n:06}{end}");
            let there = id.service != 3 || {
                let above = order(at);
                let own = if above == 0 {
                    (n + 1) << 32
                } else {
                    above | (n + 1)
                };
                own <= self.last.get()
            };
            if there && !each(&name) {
                break;
            }
        }
        Ok(())
    }

    fn make_folder(&self, at: &Place, _: u16) -> Result<(), Trouble> {
        self.make(at);
        Ok(())
    }

    fn copy_file(
        &self,
        _: &Place,
        to: &Place,
        _: &AtomicBool,
        _: &mut dyn FnMut(u64),
    ) -> Result<(), Trouble> {
        self.make(to);
        Ok(())
    }

    fn copy_link(&self, _: &Place, _: &Place) -> Result<(), Trouble> {
        Err(Trouble::NotPossible)
    }

    fn rename_new(&self, _: &Place, _: &Place) -> Result<(), Trouble> {
        self.named.set(true);
        Ok(())
    }

    fn set(&self, _: &Place, _: Option<u16>, _: Option<u64>) -> Result<(), Trouble> {
        Ok(())
    }

    fn write_new(&self, _: &Place, _: &[u8]) -> Result<(), Trouble> {
        Err(Trouble::NotPossible)
    }

    fn read(&self, _: &Place, _: usize) -> Result<Vec<u8>, Trouble> {
        Err(Trouble::NotPossible)
    }

    fn sync(&self, _: &Place) -> Result<(), Trouble> {
        Ok(())
    }

    fn remove_file(&self, at: &Place) -> Result<(), Trouble> {
        self.change(at).map(drop)
    }

    fn remove_folder(&self, at: &Place) -> Result<(), Trouble> {
        let source = self.change(at)?;
        if at.as_str().matches('/').count() == 2 {
            let root = if source { &self.source } else { &self.copy };
            root.set(false);
        }
        Ok(())
    }
}

/// Very many files in `/apps/from`, which are done one after the other. `/apps/to` is on the same
/// volume, and `/tmp` is not.
struct Chosen {
    home: Place,
    /// Whether a file leaves its place when it gets its new name.
    moves: bool,
    /// Whether it cannot bring to its disk what it has.
    fails: bool,
    part: Cell<bool>,
    /// How many have their new names.
    done: Cell<u64>,
}

impl Chosen {
    fn find(&self, at: &Place) -> Result<(Kind, Identity), Trouble> {
        let id = |service, file| Identity { service, file };
        let path = at.as_str();
        let folder = match path {
            "/home/me" => Some(id(1, 1)),
            "/apps" => Some(id(2, 1)),
            "/apps/from" => Some(id(2, 2)),
            "/apps/to" => Some(id(2, 3)),
            "/tmp" => Some(id(3, 1)),
            _ => None,
        };
        if let Some(id) = folder {
            return Ok((Kind::Folder, id));
        }
        let digits = path.split_once("picture-").map(|(_, rest)| &rest[..6]);
        let n: u64 = digits.and_then(|n| n.parse().ok()).ok_or(Trouble::Gone)?;
        let done = n < self.done.get();
        let there = if path.starts_with("/apps/from/") {
            !(self.moves && done)
        } else if path.contains(".part-") {
            self.part.get() && n == self.done.get()
        } else {
            done
        };
        let service = if path.starts_with("/tmp/") { 3 } else { 2 };
        there
            .then_some((Kind::File, id(service, n + 10)))
            .ok_or(Trouble::Gone)
    }
}

impl Disk for Chosen {
    fn home(&self) -> &Place {
        &self.home
    }

    fn random(&self) -> Result<u64, Trouble> {
        Ok(1)
    }

    fn look(&self, at: &Place) -> Result<(Kind, Meta), Trouble> {
        let (kind, id) = self.find(at)?;
        let meta = Meta {
            size: 10,
            mtime_ns: 1,
            mode: 0o600,
            id,
        };
        Ok((kind, meta))
    }

    fn names(&self, _: &Place, _: &mut dyn FnMut(&str) -> bool) -> Result<(), Trouble> {
        Ok(())
    }

    fn make_folder(&self, _: &Place, _: u16) -> Result<(), Trouble> {
        Err(Trouble::NotPossible)
    }

    fn copy_file(
        &self,
        _: &Place,
        _: &Place,
        _: &AtomicBool,
        _: &mut dyn FnMut(u64),
    ) -> Result<(), Trouble> {
        self.part.set(true);
        Ok(())
    }

    fn copy_link(&self, _: &Place, _: &Place) -> Result<(), Trouble> {
        Err(Trouble::NotPossible)
    }

    fn rename_new(&self, _: &Place, _: &Place) -> Result<(), Trouble> {
        self.part.set(false);
        self.done.set(self.done.get() + 1);
        Ok(())
    }

    fn set(&self, _: &Place, _: Option<u16>, _: Option<u64>) -> Result<(), Trouble> {
        Ok(())
    }

    fn write_new(&self, _: &Place, _: &[u8]) -> Result<(), Trouble> {
        Err(Trouble::NotPossible)
    }

    fn read(&self, _: &Place, _: usize) -> Result<Vec<u8>, Trouble> {
        Err(Trouble::NotPossible)
    }

    fn sync(&self, _: &Place) -> Result<(), Trouble> {
        if self.fails {
            return Err(Trouble::Damaged);
        }
        Ok(())
    }

    fn remove_file(&self, _: &Place) -> Result<(), Trouble> {
        Err(Trouble::NotPossible)
    }

    fn remove_folder(&self, _: &Place) -> Result<(), Trouble> {
        Err(Trouble::NotPossible)
    }
}

struct Nobody;

impl Asker for Nobody {
    fn ask(&self, _: &Clash) -> Option<(Answer, bool)> {
        None
    }
}

fn place(path: &str) -> Place {
    Place::parse(path, &Place::root(), &Place::root()).unwrap()
}

/// Copies or moves it all. Gives why it was not done, and how much memory that took.
fn run_all(disk: &Computed, moves: bool) -> (Option<Why>, usize) {
    let item = |path| Item {
        place: place(path),
        id: disk.find(&place(path)).unwrap().0,
    };
    let (items, to) = (vec![item("/apps/t")], item("/tmp"));
    let request = if moves {
        Request::Move { items, to }
    } else {
        Request::Copy { items, to }
    };
    let before = NOW.load(Relaxed);
    MOST.store(before, Relaxed);
    let outcome = run(disk, request, &Nobody, &AtomicBool::new(false), &mut |_| {});
    let most = MOST.load(Relaxed) - before;
    assert_eq!(outcome.done + outcome.left.len(), 1);
    assert_eq!(outcome.unfinished, []);
    (outcome.left.first().map(|(_, why)| *why), most)
}

/// The same for `count` files that were chosen one by one.
fn run_chosen(count: u64, moves: bool, fails: bool) -> usize {
    let disk = Chosen {
        home: place("/home/me"),
        moves,
        fails,
        part: Cell::new(false),
        done: Cell::new(0),
    };
    let item = |path: &str| Item {
        place: place(path),
        id: disk.find(&place(path)).unwrap().1,
    };
    let from = |n| item(&format!("/apps/from/holiday picture-{n:06}.jpeg"));
    let items = (0..count).map(from).collect();
    let request = if moves {
        let to = item("/apps/to");
        Request::Move { items, to }
    } else {
        let to = item("/tmp");
        Request::Copy { items, to }
    };
    let before = NOW.load(Relaxed);
    MOST.store(before, Relaxed);
    let outcome = run(
        &disk,
        request,
        &Nobody,
        &AtomicBool::new(false),
        &mut |_| {},
    );
    assert_eq!((outcome.done as u64, outcome.left), (count, vec![]));
    MOST.load(Relaxed) - before
}

/// Moves `count` chosen files to another volume, and none can go from its old place.
fn run_staying(count: u64) -> usize {
    let disk = Chosen {
        home: place("/home/me"),
        moves: false,
        fails: false,
        part: Cell::new(false),
        done: Cell::new(0),
    };
    let item = |path: &str| Item {
        place: place(path),
        id: disk.find(&place(path)).unwrap().1,
    };
    let from = |n| item(&format!("/apps/from/holiday picture-{n:06}.jpeg"));
    let items = (0..count).map(from).collect();
    let to = item("/tmp");
    let before = NOW.load(Relaxed);
    MOST.store(before, Relaxed);
    let outcome = run(
        &disk,
        Request::Move { items, to },
        &Nobody,
        &AtomicBool::new(false),
        &mut |_| {},
    );
    let told = (outcome.done, outcome.left.len(), outcome.both.len());
    assert_eq!(told, (0, count as usize, count as usize));
    MOST.load(Relaxed) - before
}

/// All in one test, as others at the same time would count too.
#[test]
fn a_move_of_very_many_files_needs_little_memory() {
    const MIB: usize = 1 << 20;
    for (moves, fails) in [(false, false), (true, false), (true, true)] {
        let most = run_chosen(100_000, moves, fails);
        println!(
            "100000 chosen files, moved within a volume: {moves}, no sync: {fails}: {most} bytes"
        );
        // There is no room to undo so many, so nothing is kept for that.
        assert!(most < MIB, "{most}");
    }
    let most = run_chosen(10_000, true, false);
    println!("10000 chosen files, moved within a volume, with an undo: {most} bytes");
    assert!(most < 6 * MIB, "{most}");
    // Each of them is told, with both its places.
    let begin = Instant::now();
    let most = run_staying(100_000);
    let time = begin.elapsed().as_millis();
    println!("100000 chosen files that stay: {most} bytes, {time} ms");
    assert!(most < 32 * MIB, "{most}");
    for (folders, files, limit) in [
        (200, 999, 8 * MIB),
        (0, 50_000, 8 * MIB),
        (0, 100_000, 8 * MIB),
        // Nearly as much as there can be of both, marks and names.
        (0, 144_000, 12 * MIB),
    ] {
        let disk = Computed::new(folders, files);
        let (why, most) = run_all(&disk, true);
        println!("{folders} folders with {files} files: {most} bytes");
        assert_eq!(why, None);
        assert_eq!(disk.removed.get(), 1 + folders + files * folders.max(1));
        assert!(!disk.source.get() && disk.copy.get());
        assert!(most < limit, "{most}");
    }
    // More than that is refused, and then everything is as before.
    for (folders, files, moves) in [(400, 1000, true), (400, 1000, false), (0, 500_000, true)] {
        let disk = Computed::new(folders, files);
        let (why, most) = run_all(&disk, moves);
        println!("{folders} folders with {files} files, refused: {most} bytes");
        assert_eq!(why, Some(Why::TooMany));
        assert_eq!(disk.removed.get(), 0);
        assert!(disk.source.get() && !disk.copy.get() && !disk.named.get());
        assert!(most < 8 * MIB, "{most}");
    }
}
