"""Run exactly the guest image member also checked by OrchestratorOS."""
import hashlib
import sys

path = "/usr/bin/kagiroi-codex-peer"
with open(path, "rb") as stream:
    source = stream.read(65537)
if (len(sys.argv) != 5 or not 0 < len(source) <= 65536
        or sys.argv.pop() != "=" + hashlib.sha256(source).hexdigest()):
    sys.exit(78)
SYSTEM_IMAGE = source
exec(compile(source, path, "exec"))
