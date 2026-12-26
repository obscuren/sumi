//! `ask`: its command line, and its run over [`sumi_ai::Models`].
//!
//! A question can leave this computer, so where it goes is said before it is sent, and it is not
//! sent if that cannot be said: the person's words go to no model that the list does not have, and
//! to no other place than the one that was said.
//!
//! With `-c` the last conversation of the terminal goes along ([`Terminal`]). It holds only what
//! `ask` was asked and what it printed. `ask` never gets a window, or anything of Kokoro's
//! conversation: any script can start it.
//!
//! What is piped in is not what the person said, so beside their words it goes as a part of its own
//! ([`sumi_ai::with_input`]), with rules that say so. Without words the piped text is the question. As
//! long as nothing was piped beside words, the words go without rules.
//!
//! Before all of it goes a text that says who the model is here, and what `ask` is ([`first`]).
//!
//! The lines around such a part have a [`Code`] that no text has. A conversation keeps its code as long
//! as no text and no answer has it. It is never printed.
//!
//! Everything that comes from outside (the answer, the reasons, the names) is filtered before it
//! reaches the terminal, and so is piped text before it goes to the model. The words go as they are,
//! but for the signs that [`sumi_ai::Conversation`] takes apart.

use std::fmt::Display;
use std::io::{self, ErrorKind, Read, Write};

use sumi_ai::{
    About, Code, Context, Conversation, Error, Hiding, Listing, Model, Models, Piece,
    RULES_FOR_INPUT, Stop, To, Tools, itself, visible, with_input,
};

use crate::specs::ASK;

mod terminal;
mod waiting;

pub use terminal::Terminal;
use terminal::{Last, Turn};
use waiting::Waiting;
pub use waiting::{Clock, Monotonic};

/// What is asked of a model that the list does not have, only to learn why.
const STAND_IN: &str = "?";

/// What `ask` is, for the model. It stands after [`itself`].
const HERE: &str = "The question comes from the command `ask`, in a terminal or in a script. Each `ask` \
                    begins a new conversation, and you remember nothing of the one before. Only `ask -c` \
                    goes on with the last one.";

/// Why there is no answer, if the model was at a limit before its first word.
const NO_ROOM: &str =
    "the model used up its room before it began to answer; ask in other words, or ask for less";

/// Why there is no answer, if the model ended without a word.
const NO_ANSWER: &str = "the model gave no answer";

/// Why a question with piped text was not sent.
const NO_CODE: &str = "the system gave no random number, and without one the piped text cannot be \
                       marked as not yours; nothing was sent";

/// Gives four random bytes, or nothing if there are none. It is [`sumi_ai::random`].
type Source = fn() -> Option<[u8; 4]>;

/// What a shell gives a program that wrote to a pipe nobody reads, as `Out` exits.
const BROKEN_PIPE: u8 = 141;

/// What a command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub struct Options {
    /// The model that was named.
    pub model: Option<String>,
    /// `-l`: show the models and ask nothing.
    pub list: bool,
    /// `-c`: go on with the last conversation.
    pub go_on: bool,
    /// The question's words, joined by spaces.
    pub words: String,
}

/// Reads `args`, which `ASK` parsed up to the first word.
///
/// # Errors
///
/// What is wrong with the command line.
pub fn parse(args: &sumi_args::Parsed) -> Result<Options, String> {
    let options = Options {
        model: args.value("m").map(str::to_owned),
        list: args.has("l"),
        go_on: args.has("c"),
        words: args.operands.join(" "),
    };
    let asks = options.model.is_some() || options.go_on || !args.operands.is_empty();
    if options.list && asks {
        return Err("-l takes no words, no -m and no -c".into());
    }
    Ok(options)
}

/// `terminal` is where the conversation is kept, if there is a place for it. `piped` is standard
/// input when that is no terminal, and `said` is standard error. If that is a terminal, `waiting` is
/// the clock by which it shows that the model has not begun to answer. The exit code.
pub fn run(
    options: &Options,
    models: &impl Models,
    terminal: Option<&Terminal>,
    piped: Option<&mut dyn Read>,
    stdout: &mut impl Write,
    said: &mut impl Write,
    waiting: Option<&impl Clock>,
) -> u8 {
    let random = sumi_ai::random;
    run_with(
        random, options, models, terminal, piped, stdout, said, waiting,
    )
}

