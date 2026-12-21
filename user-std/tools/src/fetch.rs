//! `fetch` (phase 11 spec §5.6): a subset of FreeBSD's, over [`crate::http`].
//!
//! - **Reading** the command line: [`parse`].
//! - **The run**: [`run`], over [`Network`], which makes the connections.
//! - **The output**: a file is opened only for the first bytes of the page, or at its end if it
//!   is empty, so a failure before that leaves no trace.
//!
//! What becomes of files is FreeBSD's rule, without `-r` and `-R`:
//! - A file that is there already is replaced only by a whole page. Until then the page is in
//!   `.fetch.XXXXXX.NAME` beside it, so the old file outlives every failure. The new one gets
//!   its mode, but is the person's own, and needs room beside it.
//! - A link to a file is replaced too, not followed (Sumi has none). Anything else that is no
//!   file, such as a device, is written to as it is.
//! - After a failure the unfinished file is removed. It is kept only if the page's length was
//!   known and the connection ended before that; the message says where it is.
//!
//! Unlike there, a page that cannot take its place is removed too, and the file's time is not
//! set to the page's. A `fetch` that is killed leaves its unfinished file.
//!
//! The sockets themselves are in the binary, which is all that changes when they become
//! `std::net`'s.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::http::{Failure, Url, file_name};
use crate::nc::parse_timeout;
use crate::platform;
use crate::sockets::{addresses, why};

// Reading.

/// Where the page goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum To {
    /// To a file with the URL's name.
    Named,
    /// `-o`: to this file, or into this folder.
    File(PathBuf),
    /// `-o -`.
    Stdout,
}

/// What the command line asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// As it was typed: one that cannot be fetched is a failure, not a bad command line.
    pub url: String,
    pub to: To,
    /// `-q`.
    pub quiet: bool,
    /// `-T`: for connecting, and for each wait on the server.
    pub timeout: Duration,
}

/// Reads `fetch`'s arguments.
///
/// # Errors
///
/// What is wrong with them.
pub fn parse(args: &sumi_args::Parsed) -> Result<Options, String> {
    let url = match args.operands.as_slice() {
        [url] => url.clone(),
        [] => return Err("missing URL".into()),
        _ => return Err("too many operands".into()),
    };
    Ok(Options {
        url,
        to: match args.value("o") {
            None => To::Named,
            Some("-") => To::Stdout,
            Some("") => return Err("-o: empty file name".into()),
            Some(file) => To::File(file.into()),
        },
        quiet: args.has("q"),
        timeout: args
            .value("T")
            .map_or(Ok(Duration::from_secs(60)), parse_timeout)?,
    })
}

// The run.

/// What makes connections.
pub trait Network {
    /// A TCP connection. A read or write that waits for longer than the limit it was made with
    /// fails with [`io::ErrorKind::TimedOut`] or [`io::ErrorKind::WouldBlock`].
    type Stream: Read + Write;

    /// The addresses of `name`.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::NotFound`] or [`io::ErrorKind::InvalidInput`] if there is no such host;
    /// anything else means that it could not be found out.
    fn resolve(&mut self, name: &str) -> io::Result<Vec<Ipv4Addr>>;

    /// Connects to `to` within `limit`, which then holds for each wait on the connection.
    ///
    /// # Errors
    ///
    /// Why it did not.
    fn connect(&mut self, to: SocketAddrV4, limit: Duration) -> io::Result<Self::Stream>;
}

/// Does what `options` says, a file's name being relative to `folder`: the exit code. Only the
/// page goes to `stdout`; messages go to `said`.
pub fn run(
    options: &Options,
    network: &mut impl Network,
    folder: &Path,
    stdout: &mut impl Write,
    said: &mut impl Write,
) -> u8 {
    // Standard error that cannot be written to leaves nobody to tell.
    let mut say = |line: String| drop(writeln!(said, "{line}"));
    let url = match Url::parse(&options.url) {
        Ok(url) => url,
        Err(why) => {
            say(format!("fetch: {why}"));
            return 1;
        }
    };
    let mut output = match &options.to {
        To::Stdout => Output::Stdout(stdout),
        To::Named => Output::file(folder.join(file_name(&url))),
        To::File(name) => match folder.join(name) {
            path if path.is_dir() => Output::file(path.join(file_name(&url))),
            path => Output::file(path),
        },
    };
    match save(&url, network, options.timeout, &mut output) {
        Ok(bytes) => {
            if !options.quiet {
                say(format!("{}: {bytes} bytes", output.name()));
            }
            0
        }
        Err(failure) => {
            let keep = matches!(failure, Failure::CutShort(_));
            let why = match failure {
                Failure::Failed(why) | Failure::CutShort(why) => why,
                Failure::Output(why) => format!("{}: {why}", output.name()),
            };
            say(format!("fetch: {why}{}", output.give_up(keep)));
            1
        }
    }
}

