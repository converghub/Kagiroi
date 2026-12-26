"""Verify one development .kex or a directory of 18 capsules with OpenSSL 3.5+.

The Rust signing implementation is never loaded. Only public, digest-pinned
development fixtures are accepted. No key file, signing or trust-store option
is exposed. With --keys-only, check just the two development public keys.
"""
import argparse
import ctypes as C
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import struct
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[2]
# RFC 9881 id-ml-dsa-87. AlgorithmIdentifier has absent parameters.
SPKI = bytes.fromhex("30820a32300b060960864801650304031303820a2100")
SEED_ONLY = bytes.fromhex("3034020100300b060960864801650304031304228020")
FIXTURES = {
    "kex": ("abi/src/kex_dev_ml_dsa_87.pub",
            "788ade58594c3ed3de37e1d96eae52e7bac8c7325738692f8a6aea8b8a55bccf",
            "xtask/src/cmd/kex/encoding.rs", "DEV_KEX_SIGNING_SEED",
            "c7f834e8d7e6a3ea94075851d19d920d90318f61055d9fffdef1bcbca76d78f6"),
    "pkg": ("crates/kagiroi_pkg_format/src/pkg_dev_ml_dsa_87.pub",
            "811e69ab1ffafc93518d402fe4a28de7e502a315c7bea7fb6e577880c0de391a",
            "tools/kagiroi_pkg_tool/src/dev_key.rs", "DEV_SIGNING_SEED",
            "06a1e7f76cf6667765355dd0e02749c2e98fdd58ec2d76d46e06b2d7e5e4257b"),
}


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def read_regular(path, maximum):
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as handle:
        before = os.fstat(handle.fileno())
        require(stat.S_ISREG(before.st_mode) and 0 < before.st_size <= maximum, "invalid file size or type")
        data = bytearray(before.st_size)
        require(handle.readinto(data) == len(data) and not handle.read(1), "input changed size")
        after = os.fstat(handle.fileno())
        require((before.st_mtime_ns, before.st_ctime_ns) == (after.st_mtime_ns, after.st_ctime_ns),
                "input changed during verification")
    return data


def published_key(openssl, role):
    path, digest, source, name, vector_digest = FIXTURES[role]
    public = bytes(read_regular(ROOT / path, 2592))
    require(len(public) == 2592 and sha(public) == digest, "development public key mismatch")
    # Only the fixed, published Rust test constant is decoded. It is never
    # supplied on a command line, stored as a key file or printed.
    rust = read_regular(ROOT / source, 256 << 10).decode()
    matches = re.findall(r"\bconst " + name + r":\s*\[u8;\s*32\]\s*=\s*\[([0-9a-fA-Fx_,\s]+)\];", rust)
    require(len(matches) == 1, "missing or ambiguous development fixture")
    vector = bytes(int(part.strip(), 0) for part in matches[0].strip().rstrip(",").split(","))
    require(len(vector) == 32 and sha(vector) == vector_digest, "not the published development fixture")
    result = subprocess.run([openssl, "pkey", "-inform", "DER", "-pubout", "-outform", "DER"],
                            input=SEED_ONLY + vector, capture_output=True, timeout=10, env={"LC_ALL": "C"})
    require(result.returncode == 0 and result.stdout == SPKI + public, "OpenSSL public key derivation failed")
    return public


class OpenSSL:
    """Pure ML-DSA with empty context, using the OpenSSL EVP one-shot API."""

    def __init__(self):
        if sys.platform == "darwin":
            options = [(Path(p) / "bin/openssl", Path(p) / "lib/libcrypto.3.dylib")
                       for p in ("/opt/homebrew/opt/openssl@3", "/usr/local/opt/openssl@3")]
        else:
            options = [(Path("/usr/bin/openssl"), Path(p) / "libcrypto.so.3")
                       for p in ("/usr/lib/x86_64-linux-gnu", "/usr/lib/aarch64-linux-gnu", "/usr/lib64")]
        available = [(exe, lib) for exe, lib in options if exe.is_file() and lib.is_file()]
        require(available, "OpenSSL 3.5+ with ML-DSA-87 is required")
        self.executable, library = available[0]
        self.api = C.CDLL(str(library))

        def function(name, result, *arguments):
            f = getattr(self.api, name)
            f.argtypes, f.restype = arguments, result
            return f

        ptr, text, size, status = C.c_void_p, C.c_char_p, C.c_size_t, C.c_int
        self.version = function("OpenSSL_version", text, status)(0).decode("ascii")
        require(function("OpenSSL_version_num", C.c_ulong)() >= 0x30500000,
                "OpenSSL 3.5+ with ML-DSA-87 is required")
        self.import_key = function("EVP_PKEY_new_raw_public_key_ex", ptr, ptr, text, text, text, size)
        self.free_key = function("EVP_PKEY_free", None, ptr)
        self.context = function("EVP_MD_CTX_new", ptr)
        self.free_context = function("EVP_MD_CTX_free", None, ptr)
        self.start = function("EVP_DigestVerifyInit", status, ptr, ptr, ptr, ptr, ptr)
        self.verify = function("EVP_DigestVerify", status, ptr, text, size, ptr, size)

    def accepts(self, public, image, length, signature):
        require(isinstance(image, bytearray) and 0 < length <= len(image), "invalid verification span")
        key = self.import_key(None, b"ML-DSA-87", None, public, len(public))
        require(key, "OpenSSL rejected the public key")
        try:
            ctx = self.context()
            require(ctx, "OpenSSL context allocation failed")
            try:
                require(self.start(ctx, None, None, None, key) == 1, "OpenSSL verification initialization failed")
                # Pin the bytearray for the entire call. The signature span
                # ends before EOF, so pkeyutl on the whole file cannot be used.
                view = C.c_ubyte.from_buffer(image)
                result = self.verify(ctx, signature, len(signature), C.byref(view), length)
                require(result in (0, 1), "OpenSSL verification operation failed")
                return result == 1
            finally:
                self.free_context(ctx)
        finally:
            self.free_key(key)


