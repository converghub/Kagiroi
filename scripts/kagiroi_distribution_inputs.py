"""Approve exact distribution inputs independently of upstream signatures.

Both empty tracked key slots select the development profile only when no
distribution manifest is present. An external KEX key, a distribution key,
a manifest or an explicit verification request disables that profile.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
KEY = Path("xtask/support/distribution-ml-dsa-87.spki")
RELEASE_KEY = Path("abi/src/kex_release_ml_dsa_87.spki")
DIRECTORY = Path("dist/compat/pqc-inputs")
MANIFEST = DIRECTORY / "manifest.json"
SIGNATURE = DIRECTORY / "manifest.sig"
VERIFIER = Path("scripts/kagiroi_distribution_inputs.py")
SCHEMA = "kagiroi.distribution-inputs.v1"
# RFC 9881, id-ml-dsa-87 with absent parameters, byte-aligned public BIT STRING.
SPKI_PREFIX = bytes.fromhex("30820a32300b060960864801650304031303820a2100")
SPKI_SIZE = len(SPKI_PREFIX) + 2592
SIGNATURE_SIZE = 4627
# SHA-256 of the raw public keys for KEX, pkg and this verifier's synthetic test.
# All three have publicly known seeds and must never authorize a distribution.
PUBLIC_TEST_KEYS = frozenset({
    "788ade58594c3ed3de37e1d96eae52e7bac8c7325738692f8a6aea8b8a55bccf",
    "811e69ab1ffafc93518d402fe4a28de7e502a315c7bea7fb6e577880c0de391a",
    "6f419e2be80315a351584b1e5df6790f7f8e9f66428f34e3a65f1032f9e630e4",
})


def read_bounded(path, limit):
    # Never treat a missing slot or a link to an empty file as development.
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as source:
        if not stat.S_ISREG(os.fstat(source.fileno()).st_mode):
            raise ValueError(f"expected a regular distribution input: {path.name}")
        data = source.read(limit + 1)
    if len(data) > limit:
        raise ValueError(f"distribution input too large: {path.name}")
    return data


def openssl():
    # Use an absolute executable even though verification runs in a temporary
    # working directory. Apple's /usr/bin/openssl is LibreSSL.
    candidates = ["/usr/bin/openssl", "/usr/local/bin/openssl"]
    if sys.platform == "darwin":
        candidates = ["/opt/homebrew/opt/openssl@3/bin/openssl",
                      "/usr/local/opt/openssl@3/bin/openssl"]
    for name in candidates:
        if Path(name).is_file() and os.access(name, os.X_OK):
            return name
    raise ValueError("OpenSSL 3.5+ with ML-DSA-87 is required")


def validate_key(key):
    if len(key) != SPKI_SIZE or not key.startswith(SPKI_PREFIX):
        raise ValueError("expected an ML-DSA-87 DER SubjectPublicKeyInfo, no legacy keys")
    raw = key[len(SPKI_PREFIX):]
    if not any(raw) or hashlib.sha256(raw).hexdigest() in PUBLIC_TEST_KEYS:
        raise ValueError("empty or public test key cannot authorize a distribution")


def verify_manifest(key, content, signature):
    if len(signature) != SIGNATURE_SIZE:
        raise ValueError("expected a 4627-byte ML-DSA-87 signature, no legacy signatures")
    # OpenSSL raw message mode requires a known size. Use private copies of
    # exactly the bytes that will be parsed and recorded in the build receipt.
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        for name, data in (("key.der", key), ("manifest.json", content), ("manifest.sig", signature)):
            (work / name).write_bytes(data)
        result = subprocess.run(
            [openssl(), "pkeyutl", "-verify", "-rawin", "-pubin", "-keyform", "DER",
             "-inkey", "key.der", "-in", "manifest.json", "-sigfile", "manifest.sig"],
            cwd=work, capture_output=True, timeout=30, env={"LC_ALL": "C"},
        )
        if result.returncode:
            raise ValueError("ML-DSA-87 distribution manifest verification failed (requires OpenSSL 3.5+)")


def unique(pairs):
    fields = {}
    for name, value in pairs:
        if name in fields:
            raise ValueError("duplicate distribution manifest field")
        fields[name] = value
    return fields


def parse_manifest(content):
    manifest = json.loads(content.decode("utf-8"), object_pairs_hook=unique)
    if (not isinstance(manifest, dict) or set(manifest) != {"schema", "sha384"}
            or manifest["schema"] != SCHEMA or not isinstance(manifest["sha384"], dict)
            or not manifest["sha384"]):
        raise ValueError("invalid distribution input manifest")
    for name, digest in manifest["sha384"].items():
        if (not all(re.fullmatch(r"[A-Za-z0-9][-A-Za-z0-9_+.]*", part) for part in name.split("/"))
                or not isinstance(digest, str) or not re.fullmatch("[0-9a-f]{96}", digest)):
            raise ValueError("invalid distribution role or SHA-384 digest")
    return manifest["sha384"]


def read_approvals(root, *, required=False):
    key = read_bounded(root / KEY, SPKI_SIZE)
    release = read_bounded(root / RELEASE_KEY, SPKI_SIZE)
    try:
        info = (root / DIRECTORY).lstat()
    except FileNotFoundError:
        info = None
    if info is not None and not stat.S_ISDIR(info.st_mode):
        raise ValueError("distribution manifest location must be a real directory")
    if not key:
        if required or release or info is not None:
            raise ValueError("a separate ML-DSA-87 distribution public key is required")
        return None, None
    validate_key(key)
    if release:
        validate_key(release)
        if key == release:
            raise ValueError("distribution and KEX public keys must differ")
    content = read_bounded(root / MANIFEST, 1 << 20)
    signature = read_bounded(root / SIGNATURE, SIGNATURE_SIZE)
    verify_manifest(key, content, signature)
    approvals = parse_manifest(content)
    digests = {str(name): hashlib.sha256(data).hexdigest() for name, data in (
        (KEY, key), (MANIFEST, content), (SIGNATURE, signature), (VERIFIER, Path(__file__).read_bytes()))}
    return approvals, digests


def check(approvals, role, digest):
    if approvals is not None and (role not in approvals or approvals[role] != digest):
        raise ValueError(f"distribution input lacks matching ML-DSA approval: {role}")


def check_bytes(approvals, role, data):
    if approvals is not None:
        check(approvals, role, hashlib.sha384(data).hexdigest())


def file_digest(path):
    digest = hashlib.sha384()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1 << 20), b""):
            digest.update(block)
    return digest.digest()


def check_file(approvals, role, path):
    if approvals is not None:
        check(approvals, role, file_digest(path).hex())


def tree_sha384(directory):
    """Hash a materialized Codex vendor tree, including file names and modes."""
    if directory.is_symlink() or not directory.is_dir():
        raise ValueError("expected a materialized directory")
    digest = hashlib.sha384(b"Kagiroi.CodexDistributionTreeV1\0")
    for path in sorted(directory.rglob("*")):
        mode = path.lstat().st_mode
        if not (stat.S_ISREG(mode) or stat.S_ISDIR(mode)):
            raise ValueError("expected a materialized regular-file tree")
        name = path.relative_to(directory).as_posix().encode("utf-8")
        digest.update(len(name).to_bytes(4, "big") + name + mode.to_bytes(4, "big"))
        if stat.S_ISREG(mode):
            digest.update(file_digest(path))
    return digest.hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    tree = commands.add_parser("tree-digest")
    tree.add_argument("directory", type=Path)
    commands.add_parser("verify-manifest")
    verify = commands.add_parser("verify-file")
    verify.add_argument("role")
    verify.add_argument("file", type=Path)
    args = parser.parse_args()
    if args.command == "tree-digest":
        print(tree_sha384(args.directory))
    else:
        approvals, digests = read_approvals(ROOT, required=True)
        if args.command == "verify-manifest":
            print(json.dumps(digests, sort_keys=True))
        else:
            check_file(approvals, args.role, args.file)
            print("verified")


if __name__ == "__main__":
    main()
