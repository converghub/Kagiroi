"""Fixed CPython probe. The packaged source prepends the public fixture CA."""
import hashlib
import os
import socket
import ssl
import threading
import time

HOST = "dawn-tls.test"
PORT = 38175
COUNT = 32
VERSIONS = ("TLSv1.2", "TLSv1.3")


def tls_context(trusted):
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    context.minimum_version = ssl.TLSVersion.TLSv1_2
    if trusted:
        context.load_verify_locations(cadata=CA_PEM)
    return context


def remaining(deadline):
    seconds = deadline - time.monotonic()
    if seconds <= 0:
        raise TimeoutError("parallel TLS probe deadline")
    return seconds


def open_tls(address, context, name, deadline):
    raw = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    try:
        raw.settimeout(remaining(deadline))
        raw.connect((address, PORT))
        raw.settimeout(remaining(deadline))
        return context.wrap_socket(raw, server_hostname=name)
    finally:
        # A successful wrap transfers ownership of the descriptor to SSLSocket.
        raw.close()


def exact(stream, size, deadline):
    data = bytearray()
    while len(data) < size:
        stream.settimeout(remaining(deadline))
        part = stream.recv(size - len(data))
        if not part:
            raise EOFError("short TLS application frame")
        data.extend(part)
    return bytes(data)


def send(stream, packet, deadline):
    stream.settimeout(remaining(deadline))
    stream.sendall(packet)


def close_tls(stream, deadline):
    stream.settimeout(remaining(deadline))
    stream.unwrap().close()


def connection(index, address, context, deadline):
    with open_tls(address, context, HOST, deadline) as stream:
        version = stream.version()
        if version not in VERSIONS:
            raise ValueError("unsupported TLS version")
        marker = bytes([index])
        client_nonce = os.urandom(16)
        send(stream, b"H" + marker + client_nonce, deadline)
        challenge = exact(stream, 66, deadline)
        if challenge[:2] != b"C" + marker or challenge[18:34] != client_nonce:
            raise ValueError("challenge belongs to another connection")
        nonce, payload = challenge[2:18], challenge[34:]
        digest = hashlib.sha256(b"Kagiroi TLS fixture v2" + nonce + client_nonce + marker + payload).digest()
        send(stream, b"R" + marker + digest, deadline)
        if exact(stream, 18, deadline) != b"K" + marker + nonce:
            raise ValueError("peer did not confirm all 32 replies")
        close_tls(stream, deadline)
        return nonce, payload, version


def rejected_certificate(address, context, name, expected, deadline):
    try:
        stream = open_tls(address, context, name, deadline)
    except ssl.SSLCertVerificationError as exc:
        if exc.verify_code in expected:
            return exc.verify_code
        raise
    stream.close()
    raise ValueError("certificate unexpectedly verified")


def probe(address, client_kind):
    deadline = time.monotonic() + 180
    context = tls_context(True)
    results = [None] * COUNT
    errors = [None] * COUNT

    def worker(index):
        try:
            results[index] = connection(index, address, context, deadline)
        except Exception as error:
            errors[index] = error

    threads = [threading.Thread(target=worker, args=(i,), daemon=True) for i in range(COUNT)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join(remaining(deadline))
        if thread.is_alive():
            raise TimeoutError("TLS worker did not finish")
    for error in errors:
        if error is not None:
            raise error
    nonce = results[0][0]
    if any(row[0] != nonce for row in results) or len({row[1] for row in results}) != COUNT:
        raise ValueError("cohort or distinct challenges do not match")
    versions = [sum(row[2] == name for row in results) for name in VERSIONS]
    unknown = rejected_certificate(address, tls_context(False), HOST, {18, 19, 20, 21}, deadline)
    mismatch = rejected_certificate(address, context, "wrong.dawn-tls.test", {62}, deadline)
    with open_tls(address, context, HOST, deadline) as stream:
        send(stream, b"S" + nonce + bytes([client_kind, *versions, unknown, mismatch]), deadline)
        if exact(stream, 17, deadline) != b"O" + nonce:
            raise ValueError("peer could not verify the cohort")
        close_tls(stream, deadline)
    print("Kagiroi TLS fixture passed", COUNT, versions, unknown, mismatch, flush=True)


if __name__ == "__main__":
    probe("10.0.2.2", 1)
