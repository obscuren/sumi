//! The guest's network card (phase 11 networking spec §6): QEMU's user-mode networking
//! ("slirp": a NAT router at 10.0.2.2, DHCP, a DNS forwarder at 10.0.2.3, the guest at
//! 10.0.2.15) behind a modern virtio-net card. No root and no host setup.
//!
//! The login boot also gets three forwards ([`Forwards`]). Two are `netcheck`'s (milestone 2,
//! Task 10): `guestfwd` makes [`ECHO_ADDR`]`:`[`ECHO_PORT`] a host echo server
//! ([`HostServer::echo`]), and `hostfwd` brings a host port on 127.0.0.1 to the guest's
//! [`GUEST_LISTEN_PORT`], where [`host_echo`] checks that what it sends comes back. The third is
//! the network tools' (milestone 4, Task 12): a second `guestfwd` makes
//! [`HTTP_ADDR`]`:`[`HTTP_PORT`] a host web server ([`HostServer::http`]). `restrict=on` stays:
//! QEMU's documentation says it "does not affect any explicitly set forwarding rules".

use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// The web server's pages, the same as those of `httpfake` in the guest.
#[path = "../../user/testprogs/src/pages.rs"]
mod pages;
/// The bytes of the big pages, which `ncpeer` in the guest checks.
#[path = "../../user/testprogs/src/pattern.rs"]
mod pattern;

/// How much of the host's network the guest reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetProfile {
    /// Automated checks and SDK sessions: `restrict=on`, so the guest reaches only QEMU's own
    /// router (ARP, DHCP, DNS forwarding) and the forwards a test sets, never the real network.
    Check,
    /// [`NetProfile::Check`] with the forwards of the login boot.
    Forwarded(Forwards),
    /// `cargo xtask run`: full outgoing access through the NAT.
    Run,
}

/// The guest address `guestfwd` answers for the host echo server.
pub const ECHO_ADDR: &str = "10.0.2.100";
/// The port of [`ECHO_ADDR`] (the echo service's).
pub const ECHO_PORT: u16 = 7;
/// The guest address `guestfwd` answers for the host web server: `web.test` in the x86 login
/// image's `/etc/hosts` ([`crate::image::login_hosts`]).
pub const HTTP_ADDR: &str = "10.0.2.101";
/// The port of [`HTTP_ADDR`].
pub const HTTP_PORT: u16 = 80;
/// The guest port `hostfwd` reaches: `netcheck` listens there with its `net_listen` grant
/// (`net_listen = tcp:7070` in user/testconf/login-system.conf).
pub const GUEST_LISTEN_PORT: u16 = 7070;

/// The host ends of the login boot's forwards, all on 127.0.0.1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Forwards {
    /// The port `hostfwd` listens on, reaching the guest's [`GUEST_LISTEN_PORT`].
    pub host_port: u16,
    /// The echo server's port ([`HostServer::echo`]), which `guestfwd` connects to when QEMU
    /// starts.
    pub echo_port: u16,
    /// The web server's port ([`HostServer::http`]), connected to likewise.
    pub http_port: u16,
}

/// The `-netdev` value for `profile`.
fn backend(profile: NetProfile) -> String {
    match profile {
        NetProfile::Check => "user,id=net0,restrict=on".into(),
        NetProfile::Forwarded(f) => format!(
            "user,id=net0,restrict=on,hostfwd=tcp:127.0.0.1:{}-:{GUEST_LISTEN_PORT},\
             guestfwd=tcp:{ECHO_ADDR}:{ECHO_PORT}-tcp:127.0.0.1:{},\
             guestfwd=tcp:{HTTP_ADDR}:{HTTP_PORT}-tcp:127.0.0.1:{}",
            f.host_port, f.echo_port, f.http_port
        ),
        NetProfile::Run => "user,id=net0".into(),
    }
}

/// The QEMU arguments for the card: one user-mode backend and one virtio-net card at 00:07.0,
/// without the legacy interface (modern virtio only, as the disk) and without a network-boot
/// ROM (`romfile=`: Sumi boots from disk, and QEMU refuses to start if the ROM file is missing,
/// as it is in the shared QEMU build under `third_party-fetched/qemu`). QEMU gives the one card
/// its default address, 52:54:00:12:34:56.
///
/// Any other PCI device added to QEMU's device lists (x86 or ARM) that carries a default ROM
/// (another NIC, virtio-vga) needs `romfile=` (or `rombar=0`) too, for the same reason.
pub fn args(profile: NetProfile) -> [String; 4] {
    [
        "-netdev".into(),
        backend(profile),
        "-device".into(),
        "virtio-net-pci,netdev=net0,disable-legacy=on,addr=0x7,romfile=".into(),
    ]
}

