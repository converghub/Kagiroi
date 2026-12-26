import errno
import fcntl
import os
import pwd
import select
import threading

account = pwd.getpwuid(os.getuid())
assert account.pw_dir == os.environ["HOME"] and account.pw_gid == os.getgid()
try:
    os.open("/etc/passwd", os.O_WRONLY)
    raise AssertionError("immutable rootfs opened for write")
except OSError as exc:
    assert exc.errno in (errno.EROFS, errno.EACCES)
poller = select.epoll()
counter = os.eventfd(0, os.EFD_NONBLOCK | os.EFD_CLOEXEC)
duplicate = os.dup(counter)
poller.register(counter, select.EPOLLIN | select.EPOLLONESHOT)
assert poller.poll(0) == []
try:
    os.eventfd_read(counter)
    raise AssertionError("empty counter was readable")
except BlockingIOError:
    pass
writer = threading.Thread(target=os.eventfd_write, args=(duplicate, 17))
writer.start()
assert poller.poll(2) == [(counter, select.EPOLLIN)]
writer.join()
assert poller.poll(0) == []
poller.modify(counter, select.EPOLLIN)
assert poller.poll(0) == [(counter, select.EPOLLIN)]
assert os.eventfd_read(duplicate) == 17
try:
    poller.register(counter, select.EPOLLIN)
    raise AssertionError("duplicate registration accepted")
except OSError as exc:
    assert exc.errno == errno.EEXIST
poller.unregister(counter)
poller.register(duplicate, select.EPOLLIN)
os.close(counter)
os.eventfd_write(duplicate, 2)
assert poller.poll(0) == [(duplicate, select.EPOLLIN)]
os.close(duplicate)
assert poller.poll(0) == []
poller.close()
fd = os.memfd_create("seal-test", os.MFD_ALLOW_SEALING)
os.posix_fallocate(fd, 0, 4096)
assert os.fstat(fd).st_size == 4096
os.write(fd, b"seal")
os.lseek(fd, 0, os.SEEK_SET)
fcntl.fcntl(fd, fcntl.F_ADD_SEALS, fcntl.F_SEAL_WRITE | fcntl.F_SEAL_SEAL)
assert os.read(fd, 4) == b"seal"
try:
    os.write(fd, b"x")
    raise AssertionError("sealed file accepted a write")
except OSError as exc:
    assert exc.errno == errno.EPERM
os.close(fd)
print("linux-events-ok")
