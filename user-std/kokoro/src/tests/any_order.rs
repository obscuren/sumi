//! Whatever the person does, and in whatever order the answers come: what holds always.

use super::*;

/// Numbers that look random and are the same in every run.
pub struct Dice(pub u64);

impl Dice {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (self.0 >> 33) as usize % n
    }
}

type Seen = (Vec<String>, String, Option<Model>);

fn seen(kokoro: &Kokoro) -> Seen {
    let place = kokoro.place().cloned();
    (kokoro.labels().to_vec(), kokoro.going().into(), place)
}

/// Something on the desk changes, or it is as at the start again.
pub fn change(desk: &mut Desk, dice: &mut Dice) {
    match dice.below(11) {
        0 => desk.set(1, Ok(Inside::orders(&[dice.below(3) as u64]))),
        1 => desk.set(2, Ok(Inside::text("other"))),
        2 => desk.set(1, Err(ReadError::Gone)),
        3 => desk.set(1, Err(ReadError::NotNow)),
        4 => desk.rows = Err([ReadError::NotNow, ReadError::Denied][dice.below(2)]),
        5 => {
            let place = Place::Another(["A", "B"][dice.below(2)].into());
            let mac = model("mac", place);
            desk.models = Ok(listing(match dice.below(2) {
                0 => mac,
                _ => another_server(&mac),
            }));
        }
        6 => desk.models = Err(Error::NoService),
        8 => desk.set(1, Err(ReadError::Busy)),
        // Nothing tells the person that it is another window.
        10 if desk.rows.is_ok() => twin(desk, 1 + dice.below(2)),
        7 if desk.rows.is_ok() => desk.rows().swap(0, 1),
        _ => {
            let fresh = Desk::new();
            (desk.rows, desk.inside, desk.models) = (fresh.rows, fresh.inside, fresh.models);
        }
    }
}

/// This window closes, and another one with the same name and the same content opens.
pub fn twin(desk: &mut Desk, at: usize) {
    let row = &mut desk.rows()[at];
    let old = row.window;
    row.window += 10;
    let new = row.window;
    let its = desk.inside.iter().find(|its| its.0 == old).unwrap();
    let its = (new, its.1.clone());
    desk.inside.push(its);
}

