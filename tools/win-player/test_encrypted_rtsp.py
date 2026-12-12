"""Verify a built Windows player's encrypted RTSP handshake (requires cryptography)."""
import json
from pathlib import Path
from queue import Queue
import re
import socket
import struct
import subprocess
import sys
from threading import Thread

from cryptography.hazmat.primitives.ciphers.aead import AESGCM


def read_exact(stream, size):
    data = stream.read(size)
    if len(data) != size:
        raise EOFError("Player closed an incomplete RTSP record")
    return data


def handle_request(connection, cipher, sequence, method):
    with connection.makefile("rb") as stream:
        length, number = struct.unpack("!II", read_exact(stream, 8))
        assert length >> 31 and number == sequence
        tag = read_exact(stream, 16)
        ciphertext = read_exact(stream, length & 0x7fffffff)
    nonce = struct.pack("<I", sequence) + bytes(6)
    request = cipher.decrypt(nonce + b"CR", ciphertext + tag, None)
    assert request.split(b" ", 1)[0] == method
    cseq = re.search(rb"CSeq: (\d+)", request).group(1)
    sdp = b"v=0\r\na=rtpmap:96 H264/90000\r\n" if method == b"DESCRIBE" else b""
    response = (b"RTSP/1.0 200 OK\r\nCSeq: " + cseq + b"\r\nSession: loopback\r\n"
                b"Content-Length: " + str(len(sdp)).encode() + b"\r\n\r\n" + sdp)
    sealed = cipher.encrypt(nonce + b"HR", response, None)
    connection.sendall(struct.pack("!II", 0x80000000 | len(response), sequence)
                       + sealed[-16:] + sealed[:-16])


def check_handshake(player_exe, *, host_port=0, client_port=None):
    key = AESGCM.generate_key(bit_length=128)
    cipher = AESGCM(key)
    methods = b"OPTIONS DESCRIBE SETUP SETUP SETUP ANNOUNCE PLAY".split()
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", host_port))
        listener.listen()
        listener.settimeout(15)
        # Use different advertised and local ports just like the WAN bridge.
        port = listener.getsockname()[1]
        advertised = port if client_port is not None else port - 100
        offset = client_port - port if client_port is not None else 100
        config = {"address": "127.0.0.1", "rtsp_url": f"rtspenc://127.0.0.1:{advertised}",
                  "port_offset": offset, "aes_key_hex": key.hex()}
        with subprocess.Popen([player_exe], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as player:
            events = Queue()

            def read_events():
                for line in player.stdout:
                    events.put(json.loads(line))
                events.put(None)

            Thread(target=read_events, daemon=True).start()
            try:
                player.stdin.write(json.dumps(config).encode() + b"\n")
                player.stdin.close()
                for sequence, method in enumerate(methods, start=1):
                    connection, _ = listener.accept()
                    with connection:
                        connection.settimeout(5)
                        handle_request(connection, cipher, sequence, method)
                # The next stage confirms that the player accepted the encrypted PLAY reply.
                while (event := events.get(timeout=5)) is not None:
                    if event.get("message", "").endswith("control stream initialization"):
                        return
                raise AssertionError("Player exited before completing RTSP")
            finally:
                if player.poll() is None:
                    player.terminate()
                player.wait(timeout=10)


if __name__ == "__main__":
    check_handshake(Path(sys.argv[1]).resolve())
    print("Encrypted RTSP handshake passed")
