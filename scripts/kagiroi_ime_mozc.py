#!/usr/bin/env python3
"""Turns the Mozc OSS dictionary into word tables for the Japanese input.

The input is twelve files of google/mozc (README.txt, id.def and
dictionary00..09.txt of src/data/dictionary_oss) at the commit named below,
already on this machine; nothing is fetched. They are read as data and have
to have the hashes listed here. The output is a table of the input method's
own dictionary generator (`reading TAB surface TAB cost TAB LEFT>RIGHT`),
connection costs for the same classes, and a manifest.

    python3 -I -S scripts/kagiroi_ime_mozc.py fit     --source DIR
    python3 -I -S scripts/kagiroi_ime_mozc.py build   --source DIR
    python3 -I -S scripts/kagiroi_ime_mozc.py sizes   --source DIR
    python3 -I -S scripts/kagiroi_ime_mozc.py check   [--source DIR] [--distribution]
    python3 -I -S scripts/kagiroi_ime_mozc.py unpack  --out words.tsv
    python3 -I -S scripts/kagiroi_ime_mozc.py embed   [--distribution]
    python3 -I -S scripts/kagiroi_ime_mozc.py notices [--distribution]

`fit` estimates the class costs (see below) and writes them to
`tools/ime_mozc`. `build` uses those integers and nothing else that is
computed with floating point, so the same input gives the same words on
every machine. `check` verifies the files in the tree against the manifest
and the dictionary of the engine against the tables, and with the source
rebuilds and compares them. `unpack` writes the plain table for the
generator's `--extra`, in the scale of the generator's hand-set connection
costs and without what its own tables say already. `embed` does that and has
the generator build `dawn-ime.dict` with it. `notices` writes `NOTICE.txt`.

What may be distributed
-----------------------
Mozc's own licence text is not one of the twelve files. Until it is in the
tree (`LICENSE.mozc`, checked by its git blob id) `NOTICE.txt`, and with it
the dictionary, says that the build is for development only, and every
command that is given `--distribution` refuses. `LICENSE.mozc` is never
written or fetched by this script.

How the costs come about
------------------------
In the Mozc files a cost is -500 ln P(word | id), and the probabilities of
the words of one id add up to 1 (checked by `fit`). What joins the ids, the
connection matrix, is not among the files. Here it is estimated for the far
smaller class set of the input method:

1. `RULES` states by hand what may follow what, with rough weights.
2. A compound entry has one id to the left and another to the right, and its
   cost contains the step between them: the mass of the compounds that go
   from one class to the next is a lower bound of that step's probability.
3. Both are the prior of a hidden Markov model that is trained on the
   surfaces of `tools/ime_mozc/sentences.txt` (written for this project;
   expectation-maximisation with the word costs held fixed). That also gives
   P(id | class), which Mozc's words of one id (は, の, 今日) need most.

The fitted connection costs, -500 ln P(left class | right class), are shifted
per left class so that the best predecessor costs nothing; the shift is in
the words. They serve `build`, which keeps a rare compound only when its
parts convert to something else. The engine does not use them: it keeps the
hand-set connection costs of its generator, with which every ordinary word
that is converted alone comes out better (言葉 and not こと場).
"""

import argparse
import hashlib
import json
import lzma
import math
import sys
from collections import Counter, defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ASSETS = ROOT / "libraryOS/displayos/assets/ime/mozc"
FONT = ROOT / "libraryOS/displayos/assets/fonts/dawn-jp-16.bin"
GENERATOR = ROOT / "scripts/kagiroi_ime_dictionary.py"
TOOLS = ROOT / "tools/ime_mozc"
SENTENCES = TOOLS / "sentences.txt"
TERMS = TOOLS / "terms.txt"
REVIEWED = TOOLS / "reviewed.tsv"
CLASSES_TSV = TOOLS / "classes.tsv"
CONNECTIONS = TOOLS / "connections.tsv"
EVERYDAY = TOOLS / "everyday.tsv"
WORDS = ASSETS / "words.tsv.xz"
MANIFEST = ASSETS / "MANIFEST.json"
# README.txt and LICENSE of the source, unchanged, and the notice made of them.
README = ASSETS / "README.mozc"
LICENSE = ASSETS / "LICENSE.mozc"
NOTICE = ASSETS / "NOTICE.txt"
# The table as the generator takes it: made anew by `embed`, never committed.
UNPACKED = ROOT / "out/ime/mozc-words.tsv"

COMMIT = "022575cac15d137e593cda8899f9aeeaecde8c90"
# name, git blob id, SHA-256, size
SOURCES = [
    ("README.txt", "3e6b1d878d2538388d6a201b742f46f3c7f93adb",
     "6b1de66bc6fa30e0b45dc45b8c8f6c57bd78aff923c261a3efffac8eb86f7bac", 5750),
    ("id.def", "65e2e57dd658fa7bae3aa4ee177476fecc66fdab",
     "07a05a268c3783b7e02b36e4aa591555a2dd19a1f3c93891576740761c154f2d", 151747),
    ("dictionary00.txt", "e69a8266573a37f9f2e9be4d5bd7c02dcdb2f2fe",
     "039b20a4b438ab7093b5ac4cef156dac0b14b1a9085eaa8e2f1fb22be7c25e69", 7117042),
    ("dictionary01.txt", "cefbd5c6e6ab3711281cc522778a5bf00ff052a4",
     "520eff6061e4c5e353c9be3e5c1a15045073cf9f0a923dddac49a9ad326c1271", 6379481),
    ("dictionary02.txt", "f7ba31c798973d1b47303726974e607d15b8e418",
     "179724de6225d211ccaff4b9cffc77bb3c0efdb741b8048d732cc21f5732c2f1", 6494703),
    ("dictionary03.txt", "f226da6bdf7972813dc4e53a5e0849cfd9fe90c9",
     "ce17e3b0bcc99e93f62bfffce2a90b949cbddd1888ae39f8eed5ce1e39db8886", 7372167),
    ("dictionary04.txt", "ed1a94241599871676dd17c39729c393684b6b1c",
     "344ffdeb3e47da57bd61f205d44c7e603a3133c650efbe6fb2ebf1ba1d2cb85e", 5353565),
    ("dictionary05.txt", "af83effe89a8597420f712c430ea385be9dc50c7",
     "9b19fc5846dd7cb99ce8c042b4323221c612fe7a4ad74dae76d8709b3f3a188f", 5285802),
    ("dictionary06.txt", "3706b3bc7537304f856f00ad6dcecdc90ae2d03c",
     "81fdbd1c2c43be71c9fb29008be4816f2b67077a19c3ce9360c6f7a9b0de983b", 5342742),
    ("dictionary07.txt", "43f6cdd4d2e7d17d23960c35359920016c4e19a1",
     "22313f1e26bf6c79ae01e1097f64a610014025e3ae3de3ff9f0687084ec7f835", 5296664),
    ("dictionary08.txt", "ccf7593d5cb8c8a0cd9db009df93ade56ba024da",
     "65bb3f78f21dbe07597dbf484cdbf36a3d8a287c7eb02e32bdbb0523679d21bb", 4859410),
    ("dictionary09.txt", "97616beda3428cf28dfafa433b0ca4a15d8e564a",
     "4de999526072040953294b2b326db4a0064a2e896213246f6eb0969caf7cf5ce", 6656910),
]

# The LICENSE file at the root of that commit: git blob id and size.
LICENSE_BLOB, LICENSE_SIZE = "15ef0f074d90c3856c3202a9ab1a8a349ae57570", 5734

# The classes of the input method's generator, in its order.
CLASSES = (
    "EDGE MARK UNKNOWN NUM NUMS LATIN N NS NA NT NP NH PRON K PRE ADV ADN CONJ INT V VI A NF CTR SUF "
    "VD VP VM5 VM1 VMS VR VTT VTD VB VX AD AK AT AB AS TE FIN "
    "XN XR5 XR1 XM XT XD XB XS XSUP XSU XF COP NAA NAR PC PCG PCO PT PNO PX PE PJ"
).split()
# What a class is a part of. A generator that has more classes than the fit,
# or fewer, gets the costs of the parent for them.
PARENTS = {"PCG": "PC", "PCO": "PC", "VI": "V", "NAR": "ADN", "NF": "N"}
# How often a class is the left side of a word, per thousand words: the
# fallback of the rules. A class that is not here is never a left side.
LEFT_WEIGHT = dict(
    EDGE=45, MARK=70, UNKNOWN=2, NUM=12, NUMS=2, LATIN=3, N=190, NS=60, NA=22, NT=45, NP=15, NH=12, PRON=25, K=1,
    PRE=8, ADV=28, ADN=20, CONJ=10, INT=8, V=95, A=28, CTR=14, SUF=22, XN=14, XR5=9, XR1=5, XM=38, XT=80, XD=14,
    XB=6, XS=4, XSUP=40, XSU=30, XF=14, COP=30, NAA=8, PC=85, PCG=45, PCO=50, PT=60, PNO=75, PX=18, PE=18, PJ=30,
)
LEFTS = [name for name in CLASSES if name in LEFT_WEIGHT]
# Classes a word can have to its right.
RIGHTS = [name for name in CLASSES if name not in (
    "V", "VI", "A", "XN", "XR5", "XR1", "XM", "XT", "XD", "XB", "XS", "XSUP", "XSU", "XF", "COP", "NAA")]
# Classes of words, as against particles and endings.
CONTENT = set("N NS NA NT NP NH PRON ADV ADN CONJ INT V A".split())

# ---------------------------------------------------------------- the rules

_START = dict(N=24, NS=10, NA=4, NT=8, PRON=7, NH=3, NP=3, K=0.2, PRE=4, ADV=8, ADN=4, CONJ=3, INT=1.5, V=15, A=6,
              NUM=3, NUMS=1, LATIN=1, UNKNOWN=0.5)
_NOUN = dict(PC=51, PNO=18, PT=15, PX=4, COP=7, PE=1, MARK=6, EDGE=6, XF=0.5, PJ=0.3, SUF=3, N=2.5, NS=1.5, NA=0.3,
             V=1.5, A=0.7, NT=0.5, ADV=0.4, NUM=0.3, NUMS=0.1, PRON=0.2, ADN=0.2, XSU=0.3, PRE=0.2, CONJ=0.1)
