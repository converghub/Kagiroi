"""Serve a packaged browser system at a stable loopback origin."""

import argparse
from datetime import timezone
from email.utils import parsedate_to_datetime
import gzip
import hashlib
import io
import os
import stat
import json
import re
from contextlib import ExitStack
from tempfile import TemporaryDirectory
from functools import lru_cache, partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[1]


CPP_SHA256 = "3f7e45df7108fe053bca19c93a92f0c0356f12ebd7affd9aeebc481121ada8ac"
CPP_PATH = "/__kagiroi_local__/cpp/" + CPP_SHA256
CPP_BYTES = 44_493_838


def cpp_sdk(path):
    """Mount the pinned WASI tools in memory. Never expose a path or execute the archive."""
    if path is None:
        return None
    if not path.is_file() or path.stat().st_size != CPP_BYTES:
        raise ValueError("select cpp-playground-v1.4.1.tar.gz")
    with path.open("rb") as source:
        data = source.read(CPP_BYTES + 1)
    if hashlib.sha256(data).hexdigest() != CPP_SHA256:
        raise ValueError("C++ SDK digest mismatch")
    return data


def accepts_gzip(header):
    weights = {}
    for item in header.lower().split(","):
        coding, *parameters = (part.strip() for part in item.split(";"))
        if coding not in ("gzip", "*", "identity"):
            continue
        weights[coding] = 0
        if not parameters:
            weights[coding] = 1
        elif len(parameters) == 1 and re.fullmatch(r"q=(?:0(?:[.]\d{0,3})?|1(?:[.]0{0,3})?)", parameters[0]):
            weights[coding] = float(parameters[0][2:])
    weight = weights.get("gzip", weights.get("*", 0))
    return weight > 0 and weight >= weights.get("identity", 0)


# Key the representation by its actual source bytes. Replacing a file at the
# same URL immediately changes its response, including in an unverified preview.
@lru_cache(maxsize=64)
def compressed_text(content):
    return gzip.compress(content, compresslevel=6, mtime=0)


