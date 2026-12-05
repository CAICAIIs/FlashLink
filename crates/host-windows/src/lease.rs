//! Pairing is still available without a certificate. A playback heartbeat must prove possession of
//! a currently enabled, exactly pinned Moonlight identity through the TLS client handshake.
use rustls::client::danger::HandshakeSignatureValid;
use rustls::pki_types::{pem::PemObject, CertificateDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{CertificateError, DigitallySignedStruct, DistinguishedName, Error, SignatureScheme};
use sha2::{Digest, Sha256};

use std::{fs, io, path::PathBuf};

#[derive(Debug)]
pub struct PairedClients(pub PathBuf, pub Option<[u8; 32]>);
impl PairedClients {
    pub fn enabled(&self) -> io::Result<Vec<CertificateDer<'static>>> {
        let data: serde_json::Value = serde_json::from_slice(&fs::read(&self.0)?)?;
        let mut certs = Vec::new();
        if let Some(devices) = data
            .pointer("/root/named_devices")
            .and_then(|v| v.as_array())
        {
            for d in devices {
                if let Some(enabled) = d.get("enabled") {
                    if enabled != true && enabled != "true" {
                        continue;
                    }
                }
                let pem = d["cert"]
                    .as_str()
                    .ok_or_else(|| io::Error::other("缺少设备证书"))?;
                certs.push(
                    CertificateDer::from_pem_slice(pem.as_bytes()).map_err(io::Error::other)?,
                );
            }
        }
        Ok(certs)
    }
}
impl ClientCertVerifier for PairedClients {
    fn client_auth_mandatory(&self) -> bool {
        self.1.is_some()
    }
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        if self
            .1
            .is_none_or(|required| required == <[u8; 32]>::from(Sha256::digest(cert.as_ref())))
            && self
                .enabled()
                .is_ok_and(|list| list.iter().any(|known| known == cert))
        {
            Ok(ClientCertVerified::assertion())
        } else {
            Err(Error::InvalidCertificate(CertificateError::UnknownIssuer))
        }
    }
    fn verify_tls12_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls12_signature(
            msg,
            cert,
            sig,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }
    fn verify_tls13_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls13_signature(
            msg,
            cert,
            sig,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn accepts_multiple_enabled_certificates_and_honors_revocation() {
        let dir =
            std::env::temp_dir().join(format!("flashlink-client-pins-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("flashlink-state.json");
        let a = "-----BEGIN CERTIFICATE-----\nAQID\n-----END CERTIFICATE-----\n";
        let b = "-----BEGIN CERTIFICATE-----\nBAUG\n-----END CERTIFICATE-----\n";
        let write = |devices| {
            fs::write(&file, json!({"root":{"named_devices":devices}}).to_string()).unwrap()
        };
        let leaf = CertificateDer::from_pem_slice(a.as_bytes()).unwrap();
        let verifier = PairedClients(file.clone(), None);
        let other = CertificateDer::from_pem_slice(b.as_bytes()).unwrap();
        write(json!([{"cert":a,"enabled":"true"},{"cert":b,"enabled":"false"}]));
        assert!(verifier
            .verify_client_cert(&other, &[], UnixTime::now())
            .is_err());
        assert!(verifier
            .verify_client_cert(&leaf, &[], UnixTime::now())
            .is_ok());
        let first = json!({"uuid":"dev-1","name":"Pixel 9","cert":a,"enabled":true});
        let mut second = json!({"uuid":"dev-2","name":"Pixel 9","cert":b,"enabled":true});
        write(json!([first, second]));
        let session = PairedClients(file.clone(), Some(Sha256::digest(leaf.as_ref()).into()));
        assert!(session.client_auth_mandatory());
        assert!(session
            .verify_client_cert(&leaf, &[], UnixTime::now())
            .is_ok());
        assert!(session
            .verify_client_cert(&other, &[], UnixTime::now())
            .is_err());
        assert!(verifier
            .verify_client_cert(&other, &[], UnixTime::now())
            .is_ok());
        assert!(verifier
            .verify_client_cert(&leaf, &[], UnixTime::now())
            .is_ok());
        // The host disables the selected UUID before it removes the record.
        second["enabled"] = false.into();
        write(json!([first, second]));
        assert!(verifier
            .verify_client_cert(&leaf, &[], UnixTime::now())
            .is_ok());
        assert!(verifier
            .verify_client_cert(&other, &[], UnixTime::now())
            .is_err());
        write(json!([first]));
        assert!(verifier
            .verify_client_cert(&leaf, &[], UnixTime::now())
            .is_ok());
        assert!(verifier
            .verify_client_cert(&other, &[], UnixTime::now())
            .is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
