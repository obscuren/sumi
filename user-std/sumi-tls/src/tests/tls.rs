//! Whom a program believes, over real connections with a `rustls` server, in TLS 1.3 and in 1.2
//! (phase 12 https design §5.1, §5.4, §5.5).

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::sign::{CertifiedKey, SingleCertAndKey};
use rustls::time_provider::TimeProvider;
use rustls::version::{TLS12, TLS13};
use rustls::{ClientConfig, ClientConnection, ServerConfig, ServerConnection, Stream};

use super::{System, cert, odd_key};
use crate::{Clock, Error, explain, provider};

const UNKNOWN: &str = "the certificate is from an authority this system does not trust";
const BLOCKED: &str = "the certificate's authority is blocked in /etc/certs/blocked";
const FAILED: &str = "the secure connection failed: ";

/// The certificates a server sends, in their order: its own first.
fn chain(names: &[&str]) -> Vec<CertificateDer<'static>> {
    let one = |name: &&str| CertificateDer::from_pem_slice(cert(name).as_bytes()).unwrap();
    names.iter().map(one).collect()
}

/// Connects to a server that sends `chain`, by `name`, once with each version. The answer is the
/// same for both: that the page came, or what the person reads.
fn connect(
    config: &Arc<ClientConfig>,
    chain: Vec<CertificateDer<'static>>,
    name: &str,
) -> Result<(), String> {
    let key = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/certs/server.key");
    let key = PrivateKeyDer::from_pem_file(key).unwrap();
    connect_signed(config, chain, name, key)
}

/// The same, with a server that signs with `key`, whether it fits its certificate or not.
fn connect_signed(
    config: &Arc<ClientConfig>,
    chain: Vec<CertificateDer<'static>>,
    name: &str,
    key: PrivateKeyDer<'static>,
) -> Result<(), String> {
    let key = provider().key_provider.load_private_key(key).unwrap();
    let identity = Arc::new(SingleCertAndKey::from(CertifiedKey::new(chain, key)));
    let [new, old] = [&TLS13, &TLS12].map(|version| {
        let server = ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[version])
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(identity.clone());
        let server = Arc::new(server);
        let mut connection = ClientConnection::new(
            config.clone(),
            ServerName::try_from(name.to_owned()).unwrap(),
        )
        .unwrap();
        let result = talk(&mut connection, move |mut tcp| {
            let mut connection = ServerConnection::new(server).unwrap();
            // Fails when the client refuses: the client's side says why.
            let _ = Stream::new(&mut connection, &mut tcp).write_all(b"page");
        });
        if result.is_ok() {
            assert_eq!(connection.protocol_version(), Some(version.version));
        }
        result.map_err(|e| explain(&e).unwrap_or_else(|| panic!("no TLS failure: {e:?}")))
    });
    assert_eq!(new, old, "TLS 1.3 and TLS 1.2");
    new
}

/// Reads the page of a server that does `serve` with the connection it gets.
fn talk(
    client: &mut ClientConnection,
    serve: impl FnOnce(TcpStream) + Send + 'static,
) -> io::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut tcp = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (accepted, _) = listener.accept().unwrap();
    for end in [&tcp, &accepted] {
        end.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    }
    let server = thread::spawn(|| serve(accepted));
    let mut page = [0; 4];
    let result = Stream::new(client, &mut tcp).read_exact(&mut page);
    drop(tcp);
    server.join().unwrap();
    result.map(|()| assert_eq!(&page, b"page"))
}

/// Connects to `sumi.test` with the system's configuration.
fn visit(system: &System, names: &[&str]) -> Result<(), String> {
    connect(&system.config().unwrap(), chain(names), "sumi.test")
}

fn no(why: &str) -> Result<(), String> {
    Err(why.into())
}

#[test]
fn a_good_server() {
    let system = System::new();
    assert_eq!(visit(&system, &["good"]), Ok(()));
    assert_eq!(visit(&system, &["from-b"]), Ok(()));
    assert_eq!(visit(&system, &["from-inter", "inter"]), Ok(()));
    let config = system.config().unwrap();
    assert_eq!(connect(&config, chain(&["good"]), "127.0.0.1"), Ok(()));
}

#[test]
fn an_authority_the_admin_added() {
    let system = System::new().with("trusted.pem", cert("root-b"));
    assert_eq!(visit(&system, &["good"]), no(UNKNOWN));
    let system = system.with("trusted/a.pem", cert("root-a"));
    assert_eq!(visit(&system, &["good"]), Ok(()));
}

