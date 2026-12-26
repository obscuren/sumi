use super::*;
use std::collections::BTreeSet;

const SURFACE: Surface = Surface {
    session: 1,
    generation: 3,
    window: 4,
};
const PLACE: Bounds = Bounds {
    x: 1,
    y: 3,
    w: 120,
    h: 24,
};
fn sample() -> Snapshot {
    let n = Node {
        bounds: Some(PLACE),
        label: "Save".into(),
        focused: true,
        actions: PRESS,
        ..Node::new(3, None, Role::Button)
    };
    Snapshot {
        nodes: vec![n],
        ..Snapshot::new(SURFACE, 1)
    }
}
/// A window of a group and what is in it.
fn window(inside: impl IntoIterator<Item = Node>) -> Snapshot {
    let root = Node {
        bounds: Some(PLACE),
        ..Node::new(1, None, Role::Group)
    };
    let nodes: Vec<_> = std::iter::once(root).chain(inside).collect();
    Snapshot {
        cut_short: nodes.iter().any(|n| n.more > 0),
        nodes,
        ..Snapshot::new(SURFACE, 1)
    }
}
fn thing(name: &str) -> Thing {
    Thing {
        kind: "order".into(),
        media: "text/x-order".into(),
        name: name.into(),
    }
}
fn command(id: &str) -> CommandNote {
    CommandNote {
        id: id.into(),
        label: "Rename".into(),
        what: "Gives the order another name.".into(),
        arguments: vec![("name".into(), ArgumentKind::Text)],
        effect: Effect::Changes,
        undo: true,
        enabled: true,
    }
}
/// A node with something in every field.
fn full(id: u64, role: Role) -> Node {
    Node {
        bounds: Some(PLACE),
        label: "Orders".into(),
        value: Some("été\n".into()),
        more: 7,
        description: "All of them".into(),
        states: state::SELECTED,
        position: Some(Position { at: 3, of: 5000 }),
        rows: Some(0),
        key: Some(0),
        thing: Some(thing("1042")),
        cells: vec!["1042".into(), String::new()],
        focused: true,
        actions: role.actions(),
        ..Node::new(id, Some(1), role)
    }
}
fn roles() -> impl Iterator<Item = Role> {
    (0..24).map(|i| Role::read(i).unwrap())
}
fn assemble(parts: &[Vec<u8>]) -> Result<Option<Snapshot>> {
    let mut a = Assembler::new(SURFACE);
    let mut last = None;
    for part in parts {
        assert_eq!(last, None);
        last = a.push(part)?;
    }
    Ok(last)
}
/// Both sides refuse it: the sender before it writes, and the reader of what a sender without
/// the check would write.
fn refused(s: &Snapshot) {
    let why = s.check().expect_err("it was accepted");
    assert_eq!(s.parts(), Err(why));
    match s.split() {
        Ok(parts) => assert!(assemble(&parts).is_err(), "{s:?}"),
        // Not even a sender without the check gets this into 32 parts.
        Err(e) => assert_eq!((e, why), (Error::TooLarge, Error::TooLarge)),
    }
}
fn accepted(s: &Snapshot) {
    assert_eq!(s.check(), Ok(()), "{s:?}");
    assert_eq!(assemble(&s.parts().unwrap()), Ok(Some(s.clone())));
}
/// `fit` leaves what both sides accept, and a second one finds nothing to do.
fn fitted(mut s: Snapshot) -> Snapshot {
    s.fit();
    accepted(&s);
    let mut again = s.clone();
    again.fit();
    assert_eq!(again, s);
    s
}
/// 5,000 rows with cells, which make several parts.
fn large() -> Snapshot {
    fitted(window((2..5_002).map(|id| Node {
        bounds: Some(PLACE),
        cells: vec![format!("Order {id}"), "North Paper".into()],
        ..Node::new(id, Some(1), Role::Row)
    })))
}

