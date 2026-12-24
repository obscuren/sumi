//! `fetch`'s own client against each site, over real connections on this Mac. Whom to trust is
//! `rustls`'s to check here: `sumi-tls` wants `/etc/certs/blocked`, which only Sumi has.

use std::net::{Ipv4Addr, TcpListener};
use std::thread;

use rustls::{ClientConfig, RootCertStore};
use sumi_http::{Failure, Post, Response, Url};

use super::*;

/// The configuration of a client that trusts the test authority.
fn trusting() -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    let ca = CertificateDer::from_pem_slice(test_file!("root-a.pem")).unwrap();
    roots.add(ca).unwrap();
    let config = ClientConfig::builder_with_provider(sumi_tls::provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(config)
}

/// What `fetch` gets, or says, of `path` on `port`, and what the server logs. The port is only
/// this Mac's: any free one is asked for.
fn fetch(port: u16, path: &str) -> (Result<Vec<u8>, String>, String) {
    let site = SITES.iter().find(|s| s.port == port).unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let to = listener.local_addr().unwrap();
    let serving = thread::spawn(move || Server::new(site).serve(listener.accept().unwrap().0));

    let client = TcpStream::connect(to).unwrap();
    client.set_read_timeout(Some(CLIENT_WAIT)).unwrap();
    let got = sumi_http::secure(client, trusting(), "127.0.0.1").and_then(|mut stream| {
        let url = Url::parse(&format!("https://127.0.0.1:{port}{path}")).unwrap();
        let mut page = Vec::new();
        match sumi_http::get(&mut stream, &url, &mut page) {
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

/// A question of `llmd`'s is logged with its path as soon as its headers have come: a boot
/// forbids that line for a server whose certificate is refused (`xtask/src/net_tools.rs`). What of
/// the body was not read harms neither the answer nor the line.
#[test]
fn a_post_is_logged_with_its_path() {
    let body = |length: usize| [b"{\"stream\":true", &*vec![b' '; length], b"}"].concat();
    for body in [body(0), body(200 << 10)] {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let to = listener.local_addr().unwrap();
        let serving =
            thread::spawn(move || Server::new(&SITES[0]).serve(listener.accept().unwrap().0));
        let socket = TcpStream::connect(to).unwrap();
        socket.set_read_timeout(Some(CLIENT_WAIT)).unwrap();
        let mut client = sumi_http::secure(socket, trusting(), "127.0.0.1").unwrap();
        let question = Post {
            agent: "sumi-llmd/0.1.0",
            content_type: "application/json",
            accept: "text/event-stream",
            body: &body,
        };
        let url = Url::parse("https://127.0.0.1:8443/v1/chat/completions").unwrap();
        let result = sumi_http::post(&mut client, &url, &question, &mut Vec::new());
        // Up to the server's own end. A connection that is closed with something unread is broken off,
        // and the server may not hear of that: it would wait for as long as it does for any client.
        let _ = client.read_to_end(&mut Vec::new());
        drop(client);
        let log = serving.join().unwrap();
        assert!(
            log.starts_with("8443 /v1/chat/completions: 0 bytes in "),
            "{log}"
        );
        assert_eq!(result.map(|response| response.status), Ok(404));
    }
}

/// The same line, in its other form, for a client that leaves in the middle of its question.
#[test]
fn a_post_that_breaks_off_is_logged_with_its_path() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let to = listener.local_addr().unwrap();
    let serving = thread::spawn(move || Server::new(&SITES[0]).serve(listener.accept().unwrap().0));
    let socket = TcpStream::connect(to).unwrap();
    let mut client = sumi_http::secure(socket, trusting(), "127.0.0.1").unwrap();
    client
        .write_all(b"POST /v1/chat/completions HTTP/1.1\r\nContent-Length: 9\r\n\r\n{")
        .unwrap();
    client.flush().unwrap();
    drop(client);
    let log = serving.join().unwrap();
    assert!(log.starts_with("8443 /v1/chat/completions: "), "{log}");
}

#[test]
fn an_end_without_tlss_own_is_early() {
    let (got, log) = fetch(8448, "/hello");
    let why = "https://127.0.0.1:8448/hello: ended early, after 12 bytes";
    assert_eq!(got, Err(why.into()));
    assert!(log.starts_with("8448 /hello: 12 bytes in "), "{log}");
}

/// A connection that takes `room` bytes, and then each write breaks the pipe.
struct Choked {
    stream: TcpStream,
    room: usize,
}

impl Read for Choked {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buf)
    }
}

impl Write for Choked {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = bytes.len().min(self.room);
        self.room -= n;
        match n {
            0 => Err(ErrorKind::BrokenPipe.into()),
            n => self.stream.write(&bytes[..n]),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// `rustls` sends what is left before it reads, so it would meet the failed write again. The
/// server here answers when it has the start of the question, and gets no more than that.
#[test]
fn an_early_refusal_comes_through_tls() {
    let broken = || Err(Failure::Failed("broken pipe".into()));
    for (answer, expected) in [
        ("HTTP/1.1 413 Too Long\r\n\r\nlong", Ok(413)),
        ("HTTP/1.1 200 OK\r\n\r\nhello", broken()),
        ("", broken()),
    ] {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let to = listener.local_addr().unwrap();
        let serving = thread::spawn(move || {
            let socket = listener.accept().unwrap().0;
            socket.set_read_timeout(Some(CLIENT_WAIT)).unwrap();
            let config = Server::new(&SITES[0]).config;
            let mut stream = StreamOwned::new(ServerConnection::new(config).unwrap(), socket);
            assert!(stream.read(&mut [0; 1024]).unwrap() > 0);
            stream.write_all(answer.as_bytes()).unwrap();
            stream.conn.send_close_notify();
            stream.flush().unwrap();
            stream.sock.shutdown(Shutdown::Write).unwrap();
            while matches!(stream.sock.read(&mut [0; 1024]), Ok(1..)) {}
        });

        let stream = TcpStream::connect(to).unwrap();
        stream.set_read_timeout(Some(CLIENT_WAIT)).unwrap();
        // The handshake, and a record or two of the question.
        let room = 40_000;
        let mut client =
            sumi_http::secure(Choked { stream, room }, trusting(), "127.0.0.1").unwrap();
        let question = Post {
            agent: "sumi-llmd/0.1",
            content_type: "application/json",
            accept: "text/event-stream",
            body: &[b' '; 256 << 10],
        };
        let mut out = Vec::new();
        let url = Url::parse("https://127.0.0.1/v1").unwrap();
        let result = sumi_http::post(&mut client, &url, &question, &mut out);
        assert_eq!(result.map(|response| response.status), expected, "{answer}");
        assert!(out.is_empty(), "{answer}");
        drop(client);
        serving.join().unwrap();
    }
}
