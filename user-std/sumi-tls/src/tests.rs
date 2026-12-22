//! What the tests share: a system of a test's own, with `trusted.pem` and the two folders in a
//! temporary folder, and the certificates of `tests/certs` (its `README` says how they were made).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::{env, fs, process};

use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;
use rustls::time_provider::TimeProvider;
use rustls::version::{TLS12, TLS13};
use rustls::{ClientConfig, RootCertStore};

use crate::trust::Places;
use crate::{Clock, Error, config, provider};

mod files;
mod tls;

/// A file of `tests/certs`.
fn cert(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/certs/{name}.pem"));
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The authority B with 1 in place of 0 as the count of its key's unused bits. `webpki` reads the
/// certificate, but could not use the key.
fn odd_key() -> CertificateDer<'static> {
    let mut der = CertificateDer::from_pem_slice(cert("root-b").as_bytes())
        .unwrap()
        .to_vec();
    // The start of a BIT STRING with a point of P-256.
    let start = b"\x03\x42\x00\x04";
    let at = der.windows(4).position(|part| part == start).unwrap();
    der[at + 2] = 1;
    der.into()
}

/// Removed when it goes.
struct System {
    root: PathBuf,
    places: Places,
}

impl System {
    /// Nothing at all: no `trusted.pem` and no folder.
    fn bare() -> System {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = env::temp_dir().join(format!("sumi-tls-{}-{n}", process::id()));
        fs::create_dir(&root).unwrap();
        let places = Places {
            trusted_file: root.join("trusted.pem"),
            trusted_dir: root.join("trusted"),
            blocked_dir: root.join("blocked"),
        };
        System { root, places }
    }

    /// `trusted.pem` holds the test authorities A and B, and both folders are empty.
    fn new() -> System {
        let system = System::bare();
        fs::create_dir(&system.places.trusted_dir).unwrap();
        fs::create_dir(&system.places.blocked_dir).unwrap();
        system.with("trusted.pem", cert("root-a") + &cert("root-b"))
    }

    fn with(self, path: &str, text: impl AsRef<[u8]>) -> System {
        fs::write(self.root.join(path), text).unwrap();
        self
    }

    /// Blocks the authorities of a file of `tests/certs`.
    fn blocking(self, name: &str) -> System {
        self.with("blocked/b.pem", cert(name))
    }

    fn config(&self) -> Result<Arc<ClientConfig>, Error> {
        self.config_at(None, Arc::new(Clock))
    }

    /// With `roots`, a file of this system's, in place of what the system trusts.
    fn config_with(&self, roots: &str) -> Result<Arc<ClientConfig>, Error> {
        self.config_at(Some(&self.root.join(roots)), Arc::new(Clock))
    }

    fn config_at(
        &self,
        roots: Option<&Path>,
        clock: Arc<dyn TimeProvider>,
    ) -> Result<Arc<ClientConfig>, Error> {
        config(&self.places, roots, clock)
    }
}

impl Drop for System {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// The provider has a cipher suite for TLS 1.3 and for 1.2, alone and together.
#[test]
fn the_provider_makes_a_configuration() {
    for versions in [&[&TLS13][..], &[&TLS12], &[&TLS13, &TLS12]] {
        ClientConfig::builder_with_provider(provider())
            .with_protocol_versions(versions)
            .unwrap()
            .with_root_certificates(RootCertStore::empty())
            .with_no_client_auth();
    }
}
