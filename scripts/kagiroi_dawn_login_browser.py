"""Private browser handoff for Kagiroi's dedicated Mac callback session."""
import asyncio
import contextlib
import os
from pathlib import Path
import re
import secrets
import socket
import subprocess
import urllib.parse

CLIENT = "app_EMoamEEZ73f0CkXaXp7hrann"


def official_link(raw):
    try:
        text = raw.decode("ascii")
        uri = urllib.parse.urlsplit(text)
        args = urllib.parse.parse_qs(uri.query, keep_blank_values=True, strict_parsing=True)
    except (UnicodeError, ValueError):
        return None
    if (uri.scheme, uri.netloc, uri.path, uri.fragment) != ("https", "auth.openai.com", "/oauth/authorize", ""):
        return None
    if any(len(v) != 1 for v in args.values()) or any(ord(c) < 33 or ord(c) > 126 for c in text):
        return None
    if any(args.get(k) != [v] for k,v in {
        "client_id": CLIENT, "response_type": "code", "code_challenge_method": "S256",
        "redirect_uri": "http://localhost:1455/auth/callback"}.items()):
        return None
    if not re.fullmatch(r"[A-Za-z0-9_-]{43}", args.get("code_challenge", [""])[0]):
        return None
    if not re.fullmatch(r"[A-Za-z0-9._~-]{16,256}", args.get("state", [""])[0]):
        return None
    return raw


def chrome_binary():
    for binary in (Path("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
                   Path("/Applications/Brave Browser.app/Contents/MacOS/Brave Browser")):
        if binary.is_file(): return binary
    cache=Path.home()/"Library/Caches/ms-playwright"
    candidates=sorted(cache.glob("chromium-*/*/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"),
                      key=lambda p:int(p.relative_to(cache).parts[0].split("-")[1]), reverse=True)
    if candidates: return candidates[0]
    raise RuntimeError("a local Chrome or Brave installation is required for the private window")


def descendant_of(peer, owner):
    for _ in range(16):
        if peer == owner:
            return True
        if peer < 2:
            return False
        result = subprocess.run(["/bin/ps", "-p", str(peer), "-o", "ppid="],
                                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        parent = result.stdout.strip()
        if not parent.isdigit():
            return False
        peer = int(parent)
    return False


def qemu_channel(peer, qemu):
    # libslirp deliberately detaches nc. Its stdin and stdout are the same
    # loopback TCP socket, whose other endpoint is owned by this exact QEMU.
    # Inspect only descriptor metadata. The transfer uses the existing open
    # Unix connection, so a new helper cannot take its place after the check.
    program = subprocess.run(["/bin/ps", "-p", str(peer), "-o", "comm="],
                             stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    if program.stdout.strip() != b"/usr/bin/nc":
        return False
    result = subprocess.run(
        ["/usr/sbin/lsof", "-nP", "-w", "-a", "-p", f"{peer},{qemu}", "-i4TCP", "-Fpfn"],
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=3)
    flows = {}
    pid = fd = None
    for field in result.stdout.splitlines():
        if field.startswith(b"p") and field[1:].isdigit():
            pid, fd = int(field[1:]), None
        elif field.startswith(b"f") and field[1:].isdigit():
            fd = int(field[1:])
        elif pid is not None and fd is not None:
            pair = re.fullmatch(rb"n127\.0\.0\.1:(\d+)->127\.0\.0\.1:(\d+)", field)
            if pair:
                flows[pid, fd] = pair.groups()
    pipe = flows.get((peer, 0))
    if pipe is None or pipe != flows.get((peer, 1)):
        return False
    return any(pair == pipe[::-1] for (owner, _), pair in flows.items() if owner == qemu)


class Handoff:
    def __init__(self, directory, relay, probe):
        self.directory=directory
        self.relay=relay
        self.probe=probe
        self.qemu_pid=0
        self.validated=asyncio.Event()
        self.displayed=asyncio.Event()
        self.url=None
        self.token=None
        self.browser=None
        self.start_server=None

    def bind_vm(self, qmp, child_pid):
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as control:
            control.connect(str(qmp))
            peer = control.getsockopt(0, 2)  # Darwin SOL_LOCAL, LOCAL_PEERPID
        if not descendant_of(peer, child_pid):
            raise RuntimeError("QMP did not identify the launched guest")
        self.qemu_pid = peer

    def is_guest(self, writer):
        sock = writer.get_extra_info("socket")
        if not self.qemu_pid or sock is None:
            return False
        try:
            peer = sock.getsockopt(0, 2)
            return qemu_channel(peer, self.qemu_pid)
        except (OSError, subprocess.TimeoutExpired):
            return False

    async def receive(self,reader,writer):
        try:
            if self.validated.is_set() or not self.is_guest(writer):return
            head=await asyncio.wait_for(reader.readexactly(6),5)
            length=int.from_bytes(head[4:],"big")
            if head[:4]!=b"DCL1" or not 1<=length<=4096:return
            value=official_link(await asyncio.wait_for(reader.readexactly(length),5))
            if value is None or self.validated.is_set():return
            if not self.probe:self.url=value
            self.validated.set()
            writer.write(b"\x01");await writer.drain()
        except (ConnectionError,asyncio.TimeoutError,asyncio.IncompleteReadError):pass
        finally:writer.close()

    async def open(self):
        if self.url is None: raise RuntimeError("no verified browser request")
        self.token=secrets.token_urlsafe(32).encode("ascii")
        self.start_server=await asyncio.start_server(self.begin,"127.0.0.1",0,limit=4096)
        port=self.start_server.sockets[0].getsockname()[1]
        html=self.directory/"open.html"
        # This private file contains only a local one-time ticket. The OAuth
        # address lives in RAM and is supplied by the HTTP redirect.
        with html.open("xb") as stream:
            os.fchmod(stream.fileno(),0o600)
            stream.write(b'<!doctype html><meta name="referrer" content="no-referrer"><meta http-equiv="refresh" content="0;url=http://127.0.0.1:'+str(port).encode()+b'/'+self.token+b'">')
        profile=self.directory/"browser-profile";profile.mkdir(mode=0o700)
        self.browser=subprocess.Popen([str(chrome_binary()),"--user-data-dir="+str(profile),"--incognito","--no-first-run",
                                        "--no-default-browser-check","--disable-sync","--disable-breakpad","--new-window",str(html)],
                                      stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        await asyncio.wait_for(self.displayed.wait(),40)

    async def begin(self,reader,writer):
        try:
            first=await asyncio.wait_for(reader.readline(),5)
            valid=self.token is not None and first==b"GET /"+self.token+b" HTTP/1.1\r\n" and self.url is not None
            if not valid:
                writer.write(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            else:
                # Consume the ticket before the first await to prevent reuse.
                url,self.url=self.url,None
                self.token=None
                (self.directory/"open.html").unlink(missing_ok=True)
                writer.write(b"HTTP/1.1 302 Found\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\nContent-Length: 0\r\nLocation: "+url+b"\r\n\r\n")
                await writer.drain()
                self.displayed.set()
                self.start_server.close()
            await writer.drain()
        except (ConnectionError,asyncio.TimeoutError,ValueError):pass
        finally:writer.close()

    async def close(self):
        if self.start_server:
            self.start_server.close();await self.start_server.wait_closed()
        if self.browser and self.browser.poll() is None:
            self.browser.terminate()
            with contextlib.suppress(subprocess.TimeoutExpired): await asyncio.to_thread(self.browser.wait,5)
        self.url=None
        self.token=None
