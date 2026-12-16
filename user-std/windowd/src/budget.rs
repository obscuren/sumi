//! Admission is deliberately conservative on the disposable 512 MiB image.
//! Charge three kernel-created channels per client. Each peer can fill
//! the direction into the creator, including transferred handle metadata.
//! The reply direction is bounded by the 12-entry outbox and the protocol.
use sumi_proto::{NO_SPACE, Status};
const SEAT: u64 = crate::MAX_PAGES * sumi_proto::window::seat::SLOTS as u64;
const IMAGE: u64 =
    (sumi_proto::window::MAX_WIDTH as u64 * sumi_proto::window::MAX_HEIGHT as u64 * 4)
        .div_ceil(4096);
const AUX: u64 = (480u64 * 300 * 4).div_ceil(4096);
// Service, embedded font data, lazily rasterised title glyphs and at most
// four clipped title planes. The retained image and copy pool are separate.
const SERVICE_PAGES: u64 = 1372;
const SERVICE_KERNEL: u64 = 4 << 20;
const CREATOR_PER_APP: u64 =
    3 * (sumi_abi::CHANNEL_QUEUE_MAX as u64 * sumi_abi::MSG_MAX_BYTES as u64) + (3 << 20);
pub const CLIENTS: usize = 2;
use crate::{observe::Grants, state::Geometry};
use sumi_proto::window::{admission::Component, desktop::*};
pub const SLOTS: usize = CLIENTS + Component::ALL.len();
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
        Component::Panel if (16..=96).contains(&ch) && ch <= h.saturating_sub(132) => PANEL,
        Component::Panel => return Err(NO_SPACE),
        Component::Tray if cw >= 160 && (16..=96).contains(&ch) => TRAY,
        Component::Tray => return Err(NO_SPACE),
        _ => OVERLAY,
    };
    g.content = sumi_proto::screen::Rect {
        x: (w - cw) / 2,
        y: if matches!(c, Component::Panel | Component::Tray) {
            h - ch
        } else {
            (h - ch) / 2
        },
        w: cw,
        h: ch,
    };
    check(c, g)?;
    Ok(g)
}
pub struct Limits {
    seat: u64,
    pub pages: u64,
    pub kernel: u64,
}
impl Limits {
    /// Compute admission against the measured quota charge. A smaller
    /// seat never increases the number of admitted families or copies.
    pub fn for_seat(seat: u64) -> Result<Self, Status> {
        if !(1..=SEAT).contains(&seat) {
            return Err(NO_SPACE);
        }
        Ok(Self {
            seat,
            pages: seat
                + SHELL_PAGES
                + SERVICE_PAGES
                + CLIENTS as u64 * (IMAGE + AUX)
                + IMAGE
                + 2 * AUX,
            kernel: 34 << 20,
        })
    }
    #[cfg(test)]
    fn desktop() -> Self {
        Self::for_seat(SEAT).unwrap()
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
        self.admit(CLIENTS - 1)
    }
    pub fn admit(&self, live: usize) -> Result<(), Status> {
        if live >= CLIENTS {
            return Err(NO_SPACE);
        }
        let total = live as u64 + 1;
        if self.seat + SHELL_PAGES + SERVICE_PAGES + total * (IMAGE + AUX) + IMAGE + 2 * AUX
            > self.pages
            || SERVICE_KERNEL + total * CREATOR_PER_APP > self.kernel
        {
            return Err(NO_SPACE);
        }
        Ok(())
    }
}

/// Per-client retained roots and children are charged at admission.
/// Candidate buffers share the remaining credits across all endpoints.
/// The last copy releases its credits even on abort, resize or peer death.
#[derive(Clone, Default)]
pub struct Copies(std::rc::Rc<std::cell::Cell<u64>>);
pub struct Credit(Copies, u64);
impl Copies {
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
    fn four_distinct_components_fit_with_two_maximum_families() {
        let limits = Limits::desktop();
        let mut live = vec![None, None];
        for c in Component::ALL {
            assert_eq!(limits.component(live.iter().copied(), c), Ok(()));
            live.push(Some(c));
            assert_eq!(limits.component(live.iter().copied(), c), Err(NO_SPACE));
        }
        assert_eq!(live.len(), SLOTS);
        assert_eq!(
            Component::ALL.into_iter().map(pages).sum::<u64>() + crate::family::PANEL_POPUP_PAGES,
            SHELL_PAGES
        );
        assert_eq!(SLOTS + CLIENTS + 1, crate::layers::CAPACITY);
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
        let p = Limits::desktop();
        assert_eq!(p.admit(0), Ok(()));
        assert_eq!(p.admit(1), Ok(()));
        assert_eq!(p.admit(2), Err(NO_SPACE));
        assert_eq!(p.admit(usize::MAX), Err(NO_SPACE));
        let short = Limits {
            kernel: CREATOR_PER_APP * 2 + SERVICE_KERNEL - 1,
            ..p
        };
        assert_eq!(short.admit(1), Err(NO_SPACE));
        let short = Limits {
            pages: SEAT + 3 * IMAGE + 4 * AUX + SHELL_PAGES + SERVICE_PAGES - 1,
            ..p
        };
        assert_eq!(short.admit(1), Err(NO_SPACE));
    }
    #[test]
    fn smaller_seat_preserves_both_families_and_replacement_credits() {
        for (used, needed) in [(2000, 11070), (2250, 11320), (4500, 13570)] {
            let limits = Limits::for_seat(used).unwrap();
            assert_eq!(limits.pages, needed);
            assert_eq!(limits.admit(1), Ok(()));
            assert_eq!(limits.admit(2), Err(NO_SPACE));
        }
        for invalid in [0, SEAT + 1, u64::MAX] {
            assert!(Limits::for_seat(invalid).is_err());
        }
    }
    #[test]
    fn two_children_can_progress_while_a_full_root_is_copying() {
        let pool = Copies::default();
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
        let p = Limits::desktop();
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