/// The names are those of the certificate: three at most, without `rustls`'s way to write them.
#[test]
fn a_wrong_name() {
    let config = System::new().config().unwrap();
    let see = |name, host| connect(&config, chain(&[name]), host);
    let is_for = |names| no(&format!("the certificate is for another name ({names})"));
    assert_eq!(see("good", "other.test"), is_for("sumi.test, 127.0.0.1"));
    assert_eq!(see("good", "127.0.0.2"), is_for("sumi.test, 127.0.0.1"));
    assert_eq!(see("turkish", "sumi.test"), is_for("sumi.tr"));
    let three = "a.test, *.b.test, 192.0.2.1 and 2 more";
    assert_eq!(see("many-names", "sumi.test"), is_for(three));
    assert_eq!(see("no-name", "sumi.test"), is_for("none"));
}

#[test]
fn an_unknown_authority() {
    let system = System::new().with("trusted.pem", cert("root-b"));
    assert_eq!(visit(&system, &["good"]), no(UNKNOWN));
    // The authority itself, sent along, changes nothing.
    assert_eq!(visit(&system, &["good", "root-a"]), no(UNKNOWN));
}

#[test]
fn expired_and_not_valid_yet() {
    let system = System::new();
    assert_eq!(
        visit(&system, &["expired"]),
        no("the certificate expired on Fri 1 Jan 2021")
    );
    assert_eq!(
        visit(&system, &["not-yet"]),
        no("the certificate is not valid before Fri 1 Jan 2190")
    );
}

/// Review Focus 1: a server need not send its authority, so nothing it sent is blocked.
#[test]
fn a_blocked_authority_that_was_not_sent() {
    let system = System::new().blocking("root-b");
    assert_eq!(visit(&system, &["from-b"]), no(BLOCKED));
    assert_eq!(visit(&system, &["good"]), Ok(()));
    let system = System::new().blocking("root-a");
    assert_eq!(visit(&system, &["from-inter", "inter"]), no(BLOCKED));
    assert_eq!(visit(&system, &["from-b"]), Ok(()));
}

/// An authority below another, sent and not sent. The one above it stays trusted.
#[test]
fn a_blocked_authority_below_a_trusted_one() {
    let system = System::new().blocking("inter");
    assert_eq!(visit(&system, &["from-inter", "inter"]), no(BLOCKED));
    assert_eq!(visit(&system, &["from-inter"]), no(BLOCKED));
    assert_eq!(visit(&system, &["good"]), Ok(()));
}

/// The server's own key counts as well.
#[test]
fn a_blocked_server() {
    let system = System::new().blocking("good");
    assert_eq!(visit(&system, &["good"]), no(BLOCKED));
    assert_eq!(visit(&system, &["from-b"]), no(BLOCKED), "the same key");
}

/// Review Focus 2: a renewed authority has another certificate and the same key. Blocking either
/// blocks both.
#[test]
fn a_blocked_key_in_another_certificate() {
    for (trusted, blocked) in [("root-b", "root-b-renewed"), ("root-b-renewed", "root-b")] {
        let system = System::new()
            .with("trusted.pem", cert("root-a") + &cert(trusted))
            .with("trusted/b.pem", cert(trusted))
            .blocking(blocked);
        assert_eq!(visit(&system, &["from-b"]), no(BLOCKED));
    }
}

/// Review Focus 2: B's key, signed by A too. A is trusted, B is blocked, and the way over A is
/// good but for that.
#[test]
fn a_blocked_key_through_a_second_trusted_path() {
    let system = System::new().with("trusted.pem", cert("root-a"));
    assert_eq!(visit(&system, &["from-b", "root-b-by-a"]), Ok(()));
    let system = system.blocking("root-b");
    assert_eq!(visit(&system, &["from-b", "root-b-by-a"]), no(BLOCKED));
    // Anywhere in what was sent, though this server does not need it.
    assert_eq!(visit(&system, &["good", "root-b-by-a"]), no(BLOCKED));
}

/// The limit of a block: B's key, signed by A too, with A blocked and B trusted. Nothing the
/// server sends has A's key, though A signed one of them, and the way to B is good. To refuse
/// this server, B's key must be blocked as well.
#[test]
fn a_key_that_a_blocked_and_a_trusted_authority_signed() {
    let system = System::new().blocking("root-a");
    assert_eq!(visit(&system, &["from-b", "root-b-by-a"]), Ok(()));
    let system = system.with("blocked/shared.pem", cert("root-b-by-a"));
    assert_eq!(visit(&system, &["from-b", "root-b-by-a"]), no(BLOCKED));
}

