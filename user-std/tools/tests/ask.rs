//! `ask`, over `sumi_ai`'s scripted models, and its command line.

mod common;
use common::{Dir, run};

use std::cell::{Cell, RefCell};
use std::io::{self, ErrorKind, Read, Write};
use std::rc::Rc;

use sumi_ai::fake::Fake;
use sumi_ai::{Answer, Conversation, Error, Listing, Model, Models, Piece, Place, Role, Stop, To};
use tools::ask::{Options, parse};
use tools::specs::ASK;

const BIN: &str = env!("CARGO_BIN_EXE_ask");

fn text(text: &str) -> sumi_ai::Result<Piece> {
    Ok(Piece::Text(text.into()))
}

const END: sumi_ai::Result<Piece> = Ok(Piece::End { cut_short: false });

fn words(words: &str) -> Options {
    Options {
        model: None,
        list: false,
        words: words.into(),
    }
}

fn named(model: &str) -> Options {
    Options {
        model: Some(model.into()),
        ..words("hi")
    }
}

fn mac() -> Fake {
    Fake::new().with_models(vec![
        Model::new("mac", Place::Another("My Mac".into()), true),
        Model::new("small", Place::ThisComputer("Sumi".into()), false),
    ])
}

/// The exit code, standard output and standard error.
fn ask(fake: &Fake, options: &Options, piped: Option<&[u8]>) -> (u8, String, String) {
    let mut piped = piped;
    let (mut out, mut said) = (Vec::new(), Vec::new());
    let code = tools::ask::run(
        options,
        fake,
        piped.as_mut().map(|p| p as &mut dyn Read),
        &mut out,
        &mut said,
    );
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(said).unwrap(),
    )
}

fn answer(fake: &Fake) -> String {
    ask(fake, &words("hi"), None).1
}

/// The text of each question that was asked: one turn of the person's.
fn asked(fake: &Fake) -> Vec<String> {
    let one = |c: &Conversation| match c.turns().collect::<Vec<_>>()[..] {
        [(Role::User, text)] => text.to_owned(),
        ref other => panic!("{other:?}"),
    };
    fake.asked().iter().map(one).collect()
}

fn command_line(args: &[&str]) -> Result<Options, String> {
    let args = args.iter().map(|&a| a.to_owned());
    parse(&ASK.parse_until_operand(args).unwrap())
}

#[test]
fn the_command_line() {
    let o = command_line(&["why", "is", "it"]).unwrap();
    assert_eq!(
        (o.model, o.list, o.words.as_str()),
        (None, false, "why is it")
    );
    // The first word ends the flags, so that a question can name one.
    let o = command_line(&["-m", "mac", "what", "does", "ls", "-l", "do"]).unwrap();
    assert_eq!(o.model.as_deref(), Some("mac"));
    assert!(!o.list);
    assert_eq!(o.words, "what does ls -l do");
    assert!(command_line(&["-l"]).unwrap().list);
    for bad in [&["-l", "word"][..], &["-l", "-m", "mac"]] {
        assert_eq!(
            command_line(bad).unwrap_err(),
            "-l takes no words and no -m"
        );
    }
}

#[test]
fn asks_with_words_and_piped_text() {
    let fake = Fake::new()
        .answers(vec![text("a"), END])
        .answers(vec![text("b"), END])
        .answers(vec![text("c"), END])
        .answers(vec![text("d"), END]);
    assert_eq!(ask(&fake, &words("why"), None).0, 0);
    ask(&fake, &words("why"), Some(b"the log\n\x1b[1m"));
    ask(&fake, &words(""), Some(b"the log"));
    // An empty pipe adds nothing.
    ask(&fake, &words("why"), Some(b""));
    assert_eq!(
        asked(&fake),
        ["why", "why\n\nthe log\n\x1b[1m", "the log", "why"]
    );
}

