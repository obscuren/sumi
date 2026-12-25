//! Only a provisioned login image can opt into the larger profile.
//! Charge three kernel-created channels per client. Each peer can fill
//! the direction into the creator, including transferred handle metadata.
//! The reply direction is bounded by the 12-entry outbox and the protocol.
use sumi_proto::{NO_SPACE, NOT_FOUND, Status};
const SEAT: u64 = crate::MAX_PAGES * sumi_proto::window::seat::SLOTS as u64;
const IMAGE: u64 =
    (sumi_proto::window::MAX_WIDTH as u64 * sumi_proto::window::MAX_HEIGHT as u64 * 4)
        .div_ceil(4096);
use crate::state::MAX_PANEL_HEIGHT;
const AUX: u64 = (480u64 * 300 * 4).div_ceil(4096);
// Service, embedded font data, lazily rasterised title glyphs and at most
// four clipped title planes. The retained image and copy pool are separate.
const SERVICE_PAGES: u64 = 1372;
// Additional clipped title masks, up to 1920 x 24 bytes each.
const EXTRA_TITLE_PAGES: u64 = (1920u64 * 24).div_ceil(4096);
/// The sheet's image and its title as a window. Kept for it whether it is there
/// or not, so the windows and apps that fit are as many as without it. Its copies
/// share the pool of all.
const SHEET_PAGES: u64 = IMAGE + 2 * EXTRA_TITLE_PAGES;
const SERVICE_KERNEL: u64 = 4 << 20;
const CREATOR_PER_ROOT: u64 =
    3 * (sumi_abi::CHANNEL_QUEUE_MAX as u64 * sumi_abi::MSG_MAX_BYTES as u64) + (3 << 20);
use crate::family::{ROOTS, TRANSIENTS};
use crate::{observe::Grants, state::Geometry};
use sumi_proto::window::admission::Binding;
use sumi_proto::window::{admission::Component, desktop::*};

