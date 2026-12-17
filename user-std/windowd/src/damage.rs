//! Compare two snapshots. The previous FIFO submission determines output
//! damage. The last writer of a particular slot determines its repair work.
use super::render::Scene;
use sumi_proto::screen::{Damage, MAX_RECTS, Rect};
use sumi_proto::window::AttachedDesktop;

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
    if old.theme != new.theme {
        return Damage { rects: vec![full] };
    }
    let mut rects = Vec::with_capacity(2);
    let active = |s: &Scene| {
        if s.focused {
            s.layers.top().map(|l| l.image.surface)
        } else {
            None
        }
    };
    let (from, to) = (active(&old), active(&new));
    for (a, b) in old.layers.slots.iter().zip(&new.layers.slots) {
        if a != b
            || (from != to
                && a.as_ref()
                    .is_some_and(|l| Some(l.image.surface) == from || Some(l.image.surface) == to))
        {
            for layer in [a, b].into_iter().flatten() {
                add(&mut rects, full, layer.image.geometry.outer());
            }
        }
    }
    if old.menu != new.menu {
        for menu in [old.menu, new.menu].into_iter().flatten() {
            add(&mut rects, full, menu.bounds);
        }
    }
    if old.cursor() != new.cursor() || old.buttons != new.buttons || old.picking != new.picking {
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