/// In a loop such as `while read q; do ask "$q"; done < file`, the first `ask` reads the rest of
/// the file, also for a blank line. So the line says that there is piped text, and how much.
#[test]
fn says_how_much_was_piped() {
    for (piped, more) in [
        (&b"the log\n"[..], ", with 8 bytes of piped text"),
        // As they were read, not as text.
        (b"\xff\xff", ", with 2 bytes of piped text"),
        (b"\n", ", with 1 byte of piped text"),
        (b"", ""),
    ] {
        let fake = mac().answers(vec![END]);
        let said = ask(&fake, &named("small"), Some(piped)).2;
        assert_eq!(said, format!("ask: asking small on this computer{more}\n"));
    }
    let fake = mac().answers(vec![END]);
    let said = ask(&fake, &words(""), Some(b"why")).2;
    let line = "ask: asking mac on another computer (My Mac), with 3 bytes of piped text\n";
    assert_eq!(said, line);
}

#[test]
fn says_where_before_it_asks() {
    let fake = mac().answers(vec![text("yes"), END]).answers(vec![END]);
    let (code, out, said) = ask(&fake, &words("hi"), None);
    assert_eq!((code, out.as_str()), (0, "yes\n"));
    assert_eq!(said, "ask: asking mac on another computer (My Mac)\n");
    let (_, out, said) = ask(&fake, &named("small"), None);
    assert_eq!(out, "");
    assert_eq!(said, "ask: asking small on this computer\n");
    // What was said is what is asked, even if the default changes meanwhile.
    assert_eq!(
        fake.asked_models(),
        [Some("mac".into()), Some("small".into())]
    );

    // The line stays when asking fails.
    let fake = mac().answers(vec![Err(Error::Busy)]);
    let (code, _, said) = ask(&fake, &words("hi"), None);
    assert_eq!(code, 1);
    assert_eq!(
        said,
        "ask: asking mac on another computer (My Mac)\n\
         ask: the model service is busy; try again in a moment\n"
    );
}

/// The question goes only where the line says: with the name goes the place that was shown.
#[test]
fn ask_passes_the_place_it_announced() {
    let fake = mac().answers(vec![END]).answers(vec![END]);
    ask(&fake, &words("hi"), None);
    ask(&fake, &named("small"), Some(b"text"));
    let another = Place::Another("My Mac".into());
    let here = Place::ThisComputer("Sumi".into());
    assert_eq!(fake.asked_places(), [Some(another), Some(here)]);
}

#[test]
fn a_changed_place_sends_nothing_and_says_so() {
    let fake = mac()
        .answers(vec![Err(Error::PlaceChanged)])
        .answers(vec![text("yes"), END]);
    let (code, out, said) = ask(&fake, &words("hi"), None);
    assert_eq!((code, out.as_str()), (1, ""));
    assert_eq!(
        said,
        "ask: asking mac on another computer (My Mac)\n\
         ask: mac may have changed or moved; nothing was sent\n"
    );
    // Not tried again by itself: the person has not seen where it goes now.
    assert_eq!(fake.asked().len(), 1);
}

#[test]
fn ask_sends_only_the_words_and_the_input() {
    let fake = mac().answers(vec![END]);
    ask(&fake, &words("what failed"), Some(b"the log\n"));
    let mut conversation = Conversation::default();
    conversation.user("what failed\n\nthe log\n");
    assert_eq!(fake.asked(), [conversation]);
}

/// Standard error that the models can read while `ask` writes it.
#[derive(Clone, Default)]
struct Said(Rc<RefCell<Vec<u8>>>);

impl Said {
    fn text(&self) -> String {
        String::from_utf8(self.0.borrow().clone()).unwrap()
    }
}

impl Write for Said {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Models that are asked only once `line` has been said.
struct Told {
    fake: Fake,
    said: Said,
    line: &'static str,
}

impl Models for Told {
    fn list(&self) -> sumi_ai::Result<Listing> {
        self.fake.list()
    }

