// SPDX-License-Identifier: GPL-3.0-only
// Only the lab target links this shim. Keep the patched juice_config_t and
// libjuice enums on the C side of the boundary.
#include <juice/juice.h>
#include <string.h>

#if JUICE_DISABLE_CONSENT_FRESHNESS
#error "The ICE benchmark requires consent freshness"
#endif

juice_agent_t *ice_lab_start(juice_cb_recv_t receive, void *context, const char *offer,
                             char *sdp, size_t capacity) {
    // Standalone lab stdout carries exactly one JSON benchmark report.
    juice_set_log_level(JUICE_LOG_LEVEL_NONE);
    juice_config_t config = {0};
    config.bind_address = "127.0.0.1";
    config.concurrency_mode = JUICE_CONCURRENCY_MODE_THREAD;
    config.cb_recv = receive;
    config.user_ptr = context;
    juice_agent_t *agent = juice_create(&config);
    if (!agent)
        return NULL;
    // Applying the verified offer before gathering makes this side controlled.
    // No STUN/TURN server, DNS or trickle. Host gathering is synchronous.
    if ((offer && juice_set_remote_description(agent, offer)) ||
        juice_gather_candidates(agent) || juice_get_local_description(agent, sdp, capacity)) {
        juice_destroy(agent);
        return NULL;
    }
    return agent;
}

int ice_lab_status(juice_agent_t *agent, const char *local, const char *peer) {
    char here[JUICE_MAX_ADDRESS_STRING_LEN], there[JUICE_MAX_ADDRESS_STRING_LEN];
    switch (juice_get_state(agent)) {
    case JUICE_STATE_FAILED:
    case JUICE_STATE_DISCONNECTED:
        return -1;
    case JUICE_STATE_COMPLETED:
        if (juice_get_selected_addresses(agent, here, sizeof(here), there, sizeof(there)) ||
            strcmp(local, here) || strcmp(peer, there))
            return -1;
        return 1;
    default:
        return 0;
    }
}

int ice_lab_send(juice_agent_t *agent, const char *data, size_t size) {
    int result = juice_send(agent, data, size);
    return result == JUICE_ERR_AGAIN ? 1 : result;
}
