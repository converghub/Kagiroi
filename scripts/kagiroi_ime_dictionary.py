#!/usr/bin/env python3
"""Makes the word dictionary of DisplayOS's Japanese input.

Reads plain tables, one word a line:

    reading<TAB>surface<TAB>cost<TAB>class

The reading is hiragana (and the long mark), a lower cost makes a word more
likely, and the class is one of

  * a class of words that do not change (`n`, `ns`, `na`, `nt`, ...),
  * a class of words that do (`v5k`, `v1`, `a`, ...): the line gives the
    dictionary form and this script writes every inflected form, or
  * `LEFT>RIGHT`: what the word is to its left and to its right neighbour,
    for particles and endings.

Lines that are empty or start with `#` say nothing. Words with a character
that the terminal grid cannot draw (`assets/fonts/dawn-jp-16.bin` and ASCII)
are left out and counted.

    python3 -I -S scripts/kagiroi_ime_dictionary.py build
    python3 -I -S scripts/kagiroi_ime_dictionary.py check
    python3 -I -S scripts/kagiroi_ime_dictionary.py build --extra more.tsv --notice more-licence.txt

`build` writes `assets/ime/dawn-ime.dict` and its report; `check` builds in
memory and fails when the files in the tree differ. The output depends on
the input bytes alone: the same tables give the same file everywhere. Tables
given with `--extra` come after the project's own and each brings the text
of its licence, which goes into the file. Nothing is fetched.

The layout of the file is described in `src/ui/ime/dict.rs`, which reads it.
"""

import argparse
import hashlib
import json
import struct
import sys
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ASSETS = ROOT / "libraryOS/displayos/assets/ime"
FONT = ROOT / "libraryOS/displayos/assets/fonts/dawn-jp-16.bin"
DICT = ASSETS / "dawn-ime.dict"
REPORT = ASSETS / "dawn-ime.report.json"

VERSION = 1
# The engine's own limit, with the reason: the guest's self-build maps at
# most 24 MiB of one file, and DisplayOS is one file.
SIZE_LIMIT = 4 * 1024 * 1024
READING_LIMIT = 24
SURFACE_LIMIT = 24

STARTS, GLUES, WORD = 1, 2, 4

# Every class, in the order of its number, with its flags. At most 64: the
# engine keeps sets of them in one machine word.
CLASSES = [
    ("EDGE", STARTS),
    ("MARK", STARTS),
    ("UNKNOWN", STARTS | WORD),
    ("NUM", STARTS | GLUES),
    ("NUMS", STARTS | GLUES),
    ("LATIN", STARTS),
    # Words that start a phrase.
    ("N", STARTS | WORD),
    ("NS", STARTS | WORD),
    ("NA", STARTS | WORD),
    ("NT", STARTS | WORD),
    ("NP", STARTS | WORD),
    ("NH", STARTS | WORD),
    ("PRON", STARTS | WORD),
    ("K", STARTS | WORD),
    ("PRE", STARTS | GLUES | WORD),
    ("ADV", STARTS | WORD),
    ("ADN", STARTS | WORD),
    ("CONJ", STARTS | WORD),
    ("INT", STARTS | WORD),
    ("V", STARTS | WORD),
    ("VI", STARTS | WORD),  # a verb that takes no を
    ("A", STARTS | WORD),
    ("NF", 0),  # こと もの とき, to the right: no part of a compound
    # Words that go on with the phrase.
    ("CTR", WORD),
    ("SUF", WORD),
    # Forms of verbs and adjectives, to the right.
    ("VD", 0),  # 書く
    ("VP", 0),  # 書いた
    ("VM5", 0),  # 書か-
    ("VM1", 0),  # 食べ-(ない)
    ("VMS", 0),  # さ-(れる)
    ("VR", 0),  # 書き
    ("VTT", 0),  # 書い-(て)
    ("VTD", 0),  # 読ん-(で)
    ("VB", 0),  # 書け-(ば)
    ("VX", 0),  # 書け 書こう
    ("AD", 0),  # 高い
    ("AK", 0),  # 高く
    ("AT", 0),  # 高かっ-(た)
    ("AB", 0),  # 高けれ-(ば)
    ("AS", 0),  # 高-(そう)
    ("TE", 0),
    ("FIN", 0),
    # Endings, to the left: what they need before them.
    ("XN", 0),  # ない after 書か, 食べ
    ("XR5", 0),  # れる せる
    ("XR1", 0),  # られる させる
    ("XM", 0),  # ます たい after 書き
    ("XT", 0),  # て た
    ("XD", 0),  # で だ
    ("XB", 0),  # ば
    ("XS", 0),  # そう after 高, 書き
    ("XSUP", 0),  # いる おく after て
    ("XSU", 0),  # する after a noun
    ("XF", 0),  # だろう らしい after a whole clause
    ("COP", 0),  # だ です after a noun
    ("NAA", 0),  # な after 静か
    ("NAR", 0),  # the same, to its right
    # Particles.
    ("PC", 0),  # に へ と で から まで
    ("PCG", 0),  # が
    ("PCO", 0),  # を
    ("PT", 0),  # は も
    ("PNO", 0),  # の
    ("PX", 0),  # だけ しか ばかり など
    ("PE", 0),  # か よ ね
    ("PJ", 0),  # が けど から ので
]
IDS = {name: number for number, (name, _) in enumerate(CLASSES)}
assert len(CLASSES) <= 64

