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
    scan_targets(
        &broadcast_targets(),
        DISCOVERY_PORT,
        Scan::List(exclude_host_id),
        timeout,
    )
}

pub fn find_host(id: &str, timeout: Duration) -> io::Result<Option<FoundHost>> {
    let found = scan_targets(
        &broadcast_targets(),
        DISCOVERY_PORT,
        Scan::Paired(id),
        timeout,
    )?;
    Ok(found.into_iter().next())
}

pub fn probe_host(target: Ipv4Addr, timeout: Duration) -> io::Result<Option<FoundHost>> {
    if target.is_unspecified() || target.is_multicast() || target.is_broadcast() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "请输入有效的局域网 IPv4 地址",
        ));
    }
    let found = scan_targets(&[target], DISCOVERY_PORT, Scan::Manual(target), timeout)?;
    Ok(found.into_iter().next())
}

enum Scan<'a> {
    List(Option<&'a str>),
    Paired(&'a str),
    Manual(Ipv4Addr),
}

fn scan_targets(
    destinations: &[Ipv4Addr],
    port: u16,
    scan: Scan<'_>,
    timeout: Duration,
) -> io::Result<Vec<FoundHost>> {
    let nonce = random_nonce()?;
    let query = format!("FLASHLINK_DISCOVER/1 {nonce}\n");
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_broadcast(!matches!(scan, Scan::Manual(_)))?;
    let mut sent = false;
    let mut last_err = None;
    for &dest in destinations {
        match socket.send_to(query.as_bytes(), SocketAddrV4::new(dest, port)) {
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
        if origin.port() != port || n >= buf.len() {
            continue;
        }
        if let Some(host) = parse_response(&buf[..n], &nonce, src_ip) {
            match scan {
                Scan::List(exclude) if exclude != Some(host.id.as_str()) => {
                    found.entry(host.id.clone()).or_insert(host);
                }
                // A discovery reply is only an address hint. The caller still checks mTLS.
                Scan::Paired(id) if id == host.id => return Ok(vec![host]),
                Scan::Manual(ip) if ip == src_ip => return Ok(vec![host]),
                _ => {}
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
    fn paired_scan_returns_on_target_reply_without_waiting_for_the_list() {
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        server
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let port = server.local_addr().unwrap().port();
        let responder = std::thread::spawn(move || {
            let mut buf = [0; 128];
            let (len, peer) = server.recv_from(&mut buf).unwrap();
            let query = std::str::from_utf8(&buf[..len]).unwrap();
            let nonce = query.split_whitespace().nth(1).unwrap();
            for id in ["a".repeat(64), "b".repeat(64)] {
                let reply = format!("FLASHLINK_HOST/1 {nonce} 47989 {id} PC\n");
                server.send_to(reply.as_bytes(), peer).unwrap();
            }
        });
        let target = "b".repeat(64);
        let start = Instant::now();
        let result = scan_targets(
            &[Ipv4Addr::LOCALHOST],
            port,
            Scan::Paired(&target),
            Duration::from_secs(5),
        )
        .unwrap();
        assert!(start.elapsed() < Duration::from_secs(4));
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].id, target);
        responder.join().unwrap();
    }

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
