#!/usr/bin/env python3
"""Run Dawn with one explicitly selected physical macOS FIDO HID interface."""
import argparse
import json
import os
from pathlib import Path
import platform
import re
import shutil
import stat
import subprocess
import tempfile
import sys
import time

# Isolated Python omits the script directory. Keep the standard library first.
if sys.flags.isolated:
    sys.path.append(str(Path(__file__).resolve().parent))
from kagiroi_dawn_record import Qmp, RecordError, text_events, type_line

ROOT = Path(__file__).resolve().parents[1]
HOST = ROOT / "tools" / "dawn_fido_host"
PORT = "tech.kagiroi.fido.v1"
# The display when --res names none: libos_common's DisplaySize::DEFAULT.
DEFAULT_SIZE = (1280, 720)


def display_size(text):
    """A display size from "WIDTHxHEIGHT"."""
    pair = text.split("x")
    if len(pair) != 2 or not all(v.isascii() and v.isdigit() and len(v) <= 5 for v in pair):
        raise argparse.ArgumentTypeError("expected WIDTHxHEIGHT, for example 1920x1080")
    width, height = int(pair[0]), int(pair[1])
    if width < 320 or height < 200:
        raise argparse.ArgumentTypeError("the display is at least 320x200")
    return width, height


def owner_disk(path, *, may_create):
    # xtask creates a fresh disk with O_EXCL and mode 0600. Give QEMU a
    # pathname which no other local account can replace between the two opens.
    path = path.absolute()
    if may_create:
        path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    parent = path.parent.resolve(strict=True)
    for directory in (parent, *parent.parents):
        info = directory.stat()
        if info.st_uid not in (0, os.getuid()) or (
                info.st_mode & 0o022 and not (directory != parent and info.st_uid == 0 and
                                               info.st_mode & stat.S_ISVTX)):
            raise ValueError("a different account can replace the guest disk pathname")
    path = parent / path.name
    try:
        info = path.lstat()
    except FileNotFoundError:
        if may_create:
            return path, None
        raise
    if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or
            stat.S_IMODE(info.st_mode) != 0o600 or info.st_nlink != 1):
        raise ValueError("the guest disk must be a singly linked, owner-only (0600) regular file")
    return path, (info.st_dev, info.st_ino)


def session_observation(port, relay_log, flight_status, metadata):
    try:
        boot = json.loads(metadata.read_bytes())
    except (OSError, ValueError):
        boot = {}
    expected_port = f"socket,id=dawnfidolink,path={port}"
    boot_id = boot.get("boot_id") if expected_port in boot.get("qemu_args", []) else None
    # The relay emits one fixed line after a complete successful assertion
    # response crossed the private QEMU connection. Nothing from the PTY,
    # raw HID traffic, browser or auth store is consumed by this diagnostic.
    with relay_log.open("rb") as source:
        forwarded = any(line == b"physical_assertion_success_response_forwarded\n" for line in source)
    return dict(schema="kagiroi.dawn.physical_key_session.v1", role="diagnostic_fallback",
                acceptance_eligible=False, release_proof=False, boot_id=boot_id,
                qemu_exit=flight_status, physical_assertion_response_forwarded=forwarded)


def number(text):
    value = int(text, 0)
    if not 0 < value <= 0xffffffff:
        raise argparse.ArgumentTypeError("expected a positive USB identifier")
    return value


def package_argument(supplied):
    target = supplied.resolve(strict=True)
    manifest = ROOT / "dist/compat/rootfs.packages.txt"
    if manifest.is_file():
        sources = [Path(line.removeprefix("codex_native_package="))
                   for line in manifest.read_text().splitlines() if line.startswith("codex_native_package=")]
        if len(sources) == 1 and (ROOT / sources[0]).resolve() == target:
            return sources[0]
    return target


