//! `asktest`: the two things of `sumi-ai` that `ask` has no use for, or cannot be made to do at a
//! chosen moment, for the boot `fude-net` (`xtask/src/net_tools.rs`). It asks as any program does,
//! through `/svc/llm`, and it is in the test images only.
//!
//! - `asktest stop` asks the default model a question that `llmfake` leaves in silence, and prints
//!   what comes. A line on standard input stops it, from another thread than the one that waits for
//!   the answer. A second line ends the program. Until then it is there, so what `llmfake` and `llmd`
//!   log before that is the stop's doing, and not that of a program that ended.
//! - `asktest place` prints the place of the default model, and waits until the administrator's list
//!   has it at another one. Then it asks the model at the place that it printed.
//!
//! What came of it is its last line, `asktest: ` and the words of `sumi-ai`. Exit codes: 0 the
//! question was stopped, or refused for its place; 1 anything else; 2 a bad command line.

use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use sumi_ai::{Conversation, Error, Model, Models, Piece, Service, Stop, To};

/// Asked to be stopped. `llmfake` logs its length, which no other question of the boot has.
const SILENT: &str = "silent until stopped";
/// Asked at a place where the model is not any more. If it comes to `llmfake` all the same, the log
/// has `answered another question`, as for no other question of the boot.
const NOWHERE: &str = "where are you?";
/// How often `place` looks at the list, and how long it waits in between: two minutes, in which
/// somebody types a password.
const LOOKS: usize = 1200;
const PAUSE: Duration = Duration::from_millis(100);

fn main() -> ExitCode {
    let mut print = |line: &str| println!("{line}");
    let args: Vec<String> = std::env::args().skip(1).collect();
    let done = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["stop"] => stop(&Service, line, &mut print),
        ["place"] => {
            let mut looks = 0..LOOKS;
            let wait = || {
                thread::sleep(PAUSE);
                looks.next().is_some()
            };
            place(&Service, wait, &mut print)
        }
        _ => {
            eprintln!("usage: asktest stop|place");
            return ExitCode::from(2);
        }
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            print(&format!("asktest: {why}"));
            ExitCode::FAILURE
        }
    }
}

/// Waits for a line of standard input. Its end is none.
fn line() -> bool {
    std::io::stdin()
        .read_line(&mut String::new())
        .is_ok_and(|n| n > 0)
}

/// `asktest stop`. `line` waits for the person, and gives false if nobody is there.
fn stop(
    models: &impl Models,
    line: impl Fn() -> bool + Send + 'static,
    print: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let stop = Stop::new();
    let answer = models
        .ask(To::Default, &question(SILENT), &stop)
        .map_err(|e| e.to_string())?;
    let person = thread::spawn(move || {
        if line() {
            stop.stop();
            line();
        }
    });
    for piece in answer {
        match piece {
            Ok(Piece::Text(text)) => print(text.trim_end()),
            Ok(Piece::End { .. }) => return Err("the answer ended by itself".into()),
            Err(why @ Error::Stopped) => {
                print(&format!("asktest: {why}"));
                let _ = person.join();
                return Ok(());
            }
            Err(why) => return Err(why.to_string()),
            Ok(_) => {}
        }
    }
    Err("the answer has no end".into())
}

/// `asktest place`. `wait` waits a moment before the next look at the list, and gives false to give
/// up.
fn place(
    models: &impl Models,
    mut wait: impl FnMut() -> bool,
    print: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let default = || -> Result<Option<Model>, String> {
        let list = models.list().map_err(|e| e.to_string())?;
        Ok(list.models.into_iter().find(|model| model.default))
    };
    let told = default()?.ok_or_else(|| Error::NoModel.to_string())?;
    print(&format!(
        "asktest: {} is at {}",
        told.name,
        told.place.name()
    ));
    // While the file is written there may be no model in it.
    while default()?.is_none_or(|now| now.name != told.name || now.place == told.place) {
        if !wait() {
            return Err("the model is still where it was".into());
        }
    }
    match models.ask(To::Announced(&told), &question(NOWHERE), &Stop::new()) {
        Ok(_) => Err("the question was taken".into()),
        Err(why @ Error::PlaceChanged) => {
            print(&format!("asktest: {why}"));
            Ok(())
        }
        Err(why) => Err(why.to_string()),
    }
}

