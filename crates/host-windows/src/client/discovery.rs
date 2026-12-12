//! UDP LAN discovery client speaking the FlashLink discovery v1 protocol.
use crate::lan::DISCOVERY_PORT;
use if_addrs::IfAddr;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundHost {
    pub id: String,
    pub name: String,
    pub address: Ipv4Addr,
    pub port: u16,
}

fn random_nonce() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn broadcast_targets() -> Vec<Ipv4Addr> {
    let mut targets = BTreeSet::new();
    if let Ok(interfaces) = if_addrs::get_if_addrs() {
        for iface in interfaces {
            if iface.is_loopback() {
                continue;
            }
            if let IfAddr::V4(v4) = iface.addr {
                if let Some(bcast) = v4.broadcast {
                    targets.insert(bcast);
                } else {
                    let ip = u32::from(v4.ip);
                    let mask = u32::from(v4.netmask);
                    if mask != 0 {
                        targets.insert(Ipv4Addr::from(ip | !mask));
                    }
                }
            }
        }
    }
    targets.insert(Ipv4Addr::BROADCAST);
    targets.into_iter().collect()
}

pub fn parse_response(line: &[u8], expected_nonce: &str, source: Ipv4Addr) -> Option<FoundHost> {
    let text = std::str::from_utf8(line).ok()?.strip_suffix('\n')?;
    let mut parts = text.splitn(5, ' ');
    let magic = parts.next()?;
    let nonce = parts.next()?;
    let port_str = parts.next()?;
    let id = parts.next()?;
    let raw_name = parts.next()?;
    if magic != "FLASHLINK_HOST/1"
        || nonce != expected_nonce
        || id.len() != 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    let port = port_str.parse::<u16>().ok()?;
    if !(1032..=65514).contains(&port) {
        return None;
    }
    let name = raw_name.trim();
    if name.is_empty()
        || name.chars().count() > 100
        || raw_name.chars().any(|c| c.is_control() || c == '\u{FFFD}')
    {
        return None;
    }
    Some(FoundHost {
        id: id.to_owned(),
        name: name.to_owned(),
        address: source,
        port,
    })
}

pub fn scan_lan(timeout: Duration, exclude_host_id: Option<&str>) -> io::Result<Vec<FoundHost>> {
    scan_targets(&broadcast_targets(), true, None, timeout, exclude_host_id)
}

pub fn probe_host(target: Ipv4Addr, timeout: Duration) -> io::Result<Option<FoundHost>> {
    if target.is_unspecified() || target.is_multicast() || target.is_broadcast() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "请输入有效的局域网 IPv4 地址",
        ));
    }
    let found = scan_targets(&[target], false, Some(target), timeout, None)?;
    Ok(found.into_iter().next())
}

fn scan_targets(
    destinations: &[Ipv4Addr],
    broadcast: bool,
    only_from: Option<Ipv4Addr>,
    timeout: Duration,
    exclude_host_id: Option<&str>,
) -> io::Result<Vec<FoundHost>> {
    let nonce = random_nonce()?;
    let query = format!("FLASHLINK_DISCOVER/1 {nonce}\n");
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_broadcast(broadcast)?;
    let mut sent = false;
    let mut last_err = None;
    for &dest in destinations {
        match socket.send_to(query.as_bytes(), SocketAddrV4::new(dest, DISCOVERY_PORT)) {
            Ok(_) => sent = true,
            Err(e) => last_err = Some(e),
        }
    }
    if !sent {
        if let Some(e) = last_err {
            return Err(e);
        }
    }

    let deadline = Instant::now() + timeout;
    let mut found = BTreeMap::new();
    let mut buf = [0u8; 512];
    while found.len() < 64 {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        if remaining.is_zero() {
            break;
        }
        socket.set_read_timeout(Some(remaining))?;
        let (n, origin) = match socket.recv_from(&mut buf) {
            Ok(pair) => pair,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                break;
            }
            Err(_) => continue,
        };
        let IpAddr::V4(src_ip) = origin.ip() else {
            continue;
        };
        if origin.port() != DISCOVERY_PORT || n >= buf.len() {
            continue;
        }
        if let Some(expected) = only_from {
            if src_ip != expected {
                continue;
            }
        }
        if let Some(host) = parse_response(&buf[..n], &nonce, src_ip) {
            if exclude_host_id.is_some_and(|ex| ex == host.id) {
                continue;
            }
            found.entry(host.id.clone()).or_insert(host);
            if only_from.is_some() {
                break;
            }
        }
    }
    Ok(found.into_values().collect())
}

pub fn is_on_local_link(ip: Ipv4Addr) -> bool {
    if ip.is_loopback() {
        return true;
    }
    let Ok(interfaces) = if_addrs::get_if_addrs() else {
        return false;
    };
    let target = u32::from(ip);
    for iface in interfaces {
        if let IfAddr::V4(v4) = iface.addr {
            let mask = u32::from(v4.netmask);
            if mask != 0 && (target & mask) == (u32::from(v4.ip) & mask) {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_discovery_reply_and_rejects_malformed() {
        let nonce = "0123456789abcdef0123456789abcdef";
        let fp = "a".repeat(64);
        let line = format!("FLASHLINK_HOST/1 {nonce} 47989 {fp} Gaming Desktop\n");
        let host = parse_response(line.as_bytes(), nonce, Ipv4Addr::new(192, 168, 1, 20)).unwrap();
        assert_eq!(host.id, fp);
        assert_eq!(host.name, "Gaming Desktop");
        assert_eq!(host.port, 47989);
        assert_eq!(host.address, Ipv4Addr::new(192, 168, 1, 20));

        // Wrong nonce or invalid port must be ignored.
        assert!(parse_response(line.as_bytes(), "wrong", Ipv4Addr::new(192, 168, 1, 20)).is_none());
        let bad_port = format!("FLASHLINK_HOST/1 {nonce} 80 {fp} PC\n");
        assert!(parse_response(bad_port.as_bytes(), nonce, Ipv4Addr::new(192, 168, 1, 20)).is_none());
    }
}
