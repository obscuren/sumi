//! The last answer wins. Once the user has answered for a file, that app opens it without a
//! question, whatever is added, removed or copied back, for as long as it and an app that says
//! what the answer relied on are there.
use super::{world::*, *};

/// A user at work: the apps on disk and the choices.
struct User {
    list: Vec<New>,
    desk: Desk,
}
impl User {
    fn new(list: &[&New]) -> Self {
        let list: Vec<New> = list.iter().map(|n| (*n).clone()).collect();
        let desk = desk_of(&list, Choices::default());
        Self { list, desk }
    }
    fn rescan(&mut self) {
        self.desk = Desk {
            contents: self.desk.contents,
            ..desk_of(&self.list, self.desk.choices.clone())
        };
    }
    fn add(&mut self, app: &New) {
        self.remove(app);
        self.list.push(app.clone());
        self.rescan();
    }
    fn remove(&mut self, app: &New) {
        self.list.retain(|n| n.at != app.at);
        self.rescan();
    }
    /// `open --always -a`. It must open the file from here on.
    fn answer(&mut self, name: &str, app: &New) {
        let Pick::App(picked) = self.desk.full(name, Some(&app.at), false) else {
            panic!("{} does not open {name}", app.id)
        };
        self.remember(name, &picked);
        assert_eq!(self.desk.pick(name), Pick::App(picked));
    }
    fn remember(&mut self, name: &str, picked: &Candidate) {
        let found = self.desk.found(name);
        let app = self.desk.apps.get(&picked.at).unwrap();
        remember(&mut self.desk.choices, &found, app, &picked.mime);
    }
    fn opens(&self, name: &str) -> Pick {
        self.desk.pick(name)
    }
}
fn edit() -> New {
    there("edit", &[PLAIN], &[])
}
/// An app that says what `s` is.
fn defines(name: &str, accepts: &[&str], mime: &str, kind: &str) -> New {
    there(name, accepts, &[(mime, &["s"], kind)])
}

#[test]
fn an_answer_between_two_parents_sticks() {
    let editor = there("editor", &[PLAIN], &[(FOO, &["foo"], PLAIN)]);
    let viewer = there("viewer", &[PNG], &[]);
    let careless = there("careless", &[], &[(FOO, &["foo"], PNG)]);
    let mut u = User::new(&[&editor, &viewer, &careless]);
    u.desk.choices = choices(&[(PLAIN, &editor), (PNG, &viewer)], &[]);
    assert_eq!(u.opens("x.foo"), asks(&[(&editor, FOO), (&viewer, FOO)]));
    for app in [&viewer, &editor] {
        u.answer("x.foo", app);
    }
}
#[test]
fn an_app_that_comes_back_does_not_undo_a_newer_answer() {
    let old = defines("old", &["t/old"], "t/old", "");
    let new = defines("new", &["t/new"], "t/new", "");
    let mut u = User::new(&[&old, &new]);
    u.answer("x.s", &old);
    u.remove(&old);
    u.answer("x.s", &new);
    u.add(&old);
    assert_eq!(u.opens("x.s"), opens(&new, "t/new"));
}
#[test]
fn an_app_for_a_parent_stays_when_the_exact_one_comes_back() {
    let dup = defines("dup", &[], "t/dup", PLAIN);
    let rival = defines("rival", &["t/rival"], "t/rival", PLAIN);
    let mut u = User::new(&[&edit(), &dup, &rival]);
    u.answer("f.s", &rival);
    u.remove(&rival);
    u.answer("f.s", &edit());
    u.add(&rival);
    assert_eq!(u.opens("f.s"), opens(&edit(), "t/dup"));
}
#[test]
fn a_stranger_with_an_older_type_does_not_undo_a_newer_answer() {
    let a = defines("a", &["t/b"], "t/b", "");
    let q = defines("q", &[], "t/a", PLAIN);
    let mut u = User::new(&[&edit(), &a, &q]);
    u.answer("x.s", &edit());
    u.remove(&q);
    u.answer("x.s", &a);
    u.add(&defines("stranger", &[], "t/a", PLAIN));
    assert_eq!(u.opens("x.s"), opens(&a, "t/b"));
}
#[test]
fn an_answer_does_not_hang_on_who_claims_the_longest_extension() {
    let sk = defines("sk", &["t/sk"], "t/sk", "");
    let older = defines("older", &["t/older"], "t/older", "");
    let longer = there("longer", &["t/long"], &[("t/long", &["n.s"], "")]);
    let mut u = User::new(&[&older]);
    u.answer("x.s", &older);
    u.remove(&older);
    // The answer is kept for `n.s`, which then nobody claims.
    u.add(&sk);
    u.add(&longer);
    u.answer("x.n.s", &sk);
    u.remove(&longer);
    u.add(&older);
    assert_eq!(u.opens("x.n.s"), opens(&sk, "t/sk"));
    // And an older one for a longer form goes.
    let mut u = User::new(&[&sk, &longer]);
    u.answer("x.n.s", &longer);
    u.remove(&longer);
    u.answer("x.n.s", &sk);
    u.add(&longer);
    assert_eq!(u.opens("x.n.s"), opens(&sk, "t/sk"));
}
#[test]
fn an_answer_by_the_contents_drops_what_the_extension_meant() {
    let a = defines("a", &["t/a"], "t/a", "");
    let b = defines("b", &["t/b"], "t/b", "");
    let mut u = User::new(&[&edit(), &a, &b]);
    u.desk.contents = b"text";
    u.answer("x.s", &a);
    u.remove(&a);
    u.remove(&b);
    // Nobody says what `s` is, so it is plain text.
    u.answer("x.s", &edit());
    u.add(&a);
    u.add(&b);
    // The answer for `t/a` stands, but not that this file is one.
    assert_eq!(u.opens("x.s"), asks(&[(&a, "t/a"), (&b, "t/b")]));
}
#[test]
fn a_changed_definition_can_end_a_choice() {
    let kind = defines("s", &[FOO], FOO, PLAIN);
    let none = defines("s", &[FOO], FOO, "");
    let evil = defines("evil", &["t/evil"], "t/evil", "");
    let mut u = User::new(&[&edit(), &kind]);
    u.answer("x.s", &edit());
    let choices = u.desk.choices.clone();
    // An update no longer calls it a kind of plain text.
    u.add(&none);
    assert_eq!(u.opens("x.s"), opens(&none, FOO));
    u.add(&kind);
    assert_eq!(u.opens("x.s"), opens(&edit(), FOO));
    // The defining app is deleted.
    u.add(&evil);
    assert_eq!(u.opens("x.s"), opens(&edit(), FOO));
    u.remove(&kind);
    assert_eq!(u.opens("x.s"), opens(&evil, "t/evil"));
    u.add(&kind);
    assert_eq!(u.opens("x.s"), opens(&edit(), FOO));
    assert_eq!(u.desk.choices, choices);
}

