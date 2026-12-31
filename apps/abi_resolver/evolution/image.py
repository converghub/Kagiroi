"""Read back a *new*, one-package test disk, including its actual object bytes.

Accept only the initial v1 index, empty user profile and one system generation.
The production package tools own signature checking. Here we bind the trial
we assembled to the bytes sent to QEMU, without treating it as a release.
"""

import hashlib
import json
import struct
import tomllib
from pathlib import Path

from bundle import MANIFEST
from probe import digest, encode

HOME = 8 << 20
HOME_BYTES = 64 << 20
STORE = HOME + HOME_BYTES
BLOCK = 4096
SPARE = 1 << 24
DIAGNOSTIC = {"role": "diagnostic_fallback", "acceptance_eligible": False, "release_proof": False}


def check(condition, why):
    if not condition:
        raise ValueError(why)


def equal(x, y, why):
    # JSON false, 0 and 0.0 compare equal in Python.
    check(encode(x) == encode(y), why)


def read_json(path):
    return json.loads(path.read_bytes())


def write_json(path, value):
    with path.open("xb") as f:
        f.write(encode(value))


def regular(path):
    check(not path.is_symlink() and path.is_file(), "expected a regular file")


def file_sha(path):
    regular(path)
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def read_home(work):
    path = work / "disk.img"
    regular(path)
    with path.open("rb") as f:
        f.seek(HOME)
        raw = f.read(HOME_BYTES)
        check(len(raw) == HOME_BYTES, "short writable volume")
        return raw


def tree(root):
    """Reconstruct the prefix package encoding from the staged payload."""
    check(root.is_dir() and not root.is_symlink(), "missing prefix")
    entries, objects = [], {}
    for path in root.rglob("*"):
        name = path.relative_to(root).as_posix().encode()
        check(not path.is_symlink(), "links are not trial inputs")
        if path.is_dir():
            tag, data = 1, b""
        else:
            raw = bytes.fromhex(file_sha(path))
            st = path.stat()
            data = struct.pack("<BQ32s", bool(st.st_mode & 0o111), st.st_size, raw)
            tag = 2
            if st.st_size:
                objects[raw] = st.st_size
        entries.append((name, struct.pack("<BI", tag, len(name)) + name + data))
    return (b"kagiroi-pkg-tree-v1\0" + struct.pack("<Q", len(entries))
            + b"".join(item[1] for item in sorted(entries))), objects


def package(work):
    pkg = work / "trial.kpkg"
    check(pkg.is_dir() and not pkg.is_symlink(), "missing package")
    raw, objects = tree(work / "payload")
    check(raw == (pkg / "tree").read_bytes(), "payload does not match the packed tree")
    manifest = (pkg / "manifest.toml").read_bytes()
    signature = (pkg / "signature.toml").read_bytes()
    expected = {**tomllib.loads(MANIFEST), "tree": "sha256:" + digest(raw)}
    if (work / "payload/share").exists():
        from evolution import resources
        trial = read_json(work / "payload/trial.json")
        check(trial["role"] == "execute", "unexpected package data")
        files = trial["data"]["files"]
        resources.validate(files)
        readonly = sorted("share/" + name for name in files)
        for name in readonly:
            path = work / "payload" / name
            regular(path)
            check(path.stat().st_mode & 0o7777 == 0o444, "data must stay read-only")
        expected["setup"] = {"readonly": readonly}
    equal(tomllib.loads(manifest.decode()), expected, "unexpected package manifest")
    pkg_id = "sha256:" + digest(manifest)
    check(tomllib.loads(signature.decode())["package"] == pkg_id, "unbound package signature")
    parts = [manifest, raw, signature]
    for profile in ("system", "user"):
        value = (work / "store/profiles" / profile / "generations/1.toml").read_bytes()
        want = {"format": "kagiroi-generation-v1", "profile": profile, "number": 1}
        if profile == "system":
            want["package"] = [{"name": "trial", "version": "1.0", "kind": "elf", "id": pkg_id}]
        equal(tomllib.loads(value.decode()), want, "trial profile mismatch")
        parts.append(value)
    for value in parts:
        objects[hashlib.sha256(value).digest()] = len(value)
    return objects, [hashlib.sha256(s).digest() for s in parts]


