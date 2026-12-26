import asyncio
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import unittest
import urllib.parse

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from kagiroi_dawn_login_browser import CLIENT, official_link, qemu_channel
from kagiroi_dawn_callback import CallbackRelay, PREFACE


class CallbackTests(unittest.TestCase):
    def test_official_origin_pkce_and_redirect(self):
        parts = dict(client_id=CLIENT, response_type="code", code_challenge="a"*43,
                     code_challenge_method="S256", state="b"*43,
                     redirect_uri="http://localhost:1455/auth/callback")
        base = "https://auth.openai.com/oauth/authorize?"
        valid = (base + urllib.parse.urlencode(parts)).encode()
        self.assertIs(official_link(valid), valid)
        for bad in [valid.replace(b"auth.openai.com",b"example.test"), valid + b"&state=duplicate",
                    valid.replace(b"1455",b"1457"), valid.replace(b"S256",b"plain"),
                    valid.replace(b"client_id=",b"absent="), valid + b"\r\n",
                    valid.replace(b"https",b"http")]:
            self.assertIsNone(official_link(bad))

    if sys.platform == "darwin":
        def test_nc_stdio_must_reach_the_listed_emulator(self):
            with tempfile.TemporaryDirectory(dir="/tmp") as folder:
                endpoint = str(Path(folder) / "relay.sock")
                with socket.socket(socket.AF_UNIX) as unix, socket.socket() as listener, socket.socket() as vm:
                    unix.bind(endpoint)
                    unix.listen()
                    listener.bind(("127.0.0.1", 0))
                    listener.listen()
                    vm.connect(listener.getsockname())
                    pipe, _ = listener.accept()
                    with pipe:
                        nc = subprocess.Popen(["/usr/bin/nc", "-U", endpoint], stdin=pipe, stdout=pipe,
                                              stderr=subprocess.DEVNULL, start_new_session=True)
                    try:
                        conn, _ = unix.accept()
                        with conn:
                            peer = conn.getsockopt(0, 2)
                            self.assertTrue(qemu_channel(peer,os.getpid()))
                            self.assertFalse(qemu_channel(peer,os.getppid()))
                            # The peer itself must be the netcat helper.
                            self.assertFalse(qemu_channel(os.getpid(),os.getppid()))
                    finally:
                        nc.terminate()
                        nc.wait(timeout=5)


class StreamTests(unittest.IsolatedAsyncioTestCase):
    async def test_preconnect_fragmentation_and_request_half_close(self):
        relay = CallbackRelay()
        relay.trusted_peer = lambda _: True
        async with await asyncio.start_server(relay.reverse,"127.0.0.1",0) as server:
            back, guest = await asyncio.open_connection(*server.sockets[0].getsockname())
            async with await asyncio.start_server(relay.browser,"127.0.0.1",0) as front:
                idle_reader, idle = await asyncio.open_connection(*front.sockets[0].getsockname())
                browser, host = await asyncio.open_connection(*front.sockets[0].getsockname())
                try:
                    req=b"GET /fixture HTTP/1.0\r\n\r\n"
                    body=b"x"*4096
                    for part in (req[:1],req[1:]):
                        host.write(part)
                        await host.drain()
                    host.write_eof()
                    self.assertEqual(await asyncio.wait_for(back.readexactly(len(PREFACE+req)),2),PREFACE+req)
                    for i in range(0,len(body),121):
                        guest.write(body[i:i+121])
                        await guest.drain()
                    guest.write_eof()
                    self.assertEqual(await asyncio.wait_for(browser.read(),2),body)
                finally:
                    for writer in (guest,host,idle):
                        writer.close()
                        await writer.wait_closed()


if __name__ == "__main__":
    unittest.main()
