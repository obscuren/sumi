//! `ask`: its command line, and its run over [`sumi_ai::Models`].
//!
//! A question can leave this computer, so where it goes is said before it is sent, and it is not
//! sent if that cannot be said: the person's words go to no model that the list does not have, and
//! to no other place than the one that was said.
//! Everything that comes from outside (the answer, the reasons, the names) is filtered before it
//! reaches the terminal; what goes to the model is not.

use std::io::{self, ErrorKind, Read, Write};

use sumi_ai::{Conversation, Error, Listing, Models, Piece, Stop, To};
use sumi_proto::llm::seen;

use crate::specs::ASK;

/// What is asked of a model that the list does not have, only to learn why.
const STAND_IN: &str = "?";

/// Why there is no answer, if the model was at a limit before its first word.
const NO_ROOM: &str =
    "the model used up its room before it began to answer; ask in other words, or ask for less";

/// What a shell gives a program that wrote to a pipe nobody reads, as `Out` exits.
const BROKEN_PIPE: u8 = 141;

/// What a command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub struct Options {
    /// The model that was named.
    pub model: Option<String>,
    /// `-l`: show the models and ask nothing.
    pub list: bool,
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
        words: args.operands.join(" "),
    };
    if options.list && (options.model.is_some() || !args.operands.is_empty()) {
        return Err("-l takes no words and no -m".into());
    }
    Ok(options)
}

/// `piped` is standard input when that is no terminal. The exit code.
pub fn run(
    options: &Options,
    models: &impl Models,
    piped: Option<&mut dyn Read>,
    stdout: &mut impl Write,
    said: &mut impl Write,
) -> u8 {
    // Standard error that cannot be written to leaves nobody to tell.
    let mut say = |line: String| drop(writeln!(said, "{line}"));
    if options.list {
        return match models.list() {
            Ok(list) => print_list(&list, stdout, &mut say),
            Err(e) => failed(&e, &mut say),
        };
    }
    // Asked before the input is read: without a service there is nothing to wait for.
    let mut list = match models.list() {
        Ok(list) => list,
        Err(e) => return failed(&e, &mut say),
    };
    let read_input = piped.is_some();
    let question = match question(&options.words, piped) {
        Ok(question) => question,
        Err(why) => {
            say(format!("ask: standard input: {}", crate::reason(&why)));
            return 1;
        }
    };
    if question.text.len() > Conversation::MAX_BYTES {
        let most = Conversation::MAX_BYTES / 1024;
        // Bytes that are not text grow when they become it.
        let grew = if question.bytes > Conversation::MAX_BYTES {
            ""
        } else {
            " as text"
        };
        say(format!("ask: the question is longer than {most} KiB{grew}"));
        return 1;
    }
    if question.text.trim().is_empty() {
        say(ASK.usage_text("there is nothing to ask"));
        return 2;
    }
    // Reading can take as long as the program that writes to the pipe, and the line has to be
    // true when the question leaves.
    if read_input {
        list = match models.list() {
            Ok(list) => list,
            Err(e) => return failed(&e, &mut say),
        };
    }
    let found = list.models.iter().find(|m| match &options.model {
        Some(name) => m.name == *name,
        None => m.default,
    });
    let Some(model) = found else {
        return why_not(models, options.model.as_deref(), &mut say);
    };
    let place = model.place.to_string();
    let (name, place) = (one_line(&model.name), one_line(&place));
    // In a loop that reads a file, `ask` takes the rest of it, which the person may not expect. For
    // a blank line of the file that is all of the question.
    let more = match question.piped {
        0 => String::new(),
        1 => ", with 1 byte of piped text".into(),
        n => format!(", with {n} bytes of piped text"),
    };
    // A person who throws it away, with `2>/dev/null`, is no failure to write.
    if writeln!(said, "ask: asking {name} on {place}{more}")
        .and_then(|()| said.flush())
        .is_err()
    {
        return 1;
    }
    let mut say = |line: String| drop(writeln!(said, "{line}"));
    let mut conversation = Conversation::default();
    conversation.user(question.text);
    // With its place, so that the question goes where the line above says or nowhere. Nothing here
    // stops it: Ctrl+C ends the program.
    match models.ask(To::Announced(model), &conversation, &Stop::new()) {
        Ok(answer) => print_answer(answer, stdout, &mut say),
        Err(Error::PlaceChanged) => {
            // The place can read the same as in the line above: another server can stand behind it.
            say(format!(
                "ask: {name} may have changed or moved; nothing was sent"
            ));
            1
        }
        Err(e) => failed(&e, &mut say),
    }
}

