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
use rustls::sign::{CertifiedKey, Signer, SigningKey, SingleCertAndKey};
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, DistinguishedName, Error as TlsError,
    ServerConfig, SignatureAlgorithm, SignatureScheme,
};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::{fmt, io};

const BOUND_ALPN: &[u8] = b"flashlink-wan/2-bound-1";
const BUDGET_ALPN: &[u8] = b"flashlink-wan/2-bound-2";
const PAIRED_PROTOCOLS: &[&[u8]] = &[BUDGET_ALPN, BOUND_ALPN];

/// Only a negotiated, authenticated paired ALPN determines the READY format.
pub(crate) fn budget_negotiated(conn: &quinn::Connection) -> Result<bool, crate::TunnelError> {
    let tls = conn
        .handshake_data()
        .and_then(|data| data.downcast::<quinn::crypto::rustls::HandshakeData>().ok())
        .ok_or(crate::TunnelError::Protocol)?;
    match tls.protocol.as_deref() {
        Some(BUDGET_ALPN) => Ok(true),
        Some(BOUND_ALPN) => Ok(false),
        _ => Err(crate::TunnelError::Protocol),
    }
}

enum IdentityKey {
    Local(PrivateKeyDer<'static>),
    PlatformClient(PlatformClientKey),
}

type SignClientVerify = dyn Fn(&[u8]) -> io::Result<Vec<u8>> + Send + Sync;

#[derive(Clone)]
struct PlatformClientKey(Arc<SignClientVerify>);

impl fmt::Debug for PlatformClientKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PlatformClientKey")
    }
}

impl SigningKey for PlatformClientKey {
    fn algorithm(&self) -> SignatureAlgorithm {
        SignatureAlgorithm::RSA
    }

    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn Signer>> {
        if offered.contains(&SignatureScheme::RSA_PSS_SHA256) {
            Some(Box::new(self.clone()))
        } else {
            None
        }
    }
}

impl Signer for PlatformClientKey {
    fn scheme(&self) -> SignatureScheme {
        SignatureScheme::RSA_PSS_SHA256
    }

    fn sign(&self, message: &[u8]) -> Result<Vec<u8>, TlsError> {
        // RFC 8446 §4.4.3. Only delegate a client CertificateVerify, never a
        // signaling message or a server proof. The transcript hash depends on
        // the cipher suite and can be SHA-384 even with an RSA-PSS-SHA256 key.
        let hash = message
            .strip_prefix(&[0x20; 64])
            .and_then(|rest| rest.strip_prefix(b"TLS 1.3, client CertificateVerify\0"))
            .filter(|hash| matches!(hash.len(), 32 | 48));
        if hash.is_none() {
            return Err(TlsError::General("invalid client CertificateVerify".into()));
        }
        (self.0)(message)
            .ok()
            .filter(|signature| (256..=1024).contains(&signature.len()))
            .ok_or_else(|| TlsError::General("platform client signing failed".into()))
    }
}

/// Local endpoint X.509 identity and its private key or platform signing handle.
pub struct Identity {
    cert: CertificateDer<'static>,
    key: IdentityKey,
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
            key: IdentityKey::Local(key),
            fingerprint: fp,
        }
    }

    /// Use the paired certificate and a non-exportable client key. The platform
    /// signs the full TLS 1.3 CertificateVerify input with RSA-PSS, SHA-256,
    /// MGF1-SHA256 and 32 bytes of salt. No private key bytes cross this API.
    /// The callback runs synchronously during the handshake and must be bounded.
    pub fn from_platform_client(
        cert: CertificateDer<'static>,
        sign: impl Fn(&[u8]) -> io::Result<Vec<u8>> + Send + Sync + 'static,
    ) -> Self {
        Self {
            fingerprint: fingerprint(cert.as_ref()),
            cert,
            key: IdentityKey::PlatformClient(PlatformClientKey(Arc::new(sign))),
        }
    }

    /// 64-character lowercase hex SHA-256 fingerprint of the leaf DER certificate.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    pub fn clone_identity(&self) -> Self {
        Self {
            cert: self.cert.clone(),
            key: match &self.key {
                IdentityKey::Local(key) => IdentityKey::Local(key.clone_key()),
                IdentityKey::PlatformClient(key) => IdentityKey::PlatformClient(key.clone()),
            },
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
    server_config(identity, expected_client_fingerprint, tuning, &[ALPN])
}

