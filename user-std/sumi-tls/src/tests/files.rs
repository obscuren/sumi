//! What the files may hold, and that anything else gives no configuration (phase 12 https design
//! §5.1, §5.2).

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use super::{System, cert, odd_key};
use crate::trust::{Authorities, key_bits};
use crate::{Error, client_config, client_config_with};

/// How many certificates `text` gives as `trusted.pem`, in each folder and as the file a program
/// names, which must agree.
fn read(text: impl AsRef<[u8]>) -> usize {
    let text = text.as_ref();
    let count = |system: System, roots: Option<&str>| {
        let roots = roots.map(|name| system.root.join(name));
        let read = system.places.read(roots.as_deref()).unwrap();
        (read.trusted.len(), read.blocked.len())
    };
    let (n, _) = count(System::new().with("trusted.pem", text), None);
    let added = count(System::new().with("trusted/x.pem", text), None);
    assert_eq!(added, (2 + n, 0), "in `trusted`, beside A and B");
    let (_, blocked) = count(System::new().with("blocked/x.pem", text), None);
    assert_eq!(blocked, n, "in `blocked`");
    let named = count(System::new().with("mine.pem", text), Some("mine.pem"));
    assert_eq!(named, (n, 0), "as the file named");
    n
}

/// `text` is refused at each of those four places, for a reason with `why` in it, and the message
/// names the file.
fn refused(text: impl AsRef<[u8]>, why: &str) {
    for (path, roots) in [
        ("trusted.pem", None),
        ("trusted/x.pem", None),
        ("blocked/x.pem", None),
        ("mine.pem", Some("mine.pem")),
    ] {
        let system = System::new().with(path, text.as_ref());
        let result = match roots {
            None => system.config(),
            Some(file) => system.config_with(file),
        };
        says(result.err(), &system.root.join(path), why);
    }
}

fn says(error: Option<Error>, path: &Path, why: &str) {
    let text = error.expect("a configuration was made").to_string();
    let start = format!("cannot use {}: ", path.display());
    let rest = text.strip_prefix(&start);
    let rest = rest.unwrap_or_else(|| panic!("{text:?} does not start with {start:?}"));
    assert!(rest.contains(why), "{rest:?} does not say {why:?}");
}

#[test]
fn a_file_with_one_certificate() {
    assert_eq!(read(cert("root-a")), 1);
}

#[test]
fn a_file_with_two_certificates() {
    assert_eq!(read(cert("root-a") + &cert("root-b-rsa")), 2);
}

#[test]
fn a_file_from_windows() {
    assert_eq!(read(cert("root-a").replace('\n', "\r\n")), 1);
}

#[test]
fn a_file_without_a_last_newline() {
    assert_eq!(read(cert("root-a").trim_end()), 1);
}

#[test]
fn blanks_after_a_marker() {
    assert_eq!(read(cert("root-a").replace("-----\n", "----- \t\n")), 1);
}

/// Before, between and after, also in an encoding that is not UTF-8.
#[test]
fn text_around_the_certificates() {
    let mut text = b"Our authority, caf\xe9\nNames: anything\n\n".to_vec();
    text.extend(cert("root-a").as_bytes());
    text.extend(b"-- the other --\n");
    text.extend(cert("root-b-rsa").as_bytes());
    text.extend(b"the end");
    // `trusted.pem` alone gives `Names:` a meaning.
    let system = System::new()
        .with("trusted/x.pem", &text)
        .with("blocked/x.pem", &text)
        .with("mine.pem", &text);
    let read_all = system.places.read(None).unwrap();
    assert_eq!((read_all.trusted.len(), read_all.blocked.len()), (1, 2));
    system.config_with("mine.pem").unwrap();
    let text = String::from_utf8_lossy(&text).replace("Names: anything\n", "");
    assert_eq!(read(text), 2);
}

#[test]
fn an_empty_file() {
    refused("", "it holds no certificate");
}

#[test]
fn a_file_without_a_certificate() {
    refused("only words\n", "it holds no certificate");
}

#[test]
fn a_misspelled_marker() {
    let good = cert("root-a");
    for wrong in [
        "BEGIN CERTIFICAT",
        "BEGIN TRUSTED CERTIFICATE",
        "begin certificate",
    ] {
        refused(good.replace("BEGIN CERTIFICATE", wrong), "line 1: ");
    }
    refused(good.replace("END CERTIFICATE", "END CERTIFICAT"), "-----");
    refused(good.replace("-----BEGIN", "----BEGIN"), "-----");
    // Beside a good one too: what it was meant to do would be lost.
    refused(cert("root-b") + &good.replace("BEGIN", "BEGN"), "-----");
}

#[test]
fn a_marker_after_a_blank() {
    refused(format!(" {}", cert("root-a")), "line 1: ");
}

#[test]
fn another_kind_of_block() {
    let key = fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/certs/server.key"
    ))
    .unwrap();
    refused([cert("root-a").into_bytes(), key].concat(), "-----");
}

