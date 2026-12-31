"""Locked workloads. No application result from the second split enters training."""

from pathlib import Path

import bundle
from elf import soname
from probe import digest, valid_expectation
from evolution import experiment, observations
from evolution.image import check, equal, file_sha, read_json

HERE = Path(__file__).resolve().parent
LEGACY = "63b1b646323811745b0d0d4aa0882a5873decdd34eab2e66c520ee28d1c3e182"
CORPUS = "ab8ee94560876d25a06f1a5e26a3306d72ae0a94627256aea09acbf0656151e4"
SELECTION = "d2426e85b4b4c42d42a3e9675371773df504871dbf204818e5d2aae07f6e4e09"
FRESH = "b468b44376c3eaff4e08dab850733f0d70bdf40d891a6410cc01a7a3c67bb322"
EXTRA_ORDER = "2be85749c181a32ceeb96546daed5f235cbae9cdc2c008c86e581d3e510b1702"
FOURTH = "4de61b7d7b7ea73584a98e14a5cd8644d41a307bc69f9c66ac08c2bb0da9a2c0"
FOURTH_ORDER = "1c78c05244c57fd087d90dd22076e9d9bb726e38b722f7ffdb3ab1ebbfe51ec3"
FIFTH = "a6b4109f2442455f1ea36b497a46b7dbb37d6da595b7c8dbcb40a37eef9d2742"
FIFTH_ORDER = "f9fae7e92e37d1c5d9042a01769ed757cf8317127477d7194348ba95aee929dd"
SIXTH = "d97d4abaa8eadab1e8a2907de29c56f84bf044a10bde35eba378d146cfff6e54"
SIXTH_ORDER = "eb1f88f2568a7c0d5d7c3fa08461f8d22b1494330df2e47452e3bdbc25cdc37f"
REVIEW_COUNTS = {"novel": 130, "fifth": 158, "sixth": 133}
# role -> corpus file, digest, ordering file, digest, namespace, eligible sources
INDEPENDENT = {
    "fresh": ("fresh.json", FRESH, "extra_order.json", EXTRA_ORDER, "arm64-extra-v3/", 165),
    "novel": ("fourth.json", FOURTH, "fourth_order.json", FOURTH_ORDER, "arm64-extra-v4/", 101),
    "sixth": ("sixth.json", SIXTH, "sixth_order.json", SIXTH_ORDER, "arm64-extra-v6/", 101),
    "fifth": ("fifth.json", FIFTH, "fifth_order.json", FIFTH_ORDER, "arm64-extra-v5/", 128),
}
COHORTS = {"sixth": 100, "fifth": 100, "novel": 100, "fresh": 100, "learn": 100, "unseen": 100, "reserve": 38, "legacy-learn": 100, "legacy-holdout": 100}
EVALUATIONS = experiment.EVALUATIONS


def locked(path, expected):
    check(file_sha(path) == expected, "changed " + path.name)
    return read_json(path)


def merge(first, second):
    for k in set(first) & set(second):
        equal(first[k], second[k], "two definitions of " + k)
    return {**first, **second}


def ranking(order):
    keys = [row["source"] for row in order]
    check(len(keys) == len(set(keys)) == 238, "wrong selection size")
    ranks = [digest(("arm64-evolve-v2/" + name).encode()) for name in keys]
    check(ranks == sorted(ranks) == [row["rank"] for row in order]
          and all(type(row["earlier_elf"]) is bool for row in order), "invalid selection order")
    hidden = [row["source"] for row in order if not row["earlier_elf"]][:100]
    remaining = [k for k in keys if k not in hidden]
    return {"learn": remaining[:100], "unseen": hidden, "reserve": remaining[100:]}


def trial_locks(role):
    if role in INDEPENDENT:
        _, corpus, _, selection, _, _ = INDEPENDENT[role]
        return corpus, selection
    return CORPUS, SELECTION


