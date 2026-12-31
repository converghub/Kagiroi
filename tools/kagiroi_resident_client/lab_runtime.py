"""Local process boundaries for the offline ARM64 desktop lab."""

import hashlib
import json
import os

from lab_codec import Codec


def encoded(value):
    return json.dumps(value, ensure_ascii=False, allow_nan=False,
                      separators=(",", ":"), sort_keys=True).encode()


def fingerprint(value):
    return hashlib.sha256(encoded(value)).hexdigest()


def require(ok, message):
    if not ok:
        raise ValueError(message)


class Child:
    """One command and one bounded response at a time. No shell or shared stdin."""

    def __init__(self, enter, inherited):
        read, write = os.pipe()
        back, reply = os.pipe()
        try:
            pid = os.fork()
        except BaseException:
            for fd in (read, write, back, reply):
                os.close(fd)
            raise
        if pid == 0:
            try:
                for child in inherited:
                    os.close(child.write)
                    os.close(child.read)
                os.close(back)
                os.close(write)
                os.dup2(read, 0)
                os.dup2(reply, 1)
                os.close(read)
                os.close(reply)
                enter()
            except BaseException as exc:
                os.write(2, ("worker stopped: " + type(exc).__name__ + "\n").encode())
                os._exit(1)
            os._exit(0)
        os.close(read)
        os.close(reply)
        self.pid, self.write, self.read = pid, write, back

    @staticmethod
    def send(fd, line):
        require(b"\n" not in line and len(line) <= 192 * 1024, "invalid pipe message")
        data = line + b"\n"
        while data:
            size = os.write(fd, data[:4096])
            require(size > 0, "pipe write")
            data = data[size:]

    @staticmethod
    def receive(fd, maximum, *, eof=False):
        data = bytearray()
        while len(data) <= maximum:
            chunk = os.read(fd, 4096)
            if not chunk and not data and eof:
                return None
            require(chunk, "worker disconnected")
            data.extend(chunk)
            if b"\n" in chunk:
                require(data.index(b"\n") == len(data) - 1 <= maximum, "invalid reply")
                return bytes(data[:-1])
        raise ValueError("oversize reply")

    def ready(self):
        require(self.receive(self.read, 32) == b"READY", "worker not ready")

    def close(self):
        os.close(self.write)
        os.close(self.read)
        pid, status = os.waitpid(self.pid, 0)
        require(pid == self.pid and status == 0, "worker exit")
        return pid


class Resident(Child):
    def __init__(self, root, name, inherited=(), program="lab-infer"):
        require(name in ("smol", "qwen"), "unknown resident")
        self.name = name
        self.codec = Codec(os.path.join(root, name + ".bpe"))
        require(self.codec.qwen == (name == "qwen"), "wrong tokenizer")
        binary = os.path.join(root, program)
        super().__init__(lambda: os.execv(binary, [binary, os.path.join(root, name)]), inherited)

    def ask(self, system, question, limit, prefix=""):
        ids = self.codec.chat(system, question)
        if prefix:
            ids += self.codec.encode(prefix)
        require(1 <= limit <= 384 and len(ids) + limit <= 1024, "model context exceeded")
        self.send(self.write, " ".join(map(str, [limit] + ids)).encode())
        output = [int(word) for word in self.receive(self.read, 7 * limit).split()]
        require(len(output) <= limit, "excess tokens")
        return dict(model=self.name, pid=self.pid, input=fingerprint(ids), tokens=len(ids),
                    limit=limit, generated=output, answer=self.codec.decode(output))