/// [`run`] with another source of random numbers.
#[expect(
    clippy::too_many_arguments,
    reason = "`run` and the source, for the tests"
)]
fn run_with(
    random: Source,
    options: &Options,
    models: &impl Models,
    terminal: Option<&Terminal>,
    piped: Option<&mut dyn Read>,
    stdout: &mut impl Write,
    said: &mut impl Write,
    waiting: Option<&impl Clock>,
) -> u8 {
    if options.list {
        return match models.list() {
            Ok(list) => print_list(&list, stdout, said),
            Err(e) => failed(&e, said),
        };
    }
    let last = match options.go_on.then(|| last_of(terminal)) {
        None => None,
        Some(Ok(last)) => Some(last),
        Some(Err(why)) => {
            say(said, format!("ask: there is nothing to go on with{why}"));
            return 1;
        }
    };
    // Asked before the input is read: without a service there is nothing to wait for.
    let mut list = match models.list() {
        Ok(list) => list,
        Err(e) => return failed(&e, said),
    };
    let read_input = piped.is_some();
    let question = match question(&options.words, piped) {
        Ok(question) => question,
        Err(why) => {
            say(
                said,
                format!("ask: standard input: {}", crate::reason(&why)),
            );
            return 1;
        }
    };
    if question.bytes > Conversation::MAX_BYTES {
        return too_long("", said);
    }
    // Bytes that are not text grow when they become it.
    if question.words.len() + question.piped.len() > Conversation::MAX_BYTES {
        return too_long(" as text", said);
    }
    if question.words.trim().is_empty() {
        say(said, ASK.usage_text("there is nothing to ask"));
        return 2;
    }
    // Reading can take as long as the program that writes to the pipe, and the line has to be
    // true when the question leaves.
    if read_input {
        list = match models.list() {
            Ok(list) => list,
            Err(e) => return failed(&e, said),
        };
    }
    // What was said to one model does not go to the default one unasked, which can be on another
    // computer.
    let wanted = last.as_ref().map(|last| last.model.as_str());
    let wanted = options.model.as_deref().or(wanted);
    let found = list.models.iter().find(|m| match wanted {
        Some(name) => m.name == name,
        None => m.default,
    });
    let Some(model) = found else {
        return why_not(models, wanted, said);
    };
    let turns = last.as_ref().map_or(&[][..], |last| &last.turns);
    let code = match code(last.as_ref(), &question, random) {
        Ok(code) => code,
        Err(()) => {
            say(said, format!("ask: {NO_CODE}"));
            return 1;
        }
    };
    let (conversation, dropped) = match conversation(&first(model), turns, &question, code.as_ref())
    {
        Ok(made) => made,
        // It has room as text, but not with what goes first, the marks of piped text, the rules and `\u{3c}`.
        Err(Error::TooLong) => return too_long(" in the form in which it is sent", said),
        Err(e) => return failed(&e, said),
    };
    // A person who throws it away, with `2>/dev/null`, is no failure to write.
    if put(
        said,
        &announcement(model, last.as_ref(), dropped, question.piped_bytes),
    )
    .is_err()
    {
        return 1;
    }
    let waiting = waiting.and_then(Waiting::begin);
    // With its place, so that the question goes where the line above says or nowhere. Nothing here
    // stops it: Ctrl+C ends the program.
    match models.ask(To::Announced(model), &conversation, &Stop::new()) {
        Ok(answer) => {
            let mut hiding = Hiding::new(code.clone());
            let (exit, answer) = print_answer(answer, &mut hiding, stdout, said, waiting);
            if let (Some(terminal), Some(answer)) = (terminal, answer) {
                let mut turns = last.map_or_else(Vec::new, |last| last.turns);
                turns.drain(..dropped);
                turns.push(Turn {
                    words: question.words,
                    piped: question.piped,
                    answer,
                });
                let last = Last {
                    model: model.name.clone(),
                    place: model.place.to_string(),
                    mark: model.mark(),
                    // One that the model repeated is no secret any more.
                    code: code.filter(|_| !hiding.found()),
                    turns,
                };
                if let Err(e) = terminal.save(&last) {
                    let why = crate::reason(&e);
                    say(
                        said,
                        format!("ask: this conversation cannot be kept for -c: {why}"),
                    );
                }
            }
            exit
        }
        Err(Error::PlaceChanged) => {
            // The place can read the same as in the line above: another server can stand behind it.
            say(
                said,
                format!(
                    "ask: {} may have changed or moved; nothing was sent",
                    one_line(&model.name)
                ),
            );
            1
        }
        Err(e) => failed(&e, said),
    }
}