def run_guest_probe(command, directory, port, relay_log):
    monitor = directory / "probe-qmp"
    command.extend(["--qemu-extra=-qmp", f"--qemu-extra=unix:{monitor},server=on,wait=off"])
    metadata = ROOT / "out/logs/run-meta.json"
    guest_marker = b"[FIDO][GUEST_PROBE] init_nonce_ok=1 get_info_status=0 complete=1"
    host_marker = b"physical_key_answered_guest_init_and_getinfo"
    guest_ok = False
    host_ok = False
    boot_id = None
    offset = 0
    tail = b""
    with subprocess.Popen(command, cwd=ROOT) as flight:
        while flight.poll() is None:
            if monitor.is_socket():
                try:
                    current = json.loads(metadata.read_bytes())
                except (FileNotFoundError, ValueError):
                    current = {}
                if f"socket,id=dawnfidolink,path={port}" in current.get("qemu_args", []):
                    if boot_id != current["boot_id"]:
                        boot_id, offset, tail = current["boot_id"], 0, b""
                        guest_ok = False
                    if not guest_ok:
                        try:
                            with (ROOT / current["serial_log"]).open("rb") as source:
                                source.seek(offset)
                                data = tail + source.read(512 * 1024)
                                offset = source.tell()
                                tail = data[-len(guest_marker):]
                                guest_ok = guest_marker in data
                        except FileNotFoundError:
                            pass
                    host_ok = host_marker in relay_log.read_bytes().splitlines()
                    if guest_ok and host_ok:
                        try:
                            monitor_client = Qmp(monitor)
                            try:
                                monitor_client.command("quit")
                            finally:
                                monitor_client.stream.close()
                                monitor_client.socket.close()
                        except (RecordError, OSError):
                            pass
                        break
            time.sleep(0.25)
        status = flight.wait()
    print(json.dumps(dict(boot_id=boot_id, guest_init_and_getinfo=guest_ok,
                          physical_response=host_ok, role="diagnostic_fallback",
                          acceptance_eligible=False, release_proof=False)))
    return status or int(not (guest_ok and host_ok))


def prompt_and_form(address, body):
    # OCR only gates the handoff. The operator also checks the browser origin.
    address = "".join(address.lower().split())
    official = re.match(r"^[^a-z0-9/.:_-]*(?:https://)?auth\.openai\.com(?:/|$)", address)
    # The toolbar may put a site-information glyph directly before the host.
    return bool(official and ("continue" in body or "続ける" in body) and
                ("email" in body or "メールアドレス" in body))


def official_form_visible(pixels, read_text, size=DEFAULT_SIZE, read_words=None):
    if tuple(size) == DEFAULT_SIZE:
        # Between the panels of the 1280x720 desktop the site-controls glyph
        # ends at x=200. Text starts at x=214. Keep every address character,
        # including its left edge.
        address = read_text(pixels, "crop=480:50:205:84", 11)
        body = read_text(pixels, "crop=848:521:64:149", 11)
        if prompt_and_form(address, body):
            return True
    # Where the browser stands depends on the display and on the shell's
    # layout, so no fixed region holds its address bar: look for it.
    return read_words is not None and official_form_found(read_words(pixels))


# Where the page stands relative to the first address character, taken from
# the 1280x720 regions above: the page reaches this far left, right and below.
PAGE_LEFT, PAGE_RIGHT, PAGE_BELOW = 150, 710, 590


def official_form_found(words):
    """Whether one address bar anywhere on the screen names the official host
    above the visible form. `words` are (text, left, top, right, bottom, line,
    light) in screen pixels; `light` says the word stands on a light ground,
    as in the browser's toolbar and unlike a terminal that printed the URL."""
    lines = {}
    for word in words:
        lines.setdefault(word[5], []).append(word)
    for line in lines.values():
        line.sort(key=lambda word: word[1])
        if not all(word[6] for word in line):
            continue
        left, top = line[0][1], min(word[2] for word in line)
        bottom = max(word[4] for word in line)
        body = " ".join(word[0] for word in words
                        if bottom <= word[2] < top + PAGE_BELOW and
                        left - PAGE_LEFT <= word[1] and word[3] <= left + PAGE_RIGHT)
        if prompt_and_form(" ".join(word[0] for word in line), body):
            return True
    return False