fn walk(seed: u64) -> usize {
    let mut dice = Dice(seed);
    let mut desk = Desk::new();
    let mut acts: Vec<Act> = desk.kokoro.front();
    // The question that runs, and what the person saw when they pressed Enter.
    let mut runs: Option<Question> = None;
    let mut entered: Option<(String, Seen)> = None;
    let mut old: Vec<Ticket> = Vec::new();
    let mut asked = 0;
    // The model that stood there last. A new one is `unread` from when it stands there until an Enter.
    let mut stood: Option<Model> = None;
    let mut unread = false;
    // What the notice said at the last Enter, and where the last question went.
    let mut notice = String::new();
    let mut last: Option<Model> = None;
    for step in 0..400 {
        // At the end nothing new begins, and all that is open is answered.
        let ending = step >= 300;
        let new = match if ending { 9 } else { dice.below(16) } {
            0 => {
                desk.kokoro
                    .typed(["One?", "Two?", "Th\u{e0041}ree?"][dice.below(3)]);
                vec![]
            }
            1..=3 => {
                let before = (desk.kokoro.words().to_owned(), seen(&desk.kokoro));
                let said = desk.kokoro.notice();
                let new = desk.kokoro.enter();
                if !new.is_empty() {
                    entered = Some(before);
                    notice = said;
                    unread = false;
                }
                new
            }
            4 => desk.kokoro.front(),
            5 => {
                desk.kokoro.remove(dice.below(3));
                vec![]
            }
            6 => {
                let window = 1 + dice.below(3) as u64;
                desk.kokoro.whole(window, dice.below(3) > 0)
            }
            7 if dice.below(4) == 0 => {
                last = None;
                desk.kokoro.new_conversation()
            }
            7 => {
                desk.kokoro.stop();
                vec![]
            }
            8 => {
                change(&mut desk, &mut dice);
                vec![]
            }
            _ if !acts.is_empty() => {
                let act = acts.swap_remove(dice.below(acts.len()));
                let ticket = match &act {
                    Act::ListWindows(t) | Act::Read(t, _) | Act::ListModels(t) => *t,
                    Act::Run { .. } | Act::Ask { .. } => unreachable!(),
                };
                old.push(ticket);
                desk.answer(act)
            }
            _ => match (&runs, dice.below(4)) {
                (Some(question), what) => {
                    let piece = match what {
                        0 => text("Yes. "),
                        1 => Ok(Piece::Thinking),
                        2 => END,
                        _ => Err([Error::Gone, Error::PlaceChanged][dice.below(2)].clone()),
                    };
                    desk.kokoro.piece(question.ticket, piece)
                }
                (None, _) if !old.is_empty() => {
                    // One that was answered already.
                    let ticket = old[dice.below(old.len())];
                    let rows = desk.rows.clone();
                    let mut new = desk.kokoro.windows(ticket, rows);
                    new.extend(desk.kokoro.models(ticket, Err(Error::Gone)));
                    assert!(new.is_empty());
                    new
                }
                _ => vec![],
            },
        };
        if let Some(model) = desk.kokoro.place() {
            // The first of all is no new one.
            unread |= stood.as_ref().is_some_and(|stood| stood != model);
            stood = Some(model.clone());
        }
        assert!(!unread || desk.kokoro.notice().starts_with(PLACE));
        for act in new {
            let Act::Ask {
                ticket,
                to,
                conversation,
                stop,
            } = act
            else {
                acts.push(act);
                continue;
            };
            asked += 1;
            // One question for one Enter, and exactly with what the person saw then and sees now.
            let (words, saw) = entered.take().expect("nobody pressed Enter");
            assert_eq!(seen(&desk.kokoro), saw);
            let (_, going, place) = saw;
            assert_eq!(place, Some(to.clone()));
            assert!(!unread);
            let words = words.replace('\u{e0041}', "");
            let mut all = alone(&going, &words);
            let (_, earlier) = desk.kokoro.turns().split_last().unwrap();
            let earlier = earlier.iter().filter(|turn| turn.goes).flat_map(|turn| {
                [
                    (Who::User, question(&turn.question)),
                    (Who::Assistant, turn.answer.clone()),
                ]
            });
            let earlier: Vec<_> = earlier.collect();
            if !earlier.is_empty() && last.as_ref() != Some(&to) {
                let told = "The earlier part of this conversation will go to another computer";
                let Place::Another(name) = &to.place else {
                    unreachable!()
                };
                assert!(notice.contains(&format!("{told} ({name}) too.")));
            }
            last = Some(to.clone());
            all.splice(1..1, earlier);
            assert_eq!(turns(&conversation), all);
            runs = Some(Question {
                ticket,
                to,
                conversation,
                stop,
            });
        }
        // An answer that nobody waits for is stopped, and only then.
        let waits = matches!(
            desk.kokoro.doing(),
            Doing::Waiting | Doing::Thinking | Doing::Answering
        );
        if let Some(question) = &runs {
            assert_eq!(question.stop.stopped(), !waits);
        }
        if !waits {
            runs = None;
        }
    }
    // Everything has its answer, so Kokoro waits for nothing.
    assert!(acts.is_empty());
    assert_eq!(desk.kokoro.doing(), Doing::Nothing);
    asked
}

#[test]
fn whatever_comes_only_what_was_seen_goes_and_nothing_hangs() {
    let asked: usize = (1..=1000).map(walk).sum();
    // Else it shows nothing.
    assert!(asked > 1000, "{asked}");
}

