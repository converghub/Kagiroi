//! 照合の順序は中身、木、説明書き、関門の記録、世代、現在の重ね合わせ。
//! 一つの読み取りロックの中で同じ ID に同じ検査結果を使う。
use super::{LOCK_FILE, PACKAGES, STORE_DIRS, STORE_FILE, Store, TMP, TREES, layout, list_names};
use crate::error::ToolError;
use crate::gate::{GATES, check_subject, read_gate};
use crate::objects::Objects;
use crate::pack::{check_manifest_against_tree, verify_tree_objects};
use anyhow::{Result, bail};
use kagiroi_pkg_format::overlay::{OverlayInput, overlay};
use kagiroi_pkg_format::{
    Generation, Layout, Manifest, Profile, Runtime, Sha256Digest, Signer, Tree,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

type Manifests = BTreeMap<Sha256Digest, Manifest>;
type Trees = BTreeMap<Sha256Digest, Tree>;

fn runtimes_from_image(
    system: &Generation,
    user: &Generation,
    manifests: &Manifests,
) -> BTreeSet<&'static str> {
    // user の世代のパッケージが使うランタイムを、system の今の世代の libos が差し出しているか。
    // libOS はまだイメージに組み込みなので、無くても誤りにしない（記録だけ）。
    let provided: BTreeSet<Runtime> = system
        .packages
        .iter()
        .filter_map(|p| manifests.get(&p.id).and_then(|m| m.provides))
        .collect();
    let mut builtin_runtimes = BTreeSet::new();
    for package in &user.packages {
        let manifest = &manifests[&package.id];
        if !matches!(manifest.runtime, Runtime::Native | Runtime::NoRuntime)
            && !provided.contains(&manifest.runtime)
        {
            builtin_runtimes.insert(manifest.runtime.as_str());
        }
    }

    builtin_runtimes
}

impl Store {
    /// 置き場の検査と像への書き出しで同じ記録を対象にする。
    pub(crate) fn gate_ids(&self) -> Result<BTreeSet<Sha256Digest>> {
        let gates = self.root.join(GATES);
        let mut ids = BTreeSet::new();
        if crate::gate::has_directory(&gates)? {
            for name in list_names(&gates)? {
                let path = gates.join(&name);
                let id = Sha256Digest::parse_store_name(&name)
                    .ok_or_else(|| layout(&path, "関門の記録の名前は sha256-<16 進>"))?;
                if !crate::gate::has_directory(&path)? {
                    bail!(layout(&path, "関門の記録が読み取り中に消えた"));
                }
                if !self
                    .package_dir(&id)
                    .symlink_metadata()
                    .is_ok_and(|meta| meta.is_dir())
                {
                    bail!(layout(&path, "関門の記録が指すパッケージが無い"));
                }
                ids.insert(id);
            }
        }
        Ok(ids)
    }

    /// 同じ profile の履歴を番号順に読む。現在の世代以外は ID だけを残す。
    /// 呼び出し側は読み取り中と、結果を使い終わるまで置き場をロックする。
    pub(crate) fn visit_history(
        &self,
        profile: Profile,
        mut visit: impl FnMut(&Generation, Sha256Digest, bool) -> Result<()>,
    ) -> Result<(Option<Generation>, usize)> {
        let pointer = (profile != Profile::Shelf)
            .then(|| self.read_pointer(profile))
            .transpose()?;
        let mut ids = BTreeMap::new();
        let mut current = None;
        for number in self.generation_numbers(profile)? {
            let (generation, id) = self.read_generation(profile, number)?;
            let compacted = generation
                .previous
                .is_some_and(|link| !ids.contains_key(&link.number))
                && self.compacted(id)?;
            if !compacted {
                generation.check_previous(|_, previous| ids.get(&previous).copied())?;
            }
            visit(&generation, id, compacted)?;
            ids.insert(number, id);
            if let Some(pointer) = &pointer
                && number == pointer.number
            {
                if id != pointer.id {
                    bail!(kagiroi_pkg_format::Error::DigestMismatch {
                        what: "今の世代",
                        expected: pointer.id,
                        actual: id,
                    });
                }
                current = Some(generation);
            }
        }
        if let Some(pointer) = pointer
            && current.is_none()
        {
            bail!(ToolError::UnknownGeneration {
                number: pointer.number,
            });
        }
        Ok((current, ids.len()))
    }

    fn verify_layout(&self) -> Result<usize> {
        for name in list_names(&self.root)? {
            if !STORE_DIRS.contains(&name.as_str())
                && !matches!(name.as_str(), STORE_FILE | LOCK_FILE | GATES)
            {
                bail!(layout(&self.root.join(name), "置き場に知らないものがある"));
            }
        }
        let leftovers = fs::read_dir(self.root.join(TMP))?
            .try_fold(0usize, |count, entry| entry.map(|_| count + 1))?;
        Ok(leftovers)
    }

    fn verify_trees(&self, objects: &Objects, stored_objects: &[Sha256Digest]) -> Result<Trees> {
        let mut trees = Trees::new();
        let mut verified = BTreeSet::new();
        for name in list_names(&self.root.join(TREES))? {
            let path = self.root.join(TREES).join(&name);
            let digest = Sha256Digest::parse_store_name(&name)
                .ok_or_else(|| layout(&path, "木の索引の名前は sha256-<16 進>"))?;
            let tree = self.load_tree(&digest)?;
            verify_tree_objects(&tree, objects, &mut verified)?;
            trees.insert(digest, tree);
        }
        // 途中で止まった取り込みの中身は、まだ木から参照されていなくても照合する。
        for digest in stored_objects {
            if !verified.contains(digest) {
                objects.verify_digest(digest)?;
            }
        }
        Ok(trees)
    }

