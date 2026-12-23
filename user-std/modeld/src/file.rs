//! The administrator's file of models, read again when it has changed.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::SystemTime;

use modeld::models::{FILE_MAX, List};

use crate::questions::Listed;

/// `/etc/models.toml`, or a file like it.
pub struct ModelsFile {
    path: PathBuf,
    /// The size of the file that was read, and the time of its last change. None if there is none,
    /// or if it could not be read and must be tried again.
    stamp: Option<(u64, Option<SystemTime>)>,
    listed: Listed,
}

impl ModelsFile {
    /// The file at `path`, which is not looked at yet.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        ModelsFile {
            path: path.into(),
            stamp: None,
            listed: Rc::new(Ok(List::default())),
        }
    }

    /// The models that the file lists now. A missing file lists none. Also why it cannot be read as a
    /// whole, for the log, if that has not been told before.
    ///
    /// What the file listed before does not stand in for one that cannot be read: a question must not
    /// go to a server that the administrator has just taken out.
    pub fn now(&mut self) -> (Listed, Option<String>) {
        let listed = match self.read_if_changed() {
            Ok(None) => return (self.listed.clone(), None),
            Ok(Some(listed)) => listed,
            Err(e) => {
                self.stamp = None;
                match e.kind() {
                    ErrorKind::NotFound => Ok(List::default()),
                    kind => Err(format!("the list of models cannot be read: {kind}")),
                }
            }
        };
        let news = listed
            .as_ref()
            .err()
            .filter(|why| self.listed.as_ref().as_ref().err() != Some(*why))
            .cloned();
        self.listed = Rc::new(listed);
        (self.listed.clone(), news)
    }

    /// What the file holds, or none if it is the one that was read before.
    fn read_if_changed(&mut self) -> io::Result<Option<Result<List, String>>> {
        let found = fs::metadata(&self.path)?;
        let stamp = Some((found.len(), found.modified().ok()));
        if self.stamp == stamp {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        // One byte too many shows that the file is too long.
        File::open(&self.path)?
            .take(FILE_MAX as u64 + 1)
            .read_to_end(&mut bytes)?;
        self.stamp = stamp;
        Ok(Some(parse(&bytes)))
    }
}

fn parse(bytes: &[u8]) -> Result<List, String> {
    match str::from_utf8(bytes) {
        Ok(text) => List::parse(text),
        // The end of what was read may be half a letter. The length is what is wrong with it.
        Err(_) if bytes.len() > FILE_MAX => List::parse(&String::from_utf8_lossy(bytes)),
        Err(_) => Err("the list of models is not a text in UTF-8".into()),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use modeld::models::Found;

    use super::*;

    const MAC: &str = "[model.mac]\nkind = \"chat-completions\"\naddress = \"https://a.test/v1\"\n\
                       model = \"m\"\nplace = \"My Mac\"\n";

    /// A file of this test's own, gone with it.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let file = format!("modeld-{name}-{}.toml", std::process::id());
            Scratch(std::env::temp_dir().join(file))
        }

        /// Writes the file, with a time of its last change that only `at` has.
        fn write(&self, bytes: &[u8], at: u64) {
            fs::write(&self.0, bytes).unwrap();
            let time = SystemTime::UNIX_EPOCH + Duration::from_secs(at);
            let file = File::options().write(true).open(&self.0).unwrap();
            file.set_modified(time).unwrap();
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
            let _ = fs::remove_dir(&self.0);
        }
    }

    fn has(listed: &Listed, name: &str) -> bool {
        listed
            .as_ref()
            .as_ref()
            .is_ok_and(|list| matches!(list.find(name), Found::Good(_)))
    }

    #[test]
    fn the_file_is_read_when_it_has_changed() {
        let scratch = Scratch::new("changed");
        let mut file = ModelsFile::new(&scratch.0);
        let (none, news) = file.now();
        assert_eq!((none.as_ref(), news), (&Ok(List::default()), None));

        scratch.write(MAC.as_bytes(), 1);
        let (listed, news) = file.now();
        assert!(has(&listed, "mac") && news.is_none());
        // Not read again.
        assert!(Rc::ptr_eq(&listed, &file.now().0));
        // Another time, and then another size.
        scratch.write(MAC.replace("mac", "cam").as_bytes(), 2);
        assert!(has(&file.now().0, "cam"));
        scratch.write(MAC.replace("mac", "laptop").as_bytes(), 2);
        assert!(has(&file.now().0, "laptop"));

        fs::remove_file(&scratch.0).unwrap();
        assert_eq!(file.now().0.as_ref(), &Ok(List::default()));
        scratch.write(MAC.as_bytes(), 1);
        assert!(has(&file.now().0, "mac"));
    }

    #[test]
    fn a_file_that_cannot_be_read_has_a_reason() {
        let scratch = Scratch::new("bad");
        let mut file = ModelsFile::new(&scratch.0);
        scratch.write(MAC.as_bytes(), 1);
        assert!(has(&file.now().0, "mac"));
        let mut long = "#".repeat(FILE_MAX).into_bytes();
        long.extend("é".bytes());
        for (at, bytes, why) in [
            (
                2,
                &b"[model\n"[..],
                "the list of models cannot be read at line 1",
            ),
            (
                3,
                &b"# \xff\n"[..],
                "the list of models is not a text in UTF-8",
            ),
            (4, &long, "the list of models is longer than 64 KiB"),
        ] {
            scratch.write(bytes, at);
            let (listed, news) = file.now();
            assert_eq!(listed.as_ref(), &Err(why.to_owned()));
            assert_eq!(news.as_deref(), Some(why));
            // Told once.
            assert_eq!(file.now(), (listed, None));
        }
        scratch.write(MAC.as_bytes(), 5);
        assert!(has(&file.now().0, "mac"));

        // A failure to read is tried again each time, and also told once.
        fs::remove_file(&scratch.0).unwrap();
        fs::create_dir(&scratch.0).unwrap();
        let (listed, news) = file.now();
        assert!(listed.is_err() && news.is_some());
        assert_eq!(file.now(), (listed, None));
        fs::remove_dir(&scratch.0).unwrap();
        assert_eq!(file.now(), (Rc::new(Ok(List::default())), None));
    }
}
