"""Prepare the optional x86-64 CPU. Only pinned sources, no build scripts or registry resolution.

python3 -I -S web/dawn-wasm/x64/prepare.py --inputs <cache> --fetch --out out/wasm/x64
Then use the checkout broker for cargo build --offline --release --target wasm32-unknown-unknown
--manifest-path out/wasm/x64/Cargo.toml. Pass --x64-cpu out/wasm/x64 when packaging.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import tarfile
import urllib.request

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
RUNNER = ROOT / "libraryOS/foreign_runner"
REMU = "a4caa035015ca35645cba2736328066412b2cdc3"
ICED = "1.21.0"
PINS = {
    "remu.tar.gz": ("https://codeload.github.com/trumank/remu64/tar.gz/" + REMU,
                    "08a4f34f916f6a20b213695754bb4db016ed438fad1dfb229cb804faf0ee9826"),
    "iced-license.txt": (f"https://raw.githubusercontent.com/icedland/iced/v{ICED}/LICENSE.txt",
                         "93a47598376fd3f276b631e75149340087153c6ff1635a53c5790249e9124e2d"),
}
CRATES = [
    ("sha2", "0.10.8", "2018", "793db75ad2bcafc3ffa7c68b215fee268f537982cd901d132f89c6343f3a3dc8"),
    ("bitflags", "2.9.3", "2021", "34efbcccd345379ca2868b2b2c9d3782e9cc58ba87bc7d79d5b53d9c9ae6f25d"),
    ("bit-vec", "0.6.3", "2015", "349f9b6a179ed607305526ca489b34ad0a41aed5f7980fa90eb03160b69598fb"),
    ("lazy_static", "1.5.0", "2015", "bbd2bcb4c963f2ddae06a2efc7e9f3591312473c50c6685e1f298068316e66fe"),
    ("iced-x86", ICED, "2021", "7c447cff8c7f384a7d4f741cfcff32f75f3ad02b406432e8d6c878d56b1edf6b"),
]
for name, version, _, digest in CRATES:
    filename = f"{name}-{version}.crate"
    PINS[filename] = (f"https://static.crates.io/crates/{name}/{filename}", digest)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def checked(cache, fetch):
    result = {}
    for key, (url, expected) in PINS.items():
        path = cache / key
        if path.is_file():
            raw = path.read_bytes()
        elif fetch:
            with urllib.request.urlopen(url, timeout=60) as response:
                raw = response.read(4 * 1024 * 1024)
        else:
            raise ValueError(f"missing {key}. Use --fetch to download the pinned inputs")
        if sha(raw) != expected:
            raise ValueError(f"incorrect source digest for {key}")
        if not path.exists():
            path.parent.mkdir(exist_ok=True, parents=True)
            with path.open("xb") as file:
                file.write(raw)
        result[key] = raw
    return result


def materialize(data, prefix, root, license_file):
    import io
    import tomllib

    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        for member in archive:
            if not member.isfile() or not member.name.startswith(prefix + "src/"):
                continue
            relative = Path(member.name.removeprefix(prefix))
            if relative.suffix != ".rs" or relative.is_absolute() or ".." in relative.parts:
                raise ValueError(f"unexpected source file {relative}")
            dest = root / relative
            dest.parent.mkdir(exist_ok=True, parents=True)
            with dest.open("xb") as f:
                f.write(archive.extractfile(member).read())
        manifest = tomllib.loads(archive.extractfile(prefix + "Cargo.toml").read().decode())
        if manifest["package"]["name"] == "iced-x86":
            (root / "README.md").write_bytes(archive.extractfile(prefix + "README.md").read())
        text = archive.extractfile(license_file).read().decode() if license_file else ""
        return text, manifest


def package(name, version, edition):
    return (f'[package]\nname = "{name}"\nversion = "{version}"\nedition = "{edition}"\n'
            'publish = false\nautobins = false\nbuild = false\n')


def install_cache(root):
    # Cache only successful decodes, in one engine, never on writable pages.
    # Sealed pages cannot be unmapped or have their permissions changed.
    path = root / "src/engine.rs"
    source = path.read_text()
    for needle, before, after in [
        ("    mode: EngineMode,\n}", "", ""),
        ("            mode,\n", "", "            dawn_tick: 0,\n            dawn_cache: DawnCache::default(),\n"),
        ("let inst = self.decode_instruction_with_page_boundaries(rip, bitness)?;",
         "let inst = if let Some(inst) = self.engine.dawn_cache.get(rip) { inst } else {\n            ",
         "\n            self.engine.dawn_cache.store(rip, inst);\n            inst\n        };"),
    ]:
        if source.count(needle) != (2 if needle.startswith("            mode,") else 1):
            raise ValueError("remu64 engine changed")
        if "mode: EngineMode," in needle:
            before = "    pub dawn_tick: u32,\n    pub dawn_cache: DawnCache,\n"
        source = source.replace(needle, before + needle + after)
    # The operand of CALL can use RSP or overlap the upcoming return
    # slot. Resolve it against the pre-instruction state in both modes.
    control = root / "src/engine/instructions/control_flow.rs"
    body = control.read_text()
    push = """        // Push return address onto stack
        let return_addr = inst.next_ip();
        let new_rsp = self.engine.cpu.read_reg(Register::RSP).wrapping_sub(8);
        self.engine.cpu.write_reg(Register::RSP, new_rsp);
        self.write_memory_sized(new_rsp, return_addr, 8)?;

