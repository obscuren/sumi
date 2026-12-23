//! `fetch`'s own client against each site, over real connections on this Mac. Whom to trust is
//! `rustls`'s to check here: `sumi-tls` wants `/etc/certs/blocked`, which only Sumi has.

use std::net::{Ipv4Addr, TcpListener};
use std::thread;

use rustls::{ClientConfig, RootCertStore};
use tools::http::{self, Failure, Response, Url};

use super::*;

/// What `fetch` gets, or says, of `path` on `port`, and what the server logs. The port is only
/// this Mac's: any free one is asked for.
fn fetch(port: u16, path: &str) -> (Result<Vec<u8>, String>, String) {
    let site = SITES.iter().find(|s| s.port == port).unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let to = listener.local_addr().unwrap();
    let serving = thread::spawn(move || Server::new(site).serve(listener.accept().unwrap().0));

    let mut roots = RootCertStore::empty();
    let ca = CertificateDer::from_pem_slice(test_file!("root-a.pem")).unwrap();
    roots.add(ca).unwrap();
    let config = ClientConfig::builder_with_provider(sumi_tls::provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let client = TcpStream::connect(to).unwrap();
    client.set_read_timeout(Some(CLIENT_WAIT)).unwrap();
    let got = http::secure(client, Arc::new(config), "127.0.0.1").and_then(|mut stream| {
        let url = Url::parse(&format!("https://127.0.0.1:{port}{path}")).unwrap();
        let mut page = Vec::new();
        match http::get(&mut stream, &url, &mut page) {
            Ok(Response { status: 200, .. }) => Ok(page),
            Ok(other) => Err(format!("{} {}", other.status, other.reason)),
            Err(Failure::Failed(why)) => Err(why),
            Err(other) => panic!("{other:?}"),
        }
    });
    (got, serving.join().unwrap())
}

#[test]
fn the_good_site_gives_its_pages() {
    let (got, log) = fetch(8443, "/hello");
    assert_eq!(got, Ok(PAGE.as_bytes().to_vec()));
    assert!(log.starts_with("8443 /hello: 12 bytes in "), "{log}");
    let (got, log) = fetch(8443, "/other");
    assert_eq!(got, Err("404 Not Found".into()));
    assert!(log.starts_with("8443 /other: 0 bytes in "), "{log}");
}

/// Both are whole, and the log says how long each took, for the speed of TLS on Sumi.
#[test]
fn the_big_pages_are_timed() {
    for path in ["/big", "/big-nodelay"] {
        let (got, log) = fetch(8443, path);
        assert_eq!(got.unwrap().len(), 8_388_608, "{path}");
        let rest = log.strip_prefix(&format!("8443 {path}: 8388608 bytes in "));
        let (took, shook) = rest.unwrap().split_once(" ms, handshake ").unwrap();
        took.parse::<u64>().unwrap();
        shook.strip_suffix(" ms").unwrap().parse::<u64>().unwrap();
    }
}

/// Each fault has the message and the alert that the login boot waits for
/// (`xtask/src/net_tools.rs`), and is found before anything is asked for.
#[test]
fn each_fault_is_told_apart() {
    for (port, why, alert) in [
        (
            8444,
            "the certificate is for another name (sumi.tr)",
            "BadCertificate",
        ),
        (
            8445,
            "the certificate is from an authority this system does not trust",
            "UnknownCA",
        ),
        (
            8446,
            "the certificate expired on Fri 1 Jan 2021",
            "CertificateExpired",
        ),
        (
            8447,
            "the certificate is not valid before Fri 1 Jan 2190",
            "CertificateExpired",
        ),
    ] {
        let (got, log) = fetch(port, "/hello");
        assert_eq!(got, Err(why.into()), "{port}");
        let told = format!("{port}: no request: received fatal alert: {alert}");
        assert_eq!(log, told);
    }
}

#[test]
fn an_end_without_tlss_own_is_early() {
    let (got, log) = fetch(8448, "/hello");
    let why = "https://127.0.0.1:8448/hello: ended early, after 12 bytes";
    assert_eq!(got, Err(why.into()));
    assert!(log.starts_with("8448 /hello: 12 bytes in "), "{log}");
}