/// Writes what `url` gives to `output`: how many bytes.
fn save(
    url: &Url,
    network: &mut impl Network,
    limit: Duration,
    output: &mut Output<'_, impl Write>,
) -> Result<u64, Failure> {
    let response = crate::http::fetch(url, |url| connect(network, url, limit), output)?;
    if !(200..300).contains(&response.status) {
        let answer = format!("{} {}", response.status, response.reason);
        return Err(Failure::Failed(format!(
            "{}: {}",
            response.url,
            answer.trim_end()
        )));
    }
    output
        .finish()
        .map_err(|e| Failure::Output(crate::reason(&e)))?;
    Ok(response.bytes)
}

/// Connects to the first address of `url`'s host that takes it.
fn connect<N: Network>(network: &mut N, url: &Url, limit: Duration) -> Result<N::Stream, String> {
    let mut failed = String::new();
    for addr in addresses(url.host(), |name| network.resolve(name))? {
        match network.connect(SocketAddrV4::new(addr, url.port()), limit) {
            Ok(stream) => return Ok(stream),
            Err(e) => failed = format!("{url}: cannot connect to {addr}: {}", why(&e)),
        }
    }
    Err(failed)
}

// The output.

/// The most bytes of a file's name.
const NAME_MAX: usize = 255;
/// How many names are tried for the file beside an old one.
const NAMES_TRIED: u32 = 100;

/// Where the page is written.
enum Output<'a, W> {
    Stdout(&'a mut W),
    File {
        path: PathBuf,
        /// `None` until something is written.
        open: Option<(File, Place)>,
    },
}

/// What the open file is to the path the page is for.
enum Place {
    /// The file at the path, made for the page.
    New,
    /// This file beside an old one, whose place it takes at the end.
    Beside(PathBuf),
    /// What was at the path, and is no file.
    Device,
}

impl<W: Write> Output<'_, W> {
    fn file(path: PathBuf) -> Self {
        Output::File { path, open: None }
    }

    /// What messages call it.
    fn name(&self) -> String {
        match self {
            Output::Stdout(_) => "standard output".into(),
            Output::File { path, .. } => path.display().to_string(),
        }
    }

    /// The writer behind it; a file is opened the first time.
    fn writer(&mut self) -> io::Result<&mut dyn Write> {
        Ok(match self {
            Output::Stdout(out) => out,
            Output::File { path, open } => {
                let (file, _) = match open {
                    Some(open) => open,
                    None => open.insert(open_for(path)?),
                };
                file
            }
        })
    }

    /// The page is whole, and may have been empty: it takes its place.
    fn finish(&mut self) -> io::Result<()> {
        self.writer()?.flush()?;
        match self {
            Output::File {
                path,
                open: Some((_, Place::Beside(new))),
            } => fs::rename(new, path),
            _ => Ok(()),
        }
    }

    /// The page is not whole: removes the file made for it, unless its start is to be kept.
    /// What became of the files, to end a message with; nothing if none was made.
    fn give_up(self, keep: bool) -> String {
        let name = self.name();
        let Output::File {
            path,
            open: Some((file, place)),
        } = self
        else {
            return String::new();
        };
        drop(file);
        let (part, removed) = match place {
            Place::New => (path, "was removed"),
            Place::Beside(new) => (new, "is unchanged"),
            Place::Device => return String::new(),
        };
        if keep || fs::remove_file(&part).is_err() {
            format!("; what came is in {}", part.display())
        } else {
            format!("; {name} {removed}")
        }
    }
}

/// Opens the file a page for `path` is written to.
fn open_for(path: &Path) -> io::Result<(File, Place)> {
    match fs::metadata(path) {
        Ok(old) if old.is_dir() => Err(crate::is_a_directory()),
        Ok(old) if old.is_file() => {
            let (file, new) = create_beside(path)?;
            match platform::set_mode(&new, platform::mode(&old)) {
                Ok(()) => Ok((file, Place::Beside(new))),
                Err(e) => {
                    let _ = fs::remove_file(&new);
                    Err(e)
                }
            }
        }
        Ok(_) => Ok((File::options().write(true).open(path)?, Place::Device)),
        // One that appears only now is not touched.
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok((File::create_new(path)?, Place::New)),
        Err(e) => Err(e),
    }
}