/// The conversation that `-c` goes on with, or why there is none, as the end of a sentence.
fn last_of(terminal: Option<&Terminal>) -> Result<Last, String> {
    match terminal.map(Terminal::load) {
        None | Some(Ok(None)) => Err(" in this terminal".into()),
        Some(Ok(Some(last))) => Ok(last),
        Some(Err(why)) => Err(format!(": {why}")),
    }
}

/// Says that the question is too long, and `how` that is meant. Nothing was sent.
fn too_long(how: &str, said: &mut impl Write) -> u8 {
    let most = Conversation::MAX_BYTES / 1024;
    say(
        said,
        format!("ask: the question is longer than {most} KiB{how}"),
    );
    1
}

/// The code for the lines around piped text, if any goes along: the one of the conversation `last`, or a
/// new one if some text has that. The error is that none could be drawn.
fn code(last: Option<&Last>, question: &Question, random: Source) -> Result<Option<Code>, ()> {
    let turns = last.map_or(&[][..], |last| &last.turns);
    if question.piped.is_empty() && turns.iter().all(|turn| turn.piped.is_empty()) {
        return Ok(None);
    }
    let earlier = turns.iter().flat_map(|t| [&t.words, &t.piped, &t.answer]);
    let texts = earlier.chain([&question.words, &question.piped]);
    let texts: Vec<&str> = texts.map(String::as_str).collect();
    let before = last.and_then(|last| last.code.as_ref());
    Code::draw(before, &texts, &mut || random())
        .map(Some)
        .ok_or(())
}

/// What goes before all else: what `model` is here, that it has no tools, and how `ask` works.
fn first(model: &Model) -> String {
    let place = model.place.to_string();
    let about = About {
        place: &place,
        called: model.called(),
    };
    format!("{} {HERE}", itself(&about, Tools::default()))
}

/// The text `first`, the earlier `turns` and then `question`, without the oldest turns if that is too long: how many
/// questions, each with its answer, are left out.
///
/// If a text was piped in beside the words of one of them, the rules go along that say what that is.
/// By these nothing is the person's without the line that says so, and then every question has it, with
/// this `code`.
fn conversation(
    first: &str,
    turns: &[Turn],
    question: &Question,
    code: Option<&Code>,
) -> sumi_ai::Result<(Conversation, usize)> {
    let mut dropped = 0;
    loop {
        let going = &turns[dropped..];
        let earlier = going.iter().any(|turn| !turn.piped.is_empty());
        let code = code.filter(|_| earlier || !question.piped.is_empty());
        let form = |words: &str, piped: &str| match code {
            None => words.into(),
            Some(code) if piped.is_empty() => Context::default().question(code, words),
            Some(code) => with_input(code, piped, words),
        };
        let mut conversation = Conversation::default();
        conversation.system(match code {
            None => first.into(),
            Some(code) => format!("{first}\n\n{}", RULES_FOR_INPUT.with(code)),
        });
        for turn in going {
            conversation.user(form(&turn.words, &turn.piped));
            conversation.assistant(&turn.answer);
        }
        conversation.user(form(&question.words, &question.piped));
        match conversation.shorten() {
            Ok(0) => return Ok((conversation, dropped)),
            // An answer without its question would mean nothing.
            Ok(gone) => dropped += gone.div_ceil(2),
            // Only an earlier text brings the rules, and without it the question can have room.
            Err(_) if earlier && question.piped.is_empty() => dropped += 1,
            Err(why) => return Err(why),
        }
    }
}