#[test]
fn a_wrong_tree_or_focus_is_refused() {
    let mut s = sample();
    accepted(&s);
    s.nodes.push(s.nodes[0].clone());
    refused(&s);
    s.nodes[1].id = 4;
    s.nodes[1].parent = Some(3);
    refused(&s);
    s.nodes[1].focused = false;
    accepted(&s);
    for parent in [Some(4), Some(5), Some(0), None] {
        s.nodes[1].parent = parent;
        refused(&s);
    }
    s.nodes[1].parent = Some(3);
    s.nodes[1].enabled = false;
    refused(&s);
    s.nodes[1].actions = 0;
    accepted(&s);
    for wrong in [
        Bounds { x: 0, ..PLACE },
        Bounds { w: 0, ..PLACE },
        Bounds { w: 121, ..PLACE },
        Bounds {
            x: u32::MAX,
            ..PLACE
        },
    ] {
        s.nodes[1].bounds = Some(wrong);
        refused(&s);
    }
    // What is on screen comes first, and is not in something that is not.
    s.nodes[1].bounds = None;
    accepted(&s);
    s.nodes.push(Node {
        bounds: Some(PLACE),
        ..Node::new(5, Some(3), Role::Text)
    });
    refused(&s);
    s.nodes.swap(1, 2);
    accepted(&s);
    s.nodes[0].bounds = None;
    refused(&s);
    for (surface, revision) in [
        (
            Surface {
                session: 0,
                ..SURFACE
            },
            1,
        ),
        (SURFACE, 0),
    ] {
        assert!(
            Snapshot {
                surface,
                revision,
                ..sample()
            }
            .check()
            .is_err()
        );
    }
    let mut s = window([]);
    for id in 2..=64 {
        s.nodes.push(Node::new(id, Some(id - 1), Role::Group));
    }
    accepted(&s);
    s.nodes.push(Node::new(65, Some(64), Role::Group));
    refused(&s);
}
#[test]
fn every_role_and_state_decodes_back() {
    assert_eq!((Role::Item as u8, Role::Checkbox as u8), (9, 10));
    assert_eq!(Role::Code as u8, 23);
    assert!(Role::read(24).is_err());
    for role in roles().filter(|r| *r != Role::Secret) {
        for bit in 0..9 {
            let states = 1 << bit;
            accepted(&window([Node {
                states,
                ..full(2, role)
            }]));
        }
        refused(&window([Node {
            states: 1024,
            ..full(2, role)
        }]));
    }
    for role in roles() {
        accepted(&window([Node::new(2, Some(1), role)]));
        accepted(&window([Node::private(2, Some(1), role)]));
    }
    accepted(&window([Node {
        bounds: Some(PLACE),
        label: "Password".into(),
        states: state::REQUIRED,
        focused: true,
        actions: FOCUS,
        ..Node::new(2, Some(1), Role::Secret)
    }]));
    let mut s = window([full(2, Role::Table)]);
    s.cut_short = true;
    s.open = Some(Thing {
        media: String::new(),
        ..thing("Orders 2026")
    });
    s.more_commands = 9;
    for effect in [
        Effect::Shows,
        Effect::Changes,
        Effect::Deletes,
        Effect::SendsOut,
    ] {
        for (undo, enabled) in [(false, true), (true, false)] {
            s.commands.push(CommandNote {
                arguments: [ArgumentKind::Text, ArgumentKind::Number, ArgumentKind::Flag]
                    .map(|kind| ("x".into(), kind))
                    .into(),
                effect,
                undo,
                enabled,
                ..command(&format!("shop.rename-1_{}", s.commands.len()))
            });
        }
    }
    let item = |key, thing| Item {
        key,
        thing,
        cells: vec![("Customer".into(), "North Paper".into())],
    };
    for subject in [
        Subject::Nothing,
        Subject::Items {
            node: 2,
            total: 5000,
            items: vec![item(0, None), item(u64::MAX, Some(thing("1042")))],
        },
        Subject::Text {
            node: 2,
            text: "two\nlines".into(),
            total: 90,
        },
        // The list was cut away.
        Subject::Items {
            node: 77,
            total: 0,
            items: vec![],
        },
    ] {
        s.subject = subject;
        accepted(&s);
    }
}
#[test]
fn five_thousand_nodes_are_cut_and_say_so() {
    let s = large();
    assert_eq!(s.nodes.len(), NODES);
    assert!(s.cut_short);
    assert!(s.parts().unwrap().len() > 1);
    // What fits is left as it is.
    let small = window([full(2, Role::Table)]);
    assert_eq!(fitted(small.clone()), small);
    // Deeper than 64 levels goes away, and what comes after it stays.
    let deep = (2..=100).map(|id| Node::new(id, Some(id - 1), Role::Group));
    let s = fitted(window(deep.chain([Node::new(200, Some(1), Role::Text)])));
    assert!(s.cut_short);
    let ids: Vec<_> = s.nodes.iter().map(|n| n.id).collect();
    assert_eq!(ids, (1..=64).chain([200]).collect::<Vec<_>>());
}
#[test]
fn what_is_on_screen_comes_before_the_cut() {
    let off = (2..5_002).map(|id| Node::new(id, Some(1), Role::Row));
    let on = Node {
        bounds: Some(PLACE),
        ..Node::new(9_000, Some(1), Role::Button)
    };
    let private = Node::private(9_001, Some(1), Role::Group);
    let s = fitted(window(off.chain([on, private])));
    let ids: Vec<_> = s.nodes.iter().take(5).map(|n| n.id).collect();
    assert_eq!(ids, [1, 9_000, 9_001, 2, 3]);
}
#[test]
fn parts_hold_at_most_48_kib() {
    let s = large();
    let parts = s.parts().unwrap();
    assert!(parts.iter().all(|p| p.len() <= PART));
    // No part has room for the first record of the next.
    for two in parts.windows(2) {
        let first = u32::from_le_bytes(two[1][45..49].try_into().unwrap()) as usize;
        assert!(two[0].len() + 5 + first > PART);
    }
    assert!(parts.iter().map(Vec::len).sum::<usize>() <= TOTAL);
}
#[test]
fn the_largest_records_fit_32_parts() {
    let row = |id, texts: bool, cell| Node {
        bounds: Some(PLACE),
        label: "l".repeat(1_024),
        value: texts.then(|| "v".repeat(4_096)),
        description: "d".repeat(256),
        thing: Some(Thing {
            name: "n".repeat(256),
            kind: "k".repeat(32),
            media: format!("a/{}", "m".repeat(126)),
        }),
        cells: vec!["c".repeat(cell); 16],
        ..Node::new(id, Some(1), Role::Row)
    };
    // All of the largest, and a small one between two of them: then a part is little more than
    // half full, and 1 MiB would need 39 parts.
    for small in [1_024, 180] {
        let s = fitted(window((2..200).map(|id| {
            let cell = if id % 2 == 0 { 1_024 } else { small };
            row(id, id % 2 == 0, cell)
        })));
        assert!(s.cut_short);
        let parts = s.parts().unwrap();
        let bytes: usize = parts.iter().map(Vec::len).sum();
        assert!(parts.len() <= PARTS && bytes <= TOTAL);
        if small == 180 {
            assert_eq!(parts.len(), PARTS);
            assert!(bytes < TOTAL - 100_000);
        }
    }
}
#[test]
fn a_missing_doubled_or_swapped_part_drops_the_set() {
    let s = large();
    let parts = s.parts().unwrap();
    assert!(parts.len() > 3);
    let at = |i: usize| &parts[i];
    for wrong in [
        vec![at(1)],
        vec![at(0), at(2)],
        vec![at(0), at(0)],
        vec![at(0), at(1), at(1)],
    ] {
        let mut a = Assembler::new(SURFACE);
        let (last, before) = wrong.split_last().unwrap();
        for part in before {
            assert_eq!(a.push(part), Ok(None));
        }
        assert!(a.push(last).is_err());
        // Nothing is left of it: the part that was missing cannot follow it, as when two are
        // swapped, and a new set can begin.
        if !before.is_empty() {
            assert!(a.push(at(before.len())).is_err());
        }
        for part in &parts[..parts.len() - 1] {
            assert_eq!(a.push(part), Ok(None));
        }
        assert_eq!(a.push(parts.last().unwrap()), Ok(Some(s.clone())));
        // A complete set is not held either.
        assert!(a.push(parts.last().unwrap()).is_err());
    }
}
#[test]
fn parts_of_two_revisions_do_not_mix() {
    let mut s = large();
    let old = s.parts().unwrap();
    s.revision += 1;
    let new = s.parts().unwrap();
    let mut a = Assembler::new(SURFACE);
    assert_eq!(a.push(&old[0]), Ok(None));
    assert!(a.push(&new[1]).is_err());
    assert!(a.push(&old[1]).is_err());
    // Nor sets of one revision that say something else of themselves.
    s.revision -= 1;
    s.cut_short = false;
    let whole = s.parts().unwrap();
    assert_eq!(a.push(&old[0]), Ok(None));
    assert!(a.push(&whole[1]).is_err());
    let mut fewer = old[1].clone();
    fewer[38] -= 1;
    assert_eq!(a.push(&old[0]), Ok(None));
    assert!(a.push(&fewer).is_err());
}
#[test]
fn a_part_for_another_window_is_refused() {
    let s = large();
    let parts = s.parts().unwrap();
    for change in [
        |s: &mut Surface| s.session += 1,
        |s: &mut Surface| s.generation += 1,
        |s: &mut Surface| s.window += 1,
    ] {
        let mut other = s.clone();
        change(&mut other.surface);
        let other = other.parts().unwrap();
        let mut a = Assembler::new(SURFACE);
        assert_eq!(a.push(&other[0]), Err(Error::Stale));
        assert_eq!(a.push(&parts[0]), Ok(None));
        assert_eq!(a.push(&other[1]), Err(Error::Stale));
        // The set it came into is gone with it.
        assert!(a.push(&parts[1]).is_err());
    }
}
/// The parts that a sender without limits would make of these records.
fn raw(parts: &[Vec<(u8, Vec<u8>)>]) -> Vec<Vec<u8>> {
    let part = |(at, records): (usize, &Vec<(u8, Vec<u8>)>)| {
        let mut b = b"SMT2".to_vec();
        for v in [SURFACE.session, SURFACE.generation, SURFACE.window, 1] {
            b.extend(v.to_le_bytes())
        }
        for v in [at, parts.len(), 0, records.len()] {
            b.extend((v as u16).to_le_bytes())
        }
        for (kind, body) in records {
            b.push(*kind);
            b.extend((body.len() as u32).to_le_bytes());
            b.extend(body);
        }
        b
    };
    parts.iter().enumerate().map(part).collect()
}
/// The first record of a snapshot with no subject, nothing open and no commands.
fn head() -> (u8, Vec<u8>) {
    (1, vec![0; 4])
}
#[test]
fn a_set_over_1_mib_or_4096_nodes_is_refused() {
    let many = |count: u64| {
        window((2..=count).map(|id| Node {
            bounds: Some(PLACE),
            ..Node::new(id, Some(1), Role::Text)
        }))
    };
    accepted(&many(4_096));
    assert_eq!(many(4_097).check(), Err(Error::TooLarge));
    refused(&many(4_097));
    // The reader does not wait for the last part to say so.
    let parts = many(6_000).split().unwrap();
    let mut a = Assembler::new(SURFACE);
    let refused_at = parts.iter().position(|p| a.push(p).is_err()).unwrap();
    assert!(refused_at < parts.len() - 1);
    // 32 parts of 48 KiB are 1.5 MiB. The one that passes 1 MiB is refused, not the last.
    let filler = vec![(200, vec![0; PART - 100])];
    let mut set = vec![filler; 32];
    set[0] = vec![head()];
    let mut a = Assembler::new(SURFACE);
    let mut held = 0;
    let mut over = None;
    for part in raw(&set) {
        held += part.len();
        if a.push(&part).is_err() {
            over = Some(held);
            break;
        }
    }
    assert!(over.is_some_and(|held| held > TOTAL && held - TOTAL <= PART));
    // More than 32 parts, none, or one that is too long.
    let records = vec![(200, vec![])];
    let mut set = vec![records; 33];
    set[0] = vec![head()];
    assert_eq!(assemble(&raw(&set)), Err(Error::TooLarge));
    assert!(assemble(&raw(&set[..32])).unwrap().is_some());
    let mut none = raw(&[vec![head()]]).remove(0);
    none[38] = 0;
    assert!(assemble(&[none]).is_err());
    let long = raw(&[vec![head(), (200, vec![0; PART])]]);
    assert_eq!(assemble(&long), Err(Error::TooLarge));
}
#[test]
fn an_unknown_record_from_128_is_skipped_and_below_refused() {
    let set = |kind| raw(&[vec![head(), (kind, vec![1, 2, 3])]]);
    for kind in [128, 129, 131, 255] {
        assert_eq!(assemble(&set(kind)), Ok(Some(Snapshot::new(SURFACE, 1))));
    }
    for kind in [0, 5, 127] {
        assert!(assemble(&set(kind)).is_err());
    }
    // The first record comes once and first, and the others keep their order.
    let mut s = window([]);
    s.commands.push(command("rename"));
    let part = s.parts().unwrap().remove(0);
    let mut rest = &part[44..];
    let mut records = Vec::new();
    while let Some(&kind) = rest.first() {
        let end = 5 + u32::from_le_bytes(rest[1..5].try_into().unwrap()) as usize;
        records.push((kind, rest[5..end].to_vec()));
        rest = &rest[end..];
    }
    let [one, three, four] = <[_; 3]>::try_from(records).unwrap();
    let set = |r: &[&(u8, Vec<u8>)]| assemble(&raw(&[r.iter().map(|r| (*r).clone()).collect()]));
    assert_eq!(set(&[&one, &three, &four]), Ok(Some(s)));
    for wrong in [
        &[&three, &four][..],
        &[&one, &one, &three, &four],
        &[&one, &four, &three],
        &[],
    ] {
        assert!(set(wrong).is_err());
    }
    // A record that is longer than what is in it, no first record, and a part with nothing.
    let mut longer = four.clone();
    longer.1.push(0);
    assert!(set(&[&one, &three, &longer]).is_err());
    assert!(set(&[&(200, vec![])]).is_err());
    assert!(assemble(&raw(&[vec![one.clone()], vec![]])).is_err());
    // An item without a selection of items.
    assert!(set(&[&one, &(2, vec![0; 10])]).is_err());
}
fn total() -> Node {
    Node {
        label: "Total".into(),
        worth: Some(Worth {
            digits: 2,
            unit: "EUR".into(),
        }),
        ..Node::new(2, Some(1), Role::Header)
    }
}
#[test]
fn a_column_says_what_it_is_worth() {
    let number = Node {
        worth: Some(Worth::default()),
        ..Node::new(3, Some(1), Role::Header)
    };
    accepted(&window([total(), number]));
    let with = |worth: Worth| {
        window([Node {
            worth: Some(worth),
            ..total()
        }])
    };
    let unit = |unit: &str| {
        with(Worth {
            digits: 6,
            unit: unit.into(),
        })
    };
    accepted(&unit("ÄÖÜäöüßé"));
    for bad in ["Kilometer", "€", "a b", "m2", "<eos>", "\u{202e}"] {
        refused(&unit(bad));
        let s = fitted(unit(bad));
        assert_eq!((&s.nodes[1].worth, s.cut_short), (&None, true));
    }
    let digits = with(Worth {
        digits: 7,
        unit: String::new(),
    });
    refused(&digits);
    assert_eq!(fitted(digits).nodes[1].worth, None);
    // Only a column has one, and none that is hidden.
    for role in roles().filter(|r| *r != Role::Header) {
        refused(&window([Node { role, ..total() }]));
        assert_eq!(
            fitted(window([Node { role, ..total() }])).nodes[1].worth,
            None
        );
    }
    let private = window([Node {
        states: state::PRIVATE,
        ..total()
    }]);
    refused(&private);
    assert!(!fitted(private).cut_short);
}
#[test]
fn an_older_reader_passes_over_worth() {
    let s = window([total(), Node::new(3, Some(1), Role::Row)]);
    let part = s.parts().unwrap().remove(0);
    let at = part.iter().position(|b| *b == 130).unwrap();
    // Its number, its length, the node, the digits and the unit.
    let body = [
        &[130, 14, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 2, 3, 0][..],
        b"EUR",
    ]
    .concat();
    assert_eq!(part[at..][..body.len()], body);
    // One that does not know 130 takes it as it takes 131.
    let mut older = part.clone();
    older[at] = 131;
    let mut without = s.clone();
    without.nodes[1].worth = None;
    assert_eq!(assemble(&[older]), Ok(Some(without)));
    // One that knows it takes none for another node, and none twice.
    let mut other = part.clone();
    other[at + 5] = 1;
    assert_eq!(assemble(&[other]), Err(Error::Invalid));
    let mut twice = part.clone();
    twice.splice(at..at, body);
    twice[42] += 1;
    assert_eq!(assemble(&[twice]), Err(Error::Invalid));
    assert!(assemble(&raw(&[vec![head(), (130, vec![0; 11])]])).is_err());
}
#[test]
fn an_amount_is_written_in_one_way() {
    let show = |digits, unit: &str, amount| {
        let unit = unit.into();
        Worth { digits, unit }.show(amount)
    };
    for (digits, unit, amount, text) in [
        (2, "EUR", 131_000, "1,310.00 EUR"),
        (2, "EUR", 5, "0.05 EUR"),
        (2, "", -100, "-1.00"),
        (0, "", 0, "0"),
        (0, "kg", 999, "999 kg"),
        (0, "", -1_000, "-1,000"),
        (6, "", 1_234_567_000_000, "1,234,567.000000"),
        // Nobody sends more digits, and nothing breaks.
        (255, "", 1, "0.000001"),
    ] {
        assert_eq!(show(digits, unit, amount), text);
    }
    let least = show(0, "", i128::MIN);
    assert_eq!(least.replace(',', ""), i128::MIN.to_string());
}
#[test]
fn every_cut_of_a_part_is_refused() {
    let mut s = window([full(2, Role::Table), Node { id: 3, ..total() }]);
    s.open = Some(thing("Orders 2026"));
    s.commands.push(command("rename"));
    s.subject = Subject::Items {
        node: 2,
        total: 1,
        items: vec![Item {
            key: 4,
            thing: Some(thing("1042")),
            cells: vec![("Customer".into(), "North Paper".into())],
        }],
    };
    let part = s.parts().unwrap().remove(0);
    for i in 0..part.len() {
        assert!(assemble(&[part[..i].to_vec()]).is_err(), "{i}");
    }
    let mut longer = part.clone();
    longer.push(0);
    assert!(assemble(&[longer]).is_err());
    // Any byte may be another one. Then it is refused, or it is a description that is right.
    for i in 0..part.len() {
        for change in [1, 0x80, 0xff] {
            let mut other = part.clone();
            other[i] ^= change;
            if let Ok(s) = assemble(&[other]) {
                // Of the header only the revision and the first flag can be other ones.
                assert!(
                    i >= 44 || (28..36).contains(&i) || (i, change) == (40, 1),
                    "{i}"
                );
                assert_eq!(s.unwrap().check(), Ok(()));
            }
        }
    }
}
#[test]
fn a_private_or_secret_node_with_anything_else_is_refused() {
    type Change = (&'static str, fn(&mut Node));
    // Everything a node can say of itself.
    let all: [Change; 23] = [
        ("bounds", |n| n.bounds = Some(PLACE)),
        ("label", |n| n.label = "x".into()),
        ("REQUIRED", |n| n.states |= state::REQUIRED),
        ("disabled", |n| {
            n.enabled = false;
            n.actions = 0;
        }),
        ("focused", |n| n.focused = true),
        ("FOCUS", |n| n.actions = FOCUS),
        ("value", |n| n.value = Some("x".into())),
        ("empty value", |n| n.value = Some(String::new())),
        ("more", |n| n.more = 1),
        ("description", |n| n.description = "x".into()),
        ("SELECTED", |n| n.states |= state::SELECTED),
        ("CHECKED", |n| n.states |= state::CHECKED),
        ("EXPANDED", |n| n.states |= state::EXPANDED),
        ("COLLAPSED", |n| n.states |= state::COLLAPSED),
        ("BUSY", |n| n.states |= state::BUSY),
        ("SORTED_UP", |n| n.states |= state::SORTED_UP),
        ("SORTED_DOWN", |n| n.states |= state::SORTED_DOWN),
        ("READ_ONLY", |n| n.states |= state::READ_ONLY),
        ("position", |n| n.position = Some(Position { at: 1, of: 1 })),
        ("rows", |n| n.rows = Some(0)),
        ("key", |n| n.key = Some(0)),
        ("thing", |n| n.thing = Some(thing("x"))),
        ("cells", |n| n.cells = vec![String::new()]),
    ];
    // A password field may have the first six.
    for (hidden, allowed) in [
        (Node::private(2, Some(1), Role::Field), 0),
        (Node::private(2, Some(1), Role::Secret), 0),
        (Node::new(2, Some(1), Role::Secret), 6),
    ] {
        let s = window([hidden.clone()]);
        accepted(&s);
        for (i, (name, change)) in all.iter().enumerate() {
            let mut wrong = s.clone();
            change(&mut wrong.nodes[1]);
            assert_ne!(wrong, s, "{name}");
            if i < allowed {
                accepted(&wrong);
                continue;
            }
            refused(&wrong);
            // What is taken away is not told, as that would be a sign of it.
            assert_eq!(fitted(wrong), s, "{name}");
        }
        for action in [PRESS, SELECT] {
            let mut wrong = s.clone();
            wrong.nodes[1].actions = action;
            refused(&wrong);
            assert_eq!(fitted(wrong), s);
        }
        // Nothing is in it either.
        let mut wrong = s.clone();
        wrong.nodes.push(Node::new(3, Some(2), Role::Text));
        refused(&wrong);
        assert_eq!(fitted(wrong), s);
    }
}
#[test]
fn a_hidden_text_that_is_too_long_is_not_told() {
    for hidden in [
        Node::private(2, Some(1), Role::Field),
        Node::new(2, Some(1), Role::Secret),
    ] {
        let s = window([hidden]);
        let mut long = s.clone();
        long.nodes[1].value = Some("x".repeat(5_000));
        assert_eq!(fitted(long), s);
    }
}
#[test]
fn a_subject_in_a_hidden_node_is_refused() {
    for hidden in [
        Node::private(2, Some(1), Role::List),
        Node::new(2, Some(1), Role::Secret),
    ] {
        for subject in [
            Subject::Items {
                node: 2,
                total: 3,
                items: vec![],
            },
            Subject::Text {
                node: 2,
                text: "x".into(),
                total: 1,
            },
        ] {
            let mut s = window([hidden.clone()]);
            s.subject = subject;
            refused(&s);
            s.subject = fitted(s.clone()).subject;
            assert_eq!(s.subject, Subject::Nothing);
        }
    }
    let mut s = window([]);
    s.subject = Subject::Text {
        node: 0,
        text: String::new(),
        total: 0,
    };
    refused(&s);
    assert_eq!(fitted(s.clone()), window([]));
    // Node 0 is none, so it cannot be one that was cut away either.
    s.cut_short = true;
    refused(&s);
    assert_eq!(fitted(s).subject, Subject::Nothing);
    // In something that is in a private part.
    let mut s = window([
        Node::private(2, Some(1), Role::Group),
        Node::new(3, Some(2), Role::Group),
        Node::new(4, Some(3), Role::Field),
    ]);
    s.subject = Subject::Text {
        node: 4,
        text: "x".repeat(20_000),
        total: 20_000,
    };
    assert_eq!(fitted(s), window([Node::private(2, Some(1), Role::Group)]));
}
fn text_in(node: u64, nodes: impl IntoIterator<Item = Node>) -> Snapshot {
    Snapshot {
        subject: Subject::Text {
            node,
            text: "secret".into(),
            total: 6,
        },
        ..window(nodes)
    }
}
#[test]
fn a_subject_whose_node_is_not_listed_needs_a_cut() {
    // The field in the private part is not listed. Nothing was cut, so that cannot be right.
    let private = Node::private(2, Some(1), Role::Group);
    let s = text_in(4, [private.clone()]);
    refused(&s);
    assert_eq!(fitted(s.clone()), window([private]));
    // In a snapshot that was cut the node may be among what went away.
    accepted(&Snapshot {
        cut_short: true,
        ..s
    });
    // What `fit` itself drops was there to be judged, so its subject stays.
    let rows = (2..5_002).map(|id| Node::new(id, Some(1), Role::Row));
    let s = fitted(text_in(5_000, rows));
    assert!(s.cut_short && s.nodes.iter().all(|n| n.id != 5_000));
    assert_ne!(s.subject, Subject::Nothing);
    let deep = (2..=100).map(|id| Node::new(id, Some(id - 1), Role::Group));
    assert_ne!(fitted(text_in(90, deep)).subject, Subject::Nothing);
}
#[test]
fn a_subject_in_a_hidden_node_goes_in_any_order() {
    let field = |parent| Node::new(4, Some(parent), Role::Field);
    for hidden in [
        Node::private(2, Some(1), Role::Group),
        Node::new(2, Some(1), Role::Secret),
    ] {
        let only = window([hidden.clone()]);
        // The field before what it is in, directly and with another between them.
        let s = text_in(4, [field(2), hidden.clone()]);
        refused(&s);
        assert_eq!(fitted(s), only);
        let group = Node::new(3, Some(2), Role::Group);
        for order in [
            [field(3), group.clone(), hidden.clone()],
            [group.clone(), field(3), hidden.clone()],
            [field(3), hidden.clone(), group.clone()],
            [hidden.clone(), field(3), group.clone()],
        ] {
            let s = text_in(4, order);
            refused(&s);
            assert_eq!(fitted(s.clone()), only);
            // Also when something else was cut.
            let mut s = s;
            s.cut_short = true;
            assert_eq!(fitted(s).subject, Subject::Nothing);
        }
        // Too deep or too far back to be kept, and still known to be hidden.
        let rows = (10..5_010).map(|id| Node::new(id, Some(1), Role::Row));
        let s = fitted(text_in(4, rows.chain([hidden.clone(), field(2)])));
        assert!(s.cut_short);
        assert_eq!(s.subject, Subject::Nothing);
    }
    // In a part that is not there itself, which may well be the private one.
    for cut_short in [false, true] {
        let mut s = text_in(4, [field(2)]);
        s.cut_short = cut_short;
        refused(&s);
        assert_eq!(fitted(s).subject, Subject::Nothing);
    }
}
#[test]
fn a_node_without_a_parent_at_the_front_does_not_lose_the_window() {
    let s = window([Node::new(3, Some(1), Role::Text)]);
    for lost in [
        Node::private(9, Some(77), Role::Group),
        Node::new(9, Some(77), Role::Secret),
        Node::new(9, Some(77), Role::Text),
    ] {
        let mut wrong = s.clone();
        wrong.nodes.insert(0, lost);
        refused(&wrong);
        assert_eq!(fitted(wrong).nodes, s.nodes);
    }
}
#[test]
fn less_than_there_is_counts_as_cut() {
    let mut text = text_in(1, []);
    let Subject::Text { total, .. } = &mut text.subject else {
        panic!()
    };
    *total = 7;
    let mut items = window([]);
    items.subject = Subject::Items {
        node: 1,
        total: 2,
        items: vec![Item::default()],
    };
    let mut commands = window([]);
    commands.more_commands = 1;
    let mut bytes = window([Node::new(2, Some(1), Role::Text)]);
    bytes.nodes[1].more = 1;
    for s in [text, items, commands, bytes] {
        refused(&s);
        let cut = Snapshot {
            cut_short: true,
            ..s.clone()
        };
        accepted(&cut);
        assert_eq!(fitted(s), cut);
    }
    // A hidden subject does not say so.
    let mut s = window([Node::private(2, Some(1), Role::List)]);
    s.subject = Subject::Items {
        node: 2,
        total: 2,
        items: vec![],
    };
    assert!(!fitted(s).cut_short);
}
#[test]
fn two_commands_with_one_id_are_refused() {
    let mut s = window([]);
    s.commands = vec![command("rename"), command("paid")];
    accepted(&s);
    let other = CommandNote {
        effect: Effect::Deletes,
        ..command("rename")
    };
    s.commands.push(other);
    refused(&s);
    let s = fitted(s);
    assert_eq!(s.commands, [command("rename"), command("paid")]);
    assert_eq!((s.more_commands, s.cut_short), (1, true));
}
#[test]
fn a_kind_or_id_with_other_characters_is_refused() {
    let wrong = [
        "",
        " ",
        "an order",
        "Order",
        "a\nb",
        "\"a\"",
        "é",
        "a/b",
        "a\u{202e}",
    ];
    let set = |kind: &str, media: &str, id: &str| {
        let t = Thing {
            kind: kind.into(),
            media: media.into(),
            ..thing("x")
        };
        let base = window([]);
        [
            Snapshot {
                open: Some(t.clone()),
                ..base.clone()
            },
            Snapshot {
                subject: Subject::Items {
                    node: 1,
                    total: 1,
                    items: vec![Item {
                        key: 1,
                        thing: Some(t.clone()),
                        cells: vec![],
                    }],
                },
                ..base.clone()
            },
            window([Node {
                thing: Some(t),
                ..Node::new(2, Some(1), Role::Row)
            }]),
            Snapshot {
                commands: vec![command(id)],
                ..base
            },
        ]
    };
    set("a-1_b.c", "", "a-1_b.c").iter().for_each(accepted);
    set(&"k".repeat(32), "a/b", &"i".repeat(63))
        .iter()
        .for_each(accepted);
    set(&"k".repeat(33), "a/b", &"i".repeat(64))
        .iter()
        .for_each(refused);
    for word in wrong {
        for s in set(word, "", word) {
            refused(&s);
            assert!(fitted(s).cut_short);
        }
    }
    for media in ["text", "text/", "text/plain; a=b", "Text/plain", "a/\"b\""] {
        set("order", media, "ok")[..3].iter().for_each(refused);
        assert!(fitted(set("order", media, "ok")[0].clone()).open.is_some());
    }
}
#[test]
fn texts_over_a_limit_are_refused_and_cut_at_a_letter() {
    // Each letter has two bytes, so the odd limits fall inside one.
    let long = |limit: usize| "é".repeat(limit / 2 + 1);
    let n = Node {
        label: long(1_024),
        value: Some(long(4_096)),
        description: long(256),
        cells: vec![long(1_024); 17],
        ..Node::new(2, Some(1), Role::Row)
    };
    let changes: [fn(&mut Node, &Node); 5] = [
        |n, long| n.label = long.label.clone(),
        |n, long| n.value = long.value.clone(),
        |n, long| n.description = long.description.clone(),
        |n, long| n.cells = long.cells[..1].into(),
        |n, _| n.cells = vec![String::new(); 17],
    ];
    for change in changes {
        let mut s = window([Node::new(2, Some(1), Role::Row)]);
        change(&mut s.nodes[1], &n);
        refused(&s);
    }
    let given = |n: &Node| -> usize {
        let texts = n.cells.iter().chain(&n.value);
        n.label.len() + n.description.len() + texts.map(String::len).sum::<usize>()
    };
    let all = given(&n);
    let s = fitted(window([n]));
    assert!(s.cut_short);
    let n = &s.nodes[1];
    assert_eq!(n.label.len(), 1_024);
    assert_eq!(n.value.as_ref().unwrap().len(), 4_096);
    assert_eq!((n.description.len(), n.cells.len()), (256, 16));
    assert_eq!(n.more as usize, all - given(n));
    // A limit that falls inside a letter leaves the whole letter out.
    let s = fitted(window([Node {
        label: format!("x{}", "€".repeat(400)),
        ..Node::new(2, Some(1), Role::Text)
    }]));
    assert_eq!(s.nodes[1].label, format!("x{}", "€".repeat(341)));
    // A name, a column, and what a command says.
    let mut s = window([]);
    s.open = Some(thing(&long(256)));
    refused(&s);
    s.open = None;
    s.subject = Subject::Items {
        node: 1,
        total: 1,
        items: vec![Item {
            key: 1,
            thing: None,
            cells: vec![(long(64), "x".into())],
        }],
    };
    refused(&s);
    s.subject = Subject::Nothing;
    let changes: [fn(&mut CommandNote); 4] = [
        |c| c.label = "x".repeat(257),
        |c| c.what = "x".repeat(257),
        |c| c.arguments[0].0 = "x".repeat(33),
        |c| c.arguments = vec![("x".into(), ArgumentKind::Flag); 9],
    ];
    for (i, change) in changes.iter().enumerate() {
        let mut c = command("rename");
        change(&mut c);
        s.commands = vec![c];
        refused(&s);
        // A command with other arguments than it has would be a wrong one.
        let s = fitted(s.clone());
        assert_eq!(
            (s.commands.len(), s.more_commands),
            if i < 2 { (1, 0) } else { (0, 1) }
        );
    }
}
/// A text at its limit is accepted and stays, and one byte more is refused and cut.
#[test]
fn a_text_may_be_exactly_as_long_as_its_limit() {
    let open = |s: &mut Snapshot, change: fn(&mut Thing, String), text| {
        change(s.open.insert(thing("1042")), text)
    };
    let item = |s: &mut Snapshot, column: String, cell: String| {
        s.subject = Subject::Items {
            node: 1,
            total: 1,
            items: vec![Item {
                cells: vec![(column, cell)],
                ..Item::default()
            }],
        }
    };
    let set = |s: &mut Snapshot, which: usize, text: String| match which {
        0 => item(s, text, "x".into()),
        1 => item(s, "Customer".into(), text),
        2 => s.nodes[0].cells = vec![text],
        3 => open(s, |t, text| t.name = text, text),
        _ => open(s, |t, text| t.media = format!("a/{}", &text[2..]), text),
    };
    for (which, limit) in [64, 1_024, 1_024, 256, 128].into_iter().enumerate() {
        let of = |len| {
            let mut s = window([]);
            set(&mut s, which, "x".repeat(len));
            s
        };
        accepted(&of(limit));
        assert_eq!(fitted(of(limit)), of(limit));
        let long = of(limit + 1);
        refused(&long);
        let mut cut = of(limit);
        cut.cut_short = true;
        match which {
            2 => cut.nodes[0].more = 1,
            // A type that is cut would be another one.
            4 => cut.open.as_mut().unwrap().media.clear(),
            _ => {}
        }
        assert_eq!(fitted(long), cut);
    }
}
#[test]
fn the_open_thing_and_the_items_share_one_limit() {
    let long = "c".repeat(1_000);
    let with_last = |len: usize| {
        let mut cells = vec![(String::new(), long.clone()); 13];
        cells.push((String::new(), "c".repeat(len)));
        let mut s = window([]);
        s.open = Some(thing("Orders 2026"));
        s.subject = Subject::Items {
            node: 1,
            total: 1,
            items: vec![Item {
                key: 9,
                thing: Some(thing("1042")),
                cells,
            }],
        };
        s
    };
    // Each text counts what is printed for it and 16 more, and both things 64.
    let text = |s: &str| quoted(s).len() + 16;
    let names = text("Orders 2026") + text("1042") + 2 * (text("order") + text("text/x-order"));
    let room = SUBJECT - 2 * 64 - names - 13 * text(&long) - 14 * text("") - text("");
    assert!((1..1_024).contains(&room));
    accepted(&with_last(room));
    let over = with_last(room + 1);
    assert_eq!(over.check(), Err(Error::TooLarge));
    refused(&over);
    let s = fitted(over);
    let Subject::Items { items, .. } = &s.subject else {
        panic!()
    };
    assert!(s.cut_short);
    assert_eq!(items[0].cells.len(), 13);
}
#[test]
fn a_total_or_position_that_cannot_be_is_refused() {
    for (at, of) in [(0, 0), (0, 5), (6, 5)] {
        let s = window([Node {
            position: Some(Position { at, of }),
            ..Node::new(2, Some(1), Role::Row)
        }]);
        refused(&s);
        assert_eq!(fitted(s).nodes[1].position, None);
    }
    let mut s = window([]);
    s.subject = Subject::Text {
        node: 1,
        text: "four".into(),
        total: 3,
    };
    refused(&s);
    let Subject::Text { total, .. } = fitted(s.clone()).subject else {
        panic!()
    };
    assert_eq!(total, 4);
    s.subject = Subject::Items {
        node: 1,
        total: 0,
        items: vec![Item::default()],
    };
    refused(&s);
}
#[test]
fn large_items_are_dropped_and_the_total_stays() {
    let mut s = window([full(2, Role::Table)]);
    let item = |key| Item {
        key,
        thing: Some(thing("1042")),
        cells: vec![("Customer".into(), "c".repeat(1_024)); 16],
    };
    s.subject = Subject::Items {
        node: 2,
        total: 5_000,
        items: (0..64).map(item).collect(),
    };
    assert_eq!(s.check(), Err(Error::TooLarge));
    refused(&s);
    let fit = fitted(s.clone());
    assert!(fit.cut_short);
    let Subject::Items { total, items, .. } = fit.subject else {
        panic!()
    };
    assert_eq!((total, items.len()), (5_000, 1));
    // Short ones all fit, up to 64.
    let Subject::Items { items, .. } = &mut s.subject else {
        panic!()
    };
    items.iter_mut().for_each(|i| i.cells.clear());
    s.cut_short = true;
    accepted(&s);
    let Subject::Items { items, .. } = &mut s.subject else {
        panic!()
    };
    items.push(Item::default());
    refused(&s);
    let Subject::Items { items, .. } = fitted(s).subject else {
        panic!()
    };
    assert_eq!(items.len(), 64);
}
#[test]
fn one_item_too_large_loses_its_last_cells() {
    let mut s = window([]);
    s.open = Some(thing("Orders 2026"));
    s.subject = Subject::Items {
        node: 1,
        total: 1,
        items: vec![Item {
            key: 9,
            thing: Some(thing("1042")),
            cells: (0..16)
                .map(|i| (format!("{i}"), "c".repeat(1_000)))
                .collect(),
        }],
    };
    let s = fitted(s);
    assert!(s.cut_short);
    let Subject::Items { items, .. } = &s.subject else {
        panic!()
    };
    assert_eq!(items[0].key, 9);
    let names: Vec<_> = items[0].cells.iter().map(|c| c.0.clone()).collect();
    assert_eq!(names, (0..13).map(|i| i.to_string()).collect::<Vec<_>>());
}
#[test]
fn a_selected_text_is_cut_at_a_letter() {
    let mut s = window([]);
    let text = "é\n".repeat(20_000);
    s.subject = Subject::Text {
        node: 1,
        text: text.clone(),
        total: 1_000_000,
    };
    refused(&s);
    let s = fitted(s);
    assert!(s.cut_short);
    let Subject::Text {
        text: some, total, ..
    } = &s.subject
    else {
        panic!()
    };
    assert_eq!(*total, 1_000_000);
    assert!(text.starts_with(some.as_str()));
    // As much as fits: a line break is five bytes when it is printed.
    let counted = quoted(some).len() + 16 + 64;
    assert!(counted <= SUBJECT && counted + 5 > SUBJECT);
}
#[test]
fn many_commands_are_dropped_and_counted() {
    let mut s = window([]);
    s.commands = (0..80).map(|i| command(&format!("c{i}"))).collect();
    s.more_commands = 3;
    refused(&s);
    let fit = fitted(s.clone());
    assert!(fit.cut_short);
    let left = fit.commands.len();
    assert!(left > 0 && left < 64);
    assert_eq!(fit.commands, s.commands[..left]);
    assert_eq!(usize::from(fit.more_commands), 83 - left);
    // Without much to say, 64 of them.
    for (i, c) in s.commands.iter_mut().enumerate() {
        c.label.clear();
        c.what.clear();
        c.arguments.clear();
        c.id = i.to_string();
    }
    assert_eq!(fitted(s.clone()).commands.len(), 64);
    s.cut_short = true;
    s.commands.truncate(65);
    refused(&s);
    s.commands.truncate(64);
    accepted(&s);
    s.commands = (0..70_000).map(|i| command(&i.to_string())).collect();
    assert_eq!(fitted(s).more_commands, u16::MAX);
}
#[test]
fn a_text_of_quotes_counts_as_it_is_printed() {
    let text = "\"\\\n\u{2028}\u{2029}\u{202e}\u{7f}\u{85}é\u{200d}";
    let printed = r#""\u{22}\u{5c}\u{a}\u{2028}\u{2029}\u{202e}\u{7f}\u{85}é"#;
    assert_eq!(quoted(text), format!("{printed}\u{200d}\""));
    // 2,328 quotes with six bytes each are what fits, and one more does not.
    let mut s = window([]);
    let room = (SUBJECT - 64 - 16 - 2) / r"\u{22}".len();
    let mut set = |count| {
        s.subject = Subject::Text {
            node: 1,
            text: "\"".repeat(count),
            total: count as u64,
        };
        s.clone()
    };
    accepted(&set(room));
    refused(&set(room + 1));
    let Subject::Text { text, .. } = fitted(set(room + 1)).subject else {
        panic!()
    };
    assert_eq!(text.len(), room);
}

/// xorshift64*: deterministic, so a failure can be seen again.
struct Dice(u64);
impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) % sides
    }
    fn chance(&mut self, of: u64) -> bool {
        self.roll(of) == 0
    }
    /// Mostly short, sometimes just at, over or far over the limit.
    fn text(&mut self, limit: usize) -> String {
        let len = match self.roll(40) {
            0 => limit,
            1 => limit + 1,
            2 => 3 * limit,
            n => n as usize % 12,
        };
        let letters = ['a', 'é', '€', '👩', '"', '\\', '\n', '\u{202e}', '\u{301}'];
        let one = letters[self.roll(9) as usize];
        let mut s = String::new();
        while s.len() < len {
            s.push(if self.chance(8) { 'b' } else { one })
        }
        s
    }
    fn word(&mut self, limit: usize) -> String {
        if self.chance(20) {
            self.text(limit)
        } else {
            "k".repeat(1 + self.roll(limit as u64) as usize)
        }
    }
    fn thing(&mut self) -> Option<Thing> {
        self.chance(3).then(|| Thing {
            kind: self.word(32),
            media: ["", "text/plain", "Bad", "a/b"][self.roll(4) as usize].into(),
            name: self.text(256),
        })
    }
    fn node(&mut self, ids: u64) -> Node {
        let role = Role::read(self.roll(24) as u8).unwrap();
        let at = self.roll(4) as u32;
        let rare = |d: &mut Self, bits: u64| if d.chance(9) { d.roll(bits) } else { 0 };
        Node {
            bounds: (!self.chance(4)).then_some(Bounds {
                x: at,
                y: 0,
                w: 100 - 2 * at,
                h: 10,
            }),
            label: self.text(1_024),
            value: self.chance(3).then(|| self.text(4_096)),
            more: rare(self, u64::MAX),
            description: self.text(256),
            states: rare(self, 2_048) as u16,
            position: self.chance(4).then(|| Position {
                at: self.roll(9),
                of: self.roll(9),
            }),
            rows: self.chance(4).then(|| self.roll(9)),
            key: self.chance(4).then(|| self.roll(9)),
            thing: self.thing(),
            cells: (0..rare(self, 20)).map(|_| self.text(1_024)).collect(),
            worth: self.chance(4).then(|| Worth {
                digits: self.roll(8) as u8,
                unit: ["", "EUR", "€", "Kilometer", "kg"][self.roll(5) as usize].into(),
            }),
            enabled: !self.chance(5),
            focused: self.chance(9),
            actions: self.roll(8) as u8,
            ..Node::new(
                self.roll(ids),
                (!self.chance(50)).then(|| self.roll(ids)),
                role,
            )
        }
    }
    /// Swap, take away and double some nodes, as an app with a mistake might.
    fn spoil(&mut self, nodes: &mut Vec<Node>) {
        for _ in 0..self.roll(6) {
            let len = nodes.len() as u64;
            if len == 0 {
                return;
            }
            let (a, b) = (self.roll(len) as usize, self.roll(len) as usize);
            match self.roll(4) {
                0 => drop(nodes.remove(a)),
                1 => nodes.insert(a, nodes[b].clone()),
                _ => nodes.swap(a, b),
            }
        }
    }
    fn snapshot(&mut self) -> Snapshot {
        let count = [3, 30, 300, 6_000][self.roll(4) as usize];
        // Mostly a tree in order, with some ids and parents that are wrong.
        let nodes = (0..self.roll(count)).map(|i| {
            let mut n = self.node(count);
            if !self.chance(30) {
                n.id = i + 1;
                n.parent = (i > 0).then(|| match self.roll(3) {
                    0 => i,
                    _ => 1 + self.roll(i),
                });
            }
            n
        });
        let nodes: Vec<_> = nodes.collect();
        let items = |d: &mut Self| Item {
            key: d.roll(9),
            thing: d.thing(),
            cells: (0..d.roll(18))
                .map(|_| (d.text(64), d.text(1_024)))
                .collect(),
        };
        let subject = match self.roll(3) {
            0 => Subject::Nothing,
            1 => Subject::Items {
                node: self.roll(count),
                total: self.roll(100),
                items: (0..self.roll(80)).map(|_| items(self)).collect(),
            },
            _ => Subject::Text {
                node: self.roll(count),
                text: self.text(9_000),
                total: self.roll(9_000),
            },
        };
        let command = |d: &mut Self| CommandNote {
            id: d.word(63),
            label: d.text(256),
            what: d.text(256),
            arguments: (0..d.roll(10).saturating_sub(1))
                .map(|_| (d.text(32), ArgumentKind::Flag))
                .collect(),
            ..command("")
        };
        Snapshot {
            open: self.thing(),
            subject,
            commands: (0..self.roll(90)).map(|_| command(self)).collect(),
            more_commands: self.roll(1 << 16) as u16,
            nodes,
            ..Snapshot::new(SURFACE, 1)
        }
    }
}
/// The ids of these nodes and of all that is in them, in whatever order the nodes are.
fn below(nodes: &[Node], start: impl Fn(&Node) -> bool) -> BTreeSet<u64> {
    let mut ids: BTreeSet<_> = nodes.iter().filter(|n| start(n)).map(|n| n.id).collect();
    loop {
        let before = ids.len();
        for n in nodes {
            if n.parent.is_some_and(|p| ids.contains(&p)) {
                ids.insert(n.id);
            }
        }
        if ids.len() == before {
            return ids;
        }
    }
}
/// The ids of all nodes that are hidden or in one that is.
fn hidden(nodes: &[Node]) -> BTreeSet<u64> {
    below(nodes, |n| {
        n.states & state::PRIVATE != 0 || n.role == Role::Secret
    })
}
#[test]
fn whatever_an_app_builds_is_accepted_after_fit() {
    let mut dice = Dice(7);
    let (mut marked, mut early, mut subjects) = (0, 0, 0);
    for round in 0..300 {
        let mut s = dice.snapshot();
        let whole = hidden(&s.nodes);
        if dice.chance(2) {
            dice.spoil(&mut s.nodes);
        }
        s.cut_short = dice.chance(3);
        // Everything that is hidden bears a mark, but for the label of a password field.
        let mark = |s: &mut String| *s = format!("☠{s}");
        let ids = hidden(&s.nodes);
        let mut at = Vec::new();
        let mut before = BTreeSet::new();
        for (i, n) in s.nodes.iter_mut().enumerate() {
            before.insert(n.id);
            let inside = n.parent.is_some_and(|p| ids.contains(&p));
            if !inside && !ids.contains(&n.id) {
                continue;
            }
            early += (inside && !before.contains(&n.parent.unwrap())) as usize;
            at.push(i);
            if inside || n.role != Role::Secret || n.states & state::PRIVATE != 0 {
                mark(&mut n.label);
            }
            mark(n.value.get_or_insert_default());
            mark(&mut n.description);
            n.cells.push("☠".into());
        }
        marked += at.len();
        // A subject in something that is hidden, that was in something hidden before a node went
        // away, or that is nowhere though nothing was cut.
        if let Some(node) = s.subject.node() {
            let listed = s.nodes.iter().any(|n| n.id == node);
            let reached = below(&s.nodes, |n| n.parent.is_none()).contains(&node);
            let lost = !reached && whole.contains(&node) && (listed || !s.cut_short);
            if ids.contains(&node) || lost || !listed && !s.cut_short {
                subjects += 1;
                match &mut s.subject {
                    Subject::Text { text, .. } => mark(text),
                    Subject::Items { items, .. } => items.insert(
                        0,
                        Item {
                            cells: vec![("☠".into(), "☠".into())],
                            ..Item::default()
                        },
                    ),
                    Subject::Nothing => {}
                }
            }
        }
        let was_right = s.check().is_ok();
        let given = was_right.then(|| s.clone());
        let mut twin = s.clone();
        let s = fitted(s);
        // What was right stays as it was.
        assert!(given.is_none_or(|g| g == s), "{round}");
        for part in s.parts().unwrap() {
            let mark = "☠".as_bytes();
            assert!(!part.windows(mark.len()).any(|b| b == mark), "{round}");
        }
        // Other hidden content leaves no trace, not even that something was cut.
        for &i in &at {
            let n = &mut twin.nodes[i];
            n.value = Some("x".repeat(5_000));
            n.description = "x".repeat(300);
            n.cells = vec!["x".repeat(2_000); 20];
        }
        // Nor does more or less of it.
        let more = Node::new(1 << 40, None, Role::Field);
        let hides = |n: &Node| n.states & state::PRIVATE != 0 || n.role == Role::Secret;
        if let Some(parent) = twin.nodes.iter().find(|n| hides(n)).map(|n| n.id) {
            let more = Node {
                parent: Some(parent),
                ..more
            };
            twin.nodes.insert(0, more);
        }
        assert_eq!(fitted(twin), s, "{round}");
    }
    assert!(marked > 1_000 && early > 100 && subjects > 50);
}
#[test]
fn a_node_that_shares_its_id_with_a_hidden_one_shows_nothing_of_it() {
    let text = |id, parent| Node {
        label: "secret".into(),
        ..Node::new(id, Some(parent), Role::Text)
    };
    // 3 is in the private part and also a node that can be seen. What is in 3 is not given.
    for order in [
        [text(3, 2), Node::new(3, Some(1), Role::Group)],
        [Node::new(3, Some(1), Role::Group), text(3, 2)],
    ] {
        let private = Node::private(2, Some(1), Role::Group);
        let s = fitted(window(
            [private].into_iter().chain(order).chain([text(4, 3)]),
        ));
        assert!(s.nodes.iter().all(|n| n.label.is_empty()), "{s:?}");
    }
    // Also when the private part itself is not given, as its id is taken.
    let s = fitted(window([
        Node::new(2, Some(1), Role::Group),
        Node::private(2, Some(1), Role::Group),
        text(4, 2),
    ]));
    assert!(s.nodes.iter().all(|n| n.label.is_empty()));
}

