//! A seeded, deterministic randomized test: random directories, files, writes, removals,
//! renames and aborts against a model, with the oracle and a reopen at checkpoints.
mod support;

use std::collections::BTreeMap;

use sumi_fat::{Dir, Error, Volume};
use support::*;

/// The model's view of one directory: folded name to (name, contents or a directory).
#[derive(Default)]
struct ModelDir {
    entries: BTreeMap<String, (String, Option<Vec<u8>>)>,
}

fn fold(n: &str) -> String {
    n.chars().flat_map(char::to_uppercase).collect()
}

/// The test's own idea of a valid name (written from the crate's documented rules).
fn valid(n: &str) -> Result<(), &'static str> {
    if n.is_empty() || n == "." || n == ".." {
        return Err("empty or dot");
    }
    if n.encode_utf16().count() > 255 {
        return Err("long");
    }
    if n.chars()
        .any(|c| (c as u32) < 0x20 || c == '\u{7f}' || "\"*/:<>?\\|".contains(c))
    {
        return Err("char");
    }
    if n.ends_with('.') || n.ends_with(' ') {
        return Err("trailing");
    }
    let base = n
        .split('.')
        .next()
        .unwrap()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let dev = ["CON", "PRN", "AUX", "NUL"].contains(&base.as_str())
        || (base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && (b'1'..=b'9').contains(&base.as_bytes()[3]));
    if dev {
        return Err("reserved");
    }
    Ok(())
}

const POOL: &[&str] = &[
    "a", "B", "z", "Q", "0", "7", " ", ".", "_", "-", "~", "+", ",", ";", "=", "[", "]", "(", ")",
    "é", "É", "ß", "日", "本", "😀", "Ω", "ω", "'", "!", "#", "$", "%", "&", "@", "^", "`", "{",
    "}",
];

fn random_name(r: &mut Rng, existing: &[String]) -> String {
    match r.below(20) {
        // A case variant of an existing name: a collision.
        0 | 1 if !existing.is_empty() => {
            let n = &existing[r.below(existing.len() as u64) as usize];
            n.chars()
                .map(|c| {
                    if r.chance(1, 2) {
                        c.to_uppercase().next().unwrap()
                    } else {
                        c.to_lowercase().next().unwrap()
                    }
                })
                .collect()
        }
        // Sometimes invalid.
        2 => [
            "a:b", "x?", "trail.", "trail ", "con", "LPT9.txt", "", "..", "tab\t",
        ][r.below(9) as usize]
            .to_string(),
        // Exact 8.3 names.
        3 | 4 => format!(
            "F{}.{}",
            r.below(100_000),
            ["TXT", "BIN", "", "A"][r.below(4) as usize]
        )
        .trim_end_matches('.')
        .to_string(),
        // Long names, near the limit.
        5 => {
            let mut s = String::new();
            let target = 200 + r.below(70) as usize;
            while s.encode_utf16().count() < target {
                s.push_str(POOL[r.below(POOL.len() as u64) as usize]);
            }
            s
        }
        _ => {
            let len = 1 + r.below(30) as usize;
            (0..len)
                .map(|_| POOL[r.below(POOL.len() as u64) as usize])
                .collect()
        }
    }
}

struct World {
    vol: Volume<MemDevice>,
    /// Directory path to its handle and model.
    dirs: BTreeMap<String, (Dir, ModelDir)>,
}

impl World {
    fn path(dir: &str, name: &str) -> String {
        if dir == "/" {
            format!("/{name}")
        } else {
            format!("{dir}/{name}")
        }
    }

    fn pick_dir(&self, r: &mut Rng) -> String {
        let keys: Vec<&String> = self.dirs.keys().collect();
        keys[r.below(keys.len() as u64) as usize].clone()
    }

    fn files(&self) -> Vec<(String, String)> {
        let mut v = Vec::new();
        for (d, (_, m)) in &self.dirs {
            for (name, data) in m.entries.values() {
                if data.is_some() {
                    v.push((d.clone(), name.clone()));
                }
            }
        }
        v
    }

    fn names_in(&self, d: &str) -> Vec<String> {
        self.dirs[d]
            .1
            .entries
            .values()
            .map(|(n, _)| n.clone())
            .collect()
    }

    /// The expected outcome of creating `name` in `d`.
    fn expect_create(&self, d: &str, name: &str) -> Result<(), ()> {
        if valid(name).is_err() || self.dirs[d].1.entries.contains_key(&fold(name)) {
            Err(())
        } else {
            Ok(())
        }
    }

