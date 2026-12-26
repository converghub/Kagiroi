//! 選んだ二つの世代を一度だけ読み、配置とゲストに渡す記録に同じデータを使う。
use super::{
    ComposeOptions, Content, Omissions, PLACEMENT, PREFIX_ROOT, PackageInfo, Plan, Planned,
    PrefixPlacement, STORE_MIRROR,
};
use crate::store::Store;
use anyhow::Result;
use kagiroi_pkg_format::overlay::Overlay;
use kagiroi_pkg_format::toml_subset::Writer;
use kagiroi_pkg_format::{
    Generation, GenerationPointer, Layout, Manifest, Profile, Tree, TreeEntryKind,
};
use std::{collections::BTreeSet, fs};

pub(super) struct Packages {
    pub(super) system: GenerationPointer,
    pub(super) user: GenerationPointer,
    pub(super) merged: Overlay,
    pub(super) prefix_packages: Vec<(Manifest, Tree)>,
    pub(super) infos: Vec<PackageInfo>,
    mirror: Vec<(String, Vec<u8>)>,
}

impl Packages {
    pub(super) fn load(store: &Store, options: &ComposeOptions) -> Result<Self> {
        let (system, system_id) =
            store.export_generation(Profile::System, options.system_generation)?;
        let (user, user_id) = store.export_generation(Profile::User, options.user_generation)?;
        let mut fhs = Vec::new();
        let mut infos: Vec<PackageInfo> = Vec::new();
        let mut prefix_packages: Vec<(Manifest, Tree)> = Vec::new();
        let mut mirror: Vec<(String, Vec<u8>)> = Vec::new();
        let mut mirrored_trees = BTreeSet::new();
        mirror.push((
            format!("{STORE_MIRROR}/store.toml"),
            fs::read(store.root().join("store.toml"))?,
        ));
        let selected = |generation: &Generation, id| GenerationPointer {
            profile: generation.profile,
            number: generation.number,
            id,
        };
        let system_pointer = selected(&system, system_id);
        let user_pointer = selected(&user, user_id);
        for (generation, pointer) in [(&system, system_pointer), (&user, user_pointer)] {
            let profile = generation.profile.as_str();
            mirror.push((
                format!("{STORE_MIRROR}/profiles/{profile}/current"),
                pointer.to_canonical().into_bytes(),
            ));
            mirror.push((
                format!(
                    "{STORE_MIRROR}/profiles/{profile}/generations/{}.toml",
                    generation.number
                ),
                generation.to_canonical().into_bytes(),
            ));
            let records = store.package_records(generation)?;
            for (package, record) in generation.packages.iter().zip(records) {
                let manifest = record.manifest;
                let tree_digest = manifest.tree.expect("canonical");
                let tree = store.load_tree(&tree_digest)?;
                let dir = format!("{STORE_MIRROR}/packages/{}", package.id.to_store_name());
                mirror.push((format!("{dir}/manifest.toml"), record.bytes));
                if let Some(signature) = record.signature {
                    mirror.push((format!("{dir}/signature.toml"), signature));
                }
                // 別名のパッケージでも木の ID が同じなら、索引の置き場所は一つ。
                if mirrored_trees.insert(tree_digest) {
                    mirror.push((
                        format!("{STORE_MIRROR}/trees/{}", tree_digest.to_store_name()),
                        tree.encode(),
                    ));
                }
                let stats = tree.stats();
                infos.push(PackageInfo {
                    name: manifest.name.clone(),
                    id: package.id,
                    layout: manifest.layout,
                    tree: tree_digest,
                    files: stats.files,
                    file_bytes: stats.file_bytes,
                    placement: match (manifest.layout, options.prefix) {
                        (Layout::Prefix, PrefixPlacement::StoreDisk) => "store-disk",
                        _ => "rootfs",
                    },
                });
                if manifest.layout == Layout::Prefix {
                    prefix_packages.push((manifest, tree));
                } else {
                    fhs.push((manifest, tree));
                }
            }
        }

        infos.sort_by(|a, b| b.file_bytes.cmp(&a.file_bytes).then(a.name.cmp(&b.name)));
        Ok(Self {
            system: system_pointer,
            user: user_pointer,
            merged: Store::overlay_packages(&fhs)?,
            prefix_packages,
            infos,
            mirror,
        })
    }

