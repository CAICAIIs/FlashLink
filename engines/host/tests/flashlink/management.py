# SPDX-License-Identifier: GPL-3.0-only
"""Exercise real loopback TLS endpoints in a CI host built with FLASHLINK_MANAGEMENT_TEST."""

import base64
from contextlib import closing, ExitStack
from http.client import HTTPConnection, HTTPSConnection
import json
import os
from pathlib import Path
import secrets
import socket
import ssl
import subprocess
import sys
import tempfile
import time
from xml.etree import ElementTree


LOOPBACK = "127.0.0.1"
CLIENTS = "/api/clients/list"
EXTRA_DEVICES = [f"fixture-{i}" for i in range(15)]


def check(condition, message):
    if not condition:
        raise AssertionError(message)


def choose_port():
    for _ in range(50):
        base = 20000 + secrets.randbelow(20000)
        with ExitStack() as stack:
            try:
                for offset in (-5, 0, 1):
                    sock = stack.enter_context(socket.socket())
                    sock.bind((LOOPBACK, base + offset))
                return base
            except OSError:
                continue
    raise RuntimeError("Could not reserve three loopback ports")


def identity(root, name, algorithm="rsa:2048"):
    config = root / "request.cnf"
    config.write_text(f"""[req]
prompt=no
distinguished_name=dn
x509_extensions=extensions
[dn]
CN={name}
[extensions]
basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature,keyEncipherment
extendedKeyUsage=clientAuth,serverAuth
subjectAltName=IP:{LOOPBACK}
""", encoding="ascii")
    options = ["-pkeyopt", "ec_paramgen_curve:prime256v1"] if algorithm == "ec" else []
    subprocess.run([os.environ.get("OPENSSL_EXE", "openssl"), "req", "-x509", "-newkey",
                    algorithm, *options, "-sha256", "-nodes", "-days", "1", "-config", config.name,
                    "-keyout", name + ".key", "-out", name + ".pem"],
                   cwd=root, check=True, timeout=20, stderr=subprocess.PIPE)
    return (root / (name + ".pem")).read_text(encoding="ascii")


