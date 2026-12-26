# SPDX-License-Identifier: GPL-3.0-only
"""Local HTTPS matrix for legacy, SDP negotiation and experimental paired QUIC peers."""
import base64
from concurrent.futures import FIRST_COMPLETED, ThreadPoolExecutor, wait
import hashlib
import http.client
import itertools
import json
from pathlib import Path
import secrets
import select
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import unittest

SDP = "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n"
ATTR = "a=x-flashlink-transport:1 "
BRIDGE = SDP.replace("m=", ATTR + "offer bridge-v1\r\nm=")
QUIC = "FlashLink-QUIC/1 offer quic-v2 direct"
POLL_V2 = "poll-transport-v2"
POLL_TURN_V2 = "poll-turn-transport-v2"
POLL_ICE = "poll-quic-ice"
POLL_TURN_ICE = "poll-turn-quic-ice"
POLL_RELAY = "poll-turn-quic-relay"
POLL_ONLY = "poll-quic-only"
ICE_DESC = ("a=ice-ufrag:Abcd\r\na=ice-pwd:0123456789abcdefghij+/\r\n"
            "a=candidate:1 1 UDP 2130706431 192.168.1.3 45000 typ host\r\n"
            "a=candidate:2 1 UDP 1694498815 192.0.2.1 45001 typ srflx raddr 0.0.0.0 rport 0\r\n"
            "a=end-of-candidates\r\na=ice-options:ice2\r\n")
ICE = "FlashLink-QUIC/1 offer quic-v2 ice-udp\r\n" + ICE_DESC
RELAY = ("FlashLink-QUIC/1 offer quic-v2 ice-turn-udp\r\n"
         "a=ice-ufrag:Abcd\r\na=ice-pwd:0123456789abcdefghij+/\r\n"
         "a=candidate:1 1 UDP 1 192.0.2.7 51000 typ relay raddr 0.0.0.0 rport 0\r\n"
         "a=end-of-candidates\r\na=ice-options:ice2\r\n")
TURN_BRIDGE = BRIDGE + "a=x-flashlink-client-turn:1\r\na=candidate:1 1 UDP 1 127.0.0.1 45000 typ relay\r\n"


def digest(text):
    return hashlib.sha256(text.encode()).hexdigest()


def identity(folder, name):
    key, cert = folder / (name + ".key"), folder / (name + ".pem")
    config = folder / "req.cnf"
    config.write_text("[req]\ndistinguished_name=dn\n[dn]\n", encoding="ascii")
    subprocess.run(["openssl", "req", "-config", config, "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                    "-subj", "/CN=" + name, "-addext", "subjectAltName=IP:127.0.0.1",
                    "-addext", "basicConstraints=critical,CA:FALSE", "-keyout", key, "-out", cert],
                   check=True, stderr=subprocess.PIPE)
    der = ssl.PEM_cert_to_DER_cert(cert.read_text())
    return hashlib.sha256(der).hexdigest(), base64.b64encode(der).decode(), key


def bridge_answer(offer):
    choice = "answer bridge-v1 selected=bridge-v1 offer-sha256=" + digest(offer)
    return SDP.replace("m=", ATTR + choice + "\r\nm=")


def quic_answer(port):
    return f"FlashLink-QUIC/1 answer quic-v2 direct {digest(QUIC)} 127.0.0.1:{port} 47989"


def ice_answer(offer=ICE):
    desc = ICE_DESC.replace("Abcd", "Wxyz").replace("ij+/", "xy+/").replace("4500", "4600")
    kind = "ice-turn-udp" if offer == RELAY else "ice-udp"
    return f"FlashLink-QUIC/1 answer quic-v2 {kind} {digest(offer)} 47989\r\n{desc}"


