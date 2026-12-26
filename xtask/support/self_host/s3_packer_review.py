"""Reconstruct allowed packer edits from the checkout's ABI, not from guest code.

The review process reads only fixed checkout files. Guest text, even a claimed
Rust edit, is data to compare against locally derived bytes and never executed.
"""
import difflib
import json
from pathlib import Path
import re
import runpy
import sys

ROOT = Path(__file__).resolve().parents[3]
LAB = runpy.run_path(str(ROOT / "scripts/kagiroi_guest_evolution.py"))
sha, require, equal = (LAB[k] for k in ("sha", "require", "equal"))
SEED = "KGS3UP1:seed"
ENCODER = "xtask/src/cmd/kex/encoding.rs"
PACKER = "tools/guest_image_pack/src/main.rs"
DRIVER = LAB["LAUNCHER"]
WIRE = "abi/src/kex_wire.rs"
COMPARE = "tools/guest_image_pack/src/compare.rs"
# Independently approved descriptor types in frequency, then payload order.
TYPES = (("encode_segment_desc", "segment", "KexSegmentDesc", True),
         ("encode_header", "header", "KexHeaderV1", False),
         ("encode_hash_desc", "hash_desc", "KexHashDescV1", False))
STAGES = (*range(7, 22), 23, 25, 27)  # zero-based in the combined 31-step S3 graph


def layout(wire, kind, prefix):
    contents = wire.split(f"pub struct {kind} {{\n")
    require(len(contents) == 2, "KEX type missing")
    fields = []
    for line in contents[1].split("\n}")[0].splitlines():
        field = re.fullmatch(r"    pub (\w+): (\w+),", line)
        require(field, "unsupported wire field")
        path = prefix + "." + field[1]
        if field[2] == "KexTlsDesc" and kind == "KexHeaderV1":
            fields.extend(layout(wire, field[2], path))
        elif field[2] == "KexArch":
            require("pub struct KexArch(pub u16);" in wire, "changed architecture field")
            fields.append((path + ".0", 2))
        else:
            fields.append((path, {"u8": 1, "u16": 2, "u32": 4, "u64": 8}[field[2]]))
    return fields


def approved(source, wire):
    require(wire.count("pub const KEX_VERSION_V2: u16 = 2;") == 1
            and wire.count("pub const KEX_SIG_LEN_ML_DSA_87: u32 = 4627;") == 1
            and source.count("version: KEX_VERSION_V2,") == 1
            and source.count("sig_len: KEX_SIG_LEN_ML_DSA_87,") == 1, "unexpected signed KEX format")
    sites = []
    for name, arg, kind, repeated in TYPES:
        head = f"fn {name}({arg}: &{kind}) -> "
        require(source.count(head) == 1, "ambiguous packer site")
        start = source.index(head)
        original = source[start:source.index("\n}", start) + 2]
        size = f"core::mem::size_of::<{kind}>()"
        fields = layout(wire, kind, arg)
        widths = [length for _, length in fields]
        width = sum(widths)
        require(original.startswith(head + "Vec<u8> {\n    let mut bytes = Vec::with_capacity(" + size + ");")
                and original.endswith("\n    bytes\n}"), "unknown descriptor allocator")
        stores = []
        for i, (path, length) in enumerate(fields):
            offset = sum(widths[:i])
            stores.append(f"bytes[{offset}] = {path};" if length == 1 else
                          f"bytes[{offset}..{offset+length}].copy_from_slice(&{path}.to_le_bytes());")
        relation = "<=" if kind == "KexHeaderV1" else "=="
        body = [f"let mut bytes = [0u8; {size}];", *stores,
                f"const _: () = assert!({width} {relation} {size});",
                "compare::observe(bytes.len(), 0);", "bytes"]
        new = head + "[u8; " + size + "] {\n    " + "\n    ".join(body) + "\n}"
        sites.append((original, new, [name, repeated, width], name + "." + "".join(map(str, widths))))
    # These are also the layout assumptions under which we check capacities.
    equal([s[2][2] for s in sites], [40, 100, 12])
    return sites


def version(base, sites, n):
    def amended(level):
        source = base[ENCODER]
        for index, (old, new, _, _) in enumerate(sites):
            observed = old[:-len("    bytes\n}")] + (
                "    compare::observe(bytes.len(), bytes.capacity());\n    bytes\n}")
            source = source.replace(old, new if index < level else observed)
        return source

    if not n:
        return SEED, base
    encoding = amended(n)
    call = "encode_kex(input, &elf, arch, pages)?"
    include = "#[cfg(test)]\nmod compare;"
    require(base[PACKER].count(call) == base[PACKER].count(include) == base[DRIVER].count(SEED) == 1,
            "unknown packer entry")
    main = base[PACKER].replace(include, "mod compare;").replace(
        call, "compare::pack([original::encode_kex, previous::encode_kex, encode_kex], "
              "input, &elf, arch, pages)?")
    for module, level in (("original", 0), ("previous", n-1)):
        main += "\n#[allow(dead_code)]\nmod " + module + " {\nuse super::*;\n"
        main += amended(level).replace("\nfn encode_kex(", "\npub(super) fn encode_kex(") + "}\n"
    digest = sha(b"\0".join(text.encode() for text in (encoding, main, base[DRIVER])))
    ticket = "KGS3PK1:" + ",".join(site[3] for site in sites[:n]) + ":" + digest
    return ticket, {DRIVER: base[DRIVER].replace(SEED, ticket), PACKER: main, ENCODER: encoding}