# What the engine gives to words it makes itself, in the header's order.
KNOWN = ["EDGE", "MARK", "UNKNOWN", "NUM", "NUMS", "LATIN", "N"]

NOUNS = ["N", "NS", "NA", "NT", "NP", "NH", "PRON", "K", "UNKNOWN", "LATIN"]
CONTENT = NOUNS + ["NUM", "NUMS", "PRE", "ADV", "ADN", "CONJ", "INT", "V", "VI", "A"]
NEVER = 30000
RARE = 8000


def connection_costs():
    """What it costs that a word of one class follows one of another."""
    cost = {}

    def put(rights, lefts, value):
        rights = rights.split() if isinstance(rights, str) else rights
        lefts = lefts.split() if isinstance(lefts, str) else lefts
        # What holds for case particles and for verbs holds for が and を
        # and for the verbs without を, unless a later line says otherwise.
        rights = rights + (["PCG", "PCO"] if "PC" in rights else [])
        lefts = lefts + (["PCG", "PCO"] if "PC" in lefts else []) + (["VI"] if "V" in lefts else [])
        for right in rights:
            for left in lefts:
                cost[right, left] = value

    # A whole clause may be followed by anything that starts a phrase; an
    # ending that does not fit is all but ruled out.
    for right, _ in CLASSES:
        for left, flags in CLASSES:
            cost[right, left] = 3200 if flags & STARTS else RARE

    for edge in ["EDGE", "MARK"]:
        put([edge], CONTENT, 300)
        put([edge], "PRON NT CONJ INT ADV ADN NP", 0)
        put([edge], "V A", 500)
        put([edge], "NUM", 300)
        put([edge], "NUMS", 600)
        put([edge], "PRE", 300)
        put([edge], "K", 900)
        put([edge], "PC PT PNO PX PE PJ COP", 3500)
        put([edge], "SUF CTR", 6000)
        put([edge], "XSU", 2500)
        put([edge], "MARK EDGE", 0)

    # Nouns.
    for noun in NOUNS:
        put([noun], "PC PT PNO", 0)
        put([noun], "PX", 200)
        put([noun], "COP", 300)
        put([noun], "PE", 1500)
        put([noun], "XF", 900)
        put([noun], "PJ", 1600)
        put([noun], "XSU", 1500)
        put([noun], "SUF", 300)
        put([noun], "MARK", 100)
        put([noun], "EDGE", 300)
        put([noun], "N NS NA", 2300)
        put([noun], "K", 3200)
        put([noun], "V", 2300)
        put([noun], "A", 2500)
        put([noun], "NT NP NH PRON", 3000)
        put([noun], "NUM", 2600)
        put([noun], "NUMS", 3400)
        put([noun], "ADV CONJ ADN PRE", 3600)
        put([noun], "INT", 2200)
    put("N K", "XSU", 2300)
    put("NS", "XSU", 0)
    put("NS", "N NS", 1900)
    put("NA", "NAA", 0)
    put("NA", "SUF", 900)
    # What is true of a noun is true of these, except that nothing is put
    # together with them: こと + 場 is not 言葉.
    for left, _ in CLASSES:
        cost["NF", left] = cost["N", left]
    put("NF", "SUF XSU", 6000)
    put("NF", "N NS NA K UNKNOWN", 4500)
    put("NT", "NT", 500)
    put("NT", "NUM", 300)
    put("NT", "NUMS", 600)
    put("NT", "N NS", 1500)
    put("NT", "V", 1200)
    put("NT", "ADV A NP PRON NH ADN", 1500)
    put("NP", "NP", 900)
    put("NP", "N NS", 1800)
    put("NP", "SUF", 0)
    put("NH", "SUF", 0)
    put("NH", "NH", 1500)
    put("PRON", "SUF", 900)
    put("PRON", "N NS NP NH", 3000)
    put("LATIN", "N NS", 900)
    put("N NS", "LATIN", 900)
    put("K", "SUF", 2500)

    # Numbers and counters.
    put("NUM", "CTR", 0)
    put("NUM", "NUM", 1200)
    put("NUM NUMS", CONTENT, 3500)
    put("NUM", "NUM", 1800)
    put("NUM", "N NS", 2600)
    put("NUM", "PC PT PNO PX COP PE", 1400)
    put("NUM", "MARK EDGE", 200)
    put("NUM", "SUF", 1500)
    put("NUMS", "CTR", 0)
    put("NUMS", CONTENT + ["MARK", "EDGE"], NEVER)
    put("NUMS", "PC PT PNO PX PE PJ COP XF XSU SUF", NEVER)
    for right in ["CTR", "SUF"]:
        put([right], "PC PT PNO", 0)
        put([right], "PX", 100)
        put([right], "COP", 200)
        put([right], "PE", 1200)
        put([right], "XF", 800)
        put([right], "PJ", 1500)
        put([right], "XSU", 3500)
        put([right], "SUF", 500)
        put([right], "MARK", 0)
        put([right], "EDGE", 100)
        put([right], "N NS NA", 1900)
        put([right], "NT", 1200)
        put([right], "V A ADV", 1600)
        put([right], "NUM", 1800)
        put([right], "NUMS", 2200)
        put([right], "NP NH PRON", 2500)
        put([right], "ADN CONJ INT PRE K", 3300)
    put("CTR", "V A", 600)
    put("CTR", "NUM", 200)
    put("CTR", "NUMS", 300)

    put("PRE", CONTENT, 6000)
    put("PRE", "N NS NA", 0)
    put("PRE", "NUM", 200)
    put("PRE", "K NH NP UNKNOWN", 1800)
    put("PRE", "V", 2200)
    put("PRE", "A", 3000)
    put("PRE", "MARK EDGE", NEVER)

    put("ADV", "V", 200)
    put("ADV", "A", 200)
    put("ADV", "NA NS ADN", 500)
    put("ADV", "N NT PRON NP NH", 1100)
    put("ADV", "ADV", 800)
    put("ADV", "NUM", 800)
    put("ADV", "MARK EDGE", 100)
    put("ADV", "PNO PC PT", 1400)
    put("ADV", "COP PE XF", 1400)
    put("ADV", "PX", 1800)
    put("ADV", "XSU", 700)
    put("ADN", "N NS NA NP NH", 0)
    put("ADN", "NT", 1200)
    put("ADN", "PRE K UNKNOWN LATIN", 800)
    put("ADN", "A", 1200)
    put("ADN", "V ADV PRON", 3500)
    put("ADN", "MARK EDGE", 4000)
    put("NAR", CONTENT, 3500)
    put("NAR", "N NS NA NP NH", 0)
    put("NAR", "PRE K UNKNOWN LATIN", 800)
    put("NAR", "NT PRON", 2200)
    put("NAR", "A", 1800)
    put("NAR", "MARK EDGE", 4000)
    put("CONJ", CONTENT, 200)
    put("CONJ", "MARK", 0)
    put("CONJ", "EDGE", 900)
    put("INT", CONTENT, 1800)
    put("INT", "MARK EDGE", 0)
    put("INT", "PE INT", 500)
    put("INT", "COP PJ", 1200)

    # Whole clauses: 書く, 書いた, 高い, です.
    for clause in ["VD", "VP", "AD"]:
        put([clause], "N NS NA NP NH UNKNOWN LATIN", 800)
        put([clause], "K", 2200)
        put([clause], "NT", 900)
        put([clause], "PRON", 1600)
        put([clause], "NUM", 2600)
        put([clause], "V A", 4200)
        put([clause], "ADV", 3000)
        put([clause], "PNO", 400)
        put([clause], "PJ", 0)
        put([clause], "PE", 200)
        put([clause], "XF", 200)
        put([clause], "PX", 400)
        put([clause], "PC", 1300)
        put([clause], "PT", 6000)
        put([clause], "MARK EDGE", 0)
        put([clause], "COP", 6000)
        put([clause], "SUF", 6000)
    put("VP", "NT PRON", 800)
    put("VP", "PC", 2000)
    put("VD", "PX", 200)
    put("AD", "COP", 0)
    put("AD", "PC", 3000)
    put("FIN", "PE PJ", 0)
    put("FIN", "MARK EDGE", 0)
    put("FIN", "XF", 2500)
    put("FIN", "PNO", 2500)
    put("FIN", CONTENT, 3000)

    # Forms that need their ending.
    for form in ["VM5", "VM1", "VMS", "VTT", "VTD", "VB", "AT", "AB"]:
        for left, _ in CLASSES:
            cost[form, left] = NEVER
    put("VM5 VM1", "XN", 0)
    put("VM5 VMS", "XR5", 0)
    put("VM1", "XR1", 0)
    put("VTT AT", "XT", 0)
    put("VTD", "XD", 0)
    put("VB AB", "XB", 0)
    put("VX", "PE", 200)
    put("VX", "PJ", 300)
    put("VX", "XF", 1500)
    put("VX", "MARK EDGE", 0)
    put("VX", CONTENT, 4000)
    put("VR", "XM", 0)
    put("VR", "XS", 200)
    put("VR", "MARK", 200)
    put("VR", "EDGE", 900)
    put("VR", "V", 1700)
    put("VR", "N NS", 2300)
    put("VR", "PC", 700)
    put("VR", "PT PNO", 1200)
    put("VR", "COP", 1300)
    put("VR", "SUF", 4000)
    put("VR", "PX PE", 2500)
    put("AK", "XN", 0)
    put("AK", "V", 100)
    put("AK", "XSU", 300)
    put("AK", "PT", 600)
    put("AK", "A ADV", 1400)
    put("AK", "N NS NA", 2200)
    put("AK", "MARK", 100)
    put("AK", "EDGE", 700)
    put("AS", "XS", 0)
    put("AS", CONTENT, 5000)
    put("AS", "MARK EDGE", 4000)
    put("AS", "N NS", 3500)

    put("TE", "XSUP", 0)
    put("TE", "V", 700)
    put("TE", "A NA", 1400)
    put("TE", "N NS NP NH", 1600)
    put("TE", "NT ADV", 1300)
    put("TE", "PRON", 1600)
    put("TE", "INT", 400)
    put("TE", "NUM", 2000)
    put("TE", "PT", 400)
    put("TE", "PC", 900)
    put("TE", "PE", 1200)
    put("TE", "PX", 800)
    put("TE", "MARK", 0)
    put("TE", "EDGE", 200)
    put("TE", "COP", 2500)
    put("TE", "PNO", 2800)

    # Particles.
    for particle in ["PC", "PT", "PX"]:
        put([particle], "N NS NA NP NH UNKNOWN LATIN", 300)
        put([particle], "V A", 0)
        put([particle], "NT NUM PRON ADN PRE", 300)
        put([particle], "ADV", 100)
        put([particle], "NUMS", 600)
        put([particle], "K", 1500)
        put([particle], "INT CONJ", 3000)
        put([particle], "MARK", 100)
        put([particle], "EDGE", 900)
    put("PC", "PT", 3000)
    put("PC", "PNO", 5000)
    put("PC", "PX", 1500)
    put("PC", "PC", 2500)
    put("PC", "COP", 900)
    put("PC", "PE", 3500)
    put("PCG", "N NS NA NP NH UNKNOWN LATIN", 900)
    put("PCO", "VI", 1600)
    put("PCO", "PT PX COP PE MARK EDGE", 2500)
    put("NT", "PCO", 1200)
    put("PC", "XSU", 200)
    put("PC", "NT", 0)
    put("PT", "XN", 2500)
    put("PT", "NT", 100)
    put("PT", "XSU", 500)
    put("PT", "PE COP", 2500)
    put("PX", "PC PT PNO", 100)
    put("PX", "COP", 200)
    put("PX", "XSU", 2500)
    put("PX", "PE", 1200)
    put("PNO", "N NS", 0)
    put("PNO", "NA NT NP NH UNKNOWN LATIN", 200)
    put("PNO", "PRON NUM", 400)
    put("PNO", "PRE ADN", 600)
    put("PNO", "K", 1500)
    put("PNO", "V", 1700)
    put("PNO", "A", 900)
    put("PNO", "ADV", 2200)
    put("PNO", "PC", 400)
    put("PNO", "PT", 300)
    put("PNO", "COP", 200)
    put("PNO", "XF", 400)
    put("PNO", "PX", 800)
    put("PNO", "PE", 3500)
    put("PNO", "MARK EDGE", 900)
    put("PE", "PE", 300)
    put("PE", "PJ", 400)
    put("PE", "PC PT", 800)
    put("PE", "PNO", 1500)
    put("PE", "V", 500)
    put("PE", "N NS NA", 2600)
    put("PE", "MARK EDGE", 0)
    put("PE", "XF", 1500)
    put("PJ", CONTENT, 200)
    put("PJ", "V A", 100)
    put("PJ", "K", 1500)
    put("PJ", "MARK", 0)
    put("PJ", "EDGE", 300)
    put("PJ", "PT", 800)
    put("PJ", "PE", 1200)
    put("PJ", "COP", 1500)
    put("PJ", "PNO", 1800)
    put("PJ", "XSU", 300)
    put("COP NAA", "EDGE", 0)
    # Nothing ends in the middle of a word.
    put("MARK", "MARK EDGE", 0)
    return cost