_CLAUSE = dict(MARK=18, EDGE=16, PJ=20, PE=12, PNO=7, PC=5, XF=4, N=14, NS=4, NT=5, NA=0.7, PX=2, PRON=0.6, NP=0.8,
               NH=0.1, UNKNOWN=0.2, LATIN=0.2, PRE=0.5, A=0.3, V=0.4, ADV=0.2, NUM=0.2)


def _mix(*parts):
    out = Counter()
    for weight, part in parts:
        total = sum(part.values())
        for name, value in part.items():
            out[name] += weight * value / total
    return out


# right class -> weights of the left classes that follow it.
RULES = {
    "EDGE": _mix((1, _START)),
    "MARK": _mix((10, _START), (0.8, dict(EDGE=5, MARK=1, PC=0.5, PNO=0.1))),
    "UNKNOWN": _mix((10, _NOUN), (1, _START)),
    "LATIN": _mix((10, _NOUN), (1, _START), (1, dict(N=2, NS=1, SUF=1))),
    "NUM": _mix((6, dict(CTR=10)), (2, _NOUN), (1, dict(NUM=3, SUF=2, N=1))),
    "NUMS": dict(CTR=100),
    "N": _mix((1, _NOUN)),
    # こと, もの, とき: no part of a compound.
    "NF": _mix((1, {name: value for name, value in _NOUN.items() if name not in ("N", "NS", "NA", "SUF", "XSU")})),
    "NS": _mix((7, _NOUN), (3, dict(XSU=10, N=1.5, SUF=1.5, NS=1))),
    "NA": _mix((4, _NOUN), (4, dict(NAA=10, COP=4, PC=6)), (1, dict(SUF=1, N=1, NS=1, XS=0.6, A=0.5))),
    "NT": _mix((7, _NOUN), (3, _START), (0.5, dict(SUF=1))),
    "NP": _mix((8, _NOUN), (2, dict(SUF=6, N=2, NP=1.5, NS=0.6))),
    "NH": _mix((5, _NOUN), (5, dict(SUF=13, NH=5, N=1))),
    "PRON": _mix((9, _NOUN), (0.6, _START), (0.3, dict(SUF=1))),
    "K": _mix((9, _NOUN), (1, dict(SUF=1))),
    "PRE": dict(N=45, NS=25, NA=5, NT=3, NP=1, NH=0.3, V=3, SUF=2, NUM=5, CTR=3, A=0.5),
    "ADV": _mix((10, _START), (3, dict(PNO=2, PC=6, MARK=3, COP=2.5, EDGE=1, PT=1, XSU=3, PX=0.6, PE=0.3))),
    "ADN": dict(N=60, NS=12, NA=4, NT=7, XF=3, PRON=1, NP=1.5, NH=0.3, PRE=2, A=1, NUM=0.8, PNO=1, V=0.3, ADV=0.3,
                LATIN=0.4, UNKNOWN=0.3, ADN=0.1),
    "CONJ": _mix((6, _START), (3, dict(MARK=10, EDGE=0.5, PC=0.1))),
    "INT": _mix((3, _START), (6, dict(MARK=10, EDGE=3, COP=1, PE=0.6, PC=0.3, INT=0.5, PJ=0.2))),
    "CTR": _mix((7, _NOUN), (2, _START), (1.2, dict(SUF=5, PX=3, NUM=3, N=1.5, XSU=0.2))),
    "SUF": _mix((8, _NOUN), (0.8, dict(SUF=2, N=2, NS=1)), (0.4, _START)),
    "VD": _mix((1, _CLAUSE)),
    "VP": _mix((1, _CLAUSE)),
    "VM5": dict(XN=55, XR5=45),
    "VM1": dict(XN=85, XR1=15),
    "VMS": dict(XR5=100),
    "VR": dict(XM=62, XS=3, V=7, N=3, NS=1, SUF=1.5, MARK=7, EDGE=2, PC=6, PT=1, PNO=1, COP=0.6, PX=0.3, XSU=0.4,
               XSUP=0.5),
    "VTT": dict(XT=100),
    "VTD": dict(XD=100),
    "VB": dict(XB=100),
    "VX": dict(MARK=40, EDGE=40, PE=8, PJ=8, XM=1, XF=0.3, PC=1),
    "AD": _mix((8, _CLAUSE), (1, dict(COP=10))),
    "AK": dict(XN=8, V=34, XSU=5, PT=6, PC=1, MARK=6, EDGE=2, N=6, NS=3, A=3, NA=2, ADV=1, NT=1, XSUP=0.3),
    "AT": dict(XT=100),
    "AB": dict(XB=100),
    "AS": dict(XS=85, XM=10, N=2, SUF=2, NS=0.5),
    "TE": dict(XSUP=48, V=11, PT=9, MARK=9, EDGE=3, N=5, NS=2.5, A=3, NA=1, PC=4, NT=1, ADV=1, PRON=0.6, PNO=0.3,
               COP=0.4, PE=1, NP=0.2, NH=0.1, NUM=0.3),
    "FIN": dict(MARK=45, EDGE=18, PE=22, PJ=11, COP=0.8, XF=0.5, PC=0.8, N=0.4, PNO=0.2),
    "NAR": dict(N=55, NS=16, NA=1, NT=4, PNO=12, NP=1, NH=0.2, PRON=0.6, PRE=2, A=0.4, NUM=0.2, V=0.2, XF=2,
                UNKNOWN=0.3, LATIN=0.2),
    "PCG": _mix((10, _START), (4, dict(V=8, A=4, NA=2, MARK=1))),
    "PCO": _mix((10, _START), (6, dict(V=10, XSU=3, NS=2, A=0.3, MARK=0.3))),
    "PC": _mix((10, _START), (2, dict(V=10, XSU=3, PT=4, NS=2, A=2, PNO=1, MARK=1, PX=0.5, COP=0.5, EDGE=0.3))),
    "PT": _mix((10, _START), (1.5, dict(A=4, V=3, MARK=3, XSU=0.3, EDGE=0.3))),
    "PNO": _mix((10, _START), (3, dict(N=8, PC=8, PT=5, COP=6, XF=2, NS=2, PE=2, MARK=1, EDGE=0.5, PX=0.5))),
    "PX": _mix((10, _START), (8, dict(PNO=4, PC=7, PT=3, COP=4, MARK=2, PE=1, EDGE=0.5, XSU=0.3))),
    "PE": dict(EDGE=26, MARK=40, PC=8, PT=5, N=3, V=5, A=1, PE=4, PJ=1, ADV=1, PNO=1, NS=1, NA=0.6, NT=0.6, XSU=0.2,
               COP=0.6),
    "PJ": _mix((6, _START), (3, dict(MARK=10, EDGE=3, PT=2, COP=0.8, PE=0.6, PC=0.4, PNO=0.2, XSU=0.5))),
}


def rule_costs():
    """P(left | right) by the rules alone."""
    everything = sum(LEFT_WEIGHT.values())
    out = {}
    for right in RIGHTS:
        row = {"PC": 0, **RULES[right]}
        # The rules count が and を among the case particles.
        noun = right in "N NF NS NA NT NP NH PRON K NUM CTR SUF UNKNOWN LATIN PNO PX PE".split()
        whole = row.get("PC", 0)
        for name, part in (("PCG", 0.19), ("PCO", 0.27)) if noun else (("PCG", 0.05), ("PCO", 0.03)):
            row[name] = whole * part
            row["PC"] -= whole * part
        total = sum(row.values())
        out[right] = {left: 0.9995 * row.get(left, 0) / total + 0.0005 * LEFT_WEIGHT[left] / everything
                      for left in LEFTS}
    return out


# ------------------------------------------------- Mozc's ids to the classes

_NOUN_LEFT = {"一般": "N", "引用文字列": "N", "接続詞的": "N", "接尾可能": "N", "サ変接続": "NS", "形容動詞語幹": "NA",
              "ナイ形容詞語幹": "NA", "副詞可能": "NT", "代名詞": "PRON"}
# Verbs that follow て, and those that swallow it.
_AFTER_TE = set("いる おく いただく いく 行く ゆく くる 来る しまう みる くれる もらう もらえる くださる 下さる あげる 上げる やる "
                "おる ある まいる 参る みせる 頂く はる いける らっしゃる いらっしゃる たまう 給う".split())
_AS_TE = set("てる てく とく ちゃう たげる ちまう たる とる く".split())
_AS_DE = set("でる でく どく じゃう だる どる じまう".split())
_ADJECTIVE = {"仮定形": "AB", "基本形": "AD", "基本形-促音便": "AD", "連用タ接続": "AT", "連用テ接続": "AK",
              "ガル接続": "AS", "口語基本形": "AD", "体言接続": "ADN"}


def _noun_classes(kind, sub, word):
    if kind in _NOUN_LEFT:
        return _NOUN_LEFT[kind], _NOUN_LEFT[kind]
    if kind == "動詞非自立的":
        return "XSUP", "VX"
    if kind == "特殊":
        return "XF", "NA"
    if kind == "数":
        return "NUM", "NUM"
    if kind == "固有名詞":
        name = "NH" if sub == "人名" else "NP"
        return name, name
    if kind == "接尾":
        if sub == "助数詞":
            return "CTR", "CTR"
        if sub == "助動詞語幹":
            return "XS", "NA"
        if sub == "特殊":
            return ("XM" if word in ("方", "カタ", "たて", "っぷり", "ぶり") else "XS"), "N"
        return "SUF", {"サ変接続": "NS", "副詞可能": "NT", "形容動詞語幹": "NA", "地域": "NP"}.get(sub, "SUF")
    # 非自立
    if word in ("の", "ん", "のん", "ン"):
        return "PNO", "PNO"
    if sub in ("助動詞語幹", "形容動詞語幹"):
        return "XF", "NA"
    return ("XM" if word == "かた" else "N"), ("NF" if sub == "一般" else "NT")


