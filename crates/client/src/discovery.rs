//! Discovery replies are address hints, never proof of identity.
use std::collections::{BTreeMap, HashSet};
use std::net::Ipv4Addr;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundHost {
    pub id: String,
    pub name: String,
    pub address: Ipv4Addr,
    pub port: u16,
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

#[derive(Clone, Copy)]
pub enum Scan<'a> {
    List(Option<&'a str>),
    Paired(&'a str),
    Manual(Ipv4Addr),
}

impl<'a> Scan<'a> {
    pub fn collector(self) -> Collector<'a> {
        Collector {
            scan: self,
            hosts: BTreeMap::new(),
        }
    }
}

pub struct Collector<'a> {
    scan: Scan<'a>,
    hosts: BTreeMap<String, FoundHost>,
}

impl Collector<'_> {
    pub fn push(&mut self, host: FoundHost) {
        let matches = match self.scan {
            Scan::List(own) => own != Some(host.id.as_str()),
            Scan::Paired(id) => host.id == id,
            Scan::Manual(ip) => host.address == ip,
        };
        if matches && !self.complete() {
            self.hosts.entry(host.id.clone()).or_insert(host);
        }
    }

    pub fn complete(&self) -> bool {
        match self.scan {
            Scan::List(_) => self.hosts.len() >= 64,
            _ => !self.hosts.is_empty(),
        }
    }

    pub fn finish(self) -> Vec<FoundHost> {
        self.hosts.into_values().collect()
    }
}

/// Match a live address to the first saved record for a fingerprint, preserving
/// the user's ordering and aliases. Do not merge unrelated hosts on name or IP.
pub fn devices<'a, T>(
    saved: &'a [T],
    found: &'a [FoundHost],
    id: impl Fn(&T) -> &str,
) -> impl Iterator<Item = (&'a T, Option<&'a FoundHost>)> {
    let mut seen = HashSet::new();
    saved.iter().filter_map(move |device| {
        let key = id(device);
        seen.insert(key)
            .then(|| (device, found.iter().find(|h| h.id == key)))
    })
}