class Exchange:
    def __init__(self, folder, port):
        self.host = identity(folder, "host")
        self.client = identity(folder, "client")
        self.roster = "47989\n" + self.client[0]
        self.tls = ssl.create_default_context(cafile=str(folder / "server.pem"))
        self.port = port
        self.now = int(time.time())
        self.poll_times = itertools.count()
        self.wait_supported = None

    def signed(self, op, data, session="", offset=0):
        signer = self.host if not session or op in ("answer", "pair-answer") else self.client
        peer = self.client[0] if session else ""
        stamp = self.now + offset
        body = f"FlashLink-WAN/2\n{op}\n{self.host[0]}\n{peer}\n{session}\n{stamp}\n{digest(data)}"
        sig = subprocess.check_output(["openssl", "dgst", "-sha256", "-sign", signer[2]], input=body.encode())
        return dict(op=op, host=self.host[0], client=peer, session=session, time=stamp, data=data,
                    cert=signer[1], sig=base64.b64encode(sig).decode())

    def request(self, method, path, expected, message=None, headers=None):
        timeout = 12 if message and message["op"] == "wait-offer" else 5
        conn = http.client.HTTPSConnection("127.0.0.1", self.port, context=self.tls, timeout=timeout)
        try:
            body = json.dumps(message) if message else None
            conn.request(method, path, body, {"Content-Type": "application/json", **(headers or {})})
            res = conn.getresponse()
            if res.status not in expected:
                raise AssertionError((message["op"] if message else path, res.status, expected))
            advertised = res.getheader("flashlink-offer-wait")
            if message and message["op"].startswith("poll") and res.status in (200, 204):
                if advertised not in (None, "1"):
                    raise AssertionError("invalid offer wait header")
                # A busy server can omit this hint for a single registration.
                self.wait_supported = advertised == "1"
            elif advertised is not None:
                raise AssertionError("offer wait support outside successful host registration")
            reply = None
            if res.status == 200:
                reply = json.loads(res.read())
                if not isinstance(reply, dict):
                    raise AssertionError("unexpected coordinator response")
            return res.status, reply
        finally:
            conn.close()

    def post(self, message, expected):
        return self.request("POST", "/v2/exchange", (expected,), message)[1]

    def poll(self, op, expected=204, revoke=False):
        # Poll timestamps must increase, even for several changes in the same second.
        roster = "47989" if revoke else self.roster
        return self.post(self.signed(op, roster, offset=next(self.poll_times)), expected)

    def capabilities(self):
        _, caps = self.request("GET", "/v2/capabilities", (200, 404))
        if caps is None:  # v1.2.0
            return []
        features = caps["capabilities"]
        if caps["protocol"] != 2 or not isinstance(features, list) or "paired-transport-v1" not in features:
            raise AssertionError("unexpected coordinator capabilities")
        return features


def peer_matrix(service, require_current):
    features = service.capabilities()
    supports_v2 = "paired-transport-v2" in features
    supports_ice = "paired-quic-ice-v1" in features
    supports_relay = "paired-quic-ice-turn-v1" in features
    if require_current and not (supports_v2 and supports_ice and supports_relay):
        raise AssertionError("built coordinator lacks paired QUIC capabilities")
    signed, post = service.signed, service.post
    # Simulate peers that choose a common format before signing any offer.
    # Forced debug modes can instead stop here when their format is unavailable.
    for client, host in itertools.product(("legacy", "2A", "2B", "ICE", "relay"), repeat=2):
        registered = host == "2B" and supports_v2
        ice_host = host in ("ICE", "relay") and supports_ice
        relay_host = host == "relay" and supports_relay and ice_host
        poll = POLL_TURN_ICE if ice_host else POLL_TURN_V2 if registered else "poll-turn"
        if relay_host:
            poll = POLL_RELAY
        service.poll(poll)
        session = secrets.token_hex(16)
        location = post(signed("locate", "", session), 200)
        if location["base"] != 47989 or not location["clientTurnSupported"]:
            raise AssertionError("paired discovery or personal TURN support changed")
        if location.get("pairedTransportV2", False) is not registered:
            raise AssertionError("locate does not match signed host registration")
        if location.get("pairedQuicIceV1", False) is not ice_host:
            raise AssertionError("ICE presence does not match signed host registration")
        if location.get("pairedQuicIceTurnV1", False) is not relay_host:
            raise AssertionError("QUIC relay presence does not match signed host registration")
        if client == "relay":
            # A client requiring a personal relay can only select a relay
            # format. An explicitly forced QUIC experiment can stop instead.
            if supports_relay and location.get("pairedQuicIceTurnV1"):
                offer, answer = RELAY, ice_answer(RELAY)
            else:
                offer, answer = TURN_BRIDGE, bridge_answer(TURN_BRIDGE) if host != "legacy" else SDP
        elif client == "ICE" and supports_ice and location.get("pairedQuicIceV1"):
            offer, answer = ICE, ice_answer()
        elif client == "2B" and supports_v2 and location.get("pairedTransportV2"):
            offer, answer = QUIC, quic_answer(45678)
        else:
            offer = BRIDGE if client != "legacy" else SDP
            answer = bridge_answer(offer) if host != "legacy" and offer == BRIDGE else SDP
        request = signed("offer", offer, session)
        reply = signed("answer", answer, session)
        if client != "legacy":
            post(dict(request, data=SDP), 401)
            post(signed("offer", offer, session, offset=-120), 401)
        post(request, 204)
        if service.poll(poll, 200) != request:
            raise AssertionError("coordinator changed the signed offer")
        if answer != SDP:
            post(dict(reply, data=SDP), 401)
            tampered = answer.replace("direct", "relay").replace(
                "selected=bridge-v1", "selected=quic-v2").replace("46001", "46002")
            post(dict(reply, data=tampered), 401)
            post(dict(reply, session=secrets.token_hex(16)), 401)
            post(dict(reply, cert=service.client[1]), 401)
        post(reply, 204)
        read = signed("read", "", session)
        if post(read, 200) != reply:
            raise AssertionError("coordinator changed the signed answer")
        kind = {RELAY: "QUIC relay", TURN_BRIDGE: "TURN bridge", ICE: "ICE", QUIC: "QUIC descriptor"}.get(offer, "SDP")
        print(f"client={client} host={host} signed {kind} OK")
    # The final room uses the most capable client and host on this server.
    service.poll(poll, revoke=True)
    post(signed("locate", "", session), 404)
    post(request, 404)
    post(read, 404)
    service.poll(poll)
    post(request, 404)
    post(reply, 404)
    post(read, 404)


