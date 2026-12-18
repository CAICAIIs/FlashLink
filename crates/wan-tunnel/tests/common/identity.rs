// SPDX-License-Identifier: GPL-3.0-only
//! Two ephemeral pairing identities. Signaling and TLS must use the same leaf.

use flashlink_wan_signaling::Identity as SigningIdentity;
use flashlink_wan_tunnel::Identity;
use rsa::{pkcs8::EncodePrivateKey, rand_core::OsRng, RsaPrivateKey};
use rustls::pki_types::PrivatePkcs8KeyDer;
use std::sync::OnceLock;

pub struct Credentials {
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
    pub signing: SigningIdentity,
}

impl Credentials {
    fn generate(name: &str) -> Self {
        let key = RsaPrivateKey::new(&mut OsRng, 2048).unwrap();
        let key_der = key.to_pkcs8_der().unwrap().as_bytes().to_vec();
        let pair = rcgen::KeyPair::try_from(key_der.as_slice()).unwrap();
        let cert = rcgen::CertificateParams::new(vec![name.to_owned()])
            .unwrap()
            .self_signed(&pair)
            .unwrap();
        let signing =
            SigningIdentity::from_pem(cert.pem().as_bytes(), pair.serialize_pem().as_bytes())
                .unwrap();
        Self {
            cert_der: cert.der().to_vec(),
            key_der,
            signing,
        }
    }

    pub fn tunnel(&self) -> Identity {
        Identity::from_der(
            self.cert_der.clone().into(),
            PrivatePkcs8KeyDer::from(self.key_der.clone()).into(),
        )
    }
}

pub fn host() -> &'static Credentials {
    static HOST: OnceLock<Credentials> = OnceLock::new();
    HOST.get_or_init(|| Credentials::generate("host.test"))
}

pub fn client() -> &'static Credentials {
    static CLIENT: OnceLock<Credentials> = OnceLock::new();
    CLIENT.get_or_init(|| Credentials::generate("client.test"))
}
