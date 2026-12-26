# Run by the pinned guest Python. Only the owning DisplayOS process may ask
# for this file. No file data, path from the peer, or exception goes to stdio.
import os, socket, stat, struct, sys
from _operator import _compare_digest as compare_digest

LIMIT = 65536
PRIVATE = '/root/.codex'
LEAF = 'auth.json'
FIXTURE = b'Dawn private storage fixture.\n' * 193


def exact(sock, size):
    data = bytearray(size)
    view = memoryview(data)
    while view:
        n = sock.recv_into(view)
        if not n:
            raise EOFError()
        view = view[n:]
    return data


def checked(fd, mode):
    info = os.fstat(fd)
    if info.st_uid != os.geteuid() or info.st_mode != mode:
        raise PermissionError()
    if stat.S_ISREG(mode) and (info.st_nlink != 1 or not 0 < info.st_size <= LIMIT):
        raise ValueError()
    return info


def refreshed(old, current):
    # Parse only in the short-lived helper. The account ID can be shared
    # by several people, so also check the existing ID token's subject.
    # This is a continuity check; only the official CLI handles OAuth.
    import base64, datetime, json, re

    def unique(pairs):
        values = dict(pairs)
        if len(values) != len(pairs):
            raise ValueError()
        return values

    def invalid(_):
        raise ValueError()

    def parse(raw):
        data = json.loads(raw, object_pairs_hook=unique, parse_constant=invalid)
        if (not isinstance(data, dict) or data.get("auth_mode") != "chatgpt"
                or data.get("OPENAI_API_KEY") is not None):
            raise ValueError()
        tokens = data.get("tokens")
        if not isinstance(tokens, dict):
            raise ValueError()
        for key in ("access_token", "refresh_token", "id_token", "account_id"):
            value = tokens.get(key)
            if not isinstance(value, str) or not re.fullmatch(r"[!-~]+", value):
                raise ValueError()
        parts = tokens["id_token"].split(".")
        if len(parts) != 3 or not all(re.fullmatch(r"[a-zA-Z0-9_-]+", p) for p in parts):
            raise ValueError()
        claims = json.loads(base64.urlsafe_b64decode(parts[1] + "==="),
                            object_pairs_hook=unique, parse_constant=invalid)
        if not isinstance(claims, dict):
            raise ValueError()
        identity = (tokens["account_id"], claims.get("iss"), claims.get("sub"))
        if not all(isinstance(k, str) and k.strip() for k in identity):
            raise ValueError()
        stamp = data.get("last_refresh")
        if not isinstance(stamp, str) or not re.fullmatch(
                r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(?:[.][0-9]{1,9})?(?:Z|[+]00:00)", stamp):
            raise ValueError()
        return identity, datetime.datetime.fromisoformat(stamp.replace("Z", "+00:00")), tokens

    if compare_digest(old, current):
        return False
    owner, since, prior = parse(old)
    account, now, updated = parse(current)
    if account != owner or now < since:
        raise ValueError()
    if updated == prior:
        return False
    if now == since or updated["access_token"] == prior["access_token"]:
        raise ValueError()
    return True


def read_cache(directory, leaf):
    data = bytearray()
    try:
        fd = os.open(leaf, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=directory)
        try:
            def version(st):
                return (st.st_dev, st.st_ino, st.st_size, st.st_mtime_ns, st.st_ctime_ns)

            first = checked(fd, stat.S_IFREG | 0o600)
            count = first.st_size
            data = bytearray(count)
            view = memoryview(data)
            while view:
                n = os.readv(fd, [view])
                if not n:
                    raise EOFError()
                view = view[n:]
            if (os.read(fd, 1) or version(checked(fd, stat.S_IFREG | 0o600)) != version(first)
                    or version(os.stat(leaf, dir_fd=directory, follow_symlinks=False)) != version(first)):
                raise ValueError()
        finally:
            os.close(fd)
        return data
    except BaseException:
        data[:] = bytes(len(data))
        raise


def send_cache(sock, directory, leaf, compare):
    old = data = bytearray()
    try:
        if compare:
            size = int.from_bytes(exact(sock, 4), "little")
            if not 0 < size <= LIMIT:
                raise ValueError()
            old = exact(sock, size)
        data = read_cache(directory, leaf)
        if compare and not refreshed(old, data):
            sock.sendall(b"N")
            return
        sock.sendall(len(data).to_bytes(4, "little"))
        sock.sendall(data)
    finally:
        old[:] = bytes(len(old))
        data[:] = bytes(len(data))


def serve(sock, folder, leaf, fixture=False):
    # Authenticate the caller before even opening a credential directory.
    operation = exact(sock, 1)
    if operation not in (b'R', b'S', b'U') or (fixture and operation == b'U'):
        raise ValueError()
    parent = os.open(os.path.dirname(folder), os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        name = os.path.basename(folder)
        try:
            os.mkdir(name, 0o700, dir_fd=parent)
        except FileExistsError:
            pass
        directory = os.open(name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent)
    finally:
        os.close(parent)
    try:
        checked(directory, stat.S_IFDIR | 0o700)
        if operation in (b'S', b'U'):
            if fixture:
                probe = os.open(leaf, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW,
                                0o600, dir_fd=directory)
                try:
                    view = memoryview(FIXTURE)
                    while view:
                        n = os.write(probe, view)
                        if not n: raise OSError()
                        view = view[n:]
                finally:
                    os.close(probe)
            send_cache(sock, directory, leaf, operation == b'U')
        else:
            count = int.from_bytes(exact(sock, 4), 'little')
            if count > LIMIT:
                raise ValueError()
            data = exact(sock, count)
            try:
                if fixture and data != FIXTURE:
                    raise ValueError()
                # Never overwrite an existing cache or associate its contents
                # with an unrelated disk generation. Empty means absent.
                try:
                    existing = read_cache(directory, leaf)
                except FileNotFoundError:
                    if count:
                        fd = os.open(leaf, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW,
                                     0o600, dir_fd=directory)
                        try:
                            view = memoryview(data)
                            while view:
                                n = os.write(fd, view)
                                if not n:
                                    raise OSError()
                                view = view[n:]
                            checked(fd, stat.S_IFREG | 0o600)
                        finally:
                            os.close(fd)
                        existing = read_cache(directory, leaf)
                    else:
                        existing = bytearray()
                try:
                    if not compare_digest(existing, data):
                        raise ValueError()
                finally:
                    existing[:] = bytes(len(existing))
            finally:
                data[:] = bytes(len(data))
            sock.sendall(b'K')
    finally:
        os.close(directory)


def accept_owner(listener, proof, response):
    # Only this helper's kernel-bound strict sink contains both one-use values.
    # A zero peer PID is normal in a different native PID namespace. The
    # socket itself has no pathname to unlink or replace while it is bound.
    for _ in range(8):
        peer, _ = listener.accept()
        try:
            peer.settimeout(3)
            pid, _, _ = struct.unpack('=iii', peer.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
            if pid not in (0, 2) or not compare_digest(exact(peer,32), proof):
                peer.close()
                continue
            peer.sendall(response)
            peer.settimeout(60)
            return peer
        except (OSError, EOFError):
            peer.close()
    raise PermissionError()


def main():
    if os.geteuid() != 0:
        return 10
    locator, proof, response = os.urandom(16), os.urandom(32), os.urandom(32)
    if not all(map(any, (locator, proof, response))) or compare_digest(proof, response):
        return 10
    with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as listener:
        listener.bind(b'\0dawn-owner-'+locator.hex().encode('ascii'))
        listener.listen(4)
        listener.settimeout(60)
        if os.write(1,b'DCO1'+locator+proof+response) != 84:
            return 11
        try:
            peer=accept_owner(listener,proof,response)
        except (OSError,EOFError):
            return 12
        with peer:
            fixture=sys.argv[1:] == ['neutral']
            try:
                serve(peer,PRIVATE,'account-store-neutral-v1' if fixture else LEAF,fixture)
            except OSError as error:
                # A numeric errno is sufficient to diagnose a guest syscall.
                return 32+min(119,error.errno or 0)
            except (EOFError, ValueError):
                return 13
    return 0


if __name__ == '__main__':
    try:
        os._exit(main())
    except BaseException:
        os._exit(14)