/// A port on 127.0.0.1 free now, for `hostfwd`, from 20000-29999: below the ephemeral ranges
/// (Linux 32768+, macOS 49152+), so the system's own outgoing connections do not take it
/// between this check and QEMU's bind. The start is spread by process id and clock; another
/// program could still take the port, and [`crate::login_boot_check`] then tries again.
pub fn free_port() -> Result<u16, String> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let start = (nanos ^ std::process::id().wrapping_mul(2_654_435_761)) % 10_000;
    for i in 0..10_000 {
        let port = 20_000 + ((start + i) % 10_000) as u16;
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return Ok(port);
        }
    }
    Err("no free port in 20000-29999".into())
}

/// A server on 127.0.0.1 (a port the system chooses) for a `guestfwd`, each connection on its
/// own thread. `guestfwd` connects to it once, when QEMU starts, so it must be listening before
/// QEMU runs; and every connection the guest makes goes over that one, so the server must not
/// end it. Dropping it stops the accepting thread; a connection's thread ends with its
/// connection (QEMU's, when QEMU exits).
pub struct HostServer {
    port: u16,
    stop: Arc<AtomicBool>,
    accepting: Option<thread::JoinHandle<()>>,
}

impl HostServer {
    /// Every connection gets back what it sends until it ends.
    pub fn echo() -> Result<HostServer, String> {
        HostServer::start("echo", echo)
    }

    /// Every connection gets the pages it asks for ([`pages`]).
    pub fn http() -> Result<HostServer, String> {
        HostServer::start("web", serve_pages)
    }

