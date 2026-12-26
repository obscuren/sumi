use super::*;
use sumi_ui::semantics::{ArgumentKind, state};

const WINDOW: Surface = Surface {
    session: 1,
    generation: 1,
    window: 1,
};
fn thing(kind: &str, media: &str) -> Thing {
    Thing {
        kind: kind.into(),
        media: media.into(),
        name: "1042".into(),
    }
}
fn printed(spec: &str) -> Spec {
    let spec = Spec::new(Command::Custom(spec.into()), "Print", Schema::None).unwrap();
    let spec = spec.explain("Prints it.", Effect::Shows, false).unwrap();
    spec.exported("print").unwrap()
}

#[test]
fn a_mistake_is_left_out_and_logged_once() {
    let wrong = State::new(true);
    let now = wrong.clone();
    let mut scene = Scene::new(move |_| {
        let wrong = now.get();
        let kind = if wrong { "Order\n" } else { "order" };
        let bad = move || thing(kind, "");
        Column::new((
            Text::new("North").thing(bad()).key(4),
            Text::new("Ink").thing(thing("order", "text")),
            Drawing::new("Weeks", |_, _| {}).shows(move || {
                vec![Drawn {
                    thing: Some(bad()),
                    ..Drawn::default()
                }]
            }),
            // Nothing is said of these, so nobody hears of it here either.
            Password::new(1, "Pin").thing(thing("My Pin", "")),
            Column::new(Text::new("41 percent").thing(thing("Margin", ""))).private(),
        ))
        .open_thing(bad())
        .subject(move || {
            Some(Selected::Items {
                key: if wrong { 77 } else { 4 },
                total: 1,
                items: vec![Item {
                    key: 1,
                    thing: Some(bad()),
                    ..Item::default()
                }],
            })
        })
    });
    scene.update(300, 400, 1).unwrap();
    let s = scene.describe(WINDOW).unwrap();
    assert_eq!(
        (s.check(), &s.open, &s.subject),
        (Ok(()), &None, &Subject::Nothing)
    );
    assert!(
        s.nodes
            .iter()
            .any(|n| n.label == "North" && n.thing.is_none())
    );
    let media = |n: &semantics::Node| n.thing.as_ref().is_some_and(|t| t.media.is_empty());
    assert!(s.nodes.iter().any(|n| n.label == "Ink" && media(n)));
    let all = [
        "the thing of \"Ink\" is told without \"text\", which is no media type",
        "the thing of \"North\" with key 4 is left out: \"Order\\u{a}\" is no kind",
        "the thing of \"Weeks\" is left out: \"Order\\u{a}\" is no kind",
        "the thing of what is open is left out: \"Order\\u{a}\" is no kind",
        "what is selected is left out: the key 77 is not that of one element that may be told",
    ];
    assert_eq!(scene.logged, all);
    // Asked again, also when the window was built again, it says nothing new.
    scene.describe(WINDOW).unwrap();
    scene.environment(scene.env.clone());
    scene.describe(WINDOW).unwrap();
    assert_eq!(scene.logged, all);
    // Once it was right, it is a new mistake.
    wrong.set(false);
    let s = scene.describe(WINDOW).unwrap();
    assert!(matches!(s.subject, Subject::Items { total: 1, .. }));
    assert!(scene.mistakes.iter().eq(&all[..1]));
    assert_eq!(scene.logged, all);
    wrong.set(true);
    scene.describe(WINDOW).unwrap();
    assert_eq!(scene.logged, [&all[..], &all[1..]].concat());
}
#[test]
fn a_wrong_surface_is_logged_as_that() {
    let mut scene = Scene::new(|_| Text::new("x"));
    scene.update(300, 200, 1).unwrap();
    let none = Surface {
        session: 0,
        ..WINDOW
    };
    assert!(scene.describe(none).is_err());
    let logged = "the window is not described: it was asked for with a wrong surface";
    assert!(scene.mistakes.iter().eq([logged]));
    assert!(scene.describe(WINDOW).is_ok());
    assert!(scene.mistakes.is_empty());
}
/// The log can be read by others than the app too.
#[test]
fn the_log_does_not_tell_why_a_key_names_nothing() {
    let asked = State::new(0);
    let now = asked.clone();
    let mut scene = Scene::new(move |_| {
        let now = now.clone();
        let text = |key| Text::new("a").key(key);
        Column::new((
            Row::new((text(1), text(5))),
            Row::new((text(1), text(6))),
            text(2).private(),
            Column::new(text(3)).private(),
            Password::new(4, "Pin"),
        ))
        .subject(move || {
            Some(Selected::Text {
                key: now.get(),
                total: 1,
                text: "a".into(),
            })
        })
    });
    scene.update(300, 200, 1).unwrap();
    // None, two, a private one, one in a private part, and a password field.
    for key in [77, 1, 2, 3, 4] {
        asked.set(key);
        let s = scene.describe(WINDOW).unwrap();
        assert_eq!(s.subject, Subject::Nothing);
        let text = format!(
            "what is selected is left out: the key {key} is not that of one element that may be told"
        );
        assert!(scene.mistakes.iter().eq([&text]), "{:?}", scene.mistakes);
    }
}
#[test]
fn more_mistakes_than_are_logged_at_once_are_heard_later() {
    let mut scene = Scene::new(|_| {
        let wrong = |i| Text::new(format!("{i}")).thing(thing("Order", ""));
        Column::new((0..45).map(wrong).collect::<Vec<_>>())
    });
    scene.update(300, 200, 1).unwrap();
    for heard in [20, 40, 45, 45] {
        scene.describe(WINDOW).unwrap();
        assert_eq!(scene.logged.len(), heard);
    }
}
/// The private one may be meant, and what the app says of it would be told as if it were open.
#[test]
fn a_key_that_is_also_in_a_private_part_names_nothing() {
    let mut scene = Scene::new(|_| {
        let field = || TextEditor::new(State::new("a".to_owned()).binding()).key(1);
        Column::new((
            Row::new(field()),
            Row::new(field()).private(),
            Password::new(2, "Pin"),
        ))
        .subject(|| {
            Some(Selected::Text {
                key: 1,
                total: 10,
                text: "41 percent".into(),
            })
        })
    });
    scene.update(300, 200, 1).unwrap();
    let s = scene.describe(WINDOW).unwrap();
    assert_eq!(s.subject, Subject::Nothing);
}

