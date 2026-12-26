#!/usr/bin/env python3
"""Verify the actual arm64 Cocoa object, never infer GPU runtime completion."""
from pathlib import Path
import argparse
import importlib.util
import json
import shlex
import struct

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("native_build_fixed", HERE / "build-fixed.py")
build = importlib.util.module_from_spec(spec)
spec.loader.exec_module(build)
CALLBACK = "_cocoa_gl_native_identity"
OPS = "_dgc_ops"


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def configuration(text):
    definitions = [line.split()[1] for line in text.splitlines()
                   if line.startswith("#define ") and len(line.split()) >= 2]
    require(definitions.count("CONFIG_VIRGL_NATIVE_OBSERVATION") == 1,
            "cocoa_native_generated_feature_missing")
    require("CONFIG_VIRGL" not in definitions, "cocoa_legacy_feature_unexpected")
    require("CONFIG_EGL" in definitions, "cocoa_actual_egl_missing")


def compilation(entry, source, directory):
    require(entry.get("directory") == str(directory), "cocoa_compile_directory_foreign")
    require((directory / entry["file"]).resolve() == source,
            "cocoa_compile_source_foreign")
    argv = shlex.split(entry["command"])
    require(argv.count("-c") == 1 and argv[argv.index("-c") + 1] == entry["file"],
            "cocoa_compile_source_not_actual")
    require(entry.get("output") == "libcommon.a.p/ui_cocoa.m.o" and
            argv.count("-o") == 1 and argv[argv.index("-o") + 1] == entry["output"],
            "cocoa_compile_object_foreign")
    require(not any("CONFIG_VIRGL" in arg for arg in argv),
            "cocoa_compile_feature_injected")


def macho_binding(data, callback_name=CALLBACK, field_offset=0, ops_bytes=104):
    def unpack(fmt, offset):
        require(0 <= offset <= len(data) - struct.calcsize(fmt), "cocoa_macho_truncated")
        return struct.unpack_from(fmt, data, offset)

    magic, cpu, _, kind, count, size, _, _ = unpack("<8I", 0)
    require(magic == 0xFEEDFACF and cpu == 0x0100000C and kind == 1,
            "cocoa_macho_arm64_object_required")
    require(0 < count < 128 and size <= len(data) - 32, "cocoa_macho_commands_invalid")
    sections, symtab, offset = [], None, 32
    for _ in range(count):
        command, length = unpack("<II", offset)
        require(length >= 8 and offset + length <= 32 + size,
                "cocoa_macho_command_bounds")
        if command == 0x19:
            section_count = unpack("<I", offset + 64)[0]
            require(length == 72 + 80 * section_count, "cocoa_macho_segment_invalid")
            for i in range(section_count):
                row = unpack("<16s16sQQ8I", offset + 72 + 80 * i)
                sections.append(row)
        elif command == 2:
            require(symtab is None and length == 24, "cocoa_macho_symtab_invalid")
            symtab = unpack("<6I", offset)
        offset += length
    require(offset == 32 + size and symtab is not None, "cocoa_macho_symtab_missing")
    _, _, symbol_offset, symbol_count, string_offset, string_size = symtab
    require(symbol_count <= 100000 and symbol_offset + 16 * symbol_count <= len(data) and
            string_offset + string_size <= len(data), "cocoa_macho_symbols_bounds")
    symbols = []
    for i in range(symbol_count):
        name_offset, symbol_type, section, _, value = unpack("<IBBHQ", symbol_offset + 16 * i)
        require(name_offset < string_size, "cocoa_macho_name_bounds")
        start = string_offset + name_offset
        end = data.find(b"\0", start, string_offset + string_size)
        require(end >= start, "cocoa_macho_name_unterminated")
        name = data[start:end].decode("utf-8", errors="strict")
        symbols.append((name, symbol_type, section, value))

    def symbol(name):
        found = [(i, s) for i, s in enumerate(symbols)
                 if s[0] == name and not s[1] & 0xE0]
        require(len(found) == 1, "cocoa_symbol_missing_or_duplicate:" + name)
        index, row = found[0]
        require(row[1] & 0x0E == 0x0E and 1 <= row[2] <= len(sections),
                "cocoa_symbol_not_defined:" + name)
        return index, row

    callback_index, callback = symbol(callback_name)
    _, ops = symbol(OPS)
    callback_section, ops_section = sections[callback[2] - 1], sections[ops[2] - 1]
    require(callback_section[0].rstrip(b"\0") == b"__text" and
            ops_section[0].rstrip(b"\0") == b"__const" and
            ops_section[1].rstrip(b"\0") == b"__DATA", "cocoa_symbol_section_invalid")
    require(callback_section[2] <= callback[3] < callback_section[2] + callback_section[3],
            "cocoa_callback_outside_text")
    # The exact pinned console.h puts native_identity first in DisplayGLCtxOps.
    # Check the compiler's real pointer relocation at that field, not source text.
    relative = ops[3] - ops_section[2]
    require(0 <= relative <= ops_section[3] - ops_bytes, "cocoa_ops_bounds")
    relocations = []
    for i in range(ops_section[7]):
        address, raw = unpack("<II", ops_section[6] + 8 * i)
        if address == relative + field_offset:
            relocations.append((address, raw, ops_section[6] + 8 * i))
    require(len(relocations) == 1, "cocoa_native_ops_relocation_missing_or_duplicate")
    _, raw, relocation_offset = relocations[0]
    require(raw & 0xFFFFFF == callback_index and raw >> 24 == 0x0E,
            "cocoa_native_ops_relocation_wrong_target_or_shape")
    pointer_offset = ops_section[4] + relative + field_offset
    require(unpack("<Q", pointer_offset)[0] == 0, "cocoa_native_ops_addend_nonzero")
    return {"callback_symbol": callback_name, "callback_symbol_index": callback_index,
            "callback_value": callback[3], "ops_symbol": OPS, "ops_value": ops[3],
            "ops_field_offset": field_offset, "relocation_file_offset": relocation_offset,
            "relocation_word": raw, "relocation_kind": "ARM64_RELOC_UNSIGNED",
            "relocation_external": True, "relocation_width_bytes": 8,
            "callback_symbol_file_offset": symbol_offset + 16 * callback_index}


