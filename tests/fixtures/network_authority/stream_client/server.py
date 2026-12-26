"""Loopback peer for the fixed Dawn Linux/AArch64 receive conformance client."""
import argparse
import json
from pathlib import Path
import socket
import socketserver
import struct
import threading
import time

PORT = 38174

class Peer(socketserver.BaseRequestHandler):
    def handle(self):
        conn = self.request
        conn.settimeout(35)
        tag = conn.recv(1)
        if not tag:
            return
        role = tag.decode("ascii")
        self.server.record("open", role, port=self.client_address[1])
        try:
            if tag in (b"P", b"F", b"Z"):
                payload = {b"P": b"abcdefghijkl", b"F": b"fork", b"Z": bytes(range(256)) * 768}[tag]
                if tag == b"Z":
                    # Leave exactly 735 B of the unscaled handshake window, then
                    # finish that window and the one remaining ring byte. A
                    # continuous large send can legitimately hold a sub-MSS tail.
                    conn.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                    start = 0
                    for end in (64800, 65535, 65536):
                        conn.sendall(payload[start:end])
                        start = end
                        time.sleep(.30)
                    conn.sendall(payload[start:])
                else:
                    conn.sendall(payload)
                conn.shutdown(socket.SHUT_WR)
                if conn.recv(1):
                    raise ValueError("unexpected response beyond command")
            elif tag == b"y":
                conn.sendall(b"y")
                conn.recv(1)
            elif tag == b"M":
                shape=struct.Struct("<6Q5q")
                for repeat in range(6):
                    row=bytearray()
                    while len(row)<shape.size:
                        part=conn.recv(shape.size-len(row))
                        if not part:raise ValueError("short timing observation")
                        row.extend(part)
                    hz,*counts=shape.unpack(row)
                    if hz==0:raise ValueError("missing guest counter frequency")
                    self.server.record("control_timings",role,repeat=repeat,hz=hz,
                        ticks=counts[:5],status=counts[5:],
                        operations=["socket","setsockopt_reuseaddr","bind","connect","close"])
            elif tag == b"A":
                size = (3 << 19) + 37
                payload = bytes((i ^ (i >> 8) ^ (i >> 16)) & 255 for i in range(size))
                conn.sendall(payload)
                conn.shutdown(socket.SHUT_WR)
                row = bytearray()
                while len(row) < 12:
                    part = conn.recv(12 - len(row))
                    if not part:
                        raise ValueError("missing receive-growth counters")
                    row.extend(part)
                queued, largest, total = struct.unpack("<III", row)
                if total != size or queued > 1 << 20 or not 0 < largest <= 128 << 10 or conn.recv(1):
                    raise ValueError("invalid receive-growth counters")
                self.server.record("receive_growth", role, maximum_queued=queued, largest_read=largest, bytes=total)
            elif tag == b"I":
                conn.sendall(b"i")
                self.server.record("tcp_info_peer", role, eof=conn.recv(1) == b"")
            elif tag == b"G":
                conn.sendall(b"k")
                try:
                    conn.recv(1)
                except ConnectionResetError:
                    self.server.record("reset_received", "G")
                else:
                    raise ValueError("expected abortive close")
            elif tag == b"R":
                conn.sendall(b"wxyz")
                if conn.recv(1) != b"k":
                    raise ValueError("reset handshake")
                conn.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
            elif tag in (b"W", b"K"):
                self.server.record("last_close", role, eof=conn.recv(1) == b"")
            elif tag == b"N":
                index = conn.recv(1)
                if len(index) != 1 or index[0] >= 32:
                    raise ValueError("socket ordinal")
                with self.server.lock:
                    self.server.live += 1
                    peak = self.server.live
                try:
                    conn.sendall(index)
                    self.server.record("parallel", role, active=peak, index=index[0])
                    conn.recv(1)
                finally:
                    with self.server.lock:
                        self.server.live -= 1
            elif tag in (b"U", b"V", b"X"):
                total = {b"U": 2*1024*1024, b"V": 48*1024, b"X": 8*1024*1024}[tag]
                if tag in (b"U", b"X"):
                    conn.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 8192)
                conn.sendall(b"s")
                time.sleep({b"U": 1.4, b"V": .30, b"X": 15}[tag])
                pos = 0
                pattern = bytes(range(256)) * 257
                while pos < total:
                    chunk = conn.recv(min(65536, total - pos))
                    if not chunk or chunk != pattern[pos % 256:pos % 256 + len(chunk)]:
                        raise ValueError("upload mismatch")
                    pos += len(chunk)
                if tag != b"V":
                    conn.sendall(b"y")
                eof = conn.recv(1) == b""
                self.server.record("upload", role, bytes=pos, eof=eof)
            elif tag in (b"H", b"D", b"Q"):
                if tag == b"D":
                    conn.sendall(b"abc")
                    if conn.recv(1) != b"d":
                        raise ValueError("half-close reply")
                received = bytearray()
                while part := conn.recv(16):
                    received.extend(part)
                    if len(received)>3:
                        raise ValueError("extra bytes after shutdown")
                if received != (b"abc" if tag == b"H" else b""):
                    raise ValueError("incorrect bytes before FIN")
                if tag == b"H":
                    conn.sendall(b"h")
                self.server.record("half_close", role, bytes=len(received), eof=True)
            elif tag == b"E":
                shape=struct.Struct("<qQIIII")
                row=bytearray()
                while len(row)<shape.size:
                    part=conn.recv(shape.size-len(row))
                    if not part:raise ValueError("missing poll observation")
                    row.extend(part)
                rc, cookie, flags, pos, wakes, _=shape.unpack(row)
                self.server.record("poll_observation", "X", returned=rc,
                                   events=flags,cookie=cookie,offset=pos,wakes=wakes)
            elif tag == b"T":
                row = bytearray()
                while len(row)<3:
                    part=conn.recv(3-len(row))
                    if not part:break
                    row.extend(part)
                if len(row)!=3 or row[0]!=1 or row[1] not in b"Y6LGPFRWKIZMNAUVHDQX":
                    raise ValueError("invalid guest result")
                self.server.record("result", chr(row[1]), code=row[2])
            else:
                raise ValueError("unknown command")
        except (OSError, ValueError) as error:
            self.server.record("error", role, detail=type(error).__name__)
        finally:
            self.server.record("close", role)

