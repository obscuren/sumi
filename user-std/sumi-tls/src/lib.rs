//! `sumi-tls`: TLS for Sumi's programs (phase 12 https design §5), on `rustls` with `ring`'s
//! cryptography (`third_party/ring`, invariant T11).

use std::sync::Arc;

use rustls::crypto::CryptoProvider;

#[cfg(target_os = "sumi")]
mod random;

/// The cryptography every connection uses: `ring`'s. Given to each configuration by hand, so
/// nothing depends on a default set for the whole process.
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

#[cfg(test)]
mod tests {
    use rustls::version::{TLS12, TLS13};
    use rustls::{ClientConfig, RootCertStore};

    use super::*;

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
}
