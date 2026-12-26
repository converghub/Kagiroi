"""Build a new serializer in the private S3 checkout, never in the boot seed.

The launcher carries the ordered operations, field widths and source digest.
Reconstruct the only legal prefix from the immutable checkout before using it.
Nothing in the ticket is evaluated or interpolated into Rust.
"""
import hashlib
import os
import re
import struct
from pathlib import Path
from time import monotonic_ns

DRIVER = "apps/hello_world/src/self_host_driver.rs"
ENCODER = "xtask/src/cmd/kex/encoding.rs"
PACKER = "tools/guest_image_pack/src/main.rs"
SEED = "KGS3UP1:seed"
BUDGET = 3_000_000_000
VEC = re.compile(r"^fn (encode_\w+)\((\w+): &(Kex\w+)\) -> Vec<u8> \{\n(.*?)^\}", re.M | re.S)


def require(condition):
    if not condition:
        raise ValueError("invalid S3 packer operation")


def sha(text):
    return hashlib.sha256(text.encode()).hexdigest()


def replace(text, old, new):
    require(text.count(old) == 1)
    return text.replace(old, new)


def fields(source, lines, receiver, *, nested=False):
    """Lower the known straight-line writes, including the nested TLS record."""
    for line in lines:
        push = re.fullmatch(r"push_u(16|32|64)_le\(([^,]+), (\w+)((?:\.\w+)+)\);", line)
        if push:
            require(push[2] == ("buf" if nested else "&mut bytes") and push[3] == receiver.split(".")[-1])
            yield receiver + push[4], int(push[1]) // 8
            continue
        byte = re.fullmatch(r"bytes\.push\((\w+)\.(\w+)\);", line)
        if byte:
            require(not nested and byte[1] == receiver)
            yield receiver + "." + byte[2], 1
            continue
        require(not nested and line == f"encode_tls_desc(&mut bytes, &{receiver}.tls_desc);")
        helper = re.findall(r"^fn encode_tls_desc\(buf: &mut Vec<u8>, tls_desc: &KexTlsDesc\) \{\n(.*?)^\}",
                            source, re.M | re.S)
        require(len(helper) == 1)
        yield from fields(source, [s.strip() for s in helper[0].splitlines()], receiver + ".tls_desc", nested=True)


def discover(source):
    # Prefer an allocation in a loop. Within a frequency class prefer the
    # widest record. No fixed generation number selects a function.
    found = []
    for match in VEC.finditer(source):
        name, arg, kind, body = match.groups()
        size = f"core::mem::size_of::<{kind}>()"
        lines = [s.strip() for s in body.splitlines()]
        require(lines[0] == f"let mut bytes = Vec::with_capacity({size});" and lines[-1] == "bytes")
        padded = lines[-2] == f"bytes.resize({size}, 0);"
        writes = list(fields(source, lines[1:-2 if padded else -1], arg))
        require(0 < len(writes) <= 64 and source.count(name + "(") == 2)
        repeated = bool(re.search(r"\bfor [^{};]+\{[^{}]*\b" + name + r"\(", source))
        cursor = 0
        code = [f"fn {name}({arg}: &{kind}) -> [u8; {size}] {{",
                f"    let mut bytes = [0u8; {size}];"]
        for field, width in writes:
            end = cursor + width
            if width == 1:
                code.append(f"    bytes[{cursor}] = {field};")
            else:
                code.append(f"    bytes[{cursor}..{end}].copy_from_slice(&{field}.to_le_bytes());")
            cursor = end
        require(cursor <= 256)
        code.extend([f"    const _: () = assert!({cursor} {'<=' if padded else '=='} {size});",
                     "    compare::observe(bytes.len(), 0);", "    bytes", "}"])
        found.append(dict(name=name, original=match[0], rust="\n".join(code), repeated=repeated, width=cursor,
                          operations=name+"."+"".join(str(w) for _, w in writes)))
    require(1 <= len(found) <= 8 and len({f["name"] for f in found}) == len(found))
    return sorted(found, key=lambda f: (not f["repeated"], -f["width"], f["name"]))


def instrument(source, sites, count):
    for i, site in enumerate(sites):
        prior = site["original"]
        body = site["rust"] if i < count else replace(
            prior, "    bytes\n}", "    compare::observe(bytes.len(), bytes.capacity());\n    bytes\n}")
        source = replace(source, prior, body)
    return source


def reconstruct(base, sites, count):
    require(0 <= count <= len(sites))
    if not count:
        return SEED, base
    encoder = instrument(base[ENCODER], sites, count)
    packer = replace(base[PACKER], "#[cfg(test)]\nmod compare;", "mod compare;")
    packer = replace(packer, "encode_kex(input, &elf, arch, pages)?",
                     "compare::pack([original::encode_kex, previous::encode_kex, encode_kex], "
                     "input, &elf, arch, pages)?")
    # Build and execute the untouched algorithm, the parent's algorithm, and
    # the generated candidate in one packer process on the same ELF slice.
    for label, version in (("original", 0), ("previous", count - 1)):
        variant = instrument(base[ENCODER], sites, version)
        variant = replace(variant, "\nfn encode_kex(", "\npub(super) fn encode_kex(")
        packer += f"\n#[allow(dead_code)]\nmod {label} {{\nuse super::*;\n{variant}}}\n"
    instructions = ",".join(s["operations"] for s in sites[:count])
    ticket = "KGS3PK1:" + instructions + ":" + sha(encoder + "\0" + packer + "\0" + base[DRIVER])
    require(len(ticket) <= 1024)
    return ticket, {ENCODER: encoder, PACKER: packer, DRIVER: replace(base[DRIVER], SEED, ticket)}


