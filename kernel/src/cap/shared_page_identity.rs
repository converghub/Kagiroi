//! Match an exact shared-page subset in two resident observations. This is
//! identity validation only: the caller retains backing-resource custody.
use super::table::CapSnapshot;
use abi::{capability::CapabilityDomain, namespace::NamespaceId};

pub(crate) struct Shape {
    pub domain: CapabilityDomain,
    pub rights: u32,
    pub pages: usize,
    pub peer_pages: usize,
    pub peer_offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rejection {
    Geometry,
    Missing,
    Ownership,
    Authentication,
}

pub(crate) fn exact_subset(
    holder: &[CapSnapshot],
    peer: &[CapSnapshot],
    shape: Shape,
    live: impl Fn(&super::Capability) -> bool,
) -> Result<(u32, NamespaceId), Rejection> {
    if shape.pages == 0
        || shape.peer_pages > super::table::MAX_CAPS_PER_PROC
        || shape
            .peer_offset
            .checked_add(shape.pages)
            .ok_or(Rejection::Geometry)?
            > shape.peer_pages
    {
        return Err(Rejection::Geometry);
    }
    // Namespace domains contain several resource kinds. Notifications or
    // devices in the same domain are not operands of a shared-page match.
    let is_page =
        |entry: &&CapSnapshot| entry.domain == shape.domain && entry.cap.res_id >> 28 == 0;
    let inspect = |entries: &[CapSnapshot], expected: usize| {
        let mut count = 0usize;
        let mut first = u32::MAX;
        let mut namespace = None;
        for entry in entries.iter().filter(is_page) {
            if entry.cap.res_id == 0
                || entry.cap.rights != shape.rights
                || entry.namespace.is_unbound()
                || namespace.is_some_and(|ns| ns != entry.namespace)
            {
                return Err(Rejection::Ownership);
            }
            if !live(&entry.cap) {
                return Err(Rejection::Authentication);
            }
            namespace = Some(entry.namespace);
            first = first.min(entry.cap.res_id);
            count += 1;
        }
        if count == 0 {
            return Err(Rejection::Missing);
        }
        if count != expected {
            return Err(Rejection::Geometry);
        }
        for index in 0..expected {
            let resource = first.checked_add(index as u32).ok_or(Rejection::Geometry)?;
            if entries
                .iter()
                .filter(|entry| entry.domain == shape.domain && entry.cap.res_id == resource)
                .count()
                != 1
            {
                return Err(Rejection::Geometry);
            }
        }
        Ok((first, namespace.ok_or(Rejection::Missing)?))
    };
    let (first, namespace) = inspect(holder, shape.pages)?;
    let (peer_first, _) = inspect(peer, shape.peer_pages)?;
    if first
        != peer_first
            .checked_add(shape.peer_offset as u32)
            .ok_or(Rejection::Geometry)?
    {
        return Err(Rejection::Geometry);
    }
    for entry in holder.iter().filter(is_page) {
        if !peer
            .iter()
            .any(|other| other.domain == shape.domain && other.cap == entry.cap)
        {
            return Err(Rejection::Authentication);
        }
    }
    Ok((first, namespace))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn pages(first: u32, count: usize, ns: u32) -> Vec<CapSnapshot> {
        (0..count)
            .map(|index| CapSnapshot {
                cap: super::super::Capability {
                    res_id: first + index as u32,
                    rights: abi::syscall::UnmappedRamModeV1::SharedData.rights(),
                    mac: u64::from(first) + index as u64 + 1,
                },
                namespace: NamespaceId::new(ns),
                domain: CapabilityDomain::NET,
            })
            .collect()
    }

    fn shape() -> Shape {
        Shape {
            domain: CapabilityDomain::NET,
            rights: abi::syscall::UnmappedRamModeV1::SharedData.rights(),
            pages: 4,
            peer_pages: 12,
            peer_offset: 4,
        }
    }

    #[test]
    fn notification_publication_does_not_change_the_exact_ram_subset() {
        let peer = pages(100, 12, 1);
        let mut holder = pages(104, 4, 2);
        let mut event = holder[0];
        event.cap.res_id = abi::capability::EVENT_TX_RESOURCE_TYPE_V1 as u32 * (1 << 28) + 3;
        holder.push(event);
        assert_eq!(
            exact_subset(&holder, &peer, shape(), |cap| {
                assert_eq!(
                    cap.res_id >> 28,
                    0,
                    "only RAM is authenticated by this mechanism"
                );
                true
            }),
            Ok((104, NamespaceId::new(2)))
        );
        let mut replaced = holder[..4].to_vec();
        replaced[0] = event;
        assert_eq!(
            exact_subset(&replaced, &peer, shape(), |_| true),
            Err(Rejection::Geometry)
        );
        holder.push(pages(108, 1, 2)[0]);
        assert_eq!(
            exact_subset(&holder, &peer, shape(), |_| true),
            Err(Rejection::Geometry)
        );
    }

    #[test]
    fn exact_shared_subset_binds_words_namespace_and_live_identity() {
        let peer = pages(100, 12, 1);
        let holder = pages(104, 4, 2);
        assert_eq!(
            exact_subset(&holder, &peer, shape(), |_| true),
            Ok((104, NamespaceId::new(2)))
        );
        let mut reordered = holder.clone();
        reordered.reverse();
        assert_eq!(
            exact_subset(&reordered, &peer, shape(), |_| true),
            Ok((104, NamespaceId::new(2)))
        );
        assert_eq!(
            exact_subset(&holder, &peer, shape(), |cap| cap.res_id != 105),
            Err(Rejection::Authentication)
        );
        assert_eq!(
            exact_subset(&[], &peer, shape(), |_| true),
            Err(Rejection::Missing)
        );
        assert_eq!(
            exact_subset(&holder[..3], &peer, shape(), |_| true),
            Err(Rejection::Geometry)
        );
        assert_eq!(
            exact_subset(&holder, &peer[..11], shape(), |_| true),
            Err(Rejection::Geometry)
        );
        assert_eq!(
            exact_subset(&pages(100, 4, 2), &peer, shape(), |_| true),
            Err(Rejection::Geometry)
        );
        for field in 0..5 {
            let mut wrong = holder.clone();
            match field {
                0 => wrong[1].cap.mac ^= 1,
                1 => wrong[1].cap.rights |= abi::capability::Rights::T.bits(),
                2 => wrong[1].namespace = NamespaceId::new(3),
                3 => wrong[1].cap = wrong[0].cap,
                _ => wrong[1].domain = CapabilityDomain::GENERIC,
            }
            let rejection = match field {
                0 => Rejection::Authentication,
                1 | 2 => Rejection::Ownership,
                _ => Rejection::Geometry,
            };
            assert_eq!(
                exact_subset(&wrong, &peer, shape(), |_| true),
                Err(rejection),
                "field {field}"
            );
        }
    }
}