pub const SHELL_PAGES: u64 = 384;
pub fn pages(c: Component) -> u64 {
    match c {
        Component::Panel => 80,
        Component::Tray => 16,
        Component::Launcher => 160,
        Component::Switcher => 64,
    }
}
pub fn grants(c: Component) -> Grants {
    use sumi_proto::screen::mods::SUPER;
    let mut g = Grants::default();
    match c {
        Component::Panel => {
            g.roles = 1 << PANEL;
            g.fields = GEOMETRY | TITLES;
            g.operations =
                (1 << ACTIVATE) | (1 << SET_STATE) | (1 << MOVE_TO) | (1 << SWITCH) | (1 << CLOSE);
        }
        Component::Tray => {
            g.roles = 1 << TRAY;
        }
        Component::Launcher => {
            g.roles = 1 << OVERLAY;
            g.hotkey = Some((0x2c, SUPER));
        }
        Component::Switcher => {
            g.roles = 1 << OVERLAY;
            g.fields = GEOMETRY | TITLES;
            g.operations = (1 << ACTIVATE) | (1 << SWITCH);
            g.hotkey = Some((0x2b, SUPER));
        }
    }
    g
}
/// Even before the first map the small root can never be a normal
/// window. It cannot have a title plane or a fullscreen mode. A panel popup is charged separately.
pub fn check(c: Component, g: Geometry) -> Result<(), Status> {
    let r = g.content;
    if g.launcher != (c == Component::Launcher)
        || !grants(c).role(g.role)
        || g.relative.is_some()
        || !g.bare
        || g.mode != sumi_proto::window::NORMAL
        || r.w == 0
        || r.h == 0
        || u64::from(r.w) * u64::from(r.h) > pages(c) * 1024
    {
        return Err(NO_SPACE);
    }
    Ok(())
}
pub fn initial(c: Component, output: (u32, u32), size: (u32, u32)) -> Result<Geometry, Status> {
    let (w, h) = output;
    let mut g = Geometry::new(output, size.0, size.1)?;
    let (cw, ch) = if c == Component::Panel {
        (w, size.1)
    } else {
        size
    };
    if cw > w || ch > h {
        return Err(NO_SPACE);
    }
    g.launcher = c == Component::Launcher;
    g.policy = true;
    g.bare = true;
    g.role = match c {
        Component::Panel
            if (16..=MAX_PANEL_HEIGHT).contains(&ch) && ch <= h.saturating_sub(132) =>
        {
            PANEL
        }
        Component::Panel => return Err(NO_SPACE),
        Component::Tray if cw >= 160 && (16..=MAX_PANEL_HEIGHT).contains(&ch) => TRAY,
        Component::Tray => return Err(NO_SPACE),
        _ => OVERLAY,
    };
    g.content = sumi_proto::screen::Rect {
        x: (w - cw) / 2,
        y: if matches!(c, Component::Panel | Component::Tray) {
            h - ch
        } else {
            crate::spaces::chooser_y(g.launcher, h, ch, ch)
        },
        w: cw,
        h: ch,
    };
    check(c, g)?;
    Ok(g)
}
#[derive(Clone, Copy)]
pub struct Limits {
    seat: u64,
    pub apps: usize,
    pub roots: usize,
    pub per_process: usize,
    pub transients: usize,
    pub pages: u64,
    pub kernel: u64,
}
impl Limits {
    pub fn desktop() -> Self {
        Self {
            seat: SEAT,
            apps: 5,
            roots: ROOTS,
            per_process: 3,
            transients: TRANSIENTS,
            pages: 27000,
            kernel: 109 << 20,
        }
    }
    pub fn fixture() -> Self {
        Self {
            seat: SEAT,
            apps: 2,
            roots: 2,
            per_process: 1,
            transients: 2,
            pages: 15844,
            kernel: 49 << 20,
        }
    }
    /// Account for the measured charge without spending a smaller
    /// seat's spare pages on applications, titles or replacement credits.
    pub fn with_seat(mut self, pages: u64) -> Result<Self, Status> {
        if !(1..=SEAT).contains(&pages) {
            return Err(NO_SPACE);
        }
        self.pages = self
            .pages
            .checked_sub(self.seat)
            .and_then(|fixed| fixed.checked_add(pages))
            .ok_or(NO_SPACE)?;
        self.seat = pages;
        Ok(self)
    }
    /// Every lease there can be: the windows, the components and the sheet.
    pub fn slots(&self) -> usize {
        self.roots + Component::ALL.len() + 1
    }
    /// The one place of the sheet. `admit` keeps its memory free, so it counts
    /// neither as a window nor as an app.
    pub fn sheet(&self, taken: bool) -> Result<(), Status> {
        if taken {
            return Err(NO_SPACE);
        }
        self.admit(self.roots - 1)
    }
    /// `BIND`, or `BIND_DIRECT`, for a lease. `sheet`: it is the place of the
    /// sheet, whose program has nothing by another's hand.
    pub fn bind_lease(
        &self,
        sheet: bool,
        live: impl Iterator<Item = (Binding, bool, bool)>,
        target: Binding,
        direct: bool,
    ) -> Result<(), Status> {
        match (sheet, direct) {
            (false, _) => self.bind(live, target, direct),
            (true, true) => Err(NOT_FOUND),
            (true, false) => self.bind_sheet(live.map(|s| s.0), target),
        }
    }
    /// The program of the sheet has no other lease, and so it is no app for
    /// `bind`.
    fn bind_sheet(
        &self,
        mut live: impl Iterator<Item = Binding>,
        target: Binding,
    ) -> Result<(), Status> {
        if live.any(|b| b.pid == target.pid || b.app == target.app) {
            return Err(sumi_proto::BUSY);
        }
        Ok(())
    }

    /// TAKE charges a root before a process exists. Only BIND can
    /// determine whether this is another app or an additional root.
    /// A direct child process can share its parent's app id but never
    /// its PID or grant. Components never participate in this sharing.
    pub fn bind(
        &self,
        live: impl Iterator<Item = (Binding, bool, bool)>,
        target: Binding,
        direct: bool,
    ) -> Result<(), Status> {
        let mut apps = std::collections::BTreeSet::new();
        let mut siblings = 0;
        let mut shared_with_child = false;
        // The second one is true for a component and for the sheet.
        for (b, component, is_direct) in live {
            if b.pid == 0 {
                continue;
            }
            if b.pid == target.pid {
                if component
                    || direct
                    || is_direct
                    || b.app != target.app
                    || b.uid != target.uid
                    || b.generation != target.generation
                    || self.per_process == 1
                {
                    return Err(sumi_proto::BUSY);
                }
                siblings += 1;
            } else if b.app == target.app {
                if component
                    || b.uid != target.uid
                    || b.generation != target.generation
                    || (!direct && !is_direct)
                {
                    return Err(sumi_proto::BUSY);
                }
                shared_with_child |= is_direct;
            }
            if !component {
                apps.insert(b.app);
            }
        }
        // A direct child can coexist with additional roots of an
        // already-bound owner. Its basic lease alone cannot establish
        // that owner. Check after the scan since slots are swap-removed.
        if !direct && shared_with_child && siblings == 0 {
            return Err(sumi_proto::BUSY);
        }
        apps.insert(target.app);
        if apps.len() > self.apps || siblings >= self.per_process {
            return Err(NO_SPACE);
        }
        Ok(())
    }

