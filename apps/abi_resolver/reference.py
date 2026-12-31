"""Prepare the matching offline Linux diagnostic. Never starts a VM."""
import hashlib
import io
import json
import os
from pathlib import Path
import runpy
import shlex
import shutil
import stat
import subprocess
import sys
import tarfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
ARCHIVE = ROOT / "dist/compat/rootfs.cpio"
KERNEL = "linux-image-6.1.0-50-cloud-arm64"
# Same binary as in the pinned Bookworm arm64 Packages.xz.
PACKAGE_HASH = "9d41a53f5d687ae1a33cf546d0ed8be955f72e5f9e97b2b4e45e41dff3353b97"
MEMBER = runpy.run_path(str(ROOT / "scripts/dawn_archive.py"))["_member"]
PREFIX = "opt/kagiroi/pkg/trial"

# Lives exclusively inside the initramfs. The initial /dev/console is supplied
# below, before devtmpfs takes over. No writable volume or network is attached.
INIT = b'''#!/usr/bin/python3.11 -ISB
import os, sys
if os.getpid() != 1 or os.uname().sysname != 'Linux' or os.uname().machine != 'aarch64':
    sys.exit(127)
import ctypes
libc = ctypes.CDLL(None, use_errno=True)
def mount(kind, point):
    if libc.mount(kind, point, kind, ctypes.c_ulong(0), None):
        raise OSError(ctypes.get_errno(), kind)
try:
    mount(b'proc', b'/proc')
    mount(b'devtmpfs', b'/dev')
    mount(b'sysfs', b'/sys')
    os.makedirs('/dev/pts', exist_ok=True)
    mount(b'devpts', b'/dev/pts')
    os.makedirs('/dev/shm', exist_ok=True)
    mount(b'tmpfs', b'/dev/shm')
    print('LINUX_REFERENCE_BEGIN', os.uname().release, flush=True)
    pid = os.fork()
    if pid == 0:
        try:
            os.chdir('/')
            os.execve('/usr/bin/python3.11',
                      ['python3.11', '-I', '-S', '-B', '-u', '/opt/kagiroi/pkg/trial/guest.py'],
                      {'PATH':'/usr/bin:/bin', 'HOME':'/home', 'LC_ALL':'C', 'TZ':'UTC'})
        finally:
            os._exit(127)
    while True:
        which, status = os.waitpid(-1, 0)
        if which == pid:
            print('LINUX_REFERENCE_END', os.waitstatus_to_exitcode(status), flush=True)
            break
except BaseException:
    import traceback
    traceback.print_exc()
finally:
    sys.stdout.flush()
    sys.stderr.flush()
    os.sync()
    libc.reboot(0x4321fedc)
    raise RuntimeError('power off failed')
'''


def sha(data):
    return hashlib.sha256(data).hexdigest()


def image(deb):
    source = deb.read_bytes()
    if sha(source) != PACKAGE_HASH:
        raise ValueError("unexpected Debian kernel package")
    data = subprocess.run(["bsdtar", "-xOf", "-", "data.tar.xz"], input=source,
                          stdout=subprocess.PIPE, check=True).stdout
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:xz") as package:
        raw = package.extractfile("./boot/vmlinuz-6.1.0-50-cloud-arm64").read()
    if raw[56:60] != b"ARM\x64":
        raise ValueError("expected a bootable AArch64 Image")
    return raw


def append(target, folder):
    table = {}
    def add(name, mode, data=b""):
        entry = MEMBER(len(table) + 1, os.fsencode(name), data, mode)
        if name == "dev/console":
            # c_rdevmajor and c_rdevminor for the physical console (5, 1).
            entry = entry[:78] + b"0000000500000001" + entry[94:]
        target.write(entry)
        table[name] = dict(size=len(data), mode=oct(mode), sha256=sha(data))
    add("dev/console", stat.S_IFCHR | 0o600)
    add("reference-init", stat.S_IFREG | 0o755, INIT)
    add("opt/kagiroi/pkg", stat.S_IFDIR | 0o755)
    add(PREFIX, stat.S_IFDIR | 0o755)
    for item in sorted(folder.rglob("*")):
        dst = PREFIX + "/" + item.relative_to(folder).as_posix()
        mode = item.lstat().st_mode
        if stat.S_ISDIR(mode):
            add(dst, stat.S_IFDIR | 0o755)
        elif stat.S_ISREG(mode):
            data = item.read_bytes()
            executable = mode & 0o111 or data.startswith((b"\x7fELF", b"#!"))
            add(dst, stat.S_IFREG | (0o755 if executable else 0o644), data)
        else:
            raise ValueError(f"only regular files and directories accepted: {item}")
    add("TRAILER!!!", 0)
    target.write(bytes(-target.tell() % 512))
    return table