/// Why `model`, which the list does not have, cannot be asked. The person's words stay here:
/// no line has said where they would go.
fn why_not(models: &impl Models, model: Option<&str>, say: &mut impl FnMut(String)) -> u8 {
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
        Err(e) | Ok(Some(Err(e))) => failed(&e, say),
        Ok(_) => {
            say("ask: the list of models has just changed; try again".into());
            1
        }
    }
}

/// What is to be asked.
struct Question {
    text: String,
    /// Its length as it was read, before what is no text was replaced.
    bytes: usize,
    /// How much of that was piped.
    piped: usize,
}

/// The words, an empty line, then what was piped; or the one of them that there is. It reads no
/// more than shows that the question is too long: a pipe may have no end.
fn question(words: &str, piped: Option<&mut dyn Read>) -> io::Result<Question> {
    let mut bytes = Vec::new();
    if let Some(piped) = piped {
        piped
            .take(Conversation::MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
    }
    let piped = String::from_utf8_lossy(&bytes);
    let between = if words.is_empty() || piped.is_empty() {
        ""
    } else {
        "\n\n"
    };
    Ok(Question {
        text: [words, between, &piped].concat(),
        bytes: words.len() + between.len() + bytes.len(),
        piped: bytes.len(),
    })
}

/// Writes the answer as it comes. Returning drops it, which stops the model.
fn print_answer(
    answer: sumi_ai::Answer,
    stdout: &mut impl Write,
    say: &mut impl FnMut(String),
) -> u8 {
    // Whether what was written stops in the middle of a line.
    let mut open = false;
    // Whether there is anything to read. Thinking counts too, so a model can use up all that it may
    // write without a word of an answer.
    let mut begun = false;
    for piece in answer {
        let why = match piece {
            Ok(Piece::Text(text)) => {
                let text = visible(&text);
                begun |= !text.trim().is_empty();
                if let Some(last) = text.chars().last() {
                    if let Err(e) = put(stdout, &text) {
                        return unwritten(&e, say);
                    }
                    open = last != '\n';
                }
                continue;
            }
            Ok(Piece::End { cut_short: false }) => None,
            Ok(Piece::End { cut_short: true }) if begun => Some("the answer was cut short".into()),
            Ok(Piece::End { cut_short: true }) => Some(NO_ROOM.into()),
            Err(e) => Some(reason(&e)),
            // `Thinking`, and kinds that a later version adds.
            Ok(_) => continue,
        };
        if open && let Err(e) = put(stdout, "\n") {
            return unwritten(&e, say);
        }
        let Some(why) = why else { return 0 };
        say(format!("ask: {why}"));
        return 1;
    }
    // An `Answer` ends with `End` or an error.
    failed(&Error::Gone, say)
}

/// `-l`: a line for each model, then one for each entry that cannot be asked, then what else is
/// wrong with the list. The reasons are the service's and say what they are about.
fn print_list(list: &Listing, stdout: &mut impl Write, say: &mut impl FnMut(String)) -> u8 {
    let models = list.models.iter().map(|model| {
        let place = model.place.to_string();
        let default = if model.default { "  default" } else { "" };
        format!("{}  {}{default}", one_line(&model.name), one_line(&place))
    });
    let reasons = list.unusable.iter().map(|(_, why)| why);
    let reasons = reasons.chain(&list.trouble).map(|why| one_line(why));
    for line in models.chain(reasons) {
        if let Err(e) = put(stdout, &(line + "\n")) {
            return unwritten(&e, say);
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
fn unwritten(e: &io::Error, say: &mut impl FnMut(String)) -> u8 {
    if e.kind() == ErrorKind::BrokenPipe {
        return BROKEN_PIPE;
    }
    say(format!("ask: standard output: {}", crate::reason(e)));
    1
}

fn failed(e: &Error, say: &mut impl FnMut(String)) -> u8 {
    say(format!("ask: {}", reason(e)));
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

/// Text of an answer for the terminal: its lines and tabs, and what can be seen. Nothing in it can
/// drive the terminal or change the direction of text. The line and paragraph separators become
/// newlines.
fn visible(text: &str) -> String {
    seen(text)
        .filter_map(|c| match c {
            '\n' | '\t' => Some(c),
            '\u{2028}' | '\u{2029}' => Some('\n'),
            _ => (!c.is_control()).then_some(c),
        })
        .collect()
}

/// [`visible`] for text that has to stay in its line.
fn one_line(text: &str) -> String {
    visible(text).replace(['\n', '\t'], " ")
}
