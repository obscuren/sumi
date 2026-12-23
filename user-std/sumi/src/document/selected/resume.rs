//! Single-document handoff for an opted-in installation. The launch nonce
//! correlates sessions. It never grants access to the named document.
use super::{Document, Error, File, Files, Result};
#[cfg(target_os = "sumi")]
use std::os::sumi::fs::OpenOptionsExt;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    path::Path,
};

const NAME: &str = ".sumi-resume";
const MAGIC: &[u8; 4] = b"SDR1";
const NONCE: usize = 64;
const LIMIT: usize = 1200;

fn nonce(value: &str) -> Result<&str> {
    if value.len() != NONCE
        || !value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(Error::Invalid);
    }
    Ok(value)
}

/// Save one clean private document at session shutdown. Pass None for
/// no document. Only the broker's opted-in next session nonce enables
/// publication. Use once per launch, with a fresh nonce per publication.
pub fn remember(doc: Option<&Document<File>>) -> Result<()> {
    save(
        Path::new("/data"),
        std::env::var("SUMI_NEXT_BOOKMARK").ok().as_deref(),
        doc,
    )
}

impl Files {
    /// Restore only the preceding matched session. The handle still has
    /// to pass the same private version check when the document is opened.
    pub fn resume(&mut self) -> Result<Option<File>> {
        let prior = std::env::var("SUMI_PRIVATE_BOOKMARK").ok();
        let next = std::env::var("SUMI_NEXT_BOOKMARK").ok();
        load(
            self,
            Path::new("/data"),
            matched(prior.as_deref(), next.as_deref())?,
        )
    }
}

fn matched<'a>(prior: Option<&'a str>, next: Option<&str>) -> Result<Option<&'a str>> {
    let (Some(prior), Some(next)) = (prior, next) else {
        return Ok(None);
    };
    if nonce(prior)? == nonce(next)? {
        return Err(Error::Invalid);
    }
    Ok(Some(prior))
}

fn save(root: &Path, next: Option<&str>, doc: Option<&Document<File>>) -> Result<()> {
    let Some(next) = next else {
        return Ok(());
    };
    let next = nonce(next)?;
    let mut record = MAGIC.to_vec();
    record.extend_from_slice(next.as_bytes());
    if let Some(doc) = doc {
        let token = doc.bookmark()?;
        // Closing a tab may be much later than its last successful read.
        // Confirm that the installation can still read that same version.
        #[cfg(unix)]
        let mut current = Files::for_preview(root.to_owned());
        #[cfg(target_os = "sumi")]
        let mut current = Files::default();
        current.restore(&token)?;
        record.extend_from_slice(&token);
    }
    let sum = blake3::hash(&record);
    record.extend_from_slice(sum.as_bytes());
    if record.len() > LIMIT {
        return Err(Error::TooLarge);
    }

    // Exclusive staging in this directory prevents following a link or
    // trampling an interrupted publication from a different launch.
    let tmp = root.join(format!("{NAME}.{next}.new"));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|_| Error::Failed)?;
    if file
        .write_all(&record)
        .and_then(|_| file.sync_all())
        .and_then(|_| fs::rename(&tmp, root.join(NAME)))
        .is_err()
    {
        drop(file);
        let _ = fs::remove_file(tmp);
        return Err(Error::Failed);
    }
    // Kura sync on the writable connection commits the rename as well.
    #[cfg(target_os = "sumi")]
    file.sync_all().map_err(|_| Error::Uncertain)?;
    #[cfg(unix)]
    fs::File::open(root)
        .and_then(|dir| dir.sync_all())
        .map_err(|_| Error::Uncertain)?;
    Ok(())
}

