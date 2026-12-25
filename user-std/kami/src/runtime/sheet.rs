//! The window of the app that the desktop starts by itself, before anybody asks for it. It has the place
//! of the sheet at the top of the desktop, closed. It draws once there, so that it can show at once
//! later, and until then the desktop does not take it for ready. The first time that the person asks
//! for the app it becomes a window like any other.
use super::{Result, draw::Screen};
use sumi_proto::window::desktop::sheet::{CLOSED, LEAST, WINDOW};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Sheet {
    /// An ordinary window, as that of every other app.
    #[default]
    Window,
    /// It has to close before its first picture, or that would show.
    Closing,
    Drawing,
    Closed,
    /// The person has asked for it.
    Opening,
}
impl Sheet {
    /// `place`: `appd` has given this program the place of the sheet.
    pub(super) fn new(place: bool) -> Self {
        if place { Self::Closing } else { Self::Window }
    }
    /// Whether the desktop hears that the app is ready at its first size, and not at its first picture.
    pub(super) fn ready_at_once(self) -> bool {
        self == Self::Window
    }
    /// Asks for what is due, and says whether the app may draw. What is refused for a while is asked
    /// again in the next turn, like all that `draw` asks for.
    pub(super) fn turn(&mut self, w: &mut impl Screen) -> Result<bool> {
        match self {
            Self::Closing if w.sheet(CLOSED, LEAST)? => *self = Self::Drawing,
            Self::Opening if w.sheet(WINDOW, 0)? => *self = Self::Window,
            _ => {}
        }
        Ok(*self != Self::Closing)
    }
    /// A picture was taken. Whether it is the one that makes the app ready.
    pub(super) fn drawn(&mut self) -> bool {
        let first = *self == Self::Drawing;
        if first {
            *self = Self::Closed;
        }
        first
    }
    /// The person wants to see the app.
    pub(super) fn asked(&mut self) {
        if *self == Self::Closed {
            *self = Self::Opening;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Takes what it is asked, unless it `refuses` for a while.
    #[derive(Default)]
    struct Desktop {
        refuses: bool,
        asked: Vec<(u32, u32)>,
    }
    impl Screen for Desktop {
        fn input_supported(&self) -> bool {
            true
        }
        fn set_text_input(&mut self) -> Result<bool> {
            unreachable!()
        }
        fn set_title(&mut self, _: &str) -> Result<bool> {
            unreachable!()
        }
        fn prepare_single(&mut self, _: u64) -> Result<bool> {
            unreachable!()
        }
        fn show(&mut self, _: impl FnOnce(&mut [u32]) -> Result<()>) -> Result<bool> {
            unreachable!()
        }
        fn sheet(&mut self, position: u32, height: u32) -> Result<bool> {
            self.asked.push((position, height));
            Ok(!self.refuses)
        }
    }

    #[test]
    fn it_is_closed_before_its_first_picture_and_ready_after_it() {
        let mut w = Desktop {
            refuses: true,
            ..Default::default()
        };
        let mut sheet = Sheet::new(true);
        assert!(!sheet.ready_at_once());
        for _ in 0..3 {
            assert!(!sheet.turn(&mut w).unwrap());
            // No picture is on its way, so none can make it ready.
            assert!(!sheet.drawn());
        }
        w.refuses = false;
        assert!(sheet.turn(&mut w).unwrap());
        assert_eq!(w.asked, [(CLOSED, LEAST); 4]);
        assert!(sheet.turn(&mut w).unwrap());
        assert!(sheet.drawn() && !sheet.drawn());
        assert!(sheet.turn(&mut w).unwrap());
        assert_eq!(w.asked.len(), 4);
    }

    #[test]
    fn it_opens_only_when_it_is_asked_for() {
        let mut w = Desktop::default();
        let mut sheet = Sheet::new(true);
        sheet.turn(&mut w).unwrap();
        // Not before it is ready: the desktop asks nobody earlier.
        sheet.asked();
        assert_eq!(sheet, Sheet::Drawing);
        sheet.drawn();
        w.asked.clear();
        sheet.turn(&mut w).unwrap();
        assert_eq!(w.asked, []);
        sheet.asked();
        w.refuses = true;
        assert!(sheet.turn(&mut w).unwrap());
        w.refuses = false;
        assert!(sheet.turn(&mut w).unwrap());
        assert_eq!(w.asked, [(WINDOW, 0); 2]);
        // From now on it is a window like others, and is not asked for again.
        for _ in 0..2 {
            sheet.asked();
            sheet.turn(&mut w).unwrap();
        }
        assert_eq!((sheet, w.asked.len()), (Sheet::Window, 2));
    }

    #[test]
    fn an_ordinary_app_never_asks_for_it() {
        let mut w = Desktop::default();
        let mut sheet = Sheet::new(false);
        assert!(sheet.ready_at_once());
        for _ in 0..2 {
            assert!(sheet.turn(&mut w).unwrap() && !sheet.drawn());
            sheet.asked();
        }
        assert_eq!(w.asked, []);
    }

    /// The loop builds only for Sumi, so this reads its text.
    #[test]
    fn the_loop_asks_before_it_draws_and_before_it_answers() {
        let code: String = include_str!("../runtime.rs").split_whitespace().collect();
        let at = |text: &str| {
            assert_eq!(code.matches(text).count(), 1, "{text}");
            code.find(text).unwrap()
        };
        let may = at("Some(b)=>b.sheet.turn(w)");
        assert!(may < at("draw::draw(w,"));
        let asked = at("ifwork.intent==Intent::Reopen{self.sheet.asked();self.sheet.turn(w)?;}");
        assert!(asked < at("self.connection.complete(work.request,answer)?;"));
        at("&&broker.sheet.drawn(){broker.register(&app)?;}");
        at("sheet:sheet::Sheet::new(std::env::var_os(\"SUMI_SHEET\").is_some())");
    }
}
