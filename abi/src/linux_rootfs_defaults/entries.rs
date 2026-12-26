// Generated from libraryOS/linux_compat/rootfs_defaults.tsv.
// Run scripts/kagiroi_linux_boot_defaults.py --check to check for drift.

use super::RootfsDefault;

pub const DEFAULTS: &[RootfsDefault] = &[
    RootfsDefault::Symlink("/lib/aarch64-linux-gnu", "/usr/lib/aarch64-linux-gnu"),
    RootfsDefault::Symlink("/lib/aarch64-linux-gnu/tls", "/usr/lib/aarch64-linux-gnu"),
    RootfsDefault::Symlink(
        "/usr/lib/aarch64-linux-gnu/tls",
        "/usr/lib/aarch64-linux-gnu",
    ),
    RootfsDefault::Directory("/proc", 0o555),
    RootfsDefault::Directory("/proc/self", 0o555),
    RootfsDefault::File("/proc/filesystems", 0o444, "nodev\tproc\nnodev\ttmpfs\n"),
    RootfsDefault::File("/proc/self/cgroup", 0o444, "0::/\n"),
    RootfsDefault::File("/proc/mounts", 0o444, "rootfs / rootfs rw 0 0\n"),
    RootfsDefault::Directory("/etc", 0o755),
    RootfsDefault::Symlink("/etc/mtab", "/proc/mounts"),
    RootfsDefault::Directory("/usr", 0o755),
    RootfsDefault::Directory("/usr/local", 0o755),
    RootfsDefault::Directory("/usr/local/ssl", 0o755),
    RootfsDefault::File(
        "/usr/local/ssl/openssl.cnf",
        0o444,
        "openssl_conf = openssl_init\n\n[openssl_init]\n",
    ),
];