#[test]
fn independent_scope_revision_and_revocation() {
    let mut s = sample();
    let owner = Peer {
        session: 1,
        uid: 10,
        pid: 7,
        app: 2,
    };
    let reader = Peer {
        pid: 8,
        app: 3,
        ..owner
    };
    let mut scope = Scope::new(owner, reader, s.surface).unwrap();
    let request = s.request(3, PRESS).unwrap();
    assert!(scope.inspect(reader, &s).is_err());
    scope.update(true, false);
    assert!(scope.inspect(reader, &s).is_ok());
    assert!(scope.invoke(reader, &s, request).is_err());
    scope.update(false, true);
    assert!(scope.inspect(reader, &s).is_err());
    assert_eq!(scope.invoke(reader, &s, request).unwrap().caller, reader);
    assert!(
        scope
            .invoke(Peer { pid: 9, ..reader }, &s, request)
            .is_err()
    );
    s.revision += 1;
    assert_eq!(scope.invoke(reader, &s, request).err(), Some(Error::Stale));
    let new = s.request(3, PRESS).unwrap();
    scope.update(false, false);
    assert_eq!(scope.invoke(reader, &s, new).err(), Some(Error::Denied));
}
#[test]
fn resynchronise_after_a_missed_publication() {
    let mut s = sample();
    let mut mirror = Mirror::new(s.surface);
    assert!(mirror.replace(s.clone()).is_ok());
    s.revision = 4;
    assert_eq!(mirror.replace(s.clone()), Ok(true));
    // Only places and the focus differ then.
    s.nodes[0].bounds = None;
    s.nodes.truncate(1);
    assert_eq!(mirror.replace(s.clone()), Ok(false));
    assert_eq!(mirror.current(), Some(&s));
    let mut old = s.clone();
    old.revision = 3;
    assert_eq!(mirror.replace(old), Err(Error::Stale));
    assert_eq!(mirror.current(), Some(&s));
    s.revision = 5;
    assert_eq!(mirror.replace(s.clone()), Ok(false));
    s.surface.window += 1;
    assert_eq!(mirror.replace(s), Err(Error::Stale));
}
