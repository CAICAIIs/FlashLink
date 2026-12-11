//! Only a local pairing request may omit its certificate. Every authenticated client proves
//! possession of a currently enabled Moonlight identity during the TLS handshake.
use rustls::client::danger::HandshakeSignatureValid;
use rustls::pki_types::{pem::PemObject, CertificateDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{CertificateError, DigitallySignedStruct, DistinguishedName, Error, SignatureScheme};
use sha2::{Digest, Sha256};

use std::{fs, io, path::PathBuf};

#[derive(Clone, Copy, Debug)]
pub enum ClientAuth {
    LocalPairing,
    Paired,
    Session([u8; 32]),
}

#[derive(Debug)]
pub struct PairedClients(pub PathBuf, pub ClientAuth);
impl PairedClients {
    pub fn enabled(&self) -> io::Result<Vec<CertificateDer<'static>>> {
        let data: serde_json::Value = serde_json::from_slice(&fs::read(&self.0)?)?;
        // Sunshine requires a unique enabled device for a certificate. A second
        // UUID carrying the same certificate makes that identity ambiguous,
        // including when either of the two records has already been disabled.
        let mut eligibility = std::collections::HashMap::new();
        if let Some(devices) = data
            .pointer("/root/named_devices")
            .and_then(|v| v.as_array())
        {
            for device in devices {
                let enabled = device
                    .get("enabled")
                    .is_none_or(|v| v == true || v == "true");
                let pem = device["cert"].as_str().unwrap_or("");
                let cert = match CertificateDer::from_pem_slice(pem.as_bytes()) {
                    Ok(cert) => cert,
                    Err(_) if !enabled => continue,
                    Err(error) => return Err(io::Error::other(error)),
                };
                eligibility
                    .entry(cert)
                    .and_modify(|allowed| *allowed = false)
                    .or_insert(enabled);
            }
        }
        Ok(eligibility
            .into_iter()
            .filter_map(|(cert, enabled)| enabled.then_some(cert))
            .collect())
    }
}
impl ClientCertVerifier for PairedClients {
    fn client_auth_mandatory(&self) -> bool {
        !matches!(self.1, ClientAuth::LocalPairing)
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
        if let ClientAuth::Session(required) = self.1 {
            if required != <[u8; 32]>::from(Sha256::digest(cert.as_ref())) {
                return Err(Error::InvalidCertificate(CertificateError::UnknownIssuer));
            }
        }
        if self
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
        let verifier = PairedClients(file.clone(), ClientAuth::Paired);
        assert!(verifier.client_auth_mandatory());
        assert!(!PairedClients(file.clone(), ClientAuth::LocalPairing).client_auth_mandatory());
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
        let session = PairedClients(
            file.clone(),
            ClientAuth::Session(Sha256::digest(leaf.as_ref()).into()),
        );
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
        for duplicate_enabled in [true, false] {
            let duplicate = json!({"uuid":"dev-3","cert":a,"enabled":duplicate_enabled});
            for devices in [
                json!([first, duplicate, second]),
                json!([duplicate, first, second]),
            ] {
                write(devices);
                assert!(verifier
                    .verify_client_cert(&leaf, &[], UnixTime::now())
                    .is_err());
                assert!(session
                    .verify_client_cert(&leaf, &[], UnixTime::now())
                    .is_err());
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