fn load(files: &mut Files, root: &Path, prior: Option<&str>) -> Result<Option<File>> {
    let Some(prior) = prior else {
        return Ok(None);
    };
    let prior = nonce(prior)?;
    let path = root.join(NAME);
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Ok(m) if m.is_file() => (),
        _ => return Err(Error::Denied),
    }
    let mut record = Vec::new();
    fs::File::open(path)
        .map_err(|_| Error::Denied)?
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut record)
        .map_err(|_| Error::Failed)?;
    if record.len() > LIMIT {
        return Err(Error::TooLarge);
    }
    let (body, sum) = record
        .split_last_chunk::<{ blake3::OUT_LEN }>()
        .ok_or(Error::Invalid)?;
    if blake3::hash(body).as_bytes() != sum {
        return Err(Error::Invalid);
    }
    let (saved, token) = body
        .strip_prefix(MAGIC)
        .and_then(|b| b.split_first_chunk::<NONCE>())
        .ok_or(Error::Invalid)?;
    if saved != prior.as_bytes() || token.is_empty() {
        return Ok(None);
    }
    files.restore(token).map(Some)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::document::selected::Selected;
    #[test]
    fn only_a_matching_opted_in_session_can_restore_a_private_document() {
        let root = std::env::temp_dir().join(format!(
            "sumi-resume-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir(&root).unwrap();
        let mut files = Files::for_preview(root.clone());
        files.choose("memo").unwrap();
        let text = b"this private content must never enter a session record";
        let doc = Document::save_as(&mut files, None, text, |_| false).unwrap();
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        assert_eq!(matched(Some(&a), None), Ok(None));
        assert_eq!(matched(None, Some(&b)), Ok(None));
        assert_eq!(matched(Some(&a), Some(&a)), Err(Error::Invalid));
        assert_eq!(matched(Some(&a), Some(&b)), Ok(Some(a.as_str())));
        let path = root.join(NAME);
        save(&root, None, Some(&doc)).unwrap();
        assert!(!path.exists());
        assert!(load(&mut files, &root, Some(&a)).unwrap().is_none());
        for v in ["", "0", &"A".repeat(64), &"a".repeat(65), &"z".repeat(64)] {
            assert_eq!(save(&root, Some(v), Some(&doc)), Err(Error::Invalid));
            assert!(matches!(
                load(&mut files, &root, Some(v)),
                Err(Error::Invalid)
            ));
        }
        let external = Selected::read(fs::File::open(root.join("memo")).unwrap(), "memo").unwrap();
        let selected = Document::open(&mut files, File::Selected(external)).unwrap();
        assert_eq!(save(&root, Some(&a), Some(&selected)), Err(Error::Denied));
        save(&root, Some(&a), Some(&doc)).unwrap();
        let mut record = fs::read(&path).unwrap();
        assert!(!record.windows(text.len()).any(|s| s == text));
        assert_eq!(files.list().unwrap(), ["memo"]);
        assert!(load(&mut files, &root, None).unwrap().is_none());
        let h = load(&mut files, &root, Some(&a)).unwrap().unwrap();
        assert_eq!(
            Document::open(&mut files, h).unwrap().identity(),
            doc.identity()
        );
        let blocked = root.join(format!("{NAME}.{b}.new"));
        fs::create_dir(&blocked).unwrap();
        assert!(save(&root, Some(&b), Some(&doc)).is_err());
        assert_eq!(fs::read(&path).unwrap(), record);
        assert!(load(&mut files, &root, Some(&b)).unwrap().is_none());
        fs::remove_dir(blocked).unwrap();
        record[4] ^= 1;
        fs::write(&path, record).unwrap();
        assert!(matches!(
            load(&mut files, &root, Some(&a)),
            Err(Error::Invalid)
        ));
        fs::write(&path, [0; LIMIT + 1]).unwrap();
        assert!(matches!(
            load(&mut files, &root, Some(&a)),
            Err(Error::TooLarge)
        ));
        save(&root, Some(&b), None).unwrap();
        assert!(load(&mut files, &root, Some(&b)).unwrap().is_none());
        assert!(load(&mut files, &root, Some(&a)).unwrap().is_none());
        fs::write(root.join("memo"), b"new contents").unwrap();
        assert_eq!(save(&root, Some(&a), Some(&doc)), Err(Error::Stale));
        assert!(load(&mut files, &root, Some(&a)).unwrap().is_none());
        fs::remove_dir_all(root).unwrap();
    }
}