# Godan verbs: the last kana of the dictionary form, the five rows it runs
# through, and what て and た follow.
GODAN = {
    "v5u": ("う", "わいうえお", "っ", "VTT"),
    "v5k": ("く", "かきくけこ", "い", "VTT"),
    "v5g": ("ぐ", "がぎぐげご", "い", "VTD"),
    "v5s": ("す", "さしすせそ", "し", "VTT"),
    "v5t": ("つ", "たちつてと", "っ", "VTT"),
    "v5n": ("ぬ", "なにぬねの", "ん", "VTD"),
    "v5b": ("ぶ", "ばびぶべぼ", "ん", "VTD"),
    "v5m": ("む", "まみむめも", "ん", "VTD"),
    "v5r": ("る", "らりるれろ", "っ", "VTT"),
    # 行く: 行って. なさる, ください: 連用形 in い.
    "v5iku": ("く", "かきくけこ", "っ", "VTT"),
    "v5aru": ("る", "らいるれろ", "っ", "VTT"),
}

PLAIN = {
    "n": ("N", "N"),
    "ns": ("NS", "NS"),
    "na": ("NA", "NA"),
    "nt": ("NT", "NT"),
    "np": ("NP", "NP"),
    "nh": ("NH", "NH"),
    "pron": ("PRON", "PRON"),
    "k": ("K", "K"),
    "pre": ("PRE", "PRE"),
    "adv": ("ADV", "ADV"),
    "adn": ("ADN", "ADN"),
    "conj": ("CONJ", "CONJ"),
    "int": ("INT", "INT"),
    "ctr": ("CTR", "CTR"),
    "suf": ("SUF", "SUF"),
    "sufna": ("SUF", "NA"),
    "num": ("NUM", "NUM"),
}


