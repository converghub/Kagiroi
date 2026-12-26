"""Exercise the guest helper with neutral tempfiles and an in-process Unix socket."""
from concurrent.futures import ThreadPoolExecutor
import base64
import importlib.util
import json
import os
from pathlib import Path
import socket
import struct
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location('owner_file', ROOT / 'libraryOS/common/src/codex_owner_helper.py')
helper = importlib.util.module_from_spec(spec)
spec.loader.exec_module(helper)


def exchange(directory, packet, fixture=False):
    receiver, sender = socket.socketpair()
    with receiver, sender, ThreadPoolExecutor(max_workers=1) as pool:
        receiver.settimeout(3)
        sender.settimeout(3)
        sender.sendall(packet)
        sender.shutdown(socket.SHUT_WR)
        job = pool.submit(helper.serve, receiver, str(directory), 'neutral', fixture)
        job.result(timeout=4)
        receiver.shutdown(socket.SHUT_WR)
        response = bytearray()
        while True:
            chunk = sender.recv(8192)
            if not chunk:
                return bytes(response)
            response.extend(chunk)


class OwnerFile(unittest.TestCase):
    def test_helper_loads_and_compares_proofs_with_minimal_guest_modules(self):
        # Debian's libpython3.11-minimal has _operator built in and omits hmac.py.
        import sys
        with mock.patch.dict(sys.modules, {'hmac': None}):
            isolated = importlib.util.module_from_spec(spec)
            spec.loader.exec_module(isolated)
            self.assertTrue(isolated.compare_digest(bytes(32), bytes(32)))
            self.assertFalse(isolated.compare_digest(bytes(32), bytes(31) + b'x'))

    def test_hidden_namespace_requires_the_exact_launch_proof(self):
        class GuestPeer:
            def __init__(self, pid, supplied):
                self.pid = pid
                self.input = bytearray(supplied)
                self.output = bytearray()
                self.closed = False
            def settimeout(self, _): pass
            def getsockopt(self, *_): return struct.pack('=iii',self.pid,0,0)
            def recv_into(self, dst):
                n=min(len(dst),len(self.input),7);dst[:n]=self.input[:n];del self.input[:n];return n
            def close(self): self.closed=True
            def sendall(self, data): self.output.extend(data)
        proof=b'P'*32;response=b'R'*32
        outsider=GuestPeer(1001,proof);guess=GuestPeer(0,b'X'*32);legitimate=GuestPeer(0,proof)
        listener=mock.Mock();listener.accept.side_effect=[(outsider,None),(guess,None),(legitimate,None)]
        with mock.patch.object(socket, 'SO_PEERCRED', 17, create=True):
            selected=helper.accept_owner(listener,proof,response)
        self.assertIs(selected,legitimate)
        self.assertTrue(outsider.closed and guess.closed)
        self.assertEqual(outsider.output+guess.output,b'')
        self.assertEqual(legitimate.output,response)

    def test_create_reopen_and_existing_root_owned_file_is_preserved(self):
        original = b'neutral-private-data' * 300
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp) / 'private'
            restored = b'R' + len(original).to_bytes(4,'little') + original
            self.assertEqual(exchange(directory,restored),b'K')
            self.assertEqual(exchange(directory,b'S'),len(original).to_bytes(4,'little')+original)
            self.assertEqual(directory.stat().st_mode & 0o777,0o700)
            self.assertEqual((directory/'neutral').stat().st_mode & 0o777,0o600)
            self.assertEqual(exchange(directory, restored), b'K')
            for data in (b"", b"X", b"x" * len(original)):
                with self.assertRaises(ValueError):
                    exchange(directory, b'R' + len(data).to_bytes(4, 'little') + data)
                self.assertTrue((directory/'neutral').read_bytes() == original)

    def test_an_interrupted_restore_never_promotes_a_partial_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp) / 'private'
            self.assertEqual(exchange(d, b'R\0\0\0\0'), b'K')
            leaf = d / 'neutral'
            self.assertFalse(leaf.exists())
            leaf.write_bytes(b'abc')
            leaf.chmod(0o600)
            with self.assertRaises(ValueError):
                exchange(d, b'R\x04\0\0\0abcd')
            self.assertTrue(leaf.read_bytes() == b'abc')
            fresh = Path(tmp) / 'fresh'
            with self.assertRaises(ValueError): exchange(fresh,b'R'+(helper.LIMIT+1).to_bytes(4,'little'))
            with self.assertRaises(EOFError): exchange(fresh,b'R\x04\0\0\0ab')
            self.assertFalse((fresh/'neutral').exists())

    @staticmethod
    def sample(stamp, subject="subject", account="account"):
        def encoded(data):
            return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")

        claims = json.dumps({"iss": "test.invalid", "sub": subject}).encode()
        token = ".".join((encoded(b"{}"), encoded(claims), encoded(os.urandom(32))))
        return json.dumps({
            "auth_mode": "chatgpt", "OPENAI_API_KEY": None, "last_refresh": stamp,
            "tokens": {"id_token": token, "access_token": encoded(os.urandom(2750)),
                       "refresh_token": encoded(os.urandom(80)), "account_id": account},
        }).encode()

    def test_only_newer_credentials_of_the_same_owner_complete_an_update(self):
        before = "2025-03-11T01:00:00.100Z"
        after = "2025-03-11T11:00:00.001Z"
        old = self.sample(before)
        fresh = self.sample(after)
        packet = len(old).to_bytes(4, "little") + old
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp) / "first"
            self.assertEqual(exchange(d, b"R" + packet), b"K")
            self.assertEqual(exchange(d, b"U" + packet), b"N")
            (d / "neutral").write_bytes(fresh)
            updated = exchange(d, b"U" + packet)
            self.assertTrue(updated == len(fresh).to_bytes(4, "little") + fresh)
            reopened = Path(tmp) / "second"
            self.assertEqual(exchange(reopened, b"R" + updated), b"K")
            self.assertTrue((reopened / "neutral").read_bytes() == fresh)
            self.assertEqual(exchange(reopened, b"U" + updated), b"N")
            missing = json.loads(fresh)
            del missing["tokens"]["refresh_token"]
            for invalid in (b"{", b"{}", b"[]", json.dumps(missing).encode(), fresh[:-1],
                            self.sample(after, "different"), self.sample(after, account="other"),
                            self.sample(before), self.sample("2024-03-11T11:00:00Z"),
                            self.sample("invalid"), fresh.replace(b'{"auth_mode"', b'{"auth_mode":1,"auth_mode"')):
                (d / "neutral").write_bytes(invalid)
                with self.assertRaises(ValueError):
                    exchange(d, b"U" + packet)
            self.assertTrue((reopened / "neutral").read_bytes() == fresh)
            with self.assertRaises(ValueError):
                exchange(d, b"U" + packet, fixture=True)

    def test_permissive_symlink_and_hardlink_inputs_are_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            d=Path(tmp)/'private';d.mkdir(mode=0o700)
            leaf=d/'neutral'; original=Path(tmp)/'other-fixture';original.write_bytes(b'other');original.chmod(0o600)
            leaf.symlink_to(original)
            with self.assertRaises(OSError): exchange(d,b'S')
            leaf.unlink();os.link(original,leaf)
            with self.assertRaises(ValueError): exchange(d,b'S')
            leaf.unlink();leaf.write_bytes(b'file');leaf.chmod(0o644)
            with self.assertRaises(PermissionError): exchange(d,b'S')
            leaf.chmod(0o600); d.chmod(0o755)
            with self.assertRaises(PermissionError): exchange(d,b'S')
            self.assertEqual(original.read_bytes(),b'other')

if __name__=='__main__':
    unittest.main()
