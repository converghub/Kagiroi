# 32 concurrent TLS connections

The client uses the fixed guest CPython and its standard socket, TLS and threading
modules. The peer binds to Mac loopback. Each of 32 active TLS connections has a
different client nonce and server challenge. The peer also supplies a fresh cohort
nonce. It releases the challenges only after all 32 connections are open and the
acknowledgements only after all 32 replies match. Separate handshakes check rejection
of an unknown CA and of a certificate for the wrong host. The certificate and
loopback-only test server key in this directory are public fixtures.

Run the native check from this directory with
`python3 -I -S peer.py /tmp/dawn-tls-native --native --runs 3`.
Choose a fresh output directory. The summary records both endpoints' TLS versions,
verification errors and counts for every run.

For a guest run, build a fresh AArch64 desktop with the Chromium rootfs and the
opt-in debug OrchestratorOS feature `stream-tls-diagnostic`. Open a new test disk
for each boot. Start `python3 -I -S peer.py /tmp/dawn-tls-guest --runs 1`,
then enter the output of `python3 -I -S input.py --command` in the guest
terminal. The guest connects to the loopback peer through the QEMU user network
at 10.0.2.2, port 38175. The fixed client can claim the test network slot once per
boot. Repeat on three independent boots and retain each boot ID with its peer
report under `out/review`. Browser and account sign-in are unnecessary.

`python3 -I -S input.py --pack` recreates the packaged client from the public
CA and guest source. Add `--python-elf /path/to/rootfs/usr/bin/python3.11` to
regenerate the interpreter digest as well. Without `--pack` the same option
checks the digest against the extracted guest ELF.
