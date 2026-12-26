"""Read the file journal of a StorageOS disk from its bytes alone.

The guest writes two alternating KGAUTH01 planes. This reader checks the magic,
the checksum and the hash chain without any code shared with the guest.
"""
import hashlib
import struct


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def hash_bytes(data):
    return hashlib.sha256(data).hexdigest()


def binary_name_hash(data):
    return hash_bytes(b"kagiroi.storage.file_name.v1\0" + struct.pack("<II", 0, len(data)) + data)


def content_hash(data):
    return hash_bytes(b"kagiroi.storage.file_payload.v1\0" + struct.pack("<Q", len(data)) + data)


def journal_plane(disk, sector, *, files=2):
    """The bounded trial accepts only file-only, uncompacted KGAUTH01 v2 planes."""
    plane = disk[sector*512:sector*512+65536]
    require(len(plane) == 65536, "short plane")
    magic, version, flags, end, header, count, options, lba, budget, reserved = (
        struct.unpack_from("<8s6IQII", plane))
    generation, = struct.unpack_from("<Q", plane, 80)
    require((magic, version, flags, header, options, lba, budget, reserved)
            == (b"KGAUTH01", 2, 3, 96, 16, sector, 65536, 0)
            and generation == count and 1 <= count and 96+count*144+4 <= end <= 65536
            and plane[88:96] == bytes(8), "unexpected snapshot format")
    checksum = hashlib.sha256(b"kagiroi.storage.authority.snapshot.v2" + plane[:44]
                              + plane[80:88] + plane[96:end]).digest()
    require(plane[48:80] == checksum, "bad disk snapshot")
    records, previous = [], bytes(32)
    for i in range(count):
        entry = plane[96+i*144:96+(i+1)*144]
        version, kind, flags, namespace, reserved, epoch, index, seq, token = (
            struct.unpack_from("<IHHII4Q", entry))
        fingerprint = hashlib.sha256(b"kagiroi.storage.journal.record.v1"
                                     + entry[:12] + entry[16:112]).digest()
        require((version, kind, flags, namespace, reserved, epoch, index)
                == (1, 15, 0, 0, 0, 1, i+1)
                and 0 < seq == token < 2**64-1 and entry[48:80] == previous
                and entry[112:] == fingerprint, "broken journal chain")
        records.append((seq, entry[80:112], fingerprint))
        previous = fingerprint
    offset = 96+count*144
    nfiles, = struct.unpack_from("<I", plane, offset)
    require(nfiles in (files if type(files) is tuple else (files,))
            and offset+4+96*nfiles == end, "unexpected file table")
    return records, plane[offset+4:end]
