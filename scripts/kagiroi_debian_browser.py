"""Load the signed ARM64 package indexes for the native Dawn browser image."""
import datetime
import email.utils
import lzma
import hashlib
from pathlib import Path, PurePosixPath
import subprocess
import tempfile
import urllib.request

# Debian 12 archive keys, identified by their full primary fingerprint.
ARCHIVES = (
    ("https://deb.debian.org/debian", "bookworm", "archive-key-12",
     "B8B80B5B623EAB6AD8775C45B7C5D7D6350947F8"),
    ("https://deb.debian.org/debian-security", "bookworm-security", "archive-key-12-security",
     "05AB90340C0C5E797F44A8C8254CF3B5AEC0A8F0"),
)


GOOGLE_CHROME_ARCHIVE = "https://dl.google.com/linux/chrome/deb"
GOOGLE_LINUX_KEY = "https://dl.google.com/linux/linux_signing_key.pub"
GOOGLE_LINUX_FINGERPRINT = "EB4C1BFD4F042F6DDDCCEC917721F63BD38B4796"


def fetch(url):
    with urllib.request.urlopen(url, timeout=60) as reply:
        return reply.read()


def trusted_archive_signature(status, trusted):
    # gpgv can also report unavailable signers on a multisigned Release.
    # Only count a complete, current GOODSIG/VALIDSIG pair for a pinned key.
    signer = None
    for record in status.splitlines():
        fields = record.split()
        if len(fields) < 2 or fields[0] != "[GNUPG:]":
            continue
        if fields[1] == "NEWSIG":
            signer = None
        elif fields[1] == "GOODSIG" and len(fields) >= 3:
            signer = fields[2]
        elif fields[1] == "VALIDSIG" and len(fields) >= 12:
            if signer and fields[2].endswith(signer) and fields[11] in trusted:
                return True
            signer = None
    return False


def newer_version(candidate, installed):
    def split(version):
        epoch, separator, tail = version.partition(":")
        if not separator:
            epoch, tail = "0", epoch
        upstream, separator, revision = tail.rpartition("-")
        return int(epoch), (upstream if separator else tail), (revision or "0") if separator else "0"

    def order(character):
        if character == "~":
            return -1
        if not character or character.isdigit():
            return 0
        return ord(character) if character.isalpha() else ord(character) + 256

    def compare(a, b):
        i = j = 0
        while i < len(a) or j < len(b):
            while (i < len(a) and not a[i].isdigit()) or (j < len(b) and not b[j].isdigit()):
                left, right = order(a[i:i+1]), order(b[j:j+1])
                if left != right:
                    return left - right
                i += 1
                j += 1
            start_a, start_b = i, j
            while i < len(a) and a[i].isdigit():
                i += 1
            while j < len(b) and b[j].isdigit():
                j += 1
            left, right = a[start_a:i].lstrip("0"), b[start_b:j].lstrip("0")
            if len(left) != len(right):
                return len(left) - len(right)
            if left != right:
                return 1 if left > right else -1
        return 0

    a, b = split(candidate), split(installed)
    return (a[0] - b[0] or compare(a[1], b[1]) or compare(a[2], b[2])) > 0


