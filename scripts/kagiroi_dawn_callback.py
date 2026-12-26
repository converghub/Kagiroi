#!/usr/bin/env python3
"""Run Dawn Codex with a Mac-local HTTP callback. QEMU owns only private data channels."""
import argparse
import asyncio
import contextlib
import json
import os
import re
from pathlib import Path
import socket
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))
PORT = 1455
PREFACE = b"DCB1"
from kagiroi_dawn_login_browser import Handoff


async def pump(reader, writer):
    while True:
        chunk = await reader.read(16 * 1024)
        if not chunk:
            return
        writer.write(chunk)
        await writer.drain()


class CallbackRelay:
    def __init__(self):
        self.channels = asyncio.Queue(maxsize=4)
        self.frontends = 0
        self.links = 0
        self.guests = set()
        self.trusted_peer = lambda writer: False

    async def reverse(self, reader, writer):
        if not self.trusted_peer(writer):
            writer.close()
            return
        done = asyncio.get_running_loop().create_future()
        self.guests.add(writer)
        try:
            self.channels.put_nowait((reader, writer, done))
            self.links += 1
            await done
        except (asyncio.QueueFull, ConnectionError):
            pass
        finally:
            self.guests.discard(writer)
            writer.close()

    async def browser(self, reader, writer):
        self.frontends += 1
        done = None
        transfer = []
        try:
            if self.frontends > 8:
                return
            # Speculative browser connections never occupy a guest stream.
            first = await asyncio.wait_for(reader.read(1), timeout=10)
            if not first:
                return
            while True:
                remote, destination, done = await asyncio.wait_for(self.channels.get(), timeout=10)
                if not remote.at_eof() and not destination.is_closing():
                    break
                if not done.done():
                    done.set_result(None)
            destination.write(PREFACE + first)
            await destination.drain()
            transfer = [asyncio.create_task(pump(reader, destination)),
                        asyncio.create_task(pump(remote, writer))]
            await asyncio.wait(transfer, return_when=asyncio.FIRST_COMPLETED)
            if transfer[0].done() and not transfer[1].done():
                # A browser may finish sending before the CLI finishes its HTTP response.
                await asyncio.wait_for(transfer[1], timeout=30)
        except (asyncio.TimeoutError, ConnectionError, OSError):
            pass
        finally:
            for task in transfer:
                task.cancel()
            if transfer:
                await asyncio.gather(*transfer, return_exceptions=True)
            if done is not None and not done.done():
                done.set_result(None)
            self.frontends -= 1
            writer.close()


def guestshell(sock, command):
    from kagiroi_dawn_record import Qmp, text_events
    q = Qmp(sock)
    try:
        for event in text_events(command + "\n"):
            q.send(event)
            time.sleep(.045)
    finally:
        q.stream.close()
        q.socket.close()


def stop_qemu(sock):
    if not sock.is_socket():
        return
    from kagiroi_dawn_record import Qmp
    with contextlib.suppress(ConnectionError, OSError, RuntimeError, EOFError):
        q = Qmp(sock)
        try:
            q.command("quit")
        finally:
            q.stream.close()
            q.socket.close()


async def terminal(child,qmp,previous):
    # The marker contains only public readiness information. The browser and
    # sign-in output are never read or captured.
    end = time.monotonic() + 650
    while time.monotonic() < end and child.returncode is None:
        if qmp.is_socket():
            try:
                boot=json.loads((ROOT/"out/logs/run-meta.json").read_text())["boot_id"]
                if boot==previous:
                    await asyncio.sleep(.25);continue
                with (ROOT / "out/logs/serial.log").open("rb") as stream:
                    if any(b"[DISPLAYOS][STARTUP] phase=input_ready " in line for line in stream):
                        break
            except (OSError,ValueError,KeyError):
                pass
        await asyncio.sleep(.5)
    else:
        raise RuntimeError("Dawn terminal did not start")
    await asyncio.sleep(2)
    return boot

async def marker(child,offset,pattern,seconds):
    end=time.monotonic()+seconds
    while time.monotonic()<end and child.returncode is None:
        with (ROOT/"out/logs/serial.log").open("rb") as src:
            src.seek(offset)
            for line in src:
                match=pattern.search(line)
                if match:return match
            offset=src.tell()
        await asyncio.sleep(.25)
    raise RuntimeError("the guest did not finish the expected sign-in step")