def _verb_rights(conjugation, form, reading):
    """The right classes of a form, each with what has to be added to it."""
    ichidan = conjugation.startswith("一段")
    godan_s = reading.endswith("し") and conjugation in ("五段動詞", "五段・サ行")
    if form == "基本形":
        return [("", "VD")]
    if form == "仮定形":
        return [("", "VB")]
    if form in ("命令ｅ", "命令ｒｏ", "命令ｉ"):
        return [("", "VX")]
    if form == "未然ウ接続":
        return [("う", "VX")]
    if form == "連用タ接続":
        if conjugation.startswith(("五段・カ行", "五段・ワ行", "五段・ラ行")):
            return [("", "VTT")]
        if conjugation == "五段・マ行" or reading.endswith(("ん", "い")):
            return [("", "VTD")]
        return [("", "VTT")]
    if form == "連用形":
        if ichidan or godan_s or conjugation.startswith(("カ変", "サ変")):
            return [("", "VR"), ("", "VTT")]
        return [("", "VR")]
    if form == "未然形":
        if ichidan or conjugation.startswith("カ変"):
            return [("", "VM1")]
        if conjugation.startswith("サ変"):
            return [("", "VM1")] if reading.endswith(("し", "じ")) else [("", "VMS")] if reading.endswith("さ") else []
        return [("", "VM5")]
    if form == "未然レル接続" and conjugation == "サ変・スル":
        return [("", "VMS")]
    if form == "未然特殊" and conjugation.startswith("五段"):
        return [("", "VM5")]
    if form == "未然ヌ接続" and conjugation == "サ変・スル":
        return [("ず", "TE")]
    return []


def _verb_lefts(kind, conjugation, word):
    if kind == "接尾":
        if word in ("れる", "せる", "す", "さす"):
            return ["XR5"]
        if word in ("られる", "させる"):
            return ["XR1"]
        return ["XS"] if word == "がる" else ["XM"] if word in ("がかる", "掛かる", "付ける") else []
    if kind == "非自立":
        if word in _AS_TE:
            return ["XT"]
        if word in _AS_DE:
            return ["XD"]
        if word in _AFTER_TE:
            return ["XSUP"]
        if word in ("いたす", "致す", "できる", "なさる", "願う", "願える"):
            return ["XSU"]
        return ["XM"]
    if conjugation == "サ変・スル" or word in ("出来る", "できる"):
        return ["XSU", "V"]
    return ["V"]


def _katakana(text):
    return any("ァ" <= ch <= "ヶ" for ch in text)


def convert(pos, reading, surface):
    """The words one Mozc entry becomes: reading, surface, left class, right
    class and a variant that tells them apart where an entry gives several."""
    part, kind, sub, _, conjugation, form, word = pos

    def one(left, right, variant=""):
        return [(reading, surface, left, right, variant)]

    def adjective(left):
        right = _ADJECTIVE.get(form)
        if right is None or (right == "ADN" and not surface.endswith("き")):
            return []
        if right == "AK":
            # 高く, and 高くて as one word: て itself does not follow AK.
            return [] if surface.endswith("っ") else one(left, "AK") + [
                (reading + "て", surface + "て", left, "TE", "te")]
        out = one(left, right)
        if right == "AS" and left == "A":
            out.append((reading + "さ", surface + "さ", "N", "N", "sa"))
        return out

    if part == "名詞":
        return one(*_noun_classes(kind, sub, word))
    if part == "動詞":
        if conjugation.startswith(("文語", "四段", "下二", "ラ変")):
            return []
        # Written in katakana, an auxiliary is only ever an emphasis.
        if kind != "自立" and _katakana(surface):
            return []
        return [(reading + more, surface + more, left, right, left if left == "XSU" and kind == "自立" else "")
                for left in _verb_lefts(kind, conjugation, word)
                for more, right in _verb_rights(conjugation, form, reading)]
    if part == "形容詞":
        if kind == "自立":
            return adjective("A")
        if kind == "接尾":
            return adjective("SUF")
        return adjective("XSUP" if word in ("ほしい", "欲しい", "よい", "いい", "良い") else "XM")
    if part == "副詞":
        return one("ADV", "ADV")
    if part == "連体詞":
        return one("ADN", "ADN")
    if part == "接続詞":
        return one("CONJ", "CONJ")
    if part in ("感動詞", "フィラー"):
        return one("INT", "INT")
    if part == "接頭詞":
        return one("PRE", "PRE")
    if part not in ("助詞", "助動詞") or _katakana(surface):
        return []
    if part == "助詞":
        if kind == "格助詞" and sub == "連語":
            if word in ("という", "っていう"):
                return one("PC", "ADN") + one("PJ", "ADN", "pj")
            return one("PC", "ADN" if word in ("ていう", "とかいう", "ってな") else "PC")
        if kind in ("格助詞", "副詞化"):
            own = {"が": "PCG", "を": "PCO"}.get(word, "PC")
            return one(own, own)
        if kind == "連体化":
            return one("PNO", "PNO")
        if kind == "係助詞":
            return one("PT", "PT") if word in ("は", "も") else one("PX", "PX")
        if kind == "副助詞":
            return one("PX", "PX")
        if kind == "並立助詞":
            if word in ("たり", "だり"):
                return one("XT" if word == "たり" else "XD", "TE")
            return one("PC", "PC") if word in ("と", "や", "とか") else one("PX", "PX")
        if kind == "接続助詞":
            if word in ("て", "たって", "ちゃ", "ちゃあ", "ちゃー"):
                return one("XT", "TE")
            if word in ("で", "じゃ", "じゃあ", "じゃー"):
                return one("XD", "TE")
            if word == "ば":
                return one("XB", "PJ")
            if word in ("ながら", "つつ", "がてら"):
                return one("XM", "TE")
            return [] if word in ("に", "ど", "ども") else one("PJ", "PJ")
        return one("PE", "PE") if kind in ("終助詞", "副助詞／並立助詞／終助詞") else []
    # 助動詞. だろう and でしょう follow a noun as well as a clause.
    likely = [(reading + "う", surface + "う", "COP", "FIN", "u"), (reading + "う", surface + "う", "XF", "FIN", "xf")]
    if conjugation == "特殊・マス" and word == "ます":
        table = {"基本形": [("", "FIN")], "連用形": [("", "AT")], "未然形": [("", "VM1"), ("", "VX")],
                 "未然ウ接続": [("う", "FIN")], "仮定形": [("", "VB")]}
        return [(reading + more, surface + more, "XM", right, right) for more, right in table.get(form, [])]
    if conjugation == "特殊・デス" and word == "です":
        if form == "未然形":
            return likely + one("PE", "PE", "pe")
        return one("COP", "FIN" if form == "基本形" else "AT")
    if conjugation == "特殊・ダ":
        if form == "未然形":
            return likely
        if form == "仮定形":
            return one("COP", "PJ") + one("PJ", "PJ", "pj")
        return {"基本形": one("COP", "FIN"), "連用タ接続": one("COP", "AT"), "連用形": one("COP", "TE"),
                "体言接続": one("NAA", "NAR")}.get(form, [])
    if conjugation == "特殊・タ":
        left = "XD" if surface.startswith("だ") else "XT"
        if form == "未然形":
            return [(reading + "う", surface + "う", left, "FIN", "u")]
        return one(left, "VP" if form == "基本形" else "PJ")
    if conjugation in ("特殊・タイ", "特殊・ナイ") and word in ("たい", "ない"):
        left = "XM" if word == "たい" else "XN"
        if form == "連用デ接続":
            return [(reading + "で", surface + "で", left, "TE", "de")]
        return [] if form == "体言接続" else adjective(left)
    if conjugation == "特殊・ヌ":
        right = {"連用形": "TE", "連用ニ接続": "TE", "基本形": "FIN", "体言接続": "ADN", "仮定形": "AB"}.get(form)
        return one("XN", right) if right else []
    if conjugation in ("不変化型", "不変化形"):
        if word in ("ん", "へん", "ぬ"):
            return one("XN", "FIN")
        if word in ("じゃん", "やん"):
            return one("PE", "PE")
        return one("XF", "FIN") if word == "まい" else []
    if conjugation == "形容詞・イ段" and word == "らしい":
        return [] if form == "体言接続" else adjective("XF")
    if conjugation == "文語・ベシ":
        right = {"体言接続": "NA", "基本形": "FIN", "連用形": "AK"}.get(form)
        return one("XF", right) if right else []
    if conjugation == "五段・ラ行アル":
        return [(reading + more, surface + more, "V", right, "")
                for more, right in _verb_rights("五段・ラ行", form, reading)]
    if conjugation == "五段・ラ行特殊" and word == "ござる":
        return [(reading + more, surface + more, "XSUP", right, "")
                for more, right in _verb_rights(conjugation, form, reading)]
    return []


def compound_left(pos):
    """The left class of a compound that starts with this id; None for one
    that starts with a particle or an ending."""
    part, kind, sub, _, _, _, word = pos
    if part == "名詞":
        return _noun_classes(kind, sub, word)[0]
    if part == "動詞":
        return "V" if kind == "自立" else None
    if part == "形容詞":
        return "A" if kind == "自立" else None
    return {"副詞": "ADV", "連体詞": "ADN", "接続詞": "CONJ", "感動詞": "INT", "接頭詞": "PRE"}.get(part)


def compound_inner(pos):
    """The right class inside a compound that starts with this id."""
    part, kind, sub, _, conjugation, form, word = pos
    if part == "名詞":
        return _noun_classes(kind, sub, word)[1]
    if part == "動詞":
        rights = _verb_rights(conjugation, form, "")
        return rights[0][1] if rights and not rights[0][0] else None
    if part == "形容詞":
        return _ADJECTIVE.get(form)
    return {"副詞": "ADV", "連体詞": "ADN", "接続詞": "CONJ", "感動詞": "INT", "接頭詞": "PRE"}.get(part)


# -------------------------------------------------------------------- input

KANA = {chr(code) for code in range(0x3041, 0x3097)} | {"ー"}


def hiragana(text):
    return "".join(chr(ord(ch) - 0x60) if "ァ" <= ch <= "ヶ" else ch for ch in text)


def katakana(text):
    return "".join(chr(ord(ch) + 0x60) if "ぁ" <= ch <= "ゖ" else ch for ch in text)


def drawable():
    """What the terminal grid has a bitmap for (src/ui/text/japanese.rs)."""
    font = FONT.read_bytes()
    chars = {chr(int.from_bytes(font[at : at + 2], "big")) for at in range(0, len(font), 35)}
    return chars | {chr(code) for code in range(0x21, 0x7F)}