    fn ask(&self, to: To<'_>, conversation: &Conversation, stop: &Stop) -> sumi_ai::Result<Answer> {
        assert_eq!(self.said.text(), self.line, "asked before it was said");
        self.fake.ask(to, conversation, stop)
    }
}

#[test]
fn the_line_is_said_before_the_question_leaves() {
    let mut said = Said::default();
    let models = Told {
        fake: mac().answers(vec![END]),
        said: said.clone(),
        line: "ask: asking mac on another computer (My Mac)\n",
    };
    let code = tools::ask::run(&words("hi"), &models, None, &mut Vec::new(), &mut said);
    assert_eq!(code, 0);
    assert_eq!(asked(&models.fake), ["hi"]);
}

/// Standard error that fails: only when it is flushed, or only before. On Sumi a flush never fails.
struct Unsaid {
    at_flush: bool,
}

impl Write for Unsaid {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.at_flush {
            Ok(bytes.len())
        } else {
            Err(ErrorKind::BrokenPipe.into())
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.at_flush {
            Err(ErrorKind::BrokenPipe.into())
        } else {
            Ok(())
        }
    }
}

#[test]
fn a_question_whose_line_cannot_be_said_stays_here() {
    for at_flush in [false, true] {
        let fake = mac().answers(vec![text("yes"), END]);
        let mut out = Vec::new();
        let mut said = Unsaid { at_flush };
        let code = tools::ask::run(&words("hi"), &fake, None, &mut out, &mut said);
        assert_eq!((code, out), (1, Vec::new()));
        assert!(fake.asked().is_empty());
    }
    // Someone who throws standard error away has chosen not to know.
    let fake = mac().answers(vec![text("yes"), END]);
    let mut out = Vec::new();
    let code = tools::ask::run(&words("hi"), &fake, None, &mut out, &mut io::sink());
    assert_eq!((code, out), (0, b"yes\n".to_vec()));
}

/// Standard output that notes each write and flush, and how many pieces had been read by then.
struct Noting<'a> {
    fake: &'a Fake,
    notes: Vec<(Option<String>, usize)>,
}

impl Write for Noting<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        self.notes.push((Some(text), self.fake.pieces_read()));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.notes.push((None, self.fake.pieces_read()));
        Ok(())
    }
}

#[test]
fn each_piece_is_shown_before_the_next_is_read() {
    let fake = Fake::new().answers(vec![text("a"), text("b"), END]);
    let mut out = Noting {
        fake: &fake,
        notes: Vec::new(),
    };
    let code = tools::ask::run(&words("hi"), &fake, None, &mut out, &mut Vec::new());
    assert_eq!(code, 0);
    let wrote = |text: &str, read| (Some(text.to_owned()), read);
    let flushed = |read| (None, read);
    assert_eq!(
        out.notes,
        [
            wrote("a", 1),
            flushed(1),
            wrote("b", 2),
            flushed(2),
            wrote("\n", 3),
            flushed(3),
        ]
    );
}

#[test]
fn a_question_for_a_model_not_listed_stays_here() {
    // Nor does it go along with a place, since none was said.
    let unsaid = |fake: &Fake| assert_eq!(fake.asked_places(), [None]);
    // The reason may come instead of an answer, or as its first piece.
    for error in [Error::Busy, Error::Failed("\"other\" has no url".into())] {
        let fake = mac().answers(vec![Err(error.clone())]);
        let (code, _, said) = ask(&fake, &named("other"), Some(b"secret"));
        assert_eq!((code, said), (1, format!("ask: {error}\n")));
        assert_eq!(asked(&fake), ["?"]);
        assert_eq!(fake.asked_models(), [Some("other".into())]);
        unsaid(&fake);
    }
    let fake = Fake::new().with_models(vec![]);
    ask(&fake, &words("secret"), None);
    assert_eq!(asked(&fake), ["?"]);
    assert_eq!(fake.asked_models(), [None]);
    unsaid(&fake);
}

