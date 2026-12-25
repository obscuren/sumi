use super::*;
use sumi_proto::window::{BUTTON, KEY, LocalInput};

// Windowd authenticates the destination window. It does not disclose
// coordinates to other clients or identify a widget inside that window.
pub(super) struct Target {
    id: Id,
    bindings: Rc<Cell<bool>>,
    generation: Work,
}
impl Target {
    fn new(scene: &Scene, id: Id) -> Option<Self> {
        let target = Self {
            id,
            bindings: scene.dirty.clone(),
            generation: scene.work(),
        };
        target.current(scene).then_some(target)
    }
    fn current(&self, scene: &Scene) -> bool {
        !scene.closed
            && !scene.dirty.get()
            && scene.popup.is_none()
            && scene.tree.active(self.id)
            && Rc::ptr_eq(&self.bindings, &scene.dirty)
            && Arc::ptr_eq(&self.generation.0, &scene.generation)
    }
    pub(super) fn preview(scene: &Scene) -> Option<Self> {
        let (_, &id) = scene
            .controls
            .paths
            .iter()
            .find(|((parent, _, _), _)| *parent == 1)?;
        let view = &scene.controls.views[&id];
        view.drop_text.as_ref()?;
        Self::new(scene, id)
    }
    pub(super) fn publish(self, scene: &mut Scene, text: &str, moving: bool) -> bool {
        if !self.current(scene) {
            return false;
        }
        let view = &scene.controls.views[&self.id];
        let op = if moving {
            DragOperation::Move
        } else {
            DragOperation::Copy
        };
        let ok = !view.readonly && view.drop_text.as_ref().is_some_and(|f| f(text, op));
        scene.redraw |= ok;
        ok
    }
}

pub(super) struct Source {
    target: Target,
    point: (i32, i32),
    pub(super) snapshot: DragText,
}
impl Source {
    /// What the last press of a batch may drag. The scene gets the batch after this.
    pub(super) fn pressed(scene: &Scene, events: &[LocalInput]) -> Option<Self> {
        // Match only the last gesture-producing press. A
        // release already batched with it cannot start a drag.
        let e = events
            .iter()
            .rev()
            .find(|e| e.kind == BUTTON || e.kind == KEY && e.value == 1 && e.code < 0xe0)?;
        if (e.kind, e.code, e.value, e.mods) != (BUTTON, 1, 1, 0) {
            return None;
        }
        let (x, y) = e.position?;
        Self::press(scene, x, y)
    }
    fn press(scene: &Scene, x: i32, y: i32) -> Option<Self> {
        // The scene gives such a press to the bar or divider, and the text stays.
        if scene.tree.bar_at(x, y).is_some() || scene.under_strip((x, y)) {
            return None;
        }
        let id = scene.tree.hit(x, y)?;
        let target = Target::new(scene, id)?;
        // The padding of the root view belongs to the root of the tree, which has no view.
        let view = scene.controls.views.get(&id)?;
        if view.kind != Kind::Canvas {
            return None;
        }
        let point = scene.tree.local_point(id, x, y)?;
        let snapshot = (view.drag.as_ref()?.select)(point.0, point.1)?;
        if !target.current(scene) || view.readonly && snapshot.operation == DragOperation::Move {
            return None;
        }
        Some(Self {
            target,
            point,
            snapshot,
        })
    }
    pub(super) fn active(&self, scene: &Scene) -> bool {
        self.target.current(scene) && scene.focused() == Some(self.target.id)
    }
    pub(super) fn unchanged(&self, scene: &Scene) -> bool {
        self.active(scene)
            && scene.controls.views[&self.target.id]
                .drag
                .as_ref()
                .is_some_and(|drag| {
                    (drag.select)(self.point.0, self.point.1).as_ref() == Some(&self.snapshot)
                })
            && self.active(scene)
    }
    pub(super) fn moved(self, scene: &mut Scene) {
        if self.snapshot.operation != DragOperation::Move || !self.unchanged(scene) {
            return;
        }
        let view = &scene.controls.views[&self.target.id];
        if !view.readonly
            && let Some(drag) = &view.drag
        {
            (drag.remove)(self.snapshot.revision);
            scene.redraw = true;
        }
    }
}