fn question(text: &str) -> Conversation {
    let mut conversation = Conversation::default();
    conversation.user(text);
    conversation
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, TcpListener, TcpStream};
    use std::sync::mpsc::{RecvTimeoutError, channel};

    use sumi_ai::fake::Fake;
    use sumi_ai::{Answer, Listing, Place};

    use super::*;

    /// Long enough for any machine: only a failure takes it.
    const LONG: Duration = Duration::from_secs(60);

    fn text(text: &str) -> sumi_ai::Result<Piece> {
        Ok(Piece::Text(text.into()))
    }

    #[test]
    fn the_first_line_stops_and_the_second_ends() {
        let models = Fake::new().answers_then_waits(vec![Ok(Piece::Thinking), text("wait\n")]);
        let (press, pressed) = channel();
        let (printed, prints) = channel();
        let (ended, end) = channel();
        thread::spawn(move || {
            let line = move || pressed.recv().is_ok();
            let done = stop(&models, line, &mut |line| {
                printed.send(line.to_owned()).unwrap()
            });
            ended.send((done, models.asked())).unwrap();
        });
        assert_eq!(prints.recv_timeout(LONG).unwrap(), "wait");
        // A moment, in which a stop that does not wait for the person would show.
        let moment = Duration::from_millis(100);
        assert_eq!(prints.recv_timeout(moment), Err(RecvTimeoutError::Timeout));
        press.send(()).unwrap();
        let told = prints.recv_timeout(LONG).unwrap();
        assert_eq!(told, "asktest: the question was stopped");
        // It is still there, for as long as nobody says more.
        thread::sleep(Duration::from_millis(100));
        assert!(end.try_recv().is_err());
        press.send(()).unwrap();
        let mut asked = Conversation::default();
        asked.user("silent until stopped");
        assert_eq!(end.recv_timeout(LONG).unwrap(), (Ok(()), vec![asked]));
    }

    /// The boot forbids the line that `llmfake` logs for a question it does not know. That shows
    /// the question for the old place only if it is such a one.
    #[test]
    fn llmfake_does_not_know_the_question_for_the_old_place() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client.set_read_timeout(Some(LONG)).unwrap();
        let (server, _) = listener.accept().unwrap();
        let served = thread::spawn(move || llmfake::serve(server, None));
        let asked = serde_json::json!({
            "stream": true,
            "messages": [{"role": "user", "content": NOWHERE}],
        })
        .to_string();
        let length = asked.len();
        write!(
            client,
            "POST /v1/chat/completions HTTP/1.1\r\nContent-Length: {length}\r\n\r\n{asked}"
        )
        .unwrap();
        client.read_to_end(&mut Vec::new()).unwrap();
        drop(client);
        assert_eq!(served.join().unwrap(), "answered another question");
    }

    #[test]
    fn an_answer_that_ends_by_itself_was_not_stopped() {
        let end = Ok(Piece::End { cut_short: false });
        for (script, told) in [
            (vec![text("wait\n"), end], "the answer ended by itself"),
            (
                vec![text("wait\n"), Err(Error::Gone)],
                "the model service stopped in the middle",
            ),
            (
                vec![Err(Error::Busy)],
                "the model service is busy; try again in a moment",
            ),
        ] {
            let models = Fake::new().answers(script);
            // Nobody is there to stop it.
            assert_eq!(stop(&models, || false, &mut |_| ()), Err(told.into()));
        }
    }

    /// The service of an administrator who moves the model, and for a moment has no list at all.
    struct Moves {
        looks: Cell<usize>,
        /// What the service says to the question.
        says: Error,
        models: Fake,
    }

    const LISTS: [Option<&str>; 5] = [
        Some("The test server"),
        Some("The test server"),
        None,
        Some("he test server"),
        Some("he test server"),
    ];

    impl Models for Moves {
        fn list(&self) -> sumi_ai::Result<Listing> {
            let at = self.looks.replace(self.looks.get() + 1);
            let place = |place: &&str| Place::ThisComputer((*place).into());
            let models = LISTS[at].iter().map(place);
            let models = models.map(|place| Model::new("fake", place, true));
            Ok(Listing {
                models: models.collect(),
                ..Listing::default()
            })
        }

        fn ask(&self, to: To<'_>, c: &Conversation, stop: &Stop) -> sumi_ai::Result<Answer> {
            assert_eq!(self.looks.get(), 4, "asked too soon, or too late");
            let _ = self.models.ask(to, c, stop);
            Err(self.says.clone())
        }
    }

    #[test]
    fn the_old_place_is_asked_once_the_list_has_another() {
        for (says, done, lines) in [
            (Error::PlaceChanged, Ok(()), 2),
            (
                Error::Busy,
                Err("the model service is busy; try again in a moment".into()),
                1,
            ),
        ] {
            let models = Moves {
                looks: Cell::new(0),
                says,
                models: Fake::new(),
            };
            let mut printed = Vec::new();
            let got = place(&models, || true, &mut |line| printed.push(line.to_owned()));
            assert_eq!(got, done);
            let all = [
                "asktest: fake is at The test server",
                "asktest: the model may have changed or moved; nothing was sent",
            ];
            assert_eq!(printed, all[..lines]);
            let told = Place::ThisComputer("The test server".into());
            assert_eq!(models.models.asked_places(), [Some(told)]);
        }
    }

    #[test]
    fn a_list_that_stays_is_given_up() {
        let models = Fake::new();
        let mut looks = 0..3;
        let got = place(&models, || looks.next().is_some(), &mut |_| ());
        assert_eq!(got, Err("the model is still where it was".into()));
        assert!(models.asked().is_empty());
        let none = Fake::new().with_models(vec![]);
        let got = place(&none, || true, &mut |_| ());
        assert_eq!(got, Err("there is no default model".into()));
    }
}