    pub fn component(
        &self,
        mut live: impl Iterator<Item = Option<Component>>,
        profile: Component,
    ) -> Result<(), Status> {
        // Each profile owns one fixed slot, reserved even before the
        // applicant maps a surface. A dead job must surrender its lease.
        if live.any(|p| p == Some(profile)) {
            return Err(NO_SPACE);
        }
        self.admit(self.roots - 1)
    }
    pub fn admit(&self, live: usize) -> Result<(), Status> {
        if live >= self.roots {
            return Err(NO_SPACE);
        }
        let total = live as u64 + 1;
        if self.seat
            + SHELL_PAGES
            + SERVICE_PAGES
            + total.saturating_sub(2) * 2 * EXTRA_TITLE_PAGES
            + total * IMAGE
            + total.min(self.transients as u64) * AUX
            + IMAGE
            + 2 * AUX
            + SHEET_PAGES
            > self.pages
            || SERVICE_KERNEL + (total + 1) * CREATOR_PER_ROOT > self.kernel
        {
            return Err(NO_SPACE);
        }
        Ok(())
    }
}

/// Per-client retained roots and children are charged at admission.
/// Candidate buffers share the remaining credits across all endpoints.
/// The last copy releases its credits even on abort, resize or peer death.
#[derive(Clone)]
pub struct Copies(std::rc::Rc<std::cell::Cell<u64>>, crate::family::Transients);
pub struct Credit(Copies, u64);
impl Credit {
    pub fn pages(&self) -> u64 {
        self.1
    }
}
impl Copies {
    pub fn new(limits: Limits) -> Self {
        Self(
            Default::default(),
            crate::family::Transients::new(limits.transients),
        )
    }

    pub fn transient(&self) -> Result<crate::family::Reservation, Status> {
        self.1.take()
    }