    fn verify_manifests(
        &self,
        trees: &Trees,
        objects: &Objects,
    ) -> Result<(Manifests, Vec<Signer>)> {
        let mut manifests = Manifests::new();
        let mut signers = Vec::new();
        for name in list_names(&self.root.join(PACKAGES))? {
            let path = self.root.join(PACKAGES).join(&name);
            let id = Sha256Digest::parse_store_name(&name)
                .ok_or_else(|| layout(&path, "パッケージの名前は sha256-<16 進>"))?;
            let record = self.load_manifest_record(&id)?;
            let manifest = record.manifest;
            signers.push(record.signer);
            let tree_digest = manifest.tree.expect("canonical manifest has a tree");
            let tree = trees
                .get(&tree_digest)
                .ok_or_else(|| layout(&path, "説明書きの指す木の索引が無い"))?;
            check_manifest_against_tree(&manifest, tree, objects)?;
            manifests.insert(id, manifest);
        }
        Ok((manifests, signers))
    }

    fn verify_gates(&self, manifests: &Manifests) -> Result<usize> {
        let gates = self.gate_ids()?;
        for id in &gates {
            let path = crate::gate::store_gate_dir(self, id);
            let manifest = manifests
                .get(id)
                .ok_or_else(|| layout(&path, "関門の記録が指すパッケージが無い"))?;
            let (record, _, _) = read_gate(&path)?;
            check_subject(&record, id, &manifest.name)?;
        }
        Ok(gates.len())
    }

    /// 置き場の全部を確かめる。参照されていない中身も含め、一つずつハッシュを計算し直す。
    pub fn verify(&self) -> Result<Value> {
        let _reader = self.read_lock()?;
        let leftovers = self.verify_layout()?;
        let objects = self.objects();
        let stored_objects = objects.list()?;
        let trees = self.verify_trees(&objects, &stored_objects)?;
        let (manifests, signers) = self.verify_manifests(&trees, &objects)?;
        let gates = self.verify_gates(&manifests)?;
        let mut referenced = BTreeSet::new();
        let mut profiles = Vec::new();
        let mut check = |generation: &Generation, _, _| {
            generation.check_manifests(|id| manifests.get(id))?;
            referenced.extend(generation.packages.iter().map(|package| package.id));
            Ok(())
        };
        self.visit_history(Profile::Shelf, &mut check)?;
        let mut verify_profile = |profile| -> Result<Generation> {
            let (current, count) = self.visit_history(profile, &mut check)?;
            let current = current.expect("system and user have current generations");
            profiles.push(json!({
                "profile": profile.as_str(),
                "generations": count,
                "current": current.number,
                "current_packages": current.packages.len(),
            }));
            Ok(current)
        };
        let system = verify_profile(Profile::System)?;
        let user = verify_profile(Profile::User)?;

        // 照合済みの説明書きと木を使う。世代ごとにファイルを読み直さない。
        let inputs: Vec<_> = system
            .packages
            .iter()
            .chain(&user.packages)
            .map(|package| &manifests[&package.id])
            .filter(|manifest| manifest.layout == Layout::Fhs)
            .map(|manifest| OverlayInput {
                manifest,
                tree: &trees[&manifest.tree.expect("verified manifest")],
            })
            .collect();
        let merged = overlay(&inputs)?;
        let builtin_runtimes = runtimes_from_image(&system, &user, &manifests);
        let referenced_trees: BTreeSet<Sha256Digest> = referenced
            .iter()
            .filter_map(|id| manifests[id].tree)
            .collect();
        let referenced_objects: BTreeSet<Sha256Digest> = referenced_trees
            .iter()
            .flat_map(|digest| trees[digest].entries().iter())
            .filter_map(|entry| match &entry.kind {
                kagiroi_pkg_format::TreeEntryKind::File { sha256, .. } => Some(*sha256),
                _ => None,
            })
            .collect();
        let system_kinds = manifests.values().filter(|m| m.kind.is_system()).count();
        Ok(json!({
            "schema": "kagiroi.pkg.store_verify.v1",
            "status": "ok",
            "store": self.root.display().to_string(),
            "arch": self.arch.as_str(),
            "objects": stored_objects.len(),
            "trees": trees.len(),
            "packages": manifests.len(),
            "signed_packages": signers.iter().filter(|s| **s != Signer::None).count(),
            "development_signed_packages": signers.iter().filter(|s| **s == Signer::Development).count(),
            "gate_records": gates,
            "system_kind_packages": system_kinds,
            "profiles": profiles,
            "fhs_root": {
                "packages": merged.packages,
                "setuid": merged.setuid,
            },
            "unreferenced_packages": manifests.len() - referenced.len(),
            "unreferenced_trees": trees.len() - referenced_trees.len(),
            "unreferenced_objects": stored_objects.iter().filter(|id| !referenced_objects.contains(*id)).count(),
            "tmp_leftovers": leftovers,
            "runtimes_from_image": builtin_runtimes.into_iter().collect::<Vec<_>>(),
            "trusted_keys": if super::TRUSTED_KEYS.is_empty() { Vec::new() } else { vec!["pkg-dev-ml-dsa-87-v2"] },
            "role": "diagnostic_fallback",
            "acceptance_eligible": false,
            "release_proof": false,
        }))
    }
}
