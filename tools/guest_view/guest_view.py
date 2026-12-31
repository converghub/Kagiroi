"""Owner-started, read-only Kagiroi guest inspection over local MCP stdio."""

import argparse
import json
import os
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path[:0] = [str(HERE), str(ROOT / "apps/abi_resolver")]
import guest_mcp
import owner
from scope import MAX_SAMPLES

WITHDRAWAL = "Revocation stops future reads. It cannot erase copies already received."


def show_verified(work, report):
    print(json.dumps(report, sort_keys=True))
    status = owner.local_status(work, report)
    print(f"Saved observation verified. Local access for new connections is {status}.")
    if status == "available":
        print("Saved MCP client settings in", work / "client.json")
        print(owner.LIFETIME)
        print("Revoke with", "revoke", work, "--session", report["session"])
    print(WITHDRAWAL)


def inspect_options(parser):
    parser.add_argument("--follow", action="store_true", help="read one current sample instead of the saved view")
    parser.add_argument("--session", help="require this public capture identifier")
    parser.add_argument("--sequence", type=int, help="reject a different observation number")
    query = parser.add_mutually_exclusive_group()
    query.add_argument("--section", choices=guest_mcp.SECTIONS,
                       help="read one shared section (default: overview with scope)")
    query.add_argument("--list", metavar="PATH", help="list a shared guest directory")
    query.add_argument("--search", metavar="QUERY", help="find literal text in shared paths and bodies")
    query.add_argument("--read-file", metavar="PATH", help="read one shared guest text")
    query.add_argument("--screen", action="store_true", help="include the shared PNG as base64")
    parser.add_argument("--offset", type=int, help="starting entry or Unicode character")
    parser.add_argument("--limit", type=int, help="1..64 entries, or 1..16384 characters for --read-file")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    for action in ("capture", "verify", "serve", "revoke", "inspect"):
        cmd = sub.add_parser(action, allow_abbrev=(action != "inspect"))
        cmd.add_argument("work", type=Path, help="one private directory under out/review")
        if action == "inspect":
            inspect_options(cmd)
        if action == "capture":
            cmd.add_argument("--samples", type=int, default=5, choices=range(1, MAX_SAMPLES + 1),
                             metavar=f"1..{MAX_SAMPLES}", help="two seconds between samples")
            cmd.add_argument("--share", choices=(*owner.SHARES, "all"), action="append", default=[],
                             help="repeat to share selected data, default overview only. "
                                  "text requires files. all excludes the display.")
            cmd.add_argument("--ttl", type=int, default=owner.MAX_SECONDS,
                             help=f"seconds from first export, 1 to {owner.MAX_SECONDS}")
            cmd.add_argument("--screen", action="store_true", help="also expose the appliance display")
            cmd.add_argument("--follow", action="store_true", help="allow attachment during sampling")
        if action in ("serve", "revoke"):
            cmd.add_argument("--session", required=True, help="public identifier of this capture")
        if action == "serve":
            cmd.add_argument("--export-sha256", required=True, help="pin the owner's scope and lifetime")
            source = cmd.add_mutually_exclusive_group(required=True)
            source.add_argument("--sha256", help="pin the owner's saved view")
            source.add_argument("--follow", action="store_true", help="current samples only")
            cmd.add_argument("--seconds", type=int, default=owner.MAX_SECONDS,
                             help=f"lifetime per connection, 1 to {owner.MAX_SECONDS} seconds")
    args = parser.parse_args(argv)
    os.umask(0o077)
    if args.action == "inspect":
        import view_client
        return view_client.inspect(ROOT / "out/review", args)
    work = owner.check_dir(ROOT / "out/review", args.work)
    if args.action == "serve":
        try:
            provider = owner.Provider(work, args.session, args.sha256, args.seconds,
                                      export_sha=args.export_sha256)
        except (ValueError, OSError, RecursionError, TypeError, KeyError):
            print("Guest observation unavailable.", file=sys.stderr)
            return 1
        guest_mcp.serve(provider, sys.stdin.buffer, sys.stdout.buffer)
        return 0
    if args.action == "revoke":
        owner.revoke(work, args.session)
        print("Local inspection revoked.", WITHDRAWAL)
        return 0

    import capture
    if args.action == "capture":
        if not 1 <= args.ttl <= owner.MAX_SECONDS:
            parser.error(f"--ttl must be between 1 and {owner.MAX_SECONDS}")
        try:
            share = owner.selection(args.share)
        except ValueError:
            parser.error("use distinct --share entries or all alone. text requires files")
        report = capture.capture(work, args.samples, args.screen, args.follow, share, args.ttl)
    else:
        report = capture.verify(work)
    show_verified(work, report)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
