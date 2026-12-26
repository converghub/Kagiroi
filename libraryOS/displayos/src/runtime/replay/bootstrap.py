import _socket, hashlib, sys

g = globals()
if "peer" not in g:
  peer = _socket.socket(1, 1)
  peer.connect(sys.argv[1])


def read(n):
  data = b""
  while len(data) < n:
    part = peer.recv(n - len(data))
    if not part:
      raise EOFError
    data += part
  return data


size = int(sys.argv[2][1:])
if not 0 < size <= 16384:
  raise ValueError("invalid supervisor size")
code = b""
while len(code) < size:
  head = read(3)
  n = int.from_bytes(head[1:], "big")
  if head[0] != 73 or not 0 < n <= min(1024, size - len(code)):
    raise ValueError("supervisor framing")
  code += read(n)
if hashlib.sha256(code).hexdigest() != sys.argv[3][1:]:
  raise ValueError("supervisor digest")
scope = dict(__name__="observer", Memory=g.get("Memory"), scheduled=g.get("scheduled"))
exec(code, scope)
if "blocks" in g:
  scope["Observed"] = blocks(scope["Observed"])
scope["observe"](peer, [arg[1:] for arg in sys.argv[4:]])