#[test]
fn a_missing_end() {
    let good = cert("root-a");
    let (cut, _) = good.split_once("-----END").unwrap();
    refused(cut, "no end");
    refused(cut.to_owned() + &good, "-----BEGIN CERTIFICATE-----");
}

#[test]
fn an_end_without_a_beginning() {
    refused(
        cert("root-a") + "-----END CERTIFICATE-----\n",
        "-----END CERTIFICATE-----",
    );
}

#[test]
fn a_body_that_is_not_base64() {
    let good = cert("root-a");
    refused(good.replacen("MII", "M!I", 1), "cannot be read");
}

/// Base64, but of something else, of nothing and of a certificate's first part.
#[test]
fn a_body_that_is_no_certificate() {
    let block =
        |body: &str| format!("-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n");
    refused(block("aGVsbG8gd29ybGQ="), "cannot be read");
    refused(block(""), "cannot be read");
    let good = cert("root-a");
    refused(block(good.lines().nth(1).unwrap()), "cannot be read");
    // A good one before it does not hide it.
    refused(good + &block("aGVsbG8gd29ybGQ="), "cannot be read");
}

/// It could be neither blocked nor found among the blocked.
#[test]
fn a_certificate_without_a_usable_key() {
    const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut base64 = String::new();
    for part in odd_key().chunks(3) {
        let mut three = [0; 3];
        three[..part.len()].copy_from_slice(part);
        let bits = u32::from_be_bytes([0, three[0], three[1], three[2]]);
        for i in 0..4 {
            let digit = DIGITS[(bits >> (18 - 6 * i) & 63) as usize];
            base64.push(if i > part.len() { '=' } else { digit.into() });
        }
    }
    let block = format!("-----BEGIN CERTIFICATE-----\n{base64}\n-----END CERTIFICATE-----\n");
    refused(block, "no public key");
}

/// A block whose markers are not even near enough to be refused for their dashes. After a good
/// one it would be lost without a word.
#[test]
fn a_broken_block_after_a_good_one() {
    let (good, other) = (cert("root-a"), cert("root-b"));
    let line = format!("line {}: ", good.lines().count() + 1);
    for dashes in ["----", "\u{2014}", "\u{2013}\u{2013}", ""] {
        refused(good.clone() + &other.replace("-----", dashes), &line);
    }
    // One wrong marker alone.
    let (body, _) = other.split_once("-----END").unwrap();
    let end = format!("line {}: ", good.lines().count() + body.lines().count() + 1);
    refused(format!("{good}{body}----END CERTIFICATE----\n"), &end);
    refused(good.clone() + "----END CERTIFICATE----\n", &line);
    // UTF-16, as some Windows programs save text, in either order of the bytes.
    for bytes in [u16::to_le_bytes, u16::to_be_bytes] {
        let wide: Vec<u8> = other.encode_utf16().flat_map(bytes).collect();
        refused([good.as_bytes(), &wide].concat(), &line);
        refused(wide, "line 1: ");
    }
}

#[test]
fn a_missing_file_or_folder() {
    for path in ["trusted.pem", "trusted", "blocked"] {
        let system = System::new();
        let gone = system.root.join(path);
        fs::rename(&gone, system.root.join("elsewhere")).unwrap();
        says(system.config().err(), &gone, "");
    }
    let system = System::new();
    says(
        system.config_with("none.pem").err(),
        &system.root.join("none.pem"),
        "",
    );
}

/// A name that leads nowhere, and a folder with a file's name.
#[test]
fn an_unreadable_file() {
    for dir in ["trusted", "blocked"] {
        let system = System::new();
        let path = system.root.join(dir).join("x.pem");
        std::os::unix::fs::symlink("nowhere", &path).unwrap();
        says(system.config().err(), &path, "");
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        says(system.config().err(), &path, "");
    }
}

#[test]
fn another_name_is_ignored_in_trusted() {
    let system = System::new()
        .with("trusted/README", "words")
        .with("trusted/x.PEM", "-----BEGIN")
        .with("trusted/x.pem.bak", cert("root-b-rsa"));
    fs::create_dir(system.root.join("trusted/more")).unwrap();
    assert_eq!(system.places.read(None).unwrap().trusted.len(), 2);
}

#[test]
fn another_name_is_refused_in_blocked() {
    for name in ["README", "x.PEM", "x.pem.bak", "x.crt", ".hidden"] {
        let system = System::new().with(&format!("blocked/{name}"), cert("root-b"));
        let path = system.places.blocked_dir.join(name);
        says(system.config().err(), &path, "does not end in .pem");
    }
}

#[test]
fn a_folder_in_blocked_is_refused() {
    let system = System::new();
    let path = system.places.blocked_dir.join("more");
    fs::create_dir(&path).unwrap();
    says(system.config().err(), &path, "does not end in .pem");
}

