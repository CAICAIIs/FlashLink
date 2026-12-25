// SPDX-License-Identifier: GPL-3.0-only
//! Desktop host only. Overlap gateway discovery with STUN on the same socket.
//! An offered address must be in the initial signed answer, never trickled.
use super::{snapshot, Agent, Pending, Route};
use flashlink_wan_signaling::ice::{candidates, valid_candidate, MAX_CANDIDATES};
use std::ffi::{c_int, c_void, CStr};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::ptr::NonNull;
use std::time::Duration;

unsafe extern "C" {
    fn fl_router_local(address: *mut u8) -> c_int;
    fn fl_router_start(port: u16) -> *mut c_void;
    fn fl_router_snapshot(lease: *mut c_void, address: *mut u8, port: *mut u16) -> c_int;
    fn fl_router_cancel(lease: *mut c_void);
    fn fl_router_release(lease: *mut c_void);
}

struct Lease(NonNull<c_void>);

// SAFETY: one owner. libplum serializes operations on its shared client.
// Before nomination only the gathering worker queries this handle. Once
// attached to the socket nothing accesses it until the last owner drops it.
unsafe impl Send for Lease {}
unsafe impl Sync for Lease {}

impl Lease {
    fn cancel(&mut self) {
        // SAFETY: the sole owner can cancel repeatedly. Cancellation does
        // not consume the reference to the shared libplum worker.
        unsafe { fl_router_cancel(self.0.as_ptr()) }
    }

    fn retire(mut self) {
        self.cancel();
        // Only the final release joins libplum's worker. Never wait for it
        // on an async networking thread.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn_blocking(move || drop(self));
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // SAFETY: only a successful start creates a lease, released exactly once.
        unsafe { fl_router_release(self.0.as_ptr()) }
    }
}

pub(super) fn eligible(stun: SocketAddr) -> bool {
    // Private discovery services and emulator aliases (including 10.0.2.2)
    // must not cause a request on the developer's physical gateway.
    matches!(stun.ip(), IpAddr::V4(ip)
        if (1..224).contains(&ip.octets()[0])
            && !ip.is_loopback()
            && !ip.is_private()
            && !ip.is_link_local()
            && !ip.is_documentation()
            && !matches!(ip.octets(), [100, 64..=127, ..]))
}

fn ipv4(buf: &[u8; 16]) -> Option<Ipv4Addr> {
    CStr::from_bytes_until_nul(buf)
        .ok()?
        .to_str()
        .ok()?
        .parse()
        .ok()
}

fn start(pending: &Pending) -> Result<Lease, &'static str> {
    let mut addr = [0; 16];
    // SAFETY: the C helper writes at most 16 bytes (INET_ADDRSTRLEN).
    match unsafe { fl_router_local(addr.as_mut_ptr()) } {
        0 => return Err("unneeded"),
        1 => {}
        _ => return Err("unavailable"),
    }
    let default = IpAddr::V4(ipv4(&addr).ok_or("unavailable")?);
    // libjuice binds and enumerates local candidates before it starts STUN.
    // Never accept a peer-supplied port or choose an unrelated interface.
    let (_, hosts) = pending
        .gather(Duration::ZERO)
        .and_then(|s| snapshot(&s))
        .map_err(|_| "unavailable")?;
    let host = hosts
        .iter()
        .find(|a| a.ip() == default)
        .ok_or("unavailable")?;
    // SAFETY: the helper copies this verified local UDP port.
    NonNull::new(unsafe { fl_router_start(host.port()) })
        .map(Lease)
        .ok_or("unavailable")
}

fn include(sdp: &mut String, mapped: SocketAddr) -> bool {
    let Ok(known) = candidates(sdp) else {
        return false;
    };
    if known.contains(&mapped) {
        return true;
    }
    if known.len() == MAX_CANDIDATES || !valid_candidate(mapped) {
        return false;
    }
    let Some(end) = sdp.find("a=end-of-candidates") else {
        return false;
    };
    // The same numeric foundation and related-address rules as the signed
    // non-trickle ICE grammar. Existing host and STUN candidates rank higher.
    let mut answer = sdp.clone();
    answer.insert_str(
        end,
        &format!(
            "a=candidate:65535 1 UDP 16777215 {} {} typ srflx raddr 0.0.0.0 rport 0\r\n",
            mapped.ip(),
            mapped.port()
        ),
    );
    if candidates(&answer).is_err() {
        return false;
    }
    *sdp = answer;
    true
}

pub(super) fn answer(pending: Pending) -> io::Result<Agent> {
    let lease = start(&pending);
    let mut agent = Agent::from_host_candidates(pending, Route::Direct)?;
    agent.router_mapping = match lease {
        Err(status) => status,
        Ok(mut lease) => {
            let mut addr = [0; 16];
            let mut port = 0;
            // SAFETY: this is our live lease and both out buffers are valid.
            let ready =
                unsafe { fl_router_snapshot(lease.0.as_ptr(), addr.as_mut_ptr(), &mut port) };
            let included = ready == 1
                && ipv4(&addr).is_some_and(|ip| {
                    include(&mut agent.sdp, SocketAddr::new(IpAddr::V4(ip), port))
                });
            if !included {
                lease.cancel();
            }
            // Gathering may run on a plain thread. Keep only the shared
            // client reference for cancelled requests until socket teardown
            // so no worker join can delay the signed answer.
            agent.pending.on_close(move || lease.retire());
            if included {
                "mapped"
            } else {
                "unavailable"
            }
        }
    };
    Ok(agent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flashlink_wan_signaling::ice::{answer_data, offer_data};

    #[test]
    fn local_fixtures_do_not_request_gateway_leases() {
        for addr in [
            "127.0.0.1:3478",
            "127.0.1.2:3478",
            "[::1]:3478",
            "0.0.0.0:9",
            "192.168.7.1:3478",
            "10.0.2.2:3478",
            "100.64.0.2:8443",
            "203.0.113.1:3478",
        ] {
            assert!(!eligible(addr.parse().unwrap()));
        }
        assert!(eligible("93.184.216.34:3478".parse().unwrap()));
    }

    #[test]
    fn mapped_candidate_fits_existing_signed_answer_and_is_never_duplicated() {
        let mut sdp = "a=ice-ufrag:abcd\r\na=ice-pwd:abcdefghijklmnopqrstuv\r\na=candidate:1 1 UDP 12345 192.168.1.7 41234 typ host\r\na=end-of-candidates\r\na=ice-options:ice2\r\n".to_owned();
        let offer = offer_data(&sdp.replace("pwd:a", "pwd:z")).unwrap();
        let external = "93.184.216.34:55332".parse().unwrap();
        assert!(include(&mut sdp, external));
        assert!(include(&mut sdp, external));
        assert_eq!(candidates(&sdp).unwrap().len(), 2);
        assert!(answer_data(&offer, &sdp, 47989).is_ok());
        let before = sdp.clone();
        assert!(!include(&mut sdp, "93.184.216.34:80".parse().unwrap()));
        assert_eq!(sdp, before);
    }
}
