"""Semantic checks for the seven fixed supplementary tasks.

The caller independently verifies process exit, capture completeness, and raw
byte equality. A true result here does not establish reproducibility.
"""
import re

_FIXED = {
    "rust-markdown": (
        b'["/opt/kagiroi/pkg/trial/bin/rust-markdown", "/tmp/input"]\n'
        b"<h1 id='orchard'>Orchard</h1>\n\n"
        b"<p>Pick <strong>plums</strong> and <em>pears</em>.</p>\n\n"
        b"<ul>\n<li>blue</li>\n\n<li>green</li>\n</ul>\n\n", b"",
    ),
    "jparse": (
        b"jparse : syntax analysis test for jaula version 1.4.0\n\n"
        b"usage : jparsefile_specs\n\nAnalyzing /tmp/input ...Ok.\n\n"
        b"Reduced expression of /tmp/input:\n"
        b'{ "group" : "trees", "rows" : [ { "id" : 17, "ok" : true }, '
        b'{ "id" : 23, "ok" : false } ], "tail" : null }\n\n',
        b"Execution finished. 1 file(s) successfully parsed.\n",
    ),
    "mp3val": (
        b'Analyzing file "input"...\n'
        b'INFO: "/tmp/input": 128 MPEG frames (MPEG 1 Layer III), +ID3v1, CBR\n'
        b"Done!\n", b"",
    ),
    "qalc": (b"%d\n" % (2**12 - 5*17), b""),
    "yodl": (b"document\n", b""),
}

_SFD_HEAD = b"""SplineFontDB: 3.0
FontName: Fixture-Regular
FullName: Fixture
FamilyName: Fixture
Weight: Medium
Copyright: "Original fixture"
Version: "1.0"
ItalicAngle: 0
UnderlinePosition: -100
UnderlineWidth: 40
Ascent: 1024
Descent: 0
LayerCount: 2
Layer: 0 0 "Back"  1
Layer: 1 0 "Fore"  0
FSType: 0
OS2Version: 0
OS2_WeightWidthSlopeOnly: 0
OS2_UseTypoMetrics: 0
CreationTime: """

_SFD_META = b"""PfmFamily: 33
TTFWeight: 500
TTFWidth: 5
LineGap: 72
VLineGap: 0
Panose: 2 0 6 4 0 0 0 0 0 0
OS2TypoAscent: 0
OS2TypoAOffset: 1
OS2TypoDescent: 0
OS2TypoDOffset: 1
OS2TypoLinegap: 0
OS2WinAscent: 0
OS2WinAOffset: 1
OS2WinDescent: 0
OS2WinDOffset: 1
HheadAscent: 0
HheadAOffset: 1
HheadDescent: 0
HheadDOffset: 1
OS2Vendor: 'PfEd'
Encoding: UnicodeBmp
UnicodeInterp: none
DisplaySize: -24
AntiAlias: 0
FitToEm: 1
WinInfo: 64 16 4
TeXData: 1 0 0 346030 173015 115343 0 1048576 115343 783286 444596 497025 792723 393216 433062 380633 303038 157286 324010 404750 52429 2506097 1059062 262144
BeginChars: 65536 1

StartChar: A
Encoding: 65 65 65
Width: 512
Flags: HW
LayerCount: 2
Fore
SplineSet
"""


def _outline():
    # Independently expand the original 8x8 BDF bitmap into its 18 closed
    # rectangles, in row-major order. Foreground width 512, ascent 1024.
    for row, mask in enumerate(bytes.fromhex("18 24 42 42 7E 42 42 00")):
        for col in range(8):
            if mask & (0x80 >> col):
                x, y = 64 * col, 1024 - 128 * row
                yield b"%d.000000 %d.000000 m 1\n" % (x, y)
                for point in ((x, y-128), (x+64, y-128), (x+64, y), (x, y)):
                    yield b" %d.000000 %d.000000 l 1\n" % point


_SFD_TAIL = _SFD_META + b"".join(_outline()) + b"EndSplineSet\nEndChar\n\nEndChars\nEndSplineFont\n"


def _font(stdout, stderr):
    if not stdout.startswith(_SFD_HEAD):
        return False
    stamp, _, tail = stdout[len(_SFD_HEAD):].partition(b"\n")
    return (
        re.fullmatch(rb"0|[1-9][0-9]{0,18}", stamp) is not None
        and int(stamp) < 2**63
        and tail == _SFD_TAIL
        and re.fullmatch(rb"Processed 1 glyphs in (?:0|[1-9][0-9]*)\.[0-9]{6} seconds\.\n", stderr)
        is not None
    )


_FIELDS = {
    b"Make": (b"Standard Fields", rb"Studio42"),
    b"Model": (b"Standard Fields", rb"Lens16"),
    b"Image Capture Date": (b"EXIF Fields", rb"2024:02:21 13:25:42"),
    b"Exif Image Width": (b"EXIF Fields", rb"16(?: pixels)?"),
    b"Exif Image Height": (b"EXIF Fields", rb"16(?: pixels)?"),
}


def _exif(stdout, stderr):
    if stderr or not stdout.startswith(b"File: /tmp/input\n") or not stdout.endswith(b"\n"):
        return False
    if re.search(rb"[^\t\n -~]|error|warning|fail|no exif|unknown field type", stdout, re.I):
        return False
    seen = set()
    section = None
    for line in stdout.split(b"\n")[1:]:
        line = line.strip()
        if not line or not line.strip(b"-"):
            continue
        head = line.rstrip(b" -")
        if head in (b"Standard Fields", b"EXIF Fields", b"Manufacturer Fields"):
            section = head
            continue
        if section is None or line.startswith(b"File:"):
            return False
        for label, (heading, pattern) in _FIELDS.items():
            match = re.fullmatch(re.escape(label) + rb"(?:[ \t]*[:=][ \t]*|[ \t]+)(.*)", line)
            if match:
                if heading != section or label in seen or not re.fullmatch(pattern, match[1]):
                    return False
                seen.add(label)
                break
    return seen == _FIELDS.keys()


def valid(key: str, stdout: bytes, stderr: bytes) -> bool:
    """Check complete streams from one invocation. No truncation or text cleanup."""
    if not isinstance(key, str) or not isinstance(stdout, bytes) or not isinstance(stderr, bytes):
        return False
    if key == "bdf2sfd":
        return _font(stdout, stderr)
    if key == "metacam":
        return _exif(stdout, stderr)
    return _FIXED.get(key) == (stdout, stderr)
