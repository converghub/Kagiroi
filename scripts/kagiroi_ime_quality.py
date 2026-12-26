#!/usr/bin/env python3
"""How well the word tables of the Japanese input convert.

A model in Python of the engine's word graph (src/ui/ime/lattice.rs and
number.rs): the same words, the same costs for numbers, letters and unknown
words, the cheapest way through. It takes plain word tables, the generator's
own tables and connection costs, and converts sentences whose reading and
expected text are known.

    python3 -I -S scripts/kagiroi_ime_quality.py                  # own words and words.tsv.xz
    python3 -I -S scripts/kagiroi_ime_quality.py --own-only
    python3 -I -S scripts/kagiroi_ime_quality.py --sentences tools/ime_mozc/dev.tsv --show

A line of a sentence file is `reading/reading<TAB>text/text`: the phrases of
the reading, and of the text, each with its accepted spellings (`a|b`). A
line without slashes is one phrase, so the engine's own corpus
(libraryOS/displayos/tests/support/ime_corpus.tsv) can be read as well. The
figures describe the tables and this model, not the engine in a running guest.
"""

import argparse
import importlib.util
import itertools
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
GENERATOR = ROOT / "scripts/kagiroi_ime_dictionary.py"
TOOLS = ROOT / "tools/ime_mozc"
SENTENCES = TOOLS / "everyday200.tsv"
# The engine's own words were tuned with its corpus, the limits of the Mozc
# table with dev.tsv; the other two were not used for either.
SUITES = {
    "ime_corpus.tsv": ROOT / "libraryOS/displayos/tests/support/ime_corpus.tsv",
    "everyday200.tsv": SENTENCES,
    "review117.tsv": TOOLS / "review117.tsv",
    "dev.tsv": TOOLS / "dev.tsv",
}

KANA = {chr(code) for code in range(0x3041, 0x3097)} | {"ー"}
DIGIT, UNIT, MYRIAD = range(3)
# number.rs WORDS: kana, kind, value, whether a counter has to follow.
NUMBER_WORDS = [
    ("きゅう", DIGIT, 9, False), ("ひゃく", UNIT, 100, False), ("びゃく", UNIT, 100, False),
    ("ぴゃく", UNIT, 100, False), ("ひゃっ", UNIT, 100, True), ("びゃっ", UNIT, 100, True),
    ("ぴゃっ", UNIT, 100, True), ("じゅう", UNIT, 10, False), ("じゅっ", UNIT, 10, True), ("じっ", UNIT, 10, True),
    ("いち", DIGIT, 1, False), ("いっ", DIGIT, 1, True), ("さん", DIGIT, 3, False), ("よん", DIGIT, 4, False),
    ("ろく", DIGIT, 6, False), ("ろっ", DIGIT, 6, True), ("なな", DIGIT, 7, False), ("しち", DIGIT, 7, False),
    ("はち", DIGIT, 8, False), ("はっ", DIGIT, 8, True), ("ぜろ", DIGIT, 0, False), ("れい", DIGIT, 0, False),
    ("せん", UNIT, 1000, False), ("ぜん", UNIT, 1000, False), ("まん", MYRIAD, 10**4, False),
    ("おく", MYRIAD, 10**8, False), ("ご", DIGIT, 5, False), ("に", DIGIT, 2, False), ("し", DIGIT, 4, False),
    ("よ", DIGIT, 4, True), ("く", DIGIT, 9, False),
]
BY_FIRST = {}
for _row in NUMBER_WORDS:
    BY_FIRST.setdefault(_row[0][0], []).append(_row)
UNKNOWN_LENGTH = 8


def spoken(text, at):
    """Every number `text` has at `at`: end, value, words, short."""
    whole = section = words = 0
    digit = None
    unit_below = myriad_below = 1 << 62
    while at < len(text):
        for kana, kind, value, short in BY_FIRST.get(text[at], ()):
            if text.startswith(kana, at):
                break
        else:
            return
        if kind == DIGIT:
            if digit is not None or (words and value == 0):
                return
            digit = value
        elif kind == UNIT:
            if value >= unit_below or digit == 0:
                return
            section += (1 if digit is None else digit) * value
            digit, unit_below = None, value
        else:
            section += digit or 0
            digit = None
            if section == 0 or value >= myriad_below:
                return
            whole += section * value
            section, unit_below, myriad_below = 0, 1 << 62, value
        at += len(kana)
        words += 1
        yield at, whole + section + (digit or 0), words, short
        if short:
            return


