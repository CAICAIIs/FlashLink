// SPDX-License-Identifier: GPL-3.0-only
//! Centralized capacity, lifetime, and rate-limit configuration for the coordinator.
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_hosts: usize,
    pub max_clients_per_host: usize,
    pub max_sessions: usize,
    pub max_pending_sessions_per_pair: usize,
    pub max_active_pairings: usize,
    pub max_pairing_entries: usize,
    pub max_early_closes: usize,
    pub max_probe_rooms: usize,
    pub max_connections: usize,
    pub max_tracked_peers: usize,
    pub rate_budget: u16,
    pub rate_window: Duration,
    pub online_ttl: Duration,
    pub pair_ttl: Duration,
    pub history_ttl: Duration,
    pub delivery_retry: Duration,
    pub probe_room_ttl: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_hosts: 1024,
            max_clients_per_host: 64,
            max_sessions: 256,
            max_pending_sessions_per_pair: 4,
            max_active_pairings: 256,
            max_pairing_entries: 1024,
            max_early_closes: 256,
            max_probe_rooms: 32,
            max_connections: 128,
            max_tracked_peers: 4096,
            rate_budget: 600,
            rate_window: Duration::from_secs(60),
            online_ttl: Duration::from_secs(45),
            pair_ttl: Duration::from_secs(120),
            // Retain replay history even after a host goes offline or a room is answered.
            // A signature accepted with up to 90 seconds of positive clock skew can still
            // be valid for another 180 seconds.
            history_ttl: Duration::from_secs(185),
            delivery_retry: Duration::from_secs(5),
            probe_room_ttl: Duration::from_secs(300),
        }
    }
}
