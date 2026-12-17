//! Per-user desktop preferences. An unreadable or ambiguous setting never
//! opts a user into sharing selected text. Only the issuer reads this file.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Settings {
    pub primary: bool,
    pub reopen: bool,
    pub documents: bool,
}
/// Take one bounded snapshot per authenticated login. No component
/// receives a directory handle or unparsed home data.
pub fn appearance(home: &std::path::Path) -> String {
    use std::io::Read;
    let mut text = String::new();
    if std::fs::File::open(home.join(".sumi-appearance"))
        .and_then(|f| f.take(1025).read_to_string(&mut text))
        .is_ok()
        && sumi_gfx::appearance::Appearance::new(1)
            .update(1, 2, &text)
            .is_ok()
    {
        return text;
    }
    String::new()
}
impl Settings {
    pub fn parse(b: &[u8]) -> Option<Self> {
        if b.len() > 4096 {
            return None;
        }
        let mut primary = None;
        let mut reopen = None;
        let mut documents = None;
        for l in std::str::from_utf8(b).ok()?.lines().map(str::trim) {
            if l.is_empty() || l.starts_with('#') {
                continue;
            }
            let (k, v) = l.split_once('=')?;
            let value = match v.trim() {
                "on" => true,
                "off" => false,
                _ => return None,
            };
            match k.trim() {
                "documents" if documents.is_none() => documents = Some(value),
                "reopen" if reopen.is_none() => reopen = Some(value),
                "primary" if primary.is_none() => primary = Some(value),
                _ => return None,
            }
        }
        Some(Self {
            primary: primary.unwrap_or_default(),
            reopen: reopen.unwrap_or_default(),
            documents: reopen == Some(true) && documents == Some(true),
        })
    }
    pub fn read(home: &std::path::Path) -> Self {
        use std::io::Read;
        let mut buf = Vec::new();
        std::fs::File::open(home.join(".sumi-desktop"))
            .ok()
            .and_then(|f| f.take(4097).read_to_end(&mut buf).ok())
            .and_then(|_| Self::parse(&buf))
            .unwrap_or_default()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reopening_is_explicit_and_independent() {
        assert_eq!(
            Settings::parse(b"reopen=on\nprimary=off"),
            Some(Settings {
                primary: false,
                documents: false,
                reopen: true
            })
        );
        assert_eq!(Settings::parse(b"reopen=off\nreopen=on"), None);
        assert!(!Settings::parse(b"primary=on").unwrap().reopen);
    }
    #[test]
    fn private_documents_require_both_settings() {
        assert!(!Settings::parse(b"documents=on").unwrap().documents);
        assert!(
            Settings::parse(b"reopen=on\ndocuments=on")
                .unwrap()
                .documents
        );
        assert!(Settings::parse(b"reopen=on\ndocuments=on\ndocuments=on").is_none());
    }
    #[test]
    fn primary_sharing_requires_one_explicit_setting() {
        assert!(!Settings::parse(b"").unwrap().primary);
        assert!(Settings::parse(b"# test\nprimary = on\n").unwrap().primary);
        assert!(!Settings::parse(b"primary=off").unwrap().primary);
        for b in [
            b"primary=on\nprimary=off".as_slice(),
            b"primary=true",
            b"primary=on\ninvalid",
            b"primary=on\0",
            &[0xff],
            &[b' '; 4097],
        ] {
            assert!(Settings::parse(b).is_none());
        }
    }
}