def kanji_number(value):
    if value == 0:
        return "〇"
    out = ""
    for size, name in ((10**12, "兆"), (10**8, "億"), (10**4, "万"), (1, "")):
        section = value // size % 10**4
        if not section:
            continue
        for unit, mark in ((1000, "千"), (100, "百"), (10, "十")):
            count = section // unit
            out += mark if count == 1 else "〇一二三四五六七八九"[count % 10] + mark if count else ""
            section %= unit
        out += "〇一二三四五六七八九"[section] if section else ""
        out += name
    return out


def amount(value):
    """number.rs push_amount: 3万, 25億."""
    for size, name in ((10**8, "億"), (10**4, "万")):
        if value > 0 and value % size == 0:
            return str(value // size) + name
    return str(value)


def hiragana(text):
    return "".join(chr(ord(ch) - 0x60) if "ァ" <= ch <= "ヶ" else ch for ch in text)


def katakana(text):
    return "".join(chr(ord(ch) + 0x60) if "ぁ" <= ch <= "ゖ" else ch for ch in text)


class Engine:
    """`words`: reading -> (surface, left, right, cost) tuples;
    `connection`: (right, left) -> cost."""

    def __init__(self, words, connection):
        self.words = words
        self.connection = connection
        self.starts = {reading[:end] for reading in words for end in range(1, len(reading) + 1)}

    def _at(self, text, at):
        count = len(text)
        if text[at] not in KANA:
            yield from self._typed(text, at)
            return
        end = at + 1
        while end <= count and text[at:end] in self.starts:
            for surface, left, right, cost in self.words.get(text[at:end], ()):
                yield end, surface, left, right, cost
            end += 1
        for end, value, words, short in spoken(text, at):
            name = "NUMS" if short else "NUM"
            cost = 4200 - 500 * (min(words, 4) - 1)
            yield end, amount(value), name, name, cost
            yield end, kanji_number(value), name, name, cost + 400
        long = False
        for length in range(1, UNKNOWN_LENGTH + 1):
            end = at + length
            if end > count or text[end - 1] not in KANA:
                break
            long = long or (text[end - 1] == "ー" and length > 1)
            part = text[at:end]
            yield end, part, "UNKNOWN", "UNKNOWN", 9500 + 1900 * length + (4000 if long else 0)
            if length > 1:
                cost = 5200 + 700 * length if long else 9900 + 1950 * length
                yield end, katakana(part), "UNKNOWN", "UNKNOWN", cost

    def _typed(self, text, at):
        """Digits, letters and marks (lattice.rs typed_from)."""
        end = at
        while end < len(text) and text[end].isascii() and (text[end].isalnum() or text[end] in "-_."):
            end += 1
        run = text[at:end]
        if run and run.isdigit():
            yield end, run, "NUM", "NUM", 300
            yield end, "".join(chr(ord(ch) + 0xFEE0) for ch in run), "NUM", "NUM", 2300
            if len(run) <= 12 and (run[0] != "0" or len(run) == 1):
                yield end, kanji_number(int(run)), "NUM", "NUM", 2500
        elif run and run[0].isalnum():
            name = "LATIN" if any(ch.isalpha() for ch in run) else "NUM"
            yield end, run, name, name, 300
        else:
            yield at + 1, text[at], "MARK", "MARK", 0

    def best(self, text):
        """The cheapest way: start, end, surface, left, right, cost each."""
        count = len(text)
        ways = [{} for _ in range(count + 1)]
        ways[0]["EDGE"] = (0, None)
        for at in range(count):
            here = ways[at]
            if not here:
                continue
            into = {}
            for end, surface, left, right, cost in self._at(text, at):
                if left not in into:
                    into[left] = min((total + self.connection[before, left], before)
                                     for before, (total, _) in here.items())
                total, before = into[left]
                total += cost
                known = ways[end].get(right)
                if known is None or total < known[0]:
                    ways[end][right] = (total, (at, before, surface, left, cost))
        last = min(ways[count], key=lambda right: (ways[count][right][0] + self.connection[right, "EDGE"], right))
        out = []
        end = count
        while end > 0:
            at, before, surface, left, cost = ways[end][last][1]
            out.append((at, end, surface, left, last, cost))
            end, last = at, before
        return out[::-1]


def read_sentences(path):
    out = []
    for line in path.read_text("utf-8").splitlines():
        if line and not line.startswith("#"):
            readings, texts = line.split("\t")
            readings, texts = hiragana(readings).split("/"), [text.split("|") for text in texts.split("/")]
            if len(readings) != len(texts):
                raise ValueError(line)
            out.append((readings, texts))
    return out


def judge(engine, readings, texts):
    """Which phrases come out as expected. A phrase whose edge lies inside a
    word is judged together with the phrases that word touches."""
    way = engine.best("".join(readings))
    written = {0: ""}
    for _, end, surface, *_ in way:
        written[end] = written[max(written)] + surface
    edges = [0]
    for reading in readings:
        edges.append(edges[-1] + len(reading))
    good = []
    for index in range(len(readings)):
        low = max(place for place in written if place <= edges[index])
        high = min(place for place in written if place >= edges[index + 1])
        touched = [i for i in range(len(readings)) if edges[i] < high and edges[i + 1] > low]
        low, high = edges[touched[0]], edges[touched[-1] + 1]
        got = written[high][len(written[low]):] if low in written and high in written else None
        choices = itertools.islice(itertools.product(*(texts[i] for i in touched)), 1000)
        good.append(got is not None and any("".join(choice) == got for choice in choices))
    return good, way


def score(engine, sentences, show=None):
    phrases = right_phrases = right_sentences = 0
    for readings, texts in sentences:
        good, way = judge(engine, readings, texts)
        phrases += len(good)
        right_phrases += sum(good)
        right_sentences += all(good)
        if show and not all(good):
            show("/".join(readings) + "\t" + "/".join(word[2] for word in way) + "\texpected "
                 + " ".join("|".join(text) for text, ok in zip(texts, good) if not ok))
    return {"sentences": len(sentences), "sentences_right": right_sentences, "phrases": phrases,
            "phrases_right": right_phrases, "sentence_accuracy": round(right_sentences / len(sentences), 4),
            "phrase_accuracy": round(right_phrases / phrases, 4)}


def alone(engine, readings):
    """How many readings, converted by themselves, come out as one of their
    spellings and not as short words put together."""
    return sum("".join(word[2] for word in engine.best(reading)) in surfaces for reading, surfaces in readings.items())


def read_words(lines, words=None):
    words = {} if words is None else words
    for line in lines:
        if line and not line.startswith("#"):
            reading, surface, cost, kind = line.split("\t")
            left, right = kind.split(">")
            add(words, reading, surface, left, right, int(cost))
    return words


def add(words, reading, surface, left, right, cost):
    key = (reading, surface, left, right)
    words[key] = min(cost, words.get(key, cost))


def by_reading(words):
    out = {}
    for (reading, surface, left, right), cost in words.items():
        out.setdefault(reading, []).append((surface, left, right, cost))
    return out


def read_connections(path):
    rows = [line.split("\t") for line in path.read_text("utf-8").splitlines() if not line.startswith("#")]
    lefts = rows[0][1:]
    return {(row[0], left): int(value) for row in rows[1:] for left, value in zip(lefts, row[1:])}


def load_generator(path):
    sys.dont_write_bytecode = True
    spec = importlib.util.spec_from_file_location("kagiroi_ime_dictionary", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def load_mozc():
    """The converter of the Mozc table, for the costs it gives the engine."""
    sys.dont_write_bytecode = True
    spec = importlib.util.spec_from_file_location("kagiroi_ime_mozc", ROOT / "scripts/kagiroi_ime_mozc.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def add_own(words, generator):
    """The project's own tables, inflected by the generator."""
    table = generator.Table()
    for path in sorted((generator.ASSETS / "words").glob("*.tsv")):
        table.read(path)
    names = [name for name, _ in generator.CLASSES]
    for (reading, surface, left, right), cost in table.words.items():
        kana = "".join("ー" if code == 0x56 else chr(0x3041 + code) for code in reading)
        add(words, kana, surface, names[left], names[right], cost)
    return words


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--sentences", type=Path, default=SENTENCES)
    parser.add_argument("--own-only", action="store_true", help="the generator's own words alone")
    parser.add_argument("--profile", type=int, nargs=2, metavar=("PERCENT", "PERCENT_OF_WHOLE_NOUNS"))
    parser.add_argument("--show", action="store_true", help="what is not as expected, to stderr")
    args = parser.parse_args()
    generator = load_generator(GENERATOR)
    words = add_own({}, generator)
    if not args.own_only:
        mozc = load_mozc()
        words = {**mozc.for_engine(mozc.read_table(), words, generator, *(args.profile or ())), **words}
    result = score(Engine(by_reading(words), generator.connection_costs()), read_sentences(args.sentences),
                   (lambda line: print(line, file=sys.stderr)) if args.show else None)
    print(json.dumps({"entries": len(words), **result}))


if __name__ == "__main__":
    main()