"""
    target = "        // Update RIP to target\n        self.engine.cpu.write_reg(Register::RIP, target);"
    call = body[body.index("    pub(crate) fn execute_call("):].split("\n    }", 1)[0]
    if call.count(push) != 1 or call.count(target) != 1 or call.count("let target = match") != 1:
        raise ValueError("remu64 indirect call changed")
    fixed = call.replace(push, "").replace(target, """        let new_rsp = self.engine.cpu.read_reg(Register::RSP).wrapping_sub(8);
        self.dawn_writable(new_rsp, 8)?;
        self.write_memory_sized(new_rsp, inst.next_ip(), 8)?;
        self.engine.cpu.write_reg(Register::RSP, new_rsp);

""" + target)
    control.write_text(body.replace(call, fixed, 1))
    # CWDE writes EAX and clears the high dword, CBW only replaces AX.
    anchor = "            Mnemonic::Cdqe => self.execute_cdqe(inst),"
    if source.count(anchor) != 1 or any("Mnemonic::" + op + " " in source for op in ("Cbw", "Cwde")):
        raise ValueError("remu64 integer conversion dispatch changed")
    source = source.replace(anchor, """            Mnemonic::Cbw | Mnemonic::Cwde => {
                let rax = self.engine.cpu.read_reg(Register::RAX);
                let value = if inst.mnemonic() == Mnemonic::Cbw {
                    (rax & !0xffff) | u64::from(rax as i8 as i16 as u16)
                } else {
                    u64::from(rax as i16 as i32 as u32)
                };
                self.engine.cpu.write_reg(Register::RAX, value);
                Ok(())
            }
""" + anchor)
    # MinGW startup resets the x87 environment. FNINIT invalidates all tags
    # but preserves the physical register data, SIMD state and integer flags.
    dispatch = "            Mnemonic::Fnstcw => self.execute_fnstcw(inst),"
    if source.count(dispatch) != 1 or "Mnemonic::Fninit =>" in source:
        raise ValueError("remu64 x87 dispatch changed")
    source = source.replace(dispatch, """            Mnemonic::Fninit => {
                let fpu = &mut self.engine.cpu.fpu;
                fpu.control_word = 0x037f;
                fpu.status_word = 0;
                fpu.top = 0;
                fpu.tag_word = 0xffff;
                Ok(())
            }
