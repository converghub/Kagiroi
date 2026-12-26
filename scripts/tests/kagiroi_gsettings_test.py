# SPDX-License-Identifier: Apache-2.0
"""The compiled GSettings schemas of the guest image, against glib-compile-schemas."""
import base64
from pathlib import Path
import runpy
import shutil
import struct
import subprocess
import tempfile
import unittest

builder = runpy.run_path(str(Path(__file__).resolve().parents[1] / "build_compat_rootfs.py"))
compile_gschemas = builder["compile_gschemas"]
install = builder["install_gsettings"]
FOLDER = builder["GSETTINGS_SCHEMAS"]

EXAMPLE = """\
<?xml version="1.0" encoding="UTF-8"?>
<schemalist>
  <enum id="example.Size">
    <value nick="xs" value="0"/>
    <value nick="mid" value="1"/>
    <value nick="wide" value="2"/>
    <value nick="wider" value="0x10"/>
  </enum>
  <schema id="example.One" path="/example/one/">
    <key name="size" enum="example.Size">
      <default>'wide'</default>
      <summary>A name out of four</summary>
    </key>
    <key name="on" type="b"><default>true</default></key>
    <key name="count" type="i"><default>-3</default></key>
    <key name="most" type="u"><default>4000000000</default></key>
    <key name="share" type="d"><default>0.25</default></key>
    <key name="title" type="s"><default>"日本語 true"</default></key>
    <key name="place" type="(ii)"><default>(-1, 20)</default></key>
    <key name="color" type="(bdd)"><default>(false,1.0,0.5)</default></key>
    <key name="names" type="as"><default>['a', 'bc', '']</default></key>
    <key name="pairs" type="a(si)"><default>[('one', 1), ('three', 3)]</default></key>
    <key name="mixed" type="(sasi)"><default>('x', ['yy'], 7)</default></key>
    <key name="recent" type="a((ausasu)u)"><default>[]</default></key>
  </schema>
  <schema id="example.Two">
    <key name="on" type="b"><default>false</default></key>
  </schema>
</schemalist>
"""
# What glib-compile-schemas of GLib 2.90.0 makes of EXAMPLE.
MADE_BY_GLIB = base64.b64decode("""
R1ZhcmlhbnQAAAAAAAAAABgAAAB0AAAAAAAAKAMAAAAAAAAAAQAAAAEAAAD52MXZAQAAAHQAAAALAEgAgAAAAMAAAAAFFQAA////
/9QAAAAAAEwA1AAAANwAAACBwsXZAQAAANwAAAALAEgA6AAAAHgCAABleGFtcGxlLlR3bwAAAAAoAgAAAAAAAAABAAAAAnlZAAEA
AADAAAAAAgB2AMgAAADNAAAABRUAAP/////NAAAAAABMANAAAADUAAAAb24AAAAAAAAAAChiKQAAAAAAAAACAAAAAAAAAGV4YW1w
bGUuT25lAAAAACgOAAAAAAAAAAIAAAADAAAABQAAAAUAAAAGAAAABwAAAAkAAAAJAAAACgAAAAoAAAANAAAADgAAAA4AAADg7Z18
BgAAAHgCAAAEAHYAgAIAAMYCAAAmzSYZBgAAAMYCAAAGAHYA0AIAAN8CAAAnqm0QBgAAAN8CAAAFAHYA6AIAAPsCAAC8Du8PBgAA
APsCAAAFAHYAAAMAABcDAABKmyYQBgAAABcDAAAFAHYAIAMAAC8DAABuWD0PBgAAAC8DAAAFAHYAOAMAAEADAAAFFQAA/////0AD
AAAAAEwAQAMAAHADAABEMj0PBgAAAHADAAAFAHYAeAMAAJgDAAACeVkABgAAAJgDAAACAHYAoAMAAKUDAAAktyAQBgAAAKUDAAAF
AHYAsAMAANMDAAA4tVoQBgAAANMDAAAFAHYA2AMAAOQDAABIvJp8BgAAAOQDAAAEAHYA6AMAAPADAADAfX4L//////ADAAAFAHYA
+AMAAAgEAAB5lfwPBgAAAAgEAAAFAHYAEAQAAB4EAABzaXplAAAAAHdpZGUAAAAAZQAAAAAAAAD/eHMAAAAA/wEAAAD/bWlkAAAA
/wIAAAD/d2lkZQAA/xAAAAD/d2lkZXIA/wUAKHMoeWF1KSlyZWNlbnQAAAAAAChhKChhdXNhc3UpdSkpdGl0bGUAAAAA5pel5pys
6KqeIHRydWUAAChzKW1peGVkeAB5eQADAAAHAAAABgIAKChzYXNpKSlwbGFjZQAAAAD/////FAAAAAAoKGlpKSljb3VudAAAAAD9
////AChpKQcAAAAFAAAAAwAAAAsAAAANAAAACAAAAAkAAAAEAAAAAQAAAAoAAAAAAAAAAgAAAGNvbG9yAAAAAAAAAAAAAAAAAAAA
AADwPwAAAAAAAOA/ACgoYmRkKSlvbgAAAAAAAAEAKGIpcGFpcnMAAAAAAABvbmUAAQAAAAQAAAB0aHJlZQAAAAMAAAAGCRkAKGEo
c2kpKXNoYXJlAAAAAAAA0D8AKGQpbW9zdAAoa+4AKHUpLnBhdGgAAAAvZXhhbXBsZS9vbmUvAABzbmFtZXMAAABhAGJjAAACBQYA
KGFzKQ==
""")