/// Models whose list is out of date: whatever it leaves out, they answer.
#[test]
fn a_model_that_appears_after_the_list_gets_no_question() {
    for first in [text("never shown"), Ok(Piece::Thinking), END] {
        let fake = mac().answers(vec![first, text("more"), END]);
        let (code, out, said) = ask(&fake, &named("new"), Some(b"secret"));
        assert_eq!((code, out.as_str()), (1, ""));
        assert_eq!(
            said,
            "ask: the list of models has just changed; try again\n"
        );
        assert_eq!(asked(&fake), ["?"]);
        // Dropped at once.
        assert_eq!(fake.pieces_read(), 1);
    }
}

/// Models that move to another computer once they have been listed.
struct Moved {
    fake: Fake,
    listed: Cell<bool>,
}

impl Models for Moved {
    fn list(&self) -> sumi_ai::Result<Listing> {
        let mut list = self.fake.list()?;
        if self.listed.replace(true) {
            list.models[0].place = Place::Another("Elsewhere".into());
        }
        Ok(list)
    }

    fn ask(&self, to: To<'_>, conversation: &Conversation, stop: &Stop) -> sumi_ai::Result<Answer> {
        self.fake.ask(to, conversation, stop)
    }
}

#[test]
fn the_line_is_from_after_the_input_was_read() {
    let models = Moved {
        fake: mac().answers(vec![END]),
        listed: Cell::new(false),
    };
    let mut input = &b"a long job"[..];
    let mut said = Vec::new();
    let code = tools::ask::run(
        &words("why"),
        &models,
        Some(&mut input),
        &mut Vec::new(),
        &mut said,
    );
    assert_eq!(code, 0);
    assert_eq!(
        String::from_utf8(said).unwrap(),
        "ask: asking mac on another computer (Elsewhere), with 10 bytes of piped text\n"
    );
}

#[test]
fn without_a_service_the_input_is_not_waited_for() {
    struct Waited;
    impl Read for Waited {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            panic!("standard input was read");
        }
    }
    let fake = mac().list_fails(Error::NoService);
    let mut said = Vec::new();
    let code = tools::ask::run(
        &words("why"),
        &fake,
        Some(&mut Waited),
        &mut Vec::new(),
        &mut said,
    );
    assert_eq!(code, 1);
    assert_eq!(said, b"ask: there is no model service here\n");
}

#[test]
fn line_and_paragraph_separators_and_old_controls() {
    let odd = "a\u{2028}b\u{2029}c\u{206a}\u{206f}d\u{2028}";
    let fake = Fake::new().answers(vec![text(odd), END]);
    assert_eq!(answer(&fake), "a\nb\ncd\n");
    let fake = mac().answers(vec![Err(Error::Failed(odd.into()))]);
    let said = ask(&fake, &words("hi"), None).2;
    assert!(said.ends_with("\nask: a b cd \n"), "{said:?}");
}

#[test]
fn bytes_that_are_not_text_are_said_to_be_longer_as_text() {
    let fake = Fake::new();
    let bytes = vec![0xff; Conversation::MAX_BYTES / 2];
    assert_eq!(
        ask(&fake, &words(""), Some(&bytes)).2,
        "ask: the question is longer than 256 KiB as text\n"
    );
    // Also as many bytes as there may be, of which one is no text.
    let mut bytes = vec![b'a'; Conversation::MAX_BYTES];
    bytes[7] = 0xff;
    assert_eq!(bytes.len(), 262_144);
    assert_eq!(
        ask(&fake, &words(""), Some(&bytes)).2,
        "ask: the question is longer than 256 KiB as text\n"
    );
    // More bytes than that are too long however they are read.
    let bytes = vec![0xff; Conversation::MAX_BYTES + 1];
    assert_eq!(
        ask(&fake, &words(""), Some(&bytes)).2,
        "ask: the question is longer than 256 KiB\n"
    );
    // Also text that the limit on reading cuts in a character.
    let cut = "é".repeat(Conversation::MAX_BYTES);
    assert_eq!(
        ask(&fake, &words(""), Some(&cut.as_bytes()[1..])).2,
        "ask: the question is longer than 256 KiB\n"
    );
    assert!(fake.asked().is_empty());
}

