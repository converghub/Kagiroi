"""Cold-load the same number of concurrent Wasm requests as the standard guest roster."""

from concurrent.futures import ThreadPoolExecutor
from http.client import HTTPConnection
from pathlib import Path
from subprocess import DEVNULL, PIPE, Popen, run
from tempfile import TemporaryDirectory
import gzip
import os
import sys
from urllib.error import HTTPError
from urllib.request import Request, urlopen

server = Path(__file__).resolve().parents[3] / "scripts/serve_dawn_web.py"
# This host gate exercises both sides of the range-delivery contract.
run([sys.executable, "-I", "-S", str(server.with_name("test_dawn_archive.py"))], check=True)
run(["node", "--test", str(Path(__file__).with_name("demand.test.mjs"))], check=True)

with TemporaryDirectory() as tmp:
    root = Path(tmp)
    (root / "index.html").write_text("Kagiroi")
    sample = b"\0asm\x01\0\0\0"
    (root / "sample.wasm").write_bytes(sample)
    generation = root / ("a" * 64)
    generation.mkdir()
    (generation / "sample.wasm").write_bytes(sample)
    with Popen(
        [sys.executable, "-I", "-S", str(server), "--port", "0", "--directory", tmp],
        stdout=PIPE,
        stderr=DEVNULL,
        text=True,
    ) as child:
        try:
            url = child.stdout.readline().strip()
            assert url.startswith("http://127.0.0.1:")
            with urlopen(url) as response:
                assert response.headers["Cache-Control"] == "no-cache"
            with urlopen(url + generation.name + "/sample.wasm") as response:
                assert response.headers["Cache-Control"] == "public, max-age=31536000, immutable"

            port = int(url.rstrip("/").rsplit(":", 1)[1])
            def asked_as(*hosts):
                connection = HTTPConnection("127.0.0.1", port, timeout=10)
                try:
                    connection.putrequest("GET", "/", skip_host=True)
                    for host in hosts:
                        connection.putheader("Host", host)
                    connection.endheaders()
                    answer = connection.getresponse()
                    return answer.status, answer.read()
                finally:
                    connection.close()
            for name in ("127.0.0.1", "localhost", "LOCALHOST", "[::1]"):
                assert asked_as(f"{name}:{port}") == (200, b"Kagiroi"), name
            for hosts in ((), ("evil.example",), (f"evil.example:{port}",), ("127.0.0.1",),
                          (f"127.0.0.1:{port + 1}",), (f"127.0.0.1:{port}", "evil.example")):
                status, body = asked_as(*hosts)
                assert status == 403 and b"Kagiroi" not in body, hosts

            archive = generation / "rootfs.cpio"
            archive.write_bytes(bytes(range(256))*2048)
            resource = url + generation.name + "/rootfs.cpio"
            for method in ("HEAD","GET"):
                with urlopen(Request(resource, headers={"Range": "bytes=513-131585"}, method=method)) as reply:
                    assert reply.status == 206
                    assert reply.headers["Cross-Origin-Opener-Policy"] == "same-origin"
                    assert reply.headers["Cross-Origin-Embedder-Policy"] == "require-corp"
                    assert reply.headers["Content-Range"] == "bytes 513-131585/524288"
                    assert reply.headers["Content-Length"] == "131073"
                    assert reply.read() == (b"" if method == "HEAD" else archive.read_bytes()[513:131586])
            for value in ("bytes=1-0","bytes=0-524288","bytes=1-2,3-4","bytes=0-999999999999999"):
                try:
                    urlopen(Request(resource, headers={"Range":value}))
                except HTTPError as error:
                    assert error.code == 416 and error.headers["Content-Range"] == "bytes */524288"
                else:
                    raise AssertionError("unexpected partial archive")
            with urlopen(resource) as reply:
                assert reply.read() == archive.read_bytes()

            source = generation / "entry.mjs"
            body = b"export const label = 'Kagiroi';\n" * 256
            source.write_bytes(body)
            route = url + generation.name + "/entry.mjs"
            def request(encoding, method="GET", **headers):
                return urlopen(Request(route, headers={"Accept-Encoding": encoding, **headers}, method=method))
            with request("br, gzip") as response:
                packed = response.read()
                stamp = response.headers["Last-Modified"]
                assert gzip.decompress(packed) == body and len(packed) < len(body)
                assert response.headers["Content-Encoding"] == "gzip"
                assert response.headers["Vary"] == "Accept-Encoding"
                assert response.headers["Content-Length"] == str(len(packed))
                assert response.headers.get_content_type() == "text/javascript"
            with request("gzip", "HEAD") as response:
                assert response.read() == b"" and response.headers["Content-Length"] == str(len(packed))
            for value in ("identity", "gzip;q=0, *;q=1", "identity;q=1, gzip;q=0.5"):
                with request(value) as response:
                    assert response.read() == body and not response.headers["Content-Encoding"]
                    assert response.headers["Vary"] == "Accept-Encoding"
            try:
                request("gzip", **{"If-Modified-Since": stamp})
            except HTTPError as error:
                assert error.code == 304 and error.headers["Vary"] == "Accept-Encoding"
            else:
                raise AssertionError("unchanged gzip representation was transferred again")
            # Replacing a preview file must invalidate even a same-length,
            # same-timestamp representation at the same URL.
            mtime = source.stat().st_mtime_ns
            changed = body.replace(b"Kagiroi", b"changed")
            source.write_bytes(changed)
            os.utime(source, ns=(mtime, mtime))
            with request("gzip") as response:
                assert gzip.decompress(response.read()) == changed

            try:
                urlopen(url + generation.name + "/missing.wasm")
            except HTTPError as error:
                assert error.code == 404 and error.headers["Cache-Control"] == "no-cache"
            else:
                raise AssertionError("missing asset was served")

            def fetch(index):
                with urlopen(f"{url}sample.wasm?n={index}", timeout=10) as response:
                    assert response.version == 11
                    assert response.headers.get_content_type() == "application/wasm"
                    assert response.read() == sample

            with ThreadPoolExecutor(max_workers=22) as clients:
                list(clients.map(fetch, range(22)))
        finally:
            child.terminate()
