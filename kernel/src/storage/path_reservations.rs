//! Exact leaf reservations and their shared directory pins.
use abi::errno::{EEXIST, ENOSPC, ESTALE};
use alloc::{
    collections::BTreeMap,
    string::{String, ToString},
};

pub(crate) struct PathReservations {
    leaves: BTreeMap<String, u64>,
    ancestors: BTreeMap<String, u32>,
}

fn below(path: &str, ancestor: &str) -> bool {
    path == ancestor
        || path
            .strip_prefix(ancestor)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

pub(crate) fn overlaps(left: &str, right: &str) -> bool {
    below(left, right) || below(right, left)
}

impl PathReservations {
    pub(crate) const fn new() -> Self {
        Self {
            leaves: BTreeMap::new(),
            ancestors: BTreeMap::new(),
        }
    }

    pub(crate) fn generation(&self, leaf: &str) -> Option<u64> {
        self.leaves.get(leaf).copied()
    }

    pub(crate) fn blocks_lookup(&self, identities: &[&str]) -> bool {
        identities
            .iter()
            .any(|path| self.leaves.keys().any(|leaf| below(path, leaf)))
    }

    pub(crate) fn blocks_mutation(&self, identities: &[&str]) -> bool {
        identities
            .iter()
            .any(|path| self.ancestors.contains_key(*path))
            || self.blocks_lookup(identities)
    }

    /// The caller holds its namespace lock and has checked the named
    /// directory identities through the same snapshot.
    pub(crate) fn reserve(
        &mut self,
        leaf: &str,
        generation: u64,
        parents: &[String],
    ) -> Result<(), isize> {
        if generation == 0
            || self.blocks_mutation(&[leaf])
            || self.leaves.keys().any(|existing| overlaps(leaf, existing))
            || parents
                .iter()
                .any(|parent| self.leaves.contains_key(parent))
        {
            return Err(EEXIST);
        }
        if parents
            .iter()
            .any(|parent| self.ancestors.get(parent) == Some(&u32::MAX))
        {
            return Err(ENOSPC);
        }
        self.leaves.insert(leaf.to_string(), generation);
        for parent in parents {
            *self.ancestors.entry(parent.clone()).or_insert(0) += 1;
        }
        Ok(())
    }

    pub(crate) fn remove(
        &mut self,
        leaf: &str,
        generation: u64,
        parents: &[String],
    ) -> Result<(), isize> {
        if self.generation(leaf) != Some(generation)
            || parents
                .iter()
                .any(|parent| self.ancestors.get(parent).copied().unwrap_or(0) == 0)
        {
            return Err(ESTALE);
        }
        self.leaves.remove(leaf);
        for parent in parents {
            let count = self
                .ancestors
                .get_mut(parent)
                .expect("admitted ancestor pin");
            *count -= 1;
            if *count == 0 {
                self.ancestors.remove(parent);
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn leaves(&self) -> &BTreeMap<String, u64> {
        &self.leaves
    }

    #[cfg(test)]
    pub(crate) fn force_leaf(&mut self, path: String, generation: u64) {
        self.leaves.insert(path, generation);
    }

    #[cfg(test)]
    pub(crate) fn forget_test_leaf(&mut self, path: &str) {
        self.leaves.remove(path);
    }

    #[cfg(test)]
    pub(crate) fn clear_test_pins(&mut self) {
        self.ancestors.clear();
    }

    #[cfg(test)]
    pub(crate) fn ancestors(&self) -> &BTreeMap<String, u32> {
        &self.ancestors
    }
}