def tail():
    return (ROOT/"out/logs/serial.log").stat().st_size


async def run_status(child,qmp):
    offset=tail()
    await asyncio.to_thread(guestshell,qmp,"codex login status")
    result=await marker(child,offset,re.compile(rb"\[DAWN\]\[LOCAL_SIGNIN_STATUS\] pid=(\d+) exit=(\d+) chatgpt=([01]) absent=([01])"),45)
    return tuple(int(x) for x in result.groups())


async def probe(child, relay, qmp, handoff):
    await asyncio.to_thread(guestshell, qmp, "codex login")
    end = time.monotonic() + 90
    while relay.links == 0 and time.monotonic() < end and child.returncode is None:
        await asyncio.sleep(.25)
    if not relay.links:
        raise RuntimeError("the guest did not register a reverse stream")
    reader, writer = await asyncio.open_connection("127.0.0.1", PORT)
    try:
        writer.write(b"GET /dawn-check HTTP/1.1\r\nHost: localhost:1455\r\nConnection: close\r\n\r\n")
        await writer.drain()
        status = await asyncio.wait_for(reader.readline(), timeout=25)
        if not status.startswith((b"HTTP/1.1 404 ", b"HTTP/1.0 404 ")):
            raise RuntimeError("the fixed request did not receive its expected HTTP 404")
        await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), timeout=5)
        # tiny_http's fixed 404 body provides a second, independent check.
        body = await asyncio.wait_for(reader.readexactly(9), timeout=5)
        if body != b"Not Found":
            raise RuntimeError("unexpected fixed response body")
    finally:
        writer.close()
    await asyncio.wait_for(handoff.validated.wait(),45)
    return {"guest_link_validated":True,"role": "diagnostic_fallback", "acceptance_eligible": False,
            "release_proof": False, "ipv4_loopback": True, "port": PORT,
            "http_status": 404, "fixed_body_verified": True,
            "boot_id": json.loads((ROOT / "out/logs/run-meta.json").read_text())["boot_id"]}


