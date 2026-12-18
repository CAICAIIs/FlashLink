# SPDX-License-Identifier: GPL-3.0-only
"""Local HTTPS matrix for legacy, SDP negotiation and experimental paired QUIC peers."""
import base64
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


class Exchange:
    def __init__(self, folder, port):
        self.host = identity(folder, "host")
        self.client = identity(folder, "client")
        self.roster = "47989\n" + self.client[0]
        self.tls = ssl.create_default_context(cafile=str(folder / "server.pem"))
        self.port = port
        self.now = int(time.time())
        self.poll_times = itertools.count()

    def signed(self, op, data, session="", offset=0):
        signer = self.host if not session or op in ("answer", "pair-answer") else self.client
        peer = self.client[0] if session else ""
        stamp = self.now + offset
        body = f"FlashLink-WAN/2\n{op}\n{self.host[0]}\n{peer}\n{session}\n{stamp}\n{digest(data)}"
        sig = subprocess.check_output(["openssl", "dgst", "-sha256", "-sign", signer[2]], input=body.encode())
        return dict(op=op, host=self.host[0], client=peer, session=session, time=stamp, data=data,
                    cert=signer[1], sig=base64.b64encode(sig).decode())

    def request(self, method, path, expected, message=None):
        conn = http.client.HTTPSConnection("127.0.0.1", self.port, context=self.tls, timeout=5)
        try:
            body = json.dumps(message) if message else None
            conn.request(method, path, body, {"Content-Type": "application/json"})
            res = conn.getresponse()
            if res.status not in expected:
                raise AssertionError((message["op"] if message else path, res.status, expected))
            if res.status == 200:
                reply = json.loads(res.read())
                if not isinstance(reply, dict):
                    raise AssertionError("unexpected coordinator response")
                return reply
        finally:
            conn.close()

    def post(self, message, expected):
        return self.request("POST", "/v2/exchange", (expected,), message)

    def poll(self, op, expected=204, revoke=False):
        # Poll timestamps must increase, even for several changes in the same second.
        roster = "47989" if revoke else self.roster
        return self.post(self.signed(op, roster, offset=next(self.poll_times)), expected)

    def supports_v2(self):
        caps = self.request("GET", "/v2/capabilities", (200, 404))
        if caps is None:  # v1.2.0
            return False
        features = caps["capabilities"]
        if caps["protocol"] != 2 or not isinstance(features, list) or "paired-transport-v1" not in features:
            raise AssertionError("unexpected coordinator capabilities")
        return "paired-transport-v2" in features


def exercise(service, require_v2):
    supports_v2 = service.supports_v2()
    if require_v2 and not supports_v2:
        raise AssertionError("built coordinator lacks paired-transport-v2")
    signed, post = service.signed, service.post
    for client, host in itertools.product(("legacy", "2A", "2B"), repeat=2):
        registered = host == "2B" and supports_v2
        poll = POLL_TURN_V2 if registered else "poll-turn"
        service.poll(poll)
        session = secrets.token_hex(16)
        location = post(signed("locate", "", session), 200)
        if location["base"] != 47989 or not location["clientTurnSupported"]:
            raise AssertionError("paired discovery or personal TURN support changed")
        if location.get("pairedTransportV2", False) is not registered:
            raise AssertionError("locate does not match signed host registration")
        if client == "2B" and supports_v2 and location.get("pairedTransportV2"):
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
            tampered = answer.replace("direct", "relay") if offer == QUIC else answer.replace(
                "selected=bridge-v1", "selected=quic-v2")
            post(dict(reply, data=tampered), 401)
            post(dict(reply, session=secrets.token_hex(16)), 401)
            post(dict(reply, cert=service.client[1]), 401)
        post(reply, 204)
        read = signed("read", "", session)
        if post(read, 200) != reply:
            raise AssertionError("coordinator changed the signed answer")
        print(f"client={client} host={host} signed {'QUIC descriptor' if offer == QUIC else 'SDP'} OK")
    # The final room uses the most capable client and host on this server.
    service.poll(poll, revoke=True)
    post(signed("locate", "", session), 404)
    post(request, 404)
    post(read, 404)
    service.poll(poll)
    post(request, 404)
    post(reply, 404)
    post(read, 404)
    if supports_v2:
        quic_boundaries(service)
    else:
        post(signed("offer", QUIC, secrets.token_hex(16)), 400)


def quic_boundaries(service):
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

    # Forced personal TURN stays on signed bridge SDP, even with two capable peers.
    turn = BRIDGE + "a=x-flashlink-client-turn:1\r\na=candidate:1 1 UDP 1 127.0.0.1 45000 typ relay\r\n"
    session = secrets.token_hex(16)
    offer = signed("offer", turn, session)
    post(offer, 400)
    service.poll(POLL_TURN_V2)
    post(offer, 204)
    if service.poll(POLL_TURN_V2, 200) != offer:
        raise AssertionError("personal TURN offer changed")
    post(signed("answer", answer, session), 400)
    reply = signed("answer", bridge_answer(turn), session)
    post(reply, 204)
    if post(signed("read", "", session), 200) != reply:
        raise AssertionError("personal TURN bridge answer changed")

    # First pairing is a separate, plain-SDP protocol.
    code = "ABCD2345"
    session = secrets.token_hex(16)
    post(signed("pair-open", f"47989\n{code}\nTest PC"), 204)
    post(signed("pair-offer", code + "\n" + QUIC, session), 400)
    post(signed("pair-offer", code + "\n" + SDP + QUIC + "\r\n", session), 400)
    post(signed("pair-offer", code + "\n" + SDP, session), 204)
    post(signed("pair-answer", answer, session), 400)
    post(signed("pair-answer", SDP, session), 204)
    print("QUIC boundaries, revocation, pairing and personal TURN OK")


def run(binary, require_v2=False):
    with tempfile.TemporaryDirectory() as temp:
        folder = Path(temp)
        identity(folder, "server")
        with subprocess.Popen([binary, "--https", "127.0.0.1:0", "--cert", folder / "server.pem",
                               "--key", folder / "server.key"], stderr=subprocess.PIPE, text=True) as server:
            try:
                port = int(server.stderr.readline().strip().rsplit(":", 1)[1])
                # Drain the trace pipe throughout the matrix, including on Windows.
                threading.Thread(target=server.stderr.read, daemon=True).start()
                exercise(Exchange(folder, port), require_v2)
            finally:
                server.terminate()


class PairedTransportTest(unittest.TestCase):
    def test_packaged_coordinator(self):
        # The self-hosted server job builds this binary before unittest discovery.
        name = "wan-coordinator.exe" if sys.platform == "win32" else "wan-coordinator"
        binary = Path(__file__).resolve().parent / "target" / "release" / name
        if not binary.is_file():
            self.skipTest("build the release coordinator or pass a binary to this script")
        run(binary, require_v2=True)


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit("usage: test_paired_transport.py WAN_COORDINATOR [OLD_WAN_COORDINATOR ...]")
    for executable in sys.argv[1:]:
        print(executable)
        run(executable)