def quic_only(service, require_current):
    if "paired-quic-only-v1" not in service.capabilities():
        if require_current:
            raise AssertionError("missing QUIC-only registration")
        return
    signed, post = service.signed, service.post
    session = secrets.token_hex(16)
    service.poll(POLL_RELAY)
    queued = signed("offer", BRIDGE, session)
    post(queued, 204)
    # The new restriction must itself be signed. Changing registration
    # retires a pending SDP room before the next offer is delivered.
    post(dict(signed(POLL_RELAY, service.roster), op=POLL_ONLY), 401)
    service.poll(POLL_ONLY)
    post(queued, 404)
    location = post(signed("locate", "", session), 200)
    for key in ("pairedQuicOnlyV1", "pairedQuicIceV1", "pairedQuicIceTurnV1",
                "clientTurnSupported", "relaySupported"):
        if location.get(key) is not True:
            raise AssertionError(key)
    for data in (SDP, BRIDGE, TURN_BRIDGE, QUIC):
        post(signed("offer", data, secrets.token_hex(16)), 400)
    for data in (ICE, RELAY):
        token = secrets.token_hex(16)
        offer = signed("offer", data, token)
        post(offer, 204)
        if service.poll(POLL_ONLY, 200) != offer:
            raise AssertionError("unexpected QUIC-only offer")
        answer = signed("answer", ice_answer(data), token)
        post(answer, 204)
        if post(signed("read", "", token), 200) != answer:
            raise AssertionError("unexpected QUIC-only answer")
    service.poll(POLL_RELAY)
    if "pairedQuicOnlyV1" in post(signed("locate", "", session), 200):
        raise AssertionError("stale QUIC-only restriction")
    post(queued, 404)
    post(signed("offer", BRIDGE, secrets.token_hex(16)), 204)
    print("Signed QUIC-only registration, SDP withdrawal and dual-carrier restore OK")


def boundaries(service, require_current):
    features = service.capabilities()
    supports_v2 = "paired-transport-v2" in features
    supports_ice = "paired-quic-ice-v1" in features
    supports_relay = "paired-quic-ice-turn-v1" in features
    signed, post = service.signed, service.post
    service.poll("poll-turn")
    if supports_relay:
        relay_boundaries(service)
    else:
        post(signed("offer", RELAY, secrets.token_hex(16)), 400)
    if supports_ice:
        ice_boundaries(service)
    else:
        post(signed("offer", ICE, secrets.token_hex(16)), 400)
    if supports_v2:
        quic_boundaries(service, supports_ice)
    else:
        post(signed("offer", QUIC, secrets.token_hex(16)), 400)
    if service.wait_supported:
        offer_wait_boundaries(service)
    elif require_current:
        raise AssertionError("built coordinator did not advertise signed offer waits")
    else:
        print("No wait support advertised, periodic polls only")
    answer_wait_boundaries(service, require_current)


