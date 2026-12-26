# AArch64 Linux guest ABI. A task keeps the restriction across fork and exec.
use strict;
use warnings;
use Errno qw(EINVAL);

my $prctl = 167;
sub get_no_new_privs { syscall(167, 39, 0, 0, 0, 0) }
if (@ARGV && $ARGV[0] eq 'after-exec') {
    get_no_new_privs() == 1 or die "exec lost no_new_privs";
    exit 0;
}

get_no_new_privs() == 0 or die "unexpected initial flag";
syscall($prctl, 38, 1, 0, 0, 0) == 0 or die "set failed: $!";
syscall($prctl, 38, 1, 0, 0, 0) == 0 or die "repeat set failed: $!";
get_no_new_privs() == 1 or die "flag not set";
for my $args ([38, 0, 0, 0, 0], [38, 1, 1, 0, 0], [39, 0, 0, 0, 1]) {
    syscall($prctl, @$args) == -1 && $! == EINVAL or die "invalid arguments accepted";
}
my $child = fork();
defined $child or die "fork failed: $!";
if (!$child) {
    get_no_new_privs() == 1 or die "fork lost no_new_privs";
    exec {$^X} $^X, $0, 'after-exec' or die "exec failed: $!";
}
waitpid($child, 0) == $child && $? == 0 or die "child failed";
get_no_new_privs() == 1 or die "parent flag cleared";
print "no_new_privs preserved across fork and exec\n";