def renamed(data, old, new):
    """The object with one symbol name replaced: a build that lacks `old`."""
    old, new = old.encode(), new.encode()
    require(data.count(b"\0" + old + b"\0") == 1 and len(new) <= len(old),
            "cocoa_mutation_symbol_binding")
    return data.replace(b"\0" + old + b"\0", b"\0" + new.ljust(len(old), b"\0") + b"\0", 1)


def negative_corpus(config, entry, source, directory, data, binding):
    cases = []

    def rejected(name, action, reason=None):
        try:
            action()
        except (ValueError, UnicodeError) as error:
            require(reason in (None, str(error)), "cocoa_negative_case_other_reason:" + name)
            cases.append(name)
            return
        raise ValueError("cocoa_negative_case_accepted:" + name)

    rejected("generated_feature_missing", lambda: configuration(
        config.replace("#define CONFIG_VIRGL_NATIVE_OBSERVATION", "#undef CONFIG_VIRGL_NATIVE_OBSERVATION")))
    rejected("legacy_feature_cannot_substitute", lambda: configuration(
        config.replace("CONFIG_VIRGL_NATIVE_OBSERVATION", "CONFIG_VIRGL")))
    injected = dict(entry, command=entry["command"] + " -DCONFIG_VIRGL_NATIVE_OBSERVATION")
    rejected("command_line_feature_injected", lambda: compilation(injected, source, directory))
    rejected("truncated_actual_object", lambda: macho_binding(data[:32]))
    wrong_cpu = bytearray(data)
    struct.pack_into("<I", wrong_cpu, 4, 0x01000007)
    rejected("wrong_arch", lambda: macho_binding(wrong_cpu))
    missing = bytearray(data)
    missing[binding["callback_symbol_file_offset"] + 4] = 1
    rejected("callback_undefined", lambda: macho_binding(missing))
    foreign = bytearray(data)
    struct.pack_into("<I", foreign, binding["relocation_file_offset"] + 4,
                     binding["relocation_word"] ^ 1)
    rejected("wrong_native_ops_target", lambda: macho_binding(foreign))
    wrong_shape = bytearray(data)
    struct.pack_into("<I", wrong_shape, binding["relocation_file_offset"] + 4,
                     binding["relocation_word"] ^ 0x08000000)
    rejected("nonexternal_native_ops_relocation", lambda: macho_binding(wrong_shape))
    # QEMU without 0005 has no such callback.
    rejected("callback_missing", lambda: macho_binding(renamed(data, CALLBACK, "_absent")),
             "cocoa_symbol_missing_or_duplicate:" + CALLBACK)
    return cases


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    build.validate()
    directory = build.OUT / "build/qemu"
    source = build.OUT / "sources/qemu/ui/cocoa.m"
    config_path, commands_path = directory / "config-host.h", directory / "compile_commands.json"
    config = config_path.read_text()
    configuration(config)
    commands = json.loads(commands_path.read_text())
    entries = [entry for entry in commands if (directory / entry["file"]).resolve() == source]
    require(len(entries) == 1, "cocoa_actual_compile_entry_missing_or_duplicate")
    entry = entries[0]
    compilation(entry, source, directory)
    object_path = directory / entry["output"]
    require(not object_path.is_symlink(), "cocoa_object_symlink")
    data = object_path.read_bytes()
    binding = macho_binding(data)
    cases = negative_corpus(config, entry, source, directory, data, binding) if args.self_test else []
    build.validate()
    record = {"schema": "kagiroi.cocoa_native_actual_object_binding.v1",
              "role": "diagnostic_fallback", "compile_entry": entry, "binding": binding,
              "files": {str(p.relative_to(build.ROOT)): build.sha(p) for p in
                        (source, config_path, commands_path, object_path,
                         build.OUT / "sources/qemu/include/ui/console.h",
                         build.OUT / "sources/qemu/ui/cocoa-native-context-ledger.h",
                         build.OUT / "sources/qemu/ui/cocoa-native-initial-identity.h")},
              "negative_cases_passed": cases, "actual_gpu_work": False,
              "guest_started": False, "acceptance_eligible": False,
              "release_proof": False, "direct_merge": False}
    path = build.OUT / "cocoa-object-binding.json"
    with path.open("x") as f:
        json.dump(record, f, indent=2)
        f.write("\n")
    print(json.dumps({"receipt": str(path), "callback_bound": True,
                      "negative_cases_passed": len(cases), "actual_gpu_work": False}))


if __name__ == "__main__":
    main()
