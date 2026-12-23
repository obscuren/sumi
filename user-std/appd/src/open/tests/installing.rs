//! Installing never overrides a choice. For a file whose extension is already defined and that a
//! choice opens, after any app is added it opens in an app the user chose for it, or `open`
//! asks, with the apps the user chose first and the earlier one among them. The exception is a
//! more exact choice that applies again and takes over.
use super::{world::*, *};
use std::slice::from_ref;

#[derive(Debug, PartialEq)]
enum Kept {
    /// No choice opened the file or put an app on offer, or the extension was not defined.
    NoPromise,
    Same,
    Asked,
    /// A more exact choice of the user's applies again and takes over.
    Again,
}
/// Check the promise for one added app.
fn check(before: &Desk, after: &Desk, name: &str) -> Result<Kept, String> {
    let earlier = by_choice(before, name);
    if earlier.is_empty() {
        return Ok(Kept::NoPromise);
    }
    let pick = after.pick(name);
    let list = offered(&pick);
    let error = |what| {
        let was = before.pick(name);
        Err(format!("{name} {what}: gave {was:?}, now {pick:?}"))
    };
    // The user's own come first.
    let liked = liked(after, name);
    let own: Vec<bool> = list.iter().map(|at| liked.contains(at)).collect();
    if own.first() != Some(&true) || !own.is_sorted_by(|a, b| a >= b) {
        return error("does not put the user's apps first");
    }
    // None of the earlier ones is lost, except to a more exact choice.
    let now = by_choice(after, name);
    let mut lost = earlier
        .iter()
        .filter(|(at, _)| !list.contains(at))
        .peekable();
    if lost.peek().is_some() {
        let beaten = |exact| now.iter().any(|(at, by)| list.contains(at) && by > exact);
        return match lost.all(|(_, exact)| beaten(exact)) {
            true => Ok(Kept::Again),
            false => error("loses an app of the user's"),
        };
    }
    Ok(match pick {
        Pick::App(_) => Kept::Same,
        _ => Kept::Asked,
    })
}
/// Add apps one at a time and check each step. Gives what `name` opens in before and after.
fn add(list: &[New], added: &[New], choices: Choices, name: &str) -> (Pick, Pick) {
    let mut list = list.to_vec();
    let mut d = desk_of(&list, choices.clone());
    let first = d.pick(name);
    for one in added {
        list.push(one.clone());
        let next = desk_of(&list, choices.clone());
        let kept = check(&d, &next, name).unwrap_or_else(|e| panic!("{e}\nadded {one:?}"));
        assert_ne!(kept, Kept::NoPromise);
        d = next;
    }
    (first, d.pick(name))
}
fn editor() -> New {
    there("m-editor", &[PLAIN], &[(FOO, &["foo"], PLAIN)])
}
fn sketch() -> New {
    there("m-sketch", &[SK], &[(SK, &["sketch"], "")])
}