def answer_wait_boundaries(service, require_current):
    service.poll("poll-turn")
    signed, post = service.signed, service.post
    session = secrets.token_hex(16)
    post(signed("offer", SDP, session), 204)
    read = signed("read", "", session)
    reply = signed("answer", SDP, session)
    hint = {"FlashLink-Answer-Wait": "1"}
    service.request("POST", "/v2/exchange", (401,), dict(read, cert=service.host[1]), hint)
    post(read, 204)
    if require_current:
        # Race two signed requests. The replay stays a normal empty read
        # while the subscriber receives the eventual unmodified answer.
        with ThreadPoolExecutor(max_workers=2) as pool:
            jobs = [pool.submit(service.request, "POST", "/v2/exchange", (200, 204), read, hint)
                    for _ in range(2)]
            done, pending = wait(jobs, return_when=FIRST_COMPLETED)
            if len(done) != 1 or done.pop().result() != (204, None):
                raise AssertionError("expected one pending read and one ordinary read")
            post(reply, 204)
            if pending.pop().result() != (200, reply):
                raise AssertionError("pending read did not return the signed answer")
    else:
        service.request("POST", "/v2/exchange", (204,), read, hint)
        post(reply, 204)
    if service.request("POST", "/v2/exchange", (200,), read, hint) != (200, reply):
        raise AssertionError("answer wait hint changed a completed read")
    print("Signed HTTPS answer read, optional wait hint and replay OK")


def offer_wait_boundaries(service):
    signed, post = service.signed, service.post

    def register(op, roster):
        offset = next(service.poll_times)
        poll = signed(op, roster, offset=offset)
        post(poll, 204)
        return signed("wait-offer", str(poll["time"]), offset=offset)

    def pending(pool, message):
        # Two identical signed requests race. The first 409 proves the other
        # request has subscribed. No sleep or latency threshold is needed.
        jobs = [pool.submit(service.request, "POST", "/v2/exchange", (200, 204, 409), message)
                for _ in range(2)]
        done, waiting = wait(jobs, return_when=FIRST_COMPLETED)
        if len(done) != 1 or done.pop().result() != (409, None):
            raise AssertionError("expected one pending wait and one rejected replay")
        return waiting.pop()

    with ThreadPoolExecutor(max_workers=2) as pool:
        # A failed signature cannot consume a registration's one permitted wait.
        message = register("poll-turn", service.roster)
        post(dict(message, data=str(message["time"] - 1)), 401)
        post(dict(message, cert=service.client[1]), 401)
        post(signed("wait-offer", "0" + message["data"], offset=message["time"] - service.now), 401)
        future = pending(pool, message)
        session = secrets.token_hex(16)
        offer = signed("offer", SDP, session)
        post(dict(offer, data=BRIDGE), 401)
        post(offer, 204)
        if future.result() != (200, offer):
            raise AssertionError("pending wait did not return the signed legacy offer")
        post(signed("answer", SDP, session), 204)
        # Replaying the original poll must not re-arm the same wait.
        post(signed("poll-turn", service.roster, offset=message["time"] - service.now), 204)
        post(message, 409)

        # A wait belongs to one signed roster. Re-adding the same client cannot
        # let that waiter intercept an offer for the new registration.
        stale = register(POLL_TURN_ICE, service.roster)
        future = pending(pool, stale)
        withdrawn = register(POLL_TURN_ICE, "47989")
        post(withdrawn, 404)
        current = register(POLL_TURN_ICE, service.roster)
        session = secrets.token_hex(16)
        offer = signed("offer", ICE, session)
        post(offer, 204)
        if future.result() != (204, None):
            raise AssertionError("withdrawn wait received a new offer")
        post(stale, 409)
        if post(current, 200) != offer:
            raise AssertionError("a queued ICE offer was lost between registration and wait")
        post(signed("answer", ice_answer(), session), 204)
    print("Signed HTTPS offer wait, wakeup, replay and revocation OK")