def inflected(reading, surface, cost, kind):
    """The forms of a word given in its dictionary form: yields reading,
    surface, cost, left class and right class."""
    # `v1+XSUP`: the same verb, but as an ending after て.
    kind, _, left = kind.partition("+")
    if kind in GODAN:
        last, row, sound, te = GODAN[kind]
        left = left or "V"
        stem, kanji = cut(reading, last), cut(surface, last)
        for ending, extra, right in [
            (row[0], 0, "VM5"),
            (row[1], 0, "VR"),
            (row[2], 0, "VD"),
            (row[3], 100, "VB"),
            (row[3], 900, "VX"),
            (row[4] + "う", 100, "VX"),
            (sound, 0, te),
        ]:
            yield stem + ending, kanji + ending, cost + extra, left, right
        if kind == "v5aru":
            yield stem + "い", kanji + "い", cost + 200, left, "VX"
            return
        # 書ける: can write. A verb of its own in -eru, rarer than any verb
        # that is written so, however common the verb it comes from (なる).
        if left == "V" or kind != "v5r":
            for ending, extra, right in ICHIDAN:
                if right != "VX":
                    part = row[3] + ending
                    yield stem + part, kanji + part, max(cost + 700, 3200) + extra, left, right
    elif kind == "v1":
        left = left or "V"
        stem, kanji = cut(reading, "る"), cut(surface, "る")
        for ending, extra, right in ICHIDAN:
            yield stem + ending, kanji + ending, cost + extra, left, right
    elif kind == "vk":
        left = left or "V"
        stem, kanji = cut(reading, "くる"), cut(surface, "る")
        if not surface.endswith("来る"):
            kanji = cut(surface, "くる")
            forms = [("こ", "こ", "VM1"), ("き", "き", "VR"), ("くる", "くる", "VD"), ("くれ", "くれ", "VB"),
                     ("こい", "こい", "VX"), ("こよう", "こよう", "VX"), ("き", "き", "VTT")]
        else:
            forms = [("こ", "", "VM1"), ("き", "", "VR"), ("くる", "る", "VD"), ("くれ", "れ", "VB"),
                     ("こい", "い", "VX"), ("こよう", "よう", "VX"), ("き", "", "VTT")]
        for ending, written, right in forms:
            yield stem + ending, kanji + written, cost, left, right
    elif kind == "vs":
        left = left or "V"
        stem, kanji = cut(reading, "する"), cut(surface, "する")
        for ending, extra, right in [
            ("し", 0, "VM1"), ("さ", 0, "VMS"), ("し", 0, "VR"), ("する", 0, "VD"), ("すれ", 100, "VB"),
            ("しろ", 500, "VX"), ("せよ", 900, "VX"), ("しよう", 100, "VX"), ("し", 0, "VTT"),
            ("せず", 600, "TE"),
        ]:
            yield stem + ending, kanji + ending, cost + extra, left, right
    elif kind == "a":
        left = left or "A"
        stem, kanji = cut(reading, "い"), cut(surface, "い")
        for ending, extra, right in [
            ("い", 0, "AD"), ("く", 0, "AK"), ("かっ", 0, "AT"), ("けれ", 100, "AB"), ("くて", 0, "TE"),
            ("かろう", 900, "VX"),
        ]:
            yield stem + ending, kanji + ending, cost + extra, left, right
        if left == "A":
            yield stem, kanji, cost + 300, left, "AS"
            yield stem + "さ", kanji + "さ", cost + 500, "N", "N"
            yield stem + "み", kanji + "み", cost + 2500, "N", "N"
    else:
        raise ValueError(f"unknown class {kind!r}")


