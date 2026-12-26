#!/usr/bin/env python3
"""Bind the real Cocoa EGL initializer to the explicit platform API."""
from pathlib import Path
import importlib.util
import json
import shlex
import struct

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("native_build_fixed", HERE / "build-fixed.py")
build = importlib.util.module_from_spec(spec)
spec.loader.exec_module(build)
FUNCTION = "_qemu_egl_init_dpy_cocoa"
PLATFORM = "_epoxy_eglGetPlatformDisplayEXT"
DEFAULT = "_epoxy_eglGetDisplay"
# Another import of the same initializer, for the second negative control.
NEIGHBOUR = "_epoxy_eglInitialize"


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def calls(data):
    def unpack(fmt, offset):
        require(0 <= offset <= len(data) - struct.calcsize(fmt), "display_macho_truncated")
        return struct.unpack_from(fmt, data, offset)

    magic, cpu, _, kind, count, size, _, _ = unpack("<8I", 0)
    require(magic == 0xFEEDFACF and cpu == 0x0100000C and kind == 1,
            "display_arm64_object_required")
    require(0 < count < 128 and size <= len(data) - 32, "display_commands_bounds")
    sections, symtab, offset = [], None, 32
    for _ in range(count):
        command, length = unpack("<II", offset)
        require(length >= 8 and offset + length <= 32 + size, "display_command_bounds")
        if command == 0x19:
            n = unpack("<I", offset + 64)[0]
            require(length == 72 + 80 * n, "display_segment_bounds")
            sections.extend(unpack("<16s16sQQ8I", offset + 72 + 80 * i) for i in range(n))
        elif command == 2:
            require(symtab is None and length == 24, "display_symtab_invalid")
            symtab = unpack("<6I", offset)
        offset += length
    require(offset == 32 + size and symtab is not None, "display_symtab_missing")
    _, _, symbol_offset, symbol_count, string_offset, string_size = symtab
    require(symbol_count <= 100000 and symbol_offset + 16 * symbol_count <= len(data)
            and string_offset + string_size <= len(data), "display_symbols_bounds")
    symbols = []
    for i in range(symbol_count):
        name_offset, symbol_type, section, _, value = unpack("<IBBHQ", symbol_offset + 16 * i)
        require(name_offset < string_size, "display_name_bounds")
        start = string_offset + name_offset
        end = data.find(b"\0", start, string_offset + string_size)
        require(end >= start, "display_name_unterminated")
        symbols.append((data[start:end].decode("utf-8"), symbol_type, section, value))
    rows = [s for s in symbols if s[0] == FUNCTION and not s[1] & 0xE0]
    require(len(rows) == 1, "display_function_missing_or_duplicate")
    function = rows[0]
    require(function[1] & 0x0E == 0x0E and 1 <= function[2] <= len(sections),
            "display_function_not_defined")
    section = sections[function[2] - 1]
    require(section[0].rstrip(b"\0") == b"__text" and
            section[1].rstrip(b"\0") == b"__TEXT", "display_function_section_invalid")
    start = function[3]
    require(section[2] <= start < section[2] + section[3], "display_function_outside_text")
    # Mach-O code symbol boundaries, not source text or a whole-object name match.
    ends = [s[3] for s in symbols if not s[1] & 0xE0 and s[1] & 0x0E == 0x0E
            and s[2] == function[2] and s[0].startswith("_") and s[3] > start]
    end = min(ends, default=section[2] + section[3])
    found = []
    for i in range(section[7]):
        address, raw = unpack("<II", section[6] + 8 * i)
        if not start - section[2] <= address < end - section[2]:
            continue
        external, symbol_index = bool((raw >> 27) & 1), raw & 0xFFFFFF
        if external:
            require(symbol_index < len(symbols), "display_relocation_symbol_bounds")
            name = symbols[symbol_index][0]
            if name in (PLATFORM, DEFAULT):
                require((raw >> 28) in (5, 6) and ((raw >> 25) & 3) == 2,
                        "display_import_relocation_shape_invalid")
                found.append({"symbol": name, "address": address,
                              "type": raw >> 28, "external": external,
                              "pc_relative": bool((raw >> 24) & 1),
                              "width_bytes": 4, "relocation_file_offset": section[6] + 8 * i})
    return {"function": FUNCTION, "function_start": start, "function_end": end,
            "section_index": function[2], "api_relocations": found}