    fn compare(&mut self, seed: u64, step: usize) {
        for (d, (h, m)) in &self.dirs {
            let mut got: Vec<(String, u64)> = self
                .vol
                .list(*h)
                .unwrap()
                .into_iter()
                .map(|e| (e.name.clone(), e.len()))
                .collect();
            got.sort();
            let mut want: Vec<(String, u64)> = m
                .entries
                .values()
                .map(|(n, data)| (n.clone(), data.as_ref().map_or(0, |b| b.len() as u64)))
                .collect();
            want.sort();
            assert_eq!(got, want, "seed {seed} step {step}: {d}");
        }
    }

    fn checkpoint(mut self, seed: u64, step: usize) -> Self {
        self.compare(seed, step);
        let dev = self.vol.close().unwrap();
        let r = check(&dev);
        if !r.problems.is_empty() {
            panic!("seed {seed} step {step}: {:#?}", r.problems);
        }
        let mut count = 1;
        for (d, (_, m)) in &self.dirs {
            for (name, data) in m.entries.values() {
                let p = Self::path(d, name);
                count += 1;
                match data {
                    Some(b) => assert!(
                        r.file(&p).as_deref() == Some(&b[..]),
                        "seed {seed} step {step}: {p}"
                    ),
                    None => assert_eq!(
                        r.tree.get(&p),
                        Some(&Node::Dir),
                        "seed {seed} step {step}: {p}"
                    ),
                }
            }
        }
        assert_eq!(r.tree.len(), count, "seed {seed} step {step}");
        self.vol = Volume::open(dev).unwrap();
        self
    }
}

/// What a run did, to show the test reaches each case.
#[derive(Default, Debug)]
struct Stats {
    dirs: usize,
    files: usize,
    refused_exists: usize,
    refused_name: usize,
    aborted: usize,
    removed: usize,
    renamed: usize,
    renamed_refused: usize,
    long_names: usize,
}

