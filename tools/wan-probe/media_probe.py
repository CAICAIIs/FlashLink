# SPDX-License-Identifier: GPL-3.0-only
"""Optional in-memory media workload for test_windows_quic.py. No capture or playback."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from fractions import Fraction
import random
import select
import socket
import struct
import time

import av

VIDEO, CONTROL, AUDIO = 9, 10, 11
RATES = {VIDEO: 60, CONTROL: 100, AUDIO: 50}
HEADER = struct.Struct("!II")  # Frame index and fragment index within this UDP route.
CHUNK = 1024 - HEADER.size


def encode(seconds):
    # Scroll seeded tiles and chroma stripes in opposite directions.
    rng = random.Random(42)
    video = av.CodecContext.create("libx264", "w")
    video.width, video.height, video.pix_fmt = 1280, 720, "yuv420p"
    video.time_base, video.framerate = Fraction(1, 60), Fraction(60)
    video.gop_size, video.thread_count, video.bit_rate = 60, 1, 6_000_000
    video.options = {"preset": "ultrafast", "tune": "zerolatency", "maxrate": "6M", "bufsize": "1000k"}
    y = b"".join(b"".join(bytes([v]) * 8 for v in rng.randbytes(160)) * 8 for _ in range(90))
    uv = rng.randbytes(640) * 360
    for i in range(seconds * RATES[VIDEO]):
        frame = av.VideoFrame(1280, 720, "yuv420p")
        frame.pts = i
        for plane, data, shift in zip(frame.planes, (y, uv, uv), (5 * i, 5 * i, -5 * i)):
            plane.update(data[shift:] + data[:shift])
        packet, = video.encode(frame)
        yield VIDEO, i, bytes(packet), packet.is_keyframe

    audio = av.CodecContext.create("libopus", "w")
    audio.sample_rate, audio.layout, audio.format = 48000, "stereo", "s16"
    audio.time_base, audio.bit_rate = Fraction(1, 48000), 128_000
    for i in range(seconds * RATES[AUDIO]):
        frame = av.AudioFrame(format="s16", layout="stereo", samples=960)
        frame.sample_rate, frame.pts = 48000, i * 960
        frame.planes[0].update(rng.randbytes(3840))
        packet, = audio.encode(frame)
        yield AUDIO, i, bytes(packet), False
    for i in range(seconds * RATES[CONTROL]):
        yield CONTROL, i, rng.randbytes(80 - HEADER.size), False


def p95(samples):
    return sorted(samples)[(95 * len(samples) - 1) // 100] // 1000 if samples else ""


class MediaProbe:
    columns = ("media_seconds", "h264_bytes", "opus_bytes", "video_packets_sent", "video_packets_back",
               "complete_frames", "decoded_frames", "decoded_opus", "loaded_controls",
               "frame_p95_us", "opus_p95_us", "loaded_control_p95_us", "send_late_p95_us")

    def __init__(self, seconds):
        self.seconds = seconds
        self.incomplete = False
        self.events = []
        self.sizes = {route: 0 for route in RATES}
        for route, i, data, keyframe in encode(seconds):
            self.sizes[route] += len(data)
            parts = [HEADER.pack(i, j // CHUNK) + data[j:j + CHUNK] for j in range(0, len(data), CHUNK)]
            self.events.append((i * 10**9 // RATES[route], route, i, parts, keyframe))
        self.events.sort()
        self.total = sum(len(parts) for _, _, _, parts, _ in self.events)

    def run(self, base):
        sent, received = {}, {}
        with ExitStack() as stack:
            sockets = {}
            for route in RATES:
                sock = stack.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
                sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 1024 * 1024)
                sock.connect(("127.0.0.1", base + route))
                sockets[route] = sock
            routes = {sock: route for route, sock in sockets.items()}

            def transmit():
                for offset, route, i, parts, _ in self.events:
                    delay = start + offset - time.perf_counter_ns()
                    if delay > 0:
                        time.sleep(delay / 10**9)
                    sent[route, i] = time.perf_counter_ns()
                    for part in parts:
                        sockets[route].sendall(part)

            with ThreadPoolExecutor(max_workers=1) as pool:
                start = time.perf_counter_ns()
                task = pool.submit(transmit)
                deadline = start + (self.seconds + 2) * 10**9
                while len(received) < self.total:
                    left = deadline - time.perf_counter_ns()
                    if left <= 0:
                        break
                    for sock in select.select(list(routes), [], [], left / 10**9)[0]:
                        data = sock.recv(1025)
                        now = time.perf_counter_ns()
                        received.setdefault((routes[sock], *HEADER.unpack_from(data)), (now, data))
                task.result()
        return self._decode(start, sent, received)

    def _decode(self, start, sent, received):
        # Decode in source order, using only echoed fragments. After a gap skip
        # dependent frames until the next independently decodable keyframe.
        audio = av.CodecContext.create("opus", "r")
        audio.layout, audio.sample_rate = "stereo", 48000
        video = None
        complete = {route: [] for route in RATES}
        late = []
        decoded = video_sent = video_back = 0
        for offset, route, i, parts, keyframe in self.events:
            late.append(sent[route, i] - start - offset)
            replies = [received.pop((route, i, j), None) for j in range(len(parts))]
            if route == VIDEO:
                video_sent += len(parts)
                video_back += sum(reply is not None for reply in replies)
            if any(reply and reply[1] != part for reply, part in zip(replies, parts)):
                raise AssertionError("corrupt media payload")
            if None in replies:
                if route == VIDEO:
                    video = None
                self.incomplete = True
                continue
            complete[route].append(max(t for t, _ in replies) - sent[route, i])
            payload = b"".join(data[HEADER.size:] for _, data in replies)
            if route == VIDEO:
                if keyframe:
                    video = av.CodecContext.create("h264", "r")
                    video.thread_count = 1
                if video is not None:
                    frame, = video.decode(av.Packet(payload))
                    if (frame.width, frame.height) != (1280, 720) or frame.is_corrupt:
                        raise AssertionError("invalid decoded H.264")
                    decoded += 1
            elif route == AUDIO:
                frame, = audio.decode(av.Packet(payload))
                if frame.samples != 960 or frame.sample_rate != 48000 or frame.is_corrupt:
                    raise AssertionError("invalid decoded Opus")
        if received:
            raise AssertionError("unexpected fragment or route")
        return [self.seconds, self.sizes[VIDEO], self.sizes[AUDIO], video_sent, video_back,
                len(complete[VIDEO]), decoded, len(complete[AUDIO]), len(complete[CONTROL]),
                p95(complete[VIDEO]), p95(complete[AUDIO]), p95(complete[CONTROL]), p95(late)]
