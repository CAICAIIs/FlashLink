// SPDX-License-Identifier: GPL-3.0-only
//! Mutual X.509 SHA-256 certificate fingerprint authentication for QUIC (TLS 1.3).
//!
//! FlashLink pairing establishes self-signed X.509 certificates on both endpoints.
//! Rather than relying on WebPKI roots, both sides pin the exact 32-byte SHA-256
//! digest of their paired peer's leaf DER certificate during the TLS 1.3 handshake.

use crate::config::TransportTuning;
use crate::protocol::ALPN;
use flashlink_wan_signaling::{fingerprint, lower_hex};
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName, Error as TlsError,
    ServerConfig, SignatureScheme,
};
use sha2::{Digest, Sha256};
use std::io;
use std::sync::Arc;

/// Local endpoint X.509 identity (certificate + private key).
pub struct Identity {
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
    fingerprint: String,
}

impl Identity {
    /// Load an endpoint identity from PEM-encoded certificate and private key bytes.
    pub fn from_pem(cert_pem: &[u8], key_pem: &[u8]) -> io::Result<Self> {
        let cert = CertificateDer::from_pem_slice(cert_pem).map_err(|e| {
            io::Error::new(io::ErrorKind::InvalidData, format!("invalid cert PEM: {e}"))
        })?;
        let key = PrivateKeyDer::from_pem_slice(key_pem).map_err(|e| {
            io::Error::new(io::ErrorKind::InvalidData, format!("invalid key PEM: {e}"))
        })?;
        Ok(Self::from_der(cert, key))
    }

    /// Construct an endpoint identity from DER-encoded certificate and private key.
    pub fn from_der(cert: CertificateDer<'static>, key: PrivateKeyDer<'static>) -> Self {
        let fp = fingerprint(cert.as_ref());
        Self {
            cert,
            key,
            fingerprint: fp,
        }
    }

    /// 64-character lowercase hex SHA-256 fingerprint of the leaf DER certificate.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    pub fn clone_identity(&self) -> Self {
        Self {
            cert: self.cert.clone(),
            key: self.key.clone_key(),
            fingerprint: self.fingerprint.clone(),
        }
    }
}

/// Parse a 64-char lowercase hex SHA-256 fingerprint into 32 raw bytes.
pub fn parse_fingerprint(hex: &str) -> io::Result<[u8; 32]> {
    if !lower_hex(hex, 64) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected 64-char lowercase hex SHA-256 fingerprint",
        ));
    }
    let mut out = [0u8; 32];
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    }
    Ok(out)
}

fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn matches_pin(cert: &CertificateDer<'_>, expected: &[u8; 32]) -> bool {
    let actual: [u8; 32] = Sha256::digest(cert.as_ref()).into();
    ct_eq_32(&actual, expected)
}

#[derive(Debug)]
struct PinnedServerVerifier {
    expected: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        if matches_pin(end_entity, &self.expected) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(TlsError::InvalidCertificate(
                CertificateError::UnknownIssuer,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[derive(Debug)]
struct PinnedClientVerifier {
    expected: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl ClientCertVerifier for PinnedClientVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, TlsError> {
        if matches_pin(end_entity, &self.expected) {
            Ok(ClientCertVerified::assertion())
        } else {
            Err(TlsError::InvalidCertificate(
                CertificateError::UnknownIssuer,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }
}

/// Build a mutual-TLS 1.3 QUIC server config pinned to a single paired client fingerprint.
pub fn build_server_config(
    identity: &Identity,
    expected_client_fingerprint: &str,
    tuning: &TransportTuning,
) -> io::Result<quinn::ServerConfig> {
    let expected = parse_fingerprint(expected_client_fingerprint)?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(PinnedClientVerifier {
        expected,
        provider: provider.clone(),
    });
    let mut tls = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| io::Error::other(format!("TLS 1.3 server config failed: {e}")))?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![identity.cert.clone()], identity.key.clone_key())
        .map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid host identity: {e}"),
            )
        })?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let quic_crypto = QuicServerConfig::try_from(tls)
        .map_err(|e| io::Error::other(format!("QUIC server crypto failed: {e}")))?;
    let mut server = quinn::ServerConfig::with_crypto(Arc::new(quic_crypto));
    server.transport_config(tuning.build_quinn_transport()?);
    Ok(server)
}

/// Build a mutual-TLS 1.3 QUIC client config pinned to a single paired host fingerprint.
pub fn build_client_config(
    identity: &Identity,
    expected_host_fingerprint: &str,
    tuning: &TransportTuning,
) -> io::Result<quinn::ClientConfig> {
    let expected = parse_fingerprint(expected_host_fingerprint)?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(PinnedServerVerifier {
        expected,
        provider: provider.clone(),
    });
    let mut tls = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| io::Error::other(format!("TLS 1.3 client config failed: {e}")))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![identity.cert.clone()], identity.key.clone_key())
        .map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid client identity: {e}"),
            )
        })?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let quic_crypto = QuicClientConfig::try_from(tls)
        .map_err(|e| io::Error::other(format!("QUIC client crypto failed: {e}")))?;
    let mut client = quinn::ClientConfig::new(Arc::new(quic_crypto));
    client.transport_config(tuning.build_quinn_transport()?);
    Ok(client)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_fingerprint_formats() {
        assert!(parse_fingerprint("").is_err());
        assert!(parse_fingerprint(&"A".repeat(64)).is_err());
        assert!(parse_fingerprint(&"a".repeat(63)).is_err());
        assert!(parse_fingerprint(&"g".repeat(64)).is_err());
        assert!(parse_fingerprint(&"a".repeat(64)).is_ok());
    }
}