def ramdisk(path, archive, expected, folder, *, clone=None):
    """Give each trial an independent inode and verify the exact prefix it will boot."""
    if clone is None:
        clone = runpy.run_path(str(ROOT / "scripts/kagiroi_parallel_workspace.py"))["clone_file"]
    with archive.open("rb") as src:
        original = os.fstat(src.fileno())
        if not clone(src.fileno(), path):
            with path.open("xb") as dst:
                shutil.copyfileobj(src, dst, 1 << 20)
    fd = os.open(path, os.O_RDWR | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "r+b") as dst:
        current = os.fstat(fd)
        if (not stat.S_ISREG(current.st_mode) or current.st_nlink != 1
                or os.path.samestat(current, original)):
            raise ValueError("shared reference ramdisk")
        size = current.st_size
        if size == 0 or size % 4:
            raise ValueError("unaligned or empty rootfs")
        if hashlib.file_digest(dst, "sha256").hexdigest() != expected:
            raise ValueError("base CPIO digest mismatch")
        dst.seek(size)
        return size, append(dst, folder)


def prepare(source, output, cache):
    tools = runpy.run_path(str(ROOT / "scripts/build_compat_rootfs.py"))
    packages = tools["parse_packages"](tools["cpp_packages"](tools["DEFAULT_CACHE"]))
    if packages[KERNEL]["SHA256"] != PACKAGE_HASH:
        raise ValueError("reference kernel changed")
    deb = tools["download_pkg"](packages, KERNEL, cache)
    source, output = source.resolve(strict=True), output.resolve()
    if not (source / "guest.py").is_file() or source in output.parents:
        raise ValueError("input requires guest.py and a separate output directory")
    if "," in str(output):
        raise ValueError("commas are reserved in QEMU options")
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    kernel, initrd = output / "Image", output / "initrd.cpio"
    raw = image(deb)
    kernel.write_bytes(raw)
    base = ARCHIVE.with_suffix(".cpio.sha256").read_text().split()[0]
    appended_at, files = ramdisk(initrd, ARCHIVE, base, source)
    total = hashlib.sha256()
    with initrd.open("rb") as src:
        for block in iter(lambda: src.read(1 << 20), b""):
            total.update(block)
    qemu = shutil.which("qemu-system-aarch64") or "/opt/homebrew/bin/qemu-system-aarch64"
    argv = ["out/broker/bin/kagiroi-broker", "--scope", "linux-ref-" + total.hexdigest()[:12],
            "--execution-class", "authority-free-local-diagnostic", "--timeout-secs", "900", "--",
            qemu, "-M", "virt,gic-version=3", "-accel", "hvf", "-cpu", "host", "-m", "2G",
            "-smp", "2", "-nographic", "-monitor", "none", "-nic", "none", "-no-reboot",
            "-serial", "file:" + str(output / "serial.log"), "-kernel", str(kernel),
            "-initrd", str(initrd), "-append", "console=ttyAMA0,115200 rdinit=/reference-init panic=1 quiet"]
    record = dict(kernel_deb=deb.name, kernel_deb_sha256=PACKAGE_HASH, image_sha256=sha(raw),
                  rootfs_sha256=base, appended_at=appended_at, files=files,
                  initrd_sha256=total.hexdigest(), role="diagnostic_fallback",
                  acceptance_eligible=False, release_proof=False)
    for filename, value in [("argv.json", argv), ("inputs.json", record)]:
        (output / filename).write_text(json.dumps(value, indent=2, sort_keys=True) + "\n")
    print(shlex.join(argv))


def check_reference(work):
    """Compare two diagnostic reference runs without changing the locked values."""
    from bundle import corpus, public_cases
    data = corpus()
    config = json.loads((work / "payload/trial.json").read_bytes())
    if config["role"] != "reference" or config["cases"] != list(public_cases(data, "reference")):
        raise ValueError("unexpected reference inputs")
    folder = work / "linux"
    inputs = json.loads((folder / "inputs.json").read_bytes())
    if (inputs["kernel_deb_sha256"] != PACKAGE_HASH
            or inputs["rootfs_sha256"] != data["rootfs"]
            or sha((folder / "Image").read_bytes()) != inputs["image_sha256"]
            or sha((folder / "initrd.cpio").read_bytes()) != inputs["initrd_sha256"]):
        raise ValueError("reference image mismatch")
    lines = (folder / "serial.log").read_text().splitlines()
    start = "LINUX_REFERENCE_BEGIN 6.1.0-50-cloud-arm64"
    if lines.count(start) != 1 or lines.count("LINUX_REFERENCE_END 0") != 1:
        raise ValueError("incomplete Linux reference")
    observed = [line for line in lines[lines.index(start)+1:lines.index("LINUX_REFERENCE_END 0")]
                if line.startswith("REFERENCE ")]
    expected = []
    for n in range(2):
        for case in sum(data["sets"].values(), []):
            value = case.get("file_expected", case["expected"])
            expected.append("REFERENCE %d %s %s" % (
                n, case["command"], json.dumps(value, sort_keys=True, separators=(",", ":"))))
    if observed != expected:
        raise ValueError("reference differs from locked probes")
    print("Linux reference diagnostic: two matching observations per case")


if __name__ == "__main__":
    import argparse
    sys.path.insert(0, str(HERE))
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("work", type=Path)
    check_reference(parser.parse_args().work)