fn run(seed: u64, steps: usize, st: &mut Stats) {
    let mut r = Rng::new(seed);
    let spc = [1u8, 1, 2][(seed % 3) as usize];
    let vol = fresh(SMALL * u64::from(spc), spc);
    let root = vol.root();
    let mut w = World {
        vol,
        dirs: BTreeMap::new(),
    };
    w.dirs.insert("/".into(), (root, ModelDir::default()));
    for step in 0..steps {
        let d = w.pick_dir(&mut r);
        let h = w.dirs[&d].0;
        let names = w.names_in(&d);
        match r.below(10) {
            0 => {
                let name = random_name(&mut r, &names);
                let want = w.expect_create(&d, &name);
                let got = w.vol.create_dir(h, &name, t0());
                assert_eq!(
                    got.is_ok(),
                    want.is_ok(),
                    "seed {seed} step {step}: mkdir {name:?} -> {got:?}"
                );
                if let Ok(nh) = got {
                    st.dirs += 1;
                    w.dirs
                        .get_mut(&d)
                        .unwrap()
                        .1
                        .entries
                        .insert(fold(&name), (name.clone(), None));
                    w.dirs
                        .insert(World::path(&d, &name), (nh, ModelDir::default()));
                } else {
                    let e = got.unwrap_err();
                    assert!(
                        matches!(
                            e,
                            Error::Exists | Error::InvalidName(_) | Error::NameTooLong
                        ),
                        "{e:?}"
                    );
                    if e == Error::Exists {
                        st.refused_exists += 1;
                    } else {
                        st.refused_name += 1;
                    }
                }
            }
            1..=5 => {
                let name = random_name(&mut r, &names);
                let want = w.expect_create(&d, &name);
                let got = w.vol.create_file(h, &name, t0());
                assert_eq!(
                    got.is_ok(),
                    want.is_ok(),
                    "seed {seed} step {step}: create {name:?} -> {got:?}"
                );
                let Ok(mut fw) = got else {
                    match got.unwrap_err() {
                        Error::Exists => st.refused_exists += 1,
                        _ => st.refused_name += 1,
                    }
                    continue;
                };
                if name.encode_utf16().count() > 100 {
                    st.long_names += 1;
                }
                let len = match r.below(6) {
                    0 => 0,
                    1 => (r.below(4) as usize + 1) * 512 * usize::from(spc),
                    2 => 40_000 + r.below(60_000) as usize,
                    _ => r.below(5000) as usize,
                };
                let data = pattern(seed * 100_000 + step as u64, len);
                let mut expect = Vec::new();
                let mut at = 0;
                while at < len {
                    let n = (1 + r.below(9000) as usize).min(len - at);
                    if r.chance(1, 6) {
                        w.vol.write_zeros(&mut fw, n as u64).unwrap();
                        expect.extend(std::iter::repeat_n(0u8, n));
                    } else {
                        w.vol.write(&mut fw, &data[at..at + n]).unwrap();
                        expect.extend_from_slice(&data[at..at + n]);
                    }
                    at += n;
                }
                if r.chance(1, 12) {
                    w.vol.abort(fw).unwrap();
                    st.aborted += 1;
                } else {
                    st.files += 1;
                    let e = w.vol.finish(fw).unwrap();
                    assert_eq!(e.len(), len as u64);
                    w.dirs
                        .get_mut(&d)
                        .unwrap()
                        .1
                        .entries
                        .insert(fold(&name), (name, Some(expect)));
                }
            }
            6 => {
                let files = w.files();
                if files.is_empty() {
                    continue;
                }
                let (fd, fname) = files[r.below(files.len() as u64) as usize].clone();
                let fh = w.dirs[&fd].0;
                // Removing by another case works too.
                let asked = if r.chance(1, 2) {
                    fname.to_uppercase()
                } else {
                    fname.clone()
                };
                w.vol.remove_file(fh, &asked).unwrap();
                st.removed += 1;
                w.dirs.get_mut(&fd).unwrap().1.entries.remove(&fold(&fname));
            }
            7 | 8 => {
                let files = w.files();
                if files.is_empty() {
                    continue;
                }
                let (fd, fname) = files[r.below(files.len() as u64) as usize].clone();
                let fh = w.dirs[&fd].0;
                let td = if r.chance(1, 2) {
                    fd.clone()
                } else {
                    d.clone()
                };
                let th = w.dirs[&td].0;
                let to = if r.chance(1, 4) {
                    // Another case of itself.
                    fname.to_lowercase()
                } else {
                    random_name(&mut r, &w.names_in(&td))
                };
                let same_entry = td == fd && fold(&to) == fold(&fname);
                let ok = valid(&to).is_ok()
                    && (same_entry || !w.dirs[&td].1.entries.contains_key(&fold(&to)));
                let got = w.vol.rename_file(fh, &fname, th, &to);
                assert_eq!(
                    got.is_ok(),
                    ok,
                    "seed {seed} step {step}: rename {fname:?} -> {to:?}: {got:?}"
                );
                if got.is_err() {
                    st.renamed_refused += 1;
                }
                if got.is_ok() {
                    st.renamed += 1;
                    let (_, data) = w
                        .dirs
                        .get_mut(&fd)
                        .unwrap()
                        .1
                        .entries
                        .remove(&fold(&fname))
                        .unwrap();
                    w.dirs
                        .get_mut(&td)
                        .unwrap()
                        .1
                        .entries
                        .insert(fold(&to), (to, data));
                }
            }
            _ => {
                // A free name is always accepted.
                let name = random_name(&mut r, &names);
                if valid(&name).is_err() {
                    continue;
                }
                let free = w.vol.free_name(h, &name).unwrap();
                assert!(
                    w.expect_create(&d, &free).is_ok(),
                    "seed {seed} step {step}: {free:?}"
                );
                let fw = w.vol.create_file(h, &free, t0()).unwrap();
                w.vol.finish(fw).unwrap();
                w.dirs
                    .get_mut(&d)
                    .unwrap()
                    .1
                    .entries
                    .insert(fold(&free), (free, Some(Vec::new())));
            }
        }
        if step % 60 == 59 {
            w = w.checkpoint(seed, step);
        }
    }
    w.checkpoint(seed, steps);
}

#[test]
fn random_operations_match_the_model() {
    let mut st = Stats::default();
    for seed in 1..=24 {
        run(seed, 240, &mut st);
    }
    let all = [
        st.dirs,
        st.files,
        st.refused_exists,
        st.refused_name,
        st.aborted,
        st.removed,
        st.renamed,
        st.renamed_refused,
        st.long_names,
    ];
    eprintln!("{st:?}");
    assert!(all.iter().all(|&n| n >= 20), "{st:?}");
}
