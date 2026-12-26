#!/usr/bin/env python3
"""Dawn preview with an explicit, loopback-only, on-device consultation.
Run python3 -I -S web/dawn-wasm/local/serve_residents.py --directory out/wasm/dawn-lite
on a Mac with Swift, FoundationModels and an available on-device model.
Pass --designer-model /absolute/path/to/local.gguf to also offer a
llama.cpp designer. With --qwen4, allow a local Qwen4-35B-A3B to advise
the compiler when the user selects it. No model is downloaded by Dawn.
"""
import argparse
from functools import partial
import json
import os
from pathlib import Path
from runpy import run_path
import subprocess
from tempfile import TemporaryDirectory
from threading import BoundedSemaphore

ROOT = Path(__file__).resolve().parents[3]
PREVIEW = run_path(str(ROOT / "scripts" / "serve_dawn_web.py"))
SLOT = BoundedSemaphore(1)
ROUTE = "/__kagiroi_local__/residents"
PAIR = ROUTE + "/pair"
COMPILER = ROUTE + "/compiler"
QWEN_ROUTE = COMPILER + "/qwen4"


# Run the same source that the site offers for offline consultation.
ADVICE = run_path(str(ROOT / "web/dawn-wasm/local/kagiroi-advice.py"))
observation, design = ADVICE["observation"], ADVICE["design"]


QWEN = run_path(str(Path(__file__).with_name("kagiroi_qwen4.py")))
profile = QWEN["profile"]


class City(PREVIEW["BrowserFiles"]):
    def setup(self):
        super().setup()
        self.connection.settimeout(10)

    def log_message(self, *_):
        # Do not log input data, request strings or private URLs.
        pass

    def end_headers(self):
        self.send_header("X-Frame-Options", "DENY")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Content-Security-Policy", "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; "
                         "style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; object-src 'none'; "
                         "connect-src 'self'; base-uri 'none'; frame-ancestors 'none'")
        super().end_headers()

    def parse_request(self):
        if not super().parse_request():
            return False
        self.host = f"127.0.0.1:{self.server.server_port}"
        if self.headers.get_all("Host") != [self.host] or self.client_address[0] != "127.0.0.1":
            self.send_error(403)
            return False
        return True

    def list_directory(self, path):
        return self.send_error(404)

    def send_head(self):
        path = Path(self.translate_path(self.path))
        if (not path.resolve().is_relative_to(self.directory)
                or path.is_dir() and (path / "index.html").is_symlink()):
            return self.send_error(403)
        return super().send_head()

    def do_POST(self):
        self.close_connection = True
        paired = self.path == PAIR and self.server.designer is not None
        qwen = self.path == QWEN_ROUTE and getattr(self.server, "qwen", None) is not None
        compiler = self.path == COMPILER or qwen
        contract = "qwen4-v2" if qwen else "compiler-v1" if compiler else "residents-v1"
        if ((self.path != ROUTE and not paired and not compiler) or self.headers.get_all("Origin") != ["http://" + self.host]
                or self.headers.get_all("X-Kagiroi-Consult") != [contract]
                or self.headers.get_all("Content-Type") != ["application/json"]
                or self.headers.get("Sec-Fetch-Site", "same-origin") != "same-origin"
                or "Transfer-Encoding" in self.headers or "Content-Encoding" in self.headers):
            return self.send_error(403)
        lengths = self.headers.get_all("Content-Length", [])
        if (len(lengths) != 1 or not lengths[0].isascii() or not lengths[0].isdecimal()
                or len(lengths[0]) > 3 or not 0 < int(lengths[0]) <= 512):
            return self.send_error(413)
        try:
            body = self.rfile.read(int(lengths[0]))
            if len(body) != int(lengths[0]):
                return self.send_error(400)
            payload = profile(body) if compiler else observation(body)
        except (ValueError, OSError):
            return self.send_error(400)
        if not SLOT.acquire(blocking=False):
            return self.send_error(429)
        try:
            if qwen:
                engine, identity = self.server.qwen
                answer, receipt = QWEN["consult"](engine, payload, identity)
                self.server.last_consultation = receipt
            else:
                cmd = [self.server.residents] + (["--compiler"] if compiler else ["--observe"] if paired else [])
                answer = subprocess.run(cmd, input=payload, stdout=subprocess.PIPE,
                                        stderr=subprocess.DEVNULL, check=True, timeout=45,
                                        env={"PATH": "/usr/bin:/bin", "HOME": str(Path.home())}).stdout
            if not 0 < len(answer) <= 4096:
                return self.send_error(502)
            if paired:
                answer = design(self.server.designer, payload, answer)
        except (OSError, ValueError, subprocess.SubprocessError):
            return self.send_error(503)
        finally:
            SLOT.release()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(answer)))
        self.end_headers()
        self.wfile.write(answer)


def compile_residents(temp):
    executable = Path(temp) / "residents"
    subprocess.run(["/usr/bin/swiftc", "-parse-as-library", "-module-cache-path",
                    str(Path(temp) / "modules"), str(Path(__file__).with_name("DawnResidents.swift")),
                    "-o", str(executable)], check=True, timeout=120)
    return str(executable)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--directory", type=Path, default=ROOT / "out/wasm/dawn-lite")
    parser.add_argument("--port", type=int, default=18456)
    parser.add_argument("--cpp-sdk", type=Path, help="optional local cpp-playground-v1.4.1.tar.gz")
    parser.add_argument("--designer-model", type=Path)
    parser.add_argument("--qwen4", choices=tuple(QWEN["ENGINES"]), help="use a running loopback server")
    args = parser.parse_args()
    directory = args.directory.resolve(strict=True)
    if not (directory / "index.html").is_file():
        parser.error("select a packaged Dawn site")
    designer = None
    if args.designer_model is not None:
        try:
            designer = ADVICE["local_model"](args.designer_model)
        except (OSError, ValueError):
            parser.error("select a local GGUF model and install llama-completion")
    qwen = None
    if args.qwen4:
        try:
            qwen = (args.qwen4, QWEN["inspect"](args.qwen4))
        except (OSError, ValueError, TypeError, KeyError):
            parser.error("start the selected Qwen4-35B-A3B locally before opening the city")
    os.umask(0o077)
    with TemporaryDirectory(prefix="kagiroi-residents-") as temp:
        executable = compile_residents(temp)
        handler = partial(City, directory=directory)
        with PREVIEW["BrowserServer"](("127.0.0.1", args.port), handler) as server:
            server.residents = executable
            server.designer = designer
            server.qwen = qwen
            server.cpp_sdk = PREVIEW["cpp_sdk"](args.cpp_sdk)
            print(f"http://127.0.0.1:{server.server_port}/", flush=True)
            try:
                server.serve_forever()
            except KeyboardInterrupt:
                pass


if __name__ == "__main__":
    main()
