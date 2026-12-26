"""Run in a Dawn guest. Two toolkits sharing one display may bind different XDG versions."""
import os
import socket
import struct


def words(*values):
    return struct.pack(f"<{len(values)}I", *values)


def string(value):
    data = value.encode() + b"\0"
    return words(len(data)) + data + bytes(-len(data) % 4)


def send(stream, target, opcode, body):
    stream.sendall(words(target, (len(body) + 8) << 16 | opcode) + body)


def receive(stream, length):
    data = bytearray()
    while len(data) < length:
        chunk = stream.recv(length - len(data))
        if not chunk:
            raise EOFError("Dawn closed the Wayland connection")
        data.extend(chunk)
    return data


def roundtrip(stream, callback):
    send(stream, 1, 0, words(callback))
    events = []
    while True:
        target, header = struct.unpack("<II", receive(stream, 8))
        size, opcode = header >> 16, header & 65535
        assert size >= 8 and not size % 4
        body = receive(stream, size - 8)
        if target == 1 and opcode == 0:
            raise RuntimeError(f"Wayland error: {body!r}")
        if target == callback and opcode == 0:
            return events
        if target in (5, 6) and opcode == 0:
            send(stream, target, 3, body)  # xdg_wm_base.pong
        events.append((target, opcode, body))


def check(socket_path, versions):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as stream:
        stream.settimeout(8)
        stream.connect(socket_path)
        send(stream, 1, 1, words(2))  # wl_display.get_registry
        globals_by_name = {}
        for target, opcode, body in roundtrip(stream, 3):
            if target == 2 and opcode == 0:
                name, length = struct.unpack_from("<II", body)
                interface = body[8:8 + length - 1].decode()
                globals_by_name[interface] = (name, struct.unpack_from("<I", body, len(body) - 4)[0])

        def bind(interface, version, object_id):
            name, available = globals_by_name[interface]
            assert version <= available
            send(stream, 2, 0, words(name) + string(interface) + words(version, object_id))

        bind("wl_compositor", 1, 4)
        for base, version in zip((5, 6), versions):
            bind("xdg_wm_base", version, base)

        for base, surface, xdg_surface, top in [(5, 7, 8, 9), (6, 10, 11, 12)]:
            send(stream, 4, 0, words(surface))                 # create_surface
            send(stream, base, 2, words(xdg_surface, surface))  # get_xdg_surface
            send(stream, xdg_surface, 1, words(top))           # get_toplevel
            send(stream, surface, 6, b"")                     # commit without a buffer

        events = roundtrip(stream, 13)
        for version, top in zip(versions, (9, 12)):
            opcodes = [op for obj, op, _ in events if obj == top]
            assert 0 in opcodes, (version, opcodes)  # configure
            assert (2 in opcodes) == (version >= 4), (version, opcodes)  # configure_bounds
            assert (3 in opcodes) == (version >= 5), (version, opcodes)  # wm_capabilities


if __name__ == "__main__":
    path = os.path.join(os.getenv("XDG_RUNTIME_DIR", "/run/user/0"),
                        os.getenv("WAYLAND_DISPLAY", "wayland-0"))
    for pair in [(3, 5), (5, 3), (4, 1)]:
        check(path, pair)
    print("Dawn XDG versions passed for both windows in all three pairs")
