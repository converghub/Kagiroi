#!/usr/bin/env python3
"""Host side of the live-swap demo: turn package folders into lines a running guest reads.

The running guest has no package transport yet, so the lines are typed into the
Dawn terminal where `swapd.py` reads them (`pkg begin <sha256> <length>`, base64 of
the zlib-compressed bundle, `pkg end`). `demo-script` writes a Dawn script for
`scripts/kagiroi_dawn_record.py record` that delivers the supervisor itself, the
three sample versions and the commands of the demo.

Development diagnostic only.
"""
import argparse
import base64
import hashlib
import json
from pathlib import Path
import re
import sys
import tempfile
import zlib

HERE = Path(__file__).resolve().parent
BUNDLE_SCHEMA = "kagiroi.live_swap.package_bundle.v1"
GUEST_ROOT = "/tmp/kagiroi-live-swap"
LINE = 76
SERVICE = "live-swap-counter"


def parse_toml(text):
    """The subset the package manifests use: tables, arrays of tables, strings,
    integers, floats, booleans and arrays of strings."""
    root = {}
    table = root
    for number, raw in enumerate(text.splitlines(), 1):
        line = raw.split("#", 1)[0].strip() if '"' not in raw else _strip_comment(raw)
        if not line:
            continue
        header = re.fullmatch(r"\[\[\s*([A-Za-z0-9_-]+)\s*\]\]", line)
        if header:
            table = {}
            root.setdefault(header[1], []).append(table)
            continue
        header = re.fullmatch(r"\[\s*([A-Za-z0-9_-]+)\s*\]", line)
        if header:
            table = root.setdefault(header[1], {})
            continue
        pair = re.fullmatch(r"([A-Za-z0-9_-]+)\s*=\s*(.+)", line)
        if not pair:
            raise ValueError("manifest line %d is outside the supported subset" % number)
        table[pair[1]] = _value(pair[2].strip(), number)
    return root


def _strip_comment(raw):
    out, quoted = [], False
    for ch in raw:
        if ch == '"':
            quoted = not quoted
        if ch == "#" and not quoted:
            break
        out.append(ch)
    return "".join(out).strip()


def _value(text, number):
    if text.startswith('"'):
        return json.loads(text)
    if text.startswith("["):
        return json.loads(text)
    if text in ("true", "false"):
        return text == "true"
    if re.fullmatch(r"-?[0-9]+", text):
        return int(text)
    if re.fullmatch(r"-?[0-9]+\.[0-9]+", text):
        return float(text)
    raise ValueError("manifest line %d has an unsupported value" % number)


def bundle(folder):
    """The canonical bundle bytes of a package folder and their SHA-256."""
    folder = Path(folder)
    manifest_text = (folder / "kagiroi-package.toml").read_text(encoding="utf-8")
    manifest = parse_toml(manifest_text)
    files = {}
    for path in sorted(p for p in folder.rglob("*") if p.is_file()):
        relative = path.relative_to(folder).as_posix()
        if relative == "kagiroi-package.toml" or "__pycache__" in relative:
            continue
        content = path.read_bytes()
        entry = {"sha256": hashlib.sha256(content).hexdigest()}
        try:
            # Text compresses better than its base64; the guest checks the same digest.
            entry["text"] = content.decode("utf-8")
        except UnicodeDecodeError:
            entry["base64"] = base64.b64encode(content).decode("ascii")
        files[relative] = entry
    value = {"schema": BUNDLE_SCHEMA, "manifest": manifest, "manifest_text": manifest_text,
             "files": files}
    raw = json.dumps(value, sort_keys=True, ensure_ascii=True, separators=(",", ":")).encode("ascii")
    return raw, hashlib.sha256(raw).hexdigest()


def encode(raw):
    text = base64.b64encode(zlib.compress(raw, 9)).decode("ascii")
    return [text[i:i + LINE] for i in range(0, len(text), LINE)], len(text)


def package_lines(folder):
    raw, digest = bundle(folder)
    parts, size = encode(raw)
    return ["pkg begin %s %d" % (digest, size)] + parts + ["pkg end"]


