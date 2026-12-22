//! The check of a server's certificate: `rustls`'s own, and that no blocked key is in what the
//! server sent or signed it (phase 12 https design §5.1).

use std::iter;
use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{WebPkiServerVerifier, verify_server_cert_signed_by_trust_anchor};
use rustls::crypto::{
    CryptoProvider, WebPkiSupportedAlgorithms, verify_tls12_signature, verify_tls13_signature,
};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::ParsedCertificate;
use rustls::{
    CertificateError, DigitallySignedStruct, Error, OtherError, RootCertStore, SignatureScheme,
};

use crate::error::Blocked;
use crate::trust::{self, Authorities, SEQUENCE, der, key_bits};

#[derive(Debug)]
pub struct Verifier {
    /// `rustls`'s own verifier, with the trusted authorities. `None` when there are none, for
    /// which `rustls` makes no verifier: then every server is unknown.
    trusted: Option<Arc<WebPkiServerVerifier>>,
    blocked: RootCertStore,
    algorithms: WebPkiSupportedAlgorithms,
}

impl Verifier {
    pub fn new(authorities: Authorities, provider: &Arc<CryptoProvider>) -> Verifier {
        let store = |roots| RootCertStore { roots };
        let trusted = store(authorities.trusted);
        Verifier {
            trusted: (!trusted.is_empty()).then(|| {
                WebPkiServerVerifier::builder_with_provider(trusted.into(), provider.clone())
                    .build()
                    .expect("there are authorities, and no revocation lists")
            }),
            blocked: store(authorities.blocked),
            algorithms: provider.signature_verification_algorithms,
        }
    }

    /// Whether `certificate` has a blocked key. One that cannot be read is an error: it could
    /// have one.
    fn is_blocked(&self, certificate: &CertificateDer<'_>) -> Result<bool, Error> {
        let info = ParsedCertificate::try_from(certificate)?.subject_public_key_info();
        let key = der(&info, SEQUENCE)
            .and_then(|(content, _)| key_bits(content))
            .ok_or(CertificateError::BadEncoding)?;
        Ok(trust::holds(&self.blocked.roots, key))
    }

    /// Whether the chain leads to a blocked authority, by its signatures and dates alone.
    fn leads_to_blocked(
        &self,
        server: &CertificateDer<'_>,
        others: &[CertificateDer<'_>],
        now: UnixTime,
    ) -> bool {
        let Ok(server) = ParsedCertificate::try_from(server) else {
            return false;
        };
        let algorithms = self.algorithms.all;
        verify_server_cert_signed_by_trust_anchor(&server, &self.blocked, others, now, algorithms)
            .is_ok()
    }
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        server: &CertificateDer<'_>,
        others: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let blocked = || CertificateError::Other(OtherError(Arc::new(Blocked))).into();
        for certificate in iter::once(server).chain(others) {
            if self.is_blocked(certificate)? {
                return Err(blocked());
            }
        }
        let result = match &self.trusted {
            Some(trusted) => trusted.verify_server_cert(server, others, name, ocsp_response, now),
            None => Err(CertificateError::UnknownIssuer.into()),
        };
        // A server need not send its authority. If that is a blocked one, it is not among the
        // trusted: so it is unknown, or it has the name of a trusted one whose key does not fit.
        match result {
            Err(Error::InvalidCertificate(
                CertificateError::UnknownIssuer
                | CertificateError::BadSignature
                | CertificateError::UnsupportedSignatureAlgorithmForPublicKeyContext { .. },
            )) if self.leads_to_blocked(server, others, now) => Err(blocked()),
            result => result,
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls12_signature(message, certificate, signature, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, certificate, signature, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}