#[test]
fn a_model_not_listed_gives_its_reason() {
    let fake = mac();
    let (code, out, said) = ask(&fake, &named("other"), None);
    assert_eq!((code, out.as_str()), (1, ""));
    assert_eq!(said, "ask: there is no model called \"other\"\n");

    let fake = mac().answers(vec![Err(Error::Failed("\"other\" has no url".into()))]);
    let (code, _, said) = ask(&fake, &named("other"), None);
    assert_eq!(code, 1);
    assert_eq!(said, "ask: \"other\" has no url\n");
}

#[test]
fn if_the_list_fails_nothing_is_asked() {
    let fake = mac().list_fails(Error::NoService).answers(vec![END]);
    let (code, out, said) = ask(&fake, &words("hi"), None);
    assert_eq!((code, out.as_str()), (1, ""));
    assert_eq!(said, "ask: there is no model service here\n");
    assert!(fake.asked().is_empty());
}

#[test]
fn piped_bytes_become_text() {
    let fake = Fake::new().answers(vec![END]);
    ask(&fake, &words(""), Some(b"a\xff\x00b"));
    assert_eq!(asked(&fake), ["a\u{fffd}\0b"]);
}

/// A pipe without end.
struct Endless(usize);

impl Read for Endless {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        into.fill(b'a');
        self.0 += into.len();
        assert!(self.0 < 2 * Conversation::MAX_BYTES, "it goes on reading");
        Ok(into.len())
    }
}

#[test]
fn a_long_question_is_refused_before_it_is_sent() {
    let too_long = "ask: the question is longer than 256 KiB\n";
    let fake = Fake::new().answers(vec![END]);
    let mut endless = Endless(0);
    let (mut out, mut said) = (Vec::new(), Vec::new());
    let code = tools::ask::run(&words(""), &fake, Some(&mut endless), &mut out, &mut said);
    assert_eq!(
        (code, String::from_utf8(said).unwrap()),
        (1, too_long.into())
    );

    // Words and piped text count together, the empty line between them included.
    let most = vec![b'a'; Conversation::MAX_BYTES - "why\n\n".len()];
    let mut more = most.clone();
    more.push(b'a');
    assert_eq!(ask(&fake, &words("why"), Some(&more)).2, too_long);
    let long = "a".repeat(Conversation::MAX_BYTES + 1);
    assert_eq!(ask(&fake, &words(&long), None).2, too_long);
    assert!(fake.asked().is_empty());
    assert_eq!(ask(&fake, &words("why"), Some(&most)).0, 0);
}

#[test]
fn input_that_cannot_be_read_is_told() {
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(ErrorKind::PermissionDenied.into())
        }
    }
    let fake = Fake::new();
    let (mut out, mut said) = (Vec::new(), Vec::new());
    let code = tools::ask::run(&words("why"), &fake, Some(&mut Broken), &mut out, &mut said);
    let said = String::from_utf8(said).unwrap();
    assert_eq!(code, 1);
    assert!(said.starts_with("ask: standard input: "), "{said}");
    assert!(fake.asked().is_empty());
}

#[test]
fn a_cut_answer_is_said() {
    let fake = Fake::new().answers(vec![text("half"), Ok(Piece::End { cut_short: true })]);
    let (code, out, said) = ask(&fake, &words("hi"), None);
    assert_eq!((code, out.as_str()), (1, "half\n"));
    assert!(
        said.ends_with("\nask: the answer was cut short\n"),
        "{said}"
    );
}

