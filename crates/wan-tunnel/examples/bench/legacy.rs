// SPDX-License-Identifier: GPL-3.0-only
//! Local legacy bridge fixtures. Only the copies of SDP exchanged by this
//! benchmark are modified. The external bridge processes run unchanged.

use super::{run_workload, Args, BenchReport, NetworkProfile, UdpImpairmentProxy};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime};
use std::{env, fs, io};
use tokio::time::sleep;

pub(super) async fn run(
    args: &Args,
    host_base: u16,
    client_base: u16,
    sidecar_port: u16,
    profile: Option<NetworkProfile>,
) -> io::Result<BenchReport> {
    let bin = args.bridge_bin.as_ref().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "--bridge-bin is required for legacy-bridge",
        )
    })?;
    let mut pair = Pair::new()?;
    let host = pair.spawn(bin, "host", host_base, Some(sidecar_port))?;
    let client = pair.spawn(bin, "client", client_base, None)?;

    let offer = pair.read(&client, "local.sdp").await?;
    // libjuice gathers host candidates on a wildcard UDP socket. The offerer
    // publishes first, so it is the fixed destination of the bidirectional proxy.
    let proxy = if let Some(profile) = profile {
        let dest = (Ipv4Addr::LOCALHOST, host_port(&offer)?).into();
        // Arm the same clock as QUIC when run_workload sends its first frame.
        // SDP exchange and ICE checks must not consume the pre-dip phase.
        Some(if args.dip_kbps.is_some() {
            UdpImpairmentProxy::start_with_dip(dest, profile, args.dip.clone()).await?
        } else {
            UdpImpairmentProxy::start(dest, profile).await?
        })
    } else {
        None
    };
    publish(
        &host,
        offer,
        proxy.as_ref().map(UdpImpairmentProxy::client_facing_addr),
    )?;
    let answer = pair.read(&host, "local.sdp").await?;
    publish(
        &client,
        answer,
        proxy.as_ref().map(UdpImpairmentProxy::server_facing_addr),
    )?;
    pair.read(&host, "ready").await?;
    pair.read(&client, "ready").await?;

    let report = run_workload(host_base, client_base, args).await;
    pair.check_alive()?;
    for dir in [host, client] {
        fs::write(dir.join("stop"), [])?;
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    for child in &mut pair.children {
        while child.try_wait()?.is_none() && Instant::now() < deadline {
            sleep(Duration::from_millis(10)).await;
        }
    }
    if let Some(proxy) = proxy {
        proxy.shutdown().await;
    }
    report
}

fn host_port(sdp: &str) -> io::Result<u16> {
    sdp.lines()
        .find_map(|line| {
            let fields: Vec<_> = line
                .strip_prefix("a=candidate:")?
                .split_ascii_whitespace()
                .collect();
            let [_, "1", protocol, _, ip, port, "typ", "host", ..] = fields[..] else {
                return None;
            };
            if !protocol.eq_ignore_ascii_case("udp") || ip.parse::<Ipv4Addr>().is_err() {
                return None;
            }
            port.parse().ok().filter(|&port| port != 0)
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "no IPv4 UDP host candidate in legacy offer",
            )
        })
}

// Replace *all* remote ICE choices, including IPv6, so ICE cannot select a
// faster direct path. A direct-only run passes both original SDPs unchanged.
fn via_proxy(sdp: &str, via: SocketAddr) -> io::Result<String> {
    let mut out = String::new();
    let mut inserted = false;
    for line in sdp.lines() {
        if line.starts_with("a=candidate:") {
            if !inserted {
                out.push_str(&format!(
                    "a=candidate:1 1 UDP 2130706431 {} {} typ host\r\n",
                    via.ip(),
                    via.port()
                ));
                inserted = true;
            }
        } else {
            out.push_str(line);
            out.push_str("\r\n");
        }
    }
    if !inserted {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "missing legacy ICE candidates",
        ));
    }
    Ok(out)
}

fn publish(dir: &Path, sdp: String, via: Option<SocketAddr>) -> io::Result<()> {
    let sdp = match via {
        Some(addr) => via_proxy(&sdp, addr)?,
        None => sdp,
    };
    let tmp = dir.join("remote.tmp");
    fs::write(&tmp, sdp)?;
    fs::rename(tmp, dir.join("remote.sdp"))
}

struct Pair {
    dir: PathBuf,
    children: Vec<Child>,
}

impl Pair {
    fn new() -> io::Result<Self> {
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = env::temp_dir().join(format!("fl-legacy-bench-{}-{nonce}", std::process::id()));
        let builder = &mut fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(builder, 0o700);
        builder.create(&dir)?;
        Ok(Self {
            dir,
            children: Vec::new(),
        })
    }

    fn spawn(
        &mut self,
        bin: &Path,
        role: &str,
        base: u16,
        sidecar: Option<u16>,
    ) -> io::Result<PathBuf> {
        let dir = self.dir.join(role);
        fs::create_dir(&dir)?;
        let mut cmd = Command::new(bin);
        cmd.args(["--role", role, "--base", &base.to_string(), "--signal-dir"])
            .arg(&dir);
        if let Some(port) = sidecar {
            cmd.arg("--sidecar-port").arg(port.to_string());
        }
        self.children.push(cmd.stdout(Stdio::null()).spawn()?);
        Ok(dir)
    }

    fn check_alive(&mut self) -> io::Result<()> {
        for child in &mut self.children {
            if let Some(status) = child.try_wait()? {
                return Err(io::Error::other(format!(
                    "legacy bridge exited early ({status})"
                )));
            }
        }
        Ok(())
    }

    async fn read(&mut self, dir: &Path, name: &str) -> io::Result<String> {
        let path = dir.join(name);
        let deadline = Instant::now() + Duration::from_secs(20);
        while !path.is_file() {
            self.check_alive()?;
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("legacy bridge did not publish {name}"),
                ));
            }
            sleep(Duration::from_millis(10)).await;
        }
        fs::read_to_string(path)
    }
}

impl Drop for Pair {
    fn drop(&mut self) {
        // Covers partial startup, negotiation errors and a hung graceful stop.
        for child in &mut self.children {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_proxy_candidate_and_preserves_ice_metadata() {
        let sdp = "v=0\r\na=ice-ufrag:fixture\r\n\
                   a=candidate:1 1 UDP 10 ::1 9000 typ host\r\n\
                   a=candidate:2 1 TCP 10 127.0.0.1 9001 typ host\r\n\
                   a=candidate:3 1 udp 10 192.0.2.1 9002 typ host generation 0\r\n\
                   a=candidate:4 1 UDP 10 192.0.2.2 9003 typ srflx\r\n\
                   a=end-of-candidates\r\n";
        assert_eq!(host_port(sdp).unwrap(), 9002);
        let via = (Ipv4Addr::LOCALHOST, 45678).into();
        let rewritten = via_proxy(sdp, via).unwrap();
        assert_eq!(
            rewritten,
            "v=0\r\na=ice-ufrag:fixture\r\n\
             a=candidate:1 1 UDP 2130706431 127.0.0.1 45678 typ host\r\n\
             a=end-of-candidates\r\n"
        );
        assert!(host_port("a=candidate:1 1 UDP 10 ::1 9000 typ host").is_err());
        assert!(via_proxy("a=end-of-candidates", via).is_err());
    }
}
