# SPDX-License-Identifier: Apache-2.0
"""Windows Subsystem for Kagiroi. Guest CLI for the installed PE collection.

The catalog is generated from the checked rootfs inputs. Programs outside
this image, path arguments to the runner and arbitrary Wine switches are
not part of this launcher. App output is always a development diagnostic.
"""
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import select
import socket
import stat
import struct
import subprocess
import sys
import tempfile
import time

CATALOG = Path("/opt/kagiroi/wsk.json")
DATA = Path("/usr/share/kagiroi/x64")
KAPP = Path("/usr/local/bin/kapp")
CHROME = "/usr/bin/winchrome"
LOADER = Path("/usr/lib/wine/wine64-pie")
APP = Path("/opt/kagiroi/windows-arm64")
CHROMIUM = Path("/opt/kagiroi/chromium-arm64")
WINDOW_PAGE = Path("/opt/kagiroi/Dawn.html")
RENDER_PAGE = ("<!doctype html><title>WSK</title><style>body{background:#102437;color:#8de8d7;"
               "font:48px sans-serif;text-align:center;margin-top:18vh}</style>"
               "<main>Kagiroi</main><script>document.querySelector('main').append("
               "' / Windows ARM64 / '+[3,7,11].reduce((sum,n)=>sum+n*n,0))</script>")
MD4C = "98288902306dbb39c1fc42f145e3446af38dac82dd1bffb63666bb7c60b03302"
TITLE = "WSK   /   Windows Subsystem for Kagiroi"


ARM_FILES = Path("/opt/kagiroi/wsk-arm64")
ARM_LIMIT = 256 << 20


def arm_paths(files, entries):
    """Validate the same portable names in the builder and at launch."""
    if not isinstance(files, dict) or not 0 < len(files) <= 256 or not isinstance(entries, list) or not entries:
        raise ValueError("expected an ARM64 directory with at least one program")
    used = {}
    total = 0
    for name, item in files.items():
        if not isinstance(name, str) or not name or len(name) > 220:
            raise ValueError("invalid Windows path")
        parts = name.split("/")
        for i, part in enumerate(parts):
            if (not part or part[0] in ". " or part[-1] in ". " or not part.isprintable()
                    or any(c in part for c in '<>:"\\|?*')
                    or re.fullmatch(r"(?:con|nul|aux|prn|com[1-9]|lpt[1-9])", part.split(".")[0].rstrip(), re.I)):
                raise ValueError(f"invalid Windows path: {name!r}")
            path = "/".join(parts[:i + 1])
            ident = (path, i + 1 == len(parts))
            if used.setdefault(path.casefold(), ident) != ident:
                raise ValueError("ambiguous Windows path")
        if (not isinstance(item, dict) or set(item) != {"size", "sha256"} or type(item["size"]) is not int
                or item["size"] < 0 or not isinstance(item["sha256"], str)
                or not re.fullmatch(r"[0-9a-f]{64}", item["sha256"])):
            raise ValueError("invalid ARM64 file identity")
        total += item["size"]
    if total > ARM_LIMIT:
        raise ValueError("Windows application files exceed 256 MiB")
    result = {}
    for entry in entries:
        if not isinstance(entry, str) or entry not in files or not entry.lower().endswith(".exe"):
            raise ValueError("expected an installed ARM64 EXE")
        key = Path(entry).name.casefold()
        if key in result or key == "chrome.exe" or key[0] == "-":
            raise ValueError("ambiguous or reserved Windows program")
        result[key] = entry
    return result


def verified(path, expected):
    if not path.is_file() or path.resolve() != path:
        raise ValueError(f"missing installed file: {path.name}")
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1 << 20), b""):
            digest.update(chunk)
    if digest.hexdigest() != expected:
        raise ValueError(f"installed file changed: {path.name}")