/// Makes `.fetch.XXXXXX.NAME` in the folder of the file `path`, with a number that is free; a
/// long NAME is cut. Nobody else can read it until it has the old file's mode.
fn create_beside(path: &Path) -> io::Result<(File, PathBuf)> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let first = std::process::id();
    for number in (0..NAMES_TRIED).map(|n| first.wrapping_add(n) % 1_000_000) {
        let start = format!(".fetch.{number:06}.");
        let room = name.floor_char_boundary(NAME_MAX - start.len());
        let new = path.with_file_name(start + &name[..room]);
        match platform::create_private(&new) {
            Ok(file) => return Ok((file, new)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

impl<W: Write> Write for Output<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.writer()?.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer()?.flush()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::fs;
    use std::io::ErrorKind;
    use std::net::{TcpListener, TcpStream};
    use std::rc::Rc;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::thread;

    use super::*;
    use crate::{platform, specs};

    fn options(line: &str) -> Result<Options, String> {
        let words = line.split_whitespace().map(String::from);
        match specs::FETCH.parse(words) {
            Ok(args) => parse(&args),
            Err(sumi_args::Usage::Error(why)) => Err(why),
            Err(sumi_args::Usage::Help) => panic!("{line}: help"),
        }
    }

    // Reading.

    #[test]
    fn fetch_flags() {
        let plain = Options {
            url: "http://a/b".into(),
            to: To::Named,
            quiet: false,
            timeout: Duration::from_secs(60),
        };
        assert_eq!(options("http://a/b"), Ok(plain.clone()));
        assert_eq!(
            options("-q -T 5 -o x/y http://a/b"),
            Ok(Options {
                to: To::File("x/y".into()),
                quiet: true,
                timeout: Duration::from_secs(5),
                ..plain.clone()
            })
        );
        assert_eq!(
            options("http://a/b -o -"),
            Ok(Options {
                to: To::Stdout,
                ..plain
            })
        );
        for (line, why) in [
            ("", "missing URL"),
            ("http://a/ http://b/", "too many operands"),
            ("-o", "option -o needs a value"),
            ("-T 0 http://a/", "invalid timeout: '0'"),
            ("-T -1 http://a/", "invalid timeout: '-1'"),
            ("-T 1.5 http://a/", "invalid timeout: '1.5'"),
            ("-T x http://a/", "invalid timeout: 'x'"),
            ("-r http://a/", "unknown option -r"),
            ("-v http://a/", "unknown option -v"),
            ("-qa http://a/", "unknown option -a"),
            ("--output x http://a/", "unknown option --output"),
        ] {
            assert_eq!(options(line), Err(why.into()), "{line}");
        }
        let empty = ["-o", "", "http://a/"].map(String::from).into_iter();
        assert_eq!(
            parse(&specs::FETCH.parse(empty).unwrap()),
            Err("-o: empty file name".into())
        );
    }

    // Fakes.

    const OLD_MODE: u32 = 0o604;

    /// The file a new `name` is written to while there is an old one.
    fn beside(name: &str) -> String {
        format!(".fetch.{:06}.{name}", std::process::id() % 1_000_000)
    }

    /// A folder of its own, removed when dropped.
    struct Folder(PathBuf);

    impl Folder {
        fn new() -> Folder {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            // Relaxed: only the numbers' uniqueness matters.
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("sumi-fetch-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir(&path).unwrap();
            Folder(path)
        }

        /// Makes the file `name`, with a mode no new file gets by itself.
        fn put(&self, name: &str, contents: &str) {
            let path = self.0.join(name);
            fs::write(&path, contents).unwrap();
            platform::set_mode(&path, OLD_MODE).unwrap();
        }

        fn mode(&self, name: &str) -> u32 {
            platform::mode(&fs::metadata(self.0.join(name)).unwrap())
        }

        /// Its files' names and contents.
        fn files(&self) -> Vec<(String, String)> {
            let mut files: Vec<_> = fs::read_dir(&self.0)
                .unwrap()
                .map(|entry| entry.unwrap())
                .filter(|entry| entry.path().is_file())
                .map(|entry| {
                    let name = entry.file_name().into_string().unwrap();
                    (name, fs::read_to_string(entry.path()).unwrap())
                })
                .collect();
            files.sort();
            files
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// The other side of a connection: gives `answer`, then its end or `fails`.
    struct Server {
        answer: VecDeque<u8>,
        fails: Option<ErrorKind>,
        sent: Rc<RefCell<Vec<u8>>>,
    }

    impl Read for Server {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.answer.read(buf)? {
                0 => self.fails.map_or(Ok(0), |kind| Err(kind.into())),
                n => Ok(n),
            }
        }
    }

    impl Write for Server {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.sent.borrow_mut().write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    type Answer = Result<(&'static str, Option<ErrorKind>), ErrorKind>;

    /// A network where `web.test` has two addresses, and each connection gets the next answer.
    #[derive(Default)]
    struct Web {
        answers: VecDeque<Answer>,
        connected: Vec<(SocketAddrV4, Duration)>,
        sent: Rc<RefCell<Vec<u8>>>,
    }

    const FIRST: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 7);
    const SECOND: Ipv4Addr = Ipv4Addr::new(10, 0, 2, 8);

    impl Network for Web {
        type Stream = Server;

        fn resolve(&mut self, name: &str) -> io::Result<Vec<Ipv4Addr>> {
            match name {
                "web.test" => Ok(vec![FIRST, SECOND]),
                "none.test" => Ok(Vec::new()),
                "slow.test" => Err(ErrorKind::TimedOut.into()),
                _ => Err(ErrorKind::NotFound.into()),
            }
        }

        fn connect(&mut self, to: SocketAddrV4, limit: Duration) -> io::Result<Server> {
            self.connected.push((to, limit));
            let (answer, fails) = self.answers.pop_front().expect("one connection too many")?;
            Ok(Server {
                answer: answer.bytes().collect(),
                fails,
                sent: Rc::clone(&self.sent),
            })
        }
    }

    fn web(answers: &[Answer]) -> Web {
        Web {
            answers: answers.iter().copied().collect(),
            ..Web::default()
        }
    }

    const HELLO: Answer = Ok(("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello", None));

    /// What a run did: its exit code, standard output and what it said, `folder` taken out.
    fn ran(line: &str, network: &mut impl Network, folder: &Folder) -> (u8, String, String) {
        let (mut out, mut said) = (Vec::new(), Vec::new());
        let options = options(line).unwrap();
        let code = run(&options, network, &folder.0, &mut out, &mut said);
        let said = String::from_utf8(said).unwrap();
        let folder = format!("{}/", folder.0.display());
        (
            code,
            String::from_utf8(out).unwrap(),
            said.replace(&folder, ""),
        )
    }

    fn done(out: &str, said: &str) -> (u8, String, String) {
        (0, out.into(), said.into())
    }

    fn failed(said: &str) -> (u8, String, String) {
        (1, String::new(), said.into())
    }

    fn file(name: &str, contents: &str) -> (String, String) {
        (name.into(), contents.into())
    }

    // Where it goes.

    #[test]
    fn a_page_is_saved_under_its_name() {
        for (line, said, saved) in [
            ("http://web.test/a/b.txt?c", "b.txt: 5 bytes\n", "b.txt"),
            ("http://web.test/", "fetch.out: 5 bytes\n", "fetch.out"),
            // A file, though -o - is standard output.
            ("http://web.test/-", "-: 5 bytes\n", "-"),
            ("-o c.txt http://web.test/a/b", "c.txt: 5 bytes\n", "c.txt"),
            // A folder, as FreeBSD's takes one.
            ("-o . http://web.test/a/b", "./b: 5 bytes\n", "b"),
            ("-q http://web.test/b", "", "b"),
        ] {
            let folder = Folder::new();
            let mut web = web(&[HELLO]);
            assert_eq!(ran(line, &mut web, &folder), done("", said), "{line}");
            assert_eq!(folder.files(), [file(saved, "hello")], "{line}");
        }
    }

    #[test]
    fn standard_output_gets_only_the_page() {
        for (line, said) in [
            ("-o - http://web.test/a", "standard output: 5 bytes\n"),
            ("-q -o - http://web.test/a", ""),
        ] {
            let folder = Folder::new();
            let mut web = web(&[HELLO]);
            assert_eq!(ran(line, &mut web, &folder), done("hello", said));
            assert_eq!(folder.files(), []);
        }
    }

    /// Success leaves a file, whatever was there before, also when nothing was to come.
    #[test]
    fn an_empty_page_is_an_empty_file() {
        for answer in [
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 204 No Content\r\n\r\n",
        ] {
            let folder = Folder::new();
            folder.put("a", "a longer old one");
            let mut web = web(&[Ok((answer, None))]);
            assert_eq!(
                ran("http://web.test/a", &mut web, &folder),
                done("", "a: 0 bytes\n")
            );
            assert_eq!(folder.files(), [file("a", "")]);
        }
    }

    // The network.

    #[test]
    fn the_request_goes_to_the_urls_host_and_port() {
        for (line, to, limit, host) in [
            (
                "-o - -T 7 http://web.test:8080/a?b",
                SocketAddrV4::new(FIRST, 8080),
                7,
                "web.test:8080",
            ),
            (
                "-o - http://10.0.2.2/a?b",
                SocketAddrV4::new(Ipv4Addr::new(10, 0, 2, 2), 80),
                60,
                "10.0.2.2",
            ),
        ] {
            let mut web = web(&[HELLO]);
            assert_eq!(ran(line, &mut web, &Folder::new()).0, 0);
            assert_eq!(web.connected, [(to, Duration::from_secs(limit))]);
            let sent = String::from_utf8(web.sent.take()).unwrap();
            let start = format!("GET /a?b HTTP/1.1\r\nHost: {host}\r\n");
            assert!(sent.starts_with(&start), "{sent}");
        }
    }

    #[test]
    fn each_address_is_tried() {
        let mut one = web(&[Err(ErrorKind::ConnectionRefused), HELLO]);
        assert_eq!(
            ran("-o - http://web.test/", &mut one, &Folder::new()),
            done("hello", "standard output: 5 bytes\n")
        );
        let tried: Vec<_> = one.connected.iter().map(|(to, _)| *to.ip()).collect();
        assert_eq!(tried, [FIRST, SECOND]);

        let mut none = web(&[Err(ErrorKind::HostUnreachable), Err(ErrorKind::TimedOut)]);
        assert_eq!(
            ran("-o - http://web.test/", &mut none, &Folder::new()),
            failed("fetch: http://web.test/: cannot connect to 10.0.2.8: Operation timed out\n")
        );
    }

    #[test]
    fn a_redirect_is_followed_and_keeps_the_name() {
        let folder = Folder::new();
        let mut web = web(&[
            Ok((
                "HTTP/1.1 301 Moved\r\nLocation: //10.0.2.9:81/c\r\n\r\n",
                None,
            )),
            HELLO,
        ]);
        assert_eq!(
            ran("http://web.test/a", &mut web, &folder),
            done("", "a: 5 bytes\n")
        );
        assert_eq!(folder.files(), [file("a", "hello")]);
        let last = SocketAddrV4::new(Ipv4Addr::new(10, 0, 2, 9), 81);
        assert_eq!(web.connected[1].0, last);
    }

    // Failures.

    /// Nothing usable came: no file is made, and one of that name keeps what it had. `-q` does
    /// not hide why.
    #[test]
    fn a_failure_before_the_page_touches_no_file() {
        let answer = |text| Ok((text, None));
        for (url, answers, said) in [
            (
                "https://web.test/a",
                vec![],
                "https is not supported until phase 12 (TLS)",
            ),
            (
                "http://nowhere.test/a",
                vec![],
                "cannot resolve nowhere.test: Unknown host",
            ),
            (
                "http://none.test/a",
                vec![],
                "cannot resolve none.test: Unknown host",
            ),
            (
                "http://slow.test/a",
                vec![],
                "cannot resolve slow.test: Host name lookup failure",
            ),
            (
                "http://10.0.2.2/a",
                vec![Err(ErrorKind::ConnectionRefused)],
                "http://10.0.2.2/a: cannot connect to 10.0.2.2: Connection refused",
            ),
            (
                "http://web.test/a",
                vec![answer("HTTP/1.1 404 Not Found\r\n\r\nno such page")],
                "http://web.test/a: 404 Not Found",
            ),
            (
                "http://web.test/a",
                vec![answer("HTTP/1.1 500\r\n\r\noh")],
                "http://web.test/a: 500",
            ),
            // A redirect to nowhere.
            (
                "http://web.test/a",
                vec![answer("HTTP/1.1 302 Found\r\n\r\nmoved")],
                "http://web.test/a: 302 Found",
            ),
            (
                "http://web.test/a",
                vec![
                    answer("HTTP/1.1 302 Found\r\nLocation: /b\r\n\r\n"),
                    answer("HTTP/1.1 404 No\x1b[2J\r\n\r\n"),
                ],
                "http://web.test/b: 404 No?[2J",
            ),
            (
                "http://web.test/a",
                vec![answer("HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n")],
                "http://web.test/a: a bad Content-Length: -1",
            ),
            (
                "http://web.test/a",
                vec![answer("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n")],
                "http://web.test/a: ended early, after 0 of 5 bytes",
            ),
        ] {
            for to in ["", "-o a ", "-q ", "-o - "] {
                let folder = Folder::new();
                let line = format!("{to}{url}");
                let said = failed(&format!("fetch: {said}\n"));
                assert_eq!(ran(&line, &mut web(&answers), &folder), said, "{line}");
                assert_eq!(folder.files(), [], "{line}");

                folder.put("a", "old");
                assert_eq!(ran(&line, &mut web(&answers), &folder), said, "{line}");
                assert_eq!(folder.files(), [file("a", "old")], "{line}");
            }
        }
    }

    /// The page replaces an old file at once and whole, and with its mode.
    #[test]
    fn a_page_replaces_an_old_file() {
        for line in [
            "http://web.test/a",
            "-o a http://web.test/b",
            "-o . http://web.test/a",
        ] {
            let folder = Folder::new();
            folder.put("a", "a longer old one");
            assert_eq!(ran(line, &mut web(&[HELLO]), &folder).0, 0);
            assert_eq!(folder.files(), [file("a", "hello")]);
            assert_eq!(folder.mode("a"), OLD_MODE);
        }
    }

    const PART: &str = "HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nhello";

    /// As FreeBSD's `fetch` without `-r` and `-R`: the start of a page is kept only if its
    /// length was known and the connection just ended. An old file outlives every failure.
    #[test]
    fn a_part_is_kept_when_the_server_stops_and_removed_otherwise() {
        let chunked = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n";
        let bad_chunk = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\nx\r\n";
        let to_the_end = "HTTP/1.1 200 OK\r\n\r\nhello";
        let (reset, silent) = (Some(ErrorKind::ConnectionReset), Some(ErrorKind::TimedOut));
        for (answer, fails, said, kept) in [
            (PART, None, "ended early, after 5 of 9 bytes", true),
            (PART, silent, "timed out, after 5 of 9 bytes", false),
            (PART, reset, "Connection reset by peer", false),
            (chunked, None, "ended early, after 5 bytes", false),
            (chunked, silent, "timed out, after 5 bytes", false),
            (chunked, reset, "Connection reset by peer", false),
            (bad_chunk, None, "a bad chunk size", false),
            (to_the_end, silent, "timed out, after 5 bytes", false),
            (to_the_end, reset, "Connection reset by peer", false),
        ] {
            for (quiet, old) in [("", false), ("-q ", false), ("", true), ("-q ", true)] {
                let folder = Folder::new();
                if old {
                    folder.put("a", "old");
                }
                let what = format!("{answer:?} {fails:?} old: {old}");
                let part = if old { beside("a") } else { "a".into() };
                let became = match (kept, old) {
                    (true, _) => format!("what came is in {part}"),
                    (false, true) => "a is unchanged".into(),
                    (false, false) => "a was removed".into(),
                };
                assert_eq!(
                    ran(
                        &format!("{quiet}http://web.test/a"),
                        &mut web(&[Ok((answer, fails))]),
                        &folder
                    ),
                    failed(&format!("fetch: http://web.test/a: {said}; {became}\n")),
                    "{what}"
                );
                let mut files = Vec::new();
                if kept {
                    files.push(file(&part, "hello"));
                }
                if old {
                    files.push(file("a", "old"));
                    assert_eq!(folder.mode("a"), OLD_MODE, "{what}");
                }
                assert_eq!(folder.files(), files, "{what}");
            }
        }
        // Standard output has what came; there is no file to speak of.
        assert_eq!(
            ran(
                "-o - http://web.test/a",
                &mut web(&[Ok((PART, None))]),
                &Folder::new()
            ),
            (
                1,
                "hello".into(),
                "fetch: http://web.test/a: ended early, after 5 of 9 bytes\n".into()
            )
        );
    }

    /// The name of the file beside the old one is free, and no longer than a name can be.
    #[test]
    fn the_file_beside_gets_a_name_of_its_own() {
        let folder = Folder::new();
        folder.put("a", "old");
        let taken = beside("a");
        folder.put(&taken, "another's");
        assert_eq!(ran("http://web.test/a", &mut web(&[HELLO]), &folder).0, 0);
        assert_eq!(
            folder.files(),
            [file(&taken, "another's"), file("a", "hello")]
        );

        let folder = Folder::new();
        let long = format!("{}{}", "xx", "é".repeat(126));
        folder.put(&long, "old");
        let line = format!("-o {long} http://web.test/a");
        assert_eq!(ran(&line, &mut web(&[Ok((PART, None))]), &folder).0, 1);
        let mut part = beside(&long);
        // The last é that would fit only in part is left out.
        part.truncate(254);
        assert_eq!(folder.files(), [file(&part, "hello"), file(&long, "old")]);
        assert_eq!(ran(&line, &mut web(&[HELLO]), &folder).0, 0);
        assert!(folder.files().contains(&file(&long, "hello")));
        assert_eq!(folder.files().len(), 2);
    }

    /// What is to become an unreadable file is never readable, not even before it has its mode.
    #[test]
    fn the_file_beside_starts_private() {
        let folder = Folder::new();
        let (_, new) = create_beside(&folder.0.join("a")).unwrap();
        let mode = platform::mode(&fs::metadata(new).unwrap());
        assert_eq!(mode, 0o600);
    }

    /// Gives a page in two parts, and does something between them.
    struct Meanwhile<F> {
        parts: Vec<&'static [u8]>,
        does: F,
    }

    impl<F: FnMut()> Read for Meanwhile<F> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let part = self.parts.remove(0);
            if self.parts.is_empty() {
                (self.does)();
            }
            buf[..part.len()].copy_from_slice(part);
            Ok(part.len())
        }
    }

    impl<F> Write for Meanwhile<F> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct Once<F>(Option<F>);

    impl<F: FnMut()> Network for Once<F> {
        type Stream = Meanwhile<F>;

        fn resolve(&mut self, _: &str) -> io::Result<Vec<Ipv4Addr>> {
            Ok(vec![FIRST])
        }

        fn connect(&mut self, _: SocketAddrV4, _: Duration) -> io::Result<Meanwhile<F>> {
            Ok(Meanwhile {
                parts: vec![b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhel", b"lo"],
                does: self.0.take().expect("one connection too many"),
            })
        }
    }

    /// Until the page is whole, the old file is there to be read.
    #[test]
    fn the_old_file_stays_until_the_page_is_whole() {
        let folder = Folder::new();
        folder.put("a", "old");
        let look = || {
            assert_eq!(
                folder.files(),
                [file(&beside("a"), "hel"), file("a", "old")]
            )
        };
        let mut network = Once(Some(look));
        assert_eq!(
            ran("http://web.test/a", &mut network, &folder),
            done("", "a: 5 bytes\n")
        );
        assert_eq!(folder.files(), [file("a", "hello")]);
    }

    /// A folder in the old file's place cannot be replaced.
    #[test]
    fn a_page_that_cannot_take_its_place_is_a_failure() {
        let folder = Folder::new();
        folder.put("a", "old");
        let change = || {
            fs::remove_file(folder.0.join("a")).unwrap();
            fs::create_dir(folder.0.join("a")).unwrap();
        };
        assert_eq!(
            ran("http://web.test/a", &mut Once(Some(change)), &folder),
            failed("fetch: a: is a directory; a is unchanged\n")
        );
        assert_eq!(folder.files(), []);
    }

    /// A folder where the file should be: nothing is written.
    #[test]
    fn a_folder_is_no_file() {
        let folder = Folder::new();
        fs::create_dir(folder.0.join("a")).unwrap();
        assert_eq!(
            ran("http://web.test/a", &mut web(&[HELLO]), &folder),
            failed("fetch: a: is a directory\n")
        );
    }

    /// As FreeBSD's: the new file takes a link's place, and what the link led to stays.
    #[test]
    #[cfg(unix)]
    fn a_link_is_replaced_not_followed() {
        let folder = Folder::new();
        folder.put("real", "old");
        std::os::unix::fs::symlink("real", folder.0.join("a")).unwrap();
        let old = [file("a", "old"), file("real", "old")];
        let reset = Ok((PART, Some(ErrorKind::ConnectionReset)));
        assert_eq!(
            ran("http://web.test/a", &mut web(&[reset]), &folder),
            failed("fetch: http://web.test/a: Connection reset by peer; a is unchanged\n")
        );
        assert_eq!(folder.files(), old);
        assert!(folder.0.join("a").is_symlink());
        assert_eq!(ran("http://web.test/a", &mut web(&[HELLO]), &folder).0, 0);
        assert_eq!(folder.files(), [file("a", "hello"), file("real", "old")]);
        assert!(!folder.0.join("a").is_symlink());
    }

    /// A device is written to as it is, and is not `fetch`'s to remove.
    #[test]
    #[cfg(unix)]
    fn a_device_is_written_to_and_left_alone() {
        let folder = Folder::new();
        // A link of its own, which a mistake would remove or replace, not the device.
        std::os::unix::fs::symlink("/dev/null", folder.0.join("null")).unwrap();
        for (answer, code, said) in [
            (HELLO, 0, "null: 5 bytes\n"),
            (
                Ok((PART, None)),
                1,
                "fetch: http://web.test/a: ended early, after 5 of 9 bytes\n",
            ),
            (
                Ok((PART, Some(ErrorKind::ConnectionReset))),
                1,
                "fetch: http://web.test/a: Connection reset by peer\n",
            ),
        ] {
            assert_eq!(
                ran("-o null http://web.test/a", &mut web(&[answer]), &folder),
                (code, String::new(), said.into())
            );
            assert!(folder.0.join("null").is_symlink());
            assert_eq!(folder.files(), []);
        }
    }

    /// Takes a few bytes, and then has no room; or fails when flushed.
    struct Full(usize);

    impl Write for Full {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let n = bytes.len().min(self.0);
            self.0 -= n;
            match n {
                0 => Err(ErrorKind::StorageFull.into()),
                n => Ok(n),
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(ErrorKind::StorageFull.into())
        }
    }

    #[test]
    fn output_that_cannot_be_written_is_a_failure() {
        let options = options("-o - http://web.test/a").unwrap();
        // 5 bytes fit, and are then lost when flushed.
        for room in [3, 5] {
            let mut said = Vec::new();
            let folder = Folder::new();
            let mut out = Full(room);
            let code = run(&options, &mut web(&[HELLO]), &folder.0, &mut out, &mut said);
            assert_eq!(code, 1);
            assert_eq!(said, b"fetch: standard output: no space\n");
        }
        let folder = Folder::new();
        for answer in [HELLO, Ok(("HTTP/1.1 204 No\r\n\r\n", None))] {
            assert_eq!(
                ran("-o no/a http://web.test/a", &mut web(&[answer]), &folder),
                failed("fetch: no/a: not found\n")
            );
        }
    }

    // Real sockets, as `std::net`'s will be.

    struct Loopback;

    impl Network for Loopback {
        type Stream = TcpStream;

        fn resolve(&mut self, _: &str) -> io::Result<Vec<Ipv4Addr>> {
            Err(ErrorKind::NotFound.into())
        }

        fn connect(&mut self, to: SocketAddrV4, limit: Duration) -> io::Result<TcpStream> {
            let stream = TcpStream::connect_timeout(&to.into(), limit)?;
            stream.set_read_timeout(Some(limit))?;
            stream.set_write_timeout(Some(limit))?;
            Ok(stream)
        }
    }

    /// A server for one request: it gives `answer`, and with `open` holds the connection until
    /// the client has gone. Its URL.
    fn serve(answer: &'static [u8], open: bool) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let url = format!("http://{}/a", listener.local_addr().unwrap());
        let serving = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let (mut request, mut chunk) = (Vec::new(), [0; 1024]);
            while !request.ends_with(b"\r\n\r\n") {
                let n = stream.read(&mut chunk).unwrap();
                assert!(n > 0, "the request ended early");
                request.extend(&chunk[..n]);
            }
            stream.write_all(answer).unwrap();
            if open {
                let _ = stream.read(&mut chunk);
            }
        });
        (url, serving)
    }

    #[test]
    fn fetches_over_a_real_connection() {
        // The end of the length is the end, though the connection stays open.
        let answer = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
        let (url, serving) = serve(answer, true);
        let folder = Folder::new();
        assert_eq!(ran(&url, &mut Loopback, &folder), done("", "a: 5 bytes\n"));
        assert_eq!(folder.files(), [file("a", "hello")]);
        serving.join().unwrap();
    }

    #[test]
    fn a_real_silent_server_times_out() {
        let answer = b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nhello";
        let (url, serving) = serve(answer, true);
        let folder = Folder::new();
        assert_eq!(
            ran(&format!("-T 1 {url}"), &mut Loopback, &folder),
            failed(&format!(
                "fetch: {url}: timed out, after 5 of 9 bytes; a was removed\n"
            ))
        );
        serving.join().unwrap();
    }
}