def verified_index(base, suite, key, fingerprint, *, approve=None):
    with tempfile.TemporaryDirectory() as temp:
        home = Path(temp)
        gpg = ["gpg", "--no-options", "--batch", "--homedir", temp]
        google = base == GOOGLE_CHROME_ARCHIVE
        keys = [(GOOGLE_LINUX_KEY if google else f"https://ftp-master.debian.org/keys/{key}.asc",
                 fingerprint)]
        # Debian-Security also signs oldstable with the still-active Bullseye
        # security archive key. The Release's codename and expiry are checked below.
        if suite == "bookworm-security":
            keys.append(("https://ftp-master.debian.org/keys/archive-key-11-security.asc", "AC530D520F2F3269F5E98313A48449044AAD5C5D"))
        for url, _ in keys:
            subprocess.run([*gpg, "--import"], input=fetch(url),
                           capture_output=True, check=True)
        trusted = [primary for _, primary in keys]
        subprocess.run([*gpg, "--output", str(home / "trusted.gpg"), "--export", *trusted], check=True)
        release = home / "Release"
        signature = home / "Release.gpg"
        release.write_bytes(fetch(f"{base}/dists/{suite}/Release"))
        signature.write_bytes(fetch(f"{base}/dists/{suite}/Release.gpg"))
        # Some release files carry several independent signatures. Trust only
        # a valid signature from the pinned key; another signer may be absent.
        result = subprocess.run(["gpgv", "--homedir", temp, "--keyring", str(home / "trusted.gpg"),
                                 "--status-fd", "1", str(signature), str(release)],
                                capture_output=True, text=True)
        if not trusted_archive_signature(result.stdout, trusted):
            raise ValueError(f"{suite}: archive signature missing")
        lines = release.read_text().splitlines()
        if f"Codename: {suite}" not in lines:
            raise ValueError(f"{suite}: incorrect signed codename")
        valid = next((line[13:] for line in lines if line.startswith("Valid-Until: ")), None)
        if suite.endswith("-security") and valid is None:
            raise ValueError(f"{suite}: no expiry on the security index")
        if valid and email.utils.parsedate_to_datetime(valid) <= datetime.datetime.now(datetime.timezone.utc):
            raise ValueError(f"{suite}: archive metadata expired")
        if google and ("Origin: Google LLC" not in lines or "Suite: stable" not in lines):
            raise ValueError("incorrect Google Chrome archive identity")
        name = "main/binary-arm64/Packages" if google else "main/binary-arm64/Packages.xz"
        matches = []
        for line in lines[lines.index("SHA256:") + 1:]:
            if not line.startswith(" "):
                break
            digest, size, path = line.split()
            if path == name:
                matches.append((digest, int(size)))
        if len(matches) != 1:
            raise ValueError(f"{suite}: expected one signed package index")
        index_path = name if google else f"main/binary-arm64/by-hash/SHA256/{matches[0][0]}"
        data = fetch(f"{base}/dists/{suite}/{index_path}")
        if matches != [(hashlib.sha256(data).hexdigest(), len(data))]:
            raise ValueError(f"{suite}: ARM64 package index digest mismatch")
        if approve is not None:
            role = "google/stable/arm64/Packages" if google else f"debian/{suite}/arm64/Packages.xz"
            approve(role, data)
        return (data if google else lzma.decompress(data)).decode()


def chrome_stable_package(entries):
    entry = entries.get("google-chrome-stable", {})
    filename = PurePosixPath(entry.get("Filename", ""))
    if (entry.get("Architecture") != "arm64" or entry.get("Package") != "google-chrome-stable"
            or filename.parent != PurePosixPath("pool/main/g/google-chrome-stable")
            or filename.name != f"google-chrome-stable_{entry.get('Version')}_arm64.deb"):
        raise ValueError("missing signed Google Chrome Stable ARM64 package")
    return {**entry, "Archive-Base": GOOGLE_CHROME_ARCHIVE}


def packages(parse_packages, *, chrome=False, approve=None):
    indexes = {}
    for base, suite, key, fingerprint in ARCHIVES:
        index = verified_index(base, suite, key, fingerprint, approve=approve)
        for name, entry in parse_packages(index).items():
            previous = indexes.get(name)
            if previous and not newer_version(entry["Version"], previous["Version"]):
                continue
            entry["Archive-Base"] = base
            indexes[name] = entry
    if chrome:
        index = verified_index(GOOGLE_CHROME_ARCHIVE, "stable", GOOGLE_LINUX_KEY,
                               GOOGLE_LINUX_FINGERPRINT, approve=approve)
        indexes["google-chrome-stable"] = chrome_stable_package(parse_packages(index))
    return indexes