class DatagramPeer(socketserver.BaseRequestHandler):
    def handle(self):
        packet, endpoint = self.request
        question = bytes.fromhex("710301000001000000000000016104746573740000010001")
        if packet == b"A":
            replies = [bytes(range(256)) * 4 + bytes(range(176)), b"", b"z"]
        elif packet == b"B":
            replies = [b"bcd"]
        elif packet == question:
            answer = bytes.fromhex("c00c00010001000000000004c0000201")
            replies = [question[:2] + bytes.fromhex("81800001000100000000") + question[12:] + answer]
        else:
            return
        for reply in replies:
            endpoint.sendto(reply, self.client_address)
        self.server.record("datagrams", "Y", sizes=[len(reply) for reply in replies])

class Fixture(socketserver.ThreadingTCPServer):
    daemon_threads = True
    allow_reuse_address = True
    request_queue_size = 64
    def server_bind(self):
        if self.small_receive_window:
            self.socket.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 8192)
        super().server_bind()
    def __init__(self, path, small_receive_window=False):
        self.small_receive_window=small_receive_window
        self.path=path
        self.lock=threading.Lock()
        self.live=0
        super().__init__(("127.0.0.1", PORT), Peer)
    def __enter__(self):
        try:
            self.udp = socketserver.UDPServer(self.server_address, DatagramPeer)
        except OSError:
            self.server_close()
            raise
        self.udp.record = self.record
        self.udp_thread = threading.Thread(target=self.udp.serve_forever)
        self.udp_thread.start()
        return super().__enter__()
    def __exit__(self, *args):
        self.udp.shutdown()
        self.udp.server_close()
        self.udp_thread.join()
        return super().__exit__(*args)
    def record(self, event, case, **details):
        row=dict(event=event, case=case, monotonic_ns=time.monotonic_ns(), **details)
        with self.lock, self.path.open("a", encoding="utf-8") as out:
            out.write(json.dumps(row)+"\n")

if __name__ == "__main__":
    parser=argparse.ArgumentParser()
    parser.add_argument("events",type=Path)
    parser.add_argument("--small-receive-window", action="store_true")
    args=parser.parse_args()
    args.events.touch(mode=0o600,exist_ok=False)
    with Fixture(args.events,args.small_receive_window) as fixture:
        fixture.serve_forever()