def read_sources(folder):
    """The twelve files, each as listed above or not at all."""
    out = {}
    for name, blob, sha256, size in SOURCES:
        data = (folder / name).read_bytes()
        git = hashlib.sha1(b"blob %d\0" % len(data) + data).hexdigest()
        if (len(data), git, hashlib.sha256(data).hexdigest()) != (size, blob, sha256):
            sys.exit(f"{name} is not the file of {COMMIT[:12]}")
        out[name] = data
    return out


def read_ids(data):
    ids = {}
    for line in data.decode("utf-8").splitlines():
        number, name = line.split(" ", 1)
        # One id is the comma itself, quoted.
        fields = ["記号", "読点", "*", "*", "*", "*", ","] if '"' in name else name.split(",")
        ids[int(number)] = tuple((fields + ["*"] * 7)[:7])
    return ids


# The readings of words that have an id of their own come out nearly alike in
# Mozc's files (上: かみ 440, うえ 574, じょう 696). What the rarer ones cost more
# is set by hand.
READINGS = {
    ("かみ", "上"): 2400, ("じょう", "上"): 1500, ("しも", "下"): 2400, ("げ", "下"): 1500, ("もと", "下"): 900,
    ("もく", "木"): 2200, ("しょく", "色"): 1500, ("うお", "魚"): 1500, ("おん", "音"): 1000, ("ね", "音"): 1500,
    ("がつ", "月"): 1500, ("げつ", "月"): 1500, ("づき", "月"): 800, ("ぺい", "北"): 3000, ("ぺー", "北"): 3000,
    ("こんにち", "今日"): 600, ("し", "子"): 2500, ("ね", "子"): 2000, ("ぜん", "前"): 1500, ("もと", "本"): 2400,
    ("はざま", "間"): 1500, ("たな", "店"): 2200, ("ためし", "例"): 800, ("かんばせ", "顔"): 2000, ("くだん", "件"): 800,
    ("くだり", "件"): 800, ("た", "他"): 400,
}


class Dictionary:
    """The entries as words of the input method's classes."""

    READING_LIMIT = SURFACE_LIMIT = 24

    def __init__(self, sources):
        self.ids = read_ids(sources["id.def"])
        self.left_out = Counter()
        self.mass = Counter()
        self.steps = Counter()
        self.words = []
        self.rows = 0
        chars = drawable()
        for name in sorted(n for n in sources if n.startswith("dictionary")):
            for line in sources[name].decode("utf-8").splitlines():
                self._row(line.split("\t"), chars)

    def _row(self, fields, chars):
        self.rows += 1
        reading, left, right, cost, surface = fields[:5]
        left, right, cost = int(left), int(right), int(cost)
        if left == right:
            self.mass[left] += math.exp(-cost / 500)
        else:
            self.steps[left, right] += math.exp(-cost / 500)
        if len(fields) > 5:
            # SPELLING_CORRECTION: the reading is a common mistake.
            return self._leave("a correction of a misspelling")
        reading = hiragana(reading)
        if not set(reading) <= KANA:
            return self._leave("the reading is not kana")
        if not set(surface) <= chars:
            return self._leave("a character has no bitmap")
        if not 1 <= len(reading) <= self.READING_LIMIT or not 1 <= len(surface) <= self.SURFACE_LIMIT:
            return self._leave("too long")
        cost += READINGS.get((reading, surface), 0) if self.ids[left][6] != "*" else 0
        if left == right:
            words = convert(self.ids[left], reading, surface)
            if not words:
                return self._leave("a form or a class that is not used")
            for reading, surface, before, after, variant in words:
                self.words.append((reading, surface, before, after, (left, variant), cost, None))
            return None
        before = compound_left(self.ids[left])
        if before is None or self.ids[right][0] not in ("名詞", "動詞", "形容詞"):
            return self._leave("a compound that starts or ends with an ending")
        words = [w for w in convert(self.ids[right], reading, surface) if w[4] not in ("te", "sa", "XSU")]
        if not words:
            return self._leave("a form or a class that is not used")
        for reading, surface, inner, after, _ in words:
            self.words.append((reading, surface, before, after, (left, "c"), cost, inner))
        return None

    def _leave(self, why):
        self.left_out[why] += 1


ROWS = ["あいうえお", "かきくけこ", "がぎぐげご", "さしすせそ", "たちつてと", "なにぬねの", "ばびぶべぼ", "まみむめも",
        "らりるれろ", "わいうえお"]


def lemma(pos, reading, surface, right):
    """The dictionary form an inflected word belongs to: its reading and
    surface, or None when it stands for itself."""
    part, kind, _, _, conjugation, form, _ = pos
    if part == "形容詞" and kind == "自立":
        ending = {"AD": "い", "AK": "く", "TE": "くて", "AT": "かっ", "AB": "けれ", "AS": "", "ADN": "き", "N": "さ"}[right]
        if not (reading.endswith(ending) and surface.endswith(ending)):
            return reading, surface
        cut = len(ending)
        return reading[: len(reading) - cut] + "い", surface[: len(surface) - cut] + "い"
    if part != "動詞" or kind != "自立":
        return None
    if conjugation.startswith("一段"):
        ending = {"VD": "る", "VB": "れ", "VR": "", "VTT": "", "VM1": "", "VX": "ろ"}.get(right, "")
        if form == "未然ウ接続":
            ending = "よう"
        if not (reading.endswith(ending) and surface.endswith(ending)):
            return reading, surface
        cut = len(ending)
        return reading[: len(reading) - cut] + "る", surface[: len(surface) - cut] + "る"
    if conjugation.startswith("五段"):
        if form == "未然ウ接続":
            reading, surface = reading[:-1], surface[:-1]
        last, stem, written = reading[-1:], reading[:-1], surface[:-1]
        if form == "連用タ接続":
            if conjugation.startswith("五段・カ行"):
                return stem + "く", written + "く"
            if conjugation.startswith("五段・ワ行"):
                return stem + "う", written + "う"
            # っ is the end of つ and る verbs, ん of む, ぶ and ぬ verbs.
            return stem + {"い": "ぐ"}.get(last, last), written + {"い": "ぐ"}.get(last, last)
        if conjugation.startswith("五段・ワ行") or (form in ("未然形", "連用形") and last == "わ"):
            return stem + "う", written + "う"
        for row in ROWS[:-1]:
            if last in row and not (last in "いうえお" and "カ行" not in conjugation and "ラ行" not in conjugation
                                    and row == ROWS[0]):
                return stem + row[2], written + row[2]
        return stem + last, written + last
    return None


class Lemmas:
    """The inflected words by their dictionary form, with the cheapest of
    their common forms. The past stem of a godan verb does not tell its row
    (っ, ん), so it belongs to the likeliest verb that begins the same way."""

    COMMON = {"VD", "VR", "VTT", "VTD", "AD", "AK"}

    def __init__(self, dictionary):
        self.ids = dictionary.ids
        self.cost, self.stems = {}, defaultdict(set)
        self.known = {}
        for reading, surface, _, right, key, cost, _ in dictionary.words:
            found = self._plain(key, reading, surface, right)
            if found is None or right not in self.COMMON:
                continue
            self.cost[found] = min(cost, self.cost.get(found, cost))
            if right == "VD":
                self.stems[found[0][:-1], found[1][:-1]].add(found)

    def _plain(self, key, reading, surface, right):
        return None if key[1] == "c" else lemma(self.ids[key[0]], reading, surface, right)

    def of(self, key, reading, surface, right):
        """Reading and surface of the dictionary form; None for a word that
        does not inflect."""
        found = self._plain(key, reading, surface, right)
        if found is None or found[0][-1:] != found[1][-1:] or found[0][-1:] not in ("っ", "ん"):
            return found
        if found not in self.known:
            ends = "つるうく" if found[0].endswith("っ") else "むぶぬ"
            near = [other for other in self.stems.get((found[0][:-1], found[1][:-1]), ()) if other[0][-1] in ends]
            self.known[found] = min(near, key=lambda other: (self.cost[other], other)) if near else found
        return self.known[found]


# ---------------------------------------------------------------------- fit

# Pseudo-counts of the prior, in steps and in words.
STEP_PRIOR, ID_PRIOR = 10.0, 5.0
ROUNDS = 6
KEEP = 0.9
KANJI_NUMERALS = set("一二三四五六七八九十百千万億〇")


def id_weight(key, ids):
    """How usual an id is within its class before any text was read."""
    number, variant = key
    part, kind, _, _, conjugation, form, word = ids[number]
    weight = 1.0
    if part in ("動詞", "助動詞"):
        weight = {"未然形": 8, "連用形": 25, "基本形": 25, "連用タ接続": 22, "仮定形": 3, "命令ｅ": 1, "命令ｒｏ": 0.6,
                  "命令ｉ": 0.6, "未然ウ接続": 2, "未然特殊": 0.5}.get(form, 1)
    if part == "形容詞":
        weight = {"基本形": 35, "連用テ接続": 25, "連用タ接続": 10, "仮定形": 3, "ガル接続": 6, "体言接続": 2,
                  "口語基本形": 0.3, "基本形-促音便": 0.05}.get(form, 1)
    if word != "*":
        # は, 今日 and the like are found by the sentences; what they hardly
        # mention (県名, 市, 人) says how usual it is by its kind.
        weight *= {"固有名詞": 10, "接尾": 1}.get(kind, 0.05) if part == "名詞" else 0.05
    elif part == "名詞":
        weight *= 10 if kind == "固有名詞" else 30
    elif part == "動詞" and kind == "自立":
        weight *= {"五段動詞": 8, "一段": 6, "五段・カ行イ音便": 1.5, "五段・ワ行促音便": 2, "サ変・スル": 6, "カ変・来ル": 1,
                   "カ変・クル": 0.8, "サ変": 0.7, "五段・ラ行特殊": 0.6}.get(conjugation, 0.1)
    if part == "動詞" and word in ("ある", "いる", "なる", "言う", "いう", "行く", "できる"):
        weight *= 8
    if _katakana(word):
        weight *= 0.05
    return weight


def share_key(key):
    """A compound is one of the words of the id it starts with."""
    return (key[0], "") if key[1] == "c" else key


