# Dawn TCP receive conformance client

The Linux/AArch64 ELF in this directory connects to the QEMU user network peer
at 10.0.2.2 port 38174. Its instructions perform fixed receive, peek, ioctl,
scatter read, readiness, fork, last-close, exit and 32-connection checks. The
peer receives a three-byte version, case and result tuple after each check.
A zero result means every assertion reached in that case succeeded. Check the
peer's observed connection closures, maximum simultaneous connections and TCP
window independently.

Use an isolated debug guest built with OrchestratorOS feature
`stream-client-diagnostic` and a fresh disk. The feature reserves the user
network slot for one launch of the exact inline fixture. The default image and
a host-callback or release image do not activate this diagnostic. The client
accepts no options, paths, interpreter, credentials or environment.

Run `python3 server.py /path/to/new-events.jsonl` on the QEMU host. Use `python3 input.py 1` and `python3 input.py 2` to generate two bounded Dawn input scripts. Apply them in order and launch the imported file with
`spawn-elf stream-client`. Match results to the same boot. Rebuild the
fixture with LLVM clang, ld.lld and llvm-objcopy using
`sh build.sh /tmp/stream-client` and compare its bytes with
`stream-client.fixture` before updating the pinned image.

For upload conformance, build an independent guest with
`stream-upload-diagnostic` and add `--upload` to each input script command.
This build admits only the fixed upload ELF. It checks two MiB of patterned
data through write, sendto, writev and sendmsg, including a child and a
duplicated descriptor. A second connection closes immediately after writing
48 KiB. Confirm the peer's byte-for-byte check and EOF for both. The slow
peer limits its receive buffer. Inspect the guest-facing packet capture to
determine whether its advertised window reached zero. Rebuild this ELF with
`sh build.sh /tmp/upload-client upload`.

The same upload binary checks SHUT_WR with a reply arriving after the peer
saw FIN, SHUT_RD with a published prefix, and SHUT_RDWR through a duplicate
descriptor. The peer records the precise bytes present before each FIN.

For the eight-MiB backpressure case X, start the peer with
`--small-receive-window`. It holds reads for 15 seconds. The guest requires a
full shared ring, EAGAIN and an EPOLLOUT wake before completing. Verify the
zero advertisement and reopen separately in the guest-facing TCP capture.

Case I reads TCP_INFO through a duplicated descriptor while the peer stays connected. It checks the measured RTT in microseconds, a one-byte result and a zero-length request.

Case L opens both IPv4 endpoints on guest loopback. It writes and half-closes
before accept, compares the complete prefix through peek, ioctl, recvmsg and
readiness APIs, then reads the server reply through an inherited descriptor.
The observer receives only the result code for this case.

Case G checks the inherited linger option, abortive final close after dup, a
one-second local close while the peer holds a full ring, delivery after timeout,
and a wire reset observed separately by the host peer as `reset_received`.

Case Y uses the same host loopback port over UDP. Two separately bound guest
FDs receive simultaneously. The fixed peer sends a 1,200-byte record, an empty
record and a tail, and answers one DNS A question for `a.test`. The guest checks
source addresses, peek, truncate, scatter receive, poll, fork and fault recovery.

Case 6 binds the guest IPv6 loopback address and uses an implicit sender,
checks the full source sockaddr against getsockname, and replies through a
connected socket. The host receives its result row.

Case M measures socket creation, SO_REUSEADDR, bind, a TCP connect to the fixed
peer, and normal close. It sends six sets of architectural counter deltas,
the counter frequency, and return codes to the loopback observer. A diagnostic
kernel built with net-control-timing also records the time between publication
and consumption of matched channel requests. Asynchronous closes and local
options have different completion boundaries.

Receive case A delays the first read while the local peer sends 1,572,901 patterned bytes.
Its `receive_growth` result records the maximum FIONREAD count, largest read, and validated
byte count. A scaled growth run requires WS in both SYNs, a decoded receive window and
queued count above 65,536, a read above 65,536, and case A result zero. A peer without
WS exercises the 64 KiB fallback. For a full-ring trial also verify a zero window followed
by a nonzero update in that connection’s packet capture.