""" + dispatch)
    anchor = "            Mnemonic::Movlhps => self.execute_movlhps(inst),"
    halves = ["Movhps", "Movhpd", "Movlps", "Movlpd", "Movhlps", "Pslldq"]
    if source.count(anchor) != 1 or any("Mnemonic::" + op + " " in source for op in halves):
        raise ValueError("remu64 SSE dispatch changed")
    arms = " | ".join("Mnemonic::" + op for op in halves)
    source = source.replace(anchor, f"            {arms} => self.dawn_sse_half(inst),\n" + anchor)
    anchor = "            Mnemonic::Comiss => self.execute_comiss(inst),"
    fp = ["Comisd", "Ucomisd", "Sqrtsd", "Maxsd", "Minsd",
          "Movapd", "Movupd", "Movddup", "Movmskps", "Movmskpd"]
    if source.count(anchor) != 1 or any("Mnemonic::" + op + " " in source for op in fp):
        raise ValueError("remu64 comparison dispatch changed")
    source = source.replace(anchor, """            Mnemonic::Comisd | Mnemonic::Ucomisd |
            Mnemonic::Sqrtsd | Mnemonic::Maxsd | Mnemonic::Minsd => self.dawn_scalar_double(inst),
            Mnemonic::Movapd | Mnemonic::Movupd | Mnemonic::Movddup => self.dawn_movpd(inst),
            Mnemonic::Movmskps | Mnemonic::Movmskpd => self.dawn_movmask(inst),
""" + anchor)
    # The upstream clock reads host wall time, which also traps on wasm32.
    # Replace the contiguous CPUID/RDTSC/RDTSCP methods. Pin the shape so
    # upstream changes cannot silently delete an unrelated implementation.
    system = root / "src/engine/instructions/system.rs"
    original = system.read_text()
    start = original.index("    pub(crate) fn execute_cpuid(")
    end = original.index("    pub(crate) fn execute_int(", start)
    methods = [line.split(" fn ", 1)[1].split("(", 1)[0] for line in original[start:end].splitlines()
               if "pub(crate) fn " in line]
    if methods != ["execute_cpuid", "execute_rdtsc", "execute_rdtscp"]:
        raise ValueError("remu64 CPU profile changed")
    original = original[:start] + original[end:]
    # Replace the partial XMM-only restore along with its missing save side.
    fx = "            Mnemonic::Fxrstor => self.execute_fxrstor(inst),"
    if source.count(fx) != 1 or "Mnemonic::Fxsave" in source:
        raise ValueError("remu64 FX dispatch changed")
    source = source.replace(fx, """            Mnemonic::Fxsave | Mnemonic::Fxsave64 |
            Mnemonic::Fxrstor | Mnemonic::Fxrstor64 => self.dawn_fx(inst),""")
    start = original.index("    pub(crate) fn execute_fxrstor(")
    end = original.index("    pub(crate) fn execute_kmovd(", start)
    if original[start:end].count("pub(crate) fn ") != 1:
        raise ValueError("remu64 FX implementation changed")
    system.write_text(original[:start] + original[end:])
    (root / "src/engine/dawn_fx.rs").write_bytes((HERE / "fx.rs").read_bytes())
    (root / "src/engine/dawn_profile.rs").write_bytes((HERE / "profile.rs").read_bytes())
    path.write_text(source + '\ninclude!("dawn_cache.rs");\nmod dawn_profile;\nmod dawn_fx;\n')
    (root / "src/dawn_cache.rs").write_bytes((HERE / "cache.rs").read_bytes())


def identity():
    return {
        "schema": "kagiroi.x64.sources.v1",
        "upstream": {name: pin for name, (_, pin) in PINS.items()},
        "adapter": {name: sha((HERE / name).read_bytes()) for name in ("lib.rs", "cache.rs", "profile.rs", "fx.rs", "bridge.rs", "prepare.py")},
        "runner": {path.relative_to(RUNNER).as_posix(): sha(path.read_bytes())
                   for path in sorted(RUNNER.rglob("*.rs"))},
    }


def prepare(inputs, out, fetch):
    import tomllib

    if not out.resolve().is_relative_to((ROOT / "out").resolve()):
        raise ValueError("put the temporary Cargo workspace under out/")
    sources = checked(inputs, fetch)
    out.mkdir(exist_ok=False, parents=True)
    remu = out / "remu64"
    prefix = f"remu64-{REMU}/"
    license_text, _ = materialize(sources["remu.tar.gz"], prefix + "remu64/", remu, prefix + "LICENSE")
    notices = [f"remu64 {REMU} with a local decode cache, CPU profile, scalar double comparisons, square roots and minima/maxima, packed double and SSE half moves, PSLLDQ, FNINIT, FX state transfer, CBW/CWDE and pre-push indirect calls\n{PINS['remu.tar.gz'][0]}\n{license_text}"]
    install_cache(remu)
    (remu / "Cargo.toml").write_text(package("remu64", "0.1.0", "2024") + """