BROKEN_SUPERVISOR = (
    '    raise RuntimeError("this supervisor version is broken on purpose: it cannot read the state")\n')


def supervisor_package(out, version, broken=False, swapd=HERE / "swapd.py"):
    """A package folder holding swapd.py as supervisor `version`. The broken one
    raises as soon as it tries to take over, before it reports health."""
    source = Path(swapd).read_text(encoding="utf-8")
    marker = 'SUPERVISOR_VERSION = "'
    start = source.index(marker) + len(marker)
    source = source[:start] + version + source[source.index('"', start):]
    if broken:
        anchor = "    state = load_state(state_path)\n    swapd = Swapd.from_state(state)\n"
        if anchor not in source:
            raise ValueError("resume_main changed; update the broken supervisor")
        source = source.replace(anchor, BROKEN_SUPERVISOR + anchor, 1)
    folder = Path(out) / ("supervisor-" + version)
    (folder / "bin").mkdir(parents=True, exist_ok=True)
    (folder / "bin" / "kagiroi-live-swap").write_text(source, encoding="utf-8")
    manifest = (HERE / "kagiroi-live-swap.toml").read_text(encoding="utf-8")
    (folder / "kagiroi-package.toml").write_text(
        re.sub(r'(?m)^version = "[^"]*"', 'version = "%s"' % version, manifest, count=1), encoding="utf-8")
    return folder


PANEL_MANIFEST = """# 画面の一部（パネル）を描く部分の版（段階 S7。bundle.py が panel.py から作る見本）
# 入れ替えない側（S6 の host）は無い。描き手が消えている間は DisplayOS が窓と最後の絵を持つ。
format = "kagiroi-package-v1"
name = "live-swap-panel"
version = "%(version)s"
kind = "server"
arch = "aarch64"
runtime = "linux"
apply = "live-swap"
layout = "prefix"

[source]
type = "local-dev"

[[entry]]
path = "bin/panel.py"

[caps]
fs = ["tmp:rw"]

[service]
protocol = "kagiroi.service.v1"
healthy_checkpoints = 2
trial_secs = 20
progress_secs = 20
"""

PANEL_VERSIONS = {"1.0.0": ("blue", False), "2.0.0": ("green", False), "3.0.0": ("red", True)}


def panel_package(out, version, panel=HERE / "panel.py"):
    """A package folder holding panel.py as `version`: 1.0.0 blue, 2.0.0 green
    with a bar, 3.0.0 broken (opens its window, never draws, never commits)."""
    style, broken = PANEL_VERSIONS[version]
    source = Path(panel).read_text(encoding="utf-8")
    for old, new in (('VERSION = "1.0.0"', 'VERSION = "%s"' % version),
                     ('STYLE = "blue"', 'STYLE = "%s"' % style),
                     ("BROKEN = False", "BROKEN = %s" % broken)):
        if old not in source:
            raise ValueError("panel.py changed; update panel_package")
        source = source.replace(old, new, 1)
    folder = Path(out) / ("panel-" + version)
    (folder / "bin").mkdir(parents=True, exist_ok=True)
    (folder / "bin" / "panel.py").write_text(source, encoding="utf-8")
    (folder / "kagiroi-package.toml").write_text(PANEL_MANIFEST % {"version": version},
                                                 encoding="utf-8")
    return folder


def bootstrap_lines(source=HERE / "swapd.py", name="swapd.py"):
    """A one-line receiver for a file the image does not have (the supervisor itself),
    then its compressed bytes. The receiver refuses bytes whose SHA-256 is not the one
    typed with it, before writing anything."""
    data = Path(source).read_bytes()
    digest = hashlib.sha256(data).hexdigest()
    parts, _ = encode(data)
    code = ("import os,zlib,base64,hashlib;"
            "d=zlib.decompress(base64.b64decode(''.join(iter(input,'.'))));"
            "h=hashlib.sha256(d).hexdigest();"
            "assert h=='%s',h;"
            "os.makedirs('%s',exist_ok=True);"
            "open('%s/%s','wb').write(d);"
            "print('%s',len(d),h[:16])") % (digest, GUEST_ROOT, GUEST_ROOT, name, name)
    receiver = 'run python3.11 -I -S -c "%s"' % code
    if len(code.encode()) > 511 or '" ' in code or not re.fullmatch(r"[A-Za-z0-9_.-]+", name):
        raise ValueError("the receiver does not fit one argument of run")
    return [receiver] + parts + ["."], digest


