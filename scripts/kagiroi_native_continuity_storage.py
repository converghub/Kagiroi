"""Read committed StorageOS files on a fresh, uncompacted desktop trial disk.

Only the two KGAUTH01 planes select files. Unreferenced extents, terminal text
and automatic drafts cannot establish that Memo saved a document.
"""
import hashlib
from pathlib import Path
import re
import runpy
import struct


_reader = runpy.run_path(str(Path(__file__).with_name("kagiroi_storage_reader_review.py")))
require = _reader["require"]
_FILE = struct.Struct("<IIQIIQ32s32s")
# Each file needs at least one 144-byte commit and one record in its 64 KiB plane.
_FILE_COUNTS = tuple(range(1, 1 + (65536 - 96 - 4) // (144 + _FILE.size)))
_PIECES = tuple(f"note.c.{i:03d}" for i in range(160))
_PIECE_BYTES = 4084


def _file_commits(disk, sector):
    """The file commits and the file table of a plane that holds other commits too."""
    plane = disk[sector*512:sector*512+65536]
    magic, version, flags, end, header, count, options, lba, budget, reserved = (
        struct.unpack_from("<8s6IQII", plane))
    # The parts between the journal and the file table, by the bit that tells of them.
    start = 96 + 144*count + sum(size for bit, size in ((1, 112), (2, 96), (4, 104), (8, 104)) if options & bit)
    require((magic, version, flags, header, options & ~15, lba, budget, reserved)
            == (b"KGAUTH01", 2, 3, 96, 16, sector, 65536, 0) and start + 4 <= end <= 65536
            and plane[48:80] == hashlib.sha256(b"kagiroi.storage.authority.snapshot.v2" + plane[:44]
                                               + plane[80:88] + plane[96:end]).digest(), "bad disk snapshot")
    entries = [plane[at:at+144] for at in range(96, 96 + 144*count, 144)]
    for before, entry in zip([bytes(144), *entries], entries):
        require(entry[48:80] == before[112:] and entry[112:] == hashlib.sha256(
            b"kagiroi.storage.journal.record.v1" + entry[:12] + entry[16:112]).digest(), "broken journal chain")
    require(start + 4 + _FILE.size * struct.unpack_from("<I", plane, start)[0] == end, "unexpected file table")
    return ([(struct.unpack_from("<Q", entry, 32)[0], entry[80:112], entry[112:]) for entry in entries
             if struct.unpack_from("<H", entry, 4)[0] == 15], plane[start+4:end])


def _plane(disk, sector, mixed=False):
    if disk[sector*512:sector*512+65536] == bytes(65536):
        return [], {}
    records, table = (_file_commits(disk, sector) if mixed
                      else _reader["journal_plane"](disk, sector, files=_FILE_COUNTS))
    files, occupied = {}, set()
    commits = [digest for _, digest, _ in records]
    for offset in range(0, len(table), _FILE.size):
        raw = table[offset:offset+_FILE.size]
        version, ns, lba, blocks, length, revision, key, digest = _FILE.unpack(raw)
        require((version, ns) == (1, 0) and key not in files and key != bytes(32)
                and 1 <= revision <= len(records) and blocks == (length+511)//512
                and 8448 <= lba <= 8448+2048-blocks, "invalid StorageOS file record")
        extent = range(lba, lba+blocks)
        require(occupied.isdisjoint(extent), "overlapping file extents")
        occupied.update(extent)
        commit = hashlib.sha256(b"kagiroi.storage.file_record.v1\0" + raw).digest()
        body = bytes(disk[lba*512:lba*512+length])
        require(commits.count(commit) == 1 and _reader["content_hash"](body) == digest.hex(),
                "file missing from journal or payload digest mismatch")
        files[key] = revision, commit, body
    require(sum(row[0] for row in files.values()) == len(records)
            and any(row[1] == commits[-1] for row in files.values()), "stale file table")
    return records, files


def read_files(disk: bytes, names: tuple[str, ...]) -> dict[str, bytes]:
    """Reject damaged snapshots instead of silently selecting an older generation."""
    require(len(disk) == 8 << 20, "expected an 8 MiB desktop disk")
    (history, older), (records, current) = sorted(
        (_plane(disk, sector) for sector in (8192, 8320)), key=lambda pair: len(pair[0]))
    if not records:
        require(disk == bytes(len(disk)), "missing StorageOS snapshot")
        return {}
    require(history == records[:-1], "discontinuous StorageOS snapshots")
    changed = [key for key, row in current.items() if row[1] == records[-1][1]]
    require(len(changed) == 1, "missing latest file commit")
    key = changed[0]
    require(current[key][0] == older.get(key, (0,))[0] + 1, "wrong file revision")
    older[key] = current[key]
    require(older == current, "unrelated changes to file table")
    result = {}
    for name in names:
        encoded = name.encode()
        require(1 <= len(encoded) <= 64 and b"\0" not in encoded, "invalid file name")
        key = bytes.fromhex(_reader["binary_name_hash"](encoded))
        if key in current:
            result[name] = current[key][2]
    return result


def newest_files(disk, names):
    """The named files of a disk on which packages changed as well: any commit may be the last."""
    _, files = max((_plane(disk, sector, mixed=True) for sector in (8192, 8320)), key=lambda plane: len(plane[0]))
    keys = {name: bytes.fromhex(_reader["binary_name_hash"](name.encode())) for name in names}
    return {name: files[key][2] for name, key in keys.items() if key in files}


def _number(text, limit=2**32):
    require(text.isascii() and text.isdecimal() and int(text) < limit, "invalid index number")
    return int(text)


def _kept(files, descriptor, owners, doc_id):
    length, checksum, pieces = descriptor.split(":")
    length = _number(length)
    ids = [_number(piece, len(_PIECES)) for piece in pieces.split(".")] if pieces else []
    require(len(set(ids)) == len(ids) == (length+_PIECE_BYTES-1)//_PIECE_BYTES <= 16,
            "wrong Memo piece list")
    body = bytearray()
    for piece in ids:
        chunk = files.get(_PIECES[piece])
        require(owners.setdefault(piece, doc_id) == doc_id and chunk is not None
                and len(chunk) == min(_PIECE_BYTES, length-len(body)), "bad Memo content file")
        body.extend(chunk)
    body.decode("utf-8")
    fnv = 0x811C9DC5
    for byte in body:
        fnv = ((fnv ^ byte) * 0x01000193) & 0xffffffff
    require(checksum == f"{fnv:08x}", "wrong Memo text checksum")
    return bytes(body)


def saved_note(disk: bytes, title: str, read=read_files) -> bytes:
    """Resolve a unique, live KGNOTES1 entry and return its saved UTF-8 bytes."""
    files = read(disk, ("note.index", *_PIECES))
    index = files.get("note.index", b"")
    require(len(index) <= _PIECE_BYTES and index.endswith(b"\n"), "missing or bad Memo index")
    header, *rows = index[:-1].decode("utf-8").split("\n")
    magic, generation, next_id = header.split(" ")
    require(magic == "KGNOTES1" and len(rows) <= 64, "unsupported Memo index")
    _number(generation)
    _number(next_id, 2**16)
    seen, owners, matches = set(), {}, []
    for row in rows:
        ident, state, version, saved, draft, name = row.split(" ", 5)
        doc_id = _number(ident, 2**16)
        require(doc_id not in seen and state in ("n", "t") and name == name.strip()
                and 1 <= len(name.encode()) <= 60 and not re.search(r"[\x00-\x1f\x7f-\x9f]", name)
                and (_number(version) == 0) == (saved == "-"), "invalid Memo entry")
        seen.add(doc_id)
        body = None if saved == "-" else _kept(files, saved, owners, doc_id)
        if draft != "-":
            base, descriptor = draft.split("/")
            _number(base)
            _kept(files, descriptor, owners, doc_id)
        if state == "n" and name == title:
            matches.append(body)
    require(len(matches) == 1 and matches[0] is not None, "no unique saved document")
    return matches[0]
