# SPDX-License-Identifier: GPL-3.0-only
"""Exercise the v2 wire format against a local coordinator binary, including v1.2.0."""
import base64
import hashlib
import http.client
import itertools
import json
from pathlib import Path
import secrets
import ssl
import subprocess
import sys
import tempfile
import time
import unittest

SDP = "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n"
ATTR = "a=x-flashlink-transport:1 "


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


def exercise(folder, port):
    host, client = identity(folder, "host"), identity(folder, "client")
    tls = ssl.create_default_context(cafile=str(folder / "server.pem"))
    now = int(time.time())

    def signed(op, data, session="", offset=0):
        signer = host if op in ("poll-turn", "answer") else client
        peer = client[0] if session else ""
        stamp = now + offset
        body = f"FlashLink-WAN/2\n{op}\n{host[0]}\n{peer}\n{session}\n{stamp}\n{digest(data)}"
        sig = subprocess.check_output(["openssl", "dgst", "-sha256", "-sign", signer[2]], input=body.encode())
        return dict(op=op, host=host[0], client=peer, session=session, time=stamp, data=data,
                    cert=signer[1], sig=base64.b64encode(sig).decode())

    def post(message, expected):
        conn = http.client.HTTPSConnection("127.0.0.1", port, context=tls, timeout=5)
        try:
            conn.request("POST", "/v2/exchange", json.dumps(message), {"Content-Type": "application/json"})
            res = conn.getresponse()
            if res.status != expected:
                raise AssertionError((message["op"], res.status, expected))
            if expected == 200:
                return json.loads(res.read())
        finally:
            conn.close()

    roster = "47989\n" + client[0]
    post(signed("poll-turn", roster), 204)
    for i, (new_client, new_host) in enumerate(itertools.product([False, True], repeat=2), 1):
        session = secrets.token_hex(16)
        location = post(signed("locate", "", session), 200)
        if location["base"] != 47989 or not location["clientTurnSupported"]:
            raise AssertionError("paired discovery or personal TURN support changed")
        offer = SDP.replace("m=", ATTR + "offer bridge-v1\r\nm=") if new_client else SDP
        answer = SDP
        if new_client and new_host:
            choice = "answer bridge-v1 selected=bridge-v1 offer-sha256=" + digest(offer)
            answer = SDP.replace("m=", ATTR + choice + "\r\nm=")
        request = signed("offer", offer, session)
        reply = signed("answer", answer, session)
        if new_client:
            post(dict(request, data=SDP), 401)
            post(signed("offer", offer, session, offset=-120), 401)
        post(request, 204)
        if post(signed("poll-turn", roster, offset=i), 200) != request:
            raise AssertionError("coordinator changed the signed offer")
        if answer != SDP:
            post(dict(reply, data=SDP), 401)
            post(dict(reply, data=answer.replace("selected=bridge-v1", "selected=quic-v2")), 401)
            post(dict(reply, session=secrets.token_hex(16)), 401)
            post(dict(reply, cert=client[1]), 401)
        post(reply, 204)
        read = signed("read", "", session)
        if post(read, 200) != reply:
            raise AssertionError("coordinator changed the signed answer")
        print(f"new_client={new_client} new_host={new_host} signed round trip OK")
    post(signed("poll-turn", "47989", offset=5), 204)
    post(read, 404)
    post(signed("poll-turn", roster, offset=6), 204)
    post(read, 404)


def run(binary):
    with tempfile.TemporaryDirectory() as temp:
        folder = Path(temp)
        identity(folder, "server")
        with subprocess.Popen([binary, "--https", "127.0.0.1:0", "--cert", folder / "server.pem",
                               "--key", folder / "server.key"], stderr=subprocess.PIPE, text=True) as server:
            try:
                port = int(server.stderr.readline().strip().rsplit(":", 1)[1])
                exercise(folder, port)
            finally:
                server.terminate()


class PairedTransportTest(unittest.TestCase):
    def test_packaged_coordinator(self):
        # The self-hosted server job builds this binary before unittest discovery.
        name = "wan-coordinator.exe" if sys.platform == "win32" else "wan-coordinator"
        binary = Path(__file__).resolve().parent / "target" / "release" / name
        if not binary.is_file():
            self.skipTest("build the release coordinator or pass a binary to this script")
        run(binary)


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit("usage: test_paired_transport.py WAN_COORDINATOR [OLD_WAN_COORDINATOR ...]")
    for executable in sys.argv[1:]:
        print(executable)
        run(executable)
