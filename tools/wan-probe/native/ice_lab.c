// SPDX-License-Identifier: GPL-3.0-only
// Keep the patched juice_config_t and libjuice enums on the C side.
#include <juice/juice.h>

#if JUICE_DISABLE_CONSENT_FRESHNESS
#error "The direct ICE transport requires consent freshness"
#endif

juice_agent_t *ice_lab_start(juice_cb_recv_t receive, void *context, const char *offer,
                             int loopback, const char *stun, uint16_t port) {
    // Native diagnostics can contain SDP credentials.
    juice_set_log_level(JUICE_LOG_LEVEL_NONE);
    juice_config_t config = {0};
    if (loopback) {
        config.bind_address = "127.0.0.1";
    } else {
        config.stun_server_host = stun;
        config.stun_server_port = port;
    }
    config.pin_nominated_pair = true;
    config.concurrency_mode = JUICE_CONCURRENCY_MODE_THREAD;
    config.cb_recv = receive;
    config.user_ptr = context;
    juice_agent_t *agent = juice_create(&config);
    if (!agent)
        return NULL;
    // Applying the verified offer before gathering makes this side controlled.
    if ((offer && juice_set_remote_description(agent, offer)) ||
        juice_gather_candidates(agent)) {
        juice_destroy(agent);
        return NULL;
    }
    return agent;
}

int ice_lab_status(juice_agent_t *agent, char *local, char *peer, size_t capacity) {
    switch (juice_get_state(agent)) {
    case JUICE_STATE_FAILED:
    case JUICE_STATE_DISCONNECTED:
        return -1;
    case JUICE_STATE_COMPLETED:
        if (juice_get_selected_addresses(agent, local, capacity, peer, capacity))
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
