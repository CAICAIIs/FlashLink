//! Only the worker resolves names. It never owns a socket or a session, so a
//! late DNS result cannot start a connection after cancellation or expiry.
use crate::session::Request;
use std::io::{self, ErrorKind};
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

static ACTIVE: AtomicUsize = AtomicUsize::new(0);

struct Slot;
impl Drop for Slot {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Request {
    pub fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        if let Ok(ip) = host.parse() {
            self.check().map_err(|_| ErrorKind::Interrupted)?;
            return Ok(vec![SocketAddr::new(ip, port)]);
        }
        let host = host.to_owned();
        self.resolve_with(move || {
            (host.as_str(), port).to_socket_addrs().map(|addresses| addresses.take(4).collect())
        })
    }

    fn resolve_with(
        &self,
        lookup: impl FnOnce() -> io::Result<Vec<SocketAddr>> + Send + 'static,
    ) -> io::Result<Vec<SocketAddr>> {
        let (tx, rx) = mpsc::channel();
        let stop = tx.clone();
        let _pending = self.pending(move || {
            let _ = stop.send(Err(ErrorKind::Interrupted.into()));
        }).map_err(|_| ErrorKind::Interrupted)?;

        // A blocked system resolver cannot be killed portably. Keep its slot
        // until it exits, including when the caller has already gone away.
        ACTIVE.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            (n < 4).then_some(n + 1)
        }).map_err(|_| ErrorKind::WouldBlock)?;
        let slot = Slot;
        std::thread::Builder::new().name("FlashLink DNS".into()).spawn(move || {
            let _slot = slot;
            let _ = tx.send(lookup());
        })?;
        let remaining = self.timeout(Duration::from_secs(5)).map_err(|_| ErrorKind::Interrupted)?;
        let result = rx.recv_timeout(remaining).map_err(|_| ErrorKind::TimedOut)?;
        self.check().map_err(|_| ErrorKind::Interrupted)?;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn cancelled_or_expired_lookup_discards_late_addresses() {
        for cancel in [true, false] {
            let request = Request::default();
            let (started, start) = mpsc::channel();
            let (release, blocked) = mpsc::channel();
            let (done, result) = mpsc::channel();
            let (finished, late) = mpsc::channel();
            if !cancel {
                *request.deadline.lock().unwrap() = Some(Instant::now() + Duration::from_millis(200));
            }
            std::thread::scope(|scope| {
                let req = &request;
                scope.spawn(move || {
                    let addresses = req.resolve_with(move || {
                        started.send(()).unwrap();
                        let _ = blocked.recv_timeout(Duration::from_secs(5));
                        finished.send(()).unwrap();
                        Ok(vec!["127.0.0.1:443".parse().unwrap()])
                    });
                    done.send(addresses).unwrap();
                });
                start.recv_timeout(Duration::from_secs(2)).unwrap();
                if cancel {
                    request.cancel();
                }
                let error = result.recv_timeout(Duration::from_secs(2)).unwrap().unwrap_err();
                assert!(matches!(error.kind(), ErrorKind::Interrupted | ErrorKind::TimedOut));
                release.send(()).unwrap();
                late.recv_timeout(Duration::from_secs(2)).unwrap();
            });
        }
    }
}
