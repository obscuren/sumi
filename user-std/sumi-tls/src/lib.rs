//! `sumi-tls`: TLS for Sumi's programs (phase 12 https design §5), on `rustls` with `ring`'s
//! cryptography (`third_party/ring`, invariant T11).
//!
//! [`client_config`] gives a program its configuration for `rustls`, for TLS 1.3 and 1.2. It
//! trusts the authorities in `/sys/share/certs/trusted.pem` and `/etc/certs/trusted`, and refuses
//! every key in `/etc/certs/blocked`. A program makes it once and shares it. It does not notice
//! later changes to the files. [`explain`] says in plain words why a connection failed. There is
//! no way to skip the check.

use std::path::Path;
use std::sync::Arc;

use rustls::ClientConfig;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::UnixTime;
use rustls::time_provider::TimeProvider;
use rustls::version::{TLS12, TLS13};

mod error;
mod pem;
#[cfg(target_os = "sumi")]
mod random;
#[cfg(test)]
mod tests;
mod trust;
mod verify;

pub use error::{Error, explain};
use trust::Places;
use verify::Verifier;

/// The cryptography every connection uses: `ring`'s. Given to each configuration by hand, so
/// nothing depends on a default set for the whole process.
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// A configuration that trusts whom the system trusts. Any fault in the files, or a system that
/// does not know the date, gives an error and no configuration.
pub fn client_config() -> Result<Arc<ClientConfig>, Error> {
    config(&Places::sumi(), None, Arc::new(Clock))
}

/// A configuration that trusts the authorities in the PEM file `roots` and no others. What an
/// admin blocked stays blocked, and `/etc/certs/blocked` must be readable. The files of whom the
/// system trusts are not read.
pub fn client_config_with(roots: &Path) -> Result<Arc<ClientConfig>, Error> {
    config(&Places::sumi(), Some(roots), Arc::new(Clock))
}

fn config(
    places: &Places,
    roots: Option<&Path>,
    clock: Arc<dyn TimeProvider>,
) -> Result<Arc<ClientConfig>, Error> {
    if clock.current_time().is_none() {
        return Err(Error::NoDate);
    }
    let provider = provider();
    let verifier = Verifier::new(places.read(roots)?, &provider);
    let config = ClientConfig::builder_with_details(provider, clock)
        .with_protocol_versions(&[&TLS13, &TLS12])
        .expect("`ring` has ciphers for both")
        // `rustls`'s name for any verifier but its own. This one asks for more than its own does.
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// The wall clock. A handshake asks it again, and fails if there is no date then.
#[derive(Debug)]
struct Clock;

impl TimeProvider for Clock {
    /// From the kernel, because `SystemTime` gives 1970 when there is no date.
    #[cfg(target_os = "sumi")]
    fn current_time(&self) -> Option<UnixTime> {
        let ns = sumi_sys::wall_clock_get().ok()??;
        let since_1970 = std::time::Duration::from_nanos(ns);
        Some(UnixTime::since_unix_epoch(since_1970))
    }

    #[cfg(not(target_os = "sumi"))]
    fn current_time(&self) -> Option<UnixTime> {
        Some(UnixTime::now())
    }
}