def programs(catalog):
    if catalog["schema"] != "kagiroi.wsk.v1":
        raise ValueError("unsupported Windows catalog")
    entries = {}
    if catalog["chrome"]:
        entries["chrome.exe"] = ("chrome.exe", "ARM64", None)
    for name, digest in catalog["console"].items():
        if (not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.+-]{0,39}", name)
                or not re.fullmatch(r"[0-9a-f]{64}", digest) or name.lower() in entries):
            raise ValueError("invalid or ambiguous Windows program")
        entries[name.lower()] = (name, "x64", digest)
    if "arm64" in catalog:
        group = catalog["arm64"]
        for key, entry in arm_paths(group["files"], group["entries"]).items():
            if key in entries:
                raise ValueError("ambiguous Windows program")
            entries[key] = (Path(entry).name, "ARM64", group["files"][entry]["sha256"])
    return entries


def arm_path(name):
    return "Z:" + str(ARM_FILES / name).replace("/", "\\")


def arm_command(group, item, args):
    name, _, digest = item
    entry = arm_paths(group["files"], group["entries"])[name.casefold()]
    # Resolve only explicitly requested package files. Never rewrite
    # literal arguments, even if a command happens to name a file.
    inputs = []
    while args[:1] == ["--file"]:
        if len(args) < 2 or args[1] not in group["files"]:
            raise ValueError("expected an installed ARM64 input file")
        inputs.append(arm_path(args[1]))
        args = args[2:]
    if args and args[0] != "--":
        raise ValueError("expected -- before Windows application arguments")
    if group["files"][entry]["sha256"] != digest:
        raise ValueError("installed program identity changed")
    return [str(LOADER), arm_path(entry), *inputs, *args[1:]]


def verify_arm(group):
    verified(LOADER, group["loader"])
    for path, item in group["files"].items():
        verified(ARM_FILES / path, item["sha256"])


def arm_prefix(group):
    # Programs packaged together are a single installation. Reuse their
    # environment, but never share a browser or another package's state.
    data = json.dumps(group, sort_keys=True, separators=(",", ":")).encode()
    return "/tmp/kagiroi-app-" + hashlib.sha256(data).hexdigest()[:24]


def command(catalog, item, args):
    name, machine, digest = item
    if machine == "ARM64":
        if digest is not None:
            group = catalog["arm64"]
            argv = arm_command(group, item, args)
            verify_arm(group)
            return argv
        if args:
            raise ValueError("the Chrome test only opens the bundled local page")
        verify_browser(catalog, chromium=False)
        return [CHROME, "page"]
    argv = [str(KAPP), name]
    libraries = {n.lower(): n for n in catalog["libraries"]}
    while args[:1] == ["--lib"]:
        library = libraries.pop(args[1].lower(), None) if len(args) > 1 else None
        if not library or not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.+-]{0,123}\.dll", library, re.I):
            raise ValueError("expected a distinct installed DLL")
        verified(DATA / library, catalog["libraries"][library])
        argv.extend(("--lib", library))
        args = args[2:]
    inputs = {n.lower(): n for n in catalog.get("inputs", {})}
    if len(inputs) != len(catalog.get("inputs", {})):
        raise ValueError("ambiguous installed inputs")
    while args[:1] == ["--file"]:
        sample = inputs.pop(args[1].lower(), None) if len(args) > 1 else None
        if not sample or not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.+-]{0,127}", sample):
            raise ValueError("expected a distinct installed input")
        path = DATA / "inputs" / sample
        verified(path, catalog["inputs"][sample])
        argv.extend(("--file", str(path)))
        args = args[2:]
    if args[:1] == ["--text"] and len(args) >= 2:
        argv.extend(args[:2])
        args = args[2:]
    else:
        argv.append("--no-input")
    if args:
        if args[0] != "--":
            raise ValueError("expected [--text TEXT] [-- APP_ARGUMENTS]")
        argv.extend(args)
    verified(KAPP, catalog["runner"])
    verified(DATA / name, digest)
    return argv


