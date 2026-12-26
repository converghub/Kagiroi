#!/usr/bin/env python3
"""Check the source tree's product identity without invoking Cargo or npm."""

from __future__ import annotations

import datetime
import json
import re
import sys
from pathlib import Path

if sys.version_info < (3, 11):
    sys.exit("identity gate: use Python 3.11+ on PATH (standard library tomllib required)")

import tomllib


ROOT = Path(__file__).resolve().parents[1]
RUNTIME = "kagiroi_rt"
NUMBER = r"(?:0|[1-9][0-9]*)"
VERSION = re.compile(rf"{NUMBER}\.{NUMBER}\.{NUMBER}")
MILESTONE = re.compile(rf"[a-z][a-z0-9]*(?:-[a-z][a-z0-9]*)*-m{NUMBER}\.{NUMBER}")


def unique_keys(pairs: list[tuple[str, object]]) -> dict:
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON key {key!r}")
        result[key] = value
    return result


def invalid_number(value: str) -> None:
    # Python accepts these JavaScript constants by default, unlike JSON.parse.
    raise ValueError(f"invalid JSON number {value}")


def read(root: Path, filename: str) -> dict:
    try:
        text = (root / filename).read_text(encoding="utf-8")
        if filename.endswith(".json"):
            data = json.loads(text, object_pairs_hook=unique_keys, parse_constant=invalid_number)
        else:
            data = tomllib.loads(text)
        if not isinstance(data, dict):
            raise ValueError("expected a document with named fields")
        return data
    except (OSError, ValueError) as error:
        raise ValueError(f"{filename}: {error}") from error


def field(data: object, filename: str, key: str, kind: type = str):
    value = data
    for part in key.split("."):
        value = value.get(part) if isinstance(value, dict) else None
    if not isinstance(value, kind) or not value:
        raise ValueError(f"{filename}: missing or invalid {key}")
    return value


def expect(label: str, actual: object, expected: object) -> None:
    if actual != expected:
        raise ValueError(f"{label}: expected {expected!r}, got {actual!r}")


def check_retired_keys(value: object) -> None:
    if isinstance(value, dict):
        for key, child in value.items():
            if key in ("product_epoch", "active_milestone"):
                raise ValueError(f"Cargo.toml: {key} is retired")
            check_retired_keys(child)
    elif isinstance(value, list):
        for child in value:
            check_retired_keys(child)


def inheriting_members(root: Path, cargo: dict) -> set[str]:
    names = set()
    for member in field(cargo, "Cargo.toml", "workspace.members", list):
        if (not isinstance(member, str) or not member or Path(member).is_absolute()
                or ".." in Path(member).parts):
            raise ValueError(f"Cargo.toml: invalid workspace member {member!r}")
        filename = f"{member}/Cargo.toml"
        package = field(read(root, filename), filename, "package", dict)
        expect(f"{filename}: package.license.workspace",
               field(package, filename, "license.workspace", bool), True)
        version = package.get("version")
        if not isinstance(version, (dict, str)) or not version:
            raise ValueError(f"{filename}: missing or invalid package.version")
        if isinstance(version, dict):
            if version.get("workspace") is not True:
                raise ValueError(f"{filename}: invalid package.version.workspace")
            name = field(package, filename, "name")
            if name in names:
                raise ValueError(f"Cargo.toml: duplicate workspace package {name}")
            names.add(name)
    return names


def check_lock(root: Path, filename: str, names: set[str], product: str) -> None:
    versions = {name: [] for name in names}
    for entry in field(read(root, filename), filename, "package", list):
        name = field(entry, filename, "name")
        if name in versions and "source" not in entry:
            versions[name].append(field(entry, filename, "version"))
    for name in sorted(names):
        expect(f"{filename}: local entries for {name}", versions[name], [product])


def check(root: Path) -> str:
    cargo = read(root, "Cargo.toml")
    product = field(cargo, "Cargo.toml", "workspace.package.version")
    if not VERSION.fullmatch(product):
        raise ValueError("Cargo.toml: workspace.package.version must be plain X.Y.Z")
    check_retired_keys(cargo)
    expect("Cargo.toml: workspace.package.license",
           field(cargo, "Cargo.toml", "workspace.package.license"), "Apache-2.0")
    metadata = field(cargo, "Cargo.toml", "workspace.metadata.kagiroi", dict)
    track = field(metadata, "Cargo.toml", "active_track")
    milestone = field(metadata, "Cargo.toml", "active_milestone_id")
    if re.search(r"[0-9]+\.[0-9]+\.[0-9]+", milestone):
        raise ValueError("Cargo.toml: active_milestone_id must not contain X.Y.Z")
    if not MILESTONE.fullmatch(milestone):
        raise ValueError("Cargo.toml: active_milestone_id must be <track>-m<major>.<minor>")
    expect("Cargo.toml: active_track", track, "autogenesis-reactor")
    expect("Cargo.toml: active_milestone_id", milestone, "autogenesis-m3.1")

    lock = read(root, "package-lock.json")
    packages = field(lock, "package-lock.json", "packages", dict)
    for label, data in (
        ("package.json", read(root, "package.json")),
        ("package-lock.json", lock),
        ('package-lock.json packages[""]', packages.get("")),
    ):
        expect(f"{label} name", field(data, label, "name"), "kagiroi")
        expect(f"{label} version", field(data, label, "version"), product)

    channel = field(read(root, "rust-toolchain.toml"), "rust-toolchain.toml", "toolchain.channel")
    try:
        if not re.fullmatch(r"nightly-[0-9]{4}-[0-9]{2}-[0-9]{2}", channel):
            raise ValueError
        datetime.date.fromisoformat(channel.removeprefix("nightly-"))
    except ValueError:
        raise ValueError(f"rust-toolchain.toml: expected a date-pinned nightly, got {channel!r}") from None

    # The no_std harness also pins the runtime outside the workspace.
    members = inheriting_members(root, cargo)
    check_lock(root, "Cargo.lock", members | {RUNTIME}, product)
    check_lock(root, "libraryOS/kagiroi_rt/tests/no_std_harness/Cargo.lock", {RUNTIME}, product)

    return (f"identity gate ok: product={product} milestone_id={milestone} track={track} "
            f"toolchain={channel} inheriting_members={len(members)}")


if __name__ == "__main__":
    try:
        print(check(ROOT))
    except ValueError as error:
        sys.exit(f"identity gate: {error}")