def validate_independent(role, order, chosen):
    """Validate the full eligible ranking and the fixed prefix used in the guest."""
    _, _, _, _, namespace, count = INDEPENDENT[role]
    entries = order["order"]
    ranks = [digest((namespace + e["source"]).encode()) for e in entries]
    check(len(entries) == len(set(ranks)) == len({e["sha256"] for e in entries}) == count
          and ranks == sorted(ranks) == [e["rank"] for e in entries],
          "invalid independent ordering")
    equal([(r["source"], r["sha256"]) for r in chosen],
          [(e["source"], e["sha256"]) for e in entries[:COHORTS[role]]],
          "independent selection changed")
    if role in REVIEW_COUNTS:
        # The manual preflight concerned Linux outputs only. Every omission
        # remains in its original position with its reason and output hashes.
        review = order["eligibility"]
        offered = [digest((namespace + r["source"]).encode()) for r in review]
        check(len(review) == len(set(offered)) == len({r["sha256"] for r in review}) == REVIEW_COUNTS[role]
              and offered == sorted(offered) == [r["rank"] for r in review]
              and all(r["omit"] is None or (type(r["omit"]) is str and r["omit"]) for r in review),
              "incomplete input review")
        eligible = [r for r in review if r["omit"] is None]
        check(len({r["stdout"] for r in eligible}) == len(eligible), "duplicate eligible output")
        equal(entries, [{k: r[k] for k in ("source", "rank", "sha256")} for r in eligible],
              "altered eligibility")
        equal([(oracle(row)["stdout"], oracle(row)["stderr"]) for row in chosen],
              [(r["stdout"], r["stderr"]) for r in eligible[:COHORTS[role]]],
              "different Linux comparison")


def validate(groups):
    equal({k: len(v) for k, v in groups.items()}, COHORTS, "cohort size")
    rows = sum(groups.values(), [])
    for attr in ("command", "package", "source", "sha256"):
        check(len({row[attr] for row in rows}) == len(rows), "overlap by " + attr)
    for case in rows:
        soname(case["command"])
        observations.stdin(case)
        check(valid_expectation(case["expected"]) and valid_expectation(oracle(case)),
              "invalid reference fingerprint")


def oracle(row, pipe=False):
    if pipe:
        return row["expected"]
    return row.get("file_expected", row["expected"])


def public(row, learn):
    item = {k: row[k] for k in ("command", "args", "stdin", "stdin_b64", "sha256") if k in row}
    return dict(item, expected=oracle(row)) if learn else item


class Catalog:
    def __init__(self, role=None):
        legacy = locked(bundle.CORPUS, LEGACY)
        current = locked(HERE / "corpus.json", CORPUS)
        order = locked(HERE / "selection.json", SELECTION)
        check(current["format"] == 2 and current["rootfs"] == legacy["rootfs"], "different rootfs")
        self.rootfs = current["rootfs"]
        self.providers = merge(legacy["providers"], current["providers"])
        self.debs = merge(legacy["debs"], current["debs"])
        for group, sources in ranking(order["order"]).items():
            equal(sources, [c["source"] for c in current["sets"][group]], "cohort order")
        self.groups = {**current["sets"], **{"legacy-" + k: v for k, v in legacy["sets"].items()}}
        for name, (corpus, sha, order, selection, _, _) in INDEPENDENT.items():
            batch = locked(HERE / corpus, sha)
            check(batch["format"] == 3 and batch["rootfs"] == self.rootfs
                  and set(batch["sets"]) == {name}, "invalid independent fixture")
            validate_independent(name, locked(HERE / order, selection), batch["sets"][name])
            self.groups.update(batch["sets"])
            # Never extend the training depot with evaluation-only providers.
            if role == name:
                self.providers = merge(self.providers, batch["providers"])
                self.debs = merge(self.debs, batch["debs"])
        validate(self.groups)

    def rows(self, role):
        if role == "learn":
            # Five published failures in the old diagnostic supply separate
            # cross-version regressions. Never include them in the 100.
            logs = read_json(HERE / "calibration.json")
            wanted = [(record["role"], command) for record in logs for command in record["different"]]
            extra = [row for group in ("holdout", "learn") for row in self.groups["legacy-" + group]
                     if (group, row["command"]) in wanted]
            check(len(extra) == len(wanted) == 5, "invalid regression set")
            return self.groups[role] + extra
        if role == "supplement":
            source = {row["command"]: row for row in self.groups["learn"]}
            tests = read_json(HERE / "supplement.json")
            return [dict({k: source[t["command"]][k] for k in ("package", "source", "path", "sha256")},
                         **t) for t in tests]
        return self.groups[role]

    def extract(self, cache, objects):
        # Both paths are content-pinned. Cached files may be shared with
        # another split, but only the active split's closure is packaged.
        check(file_sha(bundle.ROOT / "dist/compat/rootfs.cpio") == self.rootfs, "wrong rootfs")
        debian = None

        def extract(item):
            nonlocal debian
            key = item["sha256"]
            for directory in objects:
                path = directory / key
                if path.is_file():
                    raw = path.read_bytes()
                    check(digest(raw) == key, "changed ELF cache object")
                    return raw
            if debian is None:
                debian = bundle.inputs(cache, {"rootfs": self.rootfs, "debs": self.debs})
            return debian(item)

        return extract
