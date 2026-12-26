"""Exercise the guest boot file layout with independent LLVM raw extraction."""
import errno
import hashlib
import importlib.util
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest
from unittest import mock

SOURCE = Path(__file__).resolve().parents[2] / "xtask/support/self_host/s3_image.py"
spec = importlib.util.spec_from_file_location("s3_image", SOURCE)
image = importlib.util.module_from_spec(spec)
spec.loader.exec_module(image)


class GuestFileTest(unittest.TestCase):
    def test_partial_range_copy_falls_back_at_the_committed_offset_and_hashes_output(self):
        import errno
        data = bytes(range(251)) * 1400
        with tempfile.TemporaryFile(buffering=0) as source, tempfile.TemporaryFile(buffering=0) as dest:
            source.write(data)
            source.seek(0)
            dest.write(bytes(4096))
            calls = []
            actual = hashlib.sha256()

            def copy(src, dst, requested):
                calls.append(requested)
                if len(calls) == 2:
                    raise OSError(errno.EOPNOTSUPP, "old filesystem")
                return os.write(dst, os.read(src, 125003))

            def append(part):
                self.assertEqual(dest.write(part), len(part))
                actual.update(part)

            with mock.patch.object(image.os, "copy_file_range", side_effect=copy, create=True):
                image.append_rootfs(dest, source, len(data), append, actual.update)
            self.assertEqual(calls, [len(data), len(data) - 125003])
            self.assertEqual(actual.digest(), hashlib.sha256(data).digest())
            self.assertEqual(dest.tell(), 4096 + len(data))
            dest.seek(4096)
            self.assertEqual(dest.read(), data)

    def fixture(self, directory, rootfs=b"070701" + b"i" * 128):
        kernel = directory / "input.elf"
        raw = directory / "uefi-aarch64.bin"
        body = b"entry-bytes"
        raw.write_bytes(body.ljust(4096, b"\0") + rootfs)
        names = b"\0.text\0.kagiroi_guest_rootfs\0.bss\0.shstrtab\0"
        header = bytearray(64)
        header[:16] = b"\x7fELF\x02\x01\x01" + bytes(9)
        base = image.BASE
        shoff = 256
        struct.pack_into("<HHI3QI6H", header, 16, 2, 183, 1, base, 64, shoff, 0,
                         64, image.PH.size, 2, image.SH.size, 5, 4)
        code_offset = 65536
        rootoff = code_offset + 4096
        fields = [bytes(image.SH.size),
                  image.SH.pack(1,1,6,base,code_offset,len(body),0,0,16,0),
                  image.SH.pack(names.index(b".kagiroi"),8,2,base+4096,rootoff,len(rootfs),0,0,8,0),
                  image.SH.pack(names.index(b".bss"),8,3,base+4096+((len(rootfs)+4095)//4096)*4096,rootoff,256,0,0,8,0),
                  image.SH.pack(names.index(b".shstrtab"),3,0,0,1024,len(names),0,0,1,0)]
        with kernel.open("wb") as stream:
            stream.write(header)
            stream.write(image.PH.pack(1,5,code_offset,base,base,len(body),len(body),65536))
            stream.write(image.PH.pack(1,6,rootoff,base+4096,base+4096,0,((len(rootfs)+4095)//4096+1)*4096,4096))
            stream.seek(shoff)
            stream.write(b"".join(fields))
            stream.seek(1024)
            stream.write(names)
            stream.seek(code_offset)
            stream.write(body)
        return kernel, raw, rootfs

    def test_short_raw_writes_preserve_the_entire_capsule_and_all_four_digests(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            kernel, raw, rootfs = self.fixture(directory)
            source = directory / "rootfs.cpio"
            source.write_bytes(rootfs)
            journal = bytes(range(251)) * 1750
            raw.write_bytes(b"entry-bytes")
            expected = image.finish(kernel, raw, source, journal)
            expected_bytes = raw.read_bytes()
            raw.write_bytes(b"entry-bytes")
            original = Path.open
            counts = []
            def limited(path, *args, **kwargs):
                handle = original(path, *args, **kwargs)
                if path == raw and args[0] == "r+b":
                    write = handle.write
                    def write_prefix(part):
                        n = write(part[:8191])
                        counts.append((len(part), n))
                        return n
                    handle.write = write_prefix
                return handle
            with mock.patch.object(Path, "open", limited), mock.patch.object(
                    image.os, "copy_file_range", None, create=True):
                self.assertEqual(image.finish(kernel, raw, source, journal), expected)
            self.assertEqual(raw.read_bytes(), expected_bytes)
            self.assertTrue(any(wanted > actual for wanted, actual in counts))
            self.assertTrue(all(wanted <= 256 * 1024 for wanted, _ in counts))
        for invalid in (None, 0, -1, 12, OSError(28, "full")):
            writer = mock.Mock()
            writer.write.side_effect = [1, invalid]
            with self.subTest(invalid=invalid), self.assertRaises(OSError) as error:
                image.write_all(writer, b"abc")
            self.assertEqual(writer.write.call_count, 2)
        self.assertEqual(error.exception.errno, 28)

    def test_separate_bss_preserves_the_raw_end_and_elf_alignment(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            for n in (512, 4096):
                with self.subTest(rootfs_length=n):
                    kernel, raw, rootfs = self.fixture(directory, b"x" * n)
                    original = raw.read_bytes()
                    elf = bytearray(kernel.read_bytes())
                    start = image.BASE + 4096
                    bss = image.align(start + n, 4096)
                    # Standalone read-only rootfs and page-aligned RW NOBITS,
                    # as in kernel/linker-aarch64.ld. No BSS bytes are stored.
                    struct.pack_into("<H", elf, 56, 3)
                    image.PH.pack_into(elf, 64 + image.PH.size,
                                       1, 4, image.PAGE+4096, start, start, 0, n, 4096)
                    segment = 64 + 2 * image.PH.size
                    image.PH.pack_into(elf, segment, 1, 6, bss-image.BASE, bss, bss,
                                       0, 256, image.PAGE)
                    section = 256 + 3 * image.SH.size
                    struct.pack_into("<Q", elf, section+8, 0x200003)
                    kernel.write_bytes(elf)
                    prefix, suffix, size = image.elf_parts(kernel, len(b"entry-bytes"), n)
                    self.assertEqual(size, len(original))
                    output = prefix + original + suffix
                    load = image.PH.unpack_from(output, segment)
                    self.assertEqual(load[3:7], (bss, bss, 0, 256))
                    self.assertEqual(load[2] % load[7], bss % load[7])
                    self.assertLessEqual(load[2], len(output))
                    shoff, = struct.unpack_from("<Q", prefix, 40)
                    row = image.SH.unpack_from(output, shoff + 3 * image.SH.size)
                    self.assertEqual(row[1:6], (8, 0x200003, bss, load[2], 256))
                    self.assertEqual(suffix[:bss-start-n], bytes(bss-start-n))
                    tool = os.environ.get("KAGIROI_TEST_LLVM_OBJCOPY")
                    if tool:
                        (directory / "split.elf").write_bytes(output)
                        subprocess.run([tool, "-O", "binary", directory/"split.elf",
                                        directory/"split.bin"], check=True)
                        self.assertEqual((directory/"split.bin").read_bytes(), original)
                    for at, fmt, value in [(segment+32, "Q", 1), (segment+40, "Q", 257),
                                           (segment+4, "I", 5), (segment+24, "Q", bss+1),
                                           (section+4, "I", 1), (section+8, "Q", 7)]:
                        wrong = bytearray(elf)
                        struct.pack_into("<"+fmt, wrong, at, value)
                        kernel.write_bytes(wrong)
                        with self.assertRaises(ValueError):
                            image.elf_parts(kernel, len(b"entry-bytes"), n)
                    # A section and segment that agree on a new address do
                    # not justify arbitrary padding, or overlapping memory.
                    for gap in (-4096, 4096):
                        wrong = bytearray(elf)
                        struct.pack_into("<QQ", wrong, segment+16, bss+gap, bss+gap)
                        struct.pack_into("<Q", wrong, section+16, bss+gap)
                        kernel.write_bytes(wrong)
                        with self.assertRaises(ValueError):
                            image.elf_parts(kernel, len(b"entry-bytes"), n)

    def test_projection(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            kernel, raw, rootfs = self.fixture(directory)
            sample = raw.read_bytes()
            source = directory / "rootfs.cpio"
            source.write_bytes(rootfs)
            raw.write_bytes(b"entry-bytes")
            journal = b'[{"stage":1}]'
            size, raw_hash, elf_hash, log_hash, envelope = image.finish(kernel, raw, source, journal)
            capsule = raw.read_bytes()
            self.assertEqual(hashlib.sha256(capsule).digest(), envelope)
            magic, n, prefix, suffix, log_size, *hashes = image.FOOTER.unpack(capsule[-image.FOOTER.size:])
            self.assertEqual((magic, n, size, log_size), (b"K237BOOT", len(sample), len(sample), len(journal)))
            elf = capsule[n:n+prefix]+capsule[:n]+capsule[n+prefix:n+prefix+suffix]
            for data, expected, footer_hash in zip((sample,elf,journal), (raw_hash,elf_hash,log_hash), hashes):
                self.assertEqual(hashlib.sha256(data).digest(), expected)
                self.assertEqual(footer_hash, expected)
            timed_raw = directory / "timed.bin"
            timed_raw.write_bytes(b"entry-bytes")
            timed = image.finish(kernel, timed_raw, source, b'[{"stage":1,"invoke_elapsed_ms":17}]')
            self.assertEqual(timed[:3], (size, raw_hash, elf_hash))
            self.assertNotEqual(timed[3], log_hash)
            self.assertNotEqual(timed[4], envelope)
            with self.assertRaises(ValueError):
                image.elf_parts(kernel, size, len(rootfs)-1)
            tool = os.environ.get("KAGIROI_TEST_LLVM_OBJCOPY")
            if tool:
                (directory / "boot.elf").write_bytes(elf)
                subprocess.run([tool,"-O","binary",directory/"boot.elf",directory/"from-llvm.bin"], check=True)
                self.assertEqual((directory/"from-llvm.bin").read_bytes(), sample)


if __name__ == "__main__":
    unittest.main()