/// Kokoro opens, closes and loses the front at any time, and while it is not in front each look is refused, as
/// `appd` does it. A lock is the same. Says how often the person read of a refusal that Kokoro heard in front.
fn walk_of_refusals(seed: u64) -> usize {
    let mut dice = Dice(seed);
    let mut desk = (0..40).fold(Desk::new(), |desk, at| {
        desk.answers(vec![match at % 3 {
            0 => Err(Error::PlaceChanged),
            1 => Err(Error::Gone),
            _ => END,
        }])
    });
    // What is under way, and in which look it began.
    let mut acts: Vec<(usize, Act)> = Vec::new();
    let mut look = 0;
    let (mut in_front, mut closed) = (false, true);
    // Since it opened: the list was refused in front, and a window.
    let mut heard = [false; 2];
    let mut told = 0;
    for step in 0..300 {
        let new = match dice.below(12) {
            0 | 1 => {
                (in_front, closed) = (true, false);
                desk.kokoro.front()
            }
            2 | 3 => {
                (in_front, closed) = (false, true);
                heard = [false; 2];
                desk.kokoro.put_away(dice.below(2) == 0);
                Vec::new()
            }
            4 => {
                in_front = false;
                desk.kokoro.behind();
                Vec::new()
            }
            5 if in_front => {
                desk.kokoro.typed("Which?");
                desk.kokoro.enter()
            }
            6 if !closed => {
                let labels = desk.kokoro.labels().len();
                match dice.below(3) {
                    0 if labels > 0 => desk.kokoro.remove(dice.below(labels)),
                    1 => desk.kokoro.stop(),
                    _ => {}
                }
                Vec::new()
            }
            7 if !closed => desk.kokoro.whole(1 + dice.below(2) as u64, true),
            8 => {
                change(&mut desk, &mut dice);
                Vec::new()
            }
            _ if acts.is_empty() => Vec::new(),
            _ => {
                let (its, act) = acts.remove(dice.below(acts.len()));
                let refused = !in_front || dice.below(4) == 0;
                let its_kind = match act {
                    Act::ListWindows(_) => Some(0),
                    Act::Read(..) => Some(1),
                    _ => None,
                };
                let was = (desk.rows.clone(), desk.inside.clone());
                if refused && its_kind.is_some() {
                    desk.rows = Err(ReadError::NotNow);
                    let all = desk.inside.iter_mut();
                    all.for_each(|(_, inside)| *inside = Err(ReadError::NotNow));
                }
                let not_now = match &act {
                    Act::ListWindows(_) => matches!(desk.rows, Err(ReadError::NotNow)),
                    Act::Read(_, row) => {
                        let mut all = desk.inside.iter();
                        let its = all.find(|its| its.0 == row.window);
                        matches!(its, Some((_, Err(ReadError::NotNow))))
                    }
                    _ => false,
                };
                if let Some(kind) = its_kind.filter(|_| not_now && in_front && its == look) {
                    heard[kind] = true;
                }
                let more = desk.answer(act);
                (desk.rows, desk.inside) = was;
                // What follows from it belongs to the same look, but for a list, which begins one.
                let begins = more.iter().any(|act| matches!(act, Act::ListWindows(_)));
                if !begins {
                    acts.extend(more.into_iter().map(|act| (its, act)));
                    Vec::new()
                } else {
                    more
                }
            }
        };
        if !new.is_empty() {
            look += 1;
            acts.extend(new.into_iter().map(|act| (look, act)));
        }
        let notice = desk.kokoro.notice();
        for (says, heard) in ["cannot look at the windows now", "cannot see"]
            .into_iter()
            .zip(heard)
        {
            let shown = notice.contains(says) && !notice.contains("cannot see inside");
            assert!(heard || !shown, "{seed}, {step}: {notice}");
            told += usize::from(shown);
        }
    }
    told
}

/// Only what Kokoro heard while it was in front, and since it opened, is said.
#[test]
fn no_refusal_is_told_at_a_later_opening() {
    let seeds = std::env::var("KOKORO_SEEDS").map_or(200, |seeds| seeds.parse().unwrap());
    let told: usize = (0..10 * seeds).map(walk_of_refusals).sum();
    assert!(told > 100, "{told}");
}