#[test]
fn removal_is_bound_to_the_same_movable_range_and_window() {
    use DragOperation::*;
    let rev = Rc::new(Cell::new(1));
    let state = rev.clone();
    let mut scene = Scene::new(move |_| {
        let get = state.clone();
        let remove = state.clone();
        Drawing::new("source", |_, _| {}).on_text_drag(
            move |x, _| {
                DragText::new(
                    get.get(),
                    "x".into(),
                    if x < 30 { Copy } else { Move },
                    x > 90,
                )
            },
            move |revision| {
                assert_eq!(remove.get(), revision);
                remove.set(0);
            },
        )
    });
    scene.update(150, 90, 1).unwrap();
    assert!(Source::press(&scene, 120, 10).is_none());
    Source::press(&scene, 10, 10).unwrap().moved(&mut scene);
    assert_eq!(rev.get(), 1);
    let stale = Source::press(&scene, 45, 10).unwrap();
    assert!(stale.unchanged(&scene));
    rev.set(2);
    assert!(!stale.unchanged(&scene));
    stale.moved(&mut scene);
    assert_eq!(rev.get(), 2);
    let stale = Source::press(&scene, 45, 10).unwrap();
    scene.change_document();
    scene.update(150, 90, 1).unwrap();
    stale.moved(&mut scene);
    assert_eq!(rev.get(), 2);
    Source::press(&scene, 45, 10).unwrap().moved(&mut scene);
    assert_eq!(rev.get(), 0);
}

#[test]
fn a_press_beside_the_root_view_starts_no_text_drag() {
    let mut scene = Scene::new(|_| {
        Drawing::new("source", |_, _| {})
            .on_text_drag(
                |_, _| DragText::new(1, "x".into(), DragOperation::Move, false),
                |_| {},
            )
            .padding(8)
    });
    scene.update(150, 90, 1).unwrap();
    assert!(Source::press(&scene, 8, 8).is_some());
    for (x, y) in [(2, 2), (7, 40), (149, 89), (-1, 40), (40, 90)] {
        assert!(Source::press(&scene, x, y).is_none());
    }
}

#[test]
fn a_press_that_takes_a_divider_starts_no_text_drag() {
    let removed = Rc::new(Cell::new(0));
    let count = removed.clone();
    let mut scene = Scene::new(move |_| {
        let count = count.clone();
        Split::new((
            Text::new("list"),
            Drawing::new("source", |_, _| {}).key(1).on_text_drag(
                |_, _| DragText::new(1, "x".into(), DragOperation::Move, false),
                move |_| count.set(count.get() + 1),
            ),
        ))
    });
    scene.update(150, 90, 1).unwrap();
    let id = scene.id(1).unwrap();
    scene.focus(id).unwrap();
    let r = scene.tree.bounds(id).unwrap();
    // The runtime asks for a text drag before the scene gets the press.
    for x in r.x..r.x + r.w as i32 {
        let source = Source::press(&scene, x, 10);
        scene.pointer(x, 10, false, true).unwrap();
        assert_eq!(source.is_none(), scene.tree.dragging().is_some(), "{x}");
        assert_eq!(source.is_none(), x < r.x + 4, "{x}");
        scene.pointer(x, 10, false, false).unwrap();
        if x == r.x + 4 {
            source.unwrap().moved(&mut scene);
        }
    }
    assert_eq!(removed.get(), 1);
}

#[test]
fn only_live_root_can_publish_a_drop() {
    let count = Rc::new(Cell::new(0));
    let calls = count.clone();
    let mut scene = Scene::new(move |_| {
        let calls = calls.clone();
        Column::new((Text::new("child").on_window_text_drop(|_, _| panic!()),)).on_window_text_drop(
            move |s, op| {
                calls.set(calls.get() + 1);
                s == "ok" && op == DragOperation::Copy
            },
        )
    });
    scene.update(150, 90, 1).unwrap();
    assert!(
        Target::preview(&scene)
            .unwrap()
            .publish(&mut scene, "ok", false)
    );
    assert!(
        !Target::preview(&scene)
            .unwrap()
            .publish(&mut scene, "ok", true)
    );
    let old = Target::preview(&scene).unwrap();
    scene.dirty.set(true);
    scene.update(150, 90, 1).unwrap();
    assert!(!old.publish(&mut scene, "ok", false));
    assert_eq!(count.get(), 2);
}