/// Thinking counts among what a model may write, so there can be no room left for an answer.
#[test]
fn a_cut_answer_without_text_is_said() {
    let cut = || Ok(Piece::End { cut_short: true });
    for (pieces, printed) in [
        (vec![cut()], ""),
        (vec![Ok(Piece::Thinking), cut()], ""),
        (vec![text("\u{200b}"), cut()], ""),
        (vec![text(" "), text("\n"), cut()], " \n"),
    ] {
        let fake = Fake::new().answers(pieces);
        let (code, out, said) = ask(&fake, &words("hi"), None);
        assert_eq!((code, out.as_str()), (1, printed));
        let why = "\nask: the model used up its room before it began to answer; ask in other \
                   words, or ask for less\n";
        assert!(said.ends_with(why), "{said}");
    }
    // Blanks at the end take nothing back.
    let fake = Fake::new().answers(vec![text("half"), text("\n"), cut()]);
    let (_, _, said) = ask(&fake, &words("hi"), None);
    assert!(
        said.ends_with("\nask: the answer was cut short\n"),
        "{said}"
    );
}

#[test]
fn an_answer_that_fails_keeps_what_came() {
    let filtered = "My Mac: the server's filter stopped the answer";
    for (error, why) in [
        (Error::Gone, "the model service stopped in the middle"),
        (Error::Failed(filtered.into()), filtered),
    ] {
        let fake = Fake::new().answers(vec![text("half"), Err(error)]);
        let (code, out, said) = ask(&fake, &words("hi"), None);
        assert_eq!((code, out.as_str()), (1, "half\n"));
        assert!(said.ends_with(&format!("\nask: {why}\n")), "{said}");
    }
}

#[test]
fn the_answer_has_one_newline_at_its_end() {
    let fake = Fake::new().answers(vec![
        Ok(Piece::Thinking),
        text("a\n"),
        text(""),
        Ok(Piece::Thinking),
        END,
    ]);
    assert_eq!(answer(&fake), "a\n");
}

#[test]
fn lists_models() {
    let list = Options {
        list: true,
        ..words("")
    };
    let (code, out, said) = ask(&mac(), &list, Some(b"not read"));
    assert_eq!((code, said.as_str()), (0, ""));
    assert_eq!(
        out,
        "mac  another computer (My Mac)  default\nsmall  this computer\n"
    );
    let (code, out, said) = ask(&mac().list_fails(Error::Busy), &list, None);
    assert_eq!((code, out.as_str()), (1, ""));
    assert_eq!(
        said,
        "ask: the model service is busy; try again in a moment\n"
    );
}

#[test]
fn the_list_shows_why_an_entry_cannot_be_used() {
    let list = Options {
        list: true,
        ..words("")
    };
    let why = "bad: plain http is not allowed for this address";
    let models = "mac  another computer (My Mac)  default\nsmall  this computer\n";
    let fake = mac().with_unusable("bad", why);
    let shown = (0, format!("{models}{why}\n"), String::new());
    assert_eq!(ask(&fake, &list, None), shown);

    // The default cannot be used: its reason, and that it is the default.
    let trouble = "the default model, bad, cannot be used";
    let fake = Fake::new()
        .with_models(vec![])
        .with_unusable("bad", why)
        .with_trouble(trouble);
    let shown = (0, format!("{why}\n{trouble}\n"), String::new());
    assert_eq!(ask(&fake, &list, None), shown);

    // The file as a whole.
    let trouble = "the list of models cannot be read at line 1";
    let fake = Fake::new().with_models(vec![]).with_trouble(trouble);
    let shown = (0, format!("{trouble}\n"), String::new());
    assert_eq!(ask(&fake, &list, None), shown);
    assert!(fake.asked().is_empty());
}

#[test]
fn nothing_to_ask_is_a_usage_error() {
    let fake = Fake::new();
    for piped in [None, Some(&b""[..]), Some(&b" \n"[..])] {
        let (code, out, said) = ask(&fake, &words(""), piped);
        assert_eq!((code, out.as_str()), (2, ""));
        assert!(
            said.starts_with("ask: there is nothing to ask\nUsage: ask "),
            "{said}"
        );
        assert!(said.ends_with("Try 'ask --help' for more.\n"), "{said}");
    }
    assert!(fake.asked().is_empty());
}

