"""Offline checks of the dedicated host Codex consultation adapter."""
import importlib.util
import json
import subprocess
import sys
import tempfile
from pathlib import Path
import unittest

SCRIPTS = Path(__file__).resolve().parents[1]


def load_adapter():
    script = SCRIPTS.parent / "crates/kagiroi_task_runtime/src/codex_consult.py"
    spec = importlib.util.spec_from_file_location("codex_consult", script)
    adapter = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(adapter)
    return adapter


class CodexAnswerTests(unittest.TestCase):
    def test_reconcile_completed_turn_offline_and_reject_tools(self):
        adapter = load_adapter()
        session = "12345678-abcd-abcd-abcd-12345678abcd"
        frames = [dict(type="thread.started", thread_id=session),
                  dict(type="item.completed", item=dict(type="error",
                       message="Code Mode is unavailable because code-mode host is disabled.")),
                  dict(type="turn.started"), dict(type="item.completed",item=dict(type="agent_message",
                       text=json.dumps(dict(hypothesis="old image", measurement="read_boot_image_id",
                                            expected_result="different", uncertainty="installation")))),
                  dict(type="turn.completed")]
        encode = lambda rows: b"\n".join(json.dumps(row).encode() for row in rows)
        self.assertEqual(adapter.parse(encode(frames))["session_id"], session)
        with self.assertRaises(ValueError):
            adapter.parse(encode(frames[:-1]))
        frames.insert(3,dict(type="item.completed",item=dict(type="command_execution")))
        with self.assertRaisesRegex(ValueError,"unexpected_tool_or_action"):
            adapter.parse(encode(frames))


    @unittest.skipUnless(sys.platform == "darwin", "macOS Seatbelt")
    def test_native_boundary_denies_shell_and_unrelated_files(self):
        profile = load_adapter().PROFILE
        with tempfile.TemporaryDirectory() as tmp:
            outside = Path(tmp).resolve()
            private = outside / "private"
            private.mkdir()
            target = outside / "sample"
            target.write_text("unrelated")
            def invoke(cli, program, *args):
                return subprocess.run(["/usr/bin/sandbox-exec", "-D", "CLI=" + cli,
                    "-D", "PRIVATE=" + str(private), "-D", "AUTH=" + str(private / "auth"),
                    "-D", "MODELS=" + str(private / "models"), "-p", profile + " (deny network*)",
                    program, *map(str,args)], cwd=private,capture_output=True).returncode
            sample = private / "allowed"
            sample.write_text("available")
            self.assertEqual(invoke("/bin/cat","/bin/cat",sample),0)
            self.assertNotEqual(invoke("/bin/cat","/bin/cat",target),0)
            self.assertNotEqual(invoke("/bin/cat","/bin/sh","-c","exit 0"),0)
            self.assertNotEqual(invoke("/bin/rm","/bin/rm",target),0)
            self.assertNotEqual(invoke("/bin/mkdir","/bin/mkdir",outside / "forbidden"),0)
            self.assertEqual(target.read_text(),"unrelated")


if __name__ == "__main__":
    unittest.main()