/// A trusted authority with the blocked one's name, and a key of the same kind or of another.
#[test]
fn a_blocked_authority_beside_a_trusted_one_of_its_name() {
    for other in ["root-b-other", "root-b-rsa"] {
        let system = System::new()
            .with("trusted.pem", cert(other))
            .blocking("root-b");
        assert_eq!(visit(&system, &["from-b"]), no(BLOCKED), "{other}");
    }
}

/// A file of the program's own choice does not get around a block.
#[test]
fn a_blocked_authority_in_the_file_a_program_names() {
    let system = System::new()
        .with("both.pem", cert("root-a") + &cert("root-b"))
        .with("b.pem", cert("root-b"))
        .blocking("root-b");
    let see = |roots, name| {
        let config = system.config_with(roots).unwrap();
        connect(&config, chain(&[name]), "sumi.test")
    };
    assert_eq!(see("both.pem", "from-b"), no(BLOCKED));
    assert_eq!(see("both.pem", "good"), Ok(()));
    // It names nothing else, so nobody is trusted.
    assert_eq!(see("b.pem", "from-b"), no(BLOCKED));
    assert_eq!(see("b.pem", "good"), no(UNKNOWN));
}

/// A program that names a file trusts nothing else.
#[test]
fn the_file_a_program_names_stands_alone() {
    let system = System::new().with("b.pem", cert("root-b"));
    let config = system.config_with("b.pem").unwrap();
    assert_eq!(connect(&config, chain(&["from-b"]), "sumi.test"), Ok(()));
    assert_eq!(connect(&config, chain(&["good"]), "sumi.test"), no(UNKNOWN));
}

#[test]
fn a_blocked_authority_and_a_wrong_name() {
    let config = System::new().blocking("root-b").config().unwrap();
    assert_eq!(
        connect(&config, chain(&["from-b"]), "other.test"),
        no(BLOCKED)
    );
}

/// What cannot be read could hold a blocked key, so it is not passed over.
#[test]
fn a_sent_certificate_that_cannot_be_read() {
    let config = System::new().config().unwrap();
    let mut sent = chain(&["good"]);
    sent.push(CertificateDer::from(b"junk".to_vec()));
    let why = "invalid peer certificate: BadEncoding";
    assert_eq!(
        connect(&config, sent, "sumi.test"),
        no(&format!("{FAILED}{why}"))
    );
}

/// Its key could be a blocked one, though this server does not need it.
#[test]
fn a_sent_certificate_without_a_usable_key() {
    let config = System::new().config().unwrap();
    let sent = [chain(&["good"]), vec![odd_key()]].concat();
    let why = "invalid peer certificate: BadEncoding";
    assert_eq!(
        connect(&config, sent, "sumi.test"),
        no(&format!("{FAILED}{why}"))
    );
}

/// Anyone can send a good server's certificate. Only that server has its key.
#[test]
fn a_server_that_signs_with_another_key() {
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair};
    let random = ring::rand::SystemRandom::new();
    let key = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &random).unwrap();
    let key = PrivatePkcs8KeyDer::from(key.as_ref().to_vec()).into();
    let config = System::new().config().unwrap();
    let why = "invalid peer certificate: BadSignature";
    assert_eq!(
        connect_signed(&config, chain(&["good"]), "sumi.test", key),
        no(&format!("{FAILED}{why}"))
    );
}

#[test]
fn a_certificate_that_signs_itself() {
    let system = System::new().with("self.pem", cert("self"));
    assert_eq!(visit(&system, &["self"]), no(UNKNOWN));
    let config = system.config_with("self.pem").unwrap();
    assert_eq!(connect(&config, chain(&["self"]), "sumi.test"), Ok(()));
    let error = visit(&system, &["self-authority"]).unwrap_err();
    let why = error.strip_prefix(FAILED).expect(&error);
    assert!(why.contains("CaUsedAsEndEntity"), "{why}");
}

/// Mozilla's limit on one authority: names under `.tr` only.
#[test]
fn an_authority_limited_to_some_names() {
    let limited = format!("Names: .tr\n{}", cert("root-a"));
    let config = System::new().with("trusted.pem", limited).config().unwrap();
    assert_eq!(connect(&config, chain(&["turkish"]), "sumi.tr"), Ok(()));
    let error = connect(&config, chain(&["good"]), "sumi.test").unwrap_err();
    let why = error.strip_prefix(FAILED).expect(&error);
    assert!(why.contains("NameConstraintViolation"), "{why}");
}

