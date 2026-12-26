#ifndef FLASHLINK_CLIENT_H
#define FLASHLINK_CLIENT_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ---- C ABI v1: single local player seat (preserved for Dart FFI & Android) ---- */

uint32_t fl_client_abi_version(void);
/* Positive attempt ID, -1 invalid address, -2 busy, -3 unavailable. */
int64_t fl_client_begin(const uint8_t *host, size_t length);
/* Copies UTF-8 without a trailing NUL; returns byte count or 0. */
int32_t fl_client_target(int64_t attempt, uint8_t *out, size_t capacity);
/* 0 idle, 1 launching, 2 native player UI foreground, -3 unavailable. */
int32_t fl_client_phase(void);
/* 1 opened, 2 returned, 3 failed; returns 1 when accepted, 0 otherwise. */
int32_t fl_client_event(int64_t attempt, int32_t event);

/* ---- Additive Unified Client Core & Session C ABI v1 (Issue #146) ---- */

uint32_t fl_client_session_abi_version(void);

#define FL_CLIENT_FINGERPRINT_HEX_LEN       64
#define FL_CLIENT_CONFIRMATION_CODE_LEN     19
#define FL_CLIENT_PAIR_CODE_LEN             8
#define FL_CLIENT_PAIR_CODE_FORMATTED_LEN   9
#define FL_CLIENT_DISCOVERY_NAME_MAX_BYTES  400
#define FL_CLIENT_DISCOVERY_PACKET_MAX_BYTES 512

/* Session action results. Positive values from prepare are attempt generations;
 * positive values from event / finished / preparation_failed are absolute recovery
 * deadline timestamps in caller monotonic milliseconds. */
#define FL_CLIENT_ACTION_IGNORED     0
#define FL_CLIENT_ACTION_ACCEPTED    (-1)
#define FL_CLIENT_ACTION_EXPIRED     (-2)
#define FL_CLIENT_ACTION_STOP        (-3)
#define FL_CLIENT_ACTION_TRY_BRIDGE  (-4)
#define FL_CLIENT_ACTION_TRY_RELAY   (-5)
#define FL_CLIENT_ACTION_TRY_ADDRESS (-6)

/* Preparation modes for fl_client_session_prepare. */
#define FL_CLIENT_PREPARE_CONNECT   1
#define FL_CLIENT_PREPARE_RETRY     2
#define FL_CLIENT_PREPARE_RETRY_DUE 3
#define FL_CLIENT_PREPARE_REPREPARE 4

/* Playback routes for fl_client_session_open_link. */
#define FL_CLIENT_ROUTE_DIRECT 1
#define FL_CLIENT_ROUTE_PUBLIC 2
#define FL_CLIENT_ROUTE_BRIDGE 3
#define FL_CLIENT_ROUTE_ONCE   4

/* Preparation failure kinds for fl_client_session_preparation_failed and bridge probe. */
#define FL_CLIENT_PREP_FAIL_SETUP           1
#define FL_CLIENT_PREP_FAIL_TRANSPORT       2
#define FL_CLIENT_PREP_FAIL_IDENTITY        3
#define FL_CLIENT_PREP_FAIL_REVOKED         4
#define FL_CLIENT_PREP_FAIL_PAIRING_TIMEOUT 5

/* Player & timer events for fl_client_session_event. */
#define FL_CLIENT_EVENT_CONNECTED       1
#define FL_CLIENT_EVENT_FIRST_FRAME     2
#define FL_CLIENT_EVENT_NETWORK_ERROR   3
#define FL_CLIENT_EVENT_PLAYER_ERROR    4
#define FL_CLIENT_EVENT_USER_CLOSED     5
#define FL_CLIENT_EVENT_EXPIRE_PLAYER   6
#define FL_CLIENT_EVENT_EXPIRE_RECOVERY 7

/* Fallback paths. */
#define FL_CLIENT_FALLBACK_NONE    0
#define FL_CLIENT_FALLBACK_ADDRESS 1
#define FL_CLIENT_FALLBACK_BRIDGE  2
#define FL_CLIENT_FALLBACK_RELAY   3

