//! Format: magic, version fingerprint, UTF-8 relative path, checksum.
//! Neither digest is an authority. Even a freshly fabricated record must
//! pass component validation and the current provider's access checks.
use super::{Error, Prior, PrivateFile, PrivateFolder, Result};

const MAGIC: &[u8; 4] = b"SDB1";
const MAX: usize = MAGIC.len() + 2 * blake3::OUT_LEN + sumi_proto::PATH_MAX - "/data/".len();

fn fingerprint(v: Prior<'_>) -> blake3::Hash {
    // Kura's service ID derives from the pool UUID and volume ID. Keep
    // both it and the object ID even when a replacement has the same bytes.
    let mut hash = blake3::Hasher::new();
    hash.update(&v.service.to_le_bytes());
    hash.update(&v.file.to_le_bytes());
    hash.update(&v.mtime_ns.to_le_bytes());
    hash.update(v.bytes);
    hash.finalize()
}

impl PrivateFile {
    pub(in crate::document) fn bookmark(&self, v: Prior<'_>) -> Vec<u8> {
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(fingerprint(v).as_bytes());
        if !self.folder.path().is_empty() {
            bytes.extend_from_slice(self.folder.path().as_bytes());
            bytes.push(b'/');
        }
        bytes.extend_from_slice(self.name.as_bytes());
        let sum = blake3::hash(&bytes);
        bytes.extend_from_slice(sum.as_bytes());
        bytes
    }

    pub(in crate::document) fn from_bookmark(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX {
            return Err(Error::TooLarge);
        }
        let (body, checksum) = bytes
            .split_last_chunk::<{ blake3::OUT_LEN }>()
            .ok_or(Error::Invalid)?;
        if blake3::hash(body).as_bytes() != checksum {
            return Err(Error::Invalid);
        }
        let (digest, path) = body
            .strip_prefix(MAGIC)
            .and_then(|b| b.split_first_chunk::<{ blake3::OUT_LEN }>())
            .ok_or(Error::Invalid)?;
        let mut segments = std::str::from_utf8(path)
            .map_err(|_| Error::Invalid)?
            .split('/');
        let name = segments.next_back().ok_or(Error::Invalid)?;
        let folder = segments.try_fold(PrivateFolder::default(), |at, s| at.child(s))?;
        let mut file = folder.file(name)?;
        file.expected = Some(blake3::Hash::from_bytes(*digest));
        Ok(file)
    }

    pub(super) fn check(&self, v: Option<Prior<'_>>) -> Result<()> {
        if let Some(expected) = self.expected
            && v.map(fingerprint) != Some(expected)
        {
            return Err(Error::Stale);
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::document::{
        Document,
        selected::{File, Files, Selected},
    };
    use std::{
        fs,
        time::{Duration, UNIX_EPOCH},
    };

    #[test]
    fn checksum_never_authorises_a_path() {
        for path in [
            "",
            "/tmp/file",
            "../etc",
            "a//b",
            "a/../b",
            "a/.",
            "a/",
            ".state",
            "a\\b",
        ] {
            let mut bytes = MAGIC.to_vec();
            bytes.extend_from_slice(&[0; 32]);
            bytes.extend_from_slice(path.as_bytes());
            let sum = blake3::hash(&bytes);
            bytes.extend_from_slice(sum.as_bytes());
            assert!(matches!(
                PrivateFile::from_bookmark(&bytes),
                Err(Error::Invalid)
            ));
        }
        assert!(matches!(
            PrivateFile::from_bookmark(&[0; MAX + 1]),
            Err(Error::TooLarge)
        ));
    }

    #[test]
    fn only_a_current_private_version_can_be_reopened() {
        let root = std::env::temp_dir().join(format!(
            "sumi-bookmark-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::create_dir(&root).unwrap();
        let mut files = Files::for_preview(root.clone());
        let folder = files
            .create_folder(&PrivateFolder::default(), "一")
            .unwrap();
        let path = root.join("一/doc");
        let text = b"this file body does not belong in the persisted token";
        fs::write(&path, text).unwrap();
        let stamp = fs::metadata(&path).unwrap().modified().unwrap();
        let mut doc =
            Document::open(&mut files, File::Private(folder.file("doc").unwrap())).unwrap();
        let token = doc.bookmark().unwrap();
        assert!(!token.windows(text.len()).any(|s| s == text));
        let mut fresh = Files::for_preview(root.clone());
        let handle = fresh.restore(&token).unwrap();
        let opened = Document::open(&mut fresh, handle).unwrap();
        assert_eq!(opened.version(), doc.version());
        assert_eq!(opened.bookmark().unwrap(), token);
        let selected = Selected::read(fs::File::open(&path).unwrap(), "file").unwrap();
        let external = Document::open(&mut fresh, File::Selected(selected)).unwrap();
        assert_eq!(external.bookmark(), Err(Error::Denied));
        doc.uncertain = true;
        assert_eq!(doc.bookmark(), Err(Error::Uncertain));
        for n in 0..token.len() {
            assert!(fresh.restore(&token[..n]).is_err());
            let mut corrupted = token.clone();
            corrupted[n] ^= 1;
            assert!(fresh.restore(&corrupted).is_err());
        }
        let pending = fresh.restore(&token).unwrap();
        let set_time = |t| {
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(t)
                .unwrap()
        };
        fs::write(&path, vec![42; text.len()]).unwrap();
        set_time(stamp);
        assert!(matches!(
            Document::open(&mut fresh, pending),
            Err(Error::Stale)
        ));
        assert!(matches!(fresh.restore(&token), Err(Error::Stale)));
        fs::write(&path, text).unwrap();
        set_time(UNIX_EPOCH + Duration::from_secs(12345));
        assert!(matches!(fresh.restore(&token), Err(Error::Stale)));
        set_time(stamp);
        assert!(fresh.restore(&token).is_ok());
        fs::rename(&path, root.join("old")).unwrap();
        assert!(fresh.restore(&token).is_err());
        fs::write(&path, text).unwrap();
        set_time(stamp);
        assert!(matches!(fresh.restore(&token), Err(Error::Stale)));
        fs::remove_dir_all(root).unwrap();
    }
}
