// SPDX-License-Identifier: GPL-3.0-only
//! Exercise a non-exporting key callback against a real TLS 1.3 QUIC peer.

use super::identity::{client, host};
use flashlink_wan_tunnel::{build_client_config, build_server_config, Identity, TransportTuning};
use quinn::{ConnectionError, Endpoint};
use rsa::{pkcs8::DecodePrivateKey, rand_core::OsRng, Pss, RsaPrivateKey};
use sha2::{Digest, Sha256};
use std::io;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

async fn handshake(identity: &Identity, host_pin: &str) -> Result<(), ConnectionError> {
    let bind = (Ipv4Addr::LOCALHOST, 0).into();
    let tuning = TransportTuning::default();
    let server_config =
        build_server_config(&host().tunnel(), client().signing.id(), &tuning).unwrap();
    let server = Endpoint::server(server_config, bind).unwrap();
    let mut endpoint = Endpoint::client(bind).unwrap();
    endpoint.set_default_client_config(build_client_config(identity, host_pin, &tuning).unwrap());
    let outgoing = endpoint
        .connect(server.local_addr().unwrap(), "host.test")
        .unwrap();
    // The client can finish its half before the server checks CertificateVerify.
    let incoming = async { server.accept().await.unwrap().await };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::try_join!(outgoing, incoming).map(|_| ())
    })
    .await
    .expect("QUIC handshake stalled")
}

pub(super) fn delegated_client() -> Identity {
    counted_client(Arc::default())
}

fn counted_client(counter: Arc<AtomicUsize>) -> Identity {
    let key = RsaPrivateKey::from_pkcs8_der(&client().key_der).unwrap();
    Identity::from_platform_client(client().cert_der.clone().into(), move |message| {
        counter.fetch_add(1, Ordering::Relaxed);
        key.sign_with_rng(
            &mut OsRng,
            Pss::new_with_salt::<Sha256>(32),
            &Sha256::digest(message),
        )
        .map_err(io::Error::other)
    })
}

#[tokio::test]
async fn platform_key_signs_only_for_the_pinned_host_and_never_falls_back() {
    let calls = Arc::new(AtomicUsize::new(0));
    let identity = counted_client(calls.clone());
    assert_eq!(identity.fingerprint(), client().signing.id());
    assert!(build_server_config(&identity, host().signing.id(), &Default::default()).is_err());
    assert!(handshake(&identity, client().signing.id()).await.is_err());
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    handshake(&identity.clone_identity(), host().signing.id())
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 1);

    let counter = calls.clone();
    let locked = Identity::from_platform_client(client().cert_der.clone().into(), move |_| {
        counter.fetch_add(1, Ordering::Relaxed);
        Err(io::ErrorKind::PermissionDenied.into())
    });
    assert!(handshake(&locked, host().signing.id()).await.is_err());
    assert_eq!(calls.load(Ordering::Relaxed), 2);

    // The certificate pin alone cannot authorize a wrong signature.
    let invalid =
        Identity::from_platform_client(client().cert_der.clone().into(), |_| Ok(vec![0; 256]));
    assert!(handshake(&invalid, host().signing.id()).await.is_err());
}
