"""The ordinary run path retries a full or temporarily absent listener."""
import _socket, errno, sys, time

for attempt in range(40):
  peer = _socket.socket(1, 1)
  try:
    peer.connect(sys.argv[1])
    break
  except OSError as e:
    peer.close()
    if attempt == 39 or e.errno not in (errno.EINTR, errno.EAGAIN, errno.ECONNREFUSED):
      raise
    time.sleep(.05)