/// What the person is told before the question goes to `model`: what of the conversation `last`
/// does not go, whether the rest goes elsewhere than before, and where the question goes and with
/// what.
fn announcement(model: &Model, last: Option<&Last>, dropped: usize, piped: usize) -> String {
    let place = model.place.to_string();
    let (name, at) = (one_line(&model.name), one_line(&place));
    let earlier = last.map_or(0, |last| last.turns.len() - dropped);
    let mut lines = match (dropped, earlier) {
        (0, _) => String::new(),
        (_, 0) => "ask: the earlier part of the conversation is too long to go along; the \
                   question goes alone\n"
            .into(),
        (1, _) => "ask: the conversation is too long; its oldest question and answer are left \
                   out\n"
            .into(),
        (n, _) => format!(
            "ask: the conversation is too long; its {n} oldest questions and answers are left \
             out\n"
        ),
    };
    if let Some(last) = last.filter(|_| earlier > 0) {
        if last.model != model.name || last.place != place {
            let (before, there) = (one_line(&last.model), one_line(&last.place));
            lines += &format!(
                "ask: the earlier part was for {before} on {there} and now goes to {name} on {at}\n"
            );
        } else if last.mark != model.mark() {
            lines += &format!(
                "ask: {name} may be another model or server than before, and the earlier part \
                 goes there too\n"
            );
        }
    }
    let earlier = match earlier {
        0 => None,
        1 => Some("1 earlier question".into()),
        n => Some(format!("{n} earlier questions")),
    };
    // In a loop that reads a file, `ask` takes the rest of it, which the person may not expect. For
    // a blank line of the file that is all of the question.
    let piped = match piped {
        0 => None,
        1 => Some("1 byte of piped text".into()),
        n => Some(format!("{n} bytes of piped text")),
    };
    let with: Vec<String> = earlier.into_iter().chain(piped).collect();
    let with = match with.is_empty() {
        true => String::new(),
        false => format!(", with {}", with.join(" and ")),
    };
    lines + &format!("ask: asking {name} on {at}{with}\n")
}

/// Writes a line to standard error. If that cannot be written to, there is nobody to tell.
fn say(said: &mut impl Write, line: impl Display) {
    let _ = writeln!(said, "{line}");
}

/// Why `model`, which the list does not have, cannot be asked. The person's words stay here:
/// no line has said where they would go.
fn why_not(models: &impl Models, model: Option<&str>, said: &mut impl Write) -> u8 {
    let mut conversation = Conversation::default();
    conversation.user(STAND_IN);
    // The answer is dropped with its first piece, which stops the model.
    match models
        .ask(
            model.map_or(To::Default, To::Named),
            &conversation,
            &Stop::new(),
        )
        .map(|mut answer| answer.next())
    {
        Err(e) | Ok(Some(Err(e))) => failed(&e, said),
        Ok(_) => {
            say(said, "ask: the list of models has just changed; try again");
            1
        }
    }
}

/// What is to be asked.
struct Question {
    /// What the person asks: their words, or without any the text that was piped in.
    words: String,
    /// The text that was piped in beside words, or nothing.
    piped: String,
    /// The length of both as they were read, before what is no text was replaced.
    bytes: usize,
    /// How much was piped, with words or without.
    piped_bytes: usize,
}

