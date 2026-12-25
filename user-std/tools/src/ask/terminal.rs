//! The last conversation of a terminal, in a file for `ask -c`.
//!
//! The file is in `/tmp`, which is memory and which everybody shares. So another user can make its
//! name first, or something else under it, and can read what has the rights for it. What is not a
//! plain file of this user's with exactly the rights that `ask` gives is never read, and a new file
//! is made under another name, with its rights from the start, and put in place whole.
//!
//! The file also has the code of the conversation ([`Code`]), for the next question.
//!
//! Every program of the same user can read the file and write it. What it holds decides nothing
//! but the text of a question, and that where it was for is said if it goes elsewhere.

use std::fs::{self, File, Metadata};
use std::hash::{BuildHasher, DefaultHasher, Hasher, RandomState};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use sumi_ai::Code;
use sumi_config::session_view::is_terminal_id;
use sumi_proto::llm::{ANSWER_MAX, QUESTION_MAX};

use crate::platform;

/// The first line of the file. Another form of it gets another number.
const HEAD: &str = "sumi ask 3\n";

/// The most bytes of a file: what one question and its answer can have, and room for the lengths
/// and the names.
const MOST: usize = QUESTION_MAX + ANSWER_MAX + (16 << 10);

/// A terminal that `ask` can keep a conversation for.
pub struct Terminal {
    folder: PathBuf,
    path: PathBuf,
    uid: Option<u32>,
}

/// A conversation, and whom it was with.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Last {
    pub model: String,
    /// The words that the person was told.
    pub place: String,
    /// The model's [`mark`](sumi_ai::Model::mark).
    pub mark: u64,
    /// What stands in the lines around piped text. `None` if there was none, or if the next question
    /// needs a new one.
    pub code: Option<Code>,
    /// Oldest first.
    pub turns: Vec<Turn>,
}

/// A question and its answer. The two parts of the question stay apart, as only one of them is the
/// person's, and what is said of that stands between them.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Turn {
    /// What the person asked.
    pub words: String,
    /// The text that was piped in beside that, or nothing.
    pub piped: String,
    pub answer: String,
}

impl Terminal {
    /// The terminal that `id` stands for, with its file in `folder`. `uid` is the user that this
    /// runs as; without it no file is read. `None` if `id` is not what a terminal gives.
    #[must_use]
    pub fn new(folder: &Path, id: &str, uid: Option<u32>) -> Option<Terminal> {
        is_terminal_id(id).then(|| Terminal {
            folder: folder.into(),
            path: folder.join(format!("ask-{id}")),
            uid,
        })
    }

    /// The last conversation, if there is one. The error is why the file is none.
    pub(super) fn load(&self) -> Result<Option<Last>, String> {
        let why = |why: &str| format!("{} {why}", self.path.display());
        let foreign = || why("is not a private file of yours");
        // Looked at before it is opened: a link is not followed, and a pipe would let this wait.
        match fs::symlink_metadata(&self.path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Ok(found) if self.is_mine(&found) => {}
            _ => return Err(foreign()),
        }
        match File::open(&self.path).and_then(|file| self.read(file)) {
            Ok(Some(bytes)) => decode(&bytes).map(Some).ok_or_else(|| why("is damaged")),
            Ok(None) => Err(foreign()),
            Err(e) => Err(format!("{}: {}", self.path.display(), crate::reason(&e))),
        }
    }