pub(crate) fn build_bound_server_config(
    identity: &Identity,
    expected_client_fingerprint: &str,
    tuning: &TransportTuning,
) -> io::Result<quinn::ServerConfig> {
    server_config(
        identity,
        expected_client_fingerprint,
        tuning,
        PAIRED_PROTOCOLS,
    )
}

fn server_config(
    identity: &Identity,
    expected_client_fingerprint: &str,
    tuning: &TransportTuning,
    protocols: &[&[u8]],
) -> io::Result<quinn::ServerConfig> {
    let expected = parse_fingerprint(expected_client_fingerprint)?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(PinnedClientVerifier {
        expected,
        provider: provider.clone(),
    });
    let IdentityKey::Local(key) = &identity.key else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a platform client identity cannot serve host sessions",
        ));
    };
    let mut tls = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| io::Error::other(format!("TLS 1.3 server config failed: {e}")))?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![identity.cert.clone()], key.clone_key())
        .map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid host identity: {e}"),
            )
        })?;
    let paired = protocols != [ALPN];
    tls.alpn_protocols = protocols.iter().map(|p| p.to_vec()).collect();
    tls.max_early_data_size = 0;
    if paired {
        tls.send_tls13_tickets = 0;
    }
    let quic_crypto = QuicServerConfig::try_from(tls)
        .map_err(|e| io::Error::other(format!("QUIC server crypto failed: {e}")))?;
    let mut server = quinn::ServerConfig::with_crypto(Arc::new(quic_crypto));
    let mut transport = tuning.quinn_transport()?;
    if paired {
        // A padded Initial must fit before path MTU discovery can run.
        transport.initial_mtu(tuning.min_mtu);
        // Only the client-initiated BIND/READY stream is needed until admission.
        server.migration(false);
        transport.max_concurrent_bidi_streams(1u32.into());
        transport.max_concurrent_uni_streams(0u32.into());
    }
    server.transport_config(Arc::new(transport));
    Ok(server)
}

/// Build a mutual-TLS 1.3 QUIC client config pinned to a single paired host fingerprint.
pub fn build_client_config(
    identity: &Identity,
    expected_host_fingerprint: &str,
    tuning: &TransportTuning,
) -> io::Result<quinn::ClientConfig> {
    client_config(identity, expected_host_fingerprint, tuning, &[ALPN])
}

pub(crate) fn build_bound_client_config(
    identity: &Identity,
    expected_host_fingerprint: &str,
    tuning: &TransportTuning,
) -> io::Result<quinn::ClientConfig> {
    client_config(
        identity,
        expected_host_fingerprint,
        tuning,
        PAIRED_PROTOCOLS,
    )
}