class Fit:
    """Expectation-maximisation over the surfaces of the sentences, with the
    cost of every word held fixed."""

    LONGEST = 12
    COST_LIMIT = 7500
    COMPOUND_LIMIT = 4500

    def __init__(self, dictionary):
        self.ids = dictionary.ids
        index = defaultdict(dict)
        for _, surface, left, right, key, cost, inner in dictionary.words:
            if cost <= (self.COST_LIMIT if key[1] != "c" else self.COMPOUND_LIMIT):
                place = index[surface]
                word = (left, right, key, inner)
                place[word] = min(cost, place.get(word, cost))
        self.index = {surface: [(*word, math.exp(-cost / 500)) for word, cost in place.items()]
                      for surface, place in index.items()}
        keys = defaultdict(set)
        for left, key in {(word[2], word[4]) for word in dictionary.words}:
            keys[left].add(share_key(key))
        self.usual = {}
        for left, members in sorted(keys.items()):
            total = sum(id_weight(key, self.ids) for key in sorted(members))
            for key in sorted(members):
                self.usual[left, key] = id_weight(key, self.ids) / total
        self.share = dict(self.usual)
        self.prior = self.step = rule_costs()
        self._compounds(dictionary.steps)

    def _compounds(self, steps):
        """Raises the prior to what the compounds alone already prove."""
        mass, whole = Counter(), Counter()
        seen = Counter()
        for (left, right), value in sorted(steps.items()):
            before, after = compound_inner(self.ids[left]), compound_left(self.ids[right])
            own = compound_left(self.ids[left])
            if None in (before, after, own) or before not in RIGHTS:
                continue
            share = self.usual.get((own, (left, "")), 0.0)
            mass[before, after] += share * value
            seen[before, left] = share
        for (before, _), share in sorted(seen.items()):
            whole[before] += share
        for before in RIGHTS:
            row = dict(self.prior[before])
            for after in LEFTS:
                if whole[before]:
                    row[after] = max(row[after], mass[before, after] / whole[before])
            total = sum(row[after] for after in LEFTS)
            self.prior[before] = {after: row[after] / total for after in LEFTS}
        self.step = self.prior

    def _words_at(self, text, at):
        first = text[at]
        if not ("ぁ" <= first <= "ヿ" or "一" <= first <= "鿿" or first == "々"):
            return [(at + 1, "MARK", "MARK", None, None, 1.0)]
        out = []
        end = at
        while end < len(text) and text[end] in KANJI_NUMERALS:
            end += 1
            out.append((end, "NUM", "NUM", None, None, math.exp(-(1300 + 700 * (end - at - 1)) / 500)))
        for end in range(at + 1, min(len(text), at + self.LONGEST) + 1):
            for left, right, key, inner, weight in self.index.get(text[at:end], ()):
                out.append((end, left, right, key, inner, weight * self.share[left, share_key(key)]))
        out.append((at + 1, "UNKNOWN", "UNKNOWN", None, None, math.exp(-13000 / 500)))
        return out

    def _sentence(self, text, steps, shares, seen=None):
        count = len(text)
        ahead = [{} for _ in range(count + 1)]
        ahead[0]["EDGE"] = 1.0
        edges = [[] for _ in range(count)]
        for at in range(count):
            here = ahead[at]
            if not here:
                continue
            into = {}
            for word in self._words_at(text, at):
                end, left, right, _, _, weight = word
                if left not in into:
                    into[left] = sum(value * self.step[before][left] for before, value in here.items())
                flow = into[left] * weight
                if flow > 0:
                    edges[at].append(word)
                    ahead[end][right] = ahead[end].get(right, 0.0) + flow
        whole = sum(value * self.step[right]["EDGE"] for right, value in ahead[count].items())
        back = [{} for _ in range(count + 1)]
        for right, value in ahead[count].items():
            back[count][right] = self.step[right]["EDGE"]
            steps[right, "EDGE"] += value * self.step[right]["EDGE"] / whole
        for at in range(count - 1, -1, -1):
            here = ahead[at]
            if not here:
                continue
            out_of = {}
            for end, left, right, key, inner, weight in edges[at]:
                rest = weight * back[end].get(right, 0.0)
                if rest <= 0:
                    continue
                out_of[left] = out_of.get(left, 0.0) + rest
            into = {left: sum(value * self.step[before][left] for before, value in here.items()) for left in out_of}
            for end, left, right, key, inner, weight in edges[at]:
                if key is None or left not in into:
                    continue
                share = into[left] * weight * back[end].get(right, 0.0) / whole
                if share > 1e-6:
                    shares[left, share_key(key)] += share
                    if seen is not None:
                        seen[text[at:end], left, key] += share
                    if inner is not None:
                        within = compound_inner(self.ids[key[0]])
                        if within in RIGHTS:
                            steps[within, inner] += share
            for before, value in here.items():
                row = self.step[before]
                total = 0.0
                for left, rest in out_of.items():
                    part = row[left] * rest
                    total += part
                    steps[before, left] += value * part / whole
                back[at][before] = total
        return math.log(whole)

    def run(self, sentences):
        likelihood = []
        for _ in range(ROUNDS):
            steps, shares = Counter(), Counter()
            total = sum(self._sentence(text, steps, shares) for text in sentences)
            likelihood.append(total / sum(map(len, sentences)))
            seen = Counter()
            for (right, _), value in steps.items():
                seen[right] += value
            self.step = {right: {left: (steps[right, left] + STEP_PRIOR * self.prior[right][left])
                                 / (seen[right] + STEP_PRIOR) for left in LEFTS} for right in RIGHTS}
            seen = Counter()
            for (left, _), value in shares.items():
                seen[left] += value
            self.share = {(left, key): (shares[left, key] + ID_PRIOR * usual) / (seen[left] + ID_PRIOR)
                          for (left, key), usual in self.usual.items()}
            lefts = Counter()
            for (_, left), value in steps.items():
                lefts[left] += value
            self.lefts = lefts
        return likelihood

    def everyday(self, dictionary, texts):
        """Mozc counted the web; the sentences are everyday Japanese. A word
        in them is as likely as KEEP parts of the one and the rest of the
        other say. (left class, reading, surface) -> what it costs less; an
        inflected word goes by its dictionary form."""
        seen, total = Counter(), Counter()
        for text in texts:
            self._sentence(text, Counter(), Counter(), seen)
        for (_, left, _), share in seen.items():
            total[left] += share
        readings = defaultdict(dict)
        for reading, surface, left, right, key, cost, _ in dictionary.words:
            if (surface, left, key) in seen:
                place = readings[surface, left, key]
                place[reading] = min(cost, place.get(reading, cost))
        lemmas = Lemmas(dictionary)

        def group(left, key, reading, surface, right):
            return (left, *(lemmas.of(key, reading, surface, right) or (reading, surface)))

        counted = Counter()
        rights = {}
        for reading, surface, left, right, key, cost, _ in dictionary.words:
            rights.setdefault((surface, left, key, reading), right)
        for (surface, left, key), share in sorted(seen.items()):
            # A compound that is rare on the web and fits one sentence says
            # nothing about everyday language.
            if key[1] == "c":
                continue
            ways = sorted((cost, reading) for reading, cost in readings[surface, left, key].items())
            # Which reading was meant cannot be told when two are usual.
            if len(ways) > 1 and ways[1][0] - ways[0][0] < 700:
                continue
            reading = ways[0][1]
            counted[group(left, key, reading, surface, rights[surface, left, key, reading])] += share
        before = Counter()
        for reading, surface, left, right, key, cost, _ in dictionary.words:
            if left not in CONTENT and left not in ("SUF", "CTR", "PRE"):
                continue
            name = group(left, key, reading, surface, right)
            if name in counted:
                before[name] += math.exp(-cost / 500) * self.share[left, share_key(key)]
        out = {}
        for name, count in sorted(counted.items()):
            if before[name] > 0:
                less = round(-500 * math.log(KEEP + (1 - KEEP) * count / total[name[0]] / before[name]))
                if less <= -50:
                    out[name] = less
        return out


def to_cost(probability):
    return min(30000, round(-500 * math.log(probability))) if probability > 0 else 30000


def sentences():
    """The training text; every sentence also without its last mark, as one
    converts before typing it."""
    out = []
    for line in SENTENCES.read_text("utf-8").splitlines():
        if line and not line.startswith("#"):
            out.append(line)
            if line.endswith("。"):
                out.append(line[:-1])
    return out


# The engine gives numbers a fixed cost; this much of the step to them is
# taken off so that に and 2, し and 4 still compete.
NUMBER_STEP = 2000
# What を before a verb that takes none costs.
WITHOUT_OBJECT = 2500
# The scale of all costs in the tables, per cent of -500 ln P: the engine's
# own constants and the project's own words are nearer to this.
SCALE = 80


