# AArch64 Linux getresuid/getresgid copyout, as used by Chromium.
use strict;
use warnings;
use Errno qw(EFAULT);

for my $ids ([148, 174, 175], [150, 176, 177]) {
    my ($query, $real_id, $effective_id) = @$ids;
    my ($real, $effective) = (syscall($real_id), syscall($effective_id));
    for (1..128) {
        my ($r, $e, $s) = map { pack('L', 0xffffffff) } 1..3;
        syscall($query, $r, $e, $s) == 0 or die "valid output: $!";
        unpack('L', $r) == $real && unpack('L', $e) == $effective
            or die "credential query disagrees with scalar IDs";
        my $alias = pack('L', 0xffffffff);
        syscall($query, $alias, $alias, $alias) == 0 or die "alias: $!";
        $alias eq $s or die "last aliased output was not the saved ID";
    }
    my $sentinel = pack('L', 0xffffffff);
    my $other = $sentinel;
    syscall($query, $sentinel, $other, 1) == -1 && $! == EFAULT
        or die "bad third pointer accepted";
    unpack('L', $sentinel) == 0xffffffff && $other eq $sentinel
        or die "invalid request modified an earlier output";
}
print "credential outputs verified\n";