fn client_config(
    identity: &Identity,
    expected_host_fingerprint: &str,
    tuning: &TransportTuning,
    protocols: &[&[u8]],
) -> io::Result<quinn::ClientConfig> {
    let expected = parse_fingerprint(expected_host_fingerprint)?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(PinnedServerVerifier {
        expected,
        provider: provider.clone(),
    });
    let builder = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| io::Error::other(format!("TLS 1.3 client config failed: {e}")))?
        .dangerous()
        .with_custom_certificate_verifier(verifier);
    let chain = vec![identity.cert.clone()];
    let mut tls = match &identity.key {
        IdentityKey::Local(key) => builder
            .with_client_auth_cert(chain, key.clone_key())
            .map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("invalid client identity: {e}"),
                )
            })?,
        IdentityKey::PlatformClient(key) => {
            let certified = CertifiedKey::new(chain, Arc::new(key.clone()));
            builder.with_client_cert_resolver(Arc::new(SingleCertAndKey::from(certified)))
        }
    };
    let paired = protocols != [ALPN];
    tls.alpn_protocols = protocols.iter().map(|p| p.to_vec()).collect();
    tls.enable_early_data = false;
    // Every paired connection requires a fresh proof. A reused low-level config
    // must also ask the platform again in case the key was locked or removed.
    if paired || matches!(&identity.key, IdentityKey::PlatformClient(_)) {
        tls.resumption = rustls::client::Resumption::disabled();
    }
    let quic_crypto = QuicClientConfig::try_from(tls)
        .map_err(|e| io::Error::other(format!("QUIC client crypto failed: {e}")))?;
    let mut client = quinn::ClientConfig::new(Arc::new(quic_crypto));
    let mut transport = tuning.quinn_transport()?;
    if paired {
        transport.initial_mtu(tuning.min_mtu);
        // READY and all TCP responses use streams the client opened.
        transport.max_concurrent_bidi_streams(0u32.into());
        transport.max_concurrent_uni_streams(0u32.into());
    }
    client.transport_config(Arc::new(transport));
    Ok(client)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(crate) async fn bound_pair(
        old_host: bool,
        old_client: bool,
    ) -> (quinn::Connection, quinn::Connection) {
        let identity = || {
            let cert = rcgen::generate_simple_self_signed(vec!["host.test".into()]).unwrap();
            Identity::from_pem(
                cert.cert.pem().as_bytes(),
                cert.key_pair.serialize_pem().as_bytes(),
            )
            .unwrap()
        };
        let (host, client) = (identity(), identity());
        let tuning = TransportTuning::default();
        let protocols = |old| {
            if old {
                &[BOUND_ALPN][..]
            } else {
                PAIRED_PROTOCOLS
            }
        };
        let listen =
            server_config(&host, client.fingerprint(), &tuning, protocols(old_host)).unwrap();
        let dial =
            client_config(&client, host.fingerprint(), &tuning, protocols(old_client)).unwrap();
        let addr = (std::net::Ipv4Addr::LOCALHOST, 0).into();
        let listener = quinn::Endpoint::server(listen, addr).unwrap();
        let caller = quinn::Endpoint::client(addr).unwrap();
        let outgoing = caller
            .connect_with(dial, listener.local_addr().unwrap(), "host.test")
            .unwrap();
        let incoming = async { listener.accept().await.unwrap().await };
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::try_join!(outgoing, incoming).unwrap()
        })
        .await
        .expect("bound handshake stalled")
    }

    #[tokio::test]
    async fn bound_tls_only_grants_the_binding_stream_before_admission() {
        let (client, host) = bound_pair(false, false).await;
        let _bind = tokio::time::timeout(std::time::Duration::from_secs(1), client.open_bi())
            .await
            .unwrap()
            .unwrap();
        // open_* are immediately ready if the peer granted stream credit.
        tokio::select! {
            biased;
            _ = client.open_bi() => panic!("second stream before admission"),
            _ = client.open_uni() => panic!("unexpected client uni stream"),
            _ = host.open_bi() => panic!("unexpected host bidi stream"),
            _ = host.open_uni() => panic!("unexpected host uni stream"),
            _ = std::future::ready(()) => {}
        }
    }

    #[test]
    fn platform_key_only_delegates_tls13_client_pss() {
        let key = PlatformClientKey(Arc::new(|_| panic!("unexpected platform signing")));
        assert!(key
            .choose_scheme(&[SignatureScheme::RSA_PKCS1_SHA256])
            .is_none());
        let signer = key
            .choose_scheme(&[SignatureScheme::RSA_PSS_SHA256])
            .unwrap();
        assert_eq!(signer.scheme(), SignatureScheme::RSA_PSS_SHA256);
        let mut server_verify = vec![0x20; 64];
        server_verify.extend_from_slice(b"TLS 1.3, server CertificateVerify\0");
        server_verify.extend_from_slice(&[0; 32]);
        assert!(signer.sign(&server_verify).is_err());
        assert!(signer.sign(b"FlashLink-WAN/2\n").is_err());
    }

    #[test]
    fn rejects_invalid_fingerprint_formats() {
        assert!(parse_fingerprint("").is_err());
        assert!(parse_fingerprint(&"A".repeat(64)).is_err());
        assert!(parse_fingerprint(&"a".repeat(63)).is_err());
        assert!(parse_fingerprint(&"g".repeat(64)).is_err());
        assert!(parse_fingerprint(&"a".repeat(64)).is_ok());
    }
}
