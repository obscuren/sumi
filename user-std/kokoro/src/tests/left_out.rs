//! What the person took out, held by one rule over many random walks: a label is gone after its ×, and what
//! was taken out is in no request until the choice begins anew.

use std::collections::BTreeSet;

use sumi_ai::Entry;

use super::any_order::Dice;
use super::tools::{call, with_tools};
use super::*;

/// A person with a few windows, and what they expect.
struct Walk {
    dice: Dice,
    desk: Desk,
    tools: bool,
    /// The number of the last window that opened.
    opened: u64,
    /// The window that the choice is for: the one that was in front last.
    front: Option<u64>,
    out: BTreeSet<u64>,
    /// The names went with one ×, so a window that opens later is out too.
    later: bool,
    /// The one in front at that ×, with a label of its own. It was not among the names.
    spared: Option<u64>,
    /// How often something was out when a question went.
    proofs: usize,
}

fn title(window: u64) -> String {
    format!("page {window}.")
}

/// All that the model gets of it.
fn turns_of(conversation: &Conversation) -> String {
    let texts = conversation.entries().map(|entry| match entry {
        Entry::Said(_, text) | Entry::Result(_, text) => text,
        Entry::Calls(_) => "",
    });
    texts.collect()
}

impl Walk {
    fn new(seed: u64) -> Walk {
        let mut walk = Walk {
            dice: Dice(seed),
            desk: Desk::new(),
            tools: seed.is_multiple_of(2),
            opened: 0,
            front: None,
            out: BTreeSet::new(),
            later: false,
            spared: None,
            proofs: 0,
        };
        walk.desk.rows().clear();
        for _ in 0..1 + walk.dice.below(4) {
            walk.opens();
        }
        walk.looks();
        walk
    }

    /// It is behind the others, on this desktop or on another one.
    fn opens(&mut self) {
        self.opened += 1;
        let mut row = row(self.opened, "Edit", &title(self.opened));
        row.here = self.dice.below(3) > 0;
        self.desk.rows().push(row);
        let inside = Inside::text(&format!("text of {}", title(self.opened)));
        self.desk.inside.push((self.opened, Ok(inside)));
        if self.later {
            self.out.insert(self.opened);
        }
    }

    fn any(&mut self) -> Option<usize> {
        let many = self.desk.rows().len();
        (many > 0).then(|| self.dice.below(many))
    }

    fn begins_anew(&mut self) {
        self.out.clear();
        self.later = false;
    }

    /// Kokoro comes to the front and looks.
    fn looks(&mut self) {
        self.desk.models = Ok(match self.tools {
            true => with_tools(vec![mac()]),
            false => listing(mac()),
        });
        self.notes_front();
        self.desk.front();
    }

    /// A window that is only minimised can come back. One that is closed cannot.
    fn notes_front(&mut self) {
        let rows = self.desk.rows();
        let now = rows.iter().find(|row| row.here && !row.minimized);
        let now = now.map(|row| row.window);
        let is_open = |its: u64| rows.iter().any(|row| row.window == its);
        let can_come_back = self.front.is_some_and(is_open);
        if self.front != now && (now.is_some() || !can_come_back) {
            self.front = now;
            self.begins_anew();
        }
    }

    /// The windows that this label stands for.
    fn stands_for(&self, label: usize) -> Vec<u64> {
        let part = self.desk.kokoro.parts()[label];
        let how = match part {
            Part::Window((_, window)) => return vec![window],
            Part::Names if self.tools => Goes::Whole,
            Part::Names => Goes::Name,
        };
        let others = self.desk.kokoro.others().into_iter();
        let its = others.filter(|other| other.goes == how);
        its.map(|other| other.window).collect()
    }