def probe(catalog, item):
    name, machine, digest = item
    result = {"program": name, "machine": machine, "state": "untested", "exit": None}
    # Checking a collection must never auto-start an unknown console program.
    if (machine == "x64" and digest != MD4C) or (machine == "ARM64" and digest is not None):
        return result
    args = ["--text", "# Kagiroi &amp; Dawn"] if machine == "x64" else []
    try:
        run = subprocess.run(command(catalog, item, args), stdin=subprocess.DEVNULL,
                             capture_output=True, timeout=45)
    except subprocess.TimeoutExpired:
        return dict(result, state="timeout")
    except (OSError, ValueError):
        return dict(result, state="unavailable")
    result["exit"] = run.returncode
    if run.returncode:
        result["state"] = "failed"
        if machine == "ARM64" and b"failed to map the shared user data: c000000d" in run.stderr:
            result["state"] = "shared-page-blocked"
    elif machine == "x64":
        result["state"] = ("html-ok" if run.stdout == b"<h1>Kagiroi &amp; Dawn</h1>\r\n"
                           else "unexpected-output")
    else:
        result["state"] = ("dom-ok" if b"<title>Dawn</title>" in run.stdout
                           and b"<p>Kagiroi Windows ARM64</p>" in run.stdout else "unexpected-output")
    return result


def private_directory(directory):
    directory.mkdir(mode=0o700, exist_ok=True)
    info = directory.lstat()
    if (not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid()
            or info.st_mode & 0o077 or directory.resolve() != directory):
        raise ValueError("expected a private Windows working directory")
    return directory


def work_directory(group):
    # Keep guest-created documents separate from read-only package files
    # and from Wine's own registry, system and drive directories.
    return private_directory(Path(arm_prefix(group) + "-work"))