def screen_words(pixels, size):
    """Every word tesseract reads on the whole screen, with its place."""
    width, height = size
    image = subprocess.run(["ffmpeg", "-nostdin", "-loglevel", "error", "-f", "image2pipe",
        "-c:v", "ppm", "-i", "pipe:0", "-vf", "scale=2*iw:2*ih",
        "-frames:v", "1", "-f", "image2pipe", "-c:v", "png", "pipe:1"],
        input=pixels, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, check=True).stdout
    table = subprocess.run(["tesseract", "stdin", "stdout", "--psm", "11", "tsv"],
        input=image, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        check=True).stdout.decode(errors="replace")
    rgb = pixels.split(b"\n", 3)[3]
    words = []
    for row in table.splitlines()[1:]:
        cells = row.split("\t", 11)
        if len(cells) != 12 or cells[0] != "5" or not cells[11].strip():
            continue
        left, top, wide, high = (int(v) // 2 for v in cells[6:10])
        right, bottom = min(left + max(wide, 1), width), min(top + max(high, 1), height)
        if left >= right or top >= bottom:
            continue
        # The ground of a word: the brighter half of its box decides.
        bright = total = 0
        for y in range(top, bottom, 2):
            start = (y * width + left) * 3
            row_pixels = rgb[start:start + (right - left) * 3]
            total += len(row_pixels) // 3
            bright += sum(1 for i in range(0, len(row_pixels) - 2, 3)
                          if row_pixels[i] + row_pixels[i + 1] + row_pixels[i + 2] >= 384)
        words.append((cells[11].strip().casefold(), left, top, right, bottom,
                      tuple(cells[1:5]), bright * 2 > total))
    return words


def home_rests(pictures):
    """Whether the desktop waits at its home: nothing moves there once it has
    come up, and no screen before it has as many colours as its sky. The
    pictures are the last few of the screen, as PPM."""
    first = pictures[0]
    start = first.index(b"255\n") + 4
    colours = {first[at:at + 3] for at in range(start, len(first) - 2, 3 * 997)}
    return len(pictures) > 2 and len(colours) > 64 and all(one == first for one in pictures)


def prepare_guest_login(command, directory, port, timeout, size=DEFAULT_SIZE):
    monitor = directory / "login-qmp"
    frame = directory / "prelogin.ppm"
    command.extend(["--qemu-extra=-qmp", f"--qemu-extra=unix:{monitor},server=on,wait=off"])
    metadata = ROOT / "out/logs/run-meta.json"
    def text(pixels, region, mode):
        image = subprocess.run(["ffmpeg", "-nostdin", "-loglevel", "error", "-f", "image2pipe",
            "-c:v", "ppm", "-i", "pipe:0", "-vf", region + ",scale=2*iw:2*ih",
            "-frames:v", "1", "-f", "image2pipe", "-c:v", "png", "pipe:1"],
            input=pixels, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, check=True).stdout
        return subprocess.run(["tesseract", "stdin", "stdout", "--psm", str(mode)],
            input=image, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            check=True).stdout.decode(errors="replace").casefold()
    qmp = None
    with subprocess.Popen(command, cwd=ROOT) as flight:
        try:
            deadline = time.monotonic() + 900
            while flight.poll() is None and time.monotonic() < deadline:
                if monitor.is_socket():
                    try:
                        boot = json.loads(metadata.read_bytes())
                    except (ValueError, OSError):
                        boot = {}
                    args = boot.get("qemu_args", [])
                    if (f"socket,id=dawnfidolink,path={port}" in args and
                        f"unix:{monitor},server=on,wait=off" in args and
                        any(a == "-serial" and b == "null" for a,b in zip(args, args[1:]))):
                        qmp = Qmp(monitor)
                        break
                time.sleep(.25)
            if qmp is None:
                raise ValueError("private physical guest monitor did not start")
            submitted = False
            ready = False
            last = []
            deadline = time.monotonic() + min(240, timeout)
            while flight.poll() is None and time.monotonic() < deadline:
                qmp.command("screendump", filename=str(frame))
                try:
                    pixels = frame.read_bytes()
                finally:
                    frame.unlink(missing_ok=True)
                if pixels.split(b"\n",2)[1:2] != [b"%d %d" % tuple(size)]:
                    time.sleep(.4)
                    continue
                if not submitted:
                    last = [*last[-2:], pixels]
                    if "kagi-sh" in "".join(text(pixels,"negate",11).split()):
                        for events in text_events("codex login\n"):
                            qmp.send(events)
                            time.sleep(.035)
                        submitted = True
                    elif home_rests(last):
                        # A desktop with a disk starts at its home; the
                        # terminal comes with the line.
                        type_line(qmp, "codex login", gap=.035)
                        submitted = True
                elif official_form_visible(pixels, text, size, lambda p: screen_words(p, size)):
                    ready = True
                    break
                time.sleep(.4)
            if not ready:
                raise ValueError("official sign-in form was not observed within the preparation window")
            qmp.stream.close()
            qmp.socket.close()
            qmp = None
            monitor.unlink(missing_ok=True)
            print(json.dumps({"schema":"kagiroi.dawn.physical_login_ready.v1",
                "boot_id":boot["boot_id"], "source":boot.get("git_commit"),
                "official_form":True,"guest_timeout_seconds":timeout,
                "role":"diagnostic_fallback","acceptance_eligible":False,"release_proof":False}),flush=True)
            return flight.wait()
        except (OSError, RuntimeError, ValueError, subprocess.SubprocessError):
            if qmp is not None:
                try:
                    qmp.command("quit")
                except (OSError, RuntimeError, ValueError):
                    pass
            raise
        finally:
            frame.unlink(missing_ok=True)
            if qmp is not None:
                qmp.stream.close()
                qmp.socket.close()


def build_host(binary):
    subprocess.run(["clang", "-std=gnu11", "-Wall", "-Wextra", "-Werror", "-O2",
                    HOST / "main.c", HOST / "report_policy.c", "-framework", "IOKit",
                    "-framework", "CoreFoundation", "-framework", "Security", "-o", binary], check=True)


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--vendor", required=True, type=number)
    parser.add_argument("--product", required=True, type=number)
    parser.add_argument("--location", type=number)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--probe-guest", action="store_true", help="Run the fixed guest INIT/GetInfo diagnostic")
    mode.add_argument("--probe", action="store_true", help="Check CTAPHID_INIT on the selected physical key")
    mode.add_argument("--resume-terminal", action="store_true",
                      help="Use an existing private guest disk with the CLI and no browser. "
                           "For a new sign-in, omit this option and use the physical key.")
    parser.add_argument("--dawn-codex-workspace", action="store_true",
                        help="Add the editable hello_world tree and offline Rust build tools to --resume-terminal")
    parser.add_argument("--codex-native-package", type=Path)
    parser.add_argument("--desktop-disk", type=Path)
    parser.add_argument("--session-report", type=Path,
                        help="Create a metadata-only JSON observation after an interactive QEMU run")
    parser.add_argument("--prepare-login", action="store_true",
                        help="Submit codex login and stop observing once the official form is visible")
    parser.add_argument("--headless", action="store_true",
                        help="Use a private local VNC Unix socket for the guest display and keyboard")
    parser.add_argument("--res", type=display_size, default=DEFAULT_SIZE, metavar="WIDTHxHEIGHT",
                        help="Size of the guest display (default 1280x720)")
    parser.add_argument("--smp", type=int, choices=(1, 2, 4), help="Guest CPU count (sign-in: 1, hardware probe: 2)")
    parser.add_argument("--timeout", type=int, help="Guest session length in seconds (probe: 120, desktop: 1800)")
    args = parser.parse_args(argv)
    if args.smp is None:
        args.smp = 2 if args.probe_guest else 1
    if platform.system() != "Darwin" or max(args.vendor, args.product) > 0xffff:
        parser.error("a macOS host and 16-bit vendor/product identifiers are required")
    if not args.probe and (not args.codex_native_package or not args.desktop_disk):
        parser.error("a guest run requires --codex-native-package and --desktop-disk")
    if args.dawn_codex_workspace and not args.resume_terminal:
        parser.error("--dawn-codex-workspace requires --resume-terminal")
    if args.resume_terminal and args.prepare_login:
        parser.error("--resume-terminal cannot prepare a browser login")
    if args.prepare_login and (args.probe or args.probe_guest or
                               not all(shutil.which(x) for x in ("ffmpeg", "tesseract"))):
        parser.error("--prepare-login requires an interactive guest, ffmpeg and tesseract")
    if args.headless and (args.probe or args.probe_guest):
        parser.error("--headless is for interactive guest sign-in")
    if args.session_report and (args.probe or args.probe_guest):
        parser.error("--session-report is for interactive guest sign-in")
    if args.timeout is None:
        args.timeout = 120 if args.probe_guest else 1800
    if not 1 <= args.timeout <= 7200:
        parser.error("--timeout must be between 1 and 7200 seconds")
    return args


def main():
    args = parse_args()
    qemu = None if args.probe else shutil.which("qemu-system-aarch64")
    if not args.probe and not qemu:
        raise SystemExit("qemu-system-aarch64 was not found")
    if args.session_report and (args.session_report.exists() or args.session_report.is_symlink()):
        raise SystemExit("the requested session report already exists")
    if not args.probe:
        package = package_argument(args.codex_native_package)
        disk = args.desktop_disk.absolute()
        if not args.probe_guest:
            disk, prior_disk = owner_disk(disk, may_create=not args.resume_terminal)
    key = [hex(args.vendor), hex(args.product)]
    if args.location:
        key.append(hex(args.location))
    with tempfile.TemporaryDirectory(prefix="dawn-fido-", dir="/tmp") as private:
        folder = Path(private)
        binary, port = folder / "host", folder / "port"
        build_host(binary)
        if args.probe:
            return subprocess.run([binary, "--probe", *key]).returncode
        relay_args = ["--diagnostic-socket", port] if args.probe_guest else ["--qemu-socket", port, Path(qemu).resolve()]
        relay_log = folder / "probe-host.log"
        with relay_log.open("wb") as output:
            relay = subprocess.Popen([binary, *relay_args, *key], stdout=output)
        try:
            deadline = time.monotonic() + 8
            while not port.is_socket():
                if relay.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError("the selected FIDO interface could not open its local port")
                time.sleep(0.05)
            # The desktop profile uses PCI input. QEMU rejects two devices on the
            # same fixed MMIO bus. Port 1 uses the console's dedicated queues 4/5.
            extra = ["-global", "virtio-mmio.force-legacy=false",
                     "-fw_cfg", "name=opt/kagiroi/fido_transport,string=mmio6-port1-v1",
                     "-chardev", f"socket,id=dawnfidolink,path={port}",
                     "-device", "virtio-serial-device,id=dawnfidobus,bus=virtio-mmio-bus.6,max_ports=2",
                     "-device", f"virtserialport,id=dawnfido,bus=dawnfidobus.0,nr=1,chardev=dawnfidolink,name={PORT}"]
            if args.probe_guest:
                extra.extend(["-fw_cfg", "name=opt/kagiroi/fido_probe,string=init-getinfo-v1"])
            command = [ROOT / "out/broker/bin/kagiroi-broker", "--scope", "dawn-physical-fido",
                       "--execution-class", "authority-free-local-diagnostic",
                       "--timeout-secs", str(args.timeout + 900), "--",
                       "cargo", "run", "--package", "xtask", "--", "--arch", "aarch64",
                       *([] if args.probe_guest else ["--displayos-features", "dawn-owner-store"]), "run",
                       "--desktop", "--desktop-renderer", "cpu", "--smp", str(args.smp), "--with-net",
                       *([] if args.resume_terminal else ["--dawn-browser", "chromium"]),
                       *(["--dawn-codex-workspace"] if args.dawn_codex_workspace else []),
                       "--codex-native-package", package,
                       "--desktop-disk", disk,
                       "--timeout", str(args.timeout)]
            # The display and the coordinates checked below must agree.
            command.extend(["--res", "%dx%d" % args.res])
            if args.headless:
                display = folder / "display.sock"
                # Use the human desktop profile with a windowless display.
                # The separate xtask --headless profile also runs serial boot commands.
                command.extend(["--display-backend", f"vnc=unix:{display}"])
                print(f"Private guest VNC socket: {display}", flush=True)
            command.extend(f"--qemu-extra={item}" for item in extra)
            if args.probe_guest:
                return run_guest_probe(command, folder, port, relay_log)
            if args.prepare_login:
                result = subprocess.CompletedProcess(command, prepare_guest_login(command, folder, port, args.timeout, args.res))
            else:
                result = subprocess.run(command, cwd=ROOT)
            report = session_observation(port, relay_log, result.returncode,
                                         ROOT / "out/logs/run-meta.json")
            try:
                _, current_disk = owner_disk(disk, may_create=False)
            except (OSError, ValueError):
                current_disk = None
            report.update(disk_owner_only=bool(current_disk),
                          disk_device=current_disk[0] if current_disk else None,
                          disk_inode=current_disk[1] if current_disk else None,
                          reused_selected_disk=bool(current_disk and current_disk == prior_disk))
            encoded = json.dumps(report, sort_keys=True)
            print(encoded, flush=True)
            if args.session_report:
                with open(args.session_report, "x", encoding="utf-8",
                          opener=lambda path, flags: os.open(path, flags, 0o600)) as output:
                    output.write(encoded + "\n")
            return result.returncode or (relay.poll() or 0)
        finally:
            if relay.poll() is None:
                relay.terminate()
            relay.wait(timeout=5)


if __name__ == "__main__":
    raise SystemExit(main())