def head(stream, total, parts):
    stream.seek(STORE)
    h = stream.read(BLOCK)
    check(stream.read(BLOCK) == bytes(BLOCK), "unexpected second package generation")
    check(h[:16] == b"KGPKIMG1" + struct.pack("<II", 1, BLOCK), "bad store header")
    seq, blocks, offset, length = struct.unpack_from("<4Q", h, 16)
    check(seq == 1 and blocks * BLOCK + STORE + SPARE == total
          and 2 * BLOCK <= offset and offset % BLOCK == 0
          and 40 <= length <= (1 << 20) and offset + length <= blocks * BLOCK,
          "wrong store layout")
    check(hashlib.sha256(h[:-32]).digest() == h[-32:] and h[80:88] == struct.pack("<Q", 1)
          and h[168:-32] == bytes(BLOCK - 32 - 168), "broken header or wrong architecture")
    check(h[88:168] == b"".join(struct.pack("<Q32s", 1, part) for part in parts[3:]),
          "wrong active package profiles")
    stream.seek(STORE + offset)
    index = stream.read(length)
    check(hashlib.sha256(index).digest() == h[48:80], "damaged store index")
    return index, offset


def verify_objects(stream, index, limit, expected, parts):
    counts = struct.pack("<8sIIQQQ", b"KGPKIDX1", 1, 0, len(expected), 1, 2)
    check(index[:40] == counts and len(index) == 40 + len(expected)*48 + 192,
          "unexpected object table")
    check(index[-192:-96] == b"".join(parts[:3]), "package id, tree or signature mismatch")
    check(index[-96:] == b"".join(struct.pack("<QQ32s", i, 1, part)
                                 for i, part in enumerate(parts[3:], 1)), "profile mismatch")
    intervals = []
    for i, key in enumerate(sorted(expected)):
        found, offset, size = struct.unpack_from("<32sQQ", index, 40 + i*48)
        check(found == key and size == expected[key] and offset % BLOCK == 0
              and 2 * BLOCK <= offset < offset + size <= limit, "bad object reference")
        intervals.append((offset, offset + size, key))
    end = 2 * BLOCK
    for start, stop, key in sorted(intervals):
        check(start >= end, "overlapping objects")
        stream.seek(STORE + start)
        hasher = hashlib.sha256()
        remaining = stop - start
        while remaining:
            buf = stream.read(min(remaining, 1 << 20))
            check(bool(buf), "short store read")
            hasher.update(buf)
            remaining -= len(buf)
        check(hasher.digest() == key, "changed object on trial disk")
        end = stop


def witness(work):
    """Use before the first boot, after guest shutdown, and on re-verification."""
    path = work / "disk.img"
    regular(path)
    total = path.stat().st_size
    objects, parts = package(work)
    pkg, tree_id = ("sha256:" + value.hex() for value in parts[:2])
    meta = read_json(work / "pack.json")
    m = meta["image"]
    store = m["store_image"]
    check(meta["package"]["id"] == pkg and meta["package"]["tree"] == tree_id
          and m["disk_bytes"] == total and m["home_offset"] == HOME
          and m["home_pages"] * BLOCK == HOME_BYTES and store["base"] == STORE,
          "pack receipt mismatch")
    for section in (meta["package"], m, store):
        equal({k: section[k] for k in DIAGNOSTIC}, DIAGNOSTIC, "wrong proof boundary")
    with path.open("rb") as stream:
        index, offset = head(stream, total, parts)
        check(store["index_sha256"] == "sha256:" + digest(index), "wrong package index")
        verify_objects(stream, index, offset, objects, parts)
        stream.seek(STORE)
        store_hash = hashlib.file_digest(stream, "sha256").hexdigest()
    return {"store": store_hash, "tree": tree_id, "package": pkg,
            "input": file_sha(work / "input.json"), "pack": file_sha(work / "pack.json")}