ICHIDAN = [
    ("", 0, "VM1"), ("", 0, "VR"), ("る", 0, "VD"), ("れ", 100, "VB"),
    ("ろ", 400, "VX"), ("よう", 100, "VX"), ("", 0, "VTT"),
]


def cut(text, ending):
    if not text.endswith(ending):
        raise ValueError(f"{text!r} does not end in {ending!r}")
    return text[: len(text) - len(ending)]


def code(ch):
    """The number of a kana: U+3041 on, and the long mark after ゖ."""
    if ch == "ー":
        return 0x56
    number = ord(ch) - 0x3041
    if not 0 <= number <= 0x55:
        raise ValueError(f"{ch!r} cannot be in a reading")
    return number


def drawable():
    font = FONT.read_bytes()
    chars = {chr(int.from_bytes(font[at : at + 2], "big")) for at in range(0, len(font), 35)}
    return chars | {chr(c) for c in range(0x20, 0x7F)}


def hiragana(text):
    return "".join(chr(ord(c) - 0x60) if "ァ" <= c <= "ヶ" else c for c in text)


class Table:
    """The words read so far: the cheapest line for every way to write a
    reading with the same classes."""

    def __init__(self):
        self.drawable = drawable()
        self.words = {}
        self.lines = 0
        self.left_out = 0
        self.by_class = {}

    def read(self, path):
        for number, line in enumerate(path.read_text("utf-8").splitlines(), 1):
            if not line.strip() or line.startswith("#"):
                continue
            try:
                reading, surface, cost, kind = line.split("\t")
                self.add(reading, surface, int(cost), kind)
            except ValueError as error:
                sys.exit(f"{path}:{number}: {error}")

    def add(self, reading, surface, cost, kind):
        self.lines += 1
        self.by_class[kind] = self.by_class.get(kind, 0) + 1
        if ">" in kind:
            left, right = kind.split(">")
            forms = [(reading, surface, cost, left, right)]
        elif kind in PLAIN:
            forms = [(reading, surface, cost, *PLAIN[kind])]
        else:
            forms = list(inflected(reading, surface, cost, kind))
        for reading, surface, cost, left, right in forms:
            if not reading or len(reading) > READING_LIMIT or len(surface) > SURFACE_LIMIT:
                raise ValueError("a reading and a surface have 1 to 24 characters")
            if not 0 <= cost < NEVER:
                raise ValueError(f"cost {cost} is out of range")
            if not set(surface) <= self.drawable:
                self.left_out += 1
                continue
            key = (bytes(code(c) for c in reading), surface, IDS[left], IDS[right])
            self.words[key] = min(cost, self.words.get(key, NEVER))


