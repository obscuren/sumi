//! Asks one question and prints the answer as it comes.
//!
//! `cargo run --manifest-path frameworks/Cargo.toml -p sumi-ai --example one_question`
//!
//! The answer is scripted, so this runs on any system. With `sumi_ai::Service` in place of the
//! `Fake`, the same `ask` asks the administrator's model on Sumi.

use std::io::{self, Write};

use sumi_ai::fake::Fake;
use sumi_ai::{Conversation, Error, Models, Piece, Stop, To};

fn ask(models: &impl Models, question: &str) -> Result<(), Box<dyn std::error::Error>> {
    // A question can leave this computer, so say where it goes.
    let list = models.list()?;
    let default = list.models.iter().find(|model| model.default);
    let model = default.ok_or(Error::NoModel)?;
    println!("Asking {} on {}.", model.name, model.place);

    let mut conversation = Conversation::default();
    conversation.system("Answer in one sentence.");
    conversation.user(question);

    let mut stdout = io::stdout();
    // `Announced`: if the model has just moved, the question goes nowhere. A program with a window
    // keeps a clone of the `Stop` for its button.
    for piece in models.ask(To::Announced(model), &conversation, &Stop::new())? {
        match piece? {
            Piece::Text(text) => {
                write!(stdout, "{text}")?;
                stdout.flush()?;
            }
            Piece::End { cut_short } => {
                writeln!(stdout, "{}", if cut_short { " [cut short]" } else { "" })?;
            }
            // `Thinking`, and kinds that a later version adds.
            _ => {}
        }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let models = Fake::new().answers(vec![
        Ok(Piece::Thinking),
        Ok(Piece::Text("The air scatters blue light ".into())),
        Ok(Piece::Text("more than red light.".into())),
        Ok(Piece::End { cut_short: false }),
    ]);
    ask(&models, "Why is the sky blue?")
}