/* Session snapshot phases. */
#define FL_CLIENT_SESSION_PHASE_IDLE              0
#define FL_CLIENT_SESSION_PHASE_PREPARING         1
#define FL_CLIENT_SESSION_PHASE_AUTHORIZING       2
#define FL_CLIENT_SESSION_PHASE_STARTING          3
#define FL_CLIENT_SESSION_PHASE_WAITING_FOR_FRAME 4
#define FL_CLIENT_SESSION_PHASE_PLAYING           5
#define FL_CLIENT_SESSION_PHASE_STOPPING          6
#define FL_CLIENT_SESSION_PHASE_RELEASING         7
#define FL_CLIENT_SESSION_PHASE_SWITCHING         8
#define FL_CLIENT_SESSION_PHASE_BACKOFF           9
#define FL_CLIENT_SESSION_PHASE_FINISHED          10

/* Session snapshot link paths. */
#define FL_CLIENT_PATH_NONE          0
#define FL_CLIENT_PATH_LAN           1
#define FL_CLIENT_PATH_IP            2
#define FL_CLIENT_PATH_PUBLIC        3
#define FL_CLIENT_PATH_DIRECT_UDP    4
#define FL_CLIENT_PATH_ICE_DIRECT    5
#define FL_CLIENT_PATH_IPV4          6
#define FL_CLIENT_PATH_IPV6          7
#define FL_CLIENT_PATH_PERSONAL_TURN 8
#define FL_CLIENT_PATH_UNKNOWN       9

/* Session snapshot link carriers. */
#define FL_CLIENT_CARRIER_NONE      0
#define FL_CLIENT_CARRIER_NATIVE    1
#define FL_CLIENT_CARRIER_BRIDGE_V1 2
#define FL_CLIENT_CARRIER_QUIC_V2   3

/* Session snapshot failure categories. */
#define FL_CLIENT_FAILURE_NONE            0
#define FL_CLIENT_FAILURE_CANCELLED       1
#define FL_CLIENT_FAILURE_EXPIRED         2
#define FL_CLIENT_FAILURE_PAIRING_TIMEOUT 3
#define FL_CLIENT_FAILURE_IDENTITY        4
#define FL_CLIENT_FAILURE_REVOKED         5
#define FL_CLIENT_FAILURE_MISSING_PAIRING 6
#define FL_CLIENT_FAILURE_DESKTOP_MISSING 7
#define FL_CLIENT_FAILURE_BUSY            8
#define FL_CLIENT_FAILURE_SETUP           9
#define FL_CLIENT_FAILURE_PROTOCOL        10
#define FL_CLIENT_FAILURE_PLAYER          11
#define FL_CLIENT_FAILURE_NETWORK         12
#define FL_CLIENT_FAILURE_CHANNEL         13

/* Peer verification status codes. */
#define FL_CLIENT_PEER_IDENTITY_ERROR 0
#define FL_CLIENT_PEER_OK             1
#define FL_CLIENT_PEER_REVOKED        2

/* Desktop selection status codes. */
#define FL_CLIENT_DESKTOP_MISSING 0
#define FL_CLIENT_DESKTOP_LAUNCH  1
#define FL_CLIENT_DESKTOP_RESUME  2
#define FL_CLIENT_DESKTOP_BUSY    3

/* Temporary WAN pairing bridge probe decisions. */
#define FL_CLIENT_BRIDGE_FAILED         0
#define FL_CLIENT_BRIDGE_RESTORE        1
#define FL_CLIENT_BRIDGE_AUTHORIZE      2
#define FL_CLIENT_BRIDGE_IDENTITY_ERROR 3
#define FL_CLIENT_BRIDGE_REVOKED        4

typedef struct FlClientDiscoveredHost {
    uint16_t port;
    uint16_t name_len;
    uint8_t address[4];
    uint8_t id[65];    /* 64 lowercase hex chars + NUL */
    uint8_t name[401]; /* UTF-8 host name (<= 100 Unicode scalars) + NUL */
    uint8_t reserved[2];
} FlClientDiscoveredHost;