async def run(args):
    relay = CallbackRelay()
    with tempfile.TemporaryDirectory(prefix="dawn-callback-", dir="/tmp") as raw:
        folder = Path(raw)
        endpoint = folder / "relay.sock"
        qmp = folder / "qmp.sock"
        handoff=Handoff(folder,relay,args.probe)
        relay.trusted_peer=handoff.is_guest
        launch=folder/"launch.sock"
        sender=await asyncio.start_unix_server(handoff.receive,path=str(launch))
        os.chmod(launch,0o600)
        reverse = await asyncio.start_unix_server(relay.reverse, path=str(endpoint))
        os.chmod(endpoint, 0o600)
        async with reverse,sender:
            v4 = await asyncio.start_server(relay.browser, "127.0.0.1", PORT, family=socket.AF_INET)
            async with v4:
                v6 = await asyncio.start_server(relay.browser, "::1", PORT, family=socket.AF_INET6)
                async with v6:
                    package = args.codex_native_package
                    if package.is_absolute():
                        package = os.path.relpath(str(package), str(ROOT))
                    command = [ROOT / "out/broker/bin/kagiroi-broker", "--scope", "dawn-host-callback",
                               "--execution-class", "authority-free-local-diagnostic",
                               "--timeout-secs", str(args.timeout + 900), "--", "cargo", "run",
                               "--package", "xtask", "--", "--arch", "aarch64", "run",
                               "--desktop", "--desktop-renderer", "cpu", "--with-net",
                               "--smp", str(args.smp), "--dawn-browser", args.dawn_browser,
                               "--codex-native-package", package, "--desktop-disk", args.desktop_disk.resolve(),
                               "--timeout", str(args.timeout), "--qemu-extra=-fw_cfg",
                               "--qemu-extra=name=opt/kagiroi/codex_callback_socket,string=" + str(endpoint)]
                    if not args.show_guest:
                        command.extend(["--display-backend","vnc=unix:"+str(folder/"display.sock")])
                    command.extend(["--qemu-extra=-qmp", "--qemu-extra=unix:" + str(qmp) + ",server=on,wait=off"])
                    try: previous=json.loads((ROOT/"out/logs/run-meta.json").read_text())["boot_id"]
                    except (OSError,ValueError,KeyError): previous=None
                    child = await asyncio.create_subprocess_exec(*map(str, command), cwd=str(ROOT))
                    try:
                        boot=await terminal(child,qmp,previous)
                        handoff.bind_vm(qmp, child.pid)
                        pid,status,chatgpt,absent=await run_status(child,qmp)
                        if (status,chatgpt,absent)!=(1,0,1):
                            raise RuntimeError("the guest did not confirm a fresh signed-out profile")
                        if args.probe:
                            report = await probe(child, relay, qmp,handoff)
                            report["initial_status_pid"]=pid
                            if args.report:
                                args.report.write_text(json.dumps(report, indent=2)+"\n")
                            print("Mac loopback received the fixed response from Dawn Codex.", flush=True)
                            await asyncio.to_thread(stop_qemu, qmp)
                        else:
                            offset=tail()
                            await asyncio.to_thread(guestshell,qmp,"codex login")
                            await asyncio.wait_for(handoff.validated.wait(),100)
                            await handoff.open()
                            receipt={"role":"diagnostic_fallback","acceptance_eligible":False,"release_proof":False,"boot_id":boot,
                                    "initial_status_pid":pid,"initially_signed_out":True,"handed_to_private_browser":True,
                                    "personal_login_confirmed":False}
                            if args.report:args.report.write_text(json.dumps(receipt,indent=2)+"\n")
                            print("Private browser opened. Complete OpenAI sign-in using your passkey or security key.",flush=True)
                            result=await marker(child,offset,re.compile(rb"\[DAWN\]\[LOCAL_SIGNIN_EXIT\] pid=(\d+) exit=(\d+)"),args.timeout)
                            if int(result[2])!=0: raise RuntimeError("the guest login ended without success")
                            pid,status,chatgpt,absent=await run_status(child,qmp)
                            if (status,chatgpt,absent)!=(0,1,0):raise RuntimeError("guest CLI did not confirm ChatGPT sign-in")
                            receipt.update(personal_login_confirmed=True,login_pid=int(result[1]),status_pid=pid)
                            if args.report:args.report.write_text(json.dumps(receipt,indent=2)+"\n")
                            print("The same Dawn guest reports Logged in using ChatGPT.",flush=True)
                        return await child.wait()
                    finally:
                        if child.returncode is None:
                            await asyncio.to_thread(stop_qemu, qmp)
                            try:
                                await asyncio.wait_for(child.wait(), timeout=5)
                            except asyncio.TimeoutError:
                                child.terminate()
                                await child.wait()
                        await handoff.close()
                        for ch in list(relay.guests):
                            ch.close()


def main():
    p = argparse.ArgumentParser(description=__doc__, epilog="Use --probe for the fixed guest HTTP check. For a 30-minute private sign-in window, omit --probe and set --timeout 1800. The Mac needs Chrome, Brave, or Chrome for Testing and free IPv4/IPv6 loopback port 1455.")
    p.add_argument("--desktop-disk", required=True, type=Path)
    p.add_argument("--codex-native-package", required=True, type=Path)
    p.add_argument("--dawn-browser", choices=["netsurf","chromium","firefox"], default="chromium")
    p.add_argument("--smp", type=int, choices=[1,2,4], default=2)
    p.add_argument("--timeout", type=int, default=1200)
    p.add_argument("--show-guest", action="store_true", help="Also display the Dawn terminal in QEMU")
    p.add_argument("--probe", action="store_true", help="Only issue a fixed unauthenticated GET to the guest CLI")
    p.add_argument("--report", type=Path, help="Write the public/secret-free probe outcome")
    args=p.parse_args()
    if args.timeout<30 or args.timeout>3600:
        p.error("select a 30–3600 second window")
    try:
        return asyncio.run(run(args))
    except (OSError,RuntimeError,asyncio.TimeoutError) as e:
        print("Local callback session failed: " + str(e), file=sys.stderr)
        return 1

if __name__ == "__main__":
    raise SystemExit(main())