    /// Runs `serve` on each connection. `name` is for the errors.
    fn start(name: &str, serve: fn(TcpStream)) -> Result<HostServer, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("host {name} server: bind: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("host {name} server: {e}"))?
            .port();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let accepting = thread::spawn(move || {
            for conn in listener.incoming() {
                if stopping.load(Ordering::Acquire) {
                    return;
                }
                if let Ok(c) = conn {
                    thread::spawn(move || serve(c));
                }
            }
        });
        Ok(HostServer {
            port,
            stop,
            accepting: Some(accepting),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}

impl Drop for HostServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Wakes the blocked `accept`; the thread then sees `stop` and returns.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(t) = self.accepting.take() {
            let _ = t.join();
        }
    }
}

/// Sends back what `c` sends until it ends or fails.
fn echo(mut c: TcpStream) {
    let mut buf = [0u8; 16 << 10];
    loop {
        match c.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => {
                if c.write_all(&buf[..n]).is_err() {
                    return;
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

/// Answers the requests of `c`, one after the other, until it ends or fails. The client's
/// `Connection: close` is not followed: `c` is QEMU's one connection, which carries the guest's
/// next request too, and each whole answer says where it ends. After an answer that is not
/// whole, or something that is no request, nothing on `c` can be told apart any more, so it
/// ends: the boots ask the pages that go wrong of `httpfake`, in the guest.
fn serve_pages(mut c: TcpStream) {
    use pages::{Request, Then, answer, request};
    let mut got = Vec::new();
    let mut buf = [0u8; 4 << 10];
    loop {
        let (reply, used) = match request(&got) {
            Request::Get(path, used) => (answer(path), used),
            Request::Bad => return,
            Request::Partial => match c.read(&mut buf) {
                Ok(0) => return,
                Ok(n) => {
                    got.extend_from_slice(&buf[..n]);
                    continue;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => return,
            },
        };
        got.drain(..used);
        if c.write_all(&reply.bytes).is_err() || reply.then != Then::Whole {
            return;
        }
    }
}

/// How long one try of [`host_echo`] waits to connect to QEMU (which accepts at once).
const TRY_CONNECT: Duration = Duration::from_secs(5);
/// How long one try of [`host_echo`] waits for the echo once its bytes are sent. Long on
/// purpose: QEMU keeps offering an early connection to the guest until `netcheck` listens, so
/// a try is never abandoned while it may still be answered. An abandoned try that the guest
/// accepted later would take `netcheck`'s one echo into a socket nobody reads (the first
/// guest run, phase 11 milestone 2 Task 10, failed that way with a 5 s wait).
const TRY_WAIT: Duration = Duration::from_secs(90);
/// The pause between two tries of [`host_echo`].
const TRY_GAP: Duration = Duration::from_secs(1);

/// The host's half of `netcheck`'s listen step: connects to 127.0.0.1:`port` (`hostfwd`),
/// sends `payload`, shuts its sending side and reads until the end; done when exactly
/// `payload` came back. QEMU accepts on the host before the guest has answered, so a try made
/// before the guest listens ends with nothing (the guest's `netd` answers RST, NET4) or is
/// held by QEMU until the guest accepts it, for up to [`TRY_WAIT`]; it is tried again every [`TRY_GAP`] until `end`, or until `stop` is set
/// (the boot is over). The error says how the last try went.
pub fn host_echo(port: u16, payload: &[u8], end: Instant, stop: &AtomicBool) -> Result<(), String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut last = String::from("not tried");
    while Instant::now() < end && !stop.load(Ordering::Acquire) {
        match try_echo(addr, payload) {
            Ok(()) => return Ok(()),
            Err(e) => last = e,
        }
        thread::sleep(TRY_GAP);
    }
    Err(last)
}

/// One try of [`host_echo`].
fn try_echo(addr: SocketAddr, payload: &[u8]) -> Result<(), String> {
    let mut c =
        TcpStream::connect_timeout(&addr, TRY_CONNECT).map_err(|e| format!("connect: {e}"))?;
    c.set_read_timeout(Some(TRY_WAIT))
        .and_then(|()| c.set_write_timeout(Some(TRY_WAIT)))
        .map_err(|e| format!("timeouts: {e}"))?;
    c.write_all(payload).map_err(|e| format!("write: {e}"))?;
    c.shutdown(Shutdown::Write)
        .map_err(|e| format!("shutdown: {e}"))?;
    let mut back = Vec::new();
    match c.read_to_end(&mut back) {
        Ok(_) if back == payload => Ok(()),
        Ok(_) => Err(format!(
            "{} of {} bytes came back{}",
            back.len(),
            payload.len(),
            if back.is_empty() || payload.starts_with(&back) {
                ""
            } else {
                ", other bytes"
            }
        )),
        Err(e) => Err(format!("read after {} bytes: {e}", back.len())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn net_args_by_profile() {
        let forwards = Forwards {
            host_port: 40001,
            echo_port: 40002,
            http_port: 40003,
        };
        let check = args(NetProfile::Check);
        let forwarded = args(NetProfile::Forwarded(forwards));
        let run = args(NetProfile::Run);
        assert!(check[1].contains("restrict=on"));
        assert!(forwarded[1].contains("restrict=on"));
        assert!(!run[1].contains("restrict"));
        for a in [&check, &forwarded, &run] {
            assert_eq!(a[0], "-netdev");
            assert_eq!(a[2], "-device");
            assert!(a[3].contains("addr=0x7"));
            assert!(a[3].contains("disable-legacy=on"));
            assert!(a[3].starts_with("virtio-net-pci,netdev=net0"));
            // No network-boot ROM: Sumi boots from disk, and the shared QEMU build ships
            // no efi-virtio.rom (QEMU refuses to start when a card's ROM is missing).
            assert!(a[3].split(',').any(|p| p == "romfile="), "{}", a[3]);
            assert!(a[1].starts_with("user,id=net0"));
        }
        assert!(!check[1].contains("fwd"));
        assert!(!run[1].contains("fwd"));
    }

    /// The forwards as QEMU reads them: the host side only on 127.0.0.1, the guest's
    /// listener at 7070, the echo at 10.0.2.100:7, the web server at 10.0.2.101:80, no space
    /// anywhere in the option.
    #[test]
    fn forwards_name_loopback_ports() {
        let f = Forwards {
            host_port: 40001,
            echo_port: 40002,
            http_port: 40003,
        };
        assert_eq!(
            backend(NetProfile::Forwarded(f)),
            "user,id=net0,restrict=on,hostfwd=tcp:127.0.0.1:40001-:7070,\
             guestfwd=tcp:10.0.2.100:7-tcp:127.0.0.1:40002,\
             guestfwd=tcp:10.0.2.101:80-tcp:127.0.0.1:40003"
        );
    }

    /// Phase 11 milestone 4, Task 12: the login boot's `web.test` is the host's web server, and
    /// a boot without the forwards reaches none.
    #[test]
    fn check_profile_forwards_http() {
        let f = Forwards {
            host_port: 40001,
            echo_port: 40002,
            http_port: 40003,
        };
        let forward = format!(",guestfwd=tcp:{HTTP_ADDR}:{HTTP_PORT}-tcp:127.0.0.1:40003");
        assert_eq!((HTTP_ADDR, HTTP_PORT), ("10.0.2.101", 80));
        assert!(backend(NetProfile::Forwarded(f)).ends_with(&forward));
        for profile in [NetProfile::Check, NetProfile::Run] {
            assert!(!backend(profile).contains(HTTP_ADDR));
        }
    }

    #[test]
    fn free_port_is_bindable() {
        // The port was free a moment ago; what the test can rely on is its range, not that
        // nothing takes it before the next bind.
        let port = free_port().unwrap();
        assert!((20_000..30_000).contains(&port), "{port}");
    }

    /// Two connections at once, each echoed whole until it ends; the server stops on drop.
    #[test]
    fn echo_server_echoes_each_connection() {
        let server = HostServer::echo().unwrap();
        let port = server.port();
        let mut a = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut b = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let writer = {
            let mut a = a.try_clone().unwrap();
            let big = big.clone();
            thread::spawn(move || {
                a.write_all(&big).unwrap();
                a.shutdown(Shutdown::Write).unwrap();
            })
        };
        b.write_all(b"second").unwrap();
        b.shutdown(Shutdown::Write).unwrap();
        let mut back = Vec::new();
        b.read_to_end(&mut back).unwrap();
        assert_eq!(back, b"second");
        let mut back = Vec::new();
        a.read_to_end(&mut back).unwrap();
        writer.join().unwrap();
        assert_eq!(back, big);
        drop(server);
        // The accepting thread has ended, and the listener with it.
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    }

    /// Asks for `path` on `c` and gives what came back, as long as the answer has to be.
    fn ask(c: &mut TcpStream, path: &str) -> String {
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        // As `fetch` asks: it wants the connection closed, which QEMU's must not be.
        let request = format!("GET {path} HTTP/1.1\r\nHost: web.test\r\nConnection: close\r\n\r\n");
        // In two parts, as a stream may bring it.
        c.write_all(&request.as_bytes()[..7]).unwrap();
        c.write_all(&request.as_bytes()[7..]).unwrap();
        let want = pages::answer(path).bytes.len();
        let mut got = vec![0; want];
        c.read_exact(&mut got).unwrap();
        String::from_utf8(got).unwrap()
    }

    /// Phase 11 milestone 4, Task 12: `/hello` leads to `/page`, and both are answered on one
    /// connection: `guestfwd` brings every connection of the guest on the one that QEMU made
    /// when it started, so one that the server closed would be the last.
    #[test]
    fn http_server_serves_the_redirect_and_page() {
        let server = HostServer::http().unwrap();
        let mut c = TcpStream::connect(("127.0.0.1", server.port())).unwrap();
        for _ in 0..2 {
            assert_eq!(
                ask(&mut c, "/hello"),
                "HTTP/1.1 302 Found\r\nLocation: /page\r\nContent-Length: 0\r\n\r\n"
            );
            assert_eq!(
                ask(&mut c, "/page"),
                "HTTP/1.1 200 OK\r\nContent-Length: 14\r\n\r\nsumi fetch ok\n"
            );
        }
        assert!(ask(&mut c, "/other").starts_with("HTTP/1.1 404 Not Found\r\n"));
        // Something else than a request ends it: there is no telling where the next one starts.
        c.write_all(b"BREW /pot HTCPCP/1.0\r\n\r\n").unwrap();
        assert_eq!(c.read(&mut [0; 16]).unwrap(), 0);
    }

    /// The bytes every check compares: numbered lines, so that no part of them is like another.
    #[test]
    fn the_pattern_is_numbered_lines() {
        let bytes: Vec<u8> = pattern::first(160 << 10).collect();
        let text = std::str::from_utf8(&bytes).unwrap();
        for (n, line) in text.lines().enumerate() {
            assert_eq!(line.len(), 63);
            assert!(line.starts_with(&format!("{n:08x}")), "{line}");
            assert!(line[8..].bytes().all(|b| b.is_ascii_lowercase()));
        }
        assert_eq!(pattern::differs(0, &bytes), None);
        assert_eq!(pattern::differs(5000, &bytes[5000..9000]), None);
        // One lost, one doubled, one changed; a whole line lost too.
        let without = |from: usize, to: usize| [&bytes[..from], &bytes[to..]].concat();
        assert_eq!(pattern::differs(0, &without(100, 101)), Some(100));
        assert_eq!(pattern::differs(0, &without(128, 192)), Some(135));
        let doubled = [&bytes[..100], &bytes[99..]].concat();
        assert_eq!(pattern::differs(0, &doubled), Some(100));
        let mut changed = bytes[..200].to_vec();
        changed[70] = b'!';
        assert_eq!(pattern::differs(0, &changed), Some(70));
        assert_eq!(pattern::differs(64, &changed[64..]), Some(70));
    }

    /// The pages by length and in chunks give the pattern whole.
    #[test]
    fn big_pages_are_the_pattern() {
        use pages::{Then, answer};
        const N: usize = 160 << 10;
        let want: Vec<u8> = pattern::first(N).collect();
        let body = |path: &str, header: &str| {
            let a = answer(path);
            assert_eq!(a.then, Then::Whole, "{path}");
            let head = a.bytes.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
            assert!(
                std::str::from_utf8(&a.bytes[..head])
                    .unwrap()
                    .contains(header)
            );
            a.bytes[head..].to_vec()
        };
        assert_eq!(body("/bytes/163840", "Content-Length: 163840\r\n"), want);
        let mut rest = &body("/chunked/163840", "Transfer-Encoding: chunked\r\n")[..];
        let mut got = Vec::new();
        loop {
            let line = rest.windows(2).position(|w| w == b"\r\n").unwrap();
            let size =
                usize::from_str_radix(std::str::from_utf8(&rest[..line]).unwrap(), 16).unwrap();
            got.extend_from_slice(&rest[line + 2..line + 2 + size]);
            assert_eq!(&rest[line + 2 + size..line + 4 + size], b"\r\n");
            rest = &rest[line + 4 + size..];
            if size == 0 {
                break;
            }
        }
        assert!(rest.is_empty());
        assert_eq!(got, want);
        for bad in ["/bytes/", "/bytes/x", "/chunked/99999999"] {
            assert!(answer(bad).bytes.starts_with(b"HTTP/1.1 404 "), "{bad}");
        }
    }

    /// The pages that go wrong: half of what they promise, or no last chunk.
    #[test]
    fn bad_pages_stop_in_the_middle() {
        use pages::{PART, Then, WHOLE, answer};
        let part: Vec<u8> = pattern::first(PART).collect();
        assert_eq!((PART, WHOLE), (100, 200));
        for (path, then) in [("/early", Then::End), ("/silent", Then::Silence)] {
            let a = answer(path);
            assert_eq!(a.then, then, "{path}");
            let want = [
                b"HTTP/1.1 200 OK\r\nContent-Length: 200\r\n\r\n".as_slice(),
                &part,
            ];
            assert_eq!(a.bytes, want.concat(), "{path}");
        }
        let cut = answer("/cut");
        assert_eq!(cut.then, Then::End);
        let chunk = [b"\r\n\r\n64\r\n".as_slice(), &part, b"\r\n"].concat();
        assert!(cut.bytes.ends_with(&chunk));
        assert!(
            answer("/secure")
                .bytes
                .starts_with(b"HTTP/1.1 302 Found\r\nLocation: https://")
        );
    }

    /// A request is known once its empty line is there, wherever it was cut before.
    #[test]
    fn a_request_is_read_when_it_is_whole() {
        use pages::{Request, request};
        let whole = b"GET /page HTTP/1.1\r\nHost: a\r\n\r\nGET /next";
        for end in 0..30 {
            assert!(matches!(request(&whole[..end]), Request::Partial), "{end}");
        }
        assert!(matches!(request(whole), Request::Get("/page", 31)));
        for bad in [
            b"POST /page HTTP/1.1\r\n\r\n".as_slice(),
            b"GET /page\r\n\r\n",
            b"\xff\xfe\r\n\r\n",
            &[b'a'; 5000],
        ] {
            assert!(matches!(request(bad), Request::Bad));
        }
    }

    /// A fake guest behind the forward: the first connection is dropped unread (as QEMU drops
    /// one the guest refused), the second echoed. `host_echo` tries again and passes.
    #[test]
    fn host_echo_tries_until_the_guest_listens() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let guest = thread::spawn(move || {
            let (first, _) = l.accept().unwrap();
            drop(first);
            let (second, _) = l.accept().unwrap();
            echo(second);
        });
        let stop = AtomicBool::new(false);
        let end = Instant::now() + Duration::from_secs(30);
        host_echo(port, b"netcheck from the host", end, &stop).unwrap();
        guest.join().unwrap();
    }

    /// Bytes other than those sent fail a try; `stop` ends the tries with the last reason.
    #[test]
    fn host_echo_refuses_other_bytes_and_stops() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stopper = stop.clone();
        let guest = thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut got = [0u8; 4];
            c.read_exact(&mut got).unwrap();
            c.write_all(b"nope").unwrap();
            drop(c);
            stopper.store(true, Ordering::Release);
        });
        let end = Instant::now() + Duration::from_secs(30);
        let e = host_echo(port, b"ping", end, &stop).unwrap_err();
        guest.join().unwrap();
        assert!(e.contains("other bytes"), "{e}");
    }
}
