// SPDX-License-Identifier: GPL-3.0-only
//! Deterministic in-process bidirectional UDP network impairment proxy for tests & benchmarks.
//!
//! Works identically on macOS, Linux, and Windows without root privileges or `tc netem`.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::ops::Range;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch, RwLock};
use tokio::task::JoinHandle;

#[derive(Clone, Copy, Debug)]
pub struct NetworkProfile {
    pub one_way_delay: Duration,
    pub jitter: Duration,
    /// Packet drop probability in `[0.0, 1.0]`.
    pub loss_rate: f64,
    /// Optional unidirectional link rate limit in kbps (None = unlimited).
    pub bandwidth_kbps: Option<u64>,
    pub seed: u64,
}

impl Default for NetworkProfile {
    fn default() -> Self {
        Self {
            one_way_delay: Duration::ZERO,
            jitter: Duration::ZERO,
            loss_rate: 0.0,
            bandwidth_kbps: None,
            seed: 0x5EED_F1A5_411C_0001,
        }
    }
}

/// Deterministic xorshift64* PRNG so benchmark/test loss patterns are reproducible.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / ((1u64 << 53) as f64)
    }
}

struct ScheduledPacket {
    deliver_at: Instant,
    seq: u64,
    target: SocketAddr,
    payload: Vec<u8>,
}

impl PartialEq for ScheduledPacket {
    fn eq(&self, other: &Self) -> bool {
        self.deliver_at == other.deliver_at && self.seq == other.seq
    }
}
impl Eq for ScheduledPacket {}
impl PartialOrd for ScheduledPacket {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for ScheduledPacket {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.deliver_at
            .cmp(&other.deliver_at)
            .then_with(|| self.seq.cmp(&other.seq))
    }
}

#[cfg(windows)]
#[path = "../../src/timer.rs"]
pub(crate) mod timer;

/// Optional one-off rate change, armed only when the benchmark starts sending
/// media. Both directions share a clock but keep independent FIFO backlogs.
pub type BandwidthDip = Arc<OnceLock<(Range<Instant>, u64)>>;

/// Bidirectional UDP proxy sitting between the endpoints.
pub struct UdpImpairmentProxy {
    client_facing_addr: SocketAddr,
    server_facing_addr: SocketAddr,
    #[cfg(windows)]
    _timer: timer::TimerPeriod,
    shutdown_tx: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
}

impl UdpImpairmentProxy {
    pub async fn start(server_addr: SocketAddr, profile: NetworkProfile) -> io::Result<Self> {
        Self::start_with_dip(server_addr, profile, BandwidthDip::default()).await
    }

    pub async fn start_with_dip(
        server_addr: SocketAddr,
        profile: NetworkProfile,
        dip: BandwidthDip,
    ) -> io::Result<Self> {
        let client_sock = Arc::new(
            UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))).await?,
        );
        let server_sock = Arc::new(
            UdpSocket::bind(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))).await?,
        );
        let client_facing_addr = client_sock.local_addr()?;
        let server_facing_addr = server_sock.local_addr()?;
        for sock in [&client_sock, &server_sock] {
            let _ = socket2::SockRef::from(sock.as_ref()).set_recv_buffer_size(2 * 1024 * 1024);
        }
        #[cfg(windows)]
        let timer = timer::TimerPeriod::request()
            .ok_or_else(|| io::Error::other("cannot request 1 ms benchmark timer"))?;
        let last_client: Arc<RwLock<Option<SocketAddr>>> = Arc::new(RwLock::new(None));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let (c2s_tx, c2s_rx) = mpsc::channel::<ScheduledPacket>(4096);
        let (s2c_tx, s2c_rx) = mpsc::channel::<ScheduledPacket>(4096);

        let mut tasks = Vec::new();
        // Client -> Server receiver
        {
            let dip = dip.clone();
            let cs = client_sock.clone();
            let lc = last_client.clone();
            let mut sd = shutdown_rx.clone();
            tasks.push(tokio::spawn(async move {
                let mut rng = Rng::new(profile.seed);
                let mut buf = vec![0u8; 65535];
                let mut seq = 0u64;
                let mut next_free = Instant::now();
                loop {
                    tokio::select! {
                        changed = sd.changed() => if changed.is_err() || *sd.borrow() { break; },
                        res = cs.recv_from(&mut buf) => {
                            let Ok((n, origin)) = res else { continue; };
                            {
                                let mut slot = lc.write().await;
                                *slot = Some(origin);
                            }
                            if profile.loss_rate > 0.0 && rng.next_f64() < profile.loss_rate {
                                continue;
                            }
                            let Some(deliver_at) = schedule_time(&profile, &dip, n, &mut rng, &mut next_free, Instant::now()) else {
                                continue;
                            };
                            seq += 1;
                            let _ = c2s_tx.try_send(ScheduledPacket {
                                deliver_at,
                                seq,
                                target: server_addr,
                                payload: buf[..n].to_vec(),
                            });
                        }
                    }
                }
            }));
        }
        // Server -> Client receiver
        {
            let ss = server_sock.clone();
            let lc = last_client.clone();
            let mut sd = shutdown_rx.clone();
            tasks.push(tokio::spawn(async move {
                let mut rng = Rng::new(profile.seed ^ 0xA5A5_5A5A_1234_5678);
                let mut buf = vec![0u8; 65535];
                let mut seq = 0u64;
                let mut next_free = Instant::now();
                loop {
                    tokio::select! {
                        changed = sd.changed() => if changed.is_err() || *sd.borrow() { break; },
                        res = ss.recv_from(&mut buf) => {
                            let Ok((n, _)) = res else { continue; };
                            let Some(client_addr) = *lc.read().await else { continue; };
                            if profile.loss_rate > 0.0 && rng.next_f64() < profile.loss_rate {
                                continue;
                            }
                            let Some(deliver_at) = schedule_time(&profile, &dip, n, &mut rng, &mut next_free, Instant::now()) else {
                                continue;
                            };
                            seq += 1;
                            let _ = s2c_tx.try_send(ScheduledPacket {
                                deliver_at,
                                seq,
                                target: client_addr,
                                payload: buf[..n].to_vec(),
                            });
                        }
                    }
                }
            }));
        }
        // Delay queues
        tasks.push(spawn_deliverer(server_sock, c2s_rx, shutdown_rx.clone()));
        tasks.push(spawn_deliverer(client_sock, s2c_rx, shutdown_rx));

        Ok(Self {
            client_facing_addr,
            server_facing_addr,
            #[cfg(windows)]
            _timer: timer,
            shutdown_tx,
            tasks,
        })
    }

    pub fn client_facing_addr(&self) -> SocketAddr {
        self.client_facing_addr
    }

    // ICE needs both sides advertised, whereas QUIC initiates from one side.
    pub fn server_facing_addr(&self) -> SocketAddr {
        self.server_facing_addr
    }

    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        for task in self.tasks {
            task.abort();
        }
    }
}