def packing_steps(steps):
    require(len(steps) == 31 and [i for i, s in enumerate(steps) if "packer_measure" in s] == list(STAGES)
            and [i for i, s in enumerate(steps) if "packer_update" in s] == [4]
            and not any("feature_update" in s or "updater" in s for s in steps), "mixed packer journal")
    keys = ("program", "output", "input_elf_sha256", "sha256", "packer_measure")
    return [{key: steps[i][key] for key in keys} for i in STAGES]


def totals(packed, n, source, packer):
    products = LAB["KERNEL"]["KernelProject"]().base + ["displayos", "orchestratoros_recovery", "orchestratoros"]
    require(type(packed) is list and len(packed) == len(products) == len(STAGES), "incomplete packer run")
    totals = [[0, 0, 0] for _ in range(3)]
    for row, name in zip(packed, products):
        sample = row["packer_measure"]
        segments = sample["segments"]
        require(type(segments) is int and 0 < segments <= 65535
                and all(re.fullmatch("[0-9a-f]{64}", row[k]) for k in ("input_elf_sha256", "sha256")),
                "invalid packer input")
        vectors = [segments, 1, 1]
        sizes = [40 * segments, 104, 12]
        expected = [[sum(vectors[i:]), sum(sizes[i:]), sum(sizes)] for i in (0, n-1, n)]
        equal(row, dict(program="kagiroi_guest_image_pack", output=name + ".kex",
                        input_elf_sha256=row["input_elf_sha256"], sha256=row["sha256"],
                        packer_measure=dict(elf=row["input_elf_sha256"], signed=row["sha256"], encoder=source, packer=packer,
                                            segments=segments, descriptors=expected)))
        for acc, values in zip(totals, expected):
            for i, value in enumerate(values):
                acc[i] += value
    return totals


def verify(record, challenge, tree, files, pid, replay, packed, packer):
    require(type(pid) is int and pid > 0 and type(replay) is bool and re.fullmatch("[0-9a-f]{32}", challenge)
            and type(record["elapsed_ns"]) is int and 0 < record["elapsed_ns"] <= LAB["BUDGET"],
            "invalid packer context")
    base = {path: (ROOT/path).read_text() for path in (DRIVER, PACKER, ENCODER, WIRE, COMPARE)}
    require(all(sha(data.encode()) == files[name] for name, data in base.items()), "packer source drift")
    sites = approved(base[ENCODER], base[WIRE])
    require(type(record["edits"]) is list and 1 <= len(record["edits"]) <= len(sites), "invalid edit count")
    n = len(record["edits"])
    active, previous = version(base, sites, n if replay else n-1)
    ticket, current = version(base, sites, n)
    changes = {name: [files[name], sha(previous[name].encode()), sha(new.encode())] for name, new in current.items()}
    trees = [LAB["tree"]({**files, **{key: hashes[i] for key, hashes in changes.items()}}) for i in (0, 1, 2)]
    require(tree == trees[2] and (tree == trees[1]) == replay, "unbound packer source tree")
    expected = dict(schema="kagiroi.self_host.packer.v1", objective="descriptor_storage",
                    pid=pid, challenge=challenge, elapsed_ns=record["elapsed_ns"], replay=replay,
                    parent=active, ticket=ticket, original_tree=trees[0], files=changes,
                    opportunities=[site[2] for site in sites],
                    edits=[dict(name=site[2][0], before=sha(site[0].encode()), rust=site[1]) for site in sites[:n]])
    equal(record, expected)
    require(re.fullmatch("[0-9a-f]{64}", packer), "invalid packer executable")
    return dict(**expected, previous_tree=trees[1], current_tree=trees[2], packer=packer,
                totals=totals(packed, n, changes[ENCODER][2], packer),
                packs=len(packed), acceptance_eligible=False, release_proof=False)


def encoder_diffs(reports):
    """Only the changed serializer hunks, derived locally after full replay."""
    base = {path: (ROOT/path).read_text() for path in (ENCODER, PACKER, DRIVER)}
    sites = approved(base[ENCODER], (ROOT/WIRE).read_text())
    before = base[ENCODER]
    diffs = []
    for report in reports:
        _, generated = version(base, sites, len(report["edits"]))
        after = generated[ENCODER]
        equal(report["files"][ENCODER][1:], [sha(before.encode()), sha(after.encode())])
        diffs.append("".join(difflib.unified_diff(
            before.splitlines(True), after.splitlines(True), "a/" + ENCODER, "b/" + ENCODER)))
        before = after
    return diffs


if __name__ == "__main__":
    data = sys.stdin.buffer.read(65537)
    require(len(data) <= 65536, "oversized packer journal")
    request = json.loads(data)
    result = verify(request["record"], request["challenge"], request["tree"],
                    LAB["source_manifest"](), request["pid"], request["replay"], request["packed"], request["packer"])
    print(json.dumps(result, separators=(",", ":"), allow_nan=False))