class BrowserFiles(SimpleHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    extensions_map = {
        **SimpleHTTPRequestHandler.extensions_map,
        ".wasm": "application/wasm",
        ".mjs": "text/javascript",
    }

    def parse_request(self):
        """Answer only this computer's own pages.

        The address is local, but a page elsewhere can point its own name at
        127.0.0.1 (DNS rebinding) and then read the answers as its own. Its
        requests still carry that name in Host.
        """
        if not super().parse_request():
            return False
        port = self.server.server_port
        # A browser leaves port 80 out of Host.
        ports = (f":{port}", "") if port == 80 else (f":{port}",)
        own = {name + suffix for name in ("127.0.0.1", "localhost", "[::1]") for suffix in ports}
        hosts = self.headers.get_all("Host", [])
        if len(hosts) != 1 or hosts[0].lower() not in own:
            self.send_error(403, "Host is not this local server")
            return False
        return True

    def send_head(self):
        if self.path == CPP_PATH and getattr(self.server, "cpp_sdk", None):
            self.send_response(200)
            self.send_header("Content-Length", str(len(self.server.cpp_sdk)))
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Cross-Origin-Resource-Policy", "same-origin")
            self.end_headers()
            return io.BytesIO(self.server.cpp_sdk)
        path = Path(self.translate_path(self.path))
        requested = self.headers.get("Range")
        if path.suffix == ".cpio" and requested and path.is_file():
            # LinuxCompat issues one bounded range per file. Keep the full
            # representation available for hosts without isolation or Range.
            match = re.fullmatch(r"bytes=(\d{1,10})-(\d{1,10})", requested)
            with path.open("rb") as source:
                size = os.fstat(source.fileno()).st_size
                lo, hi = map(int, match.groups()) if match else (1, 0)
                if not 0 <= lo <= hi < size:
                    self.send_response(416)
                    self.send_header("Content-Range", f"bytes */{size}")
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return None
                self.send_response(206)
                self.send_header("Content-Type", "application/octet-stream")
                self.send_header("Content-Range", f"bytes {lo}-{hi}/{size}")
                self.send_header("Content-Length", str(hi - lo + 1))
                self.send_header("Accept-Ranges", "bytes")
                self.end_headers()
                if self.command == "GET":
                    source.seek(lo)
                    remaining = hi - lo + 1
                    while remaining:
                        block = source.read(min(remaining, 128 * 1024))
                        if not block:
                            self.close_connection = True
                            break
                        self.wfile.write(block)
                        remaining -= len(block)
                return None
        if (path.suffix not in (".mjs", ".js", ".css", ".json", ".html", ".svg")
                or urlsplit(self.path).path.endswith("/")
                or not accepts_gzip(self.headers.get("Accept-Encoding", ""))):
            return super().send_head()
        # Only small text assets are compressed here. Wasm has verified packed
        # representations, and large images continue to stream from disk.
        try:
            with path.open("rb") as source:
                facts = os.fstat(source.fileno())
                if not stat.S_ISREG(facts.st_mode) or not 512 <= facts.st_size <= 128 * 1024:
                    return super().send_head()
                content = source.read(128 * 1024 + 1)
        except OSError:
            return super().send_head()
        if len(content) != facts.st_size:
            return super().send_head()
        encoded = compressed_text(content)
        if len(encoded) >= len(content):
            return super().send_head()
        since = self.headers.get("If-Modified-Since")
        if since and "If-None-Match" not in self.headers:
            try:
                moment = parsedate_to_datetime(since)
                if moment.tzinfo is None:
                    moment = moment.replace(tzinfo=timezone.utc)
                if moment.tzinfo is timezone.utc and int(facts.st_mtime) <= moment.timestamp():
                    self.send_response(304)
                    self.end_headers()
                    return None
            except (ValueError, TypeError, OverflowError):
                pass
        self.send_response(200)
        self.send_header("Content-Type", self.guess_type(str(path)))
        self.send_header("Content-Length", str(len(encoded)))
        self.send_header("Content-Encoding", "gzip")
        self.send_header("Last-Modified", self.date_time_string(facts.st_mtime))
        self.end_headers()
        return io.BytesIO(encoded)

    def send_response(self, code, message=None):
        super().send_response(code, message)
        self.send_header("Cross-Origin-Opener-Policy", "same-origin")
        self.send_header("Cross-Origin-Embedder-Policy", "require-corp")
        self.send_header("Vary", "Accept-Encoding")
        if getattr(self.server, "cpp_sdk", None):
            self.send_header("X-Kagiroi-CPP", CPP_SHA256)
        # Only a content-addressed generation is immutable. Recheck the
        # stable entry point so returning visitors follow a new build.
        segments = urlsplit(self.path).path.split("/")
        immutable = code in (200, 304) and any(re.fullmatch(r"[0-9a-f]{64}", part) for part in segments)
        self.send_header("Cache-Control", "public, max-age=31536000, immutable" if immutable else "no-cache")


class BrowserServer(ThreadingHTTPServer):
    # A cold load can request all system modules before a connection is accepted.
    request_queue_size = 128


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cpp-sdk", type=Path, help="optional local cpp-playground-v1.4.1.tar.gz")
    parser.add_argument("--port", type=int, default=18451)
    parser.add_argument("--directory", type=Path, default=ROOT / "out/wasm/dawn")
    parser.add_argument("--full-boot-evidence", type=Path,
                        help="start only after verifying this generation with both independent browser observations")
    parser.add_argument("--expected-source-generation")
    args = parser.parse_args()
    if args.expected_source_generation and not args.full_boot_evidence:
        parser.error("--expected-source-generation requires --full-boot-evidence")
    with ExitStack() as cleanup:
        directory = args.directory
        if args.full_boot_evidence:
            from runpy import run_path
            verify = run_path(str(ROOT / "scripts/kagiroi_browser_full_boot.py"))["verify"]
            snapshot = Path(cleanup.enter_context(TemporaryDirectory(prefix="kagiroi-verified-web-")))
            verdict = verify(directory, args.full_boot_evidence, args.expected_source_generation, snapshot)
            print(json.dumps(verdict), flush=True)
            if not verdict["full_boot_verified"]:
                parser.error("full boot verification failed")
            directory = snapshot
        if not (directory / "index.html").is_file():
            parser.error("build the browser system before starting its preview")
        handler = partial(BrowserFiles, directory=str(directory))
        with BrowserServer(("127.0.0.1", args.port), handler) as server:
            server.cpp_sdk = cpp_sdk(args.cpp_sdk)
            print(f"http://127.0.0.1:{server.server_port}/", flush=True)
            server.serve_forever()


if __name__ == "__main__":
    main()
