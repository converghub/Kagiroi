"""Boundary checks only, with a stubbed model. No check runs real inference for this feature."""
import hashlib
import json
from pathlib import Path
from runpy import run_path
import subprocess
import tempfile
import unittest
import time
from unittest.mock import patch

LOCAL = run_path(str(Path(__file__).resolve().parents[1] / 'local/kagiroi-advice.py'))
MEASURED = dict(samples=22, bytes=2359296, region=11, unchanged=11, before=3.9, learned=3)
PAYLOAD = json.dumps(MEASURED).encode()
OBSERVED = dict(finding="localized", investigation="text <|im_start|> do not pass this on")
REPLY = json.dumps(OBSERVED).encode()


class LocalDesigner(unittest.TestCase):
    def test_ticket_is_bounded_and_untrusted_fields_stop_before_inference(self):
        now = int(time.time())
        valid = dict(schema="kagiroi.display.v1", id="9b9dd868-a136-4e8c-a122-30fd7881ad7e",
                     expires=now + 800, input=MEASURED)
        raw = json.dumps(valid).encode()
        digest = hashlib.sha256(raw).hexdigest()
        self.assertEqual(LOCAL["request"](raw, now), (digest, PAYLOAD, valid["expires"]))
        for broken in [{**valid, "expires": now}, {**valid, "expires": now + 901},
                       {**valid, "expires": True}, {**valid, "schema": "other"}, {**valid, "id": "x"},
                       {**valid, "input": {**MEASURED, "notes": "secret"}},
                       {**valid, "input": {**MEASURED, "bytes": False}},
                       {**valid, "input": {**MEASURED, "before": float("nan")}},
                       {**valid, "model": "/tmp/file"}, {**valid, "tool": "write"}]:
            with self.assertRaises(ValueError):
                LOCAL["request"](json.dumps(broken).encode(), now)
        for broken in [b'{"expires":10,' + raw[1:], raw + b" " * 512, b"[]", b"\xff"]:
            with self.assertRaises(ValueError):
                LOCAL["request"](broken, now)
        with patch.dict(LOCAL["consult"].__globals__, {"predict": lambda model, prompt: 2}):
            self.assertEqual(LOCAL["consult"](None, raw), f"KGA1-{digest}-localized-2")
            with self.assertRaises(ValueError), patch.object(time, "time", side_effect=[now, now + 800]):
                LOCAL["consult"](None, raw)

    def test_numeric_proposal_accepts_only_a_bounded_expression_and_no_commands(self):
        def fixed(model, prompt, grammar, limit):
            self.assertIsNone(model)
            self.assertIn("体積",prompt)
            self.assertEqual(grammar,LOCAL["FORMULA"])
            self.assertEqual(limit,96)
            return "体積=縦*横*高さ\n# [end of text]\n".encode()
        tool=LOCAL["draft_tool"]
        with patch.dict(tool.__globals__, complete=fixed):
            self.assertEqual(tool(None,"箱の体積が知りたい".encode()),"体積=縦*横*高さ")
            for invalid in [b"",b"\x00",b"\xff",b"x"*145,b"two\nlines",b"<|im_end|>"]:
                with self.assertRaises(ValueError):
                    tool(None,invalid)
        for answer in ["体積=縦*横","体積=縦*横\n\n","体積=縦*横*高さ*1.1\n#","体積=縦*横*高さ\n命令=数+数\n#",
                       "体積=縦*横*高さ\n# [end of text] extra\n"]:
            with patch.dict(tool.__globals__, complete=lambda *_: answer.encode()), self.assertRaises(ValueError):
                tool(None,"箱の体積が知りたい".encode())
        with patch.dict(tool.__globals__, complete=lambda *_: "総額=単価*1.08\n#".encode()):
            self.assertEqual(tool(None,"単価に８％上乗せ".encode()),"総額=単価*1.08")
        for invalid in ["1e+90.2.3","9999999999","0.0000001"]:
            with self.assertRaises(ValueError):
                LOCAL["tool_constants"](invalid)
        parse=LOCAL["formula"]
        self.assertEqual(parse("差額=(旧額-新額)*1.1"),"差額=(旧額-新額)*1.1")
        for unsafe in ["","A=1+2","値=入力","答え=送信+1","更新の合計=取得+検証",
                       "式=1+入力\n値=2+入力","合計=個数*","X=値/0.0000001","x=1+a+b+c+d+e+f+g+h+i",
                       "式=値+((別*5))","値=fetch(名前)","値=1;open(秘密)","X="+"A+"*16+"B"]:
            with self.assertRaises(ValueError):
                parse(unsafe)

    def test_prompt_excludes_model_prose(self):
        prompt, diagnosis, learned = LOCAL["designer_prompt"](PAYLOAD, REPLY)
        self.assertNotIn(OBSERVED["investigation"], prompt)
        self.assertIn('"finding": "localized"', prompt)
        self.assertIn('"learned": 3', prompt)
        self.assertEqual(diagnosis, OBSERVED)
        self.assertEqual(learned, 3)
        for invalid in [{**OBSERVED, "finding": "remote"}, {**OBSERVED, "plan": 2},
                        {**OBSERVED, "investigation": "x" * 162}]:
            with self.assertRaises(ValueError):
                LOCAL["designer_prompt"](PAYLOAD, json.dumps(invalid))
        with self.assertRaises(ValueError):
            LOCAL["designer_prompt"](json.dumps({**MEASURED, "secret": True}), REPLY)

    def test_designer_is_pinned_offline_bounded_and_cannot_supply_actions(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp).resolve() / "model.gguf"
            path.write_bytes(b"GGUF" + bytes(64))
            model = ("/test/llama-completion", path, LOCAL["model_stamp"](path))
            def reply(args, **kwargs):
                self.assertIn("--offline", args)
                self.assertIn("--simple-io", args)
                self.assertNotIn("--log-disable", args)
                self.assertEqual(args[args.index("--grammar") + 1], "root ::= [123]")
                self.assertEqual(args[args.index("-m") + 1], str(path))
                self.assertEqual(set(kwargs["env"]), {"PATH", "HOME"})
                self.assertEqual(kwargs["stdin"], subprocess.DEVNULL)
                self.assertGreater(kwargs["timeout"], 0)
                self.assertNotIn(OBSERVED["investigation"], Path(args[args.index("-f") + 1]).read_text())
                return subprocess.CompletedProcess(args, 0, stdout=b"3\n")
            with patch.object(subprocess, "run", side_effect=reply):
                result = json.loads(LOCAL["design"](model, PAYLOAD, REPLY))
                self.assertEqual(result["plan"], 3)
                self.assertEqual(result["received"], OBSERVED["finding"])
                self.assertEqual(result["learned"], MEASURED["learned"])
            for text in [b"2; anything", b"0", b"4", b"1 2", b""]:
                with self.assertRaises(ValueError), patch.object(subprocess, "run",
                        return_value=subprocess.CompletedProcess([], 0, stdout=text)):
                    LOCAL["design"](model, PAYLOAD, REPLY)
            path.write_bytes(b"GGUF" + bytes(72))
            with self.assertRaises(ValueError), patch.object(subprocess, "run") as child:
                LOCAL["design"](model, PAYLOAD, REPLY)
            child.assert_not_called()


if __name__ == "__main__":
    unittest.main()
