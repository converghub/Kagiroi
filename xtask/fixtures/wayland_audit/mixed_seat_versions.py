"""Check keyboard repeat negotiation when two toolkits bind the same Dawn seat."""
import os
import socket
import struct

from mixed_xdg_versions import roundtrip, send, string, words


def check(socket_path, versions):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as stream:
        stream.settimeout(8)
        stream.connect(socket_path)
        send(stream, 1, 1, words(2))
        for target, opcode, body in roundtrip(stream, 3):
            if target != 2 or opcode != 0:
                continue
            name, size = struct.unpack_from("<II", body)
            if body[8:8 + size] == b"wl_seat\0":
                assert struct.unpack_from("<I", body, len(body) - 4)[0] >= max(versions)
                break
        else:
            raise AssertionError("Dawn did not advertise wl_seat")

        keyboards = [(14, 18), (15, 19)]
        for (seat, _), version in zip(keyboards, versions):
            send(stream, 2, 0, words(name) + string("wl_seat") + words(version, seat))
        for seat, keyboard in keyboards:
            send(stream, seat, 1, words(keyboard))
        events = roundtrip(stream, 20)
        for (_, keyboard), version in zip(keyboards, versions):
            opcodes = [op for target, op, _ in events if target == keyboard]
            assert 4 in opcodes, (keyboard, opcodes)
            assert (5 in opcodes) == (version >= 4), (version, opcodes)


if __name__ == "__main__":
    path = os.path.join(os.getenv("XDG_RUNTIME_DIR", "/run/user/0"),
                        os.getenv("WAYLAND_DISPLAY", "wayland-0"))
    for pair in [(3, 5), (5, 3)]:
        check(path, pair)
    print("four keyboards received events for their negotiated seat versions")
