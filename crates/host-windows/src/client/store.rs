//! Atomic persistence for paired remote Windows hosts.
use flashlink_client::transport::Link;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

pub(crate) const FILE_NAME: &str = "paired-hosts.json";

// Serialize all read-modify-write sequences across threads/sessions so concurrent
// updates never race on the file or clobber each other's writes.
static STORE_LOCK: Mutex<()> = Mutex::new(());
static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedHost {
    pub id: String,
    pub name: String,
    pub uuid: String,
    pub address: String,
    pub port: u16,
    #[serde(default)]
    pub remote_address: Option<String>,
    pub cert_pem: String,
    #[serde(default)]
    pub last_route: Option<String>,
    #[serde(default)]
    pub last_path: Option<String>,
    #[serde(default)]
    pub last_transport: Option<String>,
    #[serde(default)]
    pub last_connected_unix: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct StoreData {
    hosts: Vec<PairedHost>,
}

pub struct PairedHostStore {
    path: PathBuf,
}

impl PairedHostStore {
    pub fn new(dir: &Path) -> Self {
        Self {
            path: dir.join(FILE_NAME),
        }
    }

    pub fn load(&self) -> io::Result<Vec<PairedHost>> {
        let _guard = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        self.load_locked()
    }

    pub fn upsert(&self, host: PairedHost) -> io::Result<Vec<PairedHost>> {
        let _guard = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut hosts = self.load_locked()?;
        if let Some(existing) = hosts.iter_mut().find(|h| h.id == host.id) {
            // A temporary bridge can report loopback or a different base port.
            // Restoring the same identity proves no new direct endpoint. Keep
            // the latest alias, address/port pair and first-frame history.
            if existing.uuid == host.uuid {
                existing.cert_pem = host.cert_pem;
            } else {
                *existing = host;
            }
        } else {
            hosts.insert(0, host);
        }
        self.save_locked(&hosts)?;
        Ok(hosts)
    }

    /// Merge first-frame evidence into the latest record. A user may have
    /// renamed, removed or re-paired the computer while the player started.
    pub fn remember_route(
        &self,
        connected: &PairedHost,
        link: Link,
        timestamp: u64,
    ) -> io::Result<Vec<PairedHost>> {
        let _guard = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut hosts = self.load_locked()?;
        if let Some(current) = hosts.iter_mut().find(|h| h.id == connected.id) {
            if current.uuid == connected.uuid && current.cert_pem == connected.cert_pem {
                current.address.clone_from(&connected.address);
                current.port = connected.port;
                current.remote_address.clone_from(&connected.remote_address);
                current.last_route = Some(super::paired::label(link.path).into());
                current.last_path = Some(link.path.name().into());
                current.last_transport = Some(link.carrier.name().into());
                current.last_connected_unix = timestamp;
                self.save_locked(&hosts)?;
            }
        }
        Ok(hosts)
    }

    pub fn remove(&self, id: &str) -> io::Result<Vec<PairedHost>> {
        let _guard = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut hosts = self.load_locked()?;
        hosts.retain(|h| h.id != id);
        self.save_locked(&hosts)?;
        Ok(hosts)
    }

    pub fn rename(&self, id: &str, name: &str) -> io::Result<Vec<PairedHost>> {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "设备名称须为 1 至 64 个字符。",
            ));
        }
        let _guard = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut hosts = self.load_locked()?;
        let Some(host) = hosts.iter_mut().find(|h| h.id == id) else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "未找到对应的已配对设备。",
            ));
        };
        host.name = trimmed.to_owned();
        self.save_locked(&hosts)?;
        Ok(hosts)
    }

    pub fn find(&self, id: &str) -> io::Result<Option<PairedHost>> {
        Ok(self.load()?.into_iter().find(|h| h.id == id))
    }

    fn load_locked(&self) -> io::Result<Vec<PairedHost>> {
        match fs::read(&self.path) {
            Ok(bytes) => {
                let data: StoreData = serde_json::from_slice(&bytes)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                Ok(data.hosts)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    fn save_locked(&self, hosts: &[PairedHost]) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(&StoreData {
            hosts: hosts.to_vec(),
        })?;
        atomic_write(&self.path, &bytes)
    }
}

pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_extension(format!("json.{}.{}.tmp", std::process::id(), seq));
    let mut file = fs::File::create(&temp)?;
    let res = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    if let Err(e) = res.and_then(|_| fs::rename(&temp, path)) {
        let _ = fs::remove_file(&temp);
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_host(tag: char, name: &str) -> PairedHost {
        PairedHost {
            id: tag.to_string().repeat(64),
            name: name.into(),
            uuid: format!("uuid-{tag}"),
            address: "192.168.1.50".into(),
            port: 47989,
            remote_address: None,
            cert_pem: "-----BEGIN CERTIFICATE-----\nTEST\n-----END CERTIFICATE-----\n".into(),
            last_route: Some("局域网直连".into()),
            last_path: None,
            last_transport: None,
            last_connected_unix: 100,
        }
    }

    #[test]
    fn upsert_and_remove_paired_hosts_round_trip() {
        let dir = std::env::temp_dir().join(format!("flashlink-store-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = PairedHostStore::new(&dir);
        assert!(store.load().unwrap().is_empty());

        let host = sample_host('a', "Home Desktop");
        store.upsert(host.clone()).unwrap();
        assert_eq!(store.find(&host.id).unwrap(), Some(host.clone()));
        assert!(store.rename(&host.id, "   ").is_err());
        let renamed = store.rename(&host.id, "  工作室主力机  ").unwrap();
        assert_eq!(renamed[0].name, "工作室主力机");
        assert_eq!(store.find(&host.id).unwrap().unwrap().name, "工作室主力机");
        store.remove(&host.id).unwrap();
        assert!(store.load().unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn first_frame_keeps_a_new_alias_and_never_recreates_a_removed_host() {
        let dir = std::env::temp_dir().join(format!("flashlink-route-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = PairedHostStore::new(&dir);
        let mut connecting = sample_host('a', "A");
        store.upsert(connecting.clone()).unwrap();
        store.rename(&connecting.id, "B").unwrap();
        connecting.address = "192.168.1.99".into();
        connecting.port = 48000;
        connecting.remote_address = Some("203.0.113.9".into());
        let link = Link {
            path: flashlink_client::transport::Path::Address(flashlink_client::session::Route::Lan),
            carrier: flashlink_client::transport::Carrier::Native,
        };
        store.remember_route(&connecting, link, 123).unwrap();
        let saved = store.find(&connecting.id).unwrap().unwrap();
        assert_eq!(saved.name, "B");
        assert_eq!(saved.address, connecting.address);
        assert_eq!(saved.port, connecting.port);
        assert_eq!(saved.remote_address, connecting.remote_address);
        assert_eq!(saved.last_route.as_deref(), Some("局域网直连"));
        assert_eq!(saved.last_path.as_deref(), Some("lan"));
        assert_eq!(saved.last_transport.as_deref(), Some("native"));
        assert_eq!(saved.last_connected_unix, 123);

        store.remove(&connecting.id).unwrap();
        assert!(store.remember_route(&connecting, link, 124).unwrap().is_empty());
        assert!(store.load().unwrap().is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn restoring_over_a_bridge_keeps_verified_direct_endpoints() {
        let dir = std::env::temp_dir().join(format!("flashlink-restore-{}", std::process::id()));
        let store = PairedHostStore::new(&dir);
        let mut saved = sample_host('a', "Office");
        saved.address = "10.8.0.17".into();
        saved.remote_address = Some("203.0.113.7".into());
        saved.port = 48888;
        store.upsert(saved.clone()).unwrap();
        let mut restored = sample_host('a', "PC");
        restored.address = super::super::lan_address(Some("127.0.0.1"));
        restored.last_route = None;
        restored.last_connected_unix = 0;
        store.upsert(restored).unwrap();
        assert_eq!(store.find(&saved.id).unwrap(), Some(saved));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn concurrent_upserts_preserve_all_hosts() {
        let dir = std::env::temp_dir().join(format!(
            "flashlink-store-concurrent-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(4));
        let handles: Vec<_> = [('a', "Host A"), ('b', "Host B"), ('c', "Host C"), ('d', "Host D")]
            .into_iter()
            .map(|(tag, name)| {
                let dir = dir.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let store = PairedHostStore::new(&dir);
                    barrier.wait();
                    store.upsert(sample_host(tag, name)).unwrap();
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }

        let loaded = PairedHostStore::new(&dir).load().unwrap();
        assert_eq!(loaded.len(), 4);
        for tag in ['a', 'b', 'c', 'd'] {
            let expected_id = tag.to_string().repeat(64);
            assert!(loaded.iter().any(|h| h.id == expected_id));
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