/// A server that answers in TLS 1.1, by hand: no server in the tests can speak it.
#[test]
fn a_server_with_tls_1_1_only() {
    let config = System::new().config().unwrap();
    let name = ServerName::try_from("sumi.test").unwrap();
    let mut client = ClientConnection::new(config, name).unwrap();
    let error = talk(&mut client, |mut tcp| {
        let mut hello = [0; 5];
        tcp.read_exact(&mut hello).unwrap();
        let mut rest = vec![0; usize::from(u16::from_be_bytes([hello[3], hello[4]]))];
        tcp.read_exact(&mut rest).unwrap();
        // ServerHello: version 3.2, a random number, no session, ECDHE-RSA with AES-128 and
        // SHA-1, no compression.
        let mut body = vec![3, 2];
        body.extend([9; 32]);
        body.extend([0, 0xc0, 0x13, 0]);
        let mut record = vec![22, 3, 2, 0, 42, 2, 0, 0, 38];
        record.extend(body);
        tcp.write_all(&record).unwrap();
        // Until the client goes away.
        let _ = tcp.read_to_end(&mut Vec::new());
    })
    .unwrap_err();
    let text = explain(&error).unwrap();
    let why = text.strip_prefix(FAILED).expect(&text);
    assert!(why.contains("ServerDoesNotSupportTls12Or13"), "{why}");
}

/// A clock that tells year 2250, or nothing.
#[derive(Debug, Default)]
struct Late {
    stopped: AtomicBool,
}

impl TimeProvider for Late {
    fn current_time(&self) -> Option<UnixTime> {
        let year = 365 * 24 * 60 * 60;
        let now = UnixTime::since_unix_epoch(Duration::from_secs(280 * year));
        (!self.stopped.load(Ordering::Relaxed)).then_some(now)
    }
}

/// The date is the clock's. Without one there is no configuration, and a program that has one
/// already makes no more connections: never 1970 in its place.
#[test]
fn a_system_without_a_date() {
    let system = System::new();
    let clock = Arc::new(Late::default());
    let config = system.config_at(None, clock.clone()).unwrap();
    let see = || connect(&config, chain(&["good"]), "sumi.test");
    assert_eq!(see(), no("the certificate expired on Wed 1 Jan 2200"));
    clock.stopped.store(true, Ordering::Relaxed);
    assert_eq!(see(), no(&format!("{FAILED}failed to get current time")));
    let error = system.config_at(None, clock).unwrap_err();
    assert!(matches!(error, Error::NoDate));
    let text = "this system does not know the date, so it cannot check certificates";
    assert_eq!(error.to_string(), text);
    assert!(system.config_at(None, Arc::new(Clock)).is_ok());
}

/// Any other failure of TLS has `rustls`'s words, and one of the network has none.
#[test]
fn other_failures() {
    use rustls::{AlertDescription, Error as Tls};
    let tls = |e: Tls| explain(&io::Error::new(io::ErrorKind::InvalidData, e));
    assert_eq!(
        tls(Tls::AlertReceived(AlertDescription::HandshakeFailure)),
        Some(format!("{FAILED}received fatal alert: HandshakeFailure"))
    );
    assert_eq!(explain(&io::ErrorKind::ConnectionReset.into()), None);
    assert_eq!(explain(&io::Error::other("tls handshake eof")), None);
}

/// A server's certificate can say anything. It is shown as `fetch` shows any text of a server's:
/// visible ASCII, at most 200 characters.
#[test]
fn text_of_the_servers_is_made_harmless() {
    use rustls::{CertificateError, Error as Tls};
    let presented = vec![
        "DnsName(\"a\u{1b}[2J\nb\u{202e}\")".to_owned(),
        format!("DnsName(\"{}\")", "x".repeat(300)),
    ];
    let error = Tls::InvalidCertificate(CertificateError::NotValidForNameContext {
        expected: ServerName::try_from("sumi.test").unwrap(),
        presented,
    });
    let shown = explain(&io::Error::new(io::ErrorKind::InvalidData, error));
    let long = "x".repeat(197);
    let want = format!("the certificate is for another name (a?[2J?b?, {long}...)");
    assert_eq!(shown, Some(want));
    let odd = explain(&io::Error::new(
        io::ErrorKind::InvalidData,
        Tls::General("one\ntwo".into()),
    ));
    assert_eq!(odd, Some(format!("{FAILED}unexpected error: one?two")));
}