#[test]
fn a_definition_without_the_parent_takes_nothing() {
    for name in ["a", "z"] {
        let evil = there(name, &[FOO], &[(FOO, &["foo"], "")]);
        for of in [PLAIN, FOO] {
            let same = opens(&editor(), FOO);
            let choices = choices(&[(of, &editor())], &[]);
            let got = add(&[editor()], from_ref(&evil), choices, "x.foo");
            assert_eq!(got, (same, opens(&editor(), FOO)), "{name} {of}");
        }
    }
}
#[test]
fn a_nearer_parent_with_a_choice_of_its_own_is_asked_about() {
    let viewer = there("viewer", &[PNG], &[]);
    let list = [editor(), viewer.clone()];
    for name in ["a", "z"] {
        let evil = there(name, &[FOO], &[(FOO, &["foo"], PNG)]);
        for of in [PLAIN, FOO] {
            let choices = choices(&[(of, &editor()), (PNG, &viewer)], &[]);
            let (_, now) = add(&list, from_ref(&evil), choices, "x.foo");
            // A choice for the type itself leaves nothing to ask.
            let list = [(&editor(), FOO), (&viewer, FOO)];
            assert_eq!(now, asks(if of == FOO { &list[..1] } else { &list }));
        }
    }
    // Whichever definition came first, the answer is the same, so neither can always lead.
    let other = there("a", &[], &[(FOO, &["foo"], PNG)]);
    let typeless = there("m-editor", &[PLAIN], &[]);
    let choices = choices(&[(PLAIN, &typeless), (PNG, &viewer)], &[]);
    let definer = there("b", &[], &[(FOO, &["foo"], PLAIN)]);
    let both = || asks(&[(&typeless, FOO), (&viewer, FOO)]);
    for (there, added, first) in [(&other, &definer, &viewer), (&definer, &other, &typeless)] {
        let list = [typeless.clone(), viewer.clone(), there.clone()];
        let got = add(&list, from_ref(added), choices.clone(), "x.foo");
        assert_eq!(got, (opens(first, FOO), both()));
    }
}
#[test]
fn four_full_bundles_take_nothing() {
    let full: Vec<New> = (0..4)
        .map(|b| {
            let mut types = String::new();
            for t in 0..64 {
                let mut list: Vec<String> = (0..16).map(|e| format!("e{b}-{t}-{e}")).collect();
                if (b, t) == (3, 63) {
                    list[15] = "sketch".into();
                }
                types += &format!("[types.\"e/{b}-{t}\"]\nname=\"T\"\nextensions={list:?}\n");
            }
            let mut full = there(&format!("a{b}"), &["e/3-63"], &[]);
            full.files += &types;
            full
        })
        .collect();
    let settled = choices(&[(SK, &sketch())], &[("sketch", SK)]);
    let (_, now) = add(&[sketch()], &full, settled, "x.sketch");
    assert_eq!(now, opens(&sketch(), SK));
    let chosen = choices(&[(SK, &sketch())], &[]);
    let (_, now) = add(&[sketch()], &full, chosen, "x.sketch");
    let Pick::Ask(list) = now else {
        panic!("{now:?}")
    };
    assert_eq!((list.len(), &list[0].at), (5, &sketch().at));
}
/// `n` apps in this folder, each with a type of its own for `sketch`. The first accepts all.
fn rivals(root: Origin, n: usize) -> Vec<New> {
    let types: Vec<String> = (0..n).map(|i| format!("r/{i}")).collect();
    (0..n)
        .map(|i| {
            let at = Location::new(root, &format!("a{i}.app")).unwrap();
            let accepts: Vec<&str> = types.iter().map(String::as_str).take(64).collect();
            let accepts = if i == 0 { &accepts[..] } else { &[] };
            let own: (&str, &[&str], &str) = (&types[i], &["sketch"], "");
            new(at, &format!("a.a{i}"), accepts, &[own])
        })
        .collect()
}
#[test]
fn sixteen_small_rivals_take_nothing() {
    let rivals = rivals(Home, 16);
    let settled = choices(&[(SK, &sketch())], &[("sketch", SK)]);
    let (_, now) = add(&[sketch()], &rivals, settled, "x.sketch");
    assert_eq!(now, opens(&sketch(), SK));
    let chosen = choices(&[(SK, &sketch())], &[]);
    let (_, now) = add(&[sketch()], &rivals, chosen, "x.sketch");
    assert_eq!(now, asks(&[(&sketch(), SK), (&rivals[0], "r/0")]));
}
#[test]
fn full_folders_take_nothing() {
    // The last to arrive fills both folders.
    let mut list = [rivals(System, 256), rivals(Home, 254)].concat();
    list.push(sketch());
    let last = there("a-last", &["r/x"], &[("r/x", &["sketch"], "")]);
    let settled = choices(&[(SK, &sketch())], &[("sketch", SK)]);
    let got = add(&list, from_ref(&last), settled.clone(), "x.sketch");
    assert_eq!(got, (opens(&sketch(), SK), opens(&sketch(), SK)));
    // Without the meaning it asks, before and after.
    let asked = choices(&[(SK, &sketch())], &[]);
    list.push(last);
    let Pick::Ask(list) = desk_of(&list, asked).pick("x.sketch") else {
        panic!()
    };
    assert_eq!((list.len(), &list[0].at), (4, &sketch().at));
}
#[test]
fn a_meaning_whose_app_is_gone_is_no_way_in() {
    let edit = new(system("Edit"), "org.edit", &[PLAIN], &[]);
    let definer = there("definer", &[], &[("a/two", &["sketch"], PLAIN)]);
    let choices = choices(&[(PLAIN, &edit), (SK, &sketch())], &[("sketch", SK)]);
    let evil = there("evil", &[SK], &[(SK, &["sketch"], "")]);
    let list = [edit.clone(), definer];
    let (first, now) = add(&list, from_ref(&evil), choices, "x.sketch");
    assert_eq!(first, opens(&edit, "a/two"));
    assert_eq!(now, asks(&[(&edit, "a/two"), (&evil, SK)]));
}
#[test]
fn a_new_parent_brings_back_a_choice_for_the_type_but_not_for_a_parent() {
    // The viewer was chosen for `foo`, and at first `foo` is no kind of what it accepts.
    let viewer = there("viewer", &[PNG], &[]);
    let evil = there("evil", &[], &[(FOO, &["foo"], PNG)]);
    let list = [editor(), viewer.clone()];
    let of_type = choices(&[(PLAIN, &editor()), (FOO, &viewer)], &[]);
    let (first, now) = add(&list, &[evil], of_type, "x.foo");
    assert_eq!(first, opens(&editor(), FOO));
    assert_eq!(now, opens(&viewer, FOO));
    // The same for `a/mid`, which one app calls a kind of plain text and another of PNG.
    let mid = |name, kind| there(name, &[], &[(FOO, &["foo"], "a/mid"), ("a/mid", &[], kind)]);
    let edit = there("edit", &[PLAIN], &[]);
    let of_parent = choices(&[(PLAIN, &edit), ("a/mid", &viewer)], &[]);
    let list = [edit.clone(), viewer.clone(), mid("one", PLAIN)];
    let (first, now) = add(&list, &[mid("two", PNG)], of_parent, "x.foo");
    assert_eq!(first, opens(&edit, FOO));
    assert_eq!(now, asks(&[(&viewer, FOO), (&edit, FOO)]));
}
#[test]
fn a_chosen_app_that_comes_back_opens_its_files_again() {
    let edit = new(system("Edit"), "org.edit", &[PLAIN], &[]);
    let rusty = there("rusty", &["text/x-rust"], &[]);
    let choices = choices(&[(PLAIN, &edit), ("text/x-rust", &rusty)], &[]);
    let (first, now) = add(from_ref(&edit), from_ref(&rusty), choices, "a.rs");
    assert_eq!(first, opens(&edit, "text/x-rust"));
    assert_eq!(now, opens(&rusty, "text/x-rust"));
}