/// The file a program names stands in place of what the system trusts, faults included, but not
/// of what it blocks.
#[test]
fn a_named_file_needs_only_the_blocked_folder() {
    let system = System::bare().with("mine.pem", cert("root-a"));
    let blocked = &system.places.blocked_dir;
    says(system.config_with("mine.pem").err(), blocked, "");
    fs::create_dir(blocked).unwrap();
    system.config_with("mine.pem").unwrap();
    let system = system.with("blocked/empty.pem", "");
    let path = system.places.blocked_dir.join("empty.pem");
    says(
        system.config_with("mine.pem").err(),
        &path,
        "no certificate",
    );
}

/// The limits of the trusted ones, in their order.
fn limits(trusted_file: &str) -> Result<Vec<Option<Vec<u8>>>, String> {
    let system = System::new().with("trusted.pem", trusted_file);
    let read = system.places.read(None).map_err(|e| e.to_string())?;
    let limit = |a: rustls::pki_types::TrustAnchor| a.name_constraints.map(|der| der.to_vec());
    Ok(read.trusted.into_iter().map(limit).collect())
}

#[test]
fn a_limit_holds_for_the_next_certificate_only() {
    let (a, b) = (cert("root-a"), cert("root-b"));
    let turkish = b"\xa0\x07\x30\x05\x82\x03.tr".to_vec();
    let read = limits(&format!("{a}Names: .tr\nwords\n{b}{a}"));
    assert_eq!(read, Ok(vec![None, Some(turkish), None]));
}

/// A limit that could not be applied is never passed over.
#[test]
fn any_other_limit_is_refused() {
    let (a, b) = (cert("root-a"), cert("root-b"));
    for line in [
        "Names: .de",
        "Names:.tr",
        "Names:",
        " Names: .tr",
        "Names: .tr, .de",
    ] {
        let error = limits(&format!("{line}\n{a}")).unwrap_err();
        assert!(error.contains("line 1: "), "{line:?}: {error}");
    }
    for text in [
        format!("{a}Names: .tr\n"),
        format!("Names: .tr\nNames: .tr\n{b}"),
    ] {
        assert!(limits(&text).unwrap_err().contains("Names:"));
    }
}

/// The real list gives Mozilla's own trust anchors, the limit of the one for `.tr` included.
#[test]
fn the_systems_list_gives_mozillas_authorities() {
    let list = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../third_party/mozilla-certs/trusted.pem"
    );
    let system = System::new().with("trusted.pem", fs::read(list).unwrap());
    let Authorities { trusted, .. } = system.places.read(None).unwrap();
    assert_eq!(trusted.len(), webpki_roots::TLS_SERVER_ROOTS.len());
    let set = |anchors: &[rustls::pki_types::TrustAnchor]| -> BTreeSet<String> {
        anchors.iter().map(|anchor| format!("{anchor:?}")).collect()
    };
    assert!(set(&trusted) == set(webpki_roots::TLS_SERVER_ROOTS));
}

/// Without Sumi's files, as here, there is no configuration. This also holds the paths.
#[test]
fn the_system_has_its_files_at_fixed_places() {
    says(
        client_config().err(),
        Path::new("/sys/share/certs/trusted.pem"),
        "",
    );
    let system = System::new();
    let named = client_config_with(&system.places.trusted_file);
    says(named.err(), Path::new("/etc/certs/blocked"), "");
}

/// The key is the BIT STRING alone: the same key beside another spelling of its algorithm is the
/// same. Whatever else stands there is no key.
#[test]
fn a_key_is_found_by_its_bits() {
    let key = |algorithm: &[u8], bits: &[u8]| [algorithm, bits].concat();
    let bits = b"\x03\x04\x00KEY";
    let plain = key(b"\x30\x03\x06\x01\x2a", bits);
    let with_null = key(b"\x30\x05\x06\x01\x2a\x05\x00", bits);
    assert_eq!(key_bits(&plain), Some(&b"KEY"[..]));
    assert_eq!(key_bits(&with_null), Some(&b"KEY"[..]));
    let long = [b"\x30\x00\x03\x81\x81\x00".to_vec(), vec![7; 128]].concat();
    assert_eq!(key_bits(&long), Some(&[7; 128][..]));
    for bad in [
        &b""[..],
        b"\x30",
        b"\x30\x00",
        b"\x30\x00\x04\x04\x00KEY",     // not a BIT STRING
        b"\x30\x00\x03\x04\x01KEY",     // a bit too few
        b"\x30\x00\x03\x01\x00",        // no bits
        b"\x30\x00\x03\x00",            // not even their count
        b"\x30\x00\x03\x05\x00KEY",     // ends early
        b"\x30\x00\x03\x04\x00KEY\x00", // something after it
        b"\x30\x00\x03\x81\x04\x00KEY", // a length in more bytes than it needs
        b"\x30\x00\x03\x80\x00KEY",     // a length that is not said
        b"\x30\x00\x03\x83\x00\x00\x04\x00KEY",
    ] {
        assert_eq!(key_bits(bad), None, "{bad:x?}");
    }
}