def verify_image(openssl, keys, name):
    require(name.suffix == ".kex", "expected a .kex development image")
    image = read_regular(name, 512 << 20)
    require(len(image) >= 104, "incomplete KEX header")
    magic, version, arch, flags, header = struct.unpack_from("<4sHHII", image)
    require((magic, version, flags, header) == (b"KEX1", 2, 0, 104) and arch in (1, 2), "not a signed KEX v2")
    table, count = struct.unpack_from("<IH", image, 56)
    desc, sig, width = struct.unpack_from("<III", image, 88)
    require(table == 104 and count > 0 and table + 40 * count <= desc
            and sig == desc + 44 and width == 4627 and sig + width == len(image), "invalid KEX extents")
    require(struct.unpack_from("<HHII", image, desc) == (1, 0, desc + 12, 32), "invalid KEX hash record")
    view = memoryview(image)
    digest = hashlib.sha256(view[:sig-32]).digest()
    require(view[sig-32:sig] == digest, "content digest mismatch")
    payload = None
    for index in range(count):
        size, start = struct.unpack_from("<QQ", image, table + 40 * index + 16)
        require(table + count * 40 <= start and start + size <= desc, "bad KEX payload range")
        if size and payload is None:
            payload = start
    require(payload is not None, "no payload to test")
    signature = bytes(view[sig:])
    require(openssl.accepts(keys["kex"], image, sig, signature), "ML-DSA-87 signature rejected")
    rejected = []
    for label, role, limit, candidate in [
        ("signature_bit", "kex", sig, bytes([signature[0] ^ 1]) + signature[1:]),
        ("truncated_signature", "kex", sig, signature[:-1]),
        ("legacy_width", "kex", sig, signature[:64]),
        ("missing_digest", "kex", sig-32, signature),
        ("short_prefix", "kex", sig-1, signature),
        ("long_prefix", "kex", sig+1, signature),
        ("wrong_role", "pkg", sig, signature),
    ]:
        require(not openssl.accepts(keys[role], image, limit, candidate), "accepted " + label)
        rejected.append(label)
    image[payload] ^= 1
    image[sig-32:sig] = hashlib.sha256(view[:sig-32]).digest()
    require(not openssl.accepts(keys["kex"], image, sig, signature), "accepted rehashed payload")
    rejected.append("rehashed_payload")
    image[payload] ^= 1
    image[sig-32:sig] = digest
    return dict(file=name.name, bytes=len(image), arch=arch, version=version, sig_off=sig, sig_len=width,
                content_sha256=digest.hex(), cas_sha256=sha(view[:sig]), file_sha256=sha(view), rejected=rejected)


def check(source):
    release = ROOT / "abi/src/kex_release_ml_dsa_87.spki"
    require(not release.is_symlink() and release.is_file() and release.stat().st_size == 0,
            "development profile required")
    openssl = OpenSSL()
    keys = {role: published_key(openssl.executable, role) for role in FIXTURES}
    require(keys["kex"] != keys["pkg"], "package and KEX development keys must be distinct")
    paths = []
    if source is not None:
        require(not source.is_symlink(), "symlink not accepted")
        if source.is_dir():
            paths = sorted(source.glob("*.kex"))
            require(len(paths) == 18, "expected exactly 18 top-level .kex images")
        else:
            paths = [source]
    images = [verify_image(openssl, keys, path) for path in paths]
    return dict(schema="kagiroi.kex.openssl_interop.v1", role="diagnostic_fallback",
                acceptance_eligible=False, release_proof=False, openssl=openssl.version,
                algorithm="ML-DSA-87", public_key_sha256={role: sha(key) for role, key in keys.items()},
                verified_images=len(images), rejected_variants=sum(len(row["rejected"]) for row in images),
                images=images)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, nargs="?", help="one development .kex or an 18-image directory")
    parser.add_argument("--keys-only", action="store_true", help="verify just the fixed development keys")
    args = parser.parse_args()
    if bool(args.source) == args.keys_only:
        parser.error("supply a path or --keys-only")
    try:
        result = check(args.source)
    except (OSError, ValueError, AttributeError, subprocess.SubprocessError) as error:
        parser.error(str(error))
    print(json.dumps(result, sort_keys=True))


if __name__ == "__main__":
    main()