typedef struct FlClientAppEntry {
    int32_t id;
    const uint8_t *name;
    size_t name_len;
} FlClientAppEntry;

typedef struct FlClientSessionSnapshot {
    uint64_t session_id;
    uint64_t attempt_generation;
    int32_t phase;
    int32_t switching_to;
    int32_t path;
    int32_t carrier;
    int32_t failure;
    int32_t retry_count;
    int64_t deadline_ms;     /* 0 when no active recovery deadline */
    int64_t retry_at_ms;     /* -1 when no retry is scheduled */
    uint8_t can_retry;       /* 0 or 1; 0 when needs_pair_code is 1 */
    uint8_t can_cancel;      /* 0 or 1 */
    uint8_t needs_pair_code; /* 0 or 1 */
    uint8_t reserved[5];
} FlClientSessionSnapshot;

/* ---- Discovery, identity, pairing & routing helpers ---- */

/* Parses and filters a LAN discovery UDP reply. Returns 1 on valid match, 0 otherwise. */
int32_t fl_client_parse_discovery(
    const uint8_t *packet,
    size_t packet_len,
    const uint8_t *nonce,
    size_t nonce_len,
    const uint8_t *source_ipv4,
    const uint8_t *expected_id,
    size_t expected_id_len,
    FlClientDiscoveredHost *out_host
);

/* Computes lowercase SHA-256 hex fingerprint (64 bytes, no NUL). Returns 64 or 0. */
int32_t fl_client_certificate_fingerprint(
    const uint8_t *der,
    size_t der_len,
    uint8_t *out,
    size_t capacity
);

/* Returns 1 when der matches expected lowercase 64-hex fingerprint, 0 otherwise. */
int32_t fl_client_verify_certificate(
    const uint8_t *expected_id,
    size_t expected_id_len,
    const uint8_t *der,
    size_t der_len
);

/* Formats "XXXX XXXX XXXX 1234" confirmation code (19 bytes, no NUL). Returns 19 or 0. */
int32_t fl_client_confirmation_code(
    const uint8_t *host_id,
    size_t host_id_len,
    const uint8_t *pin,
    size_t pin_len,
    uint8_t *out,
    size_t capacity
);

/* Returns FL_CLIENT_PEER_OK, FL_CLIENT_PEER_REVOKED, or FL_CLIENT_PEER_IDENTITY_ERROR. */
int32_t fl_client_peer_status(uint8_t same_device, uint8_t paired);

/* Compares expected and actual peer UUIDs and paired flag; returns FL_CLIENT_PEER_*. */
int32_t fl_client_verify_peer(
    const uint8_t *expected_uuid,
    size_t expected_uuid_len,
    const uint8_t *actual_uuid,
    size_t actual_uuid_len,
    uint8_t paired
);

/* Normalizes an 8-character WAN pair code (no NUL). Returns 8 or 0. */
int32_t fl_client_normalize_pair_code(
    const uint8_t *raw,
    size_t raw_len,
    uint8_t *out,
    size_t capacity
);

/* Normalizes and formats "XXXX-XXXX" WAN pair code (9 bytes, no NUL). Returns 9 or 0. */
int32_t fl_client_format_pair_code(
    const uint8_t *raw,
    size_t raw_len,
    uint8_t *out,
    size_t capacity
);

/* Decides temporary WAN pairing bridge probe outcome. failure_kind: 0=status, 1..4=prep fail. */
int32_t fl_client_bridge_probe_decision(
    const uint8_t *saved_uuid,
    size_t saved_uuid_len,
    const uint8_t *actual_uuid,
    size_t actual_uuid_len,
    uint8_t paired,
    int32_t failure_kind
);

/* Returns bounded post-pairing signaling registration retry delay in ms, or -1 to stop. */
int64_t fl_client_registration_retry_delay(
    uint8_t just_paired,
    int32_t http_status,
    int64_t elapsed_ms
);

/* Selects Desktop app from host app list; writes app ID to *out_app_id and returns FL_CLIENT_DESKTOP_*. */
int32_t fl_client_select_desktop(
    int32_t running_app_id,
    const FlClientAppEntry *apps,
    size_t app_count,
    int32_t *out_app_id
);

