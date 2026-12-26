use super::*;

#[test]
fn desktop_disks_carry_the_store_image_after_the_home_extent() {
    use crate::disk::{DESKTOP_DISK_BYTES, create_disk, mount_home};
    use crate::image::{
        ImageAt, ImageReader, build_image, build_image_on_disk, list_image, read_image_path,
        switch_image, update_image, verify_image,
    };
    let fx = Fixture::new();
    let hello1 = fx.pack_hello("1.0", b"one");
    let store_root = fx.path("store");
    Store::init(&store_root, Arch::Aarch64, &[], &[hello1]).unwrap();
    let store = Store::open(&store_root).unwrap();

    // 置き場の無いディスク: xtask と同じ 72 MiB で、/home の範囲を開ける。
    let empty = fx.path("empty.img");
    let created = create_disk(&empty, None, 0).unwrap();
    assert_eq!(created["disk_bytes"], DESKTOP_DISK_BYTES);
    assert_eq!(DESKTOP_DISK_BYTES, 72 << 20);
    mount_home(&empty).unwrap();
    let at = ImageAt::disk(&empty).unwrap();
    assert_eq!(at.base, 72 << 20);
    assert_eq!(code(list_image(&at)), "PKG_IMAGE_READ");
    // 後から像を置ける（ディスクは伸びる）。2 度目は断る。/home はそのまま。
    let home_before = fs::read(&empty).unwrap()[..DESKTOP_DISK_BYTES as usize].to_vec();
    let built = build_image_on_disk(&store, &empty).unwrap();
    assert_eq!(built["base"], 72u64 << 20);
    assert_eq!(
        fs::metadata(&empty).unwrap().len(),
        (72u64 << 20) + built["image_bytes"].as_u64().unwrap()
    );
    assert_eq!(
        &fs::read(&empty).unwrap()[..DESKTOP_DISK_BYTES as usize],
        &home_before[..]
    );
    assert_eq!(
        code(build_image_on_disk(&store, &empty)),
        "PKG_TOOL_DISK_REGION"
    );
    // 範囲の中の像は、像のファイルとバイト単位で同じ。
    let file = fx.path("store.img");
    build_image(&store, &file).unwrap();
    assert_eq!(
        &fs::read(&empty).unwrap()[(72 << 20)..],
        &fs::read(&file).unwrap()[..]
    );

    // 中身が 1 バイト壊れていたら、確かめで分かる。
    let mut reader = ImageReader::open(&ImageAt::file(&file)).unwrap();
    let hello_id = reader.current(Profile::User).unwrap().packages[0].id;
    let tree_digest = reader.manifest(&hello_id).unwrap().tree.unwrap();
    let tree = reader.tree(&tree_digest).unwrap();
    let TreeEntryKind::File { sha256, .. } = tree.get("bin/hello").unwrap().kind else {
        panic!("file");
    };
    let offset = reader.index.object(&sha256).unwrap().offset as usize;
    drop(reader);
    let mut damaged = fs::read(&file).unwrap();
    damaged[offset] ^= 1;
    fs::write(fx.path("damaged.img"), &damaged).unwrap();
    assert_eq!(
        code(verify_image(
            &ImageAt::file(&fx.path("damaged.img")),
            TRUSTED_KEYS
        )),
        "PKG_DIGEST_MISMATCH"
    );
    assert_eq!(
        code(read_image_path(
            &ImageAt::file(&fx.path("damaged.img")),
            "/opt/kagiroi/pkg/hello/bin/hello",
            &fx.path("bad.out")
        )),
        "PKG_DIGEST_MISMATCH"
    );
    assert!(!fx.path("bad.out").exists());

    // 作るときに置き場を置く。
    let disk = fx.path("disk.img");
    let created = create_disk(&disk, Some(&store), 0).unwrap();
    assert_eq!(created["store_image"]["image"], disk.display().to_string());
    let at = ImageAt::disk(&disk).unwrap();
    assert_eq!(verify_image(&at, TRUSTED_KEYS).unwrap()["status"], "ok");
    let read = read_image_path(&at, "/opt/kagiroi/pkg/hello/bin/hi", &fx.path("hi.out")).unwrap();
    assert_eq!(read["disk"], true);
    assert_eq!(fs::read(fx.path("hi.out")).unwrap(), elf_aarch64(b"one"));

    assert_eq!(
        fs::metadata(fx.path("hi.out"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o755
    );

    // 書き足し、切り替えもディスクの中で。/home の範囲は変わらない。
    let home = fs::read(&disk).unwrap()[..DESKTOP_DISK_BYTES as usize].to_vec();
    let hello2 = fx.pack_hello("2.0", b"two");
    store.commit(Profile::User, &[hello2], &[]).unwrap();
    let updated = update_image(&store, &at).unwrap();
    assert_eq!(updated["current"]["user"]["number"], 2);
    read_image_path(&at, "/opt/kagiroi/pkg/hello/bin/hello", &fx.path("h2.out")).unwrap();
    assert_eq!(fs::read(fx.path("h2.out")).unwrap(), elf_aarch64(b"two"));
    switch_image(&at, Profile::User, 1).unwrap();
    assert_eq!(ImageReader::open(&at).unwrap().superblock.user.number, 1);
    assert_eq!(
        &fs::read(&disk).unwrap()[..DESKTOP_DISK_BYTES as usize],
        &home[..]
    );
    mount_home(&disk).unwrap();
    verify_image(&at, TRUSTED_KEYS).unwrap();

    // 置くだけ（stage）: 枠は変わらず、前の使っている範囲の直後に次の枠の提案が置かれる。
    let before = ImageReader::open(&at).unwrap();
    let hello3 = fx.pack_hello("3.0", b"three");
    store.commit(Profile::User, &[hello3], &[]).unwrap();
    // 動いているデスクトップのディスクは伸びない。入りきらなければ何も置かない。
    let full = fs::read(&disk).unwrap();
    assert_eq!(
        code(crate::image::stage_image(&store, &at)),
        "PKG_TOOL_DISK_FULL"
    );
    assert_eq!(fs::read(&disk).unwrap(), full);
    fs::OpenOptions::new()
        .write(true)
        .open(&disk)
        .unwrap()
        .set_len(full.len() as u64 + (1 << 20))
        .unwrap();
    let staged = crate::image::stage_image(&store, &at).unwrap();
    assert_eq!(staged["state"], "staged");
    let after = ImageReader::open(&at).unwrap();
    assert_eq!(after.superblock, before.superblock);
    let bytes = fs::read(&disk).unwrap();
    let at_proposal = (at.base + before.superblock.used_blocks * 4096) as usize;
    assert_eq!(staged["staged_at"], before.superblock.used_blocks * 4096);
    let proposal = &bytes[at_proposal..at_proposal + 4096];
    let next =
        kagiroi_pkg_format::image_read::check_slot_update(&before.superblock, proposal).unwrap();
    assert_eq!(next.user.number, 3);
    // 入らなかった提案は一覧に出て、取り下げられる。取り下げたあとに同じものを置き直せる。
    assert_eq!(crate::image::list_image(&at).unwrap()["staged"], true);
    assert_eq!(
        crate::image::withdraw_image(&at).unwrap()["withdrawn"],
        true
    );
    assert_eq!(crate::image::list_image(&at).unwrap()["staged"], false);
    crate::image::stage_image(&store, &at).unwrap();
    assert_eq!(fs::read(&disk).unwrap(), bytes);
    // ゲストの pkg add がすること: 提案を今使っていない枠に書く。
    let mut written = bytes.clone();
    let slot = (at.base + (1 - before.slot) as u64 * 4096) as usize;
    written[slot..slot + 4096].copy_from_slice(proposal);
    fs::write(&disk, &written).unwrap();
    read_image_path(&at, "/opt/kagiroi/pkg/hello/bin/hello", &fx.path("h3.out")).unwrap();
    assert_eq!(fs::read(fx.path("h3.out")).unwrap(), elf_aarch64(b"three"));
    verify_image(&at, TRUSTED_KEYS).unwrap();

    // /home の見出しの無いファイルには範囲が無い。
    assert_eq!(code(ImageAt::disk(&file)), "PKG_TOOL_DISK_REGION");
    assert_eq!(code(create_disk(&disk, None, 0)), "PKG_TOOL_OUTPUT_EXISTS");
}

#[test]
fn an_update_that_was_taken_back_leaves_nothing_behind_and_a_note_moves_with_the_disk() {
    use crate::disk::create_disk;
    use crate::image::{ImageAt, ImageReader, follow_image, note_image, stage_image, update_image};
    use kagiroi_pkg_format::host_note::{HostNote, HostWork, place};
    use kagiroi_pkg_format::image_read::check_slot_update;
    let fx = Fixture::new();
    let store_root = fx.path("store");
    let hello = fx.pack_hello("1.0", b"one");
    let user = std::slice::from_ref(&hello);
    Store::init(&store_root, Arch::Aarch64, &[], user).unwrap();
    let store = Store::open(&store_root).unwrap();
    let disk = fx.path("disk.img");
    create_disk(&disk, Some(&store), 1 << 20).unwrap();
    let at = ImageAt::disk(&disk).unwrap();
    let count = |dir: &str| fs::read_dir(store_root.join(dir)).unwrap().count();
    let before = [count("packages"), count("trees"), count("objects")];

    let note = HostNote {
        work: HostWork::Making,
        package: "kagiroi-desktop".into(),
        text: "src/lib.rs".into(),
        beat: 1,
        usual_secs: 0,
    };
    let told = |staged: bool| {
        let current = ImageReader::open(&at).unwrap().superblock;
        let bytes = fs::read(&disk).unwrap();
        let block = |offset: u64| {
            let start = (at.base + offset) as usize;
            bytes[start..start + 4096].to_vec()
        };
        let next = check_slot_update(&current, &block(current.used_blocks * 4096)).ok();
        assert_eq!(next.is_some(), staged);
        HostNote::decode(&block(place(&current, next.as_ref())))
    };
    assert_eq!(note_image(&at, Some(&note)).unwrap()["told"], true);
    assert_eq!(told(false), Some(note.clone()));

    // 届けて、取り下げて、別の中身を届ける。置き場には、最後の提案だけが増える。
    for (version, body) in [("2.0", b"two".as_slice()), ("2.1", b"two and more")] {
        crate::image::withdraw_image(&at).unwrap();
        follow_image(&store, &at).unwrap();
        assert_eq!(
            [count("packages"), count("trees"), count("objects")],
            before
        );
        store
            .commit(Profile::User, &[fx.pack_hello(version, body)], &[])
            .unwrap();
        assert_eq!(store.current(Profile::User).unwrap().0.number, 2);
        stage_image(&store, &at).unwrap();
        assert_eq!(told(true), None);
        note_image(&at, Some(&note)).unwrap();
        assert_eq!(told(true), Some(note.clone()));
    }
    note_image(&at, None).unwrap();
    assert_eq!(told(true), None);
    store.verify().unwrap();

    // 入った更新は残り、戻した先が置き場の今になる。
    update_image(&store, &at).unwrap();
    crate::image::switch_image(&at, Profile::User, 1).unwrap();
    let followed = follow_image(&store, &at).unwrap();
    assert_eq!(followed["dropped_generations"], 0);
    assert_eq!(store.current(Profile::User).unwrap().0.number, 1);
    assert_eq!(store.generation_numbers(Profile::User).unwrap(), [1, 2]);
    store.verify().unwrap();

    // 像の中身が空でも別のアーキテクチャとは同期しない。整理の要否を決める前にも断る。
    let other = fx.path("x86");
    Store::init(&other, Arch::X86_64, &[], &[]).unwrap();
    let other = Store::open(&other).unwrap();
    let empty = fx.path("empty.img");
    crate::image::build_image(&other, &empty).unwrap();
    assert_eq!(
        code(follow_image(&store, &ImageAt::file(&empty))),
        "PKG_TOOL_ARCH_MISMATCH"
    );
    assert_eq!(
        code(crate::image::tidy_image(&other, &disk, 1)),
        "PKG_TOOL_ARCH_MISMATCH"
    );
    assert_eq!(store.generation_numbers(Profile::User).unwrap(), [1, 2]);

    // 第1世代は差し替えられるが第2世代の中身がない。元の現用世代を壊さずに断る。
    let local = fx.path("local");
    Store::init(&local, Arch::Aarch64, &[], &[]).unwrap();
    let local = Store::open(&local).unwrap();
    local.import(&hello).unwrap();
    let saved = local.current(Profile::User).unwrap();
    assert_eq!(
        code(follow_image(&local, &at)),
        "PKG_GENERATION_UNKNOWN_PACKAGE"
    );
    assert_eq!(local.current(Profile::User).unwrap(), saved);

    // 現用の ID 自体は像にあるが、指した番号の記録とは違う。
    use std::os::unix::fs::FileExt;
    let reader = ImageReader::open(&at).unwrap();
    let mut bad = reader.superblock;
    bad.user.number = 2;
    let offset = at.base + reader.slot as u64 * 4096;
    let file = fs::OpenOptions::new().write(true).open(&disk).unwrap();
    file.write_all_at(&bad.encode().unwrap(), offset).unwrap();
    assert_eq!(code(follow_image(&store, &at)), "PKG_DIGEST_MISMATCH");
    assert_eq!(store.current(Profile::User).unwrap().0.number, 1);
}

/// What the desktop does with a choice from the shelf, by the rules its
/// storage server holds every write to.
fn choose(disk: &Path, change: &kagiroi_pkg_format::compose::Change) -> anyhow::Result<()> {
    use crate::image::{HOST_LIMITS, ImageAt};
    use kagiroi_pkg_format::compose::{Waiting, plan};
    use kagiroi_pkg_format::image_read::{
        ImageReader, ImageWrite, check_index_update_streaming, check_slot_update, classify_write,
    };
    struct Region(Vec<u8>);
    impl kagiroi_pkg_format::image_read::ReadAt for &mut Region {
        fn read_exact_at(
            &mut self,
            offset: u64,
            out: &mut [u8],
        ) -> Result<(), kagiroi_pkg_format::image_read::ImageReadError> {
            out.copy_from_slice(&self.0[offset as usize..][..out.len()]);
            Ok(())
        }
        fn len(&self) -> u64 {
            self.0.len() as u64
        }
    }
    let base = ImageAt::disk(disk)?.base as usize;
    let mut region = Region(fs::read(disk)?.split_off(base));
    let mut reader = ImageReader::open(&mut region, HOST_LIMITS)?;
    let (slot, current, index) = (reader.slot(), *reader.superblock(), reader.index().clone());
    let now = reader.current(Profile::User)?;
    let next = &region.0[current.used_blocks as usize * 4096..][..4096];
    let waiting = match check_slot_update(&current, next) {
        Ok(next) => {
            let mut then = ImageReader::open_with(&mut region, HOST_LIMITS, 1 - slot, next)?;
            Some(Waiting {
                superblock: next,
                index: then.index().clone(),
                system: then.current(Profile::System)?,
                user: then.current(Profile::User)?,
            })
        }
        Err(_) => None,
    };
    let done = plan(slot, &current, &index, &now, change, waiting.as_ref())?;
    for (offset, bytes) in &done.appends {
        let kind = classify_write(slot, &current, *offset, bytes.len() as u64)?;
        assert_eq!(kind, ImageWrite::Append);
        region.0[*offset as usize..][..bytes.len()].copy_from_slice(bytes);
    }
    let next = check_slot_update(&current, &done.slot_bytes)?;
    check_index_update_streaming(&mut &mut region, &current, &next)?;
    region.0[done.slot * 4096..][..4096].copy_from_slice(&done.slot_bytes);
    let mut whole = fs::read(disk)?;
    whole[base..].copy_from_slice(&region.0);
    fs::write(disk, whole)?;
    Ok(())
}

#[test]
fn a_running_desktop_takes_from_the_shelf_while_an_update_waits() {
    use crate::disk::create_disk;
    use crate::image::{ImageAt, ImageReader, follow_image, list_image, stage_image, update_image};
    use kagiroi_pkg_format::compose::Change;
    use kagiroi_pkg_format::image_read::check_slot_update;
    let fx = Fixture::new();
    let store_root = fx.path("store");
    let hello = fx.pack_hello("1.0", b"one");
    Store::init(&store_root, Arch::Aarch64, &[], &[hello]).unwrap();
    let store = Store::open(&store_root).unwrap();
    assert!(store.shelf().unwrap().is_none());
    let tool = fx.pack_tool();
    let between = fx.pack_hello("1.5", b"between");
    assert_eq!(store.shelve(&[tool.clone()]).unwrap()["changed"], true);
    let both = [tool, between];
    assert_eq!(store.shelve(&both).unwrap()["changed"], true);
    assert_eq!(store.shelve(&both).unwrap()["changed"], false);
    store.verify().unwrap();
    let disk = fx.path("disk.img");
    create_disk(&disk, Some(&store), 1 << 20).unwrap();
    let at = ImageAt::disk(&disk).unwrap();

    // What a profile holds, and what it would after the update that waits.
    let holds = |staged: bool| {
        let mut reader = ImageReader::open(&at).unwrap();
        let current = reader.superblock;
        if staged {
            let mut block = vec![0; 4096];
            let end = current.used_blocks * 4096;
            reader.read_raw(end, &mut block).unwrap();
            let next = check_slot_update(&current, &block).ok()?;
            // As the desktop takes it in.
            let mut bytes = fs::read(&disk).unwrap();
            let slot = at.base as usize + (1 - reader.slot) * 4096;
            bytes[slot..slot + 4096].copy_from_slice(&next.encode().unwrap());
            let then = fx.path("then.img");
            fs::write(&then, bytes).unwrap();
            reader = ImageReader::open(&ImageAt::disk(&then).unwrap()).unwrap();
            assert_eq!(reader.superblock.sequence, current.sequence + 1);
            crate::image::verify_image(&ImageAt::disk(&then).unwrap(), TRUSTED_KEYS).unwrap();
        }
        let now = reader.current(Profile::User).unwrap();
        let packages = now.packages.iter();
        let words = packages.map(|p| format!("{} {}", p.name, p.version));
        Some(words.collect::<Vec<_>>().join(", "))
    };
    let says = |text: &str| Some(text.to_string());
    let (shelf, _) = store.shelf().unwrap().unwrap();
    let of = |name: &str| shelf.packages.iter().find(|p| p.name == name).unwrap();
    let put = Change::Put(of("tool").clone());
    let take = |name: &str| Change::Take(name.into());

    choose(&disk, &put).unwrap();
    assert_eq!(holds(false), says("hello 1.0, tool 1.0"));
    assert_eq!(holds(true), None);
    assert!(choose(&disk, &put).is_err());
    choose(&disk, &take("tool")).unwrap();
    assert_eq!(holds(false), says("hello 1.0"));

    // The host takes over what the desktop did, and its update waits.
    follow_image(&store, &at).unwrap();
    assert_eq!(store.generation_numbers(Profile::User).unwrap(), [1, 2, 3]);
    store
        .commit(Profile::User, &[fx.pack_hello("2.0", b"two")], &[])
        .unwrap();
    stage_image(&store, &at).unwrap();
    assert_eq!(holds(true), says("hello 2.0"));

    // The choice goes in, and the update still waits, now on top of it.
    choose(&disk, &put).unwrap();
    assert_eq!(holds(false), says("hello 1.0, tool 1.0"));
    assert_eq!(holds(true), says("hello 2.0, tool 1.0"));
    // So it does after another one, until nothing is left of it.
    choose(&disk, &take("tool")).unwrap();
    assert_eq!(holds(false), says("hello 1.0"));
    assert_eq!(holds(true), says("hello 2.0"));
    // The version it brings of what was chosen waits for its own word.
    choose(&disk, &Change::Put(of("hello").clone())).unwrap();
    assert_eq!(holds(false), says("hello 1.5"));
    assert_eq!(holds(true), says("hello 2.0"));
    choose(&disk, &take("hello")).unwrap();
    assert_eq!(holds(false), says(""));
    assert_eq!(holds(true), None);
    let listed = list_image(&at).unwrap();
    let list = listed["generation_list"].as_array().unwrap();
    let shelves = list.iter().filter(|one| one["profile"] == "shelf");
    assert_eq!(
        shelves.map(|one| &one["current"]).collect::<Vec<_>>(),
        [false, true]
    );

    // The host's own record of the update made way for what the disk has.
    follow_image(&store, &at).unwrap();
    store.verify().unwrap();
    assert_eq!(store.current(Profile::User).unwrap().0.packages, []);
    store
        .commit(Profile::User, &[fx.pack_hello("3.0", b"three")], &[])
        .unwrap();
    update_image(&store, &at).unwrap();
    assert_eq!(holds(false), says("hello 3.0"));
    crate::image::verify_image(&at, TRUSTED_KEYS).unwrap();
}

#[test]
fn old_generations_go_and_all_else_on_the_disk_stays() {
    use crate::disk::create_disk;
    use crate::image::{ImageAt, ImageReader, stage_image, switch_image, tidy_image, update_image};
    use kagiroi_pkg_format::rollback::{RollbackRecord, plan};
    use kagiroi_pkg_format::trial_note::{self, TrialNote, TrialState};
    let fx = Fixture::new();
    let store_root = fx.path("store");
    let version = |number: u64| format!("{number}.0");
    let body = |number: u64| vec![number as u8; 40_000];
    let first = fx.pack_hello(&version(1), &body(1));
    Store::init(&store_root, Arch::Aarch64, &[], &[first]).unwrap();
    let store = Store::open(&store_root).unwrap();
    let disk = fx.path("disk.img");
    create_disk(&disk, Some(&store), 5 << 20).unwrap();
    let at = ImageAt::disk(&disk).unwrap();
    for number in 2..=7 {
        let next = fx.pack_hello(&version(number), &body(number));
        store.commit(Profile::User, &[next], &[]).unwrap();
        update_image(&store, &at).unwrap();
    }
    let put = |offset: u64, bytes: &[u8]| {
        use std::os::unix::fs::FileExt;
        let file = fs::OpenOptions::new().write(true).open(&disk).unwrap();
        file.write_all_at(bytes, offset).unwrap();
    };
    // What the guest wrote: two versions fell back, one is on trial, and /home.
    for number in [4, 6] {
        let mut reader = ImageReader::open(&at).unwrap();
        let package = reader.generation(Profile::User, number).unwrap().packages[0].id;
        let record = RollbackRecord {
            profile: Profile::User,
            package,
            name: "hello".into(),
            version: version(number),
            back_to: version(number - 1),
            from_generation: number,
            to_generation: None,
            reason: "no_health".into(),
            by: "kagiroi-live-swap".into(),
            session: "s".into(),
            seq: number,
            at_unix_ms: None,
            sequence: reader.superblock.sequence + 1,
        };
        let now = reader.superblock;
        let write = plan(
            reader.slot,
            &now,
            &reader.index,
            &record,
            None,
            now.used_blocks,
        );
        let write = write.unwrap();
        for (offset, bytes) in &write.appends {
            put(at.base + offset, bytes);
        }
        put(at.base + write.slot as u64 * 4096, &write.slot_bytes);
    }
    switch_image(&at, Profile::User, 3).unwrap();
    put(at.base - 100, b"a file in /home");
    let used = |at: &ImageAt| ImageReader::open(at).unwrap().superblock.used_blocks * 4096;
    let note = |used: u64| at.base + trial_note::places(used, 1).last().unwrap();
    let told = TrialNote {
        id: Sha256Digest::of(b"a desktop"),
        generation: 3,
        state: TrialState::Refused,
        why: "形が違う".into(),
    };
    let block = told.encode();
    put(note(used(&at)), &block);
    let before = (fs::read(&disk).unwrap(), used(&at));

    // Not worth the writing yet.
    let tidied = tidy_image(&store, &disk, 4).unwrap();
    assert_eq!(tidied["dropped_generations"], 0);
    assert!(fs::read(&disk).unwrap() == before.0);

    let tidied = tidy_image(&store, &disk, 2).unwrap();
    assert_eq!(tidied["dropped_generations"], 3);
    let mut reader = ImageReader::open(&at).unwrap();
    let held = |reader: &ImageReader, profile| -> Vec<u64> {
        let generations = reader.index.generations.iter();
        let own = generations.filter(|held| held.profile == profile);
        own.map(|held| held.number).collect()
    };
    // The newest two, the current one and the one before it.
    assert_eq!(held(&reader, Profile::User), [2, 3, 6, 7]);
    assert_eq!(held(&reader, Profile::System), [1]);
    assert_eq!(reader.superblock.user.number, 3);
    let fell: Vec<String> = reader
        .rollbacks()
        .unwrap()
        .into_iter()
        .map(|r| r.version)
        .collect();
    assert_eq!(fell, [version(6)]);
    assert!(used(&at) < before.1);
    assert_eq!(tidied["freed_bytes"], before.1 - used(&at));
    let after = fs::read(&disk).unwrap();
    assert!(after[..at.base as usize] == before.0[..at.base as usize]);
    assert_eq!(after.len(), before.0.len());
    let place = note(used(&at)) as usize;
    assert_eq!(after[place..place + 4096], block);
    let trials = &crate::image::list_image(&at).unwrap()["trials"];
    assert_eq!(trials.as_array().unwrap().len(), 1);
    assert_eq!(trials[0]["id"], told.id.to_text());
    assert_eq!(trials[0]["state"], "refused");
    assert_eq!(trials[0]["why"], told.why);
    crate::image::verify_image(&at, TRUSTED_KEYS).unwrap();
    store.verify().unwrap();
    assert_eq!(
        store.generation_numbers(Profile::User).unwrap(),
        [2, 3, 6, 7]
    );
    // Both branches end at an explicitly recorded compaction, not at just any missing file.
    store.switch(Profile::User, 6).unwrap();
    store.switch(Profile::User, 3).unwrap();
    switch_image(&at, Profile::User, 6).unwrap();
    switch_image(&at, Profile::User, 3).unwrap();
    let links = store_root.join("profiles/compacted");
    let valid = fs::read(&links).unwrap();
    fs::write(&links, b"").unwrap();
    assert_eq!(code(store.switch(Profile::User, 6)), "PKG_GENERATION_CHAIN");
    fs::write(&links, valid).unwrap();

    // One that should be there and is not is still damage.
    let lost = store_root.join("profiles/user/generations/6.toml");
    let record = fs::read(&lost).unwrap();
    fs::remove_file(&lost).unwrap();
    assert_eq!(code(store.verify()), "PKG_GENERATION_CHAIN");
    fs::write(&lost, record).unwrap();

    // It goes on from there, with numbers nothing had before.
    let next = fx.pack_hello("8.0", &body(8));
    store.commit(Profile::User, &[next], &[]).unwrap();
    assert_eq!(store.current(Profile::User).unwrap().0.number, 8);
    stage_image(&store, &at).unwrap();
    let left = fs::read_dir(&fx.root).unwrap();
    let left = left.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    assert!(left.into_iter().all(|name| !name.contains("tidy")));
}