/// Xorshift. The seed is printed when a window fails.
struct Dice(u64);
impl Dice {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
    fn one<T: Clone>(&mut self, of: &[T]) -> T {
        of[self.below(of.len() as u64) as usize].clone()
    }
    fn text(&mut self) -> String {
        let long = "ä".repeat(3_000);
        self.one(&["", "Order", "a\nb\"", &long]).into()
    }
    /// What an element takes. Of a longer one or a control character there is no window.
    fn label(&mut self) -> String {
        self.one(&["", "Order", "Ink & \"Co\"", &"ä".repeat(100)])
            .into()
    }
    fn thing(&mut self) -> Thing {
        let kind = self
            .one(&["order", "", "Order", "a b", &"k".repeat(33)])
            .to_owned();
        let media = self.one(&["", "text/plain", "text", "\n"]).into();
        let name = self.text();
        Thing { kind, media, name }
    }
    fn item(&mut self, hidden: bool) -> Item {
        let mark = if hidden { SECRET } else { "" };
        let cells = (0..self.one(&[0, 1, 2, 40]))
            .map(|_| (self.text(), format!("{mark}{}", self.text())))
            .collect();
        Item {
            key: self.below(3),
            thing: (self.below(2) == 0).then(|| self.thing()),
            cells,
        }
    }
}
const SECRET: &str = "41 percent";
/// What an app keeps beside its views, one for each field and list.
struct Kept {
    texts: Vec<State<String>>,
    picked: Vec<State<Vec<u64>>>,
    /// Another secret, in all that is private.
    secret: State<u64>,
}
/// Private elements have keys from 20, passwords from 40.
fn window(dice: &mut Dice, kept: &Kept, at: &mut usize, depth: u32) -> View {
    let mut views = Vec::new();
    for n in 0..1 + dice.below(5) {
        *at += 1;
        let i = *at % kept.texts.len();
        let text = dice.label();
        let mut view = match dice.below(if depth < 4 { 11 } else { 8 }) {
            0 => Text::new(text),
            1 => Button::new(text, || {}),
            2 => TextEditor::new(kept.texts[i].binding()).label(text),
            3 | 4 => {
                let rows = (1..=dice.one(&[0, 3, 80])).map(|row| (row, "Ink".into()));
                FileTree::new(rows.collect(), kept.picked[i].binding()).label(text)
            }
            5 => {
                let parts: u64 = dice.one(&[0, 2, 300]);
                let thing = dice.thing();
                Drawing::new(text, |_, _| {}).shows(move || {
                    let part = |key| Drawn {
                        key: key % 7,
                        label: "part".into(),
                        thing: Some(thing.clone()),
                        ..Drawn::default()
                    };
                    (0..parts).map(part).collect()
                })
            }
            6 => {
                views.push(Password::new(40 + n + *at as u64 * 8, "Pin").describe(SECRET));
                continue;
            }
            7 => {
                // Its own dice, so that another secret changes nothing outside.
                let mut inside = Dice::new(dice.below(1_000));
                views.push(private(&mut inside, kept, i, 20 + n).key(20 + n));
                continue;
            }
            8 => Scroll::new(window(dice, kept, at, depth + 1)),
            _ => window(dice, kept, at, depth + 1),
        };
        if dice.below(2) == 0 {
            view = view.thing(dice.thing())
        }
        if dice.below(3) == 0 {
            view = view.describe(dice.text())
        }
        if dice.below(4) == 0 {
            let yes = dice.below(2) == 0;
            view = view.on_command(command(), move |_| yes, |_| {})
        }
        views.push(view.key(1 + n).busy(dice.below(2) == 0))
    }
    if dice.below(2) == 0 {
        Row::new(views)
    } else {
        Column::new(views)
    }
}
fn private(dice: &mut Dice, kept: &Kept, i: usize, key: u64) -> View {
    let secret = kept.secret.get();
    let text = || format!("{SECRET} {secret}");
    let bad = thing(&text(), &text());
    let rows = (1..=1 + secret).map(|row| (row, text())).collect();
    let more = (0..secret).map(|_| Text::new(text()).thing(bad.clone()));
    let view = match dice.below(3) {
        0 => FileTree::new(rows, kept.picked[i].binding()),
        1 => Drawing::new(text(), |_, _| {}).shows(|| panic!("nobody may ask")),
        _ => Column::new((
            TextEditor::new(State::new(text()).binding()).key(key + 10),
            Column::new(more.collect::<Vec<_>>()),
        )),
    };
    let view = view.label(text()).describe(text()).thing(bad);
    view.on_command(command(), |_| panic!("nobody may ask"), |_| {})
        .private()
}
fn command() -> Command {
    Command::Custom("shop.print".into())
}
#[test]
fn any_window_with_any_mistake_is_described_and_keeps_its_secrets() {
    let mut subjects = 0;
    let mut hidden = 0;
    for seed in 1..=120 {
        let kept = Rc::new(Kept {
            texts: (0..40).map(|_| State::new("Ink".into())).collect(),
            picked: (0..40).map(|i| State::new(vec![1, i % 5, 99])).collect(),
            secret: State::new(0),
        });
        let mut dice = Dice::new(seed);
        let from = dice.below(1 << 40);
        let own = dice.below(3) == 0;
        let key = dice.one(&[1, 2, 3, 20, 21, 30, 31, 0, u64::MAX]);
        let total = dice.one(&[0, 1, 2, u64::MAX]);
        let items = (0..dice.one(&[0, 1, 3, 70])).map(|_| dice.item(key >= 20));
        let items: Vec<_> = items.collect();
        let open = dice.thing();
        let build = kept.clone();
        let mut scene = Scene::new(move |_| {
            let items = items.clone();
            window(&mut Dice::new(from), &build, &mut 0, 0)
                .open_thing(open.clone())
                .subject(move || {
                    let items = items.clone();
                    match total {
                        _ if own => None,
                        1 if key >= 20 => Some(Selected::Text {
                            key,
                            total,
                            text: SECRET.into(),
                        }),
                        _ => Some(Selected::Items { key, total, items }),
                    }
                })
        });
        scene
            .register_exported(printed("shop.print"), Vec::<ArgumentKind>::new())
            .unwrap();
        let mut last: Option<Snapshot> = None;
        for step in 0..8 {
            let ids: Vec<_> = scene.controls.views.keys().copied().collect();
            // The first ones make a subject, the others must not count.
            if step == 1 && !ids.is_empty() {
                for id in ids.iter().copied() {
                    if scene.focus(id).is_ok() {
                        let _ = scene.edit(Edit::SelectAll);
                    }
                }
            }
            if step > 1 {
                kept.secret.set(step % 4);
                scene.update(600, 500, 1).unwrap();
                for (id, v) in &scene.controls.views {
                    let hidden = v.kind == Kind::Secret || v.private;
                    if hidden && dice.below(2) == 0 && scene.tree.focus(*id).is_ok() {
                        let _ = scene.tree.edit(Edit::Insert(SECRET));
                    }
                }
            }
            scene.update(600, 500, 1).unwrap();
            let s = scene.describe(WINDOW).unwrap();
            assert_eq!(s.check(), Ok(()), "{seed}");
            let all = format!("{s:?} {:?}", scene.mistakes);
            assert!(!all.contains(SECRET), "{seed}: {all}");
            hidden += s
                .nodes
                .iter()
                .filter(|n| n.states & state::PRIVATE != 0)
                .count();
            subjects += usize::from(s.subject != Subject::Nothing);
            if let Some(last) = last.filter(|_| step > 1) {
                assert_eq!(
                    (s.revision, &s.subject),
                    (last.revision, &last.subject),
                    "{seed}"
                );
                assert_eq!(
                    (&s.open, &s.commands),
                    (&last.open, &last.commands),
                    "{seed}"
                );
            }
            last = Some(s)
        }
    }
    // It did meet what it is about.
    assert!(subjects > 150 && hidden > 600, "{subjects} {hidden}");
}
#[test]
fn a_wrong_amount_is_logged() {
    use crate::table::{Amount, Picked, RowData, Rows, Version};
    struct Orders(Version);
    impl Rows for Orders {
        fn len(&self) -> usize {
            0
        }
        fn version(&self) -> Version {
            self.0
        }
        fn key(&self, _: usize) -> u64 {
            1
        }
        fn row(&self, _: usize) -> RowData {
            RowData::default()
        }
    }
    let rows = Rc::new(Orders(Version::new()));
    let mut scene = Scene::new(move |_| {
        let column = |key, name: &str, digits, unit: &str, private| TableColumn {
            amount: Some(Amount::Number {
                digits,
                unit: unit.into(),
            }),
            private,
            ..TableColumn::new(key, name)
        };
        let columns = vec![
            column(1, "Order", 0, "", false),
            column(2, "Total", 2, "€", false),
            column(3, "Cost", 2, "€", true),
        ];
        let picked = State::new(Picked::default());
        Table::new(columns, rows.clone(), picked.binding()).label("Orders")
    });
    scene.update(300, 200, 1).unwrap();
    let window = Surface {
        session: 1,
        generation: 1,
        window: 1,
    };
    for _ in 0..2 {
        let said = scene.describe(window).unwrap();
        assert!(
            said.nodes
                .iter()
                .any(|n| n.label == "Total" && n.worth.is_none())
        );
    }
    let [mistake] = &scene.logged[..] else {
        panic!("{:?}", scene.logged)
    };
    assert!(mistake.contains("column \"Total\" in"), "{mistake}");
}
