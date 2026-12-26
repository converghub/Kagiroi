# SPDX-License-Identifier: Apache-2.0
"""Prepare the official Jw_cad payload for the guest package manager."""
import hashlib
import http.client
import json
import os
from pathlib import Path
import runpy
import shutil
import ssl
import tarfile
import unicodedata
from urllib.parse import urlsplit

HERE = Path(__file__).resolve().parent


def canonical(value):
    return json.dumps(value, sort_keys=True, ensure_ascii=False, separators=(",", ":")).encode()


def read_exact(stream, count):
    data = bytearray()
    while len(data) < count:
        piece = stream.read(min(64 * 1024, count - len(data)))
        if not piece:
            raise ValueError("publisher returned an incomplete HTTP range")
        data.extend(piece)
    return data


def verified_installer(data, source):
    if len(data) != source["installer_bytes"] or hashlib.sha256(data).hexdigest() != source["installer_sha256"]:
        raise ValueError("publisher installer size or SHA-256 differs from the catalogue")
    return data


def fetch(source, say=lambda text: None):
    url = urlsplit(source["installer_url"])
    if (url.scheme, url.netloc) != ("https", "www.jwcad.net") or url.query or url.fragment:
        raise ValueError("unsupported publisher URL")
    # Bound every response while leaving the TLS connection open between
    # ranges. Its Content-Range and exact length define the response boundary.
    connection = http.client.HTTPSConnection(url.hostname, timeout=35,
                                             context=ssl.create_default_context())
    total = source["installer_bytes"]
    data = bytearray()
    try:
        connection.connect()
        say(f"Connected to {url.hostname} ({connection.sock.version()})")
        while len(data) < total:
            start = len(data)
            end = min(start + 256 * 1024, total) - 1
            connection.request("GET", url.path, headers={
                "Range": f"bytes={start}-{end}", "Accept-Encoding": "identity",
                "Connection": "keep-alive",
            })
            response = connection.getresponse()
            if (response.status != 206 or response.getheader("Content-Range") != f"bytes {start}-{end}/{total}"
                    or response.getheader("Content-Length") != str(end - start + 1)):
                raise ValueError(f"publisher did not provide the requested range at {start} (HTTP {response.status})")
            data.extend(read_exact(response, end - start + 1))
            if len(data) // (1024 * 1024) != start // (1024 * 1024) or len(data) == total:
                say(f"{len(data)} / {total} bytes")
        verified_installer(data, source)
        say(f"SHA-256 {source['installer_sha256']} ({total} bytes)")
    finally:
        connection.close()
    return data


def application_manifest(app, source):
    files, hashes, images = {}, {}, {}
    for path in app.rglob("*"):
        if path.is_symlink():
            raise ValueError("unexpected symlink in the package")
        if path.is_dir():
            continue
        name = unicodedata.normalize("NFC", path.relative_to(app).as_posix())
        if name in hashes or not path.is_file():
            raise ValueError("invalid or duplicate package member")
        files[name] = path.stat().st_size
        with path.open("rb") as member:
            digest = hashlib.sha256()
            for chunk in iter(lambda: member.read(128 * 1024), b""):
                digest.update(chunk)
            hashes[name] = digest.hexdigest()
        if name == source["entry"] or name.lower().endswith(".exe"):
            images[name] = hashes[name]
    if (len(files) != source["file_count"] or sum(files.values()) != source["app_bytes"]
            or source["entry"] not in images
            or hashlib.sha256(canonical(hashes)).hexdigest() != source["app_tree_sha256"]):
        raise ValueError("installed files differ from the catalogue")
    return {"schema": "kagiroi.windows.application.v1", "entry": source["entry"],
            "images": images, "files": files, "hashes": hashes}


def receipt(source):
    return {key: source[key] for key in
            ("name", "version", "installer_url", "installer_sha256", "app_tree_sha256", "file_count")}


def verify_installed(source, objects):
    data = (objects / ("sha256-" + source["application_manifest_sha256"])).read_bytes()
    if hashlib.sha256(data).hexdigest() != source["application_manifest_sha256"]:
        raise ValueError("stored application manifest differs from the catalogue")
    return json.loads(data)


def prepare(source, layout, objects, say, *, download=None, unpack=None, launcher=None):
    cached = objects / ("sha256-" + source["application_manifest_sha256"])
    app = layout / "app"
    restore = cached.is_file()
    if restore:
        # The pinned manifest supplies the filenames and object hashes. Hard links
        # keep a reinstall within the guest's 64 MiB home, even with prior generations.
        manifest = verify_installed(source, objects)
        for name, digest in manifest["hashes"].items():
            target = app / name
            target.parent.mkdir(parents=True, exist_ok=True)
            os.link(objects / ("sha256-" + digest), target)
        say("Restoring verified publisher files from the package store")
    else:
        say(f"GET {source['installer_url']}")
        data = (download or fetch)(source, say)
        if download is not None:
            verified_installer(data, source)
        if unpack is None:
            unpack = runpy.run_path(str(HERE / "inno.py"))["extract"]
        say("Extracting the verified publisher files")
        unpack(data, app, source)
    manifest = canonical(application_manifest(app, source))
    if hashlib.sha256(manifest).hexdigest() != source["application_manifest_sha256"]:
        raise ValueError("application manifest differs from the source catalogue")
    (layout / "application.json").write_bytes(manifest)
    (layout / "source.json").write_bytes(canonical(source))
    shutil.copyfile(launcher or HERE / source["name"], layout / source["name"])
    (layout / source["name"]).chmod(0o755)
    say(f"Registering {source['file_count']} verified files")
    if not restore:
        return "--from-dir", layout
    # P2's content objects are read-only. Preserve the publisher extraction's
    # writable file attributes without changing a historical inode or storing
    # another uncompressed tree on the guest disk.
    archive = layout.parent / "restored.tar.gz"
    def publisher_modes(info):
        if info.isfile() and info.name.startswith("app/"):
            info.mode = 0o644
        return info
    with tarfile.open(archive, "w:gz", compresslevel=1, dereference=True) as tar:
        for path in sorted(layout.iterdir()):
            tar.add(path, arcname=path.name, filter=publisher_modes)
    return "--from-tar", archive