def fit(folder):
    dictionary = Dictionary(read_sources(folder))
    off = {number: round(total, 2) for number, total in dictionary.mass.items()
           if total > 0.5 and not 0.75 <= total <= 1.35}
    model = Fit(dictionary)
    likelihood = model.run(sentences())
    raw = {(right, left): to_cost(model.step[right][left]) for right in RIGHTS for left in LEFTS}
    shift = {left: min(raw[right, left] for right in RIGHTS) for left in LEFTS}
    lines = ["# P(left class | right class) as a cost, rows: right, columns: left.",
             "# See scripts/kagiroi_ime_mozc.py fit. 30000: the class is never on that side.",
             "right\\left\t" + "\t".join(CLASSES)]
    for right in CLASSES:
        row = []
        for left in CLASSES:
            # Mozc does not tell the verbs that take no を from the others.
            column = "V" if left == "VI" else left
            value = 30000
            if right in RIGHTS and column in LEFTS:
                value = raw[right, column] - shift[column]
                if left in ("NUM", "NUMS"):
                    value = max(0, value - NUMBER_STEP)
                if (right, left) == ("PCO", "VI"):
                    value += WITHOUT_OBJECT
            row.append(str(min(30000, value * SCALE // 100) if value < 30000 else value))
        lines.append(right + "\t" + "\t".join(row))
    CONNECTIONS.write_text("\n".join(lines) + "\n", "utf-8")
    words = sum(model.lefts.values())
    lines = ["# Mozc's ids and what becomes of their words: id, name, variant, left class, right classes,",
             "# -500 ln P(id | left class), shift of the left class, -500 ln P(left class).",
             "# Variants: te 高くて, sa 高さ, XSU する after a noun; others as in convert().",
             "# A compound counts with the id it starts with."]
    table = defaultdict(set)
    samples = ["", "あ", "あっ", "あん", "あい", "あし", "あさ", "あじ"]
    for number, pos in dictionary.ids.items():
        for sample in samples:
            surface = {"助動詞": pos[6]}.get(pos[0], sample + ("き" if pos[5] == "体言接続" else ""))
            for _, _, left, right, variant in convert(pos, sample, surface):
                table[number, variant, left].add(right)
    for (left, key), share in model.share.items():
        table.setdefault((key[0], key[1], left), set())
    for (number, variant, left), rights in sorted(table.items()):
        if (left, (number, variant)) not in model.share:
            continue
        name = ",".join(field for field in dictionary.ids[number] if field != "*")
        lines.append(f"{number}\t{name}\t{variant or '-'}\t{left}\t{' '.join(sorted(rights)) or '-'}\t"
                     f"{to_cost(model.share[left, (number, variant)])}\t{shift[left]}\t"
                     f"{to_cost((model.lefts[left] + 2) / words)}")
    CLASSES_TSV.write_text("\n".join(lines) + "\n", "utf-8")
    lines = ["# Words that everyday Japanese uses more than the web: reading and surface (of the",
             "# dictionary form), left class, change of the cost. See scripts/kagiroi_ime_mozc.py fit."]
    for (left, reading, surface), less in sorted(model.everyday(dictionary, sentences()).items()):
        lines.append(f"{reading}\t{surface}\t{left}\t{less}")
    EVERYDAY.write_text("\n".join(lines) + "\n", "utf-8")
    print(json.dumps({"rows": dictionary.rows, "ids_not_adding_up_to_1": off,
                      "log_likelihood_per_character": [round(value, 4) for value in likelihood]}, ensure_ascii=False))


# -------------------------------------------------------------------- build

# Mozc costs by left class and part of the id's name. Up to the first limit a
# word is in the table; up to the second one it is when the words below the
# first limit do not give it: they convert its reading to something else.
# Inflected words go by word, not by form: the limit applies to the cheapest
# of the common forms, and all forms stay or go together.
LIMITS = [
    ("NH", "姓", 5550, 5550), ("NH", "名", 5350, 5350), ("NH", "一般", 5300, 5300),
    ("NP", "国", 7500, 7500), ("NP", "地域", 5450, 5850), ("NP", "組織", 4700, 5200), ("NP", "一般", 4700, 5300),
    ("N", "", 5750, 6800), ("NS", "", 5850, 6950), ("NA", "", 6500, 7200), ("NT", "", 7500, 7500),
    ("ADV", "", 6400, 7200), ("PRON", "", 7500, 8500), ("ADN", "", 7500, 8500), ("CONJ", "", 7500, 8500),
    ("INT", "", 6500, 7500), ("V", "", 6100, 6100), ("A", "", 6400, 6400), ("PRE", "", 8000, 8000),
    ("SUF", "", 7000, 7500), ("CTR", "", 7000, 7500),
]
# Endings and particles are few: all but the rarest.
ENDING_LIMIT = 9000
# Compounds of two ids mostly say what their parts say too, so they only stay
# when they are needed; full names only when well known.
COMPOUND_LIMITS = {"NH": (4600, 4600), "NUM": (2500, 4300), "PRE": (2500, 4600), "NT": (2500, 4600),
                   "ADV": (2500, 3400), "V": (2500, 4000), "A": (2500, 4000), "ADN": (2500, 4000)}
COMPOUND_LIMIT = (2500, 5800)
# The compounds that end in a verb or an adjective are phrases.
PHRASE_LIMIT = (2500, 3600)
# Forms that are hardly ever used of a rare word: 侮れろ, 塩っ辛き, ダセえ.
FORM_LIMITS = {"VX": 7800, "VB": 8800, "AB": 8800, "ADN": 6200, "AD": 7600, "VMS": 8000}
# Particles and endings are written in kana, but for these.
ENDINGS = set("PC PCG PCO PT PNO PX PE PJ XT XD XB XN XR5 XR1 COP NAA XF".split())
ENDINGS_IN_KANJI = set("迄 程 位 様 等".split())
# A word of two or more kana is more often wanted in its other spelling.
HIRAGANA = 300
# And what is one kana long is more often a particle or an ending.
HIRAGANA_LETTER = 900
# Per cent of the costs in the table that suit the generator's hand-set
# connection costs and its own words, measured with the sentences in
# tools/ime_mozc and the engine's corpus (tools/ime_mozc/quality.json).
HAND_PROFILE = 120
# The same for a whole noun that short words of the same sound could be put
# together to: 体内 and not タイ + 内.
WHOLE_NOUN_PROFILE = 95
# What `reviewed.tsv` puts behind its homophones costs RAISE more, and BEHIND
# more than every other word of the reading that costs up to EVERYDAY_WITHIN
# more than the cheapest of them. BEHIND is more than what a noun of one class
# is ahead of one of another class before any particle or mark (する is one that
# tells them apart for good reason: 館長する is nothing anybody writes); all three
# are small enough for the word to stay among the candidates.
RAISE, BEHIND, EVERYDAY_WITHIN = 1000, 900, 2000
# Verbs that take no を (class VI), by their dictionary form and where that is
# not enough by their reading. Verbs that take the way one goes (家を出る) are
# not among them.
INTRANSITIVE = set((
    "会う 合う 遭う 挙がる 揚がる 明ける 暖まる 温まる 集まる 当たる 溢れる 余る 荒れる 現れる 表れる 生きる "
    "痛む 傷む 浮かぶ 浮く 写る 映る 埋まる 売れる 生まれる 産まれる 起きる 起こる 怒る 落ちる 落ち着く 驚く "
    "覚める 冷める 輝く 掛かる 係る 架かる 懸かる 罹る 欠ける 重なる 傾く 固まる 枯れる 乾く 渇く 変わる "
    "代わる 替わる 換わる 消える 聞こえる 決まる 極まる 切れる 崩れる 暮れる 加わる 焦げる 凍る 答える 応える "
    "異なる 壊れる 転ぶ 咲く 裂ける 刺さる 定まる 錆びる 沈む 静まる 鎮まる 死ぬ 閉まる 締まる 縮む 優れる "
    "涼む 済む 住む 澄む 座る 育つ 揃う 倒れる 高まる 助かる 立つ 建つ 経つ 溜まる 貯まる 足りる 近づく 違う "
    "散る 捕まる 掴まる 疲れる 着く 就く 伝わる 続く 繋がる 積もる 詰まる 強まる 照る 溶ける 解ける 届く "
    "泊まる 停まる 留まる 整う 富む 直る 治る 泣く 鳴く 鳴る 慣れる 似る 煮える 匂う 逃げる 濡れる 寝る 眠る "
    "残る 伸びる 延びる 乗る 載る 生える 始まる 外れる 弾む 跳ねる 腫れる 晴れる 冷える 光る 広がる 広まる "
    "深まる 増える 太る 降る 震える 減る 負ける 混ざる 交わる 間に合う 見える 満ちる 実る 蒸れる 目立つ 燃える "
    "漏れる 焼ける 痩せる 破れる 止む 病む 緩む 汚れる 酔う 弱まる 沸く 湧く 別れる 分かれる 割れる 分かる "
    "あく:開く あく:空く とまる:止まる はいる:入る つく:付く "
).split())


def load_quality():
    import importlib.util

    sys.dont_write_bytecode = True
    path = Path(__file__).resolve().with_name("kagiroi_ime_quality.py")
    spec = importlib.util.spec_from_file_location("kagiroi_ime_quality", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def read_classes():
    """(id, variant, left class) -> cost within the class, shift."""
    out = {}
    for line in CLASSES_TSV.read_text("utf-8").splitlines():
        if not line.startswith("#"):
            number, _, variant, left, _, share, shift, _ = line.split("\t")
            out[int(number), "" if variant == "-" else variant, left] = (int(share), int(shift))
    return out


def read_everyday():
    out = {}
    for line in EVERYDAY.read_text("utf-8").splitlines():
        if not line.startswith("#"):
            reading, surface, left, less = line.split("\t")
            out[left, reading, surface] = int(less)
    return out


class Reviewed:
    """The words a person looked at (tools/ime_mozc/reviewed.tsv): which are
    not in the table and which are behind their homophones."""

    def __init__(self, lines):
        self.rules = {"drop": ({}, []), "behind": ({}, [])}
        for number, line in enumerate(lines, 1):
            if not line.strip() or line.startswith("#"):
                continue
            fields = line.split("\t")
            if len(fields) != 4 or fields[0] not in self.rules or not all(fields):
                raise ValueError(f"reviewed.tsv line {number}")
            what, reading, surface, _ = fields
            whole, starts = self.rules[what]
            if surface.endswith("*"):
                starts.append((reading, surface[:-1]))
            else:
                whole.setdefault(surface, set()).add(reading)

    def _is(self, what, reading, surface):
        whole, starts = self.rules[what]
        return (not {"*", reading}.isdisjoint(whole.get(surface, ()))
                or any(surface.startswith(start) and own in ("*", reading) for own, start in starts))

    def drops(self, reading, surface):
        return self._is("drop", reading, surface)

    def behind(self, reading, surface):
        return self._is("behind", reading, surface)


def read_reviewed():
    return Reviewed(REVIEWED.read_text("utf-8").splitlines())


def put_behind(words, reviewed, own=None):
    """What the reviewed words of `words` have to cost to come after their
    homophones; `own` are the words of the engine's own tables."""
    places = {entry[0] for entry in words if reviewed.behind(entry[0], entry[1])}
    others = defaultdict(list)
    for table in (words, own or {}):
        for (reading, surface, _, _), cost in table.items():
            if reading in places and not reviewed.behind(reading, surface):
                others[reading].append(cost)
    out = {}
    for entry, cost in words.items():
        reading, surface = entry[:2]
        if reading in places and reviewed.behind(reading, surface):
            rivals = others.get(reading, [])
            dearest = max((rival for rival in rivals if rival <= min(rivals) + EVERYDAY_WITHIN), default=None)
            out[entry] = cost if dearest is None else min(29999, max(cost, dearest + BEHIND))
    return out


# What ず and じ are often spelled for.
MISSPELLED = {"ず": "づ", "じ": "ぢ"}


def misspellings(words):
    """Readings with ず or じ of words whose proper reading has づ or ぢ
    (つずく 続く, ちかずく 近づく). Of two usual spellings (いなずま and いなづま
    of 稲妻) the source has ず cheaper, and both stay; in katakana ヂ and ヅ are
    how a name is written and say nothing about how it is typed (ブリヂストン)."""
    out = []
    for (reading, surface, left, right), cost in words.items():
        if "ヂ" in surface or "ヅ" in surface:
            continue
        proper = [reading[:at] + MISSPELLED[ch] + reading[at + 1:] for at, ch in enumerate(reading) if ch in MISSPELLED]
        if (any(words.get((other, surface, left, right), cost) < cost for other in proper)
                or any(bad in reading and surface.count(good) > reading.count(good) for bad, good in MISSPELLED.items())):
            out.append((reading, surface, left, right))
    return out


def word_limits(left, pos):
    name = "".join(pos[1:4])
    for group, part, first, second in LIMITS:
        if group == left and part in name:
            return first, second
    return ENDING_LIMIT, ENDING_LIMIT


class Build:
    def __init__(self, folder):
        self.dictionary = Dictionary(read_sources(folder))
        self.shares = read_classes()
        self.everyday = read_everyday()
        self.reviewed = read_reviewed()
        self.terms = {line for line in TERMS.read_text("utf-8").splitlines() if line and not line.startswith("#")}
        self.quality = load_quality()
        self.connection = self.quality.read_connections(CONNECTIONS)
        self.lemmas = Lemmas(self.dictionary)

    def _cost(self, word):
        reading, surface, left, right, key, cost, _ = word
        share, shift = self.shares[(*share_key(key), left)]
        total = cost + share + shift
        found = self.lemmas.of(key, reading, surface, right)
        total += self.everyday.get((left, *(found or (reading, surface))), 0)
        if left in CONTENT and set(surface) <= KANA:
            total += HIRAGANA if len(surface) > 1 else HIRAGANA_LETTER
        return max(0, (total * SCALE + 50) // 100)

    def select(self, shift=0):
        """The table for limits that are `shift` away from the usual ones."""
        ids = self.dictionary.ids
        sure, maybe, dropped = {}, [], Counter()
        for word in self.dictionary.words:
            reading, surface, left, right, (number, variant), cost, _ = word
            pos = ids[number]
            if (*share_key((number, variant)), left) not in self.shares:
                dropped["no class cost"] += 1
                continue
            if left == "NH" and set(surface) <= KANA:
                dropped["a name in hiragana"] += 1
                continue
            if left in ("NP", "N", "NS") and variant == "" and surface == reading and pos[1] == "固有名詞" and cost > 5000:
                dropped["a name in hiragana"] += 1
                continue
            if left == "NH" and len(surface) == 1 and cost > 4600:
                dropped["a name of one letter"] += 1
                continue
            if not any(ch.isalnum() or ch in "々ー〇" for ch in surface):
                dropped["signs only"] += 1
                continue
            if left in ENDINGS and not set(surface) <= KANA and surface not in ENDINGS_IN_KANJI:
                dropped["an ending in kanji"] += 1
                continue
            if self.reviewed.drops(reading, surface):
                dropped["reviewed"] += 1
                continue
            if left in ("V", "A") and cost > FORM_LIMITS.get(right, cost):
                dropped["an unusual form"] += 1
                continue
            found = self.lemmas.of((number, variant), reading, surface, right)
            rank = self.lemmas.cost.get(found, cost)
            if variant != "c":
                limit, second = word_limits(left, pos)
            elif right in CONTENT or right in ("SUF", "CTR", "NUM"):
                limit, second = COMPOUND_LIMITS.get(left, COMPOUND_LIMIT)
            else:
                limit, second = PHRASE_LIMIT
            limit, second = limit + shift, second + shift
            if surface in self.terms and left in ("N", "NS", "NA", "NT", "NP", "NH", "PRE"):
                limit = 1 << 30
            if found and left == "V" and (found[1] in INTRANSITIVE or ":".join(found) in INTRANSITIVE):
                left = "VI"
            entry = (reading, surface, left, right)
            price = self._cost(word)
            if rank <= limit:
                sure[entry] = min(price, sure.get(entry, price))
            elif rank <= second:
                maybe.append((entry, price, surface))
            else:
                dropped["too rare"] += 1
        engine = self.quality.Engine(self.quality.by_reading(sure), self.connection)
        needed, tried = 0, {}
        for entry, price, surface in maybe:
            if entry in sure:
                continue
            reading = entry[0]
            if reading not in tried:
                tried[reading] = "".join(part[2] for part in engine.best(reading))
            if tried[reading] == surface:
                dropped["its parts give it too"] += 1
            else:
                needed += 1
                sure[entry] = min(price, sure.get(entry, price))
        for entry in misspellings(sure):
            del sure[entry]
            dropped["a misspelling"] += 1
        for entry in sure:
            if self.reviewed.behind(entry[0], entry[1]):
                sure[entry] += RAISE
        sure.update(put_behind(sure, self.reviewed))
        self.needed, self.dropped = needed, dropped
        return sure


def table_text(words):
    lines = [f"{reading}\t{surface}\t{cost}\t{left}>{right}"
             for (reading, surface, left, right), cost in sorted(words.items())]
    return "\n".join(lines) + "\n"


def packed_size(words):
    """What the table takes in the generator's block (src/ui/ime/dict.rs),
    without the notices; surfaces that are part of another are not shared, so
    the real block is a little smaller."""
    readings, surfaces = set(), set()
    for reading, surface, _, _ in words:
        readings.add(reading)
        if surface not in (reading, katakana(reading)):
            surfaces.add(surface)
    classes = len(CLASSES)
    return (76 + classes + classes * classes * 2 + (len(readings) + 1) * 8 + sum(map(len, readings))
            + len(words) * 8 + 2 * sum(map(len, surfaces)))


# ----------------------------------------------------------------- commands

NOTICE_HEAD = """Words for Japanese input made from the Mozc OSS dictionary.

Source: https://github.com/google/mozc, src/data/dictionary_oss, commit
%s.
The words here are a modified version of it: the Kagiroi project selected
words, changed readings to hiragana, replaced the word classes and computed
the costs anew (scripts/kagiroi_ime_mozc.py; the files it read and their
hashes are in MANIFEST.json). In the sources of Kagiroi this applies to
libraryOS/displayos/assets/ime/mozc and to classes.tsv, connections.tsv and
everyday.tsv in tools/ime_mozc, in a program to the dictionary of its
Japanese input.

Two texts of the source follow unchanged: the LICENSE of the repository and
the README.txt of the dictionary, with the licences of IPAdic (Nara Institute
of Science and Technology, with the conditions of the ICOT Free Software) and
of the Okinawa dictionary.

""" % COMMIT
RULE = "-" * 60
WITHOUT_LICENSE = f"""NOT IN THIS BUILD.
The text was not in the source tree this build was made from
(LICENSE.mozc, {LICENSE_SIZE} bytes, git blob
{LICENSE_BLOB}).
This build is for development only and must not be distributed.
"""


def git_blob(data):
    return hashlib.sha1(b"blob %d\0" % len(data) + data).hexdigest()


def read_license():
    """Mozc's LICENSE when it is in the tree; None when it is not. Any other
    file in its place is an error."""
    if not LICENSE.is_file():
        return None
    data = LICENSE.read_bytes()
    if (len(data), git_blob(data)) != (LICENSE_SIZE, LICENSE_BLOB):
        sys.exit(f"{LICENSE.name} is not the LICENSE of google/mozc {COMMIT[:12]}: {len(data)} bytes, git blob "
                 f"{git_blob(data)} instead of {LICENSE_SIZE} bytes, {LICENSE_BLOB}")
    return data


def notice_text(distribution=False):
    """What goes into the dictionary and beside every binary that has it."""
    licence, readme = read_license(), README.read_bytes()
    if (len(readme), git_blob(readme)) != (SOURCES[0][3], SOURCES[0][1]):
        sys.exit(f"{README.name} is not the README.txt of {COMMIT[:12]}")
    if licence is None:
        if distribution:
            sys.exit(f"refused: {LICENSE.relative_to(ROOT)} is not here, so nothing that contains the words may be "
                     f"distributed. It has to be the file LICENSE of google/mozc {COMMIT[:12]}, unchanged "
                     f"({LICENSE_SIZE} bytes, git blob {LICENSE_BLOB}). Then run `embed --distribution`.")
        print(f"for development only: {LICENSE.name} is not here, and the notices say so", file=sys.stderr)
    return b"".join([
        NOTICE_HEAD.encode("utf-8"),
        f"{RULE} LICENSE\n".encode(), WITHOUT_LICENSE.encode() if licence is None else licence,
        f"\n{RULE} README.txt\n".encode(), readme,
    ])


SIZES = [-900, -600, -300, 0, 300]
PROFILES = [(60, 60), (100, 100), (110, 110), (120, 120), (130, 130), (110, 100), (120, 100), (130, 100), (120, 90),
            (120, 110)]


def digest(data):
    return hashlib.sha256(data).hexdigest()


def as_json(value):
    return json.dumps(value, ensure_ascii=False, indent=1) + "\n"


def manifest(build, words, text, packed):
    by_left = Counter(left for _, _, left, _ in words)
    kanji = {ch for _, surface, _, _ in words for ch in surface if "一" <= ch <= "鿿"}
    return {
        "schema": "kagiroi.ime_mozc_manifest.v1",
        "source": {
            "repository": "https://github.com/google/mozc",
            "path": "src/data/dictionary_oss",
            "commit": COMMIT,
            "files": [{"name": name, "git_blob": blob, "sha256": sha256, "size": size}
                      for name, blob, sha256, size in SOURCES],
        },
        "inputs_of_this_project": {
            str(path.relative_to(ROOT)): digest(path.read_bytes())
            for path in (FONT, SENTENCES, TERMS, REVIEWED, CLASSES_TSV, CONNECTIONS, EVERYDAY)
        },
        "parameters": {
            "limits": [{"left": left, "id_name_has": part, "sure_up_to": first, "if_needed_up_to": second}
                       for left, part, first, second in LIMITS],
            "ending_limit": ENDING_LIMIT,
            "compound_limits": {"other": COMPOUND_LIMIT, "phrases": PHRASE_LIMIT, **COMPOUND_LIMITS},
            "form_limits": FORM_LIMITS,
            "hiragana": HIRAGANA,
            "hiragana_letter": HIRAGANA_LETTER,
            "scale_percent": SCALE,
            "reviewed_behind": {"raise": RAISE, "behind": BEHIND, "everyday_within": EVERYDAY_WITHIN},
            "reading_limit": Dictionary.READING_LIMIT,
            "surface_limit": Dictionary.SURFACE_LIMIT,
        },
        "counts": {
            "source_rows": build.dictionary.rows,
            "source_rows_left_out": dict(sorted(build.dictionary.left_out.items())),
            "words_in_the_classes": len(build.dictionary.words),
            "words_dropped": dict(sorted(build.dropped.items())),
            "words_kept_because_needed": build.needed,
            "entries": len(words),
            "readings": len({reading for reading, *_ in words}),
            "entries_by_left_class": dict(sorted(by_left.items())),
            "kanji": len(kanji),
        },
        "output": {
            "words.tsv": {"sha256": digest(text), "size": len(text)},
            "words.tsv.xz": {"sha256": digest(packed), "size": len(packed)},
            "size_in_the_dictionary_block": packed_size(words),
        },
    }


def build(folder):
    made = Build(folder)
    words = made.select()
    text = table_text(words).encode("utf-8")
    packed = lzma.compress(text, format=lzma.FORMAT_XZ, check=lzma.CHECK_CRC64, preset=9 | lzma.PRESET_EXTREME)
    WORDS.write_bytes(packed)
    README.write_bytes((folder / "README.txt").read_bytes())
    NOTICE.write_bytes(notice_text())
    report = as_json(manifest(made, words, text, packed))
    MANIFEST.write_text(report, "utf-8")
    sys.stdout.write(report)


def sizes(folder):
    """Entries, size and conversion quality of several cut-offs, and of
    several profiles at the usual one, together with the engine's own words
    and its hand-set connection costs."""
    made = Build(folder)
    quality, generator = made.quality, made.quality.load_generator(GENERATOR)
    own, connection = quality.add_own({}, generator), generator.connection_costs()
    suites = {name: quality.read_sentences(path) for name, path in quality.SUITES.items()}

    def measured(words, **row):
        engine = quality.Engine(quality.by_reading({**words, **own}), connection)
        for name, sentences in suites.items():
            result = quality.score(engine, sentences)
            row[name] = [result["sentences_right"], result["sentences"]]
        row["nouns_alone"] = quality.alone(engine, made.usual_nouns)
        print(json.dumps(row), file=sys.stderr, flush=True)
        return row

    made.usual_nouns = usual_nouns(made.select())
    rows = [measured({}, what="own words alone")]
    for shift in SIZES:
        table = made.select(shift)
        rows.append(measured(for_engine(table, own, generator), limits_shifted_by=shift, entries=len(table),
                             size_in_the_dictionary_block=packed_size(table)))
    table = made.select()
    for profile in PROFILES:
        rows.append(measured(for_engine(table, own, generator, *profile), profile=profile))
    sys.stdout.write(as_json({"schema": "kagiroi.ime_mozc_sizes.v2", "sizes": rows}))


def usual_nouns(words, count=4000):
    """The commonest nouns of two characters or more, by their reading: what
    converts to one of the table's own spellings."""
    best, surfaces = {}, defaultdict(set)
    for (reading, surface, left, right), cost in words.items():
        surfaces[reading].add(surface)
        if left == right and left in WHOLE_NOUNS and len(reading) >= 3 and any("一" <= ch <= "鿿" for ch in surface):
            best[reading] = min(cost, best.get(reading, cost))
    return {reading: surfaces[reading] for reading in sorted(best, key=lambda one: (best[one], one))[:count]}


def unpacked():
    return lzma.decompress(WORDS.read_bytes())


def check(folder, distribution=False):
    wrong = []
    known = json.loads(MANIFEST.read_text("utf-8"))
    for name, value in known["inputs_of_this_project"].items():
        if digest((ROOT / name).read_bytes()) != value:
            wrong.append(f"{name} is not the file the table was made with")
    packed, text = WORDS.read_bytes(), unpacked()
    for name, data in (("words.tsv", text), ("words.tsv.xz", packed)):
        if known["output"][name] != {"sha256": digest(data), "size": len(data)}:
            wrong.append(f"{name} is not the one of the manifest")
    chars, before, reviewed = drawable(), None, read_reviewed()
    for number, line in enumerate(text.decode("utf-8").splitlines(), 1):
        reading, surface, cost, kind = line.split("\t")
        left, right = kind.split(">")
        good = (set(reading) <= KANA and set(surface) <= chars and 0 <= int(cost) < 30000 and reading and surface
                and left in CLASSES and right in CLASSES and max(len(reading), len(surface)) <= 24
                and not reviewed.drops(reading, surface))
        if not good or (before is not None and (reading, surface, left, right) <= before):
            wrong.append(f"words.tsv line {number}")
        before = (reading, surface, left, right)
    rows = [line.split("\t") for line in CONNECTIONS.read_text("utf-8").splitlines() if not line.startswith("#")]
    if rows[0][1:] != CLASSES or [row[0] for row in rows[1:]] != CLASSES:
        wrong.append("connections.tsv has other classes")
    if any(len(row) != len(CLASSES) + 1 or not all(0 <= int(value) <= 30000 for value in row[1:]) for row in rows[1:]):
        wrong.append("connections.tsv has a cost that is out of range")
    notice = notice_text(distribution)
    if NOTICE.read_bytes() != notice:
        wrong.append("NOTICE.txt is not what the licence files give: run `notices`")
    embedded = None
    if GENERATOR.is_file():
        generator = load_quality().load_generator(GENERATOR)
        names = [name for name, _ in generator.CLASSES]
        wrong += [f"the generator's class {name} is not known here" for name in names
                  if name not in CLASSES and PARENTS.get(name) not in CLASSES]
        wrong += [f"the generator does not have the class {name}" for name in CLASSES
                  if name not in names and PARENTS.get(name) not in names]
        if not wrong and generator.REPORT.is_file():
            embedded = UNPACKED.name in [row["name"] for row in json.loads(generator.REPORT.read_text("utf-8"))["sources"]]
            if embedded and dictionary(generator) != (generator.DICT.read_bytes(), generator.REPORT.read_bytes()):
                wrong.append("dawn-ime.dict is not what the tables and the notices give: run `embed`")
            if distribution and not embedded:
                wrong.append("dawn-ime.dict does not have the words")
    if folder and not wrong:
        made = Build(folder)
        words = made.select()
        again = table_text(words).encode("utf-8")
        if again != text:
            wrong.append("the source gives another table")
        elif as_json(manifest(made, words, again, packed)) != MANIFEST.read_text("utf-8"):
            wrong.append("the source gives another manifest")
    for line in wrong[:20]:
        print(line, file=sys.stderr)
    if wrong:
        sys.exit(1)
    print(json.dumps({"entries": known["counts"]["entries"], "rebuilt": bool(folder), "embedded": embedded,
                      "distributable": read_license() is not None}))


WHOLE_NOUNS = ("N", "NS", "NA")


def for_engine(words, own, generator, profile=HAND_PROFILE, whole_noun=WHOLE_NOUN_PROFILE):
    """The words as the generator takes them: its classes, the scale of its
    hand-set connection costs, without what its own tables have, and the
    reviewed words behind the homophones of both."""
    names = {name for name, _ in generator.CLASSES}
    # A verb is the same one whether or not it is known to take を.
    ours = {(reading, surface, PARENTS.get(left, left)) for reading, surface, left, _ in own}
    out = {}
    for (reading, surface, left, right), cost in words.items():
        if (reading, surface, PARENTS.get(left, left)) in ours:
            continue
        whole = left in WHOLE_NOUNS and len(reading) >= 3 and len(surface) >= 2
        entry = (reading, surface, left if left in names else PARENTS[left],
                 right if right in names else PARENTS[right])
        cost = min(29999, cost * (whole_noun if whole else profile) // 100)
        out[entry] = min(cost, out.get(entry, cost))
    out.update(put_behind(out, read_reviewed(), own))
    return out


def read_table():
    return load_quality().read_words(unpacked().decode("utf-8").splitlines())


def unpack(out, generator):
    out.parent.mkdir(parents=True, exist_ok=True)
    words = for_engine(read_table(), load_quality().add_own({}, generator), generator)
    out.write_bytes(table_text(words).encode("utf-8"))


def dictionary(generator):
    """What the generator makes of its own words and these: the block of the
    engine and its report."""
    unpack(UNPACKED, generator)
    return generator.build([UNPACKED], [NOTICE])


def embed(distribution):
    NOTICE.write_bytes(notice_text(distribution))
    generator = load_quality().load_generator(GENERATOR)
    block, report = dictionary(generator)
    generator.DICT.write_bytes(block)
    generator.REPORT.write_bytes(report)
    print(json.dumps({"size": len(block), "sha256": digest(block), "entries": json.loads(report)["entries"],
                      "distributable": read_license() is not None}))


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("command", choices=["fit", "build", "sizes", "check", "unpack", "embed", "notices"])
    parser.add_argument("--source", type=Path, help="the folder with the twelve files")
    parser.add_argument("--out", type=Path)
    parser.add_argument("--distribution", action="store_true", help="refuse while a licence text is missing")
    args = parser.parse_args()
    if args.command in ("fit", "build", "sizes") and args.source is None:
        parser.error("--source is needed")
    if args.command == "fit":
        fit(args.source)
    elif args.command == "build":
        build(args.source)
    elif args.command == "sizes":
        sizes(args.source)
    elif args.command == "check":
        check(args.source, args.distribution)
    elif args.command == "embed":
        embed(args.distribution)
    elif args.command == "notices":
        NOTICE.write_bytes(notice_text(args.distribution))
    elif args.out is None:
        parser.error("--out is needed")
    else:
        unpack(args.out, load_quality().load_generator(GENERATOR))


if __name__ == "__main__":
    main()
