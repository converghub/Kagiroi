"""Offline test of who may ask the residents on this machine: no Swift build, model or browser."""
from contextlib import closing
from functools import partial
import http.client
import json
from pathlib import Path
from runpy import run_path
import sys
from tempfile import TemporaryDirectory
from threading import Thread
import unittest

LOCAL = run_path(str(Path(__file__).resolve().parents[1] / "local/serve_residents.py"))
ROUTE = LOCAL["ROUTE"]
SAMPLE = dict(samples=12, before=20.4, region=4, unchanged=8, bytes=2359296, learned=0)
IDEA = dict(kernel=60, kernelSites=5, kernelGain=10,
            orchestrator=40, orchestratorSites=8, orchestratorGain=12)


class ResidentsRoute(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name).resolve()
        (root / "index.html").write_text("Kagiroi")
        # The stand-in for the compiled resident leaves a mark each time it is asked.
        self.asked = root / "asked"
        resident = root / "resident"
        resident.write_text("#!%s -IS\nopen(%r, 'a').write('x')\nprint('{}')\n" % (sys.executable, str(self.asked)))
        resident.chmod(0o700)
        self.server = LOCAL["PREVIEW"]["BrowserServer"](("127.0.0.1", 0), partial(LOCAL["City"], directory=root))
        self.server.residents, self.server.designer, self.server.qwen = str(resident), None, None
        self.server.cpp_sdk = None
        thread = Thread(target=self.server.serve_forever, kwargs={"poll_interval": 0.01})
        thread.start()
        self.addCleanup(thread.join)
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)

    def post(self, route, contract, body, override):
        port = self.server.server_port
        headers = {"Content-Type": "application/json", "Origin": f"http://127.0.0.1:{port}",
                   "X-Kagiroi-Consult": contract, **override}
        with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=10)) as connection:
            connection.request("POST", route, body=body if isinstance(body, str) else json.dumps(body), headers=headers)
            reply = connection.getresponse()
            self.assertIsNone(reply.getheader("Access-Control-Allow-Origin"))
            return reply.status

    def test_only_this_page_with_a_bounded_observation_reaches_the_resident(self):
        foreign = [({"Origin": "https://unrelated.invalid"}, 403), ({"Origin": "null"}, 403),
                   ({"Host": "localhost"}, 403), ({"X-Kagiroi-Consult": "other"}, 403),
                   ({"Sec-Fetch-Site": "cross-site"}, 403), ({"Content-Type": "text/plain"}, 403)]
        compiler = ROUTE + "/compiler"
        refused = [(ROUTE, "residents-v1", SAMPLE, *case) for case in foreign]
        refused += [(compiler, "compiler-v1", IDEA, *case) for case in foreign]
        refused += [(ROUTE, "residents-v1", {**SAMPLE, **wrong}, {}, status) for wrong, status in (
            ({"files": []}, 400), ({"samples": True}, 400), ({"learned": -1}, 400),
            ({"before": 1e100}, 400), ({"details": "x" * 513}, 413))]
        refused += [(compiler, "compiler-v1", {**IDEA, **wrong}, {}, 400) for wrong in (
            {"note": "x"}, {"kernel": True}, {"orchestrator": 1.1}, {"kernelGain": -1},
            {"kernelSites": 10**6 + 1}, {"kernelSites": 0}, {"kernelGain": 61})]
        refused += [
            (compiler, "compiler-v1", json.dumps(IDEA)[:-1] + ', "kernel": 60}', {}, 400),
            (compiler, "compiler-v1", SAMPLE, {}, 400),
            # The page cannot turn on what the server did not opt in to.
            (compiler + "/qwen4", "qwen4-v2", IDEA, {}, 403),
            (ROUTE + "/pair", "residents-v1", SAMPLE, {}, 403),
        ]
        for route, contract, body, override, status in refused:
            with self.subTest(route=route, body=body, override=override):
                self.assertEqual(self.post(route, contract, body, override), status)
        self.assertFalse(self.asked.exists())
        self.assertEqual(self.post(ROUTE, "residents-v1", SAMPLE, {}), 200)
        self.assertEqual(self.post(compiler, "compiler-v1", IDEA, {}), 200)
        self.assertEqual(self.asked.read_text(), "xx")


if __name__ == "__main__":
    unittest.main()