def advance(checkout, expected, value, challenge, replay):
    start = monotonic_ns()
    require(type(replay) is bool and re.fullmatch("[0-9a-f]{32}", challenge)
            and type(value) is str and len(value) <= 1024)
    base = {}
    for name in (ENCODER, PACKER, DRIVER):
        data = (checkout/name).read_bytes()
        require(hashlib.sha256(data).hexdigest() == expected[name])
        base[name] = data.decode()
    sites = discover(base[ENCODER])
    # Even a syntactically valid launcher instruction must match *all* the
    # source bytes regenerated by this checkout. Reject unknown prefixes.
    prior = 0 if value == SEED else value.count(",") + 1
    parent_ticket, previous = reconstruct(base, sites, prior)
    require(value == parent_ticket and (prior > 0 if replay else prior < len(sites)))
    count = prior if replay else prior + 1
    ticket, current = reconstruct(base, sites, count)
    changes = {}
    for name, text in current.items():
        target = checkout/name
        target.write_bytes(text.encode())
        require(target.read_bytes() == text.encode())
        changes[name] = [expected[name], sha(previous[name]), sha(text)]
        expected[name] = changes[name][-1]
    elapsed = monotonic_ns() - start
    require(0 < elapsed <= BUDGET)
    return dict(schema="kagiroi.self_host.packer.v1", objective="descriptor_storage",
                replay=replay, pid=os.getpid(), challenge=challenge, elapsed_ns=elapsed,
                parent=parent_ticket, ticket=ticket, files=changes,
                opportunities=[[s["name"], s["repeated"], s["width"]] for s in sites],
                edits=[dict(name=s["name"], before=sha(s["original"]), rust=s["rust"]) for s in sites[:count]])


def measured_capsule(output, signed, cas):
    """Match the emitted image, its CAS prefix and the embedded content hash in one pass.

    This S3 graph targets AArch64. The Rust packer passes the ELF's actual architecture
    to every competing encoder. Only the authenticated guest path can approve a signer.
    """
    with output.open("rb") as stream:
        header = stream.read(104)
        require(len(header) == 104 and struct.unpack_from("<4sHHII", header) == (b"KEX1", 2, 2, 0, 104))
        table, segments = struct.unpack_from("<IH", header, 56)
        desc, sig, width = struct.unpack_from("<III", header, 88)
        last = table + segments * 40
        require(table == 104 and segments and last <= desc and desc % 8 == 0
                and sig == desc + 44 and width == 4627 and sig + width == os.fstat(stream.fileno()).st_size
                and not any(header[28:56] + header[62:88] + header[100:104]))
        digest = hashlib.sha256(header)
        descriptors = stream.read(segments * 40)
        require(len(descriptors) == segments * 40)
        digest.update(descriptors)
        for _, mem, size, start, perm, kind, shift, flags, reserved in struct.iter_unpack("<4Q4BI", descriptors):
            require(shift < 32 and perm <= 7 and flags == reserved == 0 and size <= mem
                    and kind == (1 if perm & 4 else 3 if perm & 2 else 2))
            align = 1 << shift
            require(start == (last + align - 1) // align * align and start + size <= desc)
            last = start + size
        require(last == desc)
        remaining = desc - stream.tell()
        while remaining:
            chunk = stream.read(min(remaining, 1 << 20))
            require(chunk)
            digest.update(chunk)
            remaining -= len(chunk)
        descriptor = stream.read(12)
        require(descriptor == struct.pack("<HHII", 1, 0, desc + 12, 32))
        digest.update(descriptor)
        embedded = stream.read(32)
        require(embedded == digest.digest())
        digest.update(embedded)
        require(digest.hexdigest() == cas)
        signature = stream.read(width + 1)
        require(len(signature) == width and any(signature))
        digest.update(signature)
        require(digest.hexdigest() == signed)
    return segments


def measurement(stdout, step, output, source, packer):
    with Path(stdout).open("rb") as stream:
        data = stream.read(512)
    require(len(data) < 512)
    vector = r" \[(\d+), (\d+), (\d+)\]"
    report = re.fullmatch("KGS3PK1" + r" ([0-9a-f]{64})" * 3 + vector * 3 + r"\n([0-9a-f]{64})\n",
                          data.decode("ascii"))
    require(report and report[1] == step["input_elf_sha256"] and report[2] == step["sha256"] and report[3] == source)
    segments = measured_capsule(output, report[2], report.groups()[-1])
    values = list(map(int, report.groups()[3:-1]))
    rows = [values[i:i+3] for i in range(0, 9, 3)]
    total = segments * 40 + 104 + 12
    stages = [[segments + 2, total, total], [2, 116, total], [1, 12, total], [0, 0, total]]
    require(rows[0] == stages[0] and rows[1:] in [stages[i:i+2] for i in range(3)]
            and rows[0][0] >= rows[1][0] > rows[2][0] and rows[0][1] >= rows[1][1] > rows[2][1]
            and rows[0][2] == rows[1][2] == rows[2][2] > 0)
    return dict(elf=report[1], signed=report[2], encoder=report[3], packer=packer, segments=segments, descriptors=rows)
