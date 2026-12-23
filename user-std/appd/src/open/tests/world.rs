//! What the tests of installing and of answering share: apps written as data, the rules once
//! more and random apps.
use super::*;

#[derive(Clone, Debug, PartialEq)]
pub struct New {
    pub at: Location,
    pub id: String,
    pub files: String,
}
pub fn new(at: Location, id: &str, accepts: &[&str], types: &[(&str, &[&str], &str)]) -> New {
    let mut files = format!("accepts={accepts:?}\n");
    for (mime, extensions, parent) in types {
        files += &format!("[types.\"{mime}\"]\nname=\"T\"\nextensions={extensions:?}\n");
        if !parent.is_empty() {
            files += &format!("kind_of=\"{parent}\"\n");
        }
    }
    let id = id.into();
    New { at, id, files }
}
pub fn home(name: &str) -> Location {
    Location::new(Home, &format!("{name}.app")).unwrap()
}
pub fn system(name: &str) -> Location {
    Location::new(System, &format!("{name}.app")).unwrap()
}
/// An app in the home folder, with an ID after its name.
pub fn there(name: &str, accepts: &[&str], types: &[(&str, &[&str], &str)]) -> New {
    new(home(name), &format!("org.{name}"), accepts, types)
}
fn place(desk: &mut Desk, list: &[New], root: Origin) {
    let items: Vec<_> = list
        .iter()
        .filter(|n| n.at.origin == root)
        .map(|n| {
            let toml = manifest(&n.id, "1", "bin/a", &n.files);
            (n.at.directory.clone(), toml)
        })
        .collect();
    scan(&mut desk.apps, root, &items);
}
pub fn desk_of(list: &[New], choices: Choices) -> Desk {
    let mut d = desk(&[]);
    place(&mut d, list, System);
    place(&mut d, list, Home);
    Desk { choices, ..d }
}
pub fn choices(types: &[(&str, &New)], extensions: &[(&str, &str)]) -> Choices {
    let app = |n: &New| App {
        id: n.id.clone(),
        at: n.at.clone(),
    };
    Choices {
        types: types.iter().map(|(t, n)| (t.to_string(), app(n))).collect(),
        extensions: extensions
            .iter()
            .map(|(e, t)| (e.to_string(), t.to_string()))
            .collect(),
    }
}

pub fn opens(app: &New, mime: &str) -> Pick {
    asks(&[(app, mime)])
}
pub fn asks(list: &[(&New, &str)]) -> Pick {
    let mut list: Vec<_> = list
        .iter()
        .map(|(app, mime)| Candidate {
            at: app.at.clone(),
            mime: mime.to_string(),
        })
        .collect();
    if list.len() == 1 {
        Pick::App(list.remove(0))
    } else {
        Pick::Ask(list)
    }
}

pub const PLAIN: &str = "text/plain";
pub const PNG: &str = "image/png";
pub const FOO: &str = "text/x-foo";
pub const SK: &str = "a/sketch";
// The rules again, in the plainest form, to judge the answers by.

/// Whether the choice for the first type of `rest` holds on this line.
fn holds<'a>(d: &'a Desk, rest: &[String]) -> Option<&'a Location> {
    let app = d.choices.types.get(&rest[0])?;
    let e = d.apps.get(&app.at).ok()?;
    let accepts = |t| e.manifest.files.accepts.contains(t);
    (e.manifest.application.id == app.id && rest.iter().any(accepts)).then_some(&app.at)
}
/// How exact a choice is. What the extension means comes first, the longer the better, then a
/// choice for the type itself, then one for a parent, the nearer the better.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Exact {
    Parent(std::cmp::Reverse<usize>),
    Type,
    Extension(usize),
}
/// The type the user said the file has, if that counts, and the length of the extension.
fn settled(d: &Desk, name: &str, found: &Found) -> Option<(String, usize)> {
    let mut endings: Vec<&String> = d.choices.extensions.keys().collect();
    endings.retain(|e| name.ends_with(&format!(".{e}")));
    endings.sort_by_key(|e| std::cmp::Reverse(e.len()));
    endings.into_iter().find_map(|e| {
        let mime = &d.choices.extensions[e];
        let meaning = found.meanings.iter().find(|m| m.mime == *mime)?;
        let holds = meaning.lines.iter().any(|line| holds(d, line).is_some());
        holds.then(|| (mime.clone(), e.len()))
    })
}
/// The apps that a choice puts on offer, and how exact it is.
pub fn by_choice(d: &Desk, name: &str) -> Vec<(Location, Exact)> {
    let found = d.found(name);
    let settled = settled(d, name, &found);
    let mut list = Vec::new();
    for Meaning { mime, lines } in &found.meanings {
        if let Some(app) = lines.iter().find_map(|line| holds(d, line)) {
            match &settled {
                Some((of, length)) if of == mime => {
                    return vec![(app.clone(), Exact::Extension(*length))];
                }
                _ => list.push((app.clone(), Exact::Type)),
            }
            continue;
        }
        for line in lines {
            let parent = |far| Some((holds(d, &line[far..])?, far));
            if let Some((app, far)) = (1..line.len()).find_map(parent) {
                list.push((app.clone(), Exact::Parent(std::cmp::Reverse(far))));
            }
        }
    }
    list
}
/// Every app with a choice for the file's type or a parent that holds.
pub fn liked(d: &Desk, name: &str) -> Vec<Location> {
    let found = d.found(name);
    let lines = found.meanings.iter().flat_map(|m| m.lines.iter());
    lines
        .flat_map(|line| (0..line.len()).filter_map(|far| holds(d, &line[far..])))
        .cloned()
        .collect()
}
pub fn offered(pick: &Pick) -> Vec<Location> {
    match pick {
        Pick::App(app) => vec![app.at.clone()],
        Pick::Ask(list) => list.iter().map(|c| c.at.clone()).collect(),
        _ => Vec::new(),
    }
}

/// SplitMix64.
pub struct Random(pub u64);
impl Random {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n as u64) as usize
    }
    pub fn of<T: Copy>(&mut self, list: &[T]) -> T {
        list[self.below(list.len())]
    }
    pub fn some<T: Copy>(&mut self, list: &[T], most: usize) -> Vec<T> {
        let mut left = list.to_vec();
        let n = self.below(most + 1);
        (0..n)
            .map(|_| left.remove(self.below(left.len())))
            .collect()
    }
}
pub const TYPES: [&str; 6] = ["t/a", "t/b", "t/c", PLAIN, "text/x-rust", PNG];
pub const EXTENSIONS: [&str; 4] = ["sk", "n.sk", "m.n.sk", "txt"];
pub const NAMES: [&str; 5] = ["x.sk", "x.n.sk", "x.m.n.sk", "x.rs", "x.txt"];
pub const IDS: [&str; 4] = ["org.a", "org.b", "org.y", "org.z"];
pub fn random_app(r: &mut Random, at: Location) -> New {
    let accepts = r.some(&TYPES, 3);
    let mut free = r.some(&EXTENSIONS, 4);
    // Sometimes a type of the system, which must be ignored.
    let mut types = Vec::new();
    for mime in r.some(&TYPES[..4], 3) {
        let extensions: Vec<&str> = free.drain(..free.len().min(r.below(3))).collect();
        let parent = if r.below(4) == 0 { "" } else { r.of(&TYPES) };
        types.push((mime, extensions, parent));
    }
    let types: Vec<(&str, &[&str], &str)> =
        types.iter().map(|(m, e, p)| (*m, &e[..], *p)).collect();
    let id = r.of(&IDS);
    new(at, id, &accepts, &types)
}