[dependencies]
bitflags = { path = "../bitflags" }
bit-vec = { path = "../bit-vec" }
iced-x86 = { path = "../iced-x86" }
""")
    for name, version, edition, _ in CRATES:
        key = f"{name}-{version}.crate"
        prefix = f"{name}-{version}/"
        dest = out / name
        license_file = None if name == "iced-x86" else prefix + "LICENSE-MIT"
        text, upstream = materialize(sources[key], prefix, dest, license_file)
        manifest = package(name, version, edition)
        if name == "iced-x86":
            text = sources["iced-license.txt"].decode()
            manifest += """
[dependencies]
lazy_static = { path = "../lazy_static" }
[features]
default = ["std", "decoder", "instr_info", "intel"]
std = []
decoder = []
instr_info = []
intel = []
"""
        elif name == "sha2":
            # Use the pinned, portable compression rounds only. No CPU
            # detection, build-time probing, registry or native assembly.
            (dest / "src/lib.rs").write_text(
                '#![no_std]\npub mod consts;\n#[path="sha256/soft.rs"] pub mod soft;\n'
            )
        elif name == "bit-vec":
            manifest += '[features]\ndefault = ["std"]\nstd = []\n'
        # Record even disabled upstream cfg names so the compiler still detects typos.
        names = set(upstream.get("features", {}))
        names.update(k for k, v in upstream.get("dependencies", {}).items() if v.get("optional"))
        known = tomllib.loads(manifest).get("features", {})
        disabled = names.difference(known)
        if disabled and not known:
            manifest += "[features]\n"
        for feature in sorted(disabled):
            manifest += f'{json.dumps(feature)} = []\n'
        notices.append(f"{name} {version}\n{PINS[key][0]}\n{text}")
        (dest / "Cargo.toml").write_text(manifest)
    (out / "NOTICES.txt").write_text("\n\n".join(notices))
    adapter = json.dumps(os.path.relpath(HERE / "lib.rs", out))
    # Bind the compiled module to this wrapper, the preparation recipe and notices.
    receipt = {**identity(), "notices": sha((out / "NOTICES.txt").read_bytes())}
    marker = b"Kagiroi/Dawn/x64/1/" + sha(json.dumps(receipt, sort_keys=True).encode()).encode()
    console = json.dumps(os.path.relpath(RUNNER / "mod.rs", out))
    bridge = json.dumps(os.path.relpath(HERE / "bridge.rs", out))
    (out / "cpu.rs").write_text(f'''#[path = {adapter}]
mod adapter;
#[path = {console}]
mod app;
#[path = {bridge}]
mod bridge;
static INPUTS: &[u8] = b"{marker.decode()}";
#[unsafe(no_mangle)]
pub extern "C" fn fingerprint() -> *const u8 {{ INPUTS.as_ptr() }}
''')
    cli = json.dumps(os.path.relpath(RUNNER / "cli.rs", out))
    (out / "kapp.rs").write_text(f'''#[path = {adapter}]
mod adapter;
#[path = {console}]
mod app;
#[path = {cli}]
mod cli;
fn main() -> std::process::ExitCode {{ cli::main("{marker.decode()}") }}
''')
    header = 'cargo-features = ["trim-paths"]\n' + package("dawn_x64", "0.1.0", "2024")
    (out / "Cargo.toml").write_text(header + """
[workspace]
resolver = "3"
[lib]
crate-type = ["cdylib"]
path = "cpu.rs"
[features]
kapp = []
[[bin]]
name = "kapp"
path = "kapp.rs"
required-features = ["kapp"]
[dependencies]
iced-x86 = { path = "iced-x86" }
remu64 = { path = "remu64" }
sha2 = { path = "sha2" }
[profile.release]
trim-paths = "all"
panic = "abort"
strip = "symbols"
codegen-units = 1
""")
    (out / "inputs.json").write_text(json.dumps(receipt, indent=2) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--inputs", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--fetch", action="store_true")
    args = parser.parse_args()
    prepare(args.inputs, args.out, args.fetch)
