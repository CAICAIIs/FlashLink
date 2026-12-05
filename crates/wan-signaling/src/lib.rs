//! Signed rendezvous messages. The signer's DER fingerprint is the same pin used during LAN pairing.
use base64::{engine::general_purpose::STANDARD, Engine};
use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use rustls::sign::Signer;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CLOCK_SKEW_SECS: u64 = 90;
pub const MAX_DATA: usize = 32 * 1024;

pub fn unix_time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn fingerprint(der: &[u8]) -> String {
    format!("{:x}", Sha256::digest(der))
}

pub fn lower_hex(value: &str, size: usize) -> bool {
    value.len() == size
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub op: String,
    pub host: String,
    pub client: String,
    pub session: String,
    pub time: u64,
    pub data: String,
    pub cert: String,
    pub sig: String,
}

impl Envelope {
    fn signer_id(&self) -> Result<&str, String> {
        if !lower_hex(&self.host, 64) || self.data.len() > MAX_DATA {
            return Err("invalid host or payload length".into());
        }
        let client_ok = lower_hex(&self.client, 64);
        let session_ok = lower_hex(&self.session, 32);
        match self.op.as_str() {
            "poll" | "poll-turn" if self.client.is_empty() && self.session.is_empty() => {
                Ok(&self.host)
            }
            "locate" | "read" if client_ok && session_ok && self.data.is_empty() => {
                Ok(&self.client)
            }
            "offer" if client_ok && session_ok => Ok(&self.client),
            "answer" if client_ok && session_ok => Ok(&self.host),
            _ => Err("invalid signaling operation or identity".into()),
        }
    }

    fn message(&self) -> String {
        format!(
            "FlashLink-WAN/2\n{}\n{}\n{}\n{}\n{}\n{}",
            self.op,
            self.host,
            self.client,
            self.session,
            self.time,
            fingerprint(self.data.as_bytes())
        )
    }

    pub fn verify(&self, now: u64) -> Result<(), String> {
        let expected = self.signer_id()?;
        if now.abs_diff(self.time) > CLOCK_SKEW_SECS
            || self.cert.len() > 8192
            || self.sig.len() > 1400
        {
            return Err("expired or oversized signature".into());
        }
        let der = CertificateDer::from(STANDARD.decode(&self.cert).map_err(|e| e.to_string())?);
        if fingerprint(der.as_ref()) != expected {
            return Err("signer certificate differs from its fingerprint".into());
        }
        let sig = STANDARD.decode(&self.sig).map_err(|e| e.to_string())?;
        webpki::EndEntityCert::try_from(&der)
            .and_then(|cert| {
                cert.verify_signature(
                    webpki::ring::RSA_PKCS1_2048_8192_SHA256,
                    self.message().as_bytes(),
                    &sig,
                )
            })
            .map_err(|e| e.to_string())
    }
}

pub struct Identity {
    id: String,
    cert: String,
    signer: Box<dyn Signer>,
}

impl Identity {
    pub fn from_pem(cert: &[u8], key: &[u8]) -> Result<Self, String> {
        let cert = CertificateDer::from_pem_slice(cert).map_err(|e| e.to_string())?;
        let der = PrivateKeyDer::from_pem_slice(key).map_err(|e| e.to_string())?;
        let key =
            rustls::crypto::ring::sign::any_supported_type(&der).map_err(|e| e.to_string())?;
        let signer = key
            .choose_scheme(&[rustls::SignatureScheme::RSA_PKCS1_SHA256])
            .ok_or("expected an RSA pairing key")?;
        Ok(Self {
            id: fingerprint(cert.as_ref()),
            cert: STANDARD.encode(cert.as_ref()),
            signer,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn sign(
        &self,
        op: &str,
        host: &str,
        client: &str,
        session: &str,
        data: &str,
    ) -> Result<Envelope, String> {
        let mut envelope = Envelope {
            op: op.into(),
            host: host.into(),
            client: client.into(),
            session: session.into(),
            time: unix_time(),
            data: data.into(),
            cert: self.cert.clone(),
            sig: String::new(),
        };
        if envelope.signer_id()? != self.id {
            return Err("signing identity does not match operation".into());
        }
        envelope.sig = STANDARD.encode(
            self.signer
                .sign(envelope.message().as_bytes())
                .map_err(|e| e.to_string())?,
        );
        Ok(envelope)
    }
}