def relay_boundaries(service):
    signed, post = service.signed, service.post
    session = secrets.token_hex(16)
    offer = signed("offer", RELAY, session)
    post(dict(signed(POLL_TURN_ICE, service.roster), op=POLL_RELAY), 401)
    for poll in ("poll-turn", POLL_TURN_V2, POLL_TURN_ICE):
        service.poll(poll)
        post(offer, 400)
    service.poll(POLL_RELAY)
    for invalid in (ICE.replace("ice-udp", "ice-turn-udp"), RELAY.replace("relay", "srflx"),
                    RELAY.replace("raddr 0.0.0.0", "raddr 10.0.0.2"), RELAY.replace("ice-turn-udp", "ice-udp"),
                    RELAY + "a=x-flashlink-client-turn:1\r\n", TURN_BRIDGE + RELAY):
        post(signed("offer", invalid, session), 400)
    post(dict(offer, data=ICE), 401)
    post(offer, 204)
    post(signed("offer", ICE, session), 409)
    if service.poll(POLL_RELAY, 200) != offer:
        raise AssertionError("relay offer was changed")
    answer = ice_answer(RELAY)
    for invalid in (SDP, ice_answer(), answer.replace("ice-turn-udp", "ice-udp"),
                    answer.replace(digest(RELAY), digest(ICE)), answer.replace("srflx", "relay")):
        post(signed("answer", invalid, session), 400)
    reply = signed("answer", answer, session)
    post(reply, 204)
    pending = signed("offer", RELAY, secrets.token_hex(16))
    post(pending, 204)
    service.poll(POLL_TURN_ICE)
    service.poll(POLL_RELAY)
    for replay in (offer, pending, reply, signed("read", "", session)):
        post(replay, 404)
    print("Signed QUIC relay, strict candidate separation and withdrawal OK")


def ice_boundaries(service):
    signed, post = service.signed, service.post
    post(dict(signed("poll-turn", service.roster), op=POLL_TURN_ICE), 401)
    session = secrets.token_hex(16)
    request = signed("offer", ICE, session)
    read = signed("read", "", session)
    service.poll(POLL_V2)
    post(request, 400)
    service.poll(POLL_ICE)
    if post(signed("locate", "", session), 200) != {"base": 47989, "pairedQuicIceV1": True}:
        raise AssertionError("ICE presence must not imply configured direct or TURN support")
    for invalid in (QUIC, ICE.replace("ice-udp", "ice-direct"), ICE.replace("srflx", "relay"),
                    ICE + SDP, SDP + ICE, ICE.replace("UDP", "TCP"), ICE + "a=x-flashlink-client-turn:1\r\n"):
        post(signed("offer", invalid, session), 400)
    post(dict(request, data=ICE.replace("45000", "45002")), 401)
    post(request, 204)
    post(signed("offer", ICE, session, offset=1), 204)
    post(signed("offer", ICE.replace("45000", "45002"), session), 409)
    if service.poll(POLL_TURN_ICE, 200) != request:
        raise AssertionError("ICE offer retry replaced the original")
    answer = ice_answer()
    for invalid in (SDP, quic_answer(45000), answer.replace("47989", "47990"),
                    answer.replace(digest(ICE), digest(ICE.replace("45000", "45002")))):
        post(signed("answer", invalid, session), 400)
    post(read, 204)
    reply = signed("answer", answer, session)
    post(reply, 204)
    post(signed("answer", answer.replace("46001", "46002"), session), 409)
    if post(read, 200) != reply:
        raise AssertionError("ICE answer retry replaced the original")
    pending = signed("offer", ICE, secrets.token_hex(16))
    post(pending, 204)
    service.poll(POLL_V2)
    post(signed(POLL_TURN_ICE, service.roster), 409)
    service.poll(POLL_ICE)
    for message in (read, pending, reply):
        post(message, 404)
    print("Signed ICE registration, offer binding and withdrawal OK")


