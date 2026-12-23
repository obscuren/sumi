//! `tlsfake`: an `https` server for the guest checks of `fetch` (phase 12 part B, Task 6), on
//! loopback, which needs no listen grant (invariant NET4). It is in the test images only.
//!
//! Each of [`SITES`] is a port with a fault of its own, or none. They are asked for as
//! `127.0.0.1`. All give the same pages:
//!
//! - `/hello`: [`PAGE`].
//! - `/big`: [`BIG`] bytes, as any server sends them.
//! - `/big-nodelay`: the same with `set_nodelay(true)`, to compare how long they take.
//! - anything else: `404`.
//!
//! No page says how long it is, so only TLS's own end says that it is whole.
//!
//! The certificates and the key are those of `sumi-tls`'s tests, which are public. They are in
//! this program; the authority that a client needs is a file of the login image,
//! `/sys/share/test/tls/ca.pem`.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};

/// The page `/hello`.
pub const PAGE: &str = "sumi tls ok\n";
/// The bytes of `/big`.
pub const BIG: usize = 8 << 20;
/// How many bytes are written at once.
const PIECE: usize = 64 << 10;
/// The most bytes of a request.
const REQUEST_MAX: usize = 4096;
/// How long a client may keep the server waiting, also for its leaving.
const CLIENT_WAIT: Duration = Duration::from_secs(30);

macro_rules! test_file {
    ($name:literal) => {
        include_bytes!(concat!("../../sumi-tls/tests/certs/", $name))
    };
}

const KEY: &[u8] = test_file!("server.key");

/// A port, and what is wrong with it.
pub struct Site {
    pub port: u16,
    certificate: &'static [u8],
    /// Whether it ends a connection as TLS does, or just closes it.
    tells_end: bool,
}

const fn site(port: u16, certificate: &'static [u8], tells_end: bool) -> Site {
    Site {
        port,
        certificate,
        tells_end,
    }
}

pub const SITES: [Site; 6] = [
    // Nothing is wrong.
    site(8443, test_file!("good.pem"), true),
    // For another name, `sumi.tr`.
    site(8444, test_file!("turkish.pem"), true),
    // From an authority that is not in `ca.pem`.
    site(8445, test_file!("from-b.pem"), true),
    site(8446, test_file!("expired.pem"), true),
    site(8447, test_file!("not-yet.pem"), true),
    // It ends without TLS's own end.
    site(8448, test_file!("good.pem"), false),
];

type Stream = StreamOwned<ServerConnection, TcpStream>;

/// What answers on a site's port.
pub struct Server {
    site: &'static Site,
    config: Arc<ServerConfig>,
}

impl Server {
    /// # Panics
    ///
    /// If the test certificate and the key do not fit, which the host tests rule out.
    #[must_use]
    pub fn new(site: &'static Site) -> Server {
        let certificate = CertificateDer::from_pem_slice(site.certificate).expect("a certificate");
        let key = PrivateKeyDer::from_pem_slice(KEY).expect("a key");
        let config = ServerConfig::builder_with_provider(sumi_tls::provider())
            .with_safe_default_protocol_versions()
            .expect("versions the provider has")
            .with_no_client_auth()
            .with_single_cert(vec![certificate], key)
            .expect("the certificate is for the key");
        Server {
            site,
            config: Arc::new(config),
        }
    }

    /// Answers one request, and says how it went for the log. A client that refuses the server or
    /// leaves early is no failure of the server's.
    pub fn serve(&self, client: TcpStream) -> String {
        let port = self.site.port;
        let (mut stream, path, handshake) = match self.asked(client) {
            Ok(asked) => asked,
            Err(why) => return format!("{port}: no request: {why}"),
        };
        let start = Instant::now();
        match self.answer(&mut stream, &path) {
            Ok(bytes) => format!(
                "{port} {path}: {bytes} bytes in {} ms, handshake {} ms",
                start.elapsed().as_millis(),
                handshake.as_millis()
            ),
            Err(why) => format!("{port} {path}: the client left: {why}"),
        }
    }

    /// Does the handshake and reads the request up to the end of its headers: the path it asks for,
    /// and how long the handshake took.
    fn asked(&self, mut client: TcpStream) -> io::Result<(Stream, String, Duration)> {
        client.set_read_timeout(Some(CLIENT_WAIT))?;
        client.set_write_timeout(Some(CLIENT_WAIT))?;
        let start = Instant::now();
        let mut tls = ServerConnection::new(self.config.clone()).map_err(io::Error::other)?;
        while tls.is_handshaking() {
            tls.complete_io(&mut client)?;
        }
        let handshake = start.elapsed();
        let mut stream = StreamOwned::new(tls, client);
        let mut request = Vec::new();
        let mut buf = [0; 1024];
        // The headers are enough: what follows them, a question's body, is not read.
        while !request.windows(4).any(|end| end == b"\r\n\r\n") {
            let n = stream.read(&mut buf)?;
            if n == 0 || request.len() + n > REQUEST_MAX {
                return Err(ErrorKind::InvalidData.into());
            }
            request.extend(&buf[..n]);
        }
        let request = String::from_utf8_lossy(&request);
        let path = request.split(' ').nth(1).unwrap_or_default();
        Ok((stream, path.escape_default().to_string(), handshake))
    }

    /// Sends the page `path` and waits until the client has gone, so that the time is that of all
    /// its bytes: how many they were.
    fn answer(&self, stream: &mut Stream, path: &str) -> io::Result<usize> {
        const FOUND: &[u8] = b"HTTP/1.1 200 OK\r\n\r\n";
        let bytes = match path {
            "/hello" => {
                stream.write_all(&[FOUND, PAGE.as_bytes()].concat())?;
                PAGE.len()
            }
            "/big" | "/big-nodelay" => {
                stream.sock.set_nodelay(path == "/big-nodelay")?;
                stream.write_all(FOUND)?;
                let piece = vec![7; PIECE];
                for _ in 0..BIG / PIECE {
                    stream.write_all(&piece)?;
                }
                BIG
            }
            _ => {
                stream.write_all(b"HTTP/1.1 404 Not Found\r\n\r\n")?;
                0
            }
        };
        if self.site.tells_end {
            stream.conn.send_close_notify();
        }
        stream.flush()?;
        // It was sent everything, and may have gone already.
        let _ = stream.sock.shutdown(Shutdown::Write);
        while matches!(stream.sock.read(&mut [0; 1024]), Ok(1..)) {}
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests;