    fn takes_out(&mut self) {
        let many = self.desk.kokoro.labels().len();
        if many == 0 {
            return;
        }
        let label = self.dice.below(many);
        let part = self.desk.kokoro.parts()[label];
        self.out.extend(self.stands_for(label));
        if part == Part::Names {
            let rows = self.desk.rows.as_ref().unwrap();
            let front = rows.iter().find(|row| row.here && !row.minimized);
            // What went with an earlier × is not spared by a later one.
            let was = !self.later || self.spared.is_some();
            let spares = !self.tools && was;
            self.spared = front.map(|row| row.window).filter(|_| spares);
            self.later = true;
        }
        self.desk.kokoro.remove(label);
        let left = self.desk.kokoro.parts();
        assert!(!left.contains(&part), "{:?}", self.desk.kokoro.labels());
        assert_eq!(left.len(), many - 1);
    }

    /// A box as it stands there. The one in front has none for a model without tools, but its label.
    fn presses_a_box(&mut self) {
        let others = self.desk.kokoro.others();
        if others.is_empty() {
            return;
        }
        let other = &others[self.dice.below(others.len())];
        let yes = other.goes != Goes::Whole;
        let window = other.window;
        self.desk.whole(window, yes);
        if yes {
            self.out.remove(&window);
        } else if self.tools || self.later && self.spared != Some(window) {
            // Else its name goes along again.
            self.out.insert(window);
        }
    }

    fn asks(&mut self) {
        // The first Enter can find that something is new, and the second one is for that.
        for _ in 0..3 {
            let mut fake = Fake::new().with_tools();
            if self.tools {
                fake = fake.answers(vec![call("windows"), END]);
            }
            self.desk.fake = fake.answers(vec![text("I see."), END]);
            self.notes_front();
            self.desk.ask("What is it?");
            if !self.desk.fake.asked().is_empty() {
                break;
            }
        }
        let asked = self.desk.fake.asked();
        assert_eq!(asked.len(), 1 + usize::from(self.tools));
        self.proofs += usize::from(!self.out.is_empty());
        // What can go does, or this shows nothing.
        let named = self.desk.kokoro.others().into_iter();
        let mut named = named.filter(|other| other.goes != Goes::Nothing);
        let last = turns_of(asked.last().unwrap());
        assert!(named.all(|other| last.contains(&title(other.window))));
        for conversation in &asked {
            let sent = turns_of(conversation);
            for window in &self.out {
                assert!(!sent.contains(&title(*window)), "{window}: {sent}");
            }
        }
    }

    fn step(&mut self) {
        match self.dice.below(12) {
            0..=2 => self.takes_out(),
            3 | 4 => self.presses_a_box(),
            5 => {
                self.tools = !self.tools;
                self.looks();
            }
            6 | 7 => {
                if let Some(at) = self.any() {
                    let row = &mut self.desk.rows()[at];
                    row.minimized = !row.minimized;
                }
                self.looks();
            }
            8 => {
                if let Some(at) = self.any() {
                    let row = self.desk.rows().remove(at);
                    self.out.remove(&row.window);
                }
                self.looks();
            }
            9 => {
                match self.any() {
                    Some(at) if self.dice.below(2) == 0 => self.desk.rows().swap(0, at),
                    _ => self.opens(),
                }
                self.looks();
            }
            10 if self.dice.below(3) == 0 => {
                // Nothing was in front for the new choice yet.
                self.front = None;
                self.notes_front();
                self.begins_anew();
                let acts = self.desk.kokoro.new_conversation();
                self.desk.run(acts);
            }
            _ => self.asks(),
        }
    }
}

#[test]
fn what_was_taken_out_stays_out_until_the_choice_begins_anew() {
    let mut proofs = 0;
    let mut wrong = Vec::new();
    for seed in 1..=3_000 {
        let walk = std::panic::catch_unwind(|| {
            let mut walk = Walk::new(seed);
            for _ in 0..40 {
                walk.step();
            }
            walk.asks();
            walk.proofs
        });
        match walk {
            Ok(its) => proofs += its,
            Err(_) => wrong.push(seed),
        }
    }
    let first = &wrong[..wrong.len().min(5)];
    assert!(wrong.is_empty(), "{} walks, such as {first:?}", wrong.len());
    // Else it shows nothing.
    assert!(proofs > 3_000, "{proofs}");
}