fn schedule_time(
    profile: &NetworkProfile,
    dip: &BandwidthDip,
    len: usize,
    rng: &mut Rng,
    next_free: &mut Instant,
    now: Instant,
) -> Option<Instant> {
    let serial_done = if let Some(kbps) = profile.bandwidth_kbps.filter(|&k| k > 0) {
        let max_queue = Duration::from_millis(80);
        let start = (*next_free).max(now);
        if start.saturating_duration_since(now) > max_queue {
            return None; // Realistic bottleneck router tail-drop.
        }
        // Charge the packet at the rate when its transmission starts. A
        // transition never flushes the queue or resets the per-link RNG.
        let kbps = match dip.get() {
            Some((range, rate)) if range.contains(&start) => *rate,
            _ => kbps,
        };
        let tx_ns = (len as u128).saturating_mul(8_000_000) / (kbps as u128);
        let finish = start + Duration::from_nanos(tx_ns as u64);
        *next_free = finish;
        finish
    } else {
        now
    };
    let mut delay = profile.one_way_delay;
    if !profile.jitter.is_zero() {
        let jitter = (2.0 * rng.next_f64() - 1.0) * profile.jitter.as_secs_f64();
        delay = Duration::from_secs_f64((delay.as_secs_f64() + jitter).max(0.0));
    }
    Some(serial_done + delay)
}

fn spawn_deliverer(
    sock: Arc<UdpSocket>,
    mut rx: mpsc::Receiver<ScheduledPacket>,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut heap: BinaryHeap<Reverse<ScheduledPacket>> = BinaryHeap::new();
        loop {
            if let Some(Reverse(top)) = heap.peek() {
                let now = Instant::now();
                if top.deliver_at <= now {
                    let Reverse(pkt) = heap.pop().unwrap();
                    let _ = sock.send_to(&pkt.payload, pkt.target).await;
                    continue;
                }
                let sleep_dur = top.deliver_at - now;
                tokio::select! {
                    changed = shutdown.changed() => if changed.is_err() || *shutdown.borrow() { break; },
                    _ = tokio::time::sleep(sleep_dur) => {},
                    incoming = rx.recv() => match incoming {
                        Some(pkt) => heap.push(Reverse(pkt)),
                        None => break,
                    }
                }
            } else {
                tokio::select! {
                    changed = shutdown.changed() => if changed.is_err() || *shutdown.borrow() { break; },
                    incoming = rx.recv() => match incoming {
                        Some(pkt) => heap.push(Reverse(pkt)),
                        None => break,
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::timeout;

    #[test]
    fn bandwidth_changes_apply_at_transmit_time_without_flushing_queued_packets() {
        let profile = NetworkProfile {
            bandwidth_kbps: Some(8_000),
            ..NetworkProfile::default()
        };
        let mut rng = Rng::new(42);
        let dip = BandwidthDip::default();
        let start = Instant::now();
        let ms = Duration::from_millis(1);
        dip.set((start + ms..start + 3 * ms, 4_000)).unwrap();
        let mut next = start;
        for expected in [1, 3, 4] {
            let time = schedule_time(&profile, &dip, 1000, &mut rng, &mut next, start);
            assert_eq!(time, Some(start + ms * expected));
        }
    }

    #[tokio::test]
    async fn routes_both_directions_through_the_advertised_sockets() -> io::Result<()> {
        let host = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let proxy =
            UdpImpairmentProxy::start(host.local_addr()?, NetworkProfile::default()).await?;
        let mut packet = [0; 4];
        client.send_to(b"ping", proxy.client_facing_addr()).await?;
        let (size, origin) = timeout(Duration::from_secs(2), host.recv_from(&mut packet)).await??;
        assert_eq!(origin, proxy.server_facing_addr());
        assert_eq!(&packet[..size], b"ping");
        host.send_to(b"pong", origin).await?;
        let (size, origin) =
            timeout(Duration::from_secs(2), client.recv_from(&mut packet)).await??;
        assert_eq!(origin, proxy.client_facing_addr());
        assert_eq!(&packet[..size], b"pong");
        proxy.shutdown().await;
        Ok(())
    }
}