    pub fn available(&self, pages: u64) -> bool {
        pages <= IMAGE + 2 * AUX - self.0.get()
    }
    pub fn reserve(&self, pages: u64) -> Result<Credit, Status> {
        if !self.available(pages) {
            return Err(sumi_proto::UNAVAILABLE);
        }
        self.0.set(self.0.get() + pages);
        Ok(Credit(self.clone(), pages))
    }
}
impl Drop for Credit {
    fn drop(&mut self) {
        let used = &self.0.0;
        used.set(used.get() - self.1);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provisioned_login_fits_six_roots_and_preserves_every_shell_slot() {
        let p = Limits::desktop();
        assert_eq!((p.apps, p.roots, p.per_process, p.transients), (5, 6, 3, 6));
        assert_eq!(p.kernel, 109 << 20);
        // Six roots and the sheet.
        assert_eq!(p.kernel, SERVICE_KERNEL + 7 * CREATOR_PER_ROOT);
        let mut live = vec![None; 6];
        assert_eq!(p.admit(5), Ok(()));
        assert_eq!(p.admit(6), Err(NO_SPACE));
        for profile in Component::ALL {
            assert_eq!(p.component(live.iter().copied(), profile), Ok(()));
            live.push(Some(profile));
        }
        assert_eq!(p.sheet(false), Ok(()));
        assert_eq!(live.len() + 1, p.slots());
        assert_eq!(crate::layers::CAPACITY, 18);
        let short = Limits {
            kernel: p.kernel - 1,
            ..p
        };
        assert_eq!(short.admit(5), Err(NO_SPACE));
        let exact = Limits { pages: 25504, ..p };
        assert_eq!(exact.admit(5), Ok(()));
        assert_eq!(
            Limits {
                pages: exact.pages - 1,
                ..p
            }
            .admit(5),
            Err(NO_SPACE)
        );
    }
    #[test]
    fn direct_child_does_not_block_independent_roots_of_its_bound_parent() {
        let limits = Limits::desktop();
        let parent = Binding {
            launch: 11,
            pid: 7,
            uid: 3,
            app: 9,
            generation: 1,
        };
        let child = Binding {
            pid: 8,
            launch: 12,
            ..parent
        };
        let mut live = vec![(parent, false, false)];
        assert_eq!(limits.bind(live.iter().copied(), child, true), Ok(()));
        live.insert(0, (child, false, true)); // Slot order changes on release.
        let bind = |rows: &[(Binding, bool, bool)], b| limits.bind(rows.iter().copied(), b, false);
        for launch in [13, 14] {
            let b = Binding { launch, ..parent };
            assert_eq!(bind(&live, b), Ok(()));
            live.push((b, false, false));
        }
        let next = Binding {
            launch: 15,
            ..parent
        };
        assert_eq!(bind(&live, next), Err(NO_SPACE));
        live.swap_remove(1);
        assert_eq!(bind(&live, next), Ok(()));
        assert_eq!(
            bind(&live, Binding { pid: 10, ..next }),
            Err(sumi_proto::BUSY)
        );
        assert_eq!(
            bind(
                &live,
                Binding {
                    generation: 2,
                    ..next
                }
            ),
            Err(sumi_proto::BUSY)
        );
        assert_eq!(
            bind(
                &live,
                Binding {
                    pid: child.pid,
                    ..next
                }
            ),
            Err(sumi_proto::BUSY)
        );
        live.retain(|(b, _, _)| b.pid != parent.pid);
        assert_eq!(bind(&live, next), Err(sumi_proto::BUSY));
        live.clear();
        assert_eq!(bind(&live, next), Ok(()));
    }

    #[test]
    fn independent_app_root_and_transient_pressure_reclaims_credits() {
        let p = Limits::desktop();
        let binding = |app| Binding {
            pid: app + 10,
            app,
            uid: 3,
            generation: 1,
            ..Default::default()
        };
        let mut live = vec![];
        for id in 1..=p.apps as u64 {
            let b = binding(id);
            assert_eq!(p.bind(live.iter().copied(), b, false), Ok(()));
            live.push((b, false, false));
        }
        assert_eq!(
            p.bind(live.iter().copied(), binding(6), false),
            Err(NO_SPACE)
        );
        live.pop(); // Leave room for two more roots of the first process.
        for _ in 1..p.per_process {
            assert_eq!(p.bind(live.iter().copied(), binding(1), false), Ok(()));
            live.push((binding(1), false, false));
        }
        assert_eq!(
            p.bind(live.iter().copied(), binding(1), false),
            Err(NO_SPACE)
        );
        assert_eq!(
            p.bind(live.iter().copied(), binding(2), true),
            Err(sumi_proto::BUSY)
        );
        assert_eq!(
            p.bind(
                live.iter().copied(),
                Binding {
                    uid: 7,
                    ..binding(2)
                },
                false
            ),
            Err(sumi_proto::BUSY)
        );
        live.remove(1);
        assert!(p.bind(live.iter().copied(), binding(6), false).is_ok());
        assert_eq!(p.admit(p.roots - 1), Ok(()));
        assert_eq!(p.admit(p.roots), Err(NO_SPACE));
        let pool = Copies::new(p);
        let mut children: Vec<_> = (0..p.transients)
            .map(|_| pool.transient().unwrap())
            .collect();
        assert!(matches!(pool.transient(), Err(NO_SPACE)));
        assert!(
            p.component(std::iter::repeat_n(None, p.roots), Component::Panel)
                .is_ok()
        );
        children.pop();
        assert!(pool.transient().is_ok());
        drop(children);
        let _reuse: Vec<_> = (0..p.transients)
            .map(|_| pool.transient().unwrap())
            .collect();
    }
    #[test]
    fn four_distinct_components_fit_with_two_maximum_families() {
        let limits = Limits::fixture();
        let mut live = vec![None, None];
        for c in Component::ALL {
            assert_eq!(limits.component(live.iter().copied(), c), Ok(()));
            live.push(Some(c));
            assert_eq!(limits.component(live.iter().copied(), c), Err(NO_SPACE));
        }
        assert_eq!(live.len() + 1, limits.slots());
        assert_eq!(
            Component::ALL.into_iter().map(pages).sum::<u64>() + crate::family::PANEL_POPUP_PAGES,
            SHELL_PAGES
        );
        assert_eq!(
            Limits::desktop().slots() + TRANSIENTS + 1,
            crate::layers::CAPACITY
        );
        live.remove(2);
        assert_eq!(
            limits.component(live.iter().copied(), Component::Panel),
            Ok(())
        );
        let short = Limits {
            pages: limits.pages - 1,
            ..limits
        };
        assert_eq!(
            short.component(live.iter().copied(), Component::Panel),
            Err(NO_SPACE)
        );
    }
    #[test]
    fn there_is_one_sheet() {
        for p in [Limits::desktop(), Limits::fixture()] {
            assert_eq!(p.sheet(false), Ok(()));
            assert_eq!(p.sheet(true), Err(NO_SPACE));
            assert_eq!(p.with_seat(2000).unwrap().sheet(false), Ok(()));
        }
    }
    #[test]
    fn the_small_profile_has_a_sheet() {
        let p = Limits::fixture();
        assert_eq!((p.pages, p.kernel), (15_844, 49 << 20));
        // With both windows, their children and all components.
        assert_eq!(p.admit(1), Ok(()));
        assert_eq!(p.sheet(false), Ok(()));
        // What it needs is kept for it, whether it is there or not.
        for short in [
            Limits {
                pages: p.pages - 1,
                ..p
            },
            Limits {
                kernel: p.kernel - 1,
                ..p
            },
        ] {
            assert_eq!(short.admit(1), Err(NO_SPACE));
        }
        assert_eq!(SHEET_PAGES, 2_274);
    }
    #[test]
    fn the_sheet_has_its_own_place() {
        let p = Limits::desktop();
        let binding = |n: u64| Binding {
            launch: n,
            pid: n + 10,
            app: n + 20,
            uid: 3,
            generation: 1,
        };
        let sheet = binding(99);
        // As the hub binds the lease of the sheet.
        let bind = |rows: &[(Binding, bool, bool)], direct| {
            p.bind_lease(true, rows.iter().copied(), sheet, direct)
        };
        // Taken before each of the five apps, and after all of them.
        for taken in 0..=p.apps as u64 {
            let mut live: Vec<(Binding, bool, bool)> = vec![];
            for id in 0..=p.apps as u64 {
                if id == taken {
                    assert_eq!(bind(&live, false), Ok(()));
                    // Nobody else starts its program.
                    assert_eq!(bind(&live, true), Err(NOT_FOUND));
                    live.push((sheet, true, false));
                }
                if id < p.apps as u64 {
                    assert_eq!(p.bind(live.iter().copied(), binding(id), false), Ok(()));
                    live.push((binding(id), false, false));
                }
            }
            // The sixth window is a second one of the first app.
            let second = Binding {
                launch: 50,
                ..binding(0)
            };
            assert_eq!(p.bind(live.iter().copied(), second, false), Ok(()));
            // No sixth app, with the sheet as without it.
            let sixth = p.bind(live.iter().copied(), binding(6), false);
            assert_eq!(sixth, Err(NO_SPACE));
        }
        // Its program has nothing else, and nothing of it belongs to another.
        let rows = [(sheet, true, false)];
        for b in [
            Binding { launch: 5, ..sheet },
            Binding {
                pid: 5,
                launch: 5,
                ..sheet
            },
            Binding { app: 5, ..sheet },
        ] {
            for direct in [false, true] {
                let bound = p.bind(rows.iter().copied(), b, direct);
                assert_eq!(bound, Err(sumi_proto::BUSY));
            }
            assert_eq!(bind(&[(b, false, false)], false), Err(sumi_proto::BUSY));
        }
        // A lease without a program yet stands in nobody's way.
        assert_eq!(bind(&[Default::default()], false), Ok(()));
        // Every other lease goes by the rules for windows.
        let mut rows = vec![(sheet, true, false)];
        for id in 0..=p.apps as u64 {
            for direct in [false, true] {
                let live = || rows.iter().copied();
                let bound = p.bind(live(), binding(id), direct);
                assert_eq!(p.bind_lease(false, live(), binding(id), direct), bound);
            }
            rows.push((binding(id), false, false));
        }
    }
    #[test]
    fn no_small_lease_can_be_a_game_or_read_process_identity() {
        let screen = (1920, 1200);
        for c in Component::ALL {
            let g = initial(c, screen, (256, 40)).unwrap();
            assert!(check(c, g).is_ok());
            let mut large = g;
            large.content.w = screen.0;
            large.content.h = screen.1;
            assert_eq!(check(c, large), Err(NO_SPACE));
            assert!(initial(c, screen, screen).is_err());
            assert!(check(c, Geometry { role: 0, ..g }).is_err());
            assert!(
                check(
                    c,
                    Geometry {
                        mode: sumi_proto::window::FULLSCREEN,
                        ..g
                    }
                )
                .is_err()
            );
            assert_eq!(grants(c).fields & (IDENTITY | INSPECT), 0);
            assert!(!grants(c).pick);
            assert!(!grants(c).operation(SET_RECT, 1));
            assert_eq!(grants(c).operation(CLOSE, 1), c == Component::Panel);
            assert_eq!(grants(c).role(TRAY), c == Component::Tray);
        }
    }
    #[test]
    fn charge_a_whole_resize_and_channel_capacity_before_bind() {
        let p = Limits::fixture();
        assert_eq!(p.admit(0), Ok(()));
        assert_eq!(p.admit(1), Ok(()));
        assert_eq!(p.admit(2), Err(NO_SPACE));
        assert_eq!(p.admit(usize::MAX), Err(NO_SPACE));
        let short = Limits {
            kernel: CREATOR_PER_ROOT * 3 + SERVICE_KERNEL - 1,
            ..p
        };
        assert_eq!(short.admit(1), Err(NO_SPACE));
        let short = Limits {
            pages: SEAT + 3 * IMAGE + 4 * AUX + SHELL_PAGES + SERVICE_PAGES + SHEET_PAGES - 1,
            ..p
        };
        assert_eq!(short.admit(1), Err(NO_SPACE));
    }
    #[test]
    fn smaller_seat_preserves_both_families_and_replacement_credits() {
        for (used, needed) in [(2000, 13344), (2250, 13594), (4500, 15844)] {
            let limits = Limits::fixture().with_seat(used).unwrap();
            let expanded = Limits::desktop().with_seat(used).unwrap();
            assert_eq!(expanded.admit(5), Ok(()));
            assert_eq!(expanded.admit(6), Err(NO_SPACE));
            assert_eq!(expanded.pages, 27_000 - SEAT + used);
            assert_eq!(expanded.with_seat(SEAT).unwrap().pages, 27_000);
            assert_eq!(limits.pages, needed);
            assert_eq!(limits.admit(1), Ok(()));
            assert_eq!(limits.admit(2), Err(NO_SPACE));
        }
        for invalid in [0, SEAT + 1, u64::MAX] {
            assert!(Limits::fixture().with_seat(invalid).is_err());
        }
    }
    #[test]
    fn two_children_can_progress_while_a_full_root_is_copying() {
        let pool = Copies::new(Limits::fixture());
        let other = pool.clone();
        let root = pool.reserve(IMAGE).unwrap();
        let a = other.reserve(AUX).unwrap();
        let b = other.reserve(AUX).unwrap();
        assert!(other.reserve(1).is_err());
        drop(root);
        let next = other.reserve(IMAGE).unwrap();
        drop((a, b, next));
        assert!(pool.available(IMAGE + 2 * AUX));
    }
    #[test]
    fn image_constraints_match_the_deployed_fixture() {
        let p = Limits::fixture();
        let limit = format!(
            "kernel_bytes:{}M frames:{} processes:1",
            p.kernel >> 20,
            p.pages
        );
        for conf in [
            include_str!("../../../user/testconf/desktop-window.conf"),
            include_str!("../../../user/testconf/desktop-login.conf"),
            include_str!("../../../user/testconf/desktop-terminal.conf"),
        ] {
            let service = conf.split_once("[service windowd]").unwrap().1;
            assert!(service.split('[').next().unwrap().contains(&limit));
        }
        const {
            assert!(5 * (IMAGE + AUX) * 4096 < 48 << 20);
            assert!(5 * (IMAGE + AUX) * 4096 * 2 < 128 << 20);
        }
    }
}
