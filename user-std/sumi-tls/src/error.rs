//! What a person reads when there is no connection (phase 12 https design §5.5).

use std::fmt;
use std::io;
use std::path::PathBuf;

use rustls::CertificateError;
use rustls::pki_types::UnixTime;

/// Why there is no configuration, and so no connection.
#[derive(Debug)]
pub enum Error {
    /// The system does not know the date, or not yet.
    NoDate,
    /// A file or folder of certificates that cannot be read or holds a fault.
    File { path: PathBuf, why: String },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NoDate => {
                f.write_str("this system does not know the date, so it cannot check certificates")
            }
            Error::File { path, why } => write!(f, "cannot use {}: {why}", path.display()),
        }
    }
}

impl std::error::Error for Error {}

/// The verifier's own reason to refuse a server.
#[derive(Debug)]
pub struct Blocked;

impl fmt::Display for Blocked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the certificate's authority is blocked in /etc/certs/blocked")
    }
}

impl std::error::Error for Blocked {}

/// Why a connection over TLS failed, in plain words for a terminal. `None` if `e` is no failure
/// of TLS, but of the network for example.
pub fn explain(e: &io::Error) -> Option<String> {
    use rustls::Error::InvalidCertificate;
    let e = e.get_ref()?.downcast_ref::<rustls::Error>()?;
    Some(match e {
        InvalidCertificate(CertificateError::NotValidForNameContext { presented, .. }) => {
            format!("the certificate is for another name ({})", names(presented))
        }
        InvalidCertificate(CertificateError::UnknownIssuer) => {
            "the certificate is from an authority this system does not trust".into()
        }
        InvalidCertificate(CertificateError::Other(why)) if why.0.is::<Blocked>() => {
            Blocked.to_string()
        }
        InvalidCertificate(CertificateError::ExpiredContext { not_after, .. }) => {
            format!("the certificate expired on {}", day(*not_after))
        }
        InvalidCertificate(CertificateError::NotValidYetContext { not_before, .. }) => {
            format!("the certificate is not valid before {}", day(*not_before))
        }
        other => format!(
            "the secure connection failed: {}",
            plain(&other.to_string())
        ),
    })
}

/// How many of a certificate's names are shown.
const NAMES_MAX: usize = 3;

/// The names of a certificate, which `webpki` gives as `DnsName("sumi.test")` or
/// `IpAddress(192.0.2.1)`, and other kinds in the same way.
fn names(presented: &[String]) -> String {
    if presented.is_empty() {
        return "none".into();
    }
    let bare = |name: &String| {
        let inside = |start, end| name.strip_prefix(start)?.strip_suffix(end);
        plain(
            inside("DnsName(\"", "\")")
                .or_else(|| inside("IpAddress(", ")"))
                .unwrap_or(name),
        )
    };
    let shown: Vec<String> = presented.iter().take(NAMES_MAX).map(bare).collect();
    let shown = shown.join(", ");
    match presented.len().saturating_sub(NAMES_MAX) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// The day as `date -u` prints it: `Fri 11 Dec 2026`.
fn day(time: UnixTime) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let t = sumi_tz::Rule::UTC.calendar(time.as_secs().cast_signed());
    let weekday = DAYS[usize::from(t.weekday)];
    let month = MONTHS[usize::from(t.month) - 1];
    format!("{weekday} {} {month} {}", t.day, t.year)
}

/// The most characters of a text of the server's that are shown.
const SHOWN_MAX: usize = 200;

/// Text of the server's, for a terminal: one line, at most [`SHOWN_MAX`] long, of visible ASCII
/// and spaces, with `?` for anything else. The rule of `fetch`'s `http::plain`.
fn plain(text: &str) -> String {
    let show = |c| if (' '..='~').contains(&c) { c } else { '?' };
    if text.chars().nth(SHOWN_MAX).is_none() {
        return text.chars().map(show).collect();
    }
    let start = text.chars().take(SHOWN_MAX - 3).map(show);
    start.chain("...".chars()).collect()
}
