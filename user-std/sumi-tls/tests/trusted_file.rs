//! Checks `third_party/mozilla-certs/trusted.pem`, which Sumi has as
//! `/sys/share/certs/trusted.pem`, against the crate it was written from (phase 12 https design
//! §5.1).

use std::collections::BTreeSet;
use std::fs;

use rustls::RootCertStore;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;

/// The program that writes the file.
#[allow(dead_code)] // Its `main`.
#[path = "../examples/write_trusted.rs"]
mod write_trusted;

const FILE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../third_party/mozilla-certs/trusted.pem"
);
const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
const END: &str = "-----END CERTIFICATE-----";

fn file() -> String {
    fs::read_to_string(FILE).unwrap_or_else(|e| panic!("{FILE}: {e}"))
}

/// A certificate, with the lines between the one before it and its own first line.
struct Entry {
    notes: Vec<String>,
    certificate: CertificateDer<'static>,
}

impl Entry {
    /// The rest of the one line that starts with `label`, if there is one.
    fn note(&self, label: &str) -> Option<&str> {
        let mut found = self
            .notes
            .iter()
            .filter_map(|line| line.strip_prefix(label));
        let first = found.next();
        assert_eq!(found.next(), None, "{label} twice: {:?}", self.notes);
        first
    }
}

fn entries(text: &str) -> Vec<Entry> {
    text.split_inclusive(&format!("{END}\n"))
        .map(|part| {
            let (notes, _) = part
                .split_once(BEGIN)
                .expect("text after the last certificate");
            Entry {
                notes: notes.lines().map(String::from).collect(),
                certificate: CertificateDer::from_pem_slice(part.as_bytes()).unwrap(),
            }
        })
        .collect()
}

/// A trust anchor as one comparable value: subject, public key, name limit.
type Anchor = (Vec<u8>, Vec<u8>, Option<Vec<u8>>);

/// The limit `Names: NAME` stands for, as a trust anchor holds it: the content of an X.509
/// `NameConstraints` that permits the DNS names under `NAME`.
fn limit(name: &str) -> Vec<u8> {
    let len = u8::try_from(name.len()).unwrap();
    let mut der = vec![0xa0, len + 4, 0x30, len + 2, 0x82, len];
    der.extend(name.as_bytes());
    der
}

/// Every byte is as the program writes it: the names and the lines at the top too.
#[test]
fn the_file_is_as_it_was_written() {
    assert!(
        file() == write_trusted::list(),
        "the file is not what write_trusted writes: write it again (SUMI.md)"
    );
}

/// 121 certificates, each with a name and with the SHA-256 beside it. Every line with dashes is
/// a marker, as the library's reader asks.
#[test]
fn every_certificate_has_its_fingerprint() {
    let text = file();
    for line in text.lines().filter(|line| line.contains("-----")) {
        assert!(line == BEGIN || line == END, "{line}");
    }
    let entries = entries(&text);
    assert_eq!(entries.len(), 121);
    for entry in &entries {
        let name = entry.note("# Name: ").expect("a name");
        let hash = ring::digest::digest(&ring::digest::SHA256, &entry.certificate);
        let hash: Vec<String> = hash.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(entry.note("# SHA-256: "), Some(&*hash.join(":")), "{name}");
    }
}

/// The trust anchors of the file, limits included, are those of the pinned crate.
#[test]
fn every_certificate_is_mozillas_anchor() {
    let ours: BTreeSet<Anchor> = entries(&file())
        .into_iter()
        .map(|entry| {
            let limit = entry.note("Names: ").map(limit);
            let mut store = RootCertStore::empty();
            store.add(entry.certificate).unwrap();
            let anchor = store.roots.pop().unwrap();
            let own = anchor.name_constraints.map(|der| der.to_vec());
            (
                anchor.subject.to_vec(),
                anchor.subject_public_key_info.to_vec(),
                limit.or(own),
            )
        })
        .collect();
    let mozillas: BTreeSet<Anchor> = webpki_roots::TLS_SERVER_ROOTS
        .iter()
        .map(|anchor| {
            (
                anchor.subject.to_vec(),
                anchor.subject_public_key_info.to_vec(),
                anchor.name_constraints.as_ref().map(|der| der.to_vec()),
            )
        })
        .collect();
    assert!(
        ours == mozillas,
        "the file is not the crate's: write it again (SUMI.md)"
    );
}

/// Mozilla limits one authority, to the names under `.tr`.
#[test]
fn one_authority_is_limited() {
    let text = file();
    let limits: Vec<&str> = text.lines().filter(|l| l.starts_with("Names:")).collect();
    assert_eq!(limits, ["Names: .tr"]);
}