    /// What is in the opened `file`. `None` if it is not one of this user's: the name can be
    /// something else by now than it was when it was looked at.
    fn read(&self, file: File) -> io::Result<Option<Vec<u8>>> {
        if !self.is_mine(&file.metadata()?) {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        file.take(MOST as u64 + 1).read_to_end(&mut bytes)?;
        Ok(Some(bytes))
    }

    /// Whether it is a file that only this user can read and write.
    fn is_mine(&self, found: &Metadata) -> bool {
        found.is_file() && Some(platform::uid(found)) == self.uid && platform::mode(found) == 0o600
    }

    /// Keeps `last` in place of the conversation before, which stays if this fails. Without the
    /// folder there is no place to keep it, and that is no failure.
    pub(super) fn save(&self, last: &Last) -> io::Result<()> {
        let bytes = encode(last);
        if bytes.len() > MOST {
            return Err(ErrorKind::FileTooLarge.into());
        }
        // A name that nobody can guess, or they could make it first. The terminal's number is not
        // in it: whoever saw that before the file is there could take the file's name.
        let new = RandomState::new().build_hasher().finish();
        let new = self.folder.join(format!("ask-new-{new:016x}"));
        let mut file = match platform::create_private(&new) {
            // No folder: `only` can give a command a view without `/tmp`, or with only something
            // inside it.
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            made => made?,
        };
        // This replaces a link and does not follow it. In `/tmp` it cannot replace what is another
        // user's.
        let done = file
            .write_all(&bytes)
            .and_then(|()| fs::rename(&new, &self.path));
        if done.is_err() {
            let _ = fs::remove_file(&new);
        }
        done
    }
}

/// [`HEAD`], a line with the [`sum`] of the rest, and then each text after a line with its length:
/// the model, the place, the mark, the code or nothing, and of each turn the words, the piped text and the answer.
fn encode(last: &Last) -> Vec<u8> {
    let mut body = Vec::new();
    let mut put = |text: &str| {
        body.extend(format!("{}\n", text.len()).bytes());
        body.extend(text.bytes());
    };
    put(&last.model);
    put(&last.place);
    put(&last.mark.to_string());
    put(last.code.as_ref().map_or("", Code::secret));
    for turn in &last.turns {
        put(&turn.words);
        put(&turn.piped);
        put(&turn.answer);
    }
    let head = format!("{HEAD}{:016x}\n", sum(&body));
    [head.into_bytes(), body].concat()
}

/// `None` if `bytes` are not what [`encode`] made.
fn decode(bytes: &[u8]) -> Option<Last> {
    let rest = str::from_utf8(bytes).ok()?.strip_prefix(HEAD)?;
    let (its, mut body) = rest.split_once('\n')?;
    if its != format!("{:016x}", sum(body.as_bytes())) {
        return None;
    }
    let mut texts = Vec::new();
    while !body.is_empty() {
        let (length, rest) = body.split_once('\n')?;
        let (text, rest) = rest.split_at_checked(length.parse().ok()?)?;
        texts.push(text.to_owned());
        body = rest;
    }
    let mut texts = texts.into_iter();
    let (model, place) = (texts.next()?, texts.next()?);
    let (mark, code) = (texts.next()?, texts.next()?);
    let mut turns = Vec::new();
    while let Some(words) = texts.next() {
        turns.push(Turn {
            words,
            piped: texts.next()?,
            answer: texts.next()?,
        });
    }
    let mark = mark.parse().ok()?;
    let code = match code.as_str() {
        "" => None,
        code => Some(Code::kept(code)?),
    };
    (!turns.is_empty()).then_some(Last {
        model,
        place,
        mark,
        code,
        turns,
    })
}

/// Tells a file that was cut off or changed by mistake. It is no protection: who can write the file
/// can work it out. It need not be the same after an update, since `/tmp` is empty then.
fn sum(body: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    hasher.write(body);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    const ID: &str = "0123456789abcdef";

    /// The name was a private file when it was looked at, and what was opened is another one.
    #[test]
    fn an_opened_file_is_looked_at_too() {
        let folder = std::env::temp_dir().join(format!("sumi-ask-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("opened");
        fs::write(&path, "text").unwrap();
        let uid = platform::uid(&fs::metadata(&path).unwrap());
        let terminal = Terminal::new(&folder, ID, Some(uid)).unwrap();
        let read = |mode| {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            terminal.read(File::open(&path).unwrap()).unwrap()
        };
        let (others, own) = (read(0o644), read(0o600));
        // A folder that is a file: why nothing is found there is not that there is no file.
        let nowhere = Terminal::new(&path, ID, Some(uid)).unwrap().load();
        fs::remove_dir_all(&folder).unwrap();
        assert_eq!((others, own), (None, Some(b"text".to_vec())));
        assert!(nowhere.is_err());
    }

    #[test]
    fn a_question_without_its_answer_is_damage() {
        let file = |texts: &[&str]| {
            let texts = texts.iter().map(|text| format!("{}\n{text}", text.len()));
            let body: String = texts.collect();
            format!("{HEAD}{:016x}\n{body}", sum(body.as_bytes()))
        };
        let decoded = |texts: &[&str]| decode(file(texts).as_bytes());
        let last = decoded(&["fake", "here", "7", "K7QD", "one", "", "two"]).unwrap();
        let turn = Turn {
            words: "one".into(),
            piped: String::new(),
            answer: "two".into(),
        };
        assert_eq!(last.turns, [turn]);
        assert_eq!(last.code, Code::kept("K7QD"));
        let without = decoded(&["fake", "here", "7", "", "one", "", "two"]).unwrap();
        assert_eq!(without.code, None);
        assert_eq!(
            decoded(&["fake", "here", "7", "CODE", "one", "", "two"]),
            None
        );
        // Two more texts would be a question and an answer in the form before this one.
        for rest in 1..3 {
            let texts = ["fake", "here", "7", "", "one", "", "two", "three", "four"];
            assert_eq!(decoded(&texts[..7 + rest]), None);
        }
        assert_eq!(decoded(&["fake", "here", "7", ""]), None);
    }
}
