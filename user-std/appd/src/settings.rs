//! Per-user desktop preferences. An unreadable or ambiguous setting never
//! opts a user into sharing selected text. Only the issuer reads this file.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Settings {
    pub primary: bool,
}
impl Settings {
    pub fn parse(b: &[u8]) -> Option<Self> {
        if b.len() > 4096 {
            return None;
        }
        let mut primary = None;
        for l in std::str::from_utf8(b).ok()?.lines().map(str::trim) {
            if l.is_empty() || l.starts_with('#') {
                continue;
            }
            let (k, v) = l.split_once('=')?;
            match k.trim() {
                "primary" if primary.is_none() => {
                    primary = Some(match v.trim() {
                        "on" => true,
                        "off" => false,
                        _ => return None,
                    })
                }
                _ => return None,
            }
        }
        Some(Self {
            primary: primary.unwrap_or_default(),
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
