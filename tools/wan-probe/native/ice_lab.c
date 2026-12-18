// SPDX-License-Identifier: GPL-3.0-only
// Keep the patched juice_config_t and libjuice enums on the C side.
#include <juice/juice.h>

#if JUICE_DISABLE_CONSENT_FRESHNESS
#error "The direct ICE transport requires consent freshness"
#endif

static juice_agent_t *start(juice_config_t config, juice_cb_recv_t receive,
                            void *context, const char *offer) {
    // Native diagnostics can contain SDP credentials.
    juice_set_log_level(JUICE_LOG_LEVEL_NONE);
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

juice_agent_t *ice_lab_start_observed(juice_cb_recv_t receive, void *context, const char *offer,
                                      int loopback, const char *stun, uint16_t port,
                                      const char *alternate, uint16_t alternate_port) {
    juice_config_t config = {0};
    if (loopback) {
        config.bind_address = "127.0.0.1";
    } else {
        config.stun_server_host = stun;
        config.stun_server_port = port;
        config.alternate_stun_host = alternate;
        config.alternate_stun_port = alternate_port;
    }
    return start(config, receive, context, offer);
}

juice_agent_t *ice_lab_start(juice_cb_recv_t receive, void *context, const char *offer,
                             int loopback, const char *stun, uint16_t port) {
    return ice_lab_start_observed(receive, context, offer, loopback, stun, port, NULL, 0);
}

// The client owns the allocation. juice_create copies all strings. No STUN
// discovery server is configured and direct pairs are excluded in libjuice.
juice_agent_t *ice_lab_turn_start(juice_cb_recv_t receive, void *context, const char *turn_ip,
                                  uint16_t port, const char *username, const char *password) {
    if (!turn_ip || !*turn_ip || !port || !username || !*username || !password || !*password)
        return NULL;
    juice_turn_server_t server = {turn_ip, username, password, port};
    juice_config_t config = {0};
    config.relay_only = true;
    config.turn_servers = &server;
    config.turn_servers_count = 1;
    return start(config, receive, context, NULL);
}

// The host needs only its own candidates and the signed relay address.
juice_agent_t *ice_lab_relay_answer(juice_cb_recv_t receive, void *context, const char *offer,
                                   const char *stun, uint16_t port) {
    if (!offer)
        return NULL;
    juice_config_t config = {0};
    config.require_remote_relay = true;
    config.stun_server_host = stun;
    config.stun_server_port = port;
    return start(config, receive, context, offer);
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
