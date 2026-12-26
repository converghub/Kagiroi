"""Validate the real guest Cargo child's product before copying it for rustc."""
import errno
import hashlib
import json
import os
from pathlib import Path
import stat
import sys

WORKSPACE = Path("/tmp/k237-s3")
VIEW_TAG = 1 << 63


def require_workspace_device(observed, generation, role):
    if not 0 < generation < VIEW_TAG:
        raise ValueError(f"invalid workspace generation {generation}")
    device = generation | VIEW_TAG
    # Linux CPython can expose dev_t as a signed long long. Match both
    # representations of this exact device without truncating other values.
    if observed not in (device, device - (1 << 64)):
        raise ValueError(f"{role} device {observed} outside workspace generation {generation}")


def product_sha256(stream):
    digest = hashlib.sha256()
    buffer = memoryview(bytearray(256 << 10))
    while size := stream.readinto(buffer):
        digest.update(buffer[:size])
    return digest.hexdigest()


def copy_product(generation, artifact, snapshot):
    source = WORKSPACE / "checkout"
    expected = WORKSPACE / "target/aarch64-unknown-none/dev-fast/linux_compat_guest"
    if artifact != expected:
        raise ValueError(f"unexpected LinuxCompat artifact path {artifact}")
    require_workspace_device(snapshot.parent.stat().st_dev, generation, "snapshot directory")
    receipt = WORKSPACE / "linux-compat-producer.json"
    require_workspace_device(receipt.stat().st_dev, generation, "producer record")
    record = json.loads(receipt.read_bytes())
    if (record["pid"] <= 0 or record["target"] != "aarch64-unknown-none"
            or record["program"] != "linux_compat_guest"
            or not record["package_id"].startswith(f"path+file://{source}/libraryOS/linux_compat_guest_app#")
            or "self-build-workspace" not in record["features"]):
        raise ValueError("unexpected LinuxCompat Cargo artifact")
    with artifact.open("rb", buffering=0) as src:
        meta = os.fstat(src.fileno())
        require_workspace_device(meta.st_dev, generation, "LinuxCompat binary")
        if (not stat.S_ISREG(meta.st_mode) or not 64 <= meta.st_size <= 32 * 1024 * 1024
                or src.read(4) != b"\x7fELF"):
            raise ValueError("invalid scoped LinuxCompat binary")
        src.seek(0)
        with snapshot.open("x+b", buffering=0) as dst:
            try:
                left = meta.st_size
                clone = getattr(os, "copy_file_range", None)
                while clone is not None and left:
                    try:
                        copied = clone(src.fileno(), dst.fileno(), min(left, 4 << 20))
                    except OSError as error:
                        if error.errno not in (errno.EXDEV, errno.ENOSYS, errno.EOPNOTSUPP):
                            raise
                        break
                    if not 0 < copied <= left:
                        raise OSError("short LinuxCompat clone")
                    left -= copied
                # Both description offsets track partial clone progress.
                while left:
                    chunk = src.read(min(left, 256 << 10))
                    if not chunk:
                        raise OSError("short LinuxCompat input")
                    view = memoryview(chunk)
                    while view:
                        count = dst.write(view)
                        if count is None or not 0 < count <= len(view):
                            raise OSError("short producer write")
                        view = view[count:]
                    left -= len(chunk)
                os.fsync(dst.fileno())
                dst.seek(0)
                if (os.fstat(src.fileno()).st_size != meta.st_size
                        or os.fstat(dst.fileno()).st_size != meta.st_size
                        or product_sha256(dst) != record["sha256"]):
                    raise ValueError("LinuxCompat bytes changed since Cargo returned")
            except BaseException:
                snapshot.unlink()
                raise


if __name__ == "__main__":
    generation, artifact, snapshot = sys.argv[1:]
    copy_product(int(generation), Path(artifact), Path(snapshot))