def quic_boundaries(service, supports_ice):
    signed, post = service.signed, service.post
    post(dict(signed("poll-turn", service.roster), op=POLL_TURN_V2), 401)
    service.poll(POLL_V2)
    session = secrets.token_hex(16)
    request = signed("offer", QUIC, session)
    read = signed("read", "", session)
    # The coordinator must not send a probe or media to a signed endpoint.
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sink:
        sink.bind(("127.0.0.1", 0))
        answer = quic_answer(sink.getsockname()[1])
        reply = signed("answer", answer, session)
        for invalid in (QUIC + " extra", QUIC.replace("direct", "relay"), QUIC + "\n" + SDP, SDP + QUIC + "\r\n"):
            post(signed("offer", invalid, session), 400)
        post(signed("offer", QUIC.ljust(32769), session), 401)
        post(signed("offer", QUIC.ljust(65536), session), 413)
        post(dict(request, unknown=True), 400)
        post(request, 204)
        post(signed("offer", QUIC, session, offset=1), 204)
        post(signed("offer", SDP, session), 409)
        if service.poll(POLL_V2, 200) != request:
            raise AssertionError("offer retry replaced the original")
        for invalid in (SDP, answer + " extra", answer.replace("direct", "relay"),
                        answer.replace(digest(QUIC), "0" * 64), answer.replace("47989", "47990"),
                        answer.replace("127.0.0.1", "localhost")):
            post(signed("answer", invalid, session), 400)
        post(read, 204)
        post(reply, 204)
        post(signed("answer", answer, session, offset=1), 204)
        post(signed("answer", answer.replace("127.0.0.1", "127.0.0.2"), session), 409)
        if post(read, 200) != reply:
            raise AssertionError("answer retry replaced the original")
        if select.select([sink], [], [], 0.1)[0]:
            raise AssertionError("coordinator sent UDP to the signed endpoint")

    # A downgrade must invalidate both pending offers and answered rooms.
    pending = signed("offer", QUIC, secrets.token_hex(16))
    post(pending, 204)
    service.poll("poll-turn")
    post(signed(POLL_V2, service.roster), 409)
    post(read, 404)
    post(signed("offer", QUIC, secrets.token_hex(16)), 400)
    service.poll(POLL_V2)
    post(pending, 404)
    post(read, 404)
    if post(signed("locate", "", session), 200) != {"base": 47989, "pairedTransportV2": True}:
        raise AssertionError("transport-v2 must not imply TURN support")

    # The legacy personal TURN offer must stay on signed bridge SDP.
    turn = TURN_BRIDGE
    session = secrets.token_hex(16)
    offer = signed("offer", turn, session)
    post(offer, 400)
    for poll in [POLL_TURN_V2] + ([POLL_TURN_ICE] if supports_ice else []):
        service.poll(poll)
        session = secrets.token_hex(16)
        offer = signed("offer", turn, session)
        post(offer, 204)
        if service.poll(poll, 200) != offer:
            raise AssertionError("personal TURN offer changed")
        post(signed("answer", answer, session), 400)
        post(signed("answer", ice_answer(), session), 400)
        reply = signed("answer", bridge_answer(turn), session)
        post(reply, 204)
        if post(signed("read", "", session), 200) != reply:
            raise AssertionError("personal TURN bridge answer changed")

    # First pairing is a separate, plain-SDP protocol.
    code = "ABCD2345"
    session = secrets.token_hex(16)
    post(signed("pair-open", f"47989\n{code}\nTest PC"), 204)
    post(signed("pair-offer", code + "\n" + QUIC, session), 400)
    post(signed("pair-offer", code + "\n" + ICE, session), 400)
    post(signed("pair-offer", code + "\n" + RELAY, session), 400)
    post(signed("pair-offer", code + "\n" + SDP + ICE, session), 400)
    post(signed("pair-offer", code + "\n" + SDP + QUIC + "\r\n", session), 400)
    post(signed("pair-offer", code + "\n" + SDP, session), 204)
    post(signed("pair-answer", answer, session), 400)
    post(signed("pair-answer", ice_answer(), session), 400)
    post(signed("pair-answer", SDP, session), 204)
    print("QUIC boundaries, revocation, pairing and personal TURN OK")


def run_case(binary, check, require_current):
    with tempfile.TemporaryDirectory() as temp:
        folder = Path(temp)
        identity(folder, "server")
        with subprocess.Popen([binary, "--https", "127.0.0.1:0", "--cert", folder / "server.pem",
                               "--key", folder / "server.key"], stderr=subprocess.PIPE, text=True) as server:
            try:
                port = int(server.stderr.readline().strip().rsplit(":", 1)[1])
                # Drain the trace pipe throughout the matrix, including on Windows.
                threading.Thread(target=server.stderr.read, daemon=True).start()
                check(Exchange(folder, port), require_current)
            finally:
                server.terminate()


def run(binary, require_current=False):
    # The 25 signed peer combinations and negative cases together exceed
    # the per-source request budget. Keep the production limits intact.
    for check in (peer_matrix, quic_only, boundaries):
        run_case(binary, check, require_current)


class PairedTransportTest(unittest.TestCase):
    def test_packaged_coordinator(self):
        # The self-hosted server job builds this binary before unittest discovery.
        name = "wan-coordinator.exe" if sys.platform == "win32" else "wan-coordinator"
        binary = Path(__file__).resolve().parent / "target" / "release" / name
        if not binary.is_file():
            self.skipTest("build the release coordinator or pass a binary to this script")
        run(binary, require_current=True)


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit("usage: test_paired_transport.py WAN_COORDINATOR [OLD_WAN_COORDINATOR ...]")
    for index, executable in enumerate(sys.argv[1:]):
        print(executable)
        run(executable, require_current=index == 0)