def read_table(data, start, end):
    """A GVDB hash table by name: who lists it, and a table, the names that
    it lists, or a value in a variant. Every place in it is looked at as GLib
    does, so an entry in the wrong bucket is not found."""
    bloom, count = struct.unpack_from("<II", data, start)
    first = start + 8 + 4 * (bloom & 0x07FFFFFF)
    items = first + 4 * count
    total = (end - items) // 24
    assert (end - items) % 24 == 0
    buckets = [*struct.unpack_from(f"<{count}I", data, first), total]

    def entry(at):
        return struct.unpack_from("<IIIHcxII", data, items + 24 * at)

    def name(at):
        _, _, begins, size, *_ = entry(at)
        return data[begins:begins + size].decode()

    found = {}
    for at in range(total):
        value, parent, _, _, code, begins, ends = entry(at)
        expected = 5381
        for byte in name(at).encode():
            expected = (expected * 33 + (byte - 256 if byte > 127 else byte)) % (1 << 32)
        assert value == expected
        assert buckets[value % count] <= at < buckets[value % count + 1]
        body = data[begins:ends]
        if code == b"H":
            body = read_table(data, begins, ends)
        elif code == b"L":
            body = sorted(map(name, struct.unpack(f"<{len(body) // 4}I", body)))
        else:
            assert code == b"v" and begins % 8 == 0
        assert name(at) not in found
        found[name(at)] = (None if parent == 0xFFFFFFFF else name(parent), body)
    return found


def read(data):
    signature, version, options, start, end = struct.unpack_from("<8sIIII", data)
    assert (signature, version, options) == (b"GVariant", 0, 0)
    return read_table(data, start, end)


class GSettings(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.folder = self.root / FOLDER
        self.folder.mkdir(parents=True)

    def test_it_holds_what_the_program_of_glib_makes(self):
        body, left_out = compile_gschemas({"example.gschema.xml": EXAMPLE.encode()})
        self.assertEqual(left_out, {})
        self.assertEqual(read(body), read(MADE_BY_GLIB))
        self.assertEqual(len(read(body)["example.One"][1]), 14)

    @unittest.skipUnless(shutil.which("glib-compile-schemas"), "no glib-compile-schemas on this host")
    def test_it_holds_what_the_program_on_this_host_makes(self):
        (self.folder / "example.gschema.xml").write_text(EXAMPLE, encoding="utf-8")
        subprocess.run(["glib-compile-schemas", "--strict", str(self.folder)], check=True, timeout=30)
        body, _ = compile_gschemas({"example.gschema.xml": EXAMPLE.encode()})
        self.assertEqual(read(body), read((self.folder / "gschemas.compiled").read_bytes()))

    def test_the_same_schemas_give_the_same_bytes(self):
        one = b'<schemalist><schema id="a"><key name="k" type="b"><default>true</default></key></schema></schemalist>'
        two = one.replace(b'"a"', b'"b"')
        self.assertEqual(
            compile_gschemas({"1": one, "2": two}), compile_gschemas({"2": two, "1": one})
        )

    def test_a_file_that_it_does_not_understand_is_left_out_as_a_whole(self):
        key = '<key name="other" type="i"><default>1</default></key>'
        for change in (
            ('type="b"><default>true', 'type="b"><default l10n="messages">true'),
            ('<key name="on" type="b">', '<child name="c" schema="example.Two"/><key name="on" type="b">'),
            ('<key name="count" type="i">', '<key name="count" type="i"><range min="-5" max="5"/>'),
            ('<default>-3<', '<default>yes<'),
            ('<default>-3<', '<default>3000000000<'),
            ('<default>-3<', '<default>true<'),
            ("<default>'wide'<", "<default>'huge'<"),
            ('type="u"', 'type="a{sv}"'),
            ('type="u"', 'type="(u"'),
            ('type="u"', 'type="v"'),
            ('id="example.Two"', 'id="example.Two" extends="example.One"'),
            ('path="/example/one/"', 'path="/example/one/" gettext-domain="x"'),
            ('id="example.Two">', 'id="example.Two">' + key + key),
            ("</schemalist>", ""),
        ):
            with self.subTest(change=change):
                text = EXAMPLE.replace(*change, 1)
                self.assertNotEqual(text, EXAMPLE)
                body, left_out = compile_gschemas({"bad.gschema.xml": text.encode()})
                self.assertIsNone(body)
                self.assertEqual(list(left_out), ["bad.gschema.xml"])

    def test_the_image_gets_it_with_a_list_of_what_is_left_out(self):
        self.assertEqual(install(self.root / "nowhere"), [])
        (self.folder / "example.gschema.xml").write_text(EXAMPLE, encoding="utf-8")
        (self.folder / "other.gschema.xml").write_text("<schemalist><flags/></schemalist>", encoding="utf-8")
        (self.folder / "10_vendor.gschema.override").write_text("[example.One]\non=false\n", encoding="utf-8")
        self.assertEqual(install(self.root), [
            "gsettings_schemas=1",
            "gsettings_left_out=10_vendor.gschema.override: changed defaults",
            "gsettings_left_out=other.gschema.xml: flags",
        ])
        made = self.folder / "gschemas.compiled"
        self.assertEqual(read(made.read_bytes()), read(MADE_BY_GLIB))
        self.assertEqual(made.stat().st_mode & 0o777, 0o644)
        # One that a package brought is kept.
        made.write_bytes(b"theirs")
        self.assertEqual(install(self.root), [])
        self.assertEqual(made.read_bytes(), b"theirs")


if __name__ == "__main__":
    unittest.main()
