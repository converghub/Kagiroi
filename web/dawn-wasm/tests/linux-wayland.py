"""Run with the native rootfs CPython inside the browser, using its Linux ABI."""
import errno
import fcntl
import os
import struct
import _socket

def words(*values):
    return struct.pack("<" + "I" * len(values), *values)

def string(value):
    raw = value.encode() + bytes(1)
    return words(len(raw)) + raw + bytes(-len(raw) % 4)

def packet(obj, opcode, body=b""):
    return words(obj, (len(body) + 8) << 16 | opcode) + body

sock = _socket.socket(_socket.AF_UNIX, _socket.SOCK_STREAM)
sock.connect("/run/user/0/wayland-0")
sock.sendall(packet(1, 1, words(2)) + packet(1, 0, words(12)))
globals_by_name = {}
def events():
    while True:
        data, _, _, _ = sock.recvmsg(65536)
        pos = 0
        while pos < len(data):
            obj, header = struct.unpack_from("<II", data, pos)
            length, opcode = header >> 16, header & 65535
            assert length >= 8
            yield obj, opcode, data[pos+8:pos+length]
            pos += length

for obj, op, body in events():
    if obj == 2:
        name, length = struct.unpack_from("<II", body)
        globals_by_name[body[8:7+length].decode()] = name
    if obj == 12:
        break
assert "wl_output" in globals_by_name
sock.sendall(packet(2, 0, words(globals_by_name["wl_output"]) + string("wl_output") + words(2, 13)))
mode = None
for obj, op, data in events():
    if obj == 13 and op == 1:
        mode = struct.unpack("<Iiii", data)
    if obj == 13 and op == 2:
        break
assert mode[:3] == (3, 1280, 720)
for iid, name in [(3, "wl_compositor"), (4, "wl_shm"), (5, "xdg_wm_base")]:
    sock.sendall(packet(2, 0, words(globals_by_name[name]) + string(name) + words(1, iid)))

seat = globals_by_name["wl_seat"]
sock.sendall(packet(2, 0, words(seat) + string("wl_seat") + words(1, 14)) +
             packet(14, 0, words(15)) + packet(3, 1, words(18)) +
             packet(18, 1, words(1, 0, 1, 1)))

fd = os.memfd_create("elf-wayland", os.MFD_CLOEXEC | os.MFD_ALLOW_SEALING)
fcntl.fcntl(fd, fcntl.F_ADD_SEALS, fcntl.F_SEAL_SHRINK)
assert fcntl.fcntl(fd, fcntl.F_GET_SEALS) == fcntl.F_SEAL_SHRINK
os.write(fd, bytes([3, 2, 1, 0, 6, 5, 4, 0]))
try:
    os.ftruncate(fd, 1)
    raise AssertionError("sealed file shrank")
except OSError as error:
    assert error.errno == errno.EPERM
sock.sendmsg([packet(1, 0, words(17)) + packet(4, 0, words(6, 8))], [(_socket.SOL_SOCKET, _socket.SCM_RIGHTS, words(fd))])
os.close(fd)
sock.sendall(packet(6, 0, words(7, 0, 2, 1, 8, 1)) +
             packet(3, 0, words(8)) + packet(5, 2, words(9, 8)) +
             packet(9, 1, words(10)) + packet(10, 1, words(0)) +
             packet(10, 2, string("Kagiroi Linux pixels")) +
             packet(10, 3, string("kagiroi.linux.pixels")) +
             packet(10, 8, words(1, 1)) + packet(8, 6) + packet(10, 10) + packet(10, 12))
for obj, op, body in events():
    if obj == 9 and op == 0:
        sock.sendall(packet(9, 4, body) + packet(8, 5, words(18)) + packet(18, 0) + packet(8, 8, words(1)) + packet(8, 1, words(7, 0, 0)) + packet(8, 3, words(16)) + packet(8, 6))
        break
released = False
for obj, op, body in events():
    if obj == 7 and op == 0:
        released = True
    if obj == 16 and op == 0:
        assert released and len(body) == 4
        break
print("ELF waiting for pointer", flush=True)
entered = False
down = False
for obj, op, body in events():
    if obj != 15:
        continue
    if op == 0:
        serial, target, x, y = struct.unpack("<IIii", body)
        assert serial > 0 and target == 8 and x == 256 and y == 0
        entered = True
    if op == 3:
        serial, now, button, state = struct.unpack("<IIII", body)
        assert entered and button == 0x110 and serial > 0
        if state == 1:
            down = True
        elif down and state == 0:
            break
sock.close()
print("ELF Wayland buffer released")
