"""Replay the guest protocol against the same deterministic experiment."""

from probe import digest, encode
from evolution import admission, experiment, wire


def check(condition, why):
    if not condition:
        raise ValueError(why)


def equal(actual, expected, why):
    check(encode(actual) == encode(expected), why)


class Replay:
    """The search algorithm is also the grammar for a valid journal."""
    def __init__(self, events, config, home):
        self.trial = experiment.identity(config)
        self.home = home
        self.source = iter(wire.recover(events))
        self.current = None
        self.steps = []
        self.sweeps = []
        self.proofs = []
        self.controls = []
        self.rejected = []
        self.boundaries = {}
        self.proposal = None
        self.count = 0
        self.expect({"event": "begin", "trial": self.trial,
                     "uname": ["Linux", "kagiroi", "6.1.0-kagiroi", "#1", "aarch64"]})
        if config["role"] == "learn":
            self.expect({"event": "tools", "inventory": admission.FILES})

    def take(self):
        event = next(self.source, None)
        check(event is not None, "truncated guest experiment")
        self.count += 1
        if event.get("event") == "aborted":
            raise ValueError("guest aborted: " + str(event.get("type")))
        return event

    def expect(self, expected):
        equal(self.take(), expected, "wrong event at " + str(self.count))
        kind = expected["event"]
        if kind == "offer":
            self.proposal = expected
        elif kind == "sweep":
            self.current = {**expected, "family": self.proposal["family"] if self.proposal else None,
                            "results": []}
            self.sweeps.append(self.current)
        elif kind == "control-repeat":
            self.current = {**expected, "results": []}
            self.controls.append(self.current)
        elif kind in ("end-sweep", "end-control"):
            self.current["measurements"] = expected["measurements"]
            self.current = None
        elif kind == "accept":
            self.steps.append({"proposal": self.proposal, "decision": expected})
            self.proposal = None
        elif kind == "reject":
            self.rejected.append({"proposal": self.proposal, "decision": expected})
            self.proposal = None
        elif kind in ("fixed-point", "unchanged", "confirmed-applications", "published", "withheld"):
            self.boundaries[kind] = expected

    def measure(self, request, case, providers, plan, pipe, trace, test, fixed_path):
        event = self.take()
        result = event["result"]
        equal(event, {"event": "measurement", **request, "result": result}, "unexpected request")
        self.current["results"].append(result)
        return result

    def prove(self, source, transcript):
        event = self.take()
        receipt = event["receipt"]
        equal(event, {"event": "proof", "transcript": transcript, "receipt": receipt},
              "unexpected proof")
        check(receipt["source"] == digest(source) and receipt["tools"] == admission.FILES,
              "unbound certificate")
        if admission.accepted(source, receipt):
            self.proofs.append((transcript, source, receipt))
        else:
            check(isinstance(receipt.get("failure"), str), "malformed failed proof")
        return receipt

    def publish(self, plan):
        raw = encode({"trial": self.trial, "policy": plan})
        check(raw in self.home, "missing policy on writable disk")
        self.expect({"event": "published", "value": digest(raw)})

    def finish(self, answer):
        self.expect({"event": "completed", "plan": answer})
        check(next(self.source, None) is None and self.current is None and not self.proposal,
              "incomplete or trailing trial")
        equal([decision["decision"]["source"] for decision in self.steps],
              [digest(source) for _, source, _ in self.proofs], "extra or missing certificates")

    def by_label(self, label):
        found = [row for row in self.sweeps if row["label"] == label]
        check(len(found) == 1, "expected one " + label)
        return found[0]
