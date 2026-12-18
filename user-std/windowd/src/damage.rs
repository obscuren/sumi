//! Compare two snapshots. The previous FIFO submission determines output
//! damage. The last writer of a particular slot determines its repair work.
use super::render::Scene;
use sumi_proto::screen::{Damage, MAX_RECTS, Rect};
use sumi_proto::window::AttachedDesktop;

// Two bounds per layer, menu and cursor, plus the test marker and two
// tile bounds. Each comparison fits even if every rectangle is disjoint.
const _: () = assert!(2 * crate::layers::CAPACITY + 7 <= MAX_RECTS);

pub(super) fn between(l: &AttachedDesktop, old: Option<Scene>, new: Scene) -> Damage {
    let full = Rect {
        x: 0,
        y: 0,
        w: l.width,
        h: l.height,
    };
    let Some(old) = old else {
        return Damage { rects: vec![full] };
    };
    if old.theme != new.theme || old.plane != new.plane {
        return Damage { rects: vec![full] };
    }
    // A plane-only move should not allocate or produce seat damage.
    let mut rects = Vec::new();
    if old.layers != new.layers || old.focused != new.focused {
        layers(&mut rects, full, &old, &new);
    }
    if old.menu != new.menu {
        for menu in [old.menu, new.menu].into_iter().flatten() {
            add(&mut rects, full, menu.bounds);
        }
    }
    if !new.plane
        && (old.cursor() != new.cursor()
            || old.buttons != new.buttons
            || old.picking != new.picking)
    {
        add(&mut rects, full, old.cursor());
        add(&mut rects, full, new.cursor());
    }
    #[cfg(feature = "desktop-tests")]
    {
        if old.marker != new.marker {
            add(&mut rects, full, super::render::MARKER);
        }
        if old.tile != new.tile || old.tile_revision != new.tile_revision {
            for tile in [old.tile, new.tile].into_iter().flatten() {
                add(&mut rects, full, tile);
            }
        }
    }
    Damage { rects }
}

fn layers(rects: &mut Vec<Rect>, full: Rect, old: &Scene, new: &Scene) {
    let active = |s: &Scene| {
        s.layers
            .top()
            .filter(|_| s.focused)
            .map(|l| l.image.surface)
    };
    let (from, to) = (active(old), active(new));
    let retitled = |l: &crate::Layer| {
        from != to && (Some(l.image.surface) == from || Some(l.image.surface) == to)
    };
    // Inserting or removing a lower layer shifts every higher slot. An
    // identical suffix keeps its stacking order. The changed bounds below
    // still redraw all intersecting layers, including translucent ones.
    let mut before = old.layers.iter().count();
    let mut after = new.layers.iter().count();
    if before != after {
        let unchanged = old
            .layers
            .iter()
            .rev()
            .zip(new.layers.iter().rev())
            .take_while(|(a, b)| a == b && !retitled(a))
            .count();
        before -= unchanged;
        after -= unchanged;
    }
    for i in 0..before.max(after) {
        let a = old.layers.slots[..before].get(i).and_then(Option::as_ref);
        let b = new.layers.slots[..after].get(i).and_then(Option::as_ref);
        if a != b || a.is_some_and(retitled) {
            for layer in [a, b].into_iter().flatten() {
                add(rects, full, layer.image.geometry.outer());
            }
        }
    }
}

fn area(r: Rect) -> u64 {
    u64::from(r.w) * u64::from(r.h)
}

fn add(rects: &mut Vec<Rect>, full: Rect, mut r: Rect) {
    r.w = r.w.min(full.w.saturating_sub(r.x));
    r.h = r.h.min(full.h.saturating_sub(r.y));
    if r.w == 0 || r.h == 0 {
        return;
    }
    // Combine overlapping spans only when it costs no extra copy traffic.
    let mut i = 0;
    while i < rects.len() {
        let a = rects[i];
        let x = a.x.min(r.x);
        let y = a.y.min(r.y);
        let bounds = Rect {
            x,
            y,
            w: (a.x + a.w).max(r.x + r.w) - x,
            h: (a.y + a.h).max(r.y + r.h) - y,
        };
        if area(bounds) <= area(a) + area(r) {
            r = bounds;
            rects.swap_remove(i);
            i = 0;
        } else {
            i += 1;
        }
    }
    if rects.len() >= MAX_RECTS {
        rects.clear();
        r = full;
    }
    rects.push(r);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_and_clipped() {
        let full = Rect {
            x: 0,
            y: 0,
            w: 640,
            h: 385,
        };
        let mut v = vec![];
        add(
            &mut v,
            full,
            Rect {
                x: u32::MAX,
                y: 1,
                w: 12,
                h: 12,
            },
        );
        assert!(v.is_empty());
        for i in 0..=MAX_RECTS {
            add(
                &mut v,
                full,
                Rect {
                    x: i as u32 * 4,
                    y: 384,
                    w: 1,
                    h: u32::MAX,
                },
            );
            if i == 0 {
                assert_eq!(v[0].h, 1);
            }
        }
        assert_eq!(v, [full]);
    }
}