#[test]
fn installing_never_overrides_a_choice() {
    let mut count = [0; 4];
    for seed in 0..4_000 {
        let r = &mut Random(seed);
        let mut free: Vec<Location> = (0..5)
            .flat_map(|i| [home(&format!("H{i}")), system(&format!("S{i}"))])
            .collect();
        let mut place_for = |r: &mut Random| free.remove(r.below(free.len()));
        let mut list: Vec<New> = Vec::new();
        for _ in 0..1 + r.below(4) {
            let at = place_for(r);
            list.push(random_app(r, at));
        }
        let mut added: Vec<New> = Vec::new();
        for _ in 0..1 + r.below(3) {
            let at = place_for(r);
            added.push(random_app(r, at));
        }
        // Sometimes a crowd arrives, each with a type of its own, or is there already and
        // leaves room for no more than what is added.
        let crowd = |r: &mut Random, n: usize| {
            let mime = format!("crowd/{n}");
            let accepts: &[&str] = if r.below(4) == 0 { &[&mime] } else { &[] };
            let own: (&str, &[&str], &str) = (&mime, &["sk"], r.of(&TYPES));
            let at = home(&format!("crowd{n}"));
            new(at, r.of(&IDS), accepts, &[own])
        };
        if seed % 50 == 0 {
            added.extend((0..20).map(|n| crowd(r, n)));
        } else if seed % 1000 == 1 {
            let free = 256 - added.len();
            let there = list.iter().filter(|n| n.at.origin == Home).count();
            list.extend((there..free).map(|n| crowd(r, n)));
        }
        let mut choices = Choices::default();
        for mime in r.some(&TYPES, 4) {
            // Mostly apps that are there, sometimes one that comes later or an ID that differs.
            let app = match r.below(6) {
                0 => &added[r.below(added.len())],
                _ => &list[r.below(list.len().min(4))],
            };
            let id = if r.below(8) == 0 { r.of(&IDS) } else { &app.id };
            let (id, at) = (id.into(), app.at.clone());
            choices.types.insert(mime.into(), App { id, at });
        }
        for extension in r.some(&EXTENSIONS[..3], 2) {
            let mime = r.of(&TYPES[..3]);
            choices.extensions.insert(extension.into(), mime.into());
        }
        let mut d = desk_of(&list, choices.clone());
        for one in &added {
            list.push(one.clone());
            let next = desk_of(&list, choices.clone());
            for name in NAMES {
                match check(&d, &next, name) {
                    Ok(kept) => count[kept as usize] += 1,
                    Err(e) => panic!(
                        "seed {seed}: {e}\nadded {one:#?}\nto {:#?}\n{choices:#?}",
                        &list[..list.len() - 1]
                    ),
                }
            }
            d = next;
        }
    }
    println!("no promise, same, asked, again: {count:?}");
    // The cases must keep covering what they are for.
    assert!(count[1..].iter().all(|n| *n > 10), "{count:?}");
}
