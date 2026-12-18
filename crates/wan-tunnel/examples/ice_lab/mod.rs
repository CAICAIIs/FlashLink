// SPDX-License-Identifier: GPL-3.0-only
//! An in-process lab. Use the same ephemeral pairing identities as the
//! direct benchmark. No external signaling, discovery, TURN or real credentials.
mod agent;

use super::{
    identity, record_quic, run_workload, Args, BenchReport, ClientBridge, ClientBridgeConfig,
    HostBridge, HostBridgeConfig, PairedSession, TransportTuning, UdpImpairmentProxy,
};
use agent::Agent;
use flashlink_wan_tunnel::{NominatedIce, TcpRoute, TunnelError};
use rsa::rand_core::{OsRng, RngCore};
use serde::Serialize;
use std::{
    io,
    net::Ipv4Addr,
    time::{Duration, Instant},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::time::timeout;

#[derive(Serialize)]
pub(super) struct Measurements {
    ice_setup_ms: f64,
    quic_setup_ms: f64,
    ice_tx_packets: u64,
    ice_rx_packets: u64,
}

pub(super) async fn run(
    args: &Args,
    host_base: u16,
    client_base: u16,
    sidecar: &TcpListener,
) -> io::Result<BenchReport> {
    let host = &identity::host().signing;
    let viewer = &identity::client().signing;
    let session = format!("{:016x}{:016x}", OsRng.next_u64(), OsRng.next_u64());
    let tuning = TransportTuning {
        congestion_control: args.cc,
        require_host_loopback_source: true,
        ..Default::default()
    };
    let start = Instant::now();
    let client_agent = Agent::gather()?;
    let client_addr = client_agent.local_addr();
    // Like the legacy benchmark, fix the offerer as the proxy's "server".
    // Substitute the two simulated mappings BEFORE signing. No direct
    // candidate is retained and the agents check both selected addresses.
    let proxy = if let Some(profile) = args.network_profile() {
        Some(UdpImpairmentProxy::start(client_addr, profile).await?)
    } else {
        None
    };
    let to_client = proxy
        .as_ref()
        .map_or(client_addr, UdpImpairmentProxy::client_facing_addr);
    let offered = client_agent.description(to_client)?;
    let offer_data = PairedSession::ice_offer_data(&offered).map_err(io::Error::other)?;
    let offer = viewer
        .sign("offer", host.id(), viewer.id(), &session, &offer_data)
        .map_err(io::Error::other)?;
    let verified = PairedSession::verify_ice_offer(&offer, &session, host.id(), viewer.id())
        .map_err(io::Error::other)?;
    // The authorized answerer sets the remote description first. Gathering
    // first at both ends would make them both controlling and force a retry.
    let host_agent = Agent::answer(verified, to_client)?;
    let host_addr = host_agent.local_addr();
    let to_host = proxy
        .as_ref()
        .map_or(host_addr, UdpImpairmentProxy::server_facing_addr);
    let answered = host_agent.description(to_host)?;
    let answer_data =
        PairedSession::ice_answer_data(&offer, &answered, host_base).map_err(io::Error::other)?;
    let answer = host
        .sign("answer", host.id(), viewer.id(), &session, &answer_data)
        .map_err(io::Error::other)?;
    let verify = || {
        PairedSession::verify_ice_pair(&offer, &answer, &session, host.id(), viewer.id(), host_base)
            .map_err(io::Error::other)
    };
    let (host_session, client_desc, _) = verify()?;
    let (client_session, _, host_desc) = verify()?;
    let (host_path, client_path) = tokio::try_join!(
        host_agent.nominate(client_desc, to_client),
        client_agent.nominate(host_desc, to_host)
    )?;
    let ice_setup_ms = start.elapsed().as_secs_f64() * 1000.0;
    let start = Instant::now();
    let (permit, authorized) = watch::channel(true);
    let server = HostBridge::start_ice(
        &identity::host().tunnel(),
        HostBridgeConfig {
            base_port: host_base,
            sidecar_port: sidecar.local_addr()?.port(),
            bind_addr: host_addr,
            expected_client_fingerprint: viewer.id().into(),
            tuning: tuning.clone(),
        },
        host_path.clone(),
        host_session,
        authorized,
    )
    .await
    .map_err(io::Error::other)?;
    let connected = ClientBridge::connect_ice(
        &identity::client().tunnel(),
        ClientBridgeConfig {
            base_port: client_base,
            bind_addr: client_addr,
            remote_addr: to_host,
            expected_host_fingerprint: host.id().into(),
            tuning,
        },
        client_path.clone(),
        client_session,
    )
    .await;
    let client = match connected {
        Ok(client) => client,
        Err(error) => {
            server.shutdown().await;
            return Err(io::Error::other(error));
        }
    };
    let result = async {
        // READY can reach the client just before the host publishes its
        // active connection. Read the negotiated budget only after both.
        timeout(Duration::from_secs(2), async {
            while !server.is_ready() {
                if server.is_closed() || client.is_closed() {
                    return Err(io::Error::other("ICE session closed before readiness"));
                }
                tokio::task::yield_now().await;
            }
            Ok::<_, io::Error>(())
        })
        .await??;
        let quic_setup_ms = start.elapsed().as_secs_f64() * 1000.0;
        let budget = server
            .telemetry()
            .quic
            .ok_or_else(|| io::Error::other("missing host path"))?;
        if args.video_packet_bytes + 1 > budget.max_datagram_size as usize {
            return Err(io::Error::other(
                "video + route byte exceeds nominated path budget",
            ));
        }
        let mut report = run_workload(host_base, client_base, args).await?;
        record_quic(&mut report, &server, &client);
        if host_path.peer_addr()? != to_client
            || client_path.peer_addr()? != to_host
            || !server.is_ready()
            || client.is_closed()
            || [
                host_path.sent(),
                host_path.received(),
                client_path.sent(),
                client_path.received(),
            ]
            .contains(&0)
        {
            return Err(io::Error::other("incomplete ICE path"));
        }
        report.ice = Some(Measurements {
            ice_setup_ms,
            quic_setup_ms,
            ice_tx_packets: host_path.sent() + client_path.sent(),
            ice_rx_packets: host_path.received() + client_path.received(),
        });
        // Outside the timed workload, exercise a reliable flow and revoke a
        // live room. A lossy proxy could legitimately drop the close packet.
        if proxy.is_none() {
            timeout(Duration::from_secs(5), async {
                check_stream(sidecar, client_base).await?;
                permit.send(false).map_err(io::Error::other)?;
                client.wait_closed().await;
                if client.close_reason() != Some(TunnelError::Revoked) {
                    return Err(io::Error::other("client did not observe revocation"));
                }
                Ok::<_, io::Error>(())
            })
            .await??;
        }
        Ok(report)
    }
    .await;
    client.shutdown().await;
    server.shutdown().await;
    if let Some(proxy) = proxy {
        proxy.shutdown().await;
    }
    result
}

async fn check_stream(sidecar: &TcpListener, base: u16) -> io::Result<()> {
    let mut local = TcpStream::connect((Ipv4Addr::LOCALHOST, TcpRoute::Session.port(base))).await?;
    local.write_all(b"ping").await?;
    let (mut host, source) = sidecar.accept().await?;
    let mut buf = [0; 4];
    host.read_exact(&mut buf).await?;
    if source.ip() != Ipv4Addr::new(127, 0, 0, 2) || &buf != b"ping" {
        return Err(io::Error::other("unexpected host stream"));
    }
    host.write_all(b"pong").await?;
    local.read_exact(&mut buf).await?;
    if &buf != b"pong" {
        return Err(io::Error::other("stream echo failed"));
    }
    Ok(())
}