#[test]
fn no_model_says_what_to_do() {
    let fake = Fake::new().with_models(vec![]);
    let (code, _, said) = ask(&fake, &words("hi"), None);
    assert_eq!(code, 1);
    assert_eq!(
        said,
        "ask: there is no default model; an administrator can set one in /etc/models.toml\n"
    );
}

#[test]
fn control_characters_never_reach_the_terminal() {
    let fake = Fake::new().answers(vec![
        Ok(Piece::Text("a\x1b[2Jb\x07\r\n\tc\u{9b}d".into())),
        Ok(Piece::End { cut_short: false }),
    ]);
    assert_eq!(answer(&fake), "a[2Jb\n\tcd\n");
}

#[test]
fn what_cannot_be_seen_is_taken_out_too() {
    let gone = "\u{7f}\u{ad}\u{61c}\u{200b}\u{200e}\u{200f}\u{202a}\u{202e}\u{2060}\u{2069}\u{206f}\u{feff}\u{e0000}\u{e007f}";
    // Joiners stay: joined emoji and some scripts need them.
    let kept = "\u{200c}\u{200d}\u{2010}\u{e1000}é";
    let fake = Fake::new().answers(vec![text(gone), text(kept), END]);
    assert_eq!(answer(&fake), format!("{kept}\n"));
}

#[test]
fn everything_from_outside_is_filtered_and_kept_to_its_line() {
    let odd = "a\x1b\n\t\u{202e}b";
    let fake = Fake::new().with_models(vec![Model::new(odd, Place::Another(odd.into()), true)]);
    let list = Options {
        list: true,
        ..words("")
    };
    assert_eq!(
        ask(&fake, &list, None).1,
        "a  b  another computer (a  b)  default\n"
    );
    let unusable = Fake::new()
        .with_models(vec![])
        .with_unusable("a", odd)
        .with_trouble(odd);
    assert_eq!(ask(&unusable, &list, None).1, "a  b\na  b\n");
    let fake = fake.answers(vec![Err(Error::Failed(odd.into()))]);
    assert_eq!(
        ask(&fake, &words("hi"), None).2,
        "ask: asking a  b on another computer (a  b)\nask: a  b\n"
    );
    let fake = Fake::new();
    assert_eq!(
        ask(&fake, &named(odd), None).2,
        "ask: there is no model called \"a  b\"\n"
    );
}

/// Standard output that fails, and how often it was tried.
struct Closed(ErrorKind, usize);

impl Write for Closed {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        self.1 += 1;
        Err(self.0.into())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_closed_output_ends_it_quietly() {
    let list = Options {
        list: true,
        ..words("")
    };
    for options in [words("hi"), list] {
        let fake = Fake::new().answers(vec![text("a"), text("b"), END]);
        let mut out = Closed(ErrorKind::BrokenPipe, 0);
        let mut said = Vec::new();
        let code = tools::ask::run(&options, &fake, None, &mut out, &mut said);
        let said = String::from_utf8(said).unwrap();
        assert_eq!((code, out.1), (141, 1), "{said}");
        assert!(!said.contains("standard output"), "{said}");
    }
    let fake = Fake::new().answers(vec![text("a"), END]);
    let mut out = Closed(ErrorKind::StorageFull, 0);
    let mut said = Vec::new();
    let code = tools::ask::run(&words("hi"), &fake, None, &mut out, &mut said);
    let said = String::from_utf8(said).unwrap();
    assert_eq!(code, 1);
    assert!(said.contains("\nask: standard output: "), "{said}");
}

#[test]
fn ask_help_and_usage() {
    common::help_and_usage(BIN, "ask");
    let r = run(BIN, &Dir::new(), &["-l", "word"], "");
    assert_eq!(r.code, 2, "{r:?}");
    assert!(
        r.stderr
            .starts_with("ask: -l takes no words and no -m\nUsage: "),
        "{r:?}"
    );
}
