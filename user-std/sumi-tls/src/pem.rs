//! A file of certificates (PEM), read strictly: a fault anywhere in it is an error. `rustls`'s
//! own reader passes over what it does not know, and a typing mistake would unblock an authority
//! (phase 12 https design §5.2).

use rustls::RootCertStore;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, Der, TrustAnchor};

const BEGIN: &[u8] = b"-----BEGIN CERTIFICATE-----";
const END: &[u8] = b"-----END CERTIFICATE-----";
/// What only a marker may contain. A line with one of these and any other dashes was meant as a
/// marker, and passed over as text it would lose its block without a word.
const MARKS: [&[u8]; 3] = [b"-----", b"BEGIN CERTIFICATE", b"END CERTIFICATE"];

/// The one limit Mozilla sets on an authority that its certificate does not have: names under
/// `.tr`. As its line in `trusted.pem`, and as a trust anchor holds it (the content of an X.509
/// `NameConstraints`).
const LIMIT: &[u8] = b"Names: .tr";
const LIMIT_DER: &[u8] = b"\xa0\x07\x30\x05\x82\x03.tr";

/// The authorities in `text`, at least one, or what is wrong with it. Other lines outside a pair
/// of markers are text, but with `limits` a `Names:` line there limits the next certificate.
pub fn authorities(text: &[u8], limits: bool) -> Result<Vec<TrustAnchor<'static>>, String> {
    let mut found = Vec::new();
    // The lines since the last BEGIN, until its END.
    let mut body: Option<Vec<u8>> = None;
    let mut limited = false;
    for (n, line) in text.split(|&b| b == b'\n').enumerate() {
        let wrong = |why: &str| format!("line {}: {why}", n + 1);
        let line = line.trim_ascii_end();
        if line == BEGIN && body.is_none() {
            body = Some(Vec::new());
        } else if line == END
            && let Some(body) = body.take()
        {
            let mut authority = authority(&body)
                .ok_or_else(|| wrong("the certificate before it cannot be read"))?;
            if limited {
                authority.name_constraints = Some(Der::from_slice(LIMIT_DER));
                limited = false;
            }
            found.push(authority);
        } else if line.contains(&0) {
            return Err(wrong("a NUL byte, so this is no plain text (UTF-16?)"));
        } else if MARKS
            .iter()
            .any(|mark| line.windows(mark.len()).any(|part| part == *mark))
        {
            return Err(wrong(
                "expected -----BEGIN CERTIFICATE----- and -----END CERTIFICATE-----, in pairs",
            ));
        } else if let Some(body) = &mut body {
            body.extend(line);
            body.push(b'\n');
        } else if limits && line.trim_ascii_start().starts_with(b"Names:") {
            if line != LIMIT || limited {
                return Err(wrong("a Names: line this system cannot follow"));
            }
            limited = true;
        }
    }
    if body.is_some() {
        return Err("the last certificate has no end".into());
    }
    if limited {
        return Err("no certificate after the last Names: line".into());
    }
    if found.is_empty() {
        return Err("it holds no certificate".into());
    }
    Ok(found)
}

/// The certificate whose base64 is `body`.
fn authority(body: &[u8]) -> Option<TrustAnchor<'static>> {
    let block = [BEGIN, body, END].join(&b'\n');
    let certificate = CertificateDer::from_pem_slice(&block).ok()?;
    let mut store = RootCertStore::empty();
    store.add(certificate).ok()?;
    store.roots.pop()
}
