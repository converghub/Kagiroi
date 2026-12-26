//! Names below `/run` and `/var/run` (stage U, 12-10): the upper layer of a
//! name's answers. A bound AF_UNIX name there is a key in the Kernel's table
//! of names (`abi::channel`, stage U-3), never a node of the boot archive, so
//! the table is read before the archive's "no such name" stands. The table
//! is asked only for a name below these roots that the archive does not
//! have: a name the archive has, and every name elsewhere, costs no round
//! trip.

/// The roots whose names have no node: a name below them is in the table of
/// names (`XDG_RUNTIME_DIR` is `/run/user/<uid>`).
pub fn below_run(path: &[u8]) -> bool {
    [&b"/run"[..], b"/var/run"]
        .iter()
        .any(|root| path.starts_with(root) && matches!(path.get(root.len()), None | Some(b'/')))
}

/// The answer of a stat or access the boot archive gave as `boot`: when the
/// archive has no such name, the table of names' answer (`table`: `None`
/// when the name is no key of it and none below it, or not below the roots)
/// stands above it.
pub fn after_boot(boot: i64, table: impl FnOnce() -> Option<i64>) -> i64 {
    const ENOENT: i64 = 2;
    if boot == -ENOENT
        && let Some(answer) = table()
    {
        return answer;
    }
    boot
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    const ENOENT: i64 = 2;

    /// The table of names of a test: the keys a stat finds.
    fn table<'a>(keys: &'a [&'a [u8]], name: &'a [u8]) -> impl FnOnce() -> Option<i64> + 'a {
        move || (below_run(name) && keys.contains(&name)).then_some(0)
    }

    #[test]
    fn a_name_the_archive_lacks_is_the_tables_when_it_holds_it() {
        let wayland: &[u8] = b"/run/user/0/wayland-0";
        assert!(below_run(wayland));
        // The archive has no such name; DisplayOS published it.
        assert_eq!(after_boot(-ENOENT, table(&[wayland], wayland)), 0);
        // Nobody published it: the archive's ENOENT stands.
        assert_eq!(after_boot(-ENOENT, table(&[], wayland)), -ENOENT);
        assert_eq!(
            after_boot(-ENOENT, table(&[b"/run/user/0/wayland-1"], wayland)),
            -ENOENT
        );
    }

    #[test]
    fn the_table_is_asked_only_below_the_roots_and_only_after_no_such_name() {
        let asked = Cell::new(0);
        let ask = || {
            asked.set(asked.get() + 1);
            Some(0)
        };
        // The archive found the name or refused otherwise: no round trip.
        assert_eq!(after_boot(0, ask), 0);
        assert_eq!(after_boot(-13, ask), -13);
        assert_eq!(asked.get(), 0);
        assert_eq!(after_boot(-ENOENT, ask), 0);
        assert_eq!(asked.get(), 1);
        // Only /run and /var/run hold names of the table.
        for name in [
            &b"/run"[..],
            b"/run/",
            b"/run/dbus/system_bus_socket",
            b"/var/run/x",
        ] {
            assert!(below_run(name), "{name:?}");
        }
        for name in [&b"/runx"[..], b"/tmp/x", b"/var/runx", b"run/x", b"/"] {
            assert!(!below_run(name), "{name:?}");
        }
        let tmp: &[u8] = b"/tmp/.org.chromium.Chromium.x/SingletonSocket";
        assert_eq!(after_boot(-ENOENT, table(&[tmp], tmp)), -ENOENT);
    }
}