    pub(super) fn place(
        &mut self,
        plan: &mut Plan,
        prefix: PrefixPlacement,
        omissions: &Omissions,
    ) -> Result<()> {
        let mut placement = self.placement(prefix);
        place_prefix(
            plan,
            &self.prefix_packages,
            prefix,
            omissions,
            &mut placement,
        )?;
        self.mirror
            .push((PLACEMENT.into(), placement.finish().into_bytes()));
        for (path, bytes) in self.mirror.drain(..) {
            plan.put_bytes(path, bytes, "store")?;
        }
        Ok(())
    }

    fn placement(&self, prefix: PrefixPlacement) -> Writer {
        let Self {
            system,
            user,
            infos,
            ..
        } = self;
        let mut placement = Writer::new();
        placement.str("format", "kagiroi-pkg-placement-v1");
        placement.str("prefix_root", &format!("/{PREFIX_ROOT}"));
        placement.str("prefix_placement", prefix.as_str());
        placement.u64("system_generation", system.number);
        placement.str("system_generation_id", &system.id.to_text());
        placement.u64("user_generation", user.number);
        placement.str("user_generation_id", &user.id.to_text());
        let mut by_name: Vec<&PackageInfo> = infos.iter().collect();
        by_name.sort_by(|a, b| a.name.cmp(&b.name));
        for info in by_name {
            let path = match info.layout {
                Layout::Prefix => format!("/{PREFIX_ROOT}/{}", info.name),
                Layout::Fhs => "/".to_string(),
            };
            placement.array_table("package");
            placement.str("name", &info.name);
            placement.str("id", &info.id.to_text());
            placement.str("layout", info.layout.as_str());
            placement.str("placement", info.placement);
            placement.str("path", &path);
            placement.str("tree", &info.tree.to_text());
            placement.u64("files", info.files);
            placement.u64("file_bytes", info.file_bytes);
        }
        placement
    }
}

fn place_prefix(
    plan: &mut Plan,
    prefix_packages: &[(Manifest, Tree)],
    placement: PrefixPlacement,
    omissions: &Omissions,
    writer: &mut Writer,
) -> Result<()> {
    // prefix のパッケージ。rootfs に置くなら、コマンドは usr/local/bin に通常のファイルで置く。
    // 置き場のディスクに残すなら、usr/local/bin からパッケージの入口へのリンクだけを置く。
    let in_rootfs = placement == PrefixPlacement::Rootfs;
    if !in_rootfs {
        plan.put_dirs_for(&format!("{PREFIX_ROOT}/x"), "store-disk")?;
        plan.put(PREFIX_ROOT.to_string(), Planned::Dir(None), "store-disk")?;
    }
    for (manifest, tree) in prefix_packages {
        let root = format!("{PREFIX_ROOT}/{}", manifest.name);
        if in_rootfs {
            plan.put_tree(&root, tree, manifest)?;
        }
        for entry in &manifest.entries {
            let Some(command) = &entry.command else {
                continue;
            };
            let file = tree.resolve_file(&entry.path)?;
            let TreeEntryKind::File { size, sha256, .. } = &file.kind else {
                unreachable!("resolve_file returns a file");
            };
            let bin = format!("usr/local/bin/{command}");
            let target = format!("/{root}/{}", file.path);
            plan.put_dirs_for(&bin, &manifest.name)?;
            if in_rootfs {
                plan.put(
                    bin.clone(),
                    Planned::File {
                        mode: manifest.file_mode(&file.path, true),
                        size: *size,
                        content: Content::Object(*sha256),
                    },
                    &manifest.name,
                )?;
                // 除外されたコマンドをリンク先にしない。別名のコマンドも
                // 残らない場合は、パッケージ側に元の通常ファイルが残る。
                if !omissions.contains(&bin) {
                    plan.entries.insert(
                        format!("{root}/{}", file.path),
                        Planned::Symlink(format!("/{bin}")),
                    );
                }
            } else {
                plan.put(
                    bin.clone(),
                    Planned::StoreCommand(target.clone()),
                    &manifest.name,
                )?;
            }
            if omissions.contains(&bin) {
                continue;
            }
            writer.array_table("command");
            writer.str("command", command);
            writer.str("package", &manifest.name);
            writer.str("bin", &format!("/{bin}"));
            writer.str("target", &target);
            plan.commands.push((command.clone(), format!("/{bin}")));
            if let Some(app) = &entry.app {
                let path = format!(
                    "usr/share/applications/kagiroi-pkg-{}-{command}.desktop",
                    manifest.name
                );
                let text = format!(
                    "[Desktop Entry]\nType=Application\nName={app}\nExec=/{bin}\nTerminal=false\n"
                );
                plan.put_bytes(path.clone(), text.into_bytes(), &manifest.name)?;
                plan.desktop.push(path);
            }
        }
    }

    Ok(())
}