def exercise(root, base, authorization, proc):
    def tls(client=None):
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        context.load_verify_locations(cafile=str(root / "host.pem"))
        if client:
            context.load_cert_chain(root / (client + ".pem"), root / (client + ".key"))
        return context

    management = tls()

    def api(path, method="GET", body=None, status=200, **headers):
        headers.setdefault("Authorization", authorization)
        headers.setdefault("Content-Type", "application/json")
        data = None if body is None else json.dumps(body).encode()
        with closing(HTTPSConnection(LOOPBACK, base + 1, context=management, timeout=5)) as conn:
            conn.request(method, path, data, headers=headers)
            response = conn.getresponse()
            check(response.status == status, f"{method} {path} returned {response.status}, expected {status}")
            if status == 200:
                return json.loads(response.read())

    # Management and the GameStream listener start concurrently. Wait for the
    # persisted device list to be loaded before testing its TLS authorization.
    deadline = time.monotonic() + 15
    while True:
        check(proc.poll() is None, f"Native host exited with {proc.returncode}")
        try:
            state = api(CLIENTS)
            if len(state["named_certs"]) == 3 + len(EXTRA_DEVICES):
                break
        except ConnectionRefusedError:
            pass
        check(time.monotonic() < deadline, "Host management did not load paired devices")
        time.sleep(.05)

    check(state["secure_desktop"] is False and "process_id" not in state, "Unexpected service identity")
    check(state["active_sessions"] == [], "Unexpected active sessions")
    api(CLIENTS, status=401, Authorization="Basic dGVzdDp3cm9uZw==")
    api(CLIENTS, status=403, Origin="https://localhost")
    api(CLIENTS, status=403, Referer="https://localhost/")
    api("/api/clients/unpair", "POST", {"uuid": "a"}, 400, **{"Content-Type": "text/plain"})
    api("/", status=404)
    api("/api/pin", "POST", {"pairing_id": "invalid", "pin": "1234", "name": "phone"}, 400)
    api("/api/flashlink/displays", "POST", {"session": 42}, 400 if os.name == "nt" else 501)

    # A real getservercert request remains pending until a local operator cancels it.
    client = (root / "tablet.pem").read_bytes().hex()
    with closing(HTTPConnection(LOOPBACK, base, timeout=5)) as pair:
        pair.request("GET", "/pair?uniqueid=fixture&phrase=getservercert&devicename=tablet"
                     f"&clientcert={client}&salt={secrets.token_hex(16)}")
        deadline = time.monotonic() + 5
        while not (pending := api("/api/pin")["pairings"]):
            check(time.monotonic() < deadline, "Pending pairing was not visible")
            time.sleep(.025)
        check(len(pending) == 1 and pending[0]["address"] == LOOPBACK, "Incorrect pending peer")
        check(api("/api/pin", "DELETE", {"pairing_id": pending[0]["id"]})["status"], "Cancellation failed")
        result = ElementTree.fromstring(pair.getresponse().read())
        check(result.findtext("paired") == "0" and api("/api/pin")["pairings"] == [], "Pairing not cleared")

    def applist(context, expected):
        # GameStream reports authorization through the XML status attribute.
        with closing(HTTPSConnection(LOOPBACK, base - 5, context=context, timeout=5)) as conn:
            conn.request("GET", "/applist")
            root_node = ElementTree.fromstring(conn.getresponse().read())
            check(int(root_node.get("status_code")) == expected, "Unexpected client authorization")

    def set_enabled(uuid, enabled):
        result = api("/api/clients/update", "POST", {"uuid": uuid, "enabled": enabled})
        check(result["status"], f"Could not update {uuid} to enabled={enabled}")

    tablet, phone = tls("tablet"), tls("phone")
    applist(tablet, 401)  # Duplicate identity, including an alternate PEM line ending.
    # Either position of a disabled duplicate must still make the identity ambiguous.
    for uuid in ("a", "b"):
        set_enabled(uuid, False)
        applist(tablet, 401)
        set_enabled(uuid, True)
    applist(phone, 200)
    check(api("/api/clients/unpair", "POST", {"uuid": "a"})["status"], "Unpair failed")
    remaining = api(CLIENTS)["named_certs"]
    check([d["uuid"] for d in remaining] == ["c", *EXTRA_DEVICES], "Removed the wrong identities")
    applist(tablet, 401)

    def measure(device_count):
        samples = []
        for _ in range(30):
            start = time.perf_counter()
            applist(phone, 200)
            samples.append((time.perf_counter() - start) * 1000)
        samples.sort()
        print(f"Fresh loopback mTLS + /applist, devices={device_count}, n=30, "
              f"median={(samples[14]+samples[15])/2:.2f} ms, p95={samples[28]:.2f} ms")

    # Reuse the same peer and process. Isolate the cost of scanning a populated
    # pairing store by keeping the authenticating device first in both lists.
    measure(1 + len(EXTRA_DEVICES))
    for key in EXTRA_DEVICES:
        check(api("/api/clients/unpair", "POST", {"uuid": key})["status"], "Fixture cleanup failed")
    measure(1)
    set_enabled("c", False)
    applist(phone, 401)
    set_enabled("c", True)
    applist(phone, 200)
    set_enabled("c", False)
    applist(phone, 401)
    saved = json.loads((root / "state.json").read_text(encoding="utf-8"))["root"]["named_devices"]
    check(len(saved) == 1 and saved[0]["uuid"] == "c" and str(saved[0]["enabled"]).lower() == "false",
          "Revocation was not persisted")


def run(exe, root):
    base = choose_port()
    identity(root, "host")
    tablet, phone = identity(root, "tablet"), identity(root, "phone")
    devices = [{"name": "same name", "uuid": key, "cert": cert, "enabled": True}
               for key, cert in (("a", tablet), ("b", tablet.replace("\n", "\r\n")), ("c", phone))]
    for name in EXTRA_DEVICES:
        devices.append({"name": name, "uuid": name, "cert": identity(root, name, "ec"), "enabled": True})
    state = {"root": {"uniqueid": "local-test", "named_devices": devices}}
    (root / "state.json").write_text(json.dumps(state), encoding="utf-8")
    config = root / "host.conf"
    config.write_text(f"""port = {base}
address_family = ipv4
bind_address = {LOOPBACK}
log_path = {root / "host.log"}
credentials_file = {root / "auth.json"}
file_state = {root / "state.json"}
cert = {root / "host.pem"}
pkey = {root / "host.key"}
""", encoding="utf-8")
    env = dict(os.environ, HOME=str(root), FLASHLINK_ENGINE_STATE_DIR=str(root))
    password = secrets.token_hex(16)
    authorization = "Basic " + base64.b64encode(f"test:{password}".encode()).decode()
    subprocess.run([exe, config, "--creds", "test", password], env=env, cwd=root, timeout=20, check=True)
    with subprocess.Popen([exe, config, "--test-local-management"], env=env, cwd=root,
                          stdin=subprocess.PIPE) as proc:
        try:
            exercise(root, base, authorization, proc)
        finally:
            proc.stdin.close()
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                raise
        check(proc.returncode == 0, f"Native host shutdown failed with {proc.returncode}")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        run(Path(sys.argv[1]).resolve(), Path(tmp))
