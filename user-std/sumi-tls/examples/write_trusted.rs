//! Writes `third_party/mozilla-certs/trusted.pem`, Sumi's list of trusted authorities, from the
//! source of the `webpki-roots` crate that `user-std/Cargo.lock` names. How to run it and what to
//! check then: `third_party/mozilla-certs/SUMI.md`.
//!
//! The crate's code holds only names and keys. The whole certificates are in its source, in a
//! comment before each. The limits Mozilla sets are in its code only.

use std::path::{Path, PathBuf};
use std::{env, fs};

use rustls::RootCertStore;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;

const FILE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../third_party/mozilla-certs/trusted.pem"
);
const LOCK: &str = include_str!("../../Cargo.lock");

fn main() {
    let list = list();
    fs::write(FILE, &list).unwrap_or_else(|e| panic!("{FILE}: {e}"));
    let count = webpki_roots::TLS_SERVER_ROOTS.len();
    println!("{count} certificates, {} bytes", list.len());
}

/// What the file is to hold. `tests/trusted_file.rs` compares the file with it.
pub fn list() -> String {
    let version = LOCK
        .split_once("name = \"webpki-roots\"\nversion = \"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .expect("webpki-roots in Cargo.lock")
        .0;
    let source = source_of(version);
    let mut out = format!(
        "# The authorities Mozilla trusts for websites, from the crate webpki-roots {version}.\n\
         # Written by user-std/sumi-tls/examples/write_trusted.rs: do not edit.\n\
         # Licence: CDLA-Permissive-2.0, https://cdla.dev/permissive-2-0/\n"
    );
    let mut count = 0;
    for comment in source.split("\n  /*\n").skip(1) {
        let (comment, _) = comment.split_once("\n   */").expect("the comment's end");
        let lines: Vec<&str> = comment
            .lines()
            .map(|line| line.strip_prefix("   * ").expect("a comment line"))
            .collect();
        let after = |label: &str| {
            lines
                .iter()
                .find_map(|line| line.strip_prefix(label))
                .unwrap_or_else(|| panic!("no {label:?} in {lines:?}"))
        };
        // The subject, not the label: four authorities have the label "GlobalSign".
        let name = after("Subject: ");
        let hash = after("SHA256 Fingerprint: ");
        let begin = lines.iter().position(|l| l.starts_with("-----BEGIN"));
        let pem = lines[begin.expect("a certificate")..].join("\n");
        out += &format!("\n# Name: {name}\n# SHA-256: {hash}\n");
        if let Some(limit) = limit(&pem) {
            out += &format!("# Mozilla trusts it for these names only:\nNames: {limit}\n");
        }
        out += &format!("{pem}\n");
        count += 1;
    }
    assert_eq!(count, webpki_roots::TLS_SERVER_ROOTS.len());
    out
}

/// The crate's `src/lib.rs`, where Cargo unpacked it to build this program.
fn source_of(version: &str) -> String {
    let cargo = env::var_os("CARGO_HOME").map_or_else(
        || Path::new(&env::var_os("HOME").expect("HOME")).join(".cargo"),
        PathBuf::from,
    );
    let registries = cargo.join("registry/src");
    let source = fs::read_dir(&registries)
        .unwrap_or_else(|e| panic!("{}: {e}", registries.display()))
        .map(|entry| entry.unwrap().path())
        .map(|dir| dir.join(format!("webpki-roots-{version}/src/lib.rs")))
        .find(|path| path.exists())
        .unwrap_or_else(|| panic!("no webpki-roots {version} in {}", registries.display()));
    fs::read_to_string(&source).unwrap_or_else(|e| panic!("{}: {e}", source.display()))
}

/// The one name Mozilla limits this authority to, if it does. The crate has it as the content of
/// an X.509 `NameConstraints`; one that says anything else stops the program, because `Names:`
/// could not say it.
fn limit(pem: &str) -> Option<String> {
    let mut store = RootCertStore::empty();
    let certificate = CertificateDer::from_pem_slice(pem.as_bytes()).unwrap();
    store.add(certificate).unwrap();
    let key = &store.roots[0].subject_public_key_info;
    let anchor = webpki_roots::TLS_SERVER_ROOTS
        .iter()
        .find(|anchor| anchor.subject_public_key_info == *key)
        .expect("the crate's own anchor");
    let der = anchor.name_constraints.as_deref()?;
    match der {
        [0xa0, all, 0x30, one, 0x82, len, name @ ..]
            if usize::from(*len) == name.len() && *one == len + 2 && *all == len + 4 =>
        {
            Some(String::from_utf8(name.to_vec()).unwrap())
        }
        _ => panic!("a limit that `Names:` cannot say: {der:x?}"),
    }
}