/* Returns unified known-address priority rank (lower tries first). */
int32_t fl_client_address_priority(
    uint8_t on_link,
    uint8_t recent,
    uint8_t manual,
    uint8_t private_v4
);

/* Returns 1 when direct address probing is allowed, 0 otherwise. */
int32_t fl_client_try_addresses(uint8_t bridge_only, uint8_t relay_only);

/* Returns backoff delay in ms for step within remaining_ms, or -1 if it does not fit. */
int64_t fl_client_retry_delay(int32_t step, int64_t remaining_ms, uint8_t immediate);

/* ---- Seat-scoped lifecycle session & one-time WAN pair code ---- */

/* Stages a one-time WAN pair code on an idle seat before first prepare. Returns 1 or 0. */
int32_t fl_client_session_stage_pair_code(
    int64_t request,
    const uint8_t *raw_code,
    size_t raw_len
);

/* Redeems the staged one-time pair code exactly once during Preparing (8 bytes, no NUL). Returns 8 or 0. */
int32_t fl_client_session_redeem_pair_code(
    int64_t request,
    int64_t attempt,
    uint8_t *out,
    size_t capacity
);

/* Commits paired host identity on the active attempt, discarding any staged code. Returns 1 or 0. */
int32_t fl_client_session_commit_pairing(
    int64_t request,
    int64_t attempt,
    const uint8_t *host_id,
    size_t host_id_len,
    const uint8_t *host_name,
    size_t host_name_len
);

/* Copies committed 64-char host fingerprint (no NUL). Returns byte count or 0. */
int32_t fl_client_session_committed_host_id(
    int64_t request,
    uint8_t *out,
    size_t capacity
);

/* Copies committed host name UTF-8 (no NUL). Returns byte count or 0. */
int32_t fl_client_session_committed_host_name(
    int64_t request,
    uint8_t *out,
    size_t capacity
);

/* Advances session preparation (FL_CLIENT_PREPARE_*). Returns generation > 0 or FL_CLIENT_ACTION_*. */
int64_t fl_client_session_prepare(
    int64_t request,
    int64_t previous_attempt,
    int32_t mode,
    int64_t now_ms
);

/* Transitions Preparing -> Authorizing when permitted. Returns 1 or 0. */
int32_t fl_client_session_authorizing(int64_t request, int64_t attempt);

/* Admits a verified playback link. Returns FL_CLIENT_ACTION_ACCEPTED, EXPIRED, or IGNORED. */
int64_t fl_client_session_open_link(
    int64_t request,
    int64_t attempt,
    int32_t route,
    int64_t now_ms,
    const uint8_t *selected,
    size_t selected_len
);

/* Reports preparation failure (FL_CLIENT_PREP_FAIL_*) and optional fallback (FL_CLIENT_FALLBACK_*). */
int64_t fl_client_session_preparation_failed(
    int64_t request,
    int64_t attempt,
    int64_t now_ms,
    int32_t kind,
    int32_t alternative
);

/* Reports a player or expiry event (FL_CLIENT_EVENT_*). */
int64_t fl_client_session_event(
    int64_t request,
    int64_t attempt,
    int32_t kind,
    int64_t now_ms,
    uint8_t relay_available
);

/* Returns 1 while the given attempt owns an admitted player, 0 otherwise. */
int32_t fl_client_session_active(int64_t request, int64_t attempt);

/* Acknowledges player teardown and channel release. */
int64_t fl_client_session_finished(
    int64_t request,
    int64_t attempt,
    int64_t now_ms,
    uint8_t resume,
    uint8_t immediate_relay
);

/* Cancels a non-playing attempt and releases its channel if needed. */
int64_t fl_client_session_cancel(int64_t request, int64_t attempt, int64_t now_ms);

/* Reads an atomic snapshot for (request, attempt). Returns 1 on success, 0 if stale or invalid. */
int32_t fl_client_session_snapshot(
    int64_t request,
    int64_t attempt,
    FlClientSessionSnapshot *out_snapshot
);

#ifdef __cplusplus
}
#endif
#endif