# The guest reads typed lines at about 480 characters a second (23 s for the
# 11 KB supervisor on 2026-12-08). Waits after a block let it catch up, so a
# recorded moment shows the step it follows.
GUEST_CHARS_PER_SECOND = 400


def demo_script(packages=HERE / "packages", nonce="live-swap-1208", from_image=False):
    """Steps for kagiroi_dawn_record.py: boot is not part of the script; every wait is recorded."""
    steps = []

    def text(value, settle_ms=0):
        for start in range(0, len(value), 4000):
            steps.append({"op": "text", "text": value[start:start + 4000]})
        wait(settle_ms + len(value) * 1000 // GUEST_CHARS_PER_SECOND)

    def wait(ms):
        if ms > 0:
            steps.append({"op": "wait", "ms": ms})

    wait(15000)
    boot, swapd_digest = bootstrap_lines()
    if from_image:
        # Stage S1: the supervisor is a package composed into the image (kagiroi-live-swap.toml).
        text("run kagiroi-live-swap\n", 6000)
    else:
        # 1. The existing handoff of kagiroi-service, with its own fault trial.
        trial, _ = bootstrap_lines(HERE.parent / "guest_service" / "guest_trial.py", "guest_trial.py")
        text("\n".join(trial) + "\n", 3000)
        text("run python3.11 -I -S %s/guest_trial.py %s\n" % (GUEST_ROOT, nonce), 35000)
        # 2. The swap supervisor, delivered the same way, then the packages and commands.
        text("\n".join(boot) + "\n", 3000)
        text("run python3.11 -I -S -B %s/swapd.py\n" % GUEST_ROOT, 4000)
    text("\n".join(package_lines(packages / "counter-1.0.0")) + "\n", 1000)
    text('start %s 1.0.0 {"period":0.5,"show_every":4}\n' % SERVICE, 15000)
    text("\n".join(package_lines(packages / "counter-2.0.0")) + "\n"
         + "\n".join(package_lines(packages / "counter-3.0.0")) + "\n", 2000)
    text("swap %s 2.0.0\n" % SERVICE, 30000)
    text("status\n", 4000)
    # The broken version is applied a few seconds later, while a line stays half typed.
    # Its trial window is 20 s; the reap may take up to 10 s in the guest.
    text("swap %s 3.0.0 after 6\n" % SERVICE, 1000)
    text("note this line was typed before the swap and sent after the rollback", 48000)
    text("\n", 3000)
    text("status\n", 4000)
    text("undo %s\n" % SERVICE, 30000)
    text("status\n", 6000)
    return {"version": 1, "steps": steps}, swapd_digest


def demo_script_s46(packages=HERE / "packages", made=None):
    """Stage S6 (a panel whose renderer is swapped) and S4 (the supervisor
    replaces itself), then save the records. The image has kagiroi-live-swap
    (stage S1). Since stage S7 the panel has no core: DisplayOS docks it and
    holds its picture (demo_script_s7)."""
    made = Path(made or tempfile.mkdtemp(prefix="live-swap-made-"))
    steps = []

    def text(value, settle_ms=0):
        for start in range(0, len(value), 4000):
            steps.append({"op": "text", "text": value[start:start + 4000]})
        wait(settle_ms + len(value) * 1000 // GUEST_CHARS_PER_SECOND)

    def wait(ms):
        if ms > 0:
            steps.append({"op": "wait", "ms": ms})

    def deliver(*folders):
        return "\n".join(line for f in folders for line in package_lines(f)) + "\n"

    wait(15000)
    text("run kagiroi-live-swap\n", 6000)
    text(deliver(packages / "counter-1.0.0"), 1000)
    text('start %s 1.0.0 {"period":0.5,"show_every":40}\n' % SERVICE, 3000)
    text(deliver(*(panel_package(made, v) for v in ("1.0.0", "2.0.0", "3.0.0"))), 2000)
    text('start live-swap-panel 1.0.0 {"period":0.5}\n', 15000)
    text("swap live-swap-panel 2.0.0\n", 20000)
    text("status\n", 4000)
    text("swap live-swap-panel 3.0.0 after 6\n", 1000)
    text("note typed while the panel renderer was swapped and rolled back", 45000)
    text("\n", 3000)
    text("status\n", 4000)
    text(deliver(supervisor_package(made, "0.2.0"), supervisor_package(made, "0.3.0", broken=True)), 3000)
    text("swap-supervisor 0.2.0\n", 15000)
    text("status\n", 4000)
    text("swap-supervisor 0.3.0\n", 15000)
    text("status\n", 6000)
    # The records stay in the guest's /tmp, which is memory: dawn_session.py
    # saves the guest RAM at the end and bundle.py extract-records finds them.
    steps.append({"op": "memdump", "name": "guest_ram"})
    return {"version": 1, "steps": steps}


def demo_script_s7(made=None):
    """Stage S7: the panel is drawn by a client of DisplayOS alone. Its
    renderer is swapped 1.0.0 -> 2.0.0, a broken 3.0.0 is rolled back, then
    the supervisor quits and the panel stays held until DisplayOS closes it
    (panel_book::HOLD_LIMIT_MS, 60 s). Typed lines keep going to the terminal
    throughout: the panel never takes the keyboard. The image has
    kagiroi-live-swap (stage S1)."""
    made = Path(made or tempfile.mkdtemp(prefix="live-swap-made-"))
    steps = []

    def text(value, settle_ms=0):
        for start in range(0, len(value), 4000):
            steps.append({"op": "text", "text": value[start:start + 4000]})
        wait(settle_ms + len(value) * 1000 // GUEST_CHARS_PER_SECOND)

    def wait(ms):
        if ms > 0:
            steps.append({"op": "wait", "ms": ms})

    wait(15000)
    text("run kagiroi-live-swap\n", 6000)
    text("\n".join(line for v in ("1.0.0", "2.0.0", "3.0.0")
                   for line in package_lines(panel_package(made, v))) + "\n", 2000)
    text('start live-swap-panel 1.0.0 {"period":0.5}\n', 15000)
    text("note typed after the panel opened: the terminal keeps the keyboard\n", 3000)
    text("swap live-swap-panel 2.0.0\n", 20000)
    text("status\n", 4000)
    text("swap live-swap-panel 3.0.0 after 6\n", 1000)
    text("note typed while the panel renderer was swapped and rolled back", 45000)
    text("\n", 3000)
    text("status\n", 4000)
    # The supervisor stops the renderer and leaves: nobody takes the panel over.
    text("quit\n", 75000)
    steps.append({"op": "memdump", "name": "guest_ram"})
    return {"version": 1, "steps": steps}


IMAGE_VERSIONS = (("counter", ("1.0.0", "2.0.0", "3.0.0")), ("panel", ("1.0.0", "2.0.0", "3.0.0")),
                  ("supervisor", ("0.2.0", "0.3.0")))


def image_tree(out, packages=HERE / "packages", swapd=HERE / "swapd.py"):
    """The folder `kagiroi-pkg pack --from-dir` makes the supervisor's package
    from: bin/kagiroi-live-swap, and the versions to try as bundles under
    share/kagiroi-live-swap/bundles (swapd installs them when it starts).
    Counter and panel 3.0.0 and supervisor 0.3.0 are the broken versions."""
    out = Path(out)
    if out.exists():
        raise ValueError("%s exists" % out)
    made = out.parent / (out.name + "-made")
    (out / "bin").mkdir(parents=True)
    target = out / "bin" / "kagiroi-live-swap"
    target.write_bytes(Path(swapd).read_bytes())
    target.chmod(0o755)
    shelf = out / "share" / "kagiroi-live-swap" / "bundles"
    shelf.mkdir(parents=True)
    listed = []
    for kind, versions in IMAGE_VERSIONS:
        for version in versions:
            if kind == "counter":
                folder = packages / ("counter-" + version)
            elif kind == "panel":
                folder = panel_package(made, version)
            else:
                folder = supervisor_package(made, version, broken=version == "0.3.0")
            raw, digest = bundle(folder)
            name = "%s-%s.json" % (kind, version)
            (shelf / name).write_bytes(raw)
            (shelf / name).chmod(0o644)
            listed.append({"file": name, "sha256": digest})
    return listed


RECORD_MARK = b'"schema":"kagiroi.live_swap.'


def extract_records(image):
    """JSON lines of kagiroi.live_swap.* found in a disk image, without parsing
    StorageOS: the saved files hold the program output as plain bytes."""
    data = Path(image).read_bytes()
    seen, rows = set(), []
    start = 0
    while True:
        at = data.find(RECORD_MARK, start)
        if at < 0:
            break
        begin = data.rfind(b"\n", 0, at) + 1
        brace = data.find(b"{", begin, at)
        end = data.find(b"\n", at)
        start = at + len(RECORD_MARK)
        if brace < 0 or end < 0:
            continue
        try:
            row = json.loads(data[brace:end].decode("utf-8"))
        except (UnicodeDecodeError, ValueError):
            continue
        key = json.dumps(row, sort_keys=True)
        if key not in seen:
            seen.add(key)
            rows.append(row)
    return rows


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="operation", required=True)
    lines = commands.add_parser("lines", help="print the lines that deliver one package folder")
    lines.add_argument("folder")
    commands.add_parser("bootstrap", help="print the receiver and the lines of swapd.py")
    script = commands.add_parser("demo-script", help="write the Dawn script of the demo")
    script.add_argument("--out", required=True)
    script.add_argument("--from-image", action="store_true",
                        help="the image already has kagiroi-live-swap (stage S1); skip delivering it")
    script.add_argument("--stage", choices=["s0", "s46", "s7"], default="s0",
                        help="s0: services (counter); s46: a panel and the supervisor itself; "
                             "s7: a panel DisplayOS docks and holds")
    tree = commands.add_parser("image-tree", help="write the folder the image's supervisor package is packed from")
    tree.add_argument("--out", required=True)
    extract = commands.add_parser("extract-records", help="print the records found in a disk image")
    extract.add_argument("image")
    arguments = parser.parse_args(argv)
    if arguments.operation == "lines":
        print("\n".join(package_lines(arguments.folder)))
    elif arguments.operation == "bootstrap":
        boot, _ = bootstrap_lines()
        print("\n".join(boot))
    elif arguments.operation == "image-tree":
        print(json.dumps({"out": arguments.out, "bundles": image_tree(arguments.out)}, indent=1))
    elif arguments.operation == "extract-records":
        for row in extract_records(arguments.image):
            print(json.dumps(row, ensure_ascii=False, separators=(",", ":")))
    else:
        if arguments.stage == "s46":
            value, digest = demo_script_s46(), bootstrap_lines()[1]
        elif arguments.stage == "s7":
            value, digest = demo_script_s7(), bootstrap_lines()[1]
        else:
            value, digest = demo_script(from_image=arguments.from_image)
        Path(arguments.out).write_text(json.dumps(value, ensure_ascii=True, indent=1) + "\n")
        typed = sum(len(s["text"]) for s in value["steps"] if s["op"] == "text")
        waited = sum(s["ms"] for s in value["steps"] if s["op"] == "wait")
        print(json.dumps({"script": arguments.out, "swapd_sha256": digest, "typed_chars": typed,
                          "recorded_ms": waited}))
    return 0


if __name__ == "__main__":
    sys.exit(main())