def gui_prefix(prefix, display, *, browser=False):
    # This Xwayland has no X11 window manager. Wine must draw the whole
    # frame, otherwise it subtracts a title bar no one will ever supply.
    folder = private_directory(Path(prefix + "-gui-" + display[1:]))
    registry = folder / "user.reg"
    try:
        fd = os.open(registry, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    except FileExistsError:
        info = registry.lstat()
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_nlink != 1:
            raise ValueError("expected a private Wine registry")
    else:
        with os.fdopen(fd, "wb") as stream:
            stream.write(b'WINE REGISTRY Version 2\n\n[Software\\\\Wine\\\\X11 Driver]\n'
                         b'"Managed"="N"\n"Decorated"="N"\n')
            # The standalone X11 tray otherwise sits on the first tab. Other
            # applications can depend on the tray to restore their windows.
            if browser:
                stream.write(b'"ShowSystray"="N"\n')
    return str(folder)


def desktop_bounds():
    # Xwayland's root covers the output. Ask xdg-shell v4 for the *usable*
    # size on every launch, before opening the display.
    # No buffer is attached, so the probe can never become a visible window.
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(3)
        connection.connect("/run/user/0/wayland-0")
        return configure_bounds(connection)


def configure_bounds(connection):
    deadline = time.monotonic() + 3

    def send(obj, op, body=b""):
        connection.sendall(struct.pack("<IHH", obj, op, 8 + len(body)) + body)

    def read(size):
        data = bytearray()
        while len(data) < size:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise ValueError("Wayland configuration timed out")
            connection.settimeout(remaining)
            block = connection.recv(size - len(data))
            if not block:
                raise ValueError("incomplete Wayland configuration")
            data.extend(block)
        return bytes(data)

    # Object ids are local to this short-lived connection.
    display, registry, sync, compositor, shell, surface, xdg, top = range(1, 9)
    output, manager, logical = range(9, 12)
    send(display, 1, struct.pack("<I", registry))
    send(display, 0, struct.pack("<I", sync))
    interfaces = {}

    def bind(name, version, target):
        data = interfaces.get(name)
        if not data or struct.unpack("<I", data[-4:])[0] < version:
            raise ValueError("missing or unsupported Wayland interface")
        send(registry, 0, data[:-4] + struct.pack("<II", version, target))

    bounds = extent = None
    scaled = False
    configured = False
    for _ in range(128):
        obj, op, size = struct.unpack("<IHH", read(8))
        if not 8 <= size <= 4096 or size % 4:
            raise ValueError("invalid Wayland event length")
        body = read(size - 8)
        if obj == display and op == 0:
            raise ValueError("Wayland rejected the size request")
        if not configured and obj == registry and op == 0 and len(body) >= 12:
            length = struct.unpack_from("<I", body, 4)[0]
            if len(body) != 12 + (length + 3) // 4 * 4:
                raise ValueError("invalid Wayland interface")
            interfaces.setdefault(body[8:8 + length], body)
        elif obj == sync and op == 0:
            if configured or len(body) != 4:
                raise ValueError("invalid Wayland callback")
            bind(b"wl_compositor\0", 1, compositor)
            bind(b"xdg_wm_base\0", 4, shell)
            # At fractional scales the nested X screen can be smaller than
            # the work area. Request its logical mode before the configure.
            scaled = b"zxdg_output_manager_v1\0" in interfaces
            if scaled:
                bind(b"wl_output\0", 2, output)
                bind(b"zxdg_output_manager_v1\0", 1, manager)
                send(manager, 1, struct.pack("<II", logical, output))
            send(compositor, 0, struct.pack("<I", surface))
            send(shell, 2, struct.pack("<II", xdg, surface))
            send(xdg, 1, struct.pack("<I", top))
            send(surface, 6)
            configured = True
        elif obj == shell and op == 0 and len(body) == 4:
            send(shell, 3, body)  # pong
        elif configured and scaled and obj == logical and op == 1 and len(body) == 8:
            extent = struct.unpack("<ii", body)
        elif configured and obj == top and op == 2 and len(body) == 8:
            bounds = struct.unpack("<ii", body)
        elif configured and obj == xdg and op == 0 and len(body) == 4:
            send(xdg, 4, body)  # ack_configure
            for target in (top, xdg, surface, shell):
                send(target, 0)
            if scaled:
                send(logical, 0)
                send(manager, 0)
            sizes = (bounds, extent) if scaled else (bounds,)
            if not all(pair and all(0 < value <= 32767 for value in pair) for pair in sizes):
                raise ValueError("no usable desktop bounds")
            return tuple(map(min, zip(*sizes)))
    raise ValueError("too many Wayland configuration events")


def wait_for_helpers(env, reader, timeout=8, *, server=None):
    # Some guest filesystems do not wait on Wine's advisory lock. The
    # anonymous pipe carries no data. EOF also covers helpers inherited
    # from earlier commands in this invocation, without watching PIDs.
    deadline = time.monotonic() + timeout
    poller = select.poll()
    poller.register(reader, select.POLLIN)
    # A launcher can return while its actual window remains in a child
    # process. Keep that display alive for the lifetime of the writers.
    if server is not None:
        while server.poll() is None:
            for _, event in poller.poll(250):
                if event & select.POLLHUP or (event & select.POLLIN and not os.read(reader, 1)):
                    subprocess.run([env["WINESERVER"], "-w"], env=env, timeout=timeout, check=True)
                    return
                raise ValueError("unexpected Wine lifetime event")
        raise ValueError("Xwayland exited before the application closed")
    try:
        subprocess.run([env["WINESERVER"], "-w"], env=env, timeout=timeout, check=True)
        for _, event in poller.poll(max(0, int((deadline - time.monotonic()) * 1000))):
            if event & select.POLLHUP or (event & select.POLLIN and not os.read(reader, 1)):
                return
    except (subprocess.TimeoutExpired, subprocess.CalledProcessError, OSError):
        pass
    print("wsk: Wine helper shutdown not confirmed", file=sys.stderr)


def display_number(reader):
    # Xwayland sends the selected display number when it can accept clients.
    poller = select.poll()
    poller.register(reader, select.POLLIN)
    deadline = time.monotonic() + 15
    line = b""
    while len(line) < 6 and b"\n" not in line:
        remaining = int((deadline - time.monotonic()) * 1000)
        if remaining <= 0 or not poller.poll(remaining):
            raise ValueError("Xwayland startup timed out")
        block = os.read(reader, 16)
        if not block:
            break
        line += block
    if not re.fullmatch(rb"[0-9]{1,5}\n", line) or int(line) > 65535:
        raise ValueError("Xwayland did not open a display")
    return ":" + str(int(line))


@contextmanager
def window_server():
    # One local, authenticated display for this invocation. Never reuse a
    # caller's display, X authority, Wayland socket or browser prefix.
    with tempfile.TemporaryDirectory(prefix="wsk-x-", dir="/tmp") as tmp:
        auth = Path(tmp) / "Xauthority"
        with os.fdopen(os.open(auth, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb") as stream:
            # FamilyWild, with the display number assigned at server startup.
            stream.write(b"\xff\xff")
            for field in (b"", b"", b"MIT-MAGIC-COOKIE-1", os.urandom(16)):
                stream.write(len(field).to_bytes(2, "big") + field)
        # A new root window has no RESOURCE_MANAGER. Give Xlib a real
        # resource database, private to this display, so font and cursor
        # lookups do not keep retrying a missing ~/.Xdefaults.
        resources = Path(tmp) / "Xresources"
        resources.write_text("Xft.dpi: 96\nXft.antialias: true\nXft.rgba: none\nXcursor.size: 24\n",
                             encoding="ascii")
        runtime = {"XDG_RUNTIME_DIR": "/run/user/0", "WAYLAND_DISPLAY": "wayland-0"}
        reader, writer = os.pipe()
        try:
            try:
                server = subprocess.Popen(
                    ["/usr/bin/Xwayland", "-shm", "-nolisten", "tcp", "-noreset",
                     "-auth", str(auth), "-displayfd", str(writer)],
                    env=dict(runtime, PATH="/usr/bin:/bin", HOME=tmp, LANG="C.UTF-8"),
                    pass_fds=(writer,), stdin=subprocess.DEVNULL)
            finally:
                os.close(writer)
            try:
                display = display_number(reader)
                if server.poll() is not None:
                    raise ValueError("Xwayland exited during startup")
                yield server, dict(runtime, DISPLAY=display, XAUTHORITY=str(auth), XENVIRONMENT=str(resources))
                if server.poll() is not None:
                    raise ValueError("Xwayland exited while the application was running")
            finally:
                if server.poll() is None:
                    server.terminate()
                    try:
                        server.wait(timeout=4)
                    except subprocess.TimeoutExpired:
                        server.kill()
                        server.wait(timeout=4)
        finally:
            os.close(reader)


def wine_environment(prefix):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("WINE", "KAGIROI_WSK_"))
           and k not in ("DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "XAUTHORITY", "XENVIRONMENT")}
    env.update(WINEPREFIX=prefix, WINELOADER=str(LOADER), KAGIROI_WSK_FONTS="1",
               WINESERVER="/usr/lib/wine/wineserver64",
               WINEDLLOVERRIDES="winepulse.drv=", WINEDEBUG="fixme-all")
    return env


def run_window(jobs, entries, env, directory, announce, *, bounds, browser=False):
    with window_server() as (server, display):
        # Wine also reads the screen's EWMH work area when an application
        # maximizes itself. Xwayland's -noreset preserves it between clients.
        width, height = bounds
        subprocess.run(["/usr/bin/xprop", "-root", "-f", "_NET_WORKAREA", "32c",
                        "-set", "_NET_WORKAREA", f"0,0,{width},{height}"],
                       env=display, stdin=subprocess.DEVNULL, timeout=4, check=True)
        env.update(display)
        # Each active display owns a unique local number. Reuse its
        # package-specific registry after the previous instance exits.
        env["WINEPREFIX"] = gui_prefix(env["WINEPREFIX"], display["DISPLAY"], browser=browser)
        return run_jobs(jobs, entries, env, directory, announce, server=server)


def run_arm(group, jobs, *, work=False, announce=False):
    entries = arm_paths(group["files"], group["entries"])
    env = wine_environment(arm_prefix(group))
    directory = work_directory(group) if work else None
    if any(entries[item[0].casefold()] in group.get("gui", []) for item, _ in jobs):
        return run_window(jobs, entries, env, directory, announce, bounds=desktop_bounds())
    env["KAGIROI_WSK_HEADLESS"] = "1"
    return run_jobs(jobs, entries, env, directory, announce)


def verify_browser(catalog, *, chromium):
    profile = catalog["chromium" if chromium else "chrome"]
    if not profile or not re.fullmatch(r"[0-9]+(?:\.[0-9]+){3}", profile["version"]):
        raise ValueError("expected an installed Windows browser")
    root = CHROMIUM if chromium else APP
    libraries = root if chromium else root / profile["version"]
    if not chromium:
        verified(Path(CHROME), profile["launcher"])
    verified(LOADER, profile["loader"])
    verified(root / "chrome.exe", profile["chrome.exe"])
    for name in ("chrome_elf.dll", "chrome.dll"):
        verified(libraries / name, profile[name])
    return root


def browser_window(catalog):
    # Use only a fixed, offline document and the mode belonging to this
    # package. Keep the two browser profiles and their diagnostics separate.
    if bool(catalog.get("chromium")) == bool(catalog.get("chrome")):
        raise ValueError("expected exactly one Windows browser")
    chromium = bool(catalog.get("chromium"))
    root = verify_browser(catalog, chromium=chromium)
    profile = catalog["chromium" if chromium else "chrome"]
    brand = "Chromium" if chromium else "Google Chrome"
    verified(WINDOW_PAGE, hashlib.sha256(RENDER_PAGE.encode()).hexdigest())
    width, height = desktop_bounds()
    print(f"{brand} {profile['version']} ARM64 | local window test only | {width}x{height}", flush=True)
    env = wine_environment(arm_prefix({"browser": brand, "identity": profile}))
    # With --disable-gpu the multiprocess build continuously retries creating
    # a shared GL context under Xwayland. Use its bundled software renderer.
    mode = (["--single-process", "--disable-gpu"] if chromium else
            ["--in-process-gpu", "--use-gl=angle", "--use-angle=swiftshader"])
    argv = [str(LOADER), "Z:" + str(root / "chrome.exe").replace("/", "\\"),
            *mode, "--no-first-run", "--no-default-browser-check",
            "--disable-background-networking", "--disable-sync", "--host-resolver-rules=MAP * ~NOTFOUND",
            "--window-position=0,0", f"--window-size={width},{height}",
            "--user-data-dir=C:\\DawnWindow", "file:///Z:" + str(WINDOW_PAGE)]
    item = ("chrome.exe", "ARM64", profile["chrome.exe"])
    return run_window([(item, argv)], {}, env, root, False, bounds=(width, height), browser=True)


def run_control(args):
    """Wait for the same Wine lifetime as portable jobs, preserving the result."""
    env = dict(os.environ)
    argv = [env["WINELOADER"], *args]
    return run_jobs([(("winchrome", "ARM64", None), argv)], {}, env, Path.cwd(), False)


def run_jobs(jobs, entries, env, directory, announce, *, server=None):
    reader, writer = os.pipe()
    try:
        try:
            for item, argv in jobs:
                name = item[0]
                cwd = directory or (ARM_FILES / entries[name.casefold()]).parent
                if announce:
                    print("wsk: " + name, flush=True)
                result = subprocess.run(argv, cwd=cwd, env=dict(env, PWD=str(cwd)), pass_fds=(writer,))
                code = result.returncode if result.returncode >= 0 else 128 - result.returncode
                if announce:
                    print(f"wsk: {name} exit {code}", flush=True)
                if code:
                    return code
            return 0
        finally:
            os.close(writer)
            wait_for_helpers(env, reader, server=server)
    finally:
        os.close(reader)


def batch(catalog, entries, args, *, work=False):
    requests = [[]]
    for word in args:
        if word == "::":
            requests.append([])
        else:
            requests[-1].append(word)
    jobs = []
    for request in requests:
        item = entries.get(request[0].casefold()) if request else None
        if not item or item[1] != "ARM64" or item[2] is None:
            raise ValueError("expected explicit Windows ARM64 apps separated by ::")
        jobs.append((item, arm_command(catalog["arm64"], item, request[1:])))
    # Validate the entire read-only image once, before any program starts.
    verify_arm(catalog["arm64"])
    return run_arm(catalog["arm64"], jobs, work=work, announce=True)


def main(catalog, args):
    entries = programs(catalog)
    if args in ([], ["list"]):
        print(TITLE)
        for name, machine, digest in entries.values():
            detail = "Wine  /  offline page test" if machine == "ARM64" else "kapp  /  Windows console"
            if machine == "ARM64" and digest is not None:
                window = any(Path(e).name.casefold() == name.casefold() for e in catalog["arm64"].get("gui", []))
                detail = ("Wine  /  window (experimental)" if window else "Wine  /  Windows application")
                detail += "  [--file PATH] [-- ARGS]"
            print(f"  {name:<23} {machine:<6}  {detail}")
        if catalog["libraries"]:
            print("  --lib NAME     " + ", ".join(sorted(catalog["libraries"])))
        if catalog.get("inputs"):
            print("  --file NAME    " + ", ".join(sorted(catalog["inputs"])))
        print("run wsk check     |     run wsk PROGRAM [--lib NAME] [--file NAME] [--text TEXT] [-- ARGS]")
        if catalog.get("chromium") or catalog["chrome"]:
            brand = "Chromium" if catalog.get("chromium") else "Google Chrome"
            print(f"run wsk window    ({brand}, fixed offline page, experimental)")
        if catalog.get("arm64"):
            print("run wsk --work APP.exe -- ARGS    (writable folder shared until guest shutdown)")
            print("run wsk batch APP.exe -- ARGS :: APP.exe -- ARGS    (ARM64)")
        return 0
    if args == ["window"]:
        return browser_window(catalog)
    work = args[0] == "--work"
    if work:
        args = args[1:]
        if not args:
            raise ValueError("expected a Windows ARM64 app after --work")
    if args[0] == "batch":
        return batch(catalog, entries, args[1:], work=work)
    if not work and args in (["check"], ["check", "--json"]):
        if len(args) == 1:
            print(TITLE, flush=True)
        rows = []
        for item in sorted(entries.values(), key=lambda row: row[1] == "ARM64"):
            row = probe(catalog, item)
            rows.append(row)
            if len(args) == 1:
                status = row["state"]
                if status == "shared-page-blocked":
                    status = "blocked at Win32 init  /  0x7ffe0000"
                suffix = "" if row["exit"] is None else f"   exit {row['exit']}"
                print(f"  {row['machine']:<6}  {row['program']:<17} {status}{suffix}", flush=True)
        if len(args) == 2:
            print(json.dumps({"schema": "kagiroi.wsk.check.v1", "role": "diagnostic_fallback",
                              "acceptance_eligible": False, "release_proof": False, "programs": rows}))
        return 0 if rows and all(row["state"] in ("dom-ok", "html-ok") for row in rows) else 1
    if args[0] == "run":
        args = args[1:]
    if not args or args[0].casefold() not in entries:
        raise ValueError("choose an installed program with run wsk list")
    item = entries[args[0].casefold()]
    if work and (item[1] != "ARM64" or item[2] is None):
        raise ValueError("--work requires an installed Windows ARM64 app")
    argv = command(catalog, item, args[1:])
    if item[1] == "ARM64" and item[2] is not None:
        return run_arm(catalog["arm64"], [(item, argv)], work=work)
    os.execv(argv[0], argv)


if __name__ == "__main__":
    try:
        sys.exit(main(json.loads(CATALOG.read_bytes()), sys.argv[1:]))
    except (KeyError, ValueError, TypeError, AttributeError, OSError, subprocess.SubprocessError) as exc:
        print(f"wsk: {exc}", file=sys.stderr)
        sys.exit(2)