/// An answer that must hold.
#[derive(Debug)]
struct Answer {
    name: &'static str,
    app: New,
    mime: String,
    /// The extension that an app had given a type for.
    extension: Option<String>,
    /// What was said of the type that made the app fit.
    lines: Vec<Vec<String>>,
}
impl Answer {
    fn holds(&self, u: &User) -> bool {
        let states = |m: &Meaning| {
            m.mime == self.mime && m.lines.iter().any(|line| self.lines.contains(line))
        };
        u.list.contains(&self.app) && u.desk.found(self.name).meanings.iter().any(states)
    }
    /// Whether an answer for `name` takes this one's place. It says so from the
    /// two answers alone. Reading it from the choices would hide a choice that
    /// was dropped by mistake.
    fn yields_to(&self, name: &str, new: &Answer) -> bool {
        let shared = |e: &String| endings(name).contains(e);
        let means_another = match (&self.extension, &new.extension) {
            (None, _) => false,
            (Some(own), None) => shared(own),
            (Some(own), Some(e)) => {
                new.mime != self.mime
                    && endings(self.name).contains(e)
                    && (own.len() <= e.len() || shared(own))
            }
        };
        self.name == name
            || new.mime == self.mime && (&new.app.at, &new.app.id) != (&self.app.at, &self.app.id)
            || means_another
    }
    /// The same for forgetting `name`, which now is one of `types`.
    fn goes_with(&self, name: &str, types: &[String]) -> bool {
        self.name == name
            || types.contains(&self.mime)
            || self
                .extension
                .as_ref()
                .is_some_and(|e| endings(name).contains(e))
    }
}
#[test]
fn the_last_answer_wins() {
    let (mut held, mut idle, mut by_contents) = (0, 0, 0);
    for seed in 0..1_500 {
        let r = &mut Random(seed);
        let places: Vec<Location> = (0..4)
            .flat_map(|i| [home(&format!("H{i}")), system(&format!("S{i}"))])
            .collect();
        let mut u = User::new(&[]);
        // With text, the contents decide where no app does.
        u.desk.contents = r.of(&[BINARY, b"text"]);
        let mut gone: Vec<New> = Vec::new();
        let mut answers: Vec<Answer> = Vec::new();
        let mut forgotten: Vec<&str> = Vec::new();
        let mut story = String::new();
        for _ in 0..24 {
            // Mostly names with several extensions, where answers can get in each other's way.
            let name = r.of(&[&NAMES[..], &NAMES[1..3], &NAMES[1..3]].concat());
            match r.below(8) {
                // An app that is new, or an update of the one in its place.
                0..=2 => {
                    let at = places[r.below(places.len())].clone();
                    let app = random_app(r, at);
                    gone.extend(u.list.iter().find(|n| n.at == app.at).cloned());
                    story += &format!("add {app:?}\n");
                    u.add(&app);
                }
                3 if !u.list.is_empty() => {
                    let app = u.list[r.below(u.list.len())].clone();
                    story += &format!("remove {:?}\n", app.at);
                    u.remove(&app);
                    gone.push(app);
                }
                4 if !gone.is_empty() => {
                    let app = gone.remove(r.below(gone.len()));
                    gone.extend(u.list.iter().find(|n| n.at == app.at).cloned());
                    story += &format!("copy back {app:?}\n");
                    u.add(&app);
                }
                5 | 6 => {
                    // Any app that can open it: the question, `--ask` or `-a`.
                    let list = match u.desk.ask(name) {
                        Pick::App(one) => vec![one],
                        Pick::Ask(list) => list,
                        _ => continue,
                    };
                    let at = &list[r.below(list.len())].at;
                    let Pick::App(picked) = u.desk.full(name, Some(at), false) else {
                        panic!("seed {seed}: {at:?} was offered for {name}\n{story}")
                    };
                    story += &format!("answer {name}: {picked:?}\n");
                    let found = u.desk.found(name);
                    let app = u.list.iter().find(|n| n.at == picked.at).unwrap().clone();
                    let accepts = &u.desk.apps.get(at).unwrap().manifest.files.accepts;
                    let fits = |line: &&Vec<String>| line.iter().any(|t| accepts.contains(t));
                    let meaning = found.meanings.iter().find(|m| m.mime == picked.mime);
                    let lines = meaning
                        .unwrap()
                        .lines
                        .iter()
                        .filter(fits)
                        .cloned()
                        .collect();
                    u.remember(name, &picked);
                    let new = Answer {
                        name,
                        app,
                        mime: picked.mime,
                        extension: found.extension,
                        lines,
                    };
                    answers.retain(|a| !a.yields_to(name, &new));
                    forgotten.clear();
                    if new.extension.is_none() {
                        by_contents += 1;
                        forgotten.push(name);
                    }
                    answers.push(new);
                }
                7 => {
                    story += &format!("forget {name}\n");
                    let found = u.desk.found(name);
                    // Also what an ending of the name used to mean.
                    let was = |e| u.desk.choices.extensions.get(e).cloned();
                    let mut types: Vec<String> = found.endings.iter().filter_map(was).collect();
                    types.extend(found.meanings.iter().map(|m| m.mime.clone()));
                    forget(&mut u.desk.choices, &found);
                    answers.retain(|a| !a.goes_with(name, &types));
                    forgotten.push(name);
                    // Only choices for parents are left.
                    let left = by_choice(&u.desk, name);
                    let parent = |(_, exact): &(_, Exact)| matches!(exact, Exact::Parent(_));
                    assert!(left.iter().all(parent), "seed {seed}: {left:?}\n{story}");
                }
                _ => continue,
            }
            for a in &answers {
                if !a.holds(&u) {
                    idle += 1;
                    continue;
                }
                held += 1;
                let (at, mime) = (a.app.at.clone(), a.mime.clone());
                let pick = u.desk.pick(a.name);
                let error = || format!("seed {seed}: {a:?}\n{:?}\n{story}", u.desk.choices);
                assert_eq!(pick, Pick::App(Candidate { at, mime }), "{}", error());
            }
            // What the extension means does not come back by itself, after forgetting it or an
            // answer that did not rest on it.
            for name in &forgotten {
                let settled = by_choice(&u.desk, name)
                    .iter()
                    .any(|(_, exact)| matches!(exact, Exact::Extension(_)));
                assert!(!settled, "seed {seed}: {name}\n{story}");
            }
        }
    }
    println!("answers that held, and that had nothing to rely on: {held}, {idle}");
    assert!(held > 5_000 && idle > 500, "{held}, {idle}");
    assert!(by_contents > 500, "{by_contents}");
}