def pack(table, notices):
    classes = len(CLASSES)
    costs = connection_costs()
    matrix = b"".join(
        struct.pack("<H", costs[right, left]) for right, _ in CLASSES for left, _ in CLASSES
    )
    by_reading = {}
    for (reading, surface, left, right), cost in table.words.items():
        by_reading.setdefault(reading, []).append((cost, left, right, surface))
    readings = sorted(by_reading)
    # Surfaces share one pool; longer ones first, so that a word that is a
    # part of another takes no room of its own.
    wanted = set()
    for reading, entries in by_reading.items():
        for _, _, _, surface in entries:
            if stored(reading, surface):
                wanted.add(surface)
    places, joined = {}, ""
    # Looking for a word in all others is quick for the project's own tables
    # and would take hours for a million words.
    share = len(wanted) <= 100_000
    for surface in sorted(wanted, key=lambda s: (-len(s), s)):
        at = joined.find(surface) if share else -1
        if at < 0:
            at = len(joined)
            joined += surface
        places[surface] = at
    starts, letters, firsts, rows = [0], bytearray(), [0], bytearray()
    for reading in readings:
        letters += reading
        starts.append(len(letters))
        for cost, left, right, surface in sorted(by_reading[reading]):
            if stored(reading, surface):
                place, length = places[surface], len(surface)
            else:
                place, length = 0, 0 if plain(reading) == surface else 255
            rows += struct.pack("<IBBH", place | length << 24, left, right, cost)
        firsts.append(len(rows) // 8)
    units = joined.encode("utf-16-le")
    if len(units) != len(joined) * 2 or len(joined) >= 1 << 24:
        sys.exit("the surfaces do not fit their pool")
    parts = [
        bytes(flags for _, flags in CLASSES),
        matrix,
        struct.pack(f"<{len(starts)}I", *starts),
        bytes(letters),
        struct.pack(f"<{len(firsts)}I", *firsts),
        bytes(rows),
        units,
        notices,
    ]
    offsets, body, at = [], b"", 76
    for part in parts:
        offsets.append(at)
        padded = part + b"\0" * (-len(part) % 4)
        body += padded
        at += len(padded)
    head = struct.pack("<4I", classes, len(readings), len(rows) // 8, len(joined))
    head += struct.pack("<8I", *offsets) + struct.pack("<I", len(notices))
    head += bytes(IDS[name] for name in KNOWN) + b"\0"
    rest = head + body
    size = 16 + len(rest)
    block = b"KGRIME\0" + bytes([VERSION]) + struct.pack("<2I", size, zlib.crc32(rest)) + rest
    if size > SIZE_LIMIT:
        sys.exit(f"the dictionary is {size} bytes; the limit is {SIZE_LIMIT}")
    sections = dict(
        zip(
            ["flags", "connections", "reading_starts", "reading_letters", "first_entries", "entries", "surfaces",
             "notices"],
            map(len, parts),
        )
    )
    return block, sections, joined


def plain(reading):
    """The reading as the engine writes it (ゔ ゕ ゖ stay katakana)."""
    out = ""
    for number in reading:
        out += "ー" if number == 0x56 else chr((0x30A1 if 0x53 <= number <= 0x55 else 0x3041) + number)
    return out


def stored(reading, surface):
    written = plain(reading)
    katakana = "".join(chr(ord(c) + 0x60) if "ぁ" <= c <= "ゖ" else c for c in written)
    return surface not in (written, katakana)


def build(extra, notice_files):
    if len(extra) != len(notice_files):
        sys.exit("every --extra needs the --notice with its licence, in the same order")
    table = Table()
    sources = []
    for path in sorted((ASSETS / "words").glob("*.tsv")) + extra:
        table.read(path)
        sources.append({"name": path.name, "sha256": hashlib.sha256(path.read_bytes()).hexdigest()})
    notices = (ASSETS / "NOTICE.txt").read_bytes()
    for path in notice_files:
        notices += b"\n" + path.read_bytes()
    block, sections, joined = pack(table, notices)
    kanji = {c for c in joined if "一" <= c <= "鿿"}
    possible = {c for c in table.drawable if "一" <= c <= "鿿"}
    report = {
        "schema": "kagiroi.ime_dictionary_report.v1",
        "version": VERSION,
        "size": len(block),
        "size_limit": SIZE_LIMIT,
        "sha256": hashlib.sha256(block).hexdigest(),
        "source_lines": table.lines,
        "source_lines_by_class": dict(sorted(table.by_class.items())),
        "readings": len({reading for reading, *_ in table.words}),
        "entries": len(table.words),
        "forms_left_out_undrawable": table.left_out,
        "kanji_covered": len(kanji),
        "kanji_drawable": len(possible),
        "classes": len(CLASSES),
        "sections": sections,
        "sources": sources,
    }
    return block, (json.dumps(report, indent=2, ensure_ascii=False) + "\n").encode()


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("command", choices=["build", "check"])
    parser.add_argument("--extra", type=Path, action="append", default=[], metavar="TSV")
    parser.add_argument("--notice", type=Path, action="append", default=[], metavar="TXT")
    parser.add_argument("--out", type=Path, default=DICT)
    parser.add_argument("--report", type=Path, default=REPORT)
    args = parser.parse_args()
    block, report = build(args.extra, args.notice)
    if args.command == "check":
        stale = [p for p, b in [(args.out, block), (args.report, report)] if not p.is_file() or p.read_bytes() != b]
        if stale:
            sys.exit("not what the tables give: " + ", ".join(map(str, stale)))
    else:
        args.out.write_bytes(block)
        args.report.write_bytes(report)
    sys.stdout.write(report.decode())


if __name__ == "__main__":
    main()
