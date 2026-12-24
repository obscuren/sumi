//! No output ends the terminal, also while its view shows older lines and the mouse
//! selects in them. `consoled` has the same test for the text consoles.
use super::*;

#[path = "../../../consoled/tests/any_output/mod.rs"]
mod any_output;
use any_output::AnyOutput;

struct Walk {
    p: Pane,
    t: Bounded,
    any: AnyOutput,
    log: Vec<String>,
}
impl Walk {
    fn new(seed: u64) -> Self {
        let (p, mut t) = Pane::new(200, 120).unwrap();
        t.set_history(6);
        Self {
            p,
            t,
            any: AnyOutput::new(seed),
            log: Vec::new(),
        }
    }
    fn size(&mut self) {
        let (w, h) = self.p.cell_size();
        let w = 2 * PADDING + (2 + self.any.any(9) as u32) * w;
        let h = 2 * PADDING + (1 + self.any.any(8) as u32) * h;
        self.p.resize(&mut self.t, w, h).unwrap();
        let lines = self.any.any(9);
        self.t.set_history(lines)
    }
    fn input(&mut self) {
        let (w, h) = self.p.dimensions();
        // Some are outside the window.
        let mut place = |side: u32| self.any.any(side as usize + 20) as i32 - 10;
        let position = Some((place(w), place(h)));
        let event = |kind, code, value| LocalInput {
            kind,
            value,
            position,
            ..key(code, 0)
        };
        let event = match self.any.any(8) {
            0 => event(BUTTON, 1, 1),
            1 => event(BUTTON, 1, 0),
            2 | 3 => event(MOTION, 0, 1),
            4 | 5 => event(MOTION, SCROLL, self.any.any(5) as i32 - 3),
            6 => key([0x4b, 0x4e][self.any.any(2)], mods::SHIFT),
            _ => key(4, 0),
        };
        self.p.input(&mut self.t, &mut Jobs::new(), &[event], &[]);
    }
    fn step(&mut self) {
        let what = self.any.any(16);
        self.log.push(format!("step {what}"));
        match what {
            0 => self.size(),
            1..=5 => self.input(),
            6 if self.any.any(4) == 0 => self.t.reset(),
            _ => {
                let output = self.any.next(self.t.rows());
                self.log.push(format!("{output:?}"));
                self.t.feed(output.as_bytes())
            }
        }
        self.t.take_replies();
        self.p.selected(&self.t);
        if self.any.any(2) == 0 {
            picture(&mut self.p, &mut self.t)
        }
        if self.any.any(16) == 0 && self.p.needs_frame(&mut self.t) {
            let (w, h) = self.p.dimensions();
            let mut px = vec![0; (w * h) as usize];
            self.p.paint(&self.t, &mut px).unwrap();
            self.p.committed()
        }
        for row in 0..self.t.rows() {
            letters(&self.t, row);
        }
        let (offset, history) = (self.t.display_offset(), self.t.history());
        assert!(offset <= history, "{offset} lines back in {history}");
    }
}
impl Drop for Walk {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("{:#?}", &self.log[self.log.len().saturating_sub(12)..])
        }
    }
}
#[test]
fn no_output_ends_the_terminal_scrolled_back() {
    let mut back = 0;
    for seed in 0..60 {
        let mut w = Walk::new(seed);
        for _ in 0..400 {
            w.step();
            back += u32::from(w.t.display_offset() > 0);
        }
    }
    assert!(back > 3000, "scrolled back only {back} times");
}