/// The words and what was piped. It reads no more than shows that the question is too long: a pipe
/// may have no end.
fn question(words: &str, piped: Option<&mut dyn Read>) -> io::Result<Question> {
    let mut bytes = Vec::new();
    if let Some(piped) = piped {
        piped
            .take(Conversation::MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
    }
    let read = words.len() + bytes.len();
    let text = String::from_utf8_lossy(&bytes);
    let (words, piped) = if words.trim().is_empty() && !text.is_empty() {
        // `ask < question.txt`. The person has nothing else to say, so this is what they ask.
        (text.into_owned(), String::new())
    } else {
        // In the form in which it goes, so what `-c` keeps is what went.
        (words.into(), visible(&text))
    };
    Ok(Question {
        words,
        piped,
        bytes: read,
        piped_bytes: bytes.len(),
    })
}

/// Writes the answer as it comes, without the code that `hiding` hides. Until there is something to
/// write, `waiting` shows on `said` that it waits. Returning drops the answer, which stops the
/// model. The exit code, and what was shown if there is something to go on with: all of an answer,
/// or one that reached a limit.
fn print_answer(
    answer: sumi_ai::Answer,
    hiding: &mut Hiding,
    stdout: &mut impl Write,
    said: &mut impl Write,
    waiting: Option<Waiting<'_, impl Clock>>,
) -> (u8, Option<String>) {
    let (first, rest) = match waiting {
        Some(waiting) => match waiting.first(answer, said) {
            Some((rest, first)) => (first, Some(rest)),
            None => (None, None),
        },
        None => (None, Some(answer)),
    };
    let mut shown = String::new();
    for piece in first.into_iter().chain(rest.into_iter().flatten()) {
        let broken = piece.is_err();
        let text = match &piece {
            Ok(Piece::Text(text)) => hiding.push(&visible(text)),
            Ok(Piece::End { .. }) | Err(_) => hiding.end(),
            // `Thinking`, and kinds that a later version adds.
            Ok(_) => continue,
        };
        if !text.is_empty() {
            if let Err(e) = put(stdout, &text) {
                return (unwritten(&e, said), None);
            }
            shown += &text;
        }
        let why = match piece {
            Ok(Piece::End { cut_short: false }) if begun(&shown) => None,
            Ok(Piece::End { cut_short: false }) => Some(NO_ANSWER.into()),
            Ok(Piece::End { cut_short: true }) if begun(&shown) => {
                Some("the answer was cut short".into())
            }
            Ok(Piece::End { cut_short: true }) => Some(NO_ROOM.into()),
            Err(e) => Some(reason(&e)),
            Ok(_) => continue,
        };
        if !shown.is_empty()
            && !shown.ends_with('\n')
            && let Err(e) = put(stdout, "\n")
        {
            return (unwritten(&e, said), None);
        }
        let ended = !broken && begun(&shown);
        let code = why.map_or(0, |why| {
            say(said, format!("ask: {why}"));
            1
        });
        return (code, ended.then_some(shown));
    }
    // An `Answer` ends with `End` or an error.
    (failed(&Error::Gone, said), None)
}

/// Whether there is anything to read. Thinking counts too, so a model can use up all that it may
/// write without a word of an answer.
fn begun(shown: &str) -> bool {
    !shown.trim().is_empty()
}

/// `-l`: a line for each model, then one for each entry that cannot be asked, then what else is
/// wrong with the list. The reasons are the service's and say what they are about.
fn print_list(list: &Listing, stdout: &mut impl Write, said: &mut impl Write) -> u8 {
    let models = list.models.iter().map(|model| {
        let place = model.place.to_string();
        let default = if model.default { "  default" } else { "" };
        format!("{}  {}{default}", one_line(&model.name), one_line(&place))
    });
    let reasons = list.unusable.iter().map(|(_, why)| why);
    let reasons = reasons.chain(&list.trouble).map(|why| one_line(why));
    for line in models.chain(reasons) {
        if let Err(e) = put(stdout, &(line + "\n")) {
            return unwritten(&e, said);
        }
    }
    0
}

/// Writes `text` at once: an answer is read while it comes.
fn put(stdout: &mut impl Write, text: &str) -> io::Result<()> {
    stdout.write_all(text.as_bytes())?;
    stdout.flush()
}

/// Ends for standard output that failed: without a word if its reader is gone, as the other
/// tools do.
fn unwritten(e: &io::Error, said: &mut impl Write) -> u8 {
    if e.kind() == ErrorKind::BrokenPipe {
        return BROKEN_PIPE;
    }
    say(said, format!("ask: standard output: {}", crate::reason(e)));
    1
}

fn failed(e: &Error, said: &mut impl Write) -> u8 {
    say(said, format!("ask: {}", reason(e)));
    1
}

/// An error's words, safe to print.
fn reason(e: &Error) -> String {
    let why = one_line(&e.to_string());
    match e {
        Error::NoModel => format!("{why}; an administrator can set one in /etc/models.toml"),
        _ => why,
    }
}

/// [`visible`] for text that has to stay in its line.
fn one_line(text: &str) -> String {
    visible(text).replace(['\n', '\t'], " ")
}

#[cfg(test)]
mod tests {
    use sumi_ai::fake::Fake;

    use super::*;

    /// The exit code and what is said, with no random number.
    fn ask(fake: &Fake, piped: &str) -> (u8, String) {
        let options = Options {
            model: None,
            list: false,
            go_on: false,
            words: "why".into(),
        };
        let (mut piped, mut said) = (piped.as_bytes(), Vec::new());
        let none: Option<&Monotonic> = None;
        let mut out = Vec::new();
        let code = run_with(
            || None,
            &options,
            fake,
            None,
            Some(&mut piped),
            &mut out,
            &mut said,
            none,
        );
        (code, String::from_utf8(said).unwrap())
    }

    #[test]
    fn without_a_random_number_no_piped_text_goes() {
        let answer = vec![
            Ok(Piece::Text("yes".into())),
            Ok(Piece::End { cut_short: false }),
        ];
        let fake = Fake::new().answers(answer);
        let why = "ask: the system gave no random number, and without one the piped text cannot be \
                   marked as not yours; nothing was sent\n";
        assert_eq!(ask(&fake, "the log"), (1, why.into()));
        assert!(fake.asked().is_empty());
        // The words alone need none.
        assert_eq!(ask(&fake, "").0, 0);
        assert_eq!(fake.asked().len(), 1);
    }
}