def explicit_binding(data):
    result = calls(data)
    platform = [r for r in result["api_relocations"] if r["symbol"] == PLATFORM]
    require({r["type"] for r in platform} == {5, 6}, "display_platform_api_missing")
    require(not any(r["symbol"] == DEFAULT for r in result["api_relocations"]),
            "display_default_api_fallback_present")
    return result


def renamed(data, old, new):
    """The object with one imported name replaced, as if it called `new`."""
    old, new = old.encode(), new.encode()
    require(data.count(b"\0" + old + b"\0") == 1 and len(new) <= len(old),
            "display_mutation_symbol_binding")
    return data.replace(b"\0" + old + b"\0", b"\0" + new.ljust(len(old), b"\0") + b"\0", 1)


def negative_controls(data):
    """The initializer before 0009 asked for the default display. An object
    that calls it, instead of the platform API or beside it, is refused."""
    controls = {}
    for name, changed, reason in (
            ("default_api_instead", renamed(data, PLATFORM, DEFAULT), "display_platform_api_missing"),
            ("default_api_beside", renamed(data, NEIGHBOUR, DEFAULT), "display_default_api_fallback_present")):
        require(any(r["symbol"] == DEFAULT for r in calls(changed)["api_relocations"]),
                "display_control_default_api_not_observed:" + name)
        try:
            explicit_binding(changed)
        except ValueError as error:
            require(str(error) == reason, "display_control_other_reason:" + name)
            controls[name] = reason
        else:
            raise ValueError("display_control_admitted:" + name)
    return controls


def main():
    build.validate()
    directory = build.OUT / "build/qemu"
    source = build.OUT / "sources/qemu/ui/egl-helpers.c"
    config = directory / "config-host.h"
    definitions = {line.split()[1] for line in config.read_text().splitlines()
                   if line.startswith("#define ") and len(line.split()) >= 2}
    require({"CONFIG_COCOA", "CONFIG_EGL", "CONFIG_METAL", "CONFIG_VIRGL_NATIVE_OBSERVATION"}
            <= definitions, "display_actual_configuration_missing")
    commands_path = directory / "compile_commands.json"
    entries = [e for e in json.loads(commands_path.read_text())
               if (directory / e["file"]).resolve() == source]
    require(len(entries) == 1, "display_compile_entry_missing_or_duplicate")
    entry = entries[0]
    argv = shlex.split(entry["command"])
    require(entry["directory"] == str(directory) and argv.count("-c") == 1
            and argv[argv.index("-c") + 1] == entry["file"] and argv.count("-o") == 1
            and entry["output"] == "libcommon.a.p/ui_egl-helpers.c.o"
            and argv[argv.index("-o") + 1] == entry["output"], "display_actual_compile_binding_invalid")
    object_path = directory / entry["output"]
    require(not object_path.is_symlink(), "display_object_symlink")
    data = object_path.read_bytes()
    binding = explicit_binding(data)
    controls = negative_controls(data)
    build.validate()
    record = {"schema": "kagiroi.cocoa_native_display_actual_object_binding.v1",
              "role": "diagnostic_fallback", "compile_entry": entry, "binding": binding,
              "files": {str(p.relative_to(build.ROOT)): build.sha(p) for p in
                        (source, config, commands_path, object_path,
                         build.OUT / "sources/qemu/ui/cocoa-native-display-selection.h")},
              "negative_controls": controls,
              "actual_gpu_work": False, "guest_started": False,
              "acceptance_eligible": False, "release_proof": False, "direct_merge": False}
    path = build.OUT / "display-object-binding.json"
    with path.open("x") as f:
        json.dump(record, f, indent=2)
        f.write("\n")


if __name__ == "__main__":
    main()
