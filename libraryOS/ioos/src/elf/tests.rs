#[cfg(test)]
mod tests {
    use super::*;
    extern crate alloc;
    use alloc::vec;
    use alloc::vec::Vec;

    #[test]
    fn elf_mapping_uses_actual_pages_without_overlapping_adjacent_load_segments() {
        // Actual hello-hotload ELF: p_align=64 KiB, text ends before the 4 KiB rodata page.
        let text = elf_segment_mapping(0x400000, 0x10000, 0x2b44).unwrap();
        let rodata = elf_segment_mapping(0x403000, 0x13000, 0xc35).unwrap();
        assert_eq!(
            text.clone().step_by(PAGE_SIZE).collect::<Vec<_>>(),
            vec![0x400000, 0x401000, 0x402000]
        );
        assert_eq!(
            rodata.clone().step_by(PAGE_SIZE).collect::<Vec<_>>(),
            vec![0x403000]
        );
        assert_eq!(text.end, rodata.start);
        assert_eq!(
            elf_segment_mapping(0x410123, 0x20123, 0x1000).unwrap(),
            0x410000..0x412000
        );
        assert!(elf_segment_mapping(0x410123, 0x20124, 1).is_err());
        assert!(elf_segment_mapping(usize::MAX - 4095, 0, 4096).is_err());
        assert!(
            elf_segment_mapping(0x410000, 0x20000, 0)
                .unwrap()
                .is_empty()
        );
    }

    // 最小限のELFヘッダを作成するヘルパー
    pub(super) fn create_minimal_elf() -> Vec<u8> {
        let mut elf = vec![0u8; 1024];

        // ELF マジック
        elf[0..4].copy_from_slice(&[0x7F, b'E', b'L', b'F']);
        elf[EI_CLASS] = ELFCLASS64;
        elf[EI_DATA] = ELFDATA2LSB;
        elf[6] = 1; // EV_CURRENT

        // e_type (ET_EXEC)
        elf[16..18].copy_from_slice(&ET_EXEC.to_le_bytes());

        // e_machine (host test architecture)
        let machine = if cfg!(target_arch = "aarch64") {
            183u16
        } else {
            62u16
        };
        elf[18..20].copy_from_slice(&machine.to_le_bytes());

        // e_version
        elf[20..24].copy_from_slice(&1u32.to_le_bytes());

        // e_entry
        elf[24..32].copy_from_slice(&0x400000u64.to_le_bytes());

        // e_phoff
        elf[32..40].copy_from_slice(&64u64.to_le_bytes());

        // e_ehsize
        elf[52..54].copy_from_slice(&64u16.to_le_bytes());

        // e_phentsize
        elf[54..56].copy_from_slice(&56u16.to_le_bytes());

        // e_phnum
        elf[56..58].copy_from_slice(&1u16.to_le_bytes());

        // プログラムヘッダ (PT_LOAD)
        let ph_offset = 64;
        elf[ph_offset..ph_offset + 4].copy_from_slice(&PT_LOAD.to_le_bytes());
        elf[ph_offset + 4..ph_offset + 8].copy_from_slice(&(PF_R | PF_X).to_le_bytes());
        elf[ph_offset + 8..ph_offset + 16].copy_from_slice(&0u64.to_le_bytes()); // p_offset
        elf[ph_offset + 16..ph_offset + 24].copy_from_slice(&0x400000u64.to_le_bytes()); // p_vaddr
        elf[ph_offset + 32..ph_offset + 40].copy_from_slice(&(PAGE_SIZE as u64).to_le_bytes()); // p_filesz
        elf[ph_offset + 40..ph_offset + 48].copy_from_slice(&(PAGE_SIZE as u64).to_le_bytes()); // p_memsz

        elf
    }

    pub(super) fn create_elf_with_interp(path: &str) -> Vec<u8> {
        let mut elf = create_minimal_elf();
        let encoded = path.as_bytes();
        let interp_offset = 512usize;
        assert!(interp_offset + encoded.len() + 1 <= elf.len());
        elf[56..58].copy_from_slice(&2u16.to_le_bytes());
        let ph_offset = 64 + 56;
        elf[ph_offset..ph_offset + 4].copy_from_slice(&PT_INTERP.to_le_bytes());
        elf[ph_offset + 8..ph_offset + 16].copy_from_slice(&(interp_offset as u64).to_le_bytes());
        elf[ph_offset + 32..ph_offset + 40]
            .copy_from_slice(&((encoded.len() + 1) as u64).to_le_bytes());
        elf[interp_offset..interp_offset + encoded.len()].copy_from_slice(encoded);
        elf[interp_offset + encoded.len()] = 0;
        elf
    }

    #[test]
    fn retained_image_hashes_preserve_the_v1_wire_digest() {
        assert_eq!(
            linux_elf_snapshot_digest_v1(b"main", None, None).0,
            [
                0xc2, 0xae, 0xf9, 0x33, 0x7f, 0x98, 0x74, 0x42, 0xaf, 0xf4, 0x53, 0xae, 0x36, 0x23,
                0xa4, 0x4a, 0xbe, 0xa1, 0x98, 0x47, 0x77, 0xbe, 0xce, 0x7a, 0x63, 0x3c, 0x9c, 0xd3,
                0xcb, 0x99, 0xcd, 0xc1
            ]
        );
        assert_eq!(
            linux_elf_snapshot_digest_v1(b"main", Some("/ld"), Some(b"loader")).0,
            [
                0x3b, 0xe9, 0x04, 0x92, 0x60, 0x48, 0xac, 0x27, 0xdd, 0x2d, 0x1f, 0xc4, 0x7a, 0xaa,
                0x0d, 0xb0, 0x0b, 0xf7, 0x46, 0x82, 0x8b, 0xae, 0x3b, 0x65, 0xd8, 0x20, 0xe5, 0x7f,
                0x4b, 0x4a, 0x1b, 0xac
            ]
        );
        assert_eq!(
            linux_elf_snapshot_digest_v1(b"main", Some("/ld"), None).0,
            [
                0x04, 0x1d, 0x81, 0x7b, 0x4c, 0xab, 0x28, 0xea, 0x5f, 0x77, 0x58, 0x19, 0x2e, 0x2e,
                0xf5, 0x28, 0x9b, 0xae, 0xbd, 0x84, 0x29, 0x2e, 0xe2, 0xe7, 0xfb, 0xf6, 0x22, 0xd5,
                0x8d, 0x9c, 0x08, 0x80
            ]
        );
    }

    #[test]
    fn loader_snapshot_digest_binds_main_interp_path_and_interp_bytes() {
        let static_main = create_minimal_elf();
        let static_snapshot =
            ResolvedLinuxElfSnapshot::from_exact_parts(&static_main, None).expect("static");
        let mut changed_main = static_main.clone();
        changed_main[700] ^= 1;
        let changed_static = ResolvedLinuxElfSnapshot::from_exact_parts(&changed_main, None)
            .expect("changed static");
        assert_ne!(static_snapshot.digest(), changed_static.digest());

        let interp = create_minimal_elf();
        let main_a = create_elf_with_interp("/lib/ld-kagiroi-a.so");
        let main_b = create_elf_with_interp("/lib/ld-kagiroi-b.so");
        let dynamic_a = ResolvedLinuxElfSnapshot::from_exact_parts(
            &main_a,
            Some(("/lib/ld-kagiroi-a.so".to_string(), interp.clone())),
        )
        .expect("dynamic a");
        let dynamic_b = ResolvedLinuxElfSnapshot::from_exact_parts(
            &main_b,
            Some(("/lib/ld-kagiroi-b.so".to_string(), interp.clone())),
        )
        .expect("dynamic b");
        assert_ne!(dynamic_a.digest(), dynamic_b.digest());

        let mut changed_interp = interp;
        changed_interp[700] ^= 1;
        let dynamic_interp_changed = ResolvedLinuxElfSnapshot::from_exact_parts(
            &main_a,
            Some(("/lib/ld-kagiroi-a.so".to_string(), changed_interp)),
        )
        .expect("changed interpreter");
        assert_ne!(dynamic_a.digest(), dynamic_interp_changed.digest());
    }

    #[test]
    fn retained_interpreter_mismatch_is_rejected_without_rootfs_fallback() {
        let main = create_elf_with_interp("/lib/ld-kagiroi.so");
        let interp = create_minimal_elf();
        assert!(matches!(
            ResolvedLinuxElfSnapshot::from_exact_parts(
                &main,
                Some(("/lib/wrong.so".to_string(), interp.clone())),
            ),
            Err(Error::InvalidArgument)
        ));

        let err =
            validate_retained_linux_interp(&main, Some("/lib/wrong.so"), Some(interp.as_slice()))
                .expect_err(
                    "loader preflight must reject before target mapping or rootfs fallback",
                );
        assert_eq!(err, Error::InvalidArgument);
    }

    #[derive(Default)]
    struct RecordingLinuxImageTarget {
        pages: alloc::collections::BTreeMap<usize, (PagePerm, Vec<u8>)>,
        maps: Vec<usize>,
        writes: Vec<(usize, Vec<u8>)>,
        offer_file: bool,
        file_spans: Vec<(usize, core::ops::Range<usize>, u32)>,
        fail_map: Option<usize>,
        fail_write: Option<usize>,
    }

    impl LinuxElfImageTargetV1 for RecordingLinuxImageTarget {
        fn has_immutable_file(&self, _: &[u8]) -> bool {
            self.offer_file
        }
        fn map_file_pages(
            &mut self,
            _: &[u8],
            offset: usize,
            destination: core::ops::Range<usize>,
            permissions: PagePerm,
        ) -> Result<bool> {
            self.file_spans
                .push((offset, destination, permissions.bits()));
            Ok(self.offer_file)
        }
        fn map_public_file_pages(
            &mut self,
            file: PublicFileSourceV1,
            offset: usize,
            destination: core::ops::Range<usize>,
            permissions: PagePerm,
        ) -> Result<bool> {
            assert_eq!(file.archive_member, 7);
            self.file_spans
                .push((offset, destination, permissions.bits()));
            Ok(self.offer_file)
        }
        fn map_page(&mut self, address: usize, permissions: PagePerm) -> Result<()> {
            assert_eq!(address % PAGE_SIZE, 0);
            self.maps.push(address);
            if self.fail_map == Some(self.maps.len()) {
                return Err(Error::PermissionDenied);
            }
            let page = self
                .pages
                .entry(address)
                .or_insert_with(|| (PagePerm::empty(), vec![0xcd; PAGE_SIZE]));
            page.0 |= permissions;
            Ok(())
        }

        fn write(&mut self, address: usize, bytes: &[u8]) -> Result<()> {
            self.writes.push((address, bytes.to_vec()));
            if self.fail_write == Some(self.writes.len()) {
                return Err(Error::WouldBlock);
            }
            address
                .checked_add(bytes.len())
                .ok_or(Error::InvalidArgument)?;
            for (offset, value) in bytes.iter().enumerate() {
                let va = address + offset;
                let page = self
                    .pages
                    .get_mut(&(va & !(PAGE_SIZE - 1)))
                    .ok_or(Error::PermissionDenied)?;
                // Fill unpublished backing independently of final VA rights.
                page.1[va & (PAGE_SIZE - 1)] = *value;
            }
            Ok(())
        }
    }

    impl RecordingLinuxImageTarget {
        fn bytes(&self, address: usize, len: usize) -> Vec<u8> {
            (address..address + len)
                .map(|va| self.pages[&(va & !(PAGE_SIZE - 1))].1[va & (PAGE_SIZE - 1)])
                .collect()
        }
        fn word(&self, address: usize) -> u64 {
            u64::from_le_bytes(self.bytes(address, 8).try_into().unwrap())
        }
        fn cstr(&self, address: usize) -> Vec<u8> {
            (address..)
                .map(|va| self.bytes(va, 1)[0])
                .take_while(|value| *value != 0)
                .collect()
        }
        fn no_effects(&self) -> bool {
            self.maps.is_empty() && self.writes.is_empty()
        }
    }

    fn loadable_linux_image(dynamic: bool, marker: u8) -> Vec<u8> {
        let mut bytes = create_minimal_elf();
        bytes.resize(PAGE_SIZE, marker);
        bytes[16..18].copy_from_slice(&(if dynamic { ET_DYN } else { ET_EXEC }).to_le_bytes());
        bytes[64 + 40..64 + 48].copy_from_slice(&((2 * PAGE_SIZE) as u64).to_le_bytes());
        bytes
    }

    fn recording_stack() -> LinuxStackLayout {
        LinuxStackLayout::for_target(0x7fff_eff0, 16).unwrap()
    }

    #[test]
    fn initial_image_file_spans_keep_entry_tail_and_private_data_exact() {
        let base = LINUX_LOAD_BASE;
        let mut image = create_minimal_elf();
        let size = 8 * PAGE_SIZE + 13;
        image.resize(size, 0x3b);
        let entry = 3 * PAGE_SIZE + 4;
        image[24..32].copy_from_slice(&((base + entry) as u64).to_le_bytes());
        image[80..88].copy_from_slice(&(base as u64).to_le_bytes());
        image[96..104].copy_from_slice(&(size as u64).to_le_bytes());
        image[104..112].copy_from_slice(&((size + 45) as u64).to_le_bytes());
        let ctx = LinuxElfLoadContextV1::ProcInitialImage {
            pid: 42,
            user: None,
        };
        let mut t = RecordingLinuxImageTarget {
            offer_file: true,
            ..Default::default()
        };
        load_elf_segments_to_target(&mut t, &image, 0, false, ctx).unwrap();
        let rx = (PagePerm::R | PagePerm::X).bits();
        assert_eq!(
            t.file_spans,
            [
                (PAGE_SIZE, base + PAGE_SIZE..base + 3 * PAGE_SIZE, rx),
                (
                    4 * PAGE_SIZE,
                    base + 4 * PAGE_SIZE..base + 8 * PAGE_SIZE,
                    rx
                )
            ]
        );
        assert_eq!(t.maps, [base, base + 3 * PAGE_SIZE, base + 8 * PAGE_SIZE]);
        for va in t.maps.clone() {
            let off = va - base;
            let count = (size - off).min(PAGE_SIZE);
            assert_eq!(t.bytes(va, count), image[off..off + count]);
        }
        assert_eq!(t.bytes(base + size, 45), [0; 45]);
        // Writable segments never obtain an immutable source.
        image[68..72].copy_from_slice(&(PF_R | PF_W | PF_X).to_le_bytes());
        let mut rw = RecordingLinuxImageTarget {
            offer_file: true,
            ..Default::default()
        };
        load_elf_segments_to_target(&mut rw, &image, 0, false, ctx).unwrap();
        assert!(rw.file_spans.is_empty());
        assert_eq!(rw.bytes(base, size), image);
    }

    #[test]
    fn initial_elf_copy_batches_complete_segments_and_stops_on_failure() {
        let limit = crate::INITIAL_IMAGE_COPY_CHUNK_BYTES;
        let size = limit + PAGE_SIZE + 33;
        let mut image = create_minimal_elf();
        image.resize(size, 0x89);
        image[64 + 32..64 + 40].copy_from_slice(&(size as u64).to_le_bytes());
        image[64 + 40..64 + 48].copy_from_slice(&(size as u64).to_le_bytes());
        let context = LinuxElfLoadContextV1::ProcInitialImage { pid: 42, user: None };
        let mut target = RecordingLinuxImageTarget::default();
        load_elf_segments_to_target(&mut target, &image, 0, false, context).unwrap();
        assert_eq!(target.writes.len(), 2);
        assert_eq!(target.writes[0], (0x400000, image[..limit].to_vec()));
        assert_eq!(target.writes[1], (0x400000 + limit, image[limit..].to_vec()));
        assert_eq!(target.bytes(0x400000, size), image);

        let mut rejected = RecordingLinuxImageTarget {
            fail_write: Some(1),
            ..Default::default()
        };
        let err = load_elf_segments_to_target(&mut rejected, &image, 0, false, context);
        assert!(matches!(err, Err(Error::WouldBlock)));
        assert_eq!(rejected.writes.len(), 1);
    }

    #[test]
    fn prepare_only_retains_final_rx_read_only_and_rw_nx_permissions() {
        let mut bytes = loadable_linux_image(false, 0x55);
        bytes.resize(3 * PAGE_SIZE, 0x66);
        bytes[56..58].copy_from_slice(&3u16.to_le_bytes());
        bytes[64 + 40..64 + 48].copy_from_slice(&(PAGE_SIZE as u64).to_le_bytes());
        for (index, flags, memory_pages) in [(1, PF_R, 1), (2, PF_R | PF_W, 2)] {
            let off = 64 + index * 56;
            bytes[off..off + 4].copy_from_slice(&PT_LOAD.to_le_bytes());
            bytes[off + 4..off + 8].copy_from_slice(&flags.to_le_bytes());
            bytes[off + 8..off + 16].copy_from_slice(&((index * PAGE_SIZE) as u64).to_le_bytes());
            bytes[off + 16..off + 24]
                .copy_from_slice(&((0x400000 + index * PAGE_SIZE) as u64).to_le_bytes());
            bytes[off + 32..off + 40].copy_from_slice(&(PAGE_SIZE as u64).to_le_bytes());
            bytes[off + 40..off + 48]
                .copy_from_slice(&((memory_pages * PAGE_SIZE) as u64).to_le_bytes());
        }
        let snapshot = ResolvedLinuxElfSnapshot::from_exact_parts(&bytes, None).unwrap();
        let stack = recording_stack();
        let mut target = RecordingLinuxImageTarget::default();
        prepare_linux_elf_snapshot_image(
            &mut target,
            &snapshot,
            stack,
            &["highlight"],
            &[],
            "/usr/bin/highlight",
        )
        .unwrap();
        assert_eq!(
            target.pages[&0x400000].0.bits(),
            (PagePerm::R | PagePerm::X).bits()
        );
        assert_eq!(target.pages[&0x401000].0.bits(), PagePerm::R.bits());
        for page in [0x402000, 0x403000] {
            assert_eq!(
                target.pages[&page].0.bits(),
                (PagePerm::R | PagePerm::W).bits()
            );
        }
        for page in (stack.start()..stack.end()).step_by(PAGE_SIZE) {
            assert_eq!(
                target.pages[&page].0.bits(),
                (PagePerm::R | PagePerm::W).bits()
            );
        }
        assert_eq!(target.bytes(0x400000, 3 * PAGE_SIZE), bytes);
        assert_eq!(target.bytes(0x403000, PAGE_SIZE), vec![0; PAGE_SIZE]);
    }

    #[test]
    fn proc_initial_adapter_only_adds_write_to_pt_load_and_keeps_section_permissions() {
        let mut bytes = loadable_linux_image(false, 0x55);
        bytes[24..32].copy_from_slice(&0x402000u64.to_le_bytes());
        bytes[64 + 4..64 + 8].copy_from_slice(&PF_R.to_le_bytes());
        bytes[64 + 40..64 + 48].copy_from_slice(&(PAGE_SIZE as u64).to_le_bytes());
        bytes[40..48].copy_from_slice(&256u64.to_le_bytes());
        bytes[58..60].copy_from_slice(&64u16.to_le_bytes());
        bytes[60..62].copy_from_slice(&3u16.to_le_bytes());
        bytes[62..64].copy_from_slice(&1u16.to_le_bytes());
        let names = b"\0.text\0";
        let strings = 256 + 64;
        bytes[strings + 4..strings + 8].copy_from_slice(&3u32.to_le_bytes());
        bytes[strings + 24..strings + 32].copy_from_slice(&512u64.to_le_bytes());
        bytes[strings + 32..strings + 40].copy_from_slice(&(names.len() as u64).to_le_bytes());
        bytes[512..512 + names.len()].copy_from_slice(names);
        let text = 256 + 2 * 64;
        bytes[text..text + 4].copy_from_slice(&1u32.to_le_bytes());
        bytes[text + 4..text + 8].copy_from_slice(&1u32.to_le_bytes());
        bytes[text + 8..text + 16].copy_from_slice(&4u64.to_le_bytes());
        bytes[text + 16..text + 24].copy_from_slice(&0x402000u64.to_le_bytes());
        bytes[text + 24..text + 32].copy_from_slice(&768u64.to_le_bytes());
        bytes[text + 32..text + 40].copy_from_slice(&16u64.to_le_bytes());
        bytes[768..784].fill(0x77);
        for (context, load_perm) in [
            (
                LinuxElfLoadContextV1::ProcInitialImage {
                    pid: 42,
                    user: None,
                },
                PagePerm::R | PagePerm::W,
            ),
            (
                LinuxElfLoadContextV1::StagedImage {
                    ids: Default::default(),
                },
                PagePerm::R,
            ),
        ] {
            let mut target = RecordingLinuxImageTarget::default();
            load_elf_segments_to_target(&mut target, &bytes, 0, false, context).unwrap();
            assert_eq!(target.pages[&0x400000].0.bits(), load_perm.bits());
            assert_eq!(
                target.pages[&0x402000].0.bits(),
                (PagePerm::R | PagePerm::X).bits()
            );
            assert_eq!(target.bytes(0x402000, 16), vec![0x77; 16]);
        }
    }

    #[test]
    fn authenticated_windows_match_retained_segments_stack_and_interpreter() {
        struct Bytes(Vec<u8>);
        impl windowed::VerifiedFile for Bytes {
            fn len(&self) -> usize {self.0.len()}
            fn bytes(&mut self,off:usize)->Result<&[u8]> {
                self.0.get(off..(off+113).min(self.0.len())).ok_or(Error::IOError)
            }
        }
        let interp = loadable_linux_image(true,0x91);
        let mut main=create_elf_with_interp("/lib/ld");
        main.resize(PAGE_SIZE+83,0xb6);
        let file_len=main.len();
        main[96..104].copy_from_slice(&(file_len as u64).to_le_bytes());
        main[104..112].copy_from_slice(&((PAGE_SIZE*3) as u64).to_le_bytes());
        let snapshot=ResolvedLinuxElfSnapshot::from_exact_parts(&main,Some(("/lib/ld".into(),interp.clone()))).unwrap();
        let mut regular=RecordingLinuxImageTarget::default();
        let mut windows=RecordingLinuxImageTarget::default();
        let mut file=Bytes(main);
        let stack=recording_stack();
        let ids=abi::linux_forward::LinuxAuxIdsV1 {uid:1000,euid:1000,gid:1000,egid:1000};
        let a=prepare_linux_elf_snapshot_image_with_ids(&mut regular,&snapshot,stack,&["app"],&["LANG=C"],"/bin/app",ids).unwrap();
        let plan=windowed::Plan::read(&mut file).unwrap();
        assert_eq!(plan.interpreter(),Some("/lib/ld"));
        let b=plan.prepare(&mut file,Some(&interp),&mut windows,stack,&["app"],&["LANG=C"],"/bin/app",ids).unwrap();
        assert_eq!(a,b);
        assert_eq!(regular.pages.len(), windows.pages.len());
        for (address, (perm, bytes)) in &regular.pages {
            assert_eq!(perm.bits(), windows.pages[address].0.bits());
            assert_eq!(bytes, &windows.pages[address].1);
        }
    }

    #[test]
    fn initial_windowed_load_finalizes_only_a_complete_interpreted_image() {
        struct Image(Vec<u8>);
        impl windowed::VerifiedFile for Image {
            fn len(&self) -> usize { self.0.len() }
            fn bytes(&mut self, offset: usize) -> Result<&[u8]> {
                self.0.get(offset..self.len().min(offset + 127)).ok_or(Error::IOError)
            }
        }
        let interp = loadable_linux_image(true, 0x65);
        let mut image = create_elf_with_interp("/lib/ld");
        image.resize(PAGE_SIZE, 0x8c);
        let mut file = Image(image);
        let plan = windowed::Plan::read(&mut file).unwrap();
        let mut finalized = None;
        let mut target = RecordingLinuxImageTarget::default();
        let receipt = prepare_windowed_initial_image(&mut target, 42, &plan, &mut file,
            Some(&interp), recording_stack(), &[], &["LANG=C"], Some("/bin/cli"), None,
            |receipt| {finalized = Some(*receipt); Ok(())}).unwrap();
        assert_eq!(finalized, Some(receipt));
        assert_ne!(receipt.dispatch_entry, 0x400000);
        assert_eq!(target.bytes(0x400000 + PAGE_SIZE - 1, 1), [0x8c]);
        assert!(target.pages.contains_key(&((receipt.entry_stack as usize) & !(PAGE_SIZE - 1))));
        let mut failing = RecordingLinuxImageTarget { fail_write: Some(1), ..Default::default() };
        assert!(prepare_windowed_initial_image(&mut failing, 42, &plan, &mut file,
            Some(&interp), recording_stack(), &[], &[], None, None,
            |_| panic!("partially written image finalized")).is_err());
    }

    #[test]
    fn windowed_public_file_spans_keep_first_entry_and_last_pages_private() {
        struct Public(Vec<u8>, bool, usize);
        impl windowed::VerifiedFile for Public {
            fn len(&self) -> usize {
                self.0.len()
            }
            fn bytes(&mut self, off: usize) -> Result<&[u8]> {
                self.2 = self.2.max(off);
                self.0
                    .get(off..(off + 113).min(self.0.len()))
                    .ok_or(Error::IOError)
            }
            fn public_source(&self) -> Option<PublicFileSourceV1> {
                self.1.then_some(PublicFileSourceV1 {
                    archive_member: 7,
                    len: self.0.len() as u64,
                    digest: [7; 32],
                })
            }
        }
        let base = LINUX_LOAD_BASE;
        let mut image = create_minimal_elf();
        let size = 8 * PAGE_SIZE + 13;
        image.resize(size, 0x3b);
        let entry = 3 * PAGE_SIZE + 4;
        image[24..32].copy_from_slice(&((base + entry) as u64).to_le_bytes());
        image[80..88].copy_from_slice(&(base as u64).to_le_bytes());
        image[96..104].copy_from_slice(&(size as u64).to_le_bytes());
        image[104..112].copy_from_slice(&((size + 45) as u64).to_le_bytes());
        let stack = recording_stack();
        let ids = abi::linux_forward::LinuxAuxIdsV1 {
            uid: 1000,
            euid: 1000,
            gid: 1000,
            egid: 1000,
        };
        let load = |file: &mut Public, offer: bool| {
            let mut target = RecordingLinuxImageTarget {
                offer_file: offer,
                ..Default::default()
            };
            let plan = windowed::Plan::read(file).unwrap();
            let receipt = plan
                .prepare(file, None, &mut target, stack, &["app"], &[], "/bin/app", ids)
                .unwrap();
            (target, receipt)
        };
        let mut file = Public(image.clone(), true, 0);
        let (bound, bound_receipt) = load(&mut file, true);
        let rx = (PagePerm::R | PagePerm::X).bits();
        assert_eq!(
            bound.file_spans,
            [
                (PAGE_SIZE, base + PAGE_SIZE..base + 3 * PAGE_SIZE, rx),
                (
                    4 * PAGE_SIZE,
                    base + 4 * PAGE_SIZE..base + 8 * PAGE_SIZE,
                    rx
                )
            ]
        );
        // The same image through a target that takes no span, and through a
        // file that has no public name: every page is supplied, and the
        // pages both loads supply hold the same bytes.
        let (refused, refused_receipt) = load(&mut Public(image.clone(), true, 0), false);
        let (unnamed, _) = load(&mut Public(image.clone(), false, 0), true);
        assert_eq!(bound_receipt, refused_receipt);
        assert!(unnamed.file_spans.is_empty());
        for page in (base..base + 9 * PAGE_SIZE).step_by(PAGE_SIZE) {
            let private = [base, base + 3 * PAGE_SIZE, base + 8 * PAGE_SIZE].contains(&page);
            assert_eq!(bound.pages.contains_key(&page), private);
            assert!(refused.pages.contains_key(&page) && unnamed.pages.contains_key(&page));
            if private {
                assert_eq!(bound.pages[&page].0.bits(), refused.pages[&page].0.bits());
                assert_eq!(bound.pages[&page].1, refused.pages[&page].1);
            }
            assert_eq!(refused.pages[&page].1, unnamed.pages[&page].1);
        }
        // A writable segment is never bound to the file.
        image[68..72].copy_from_slice(&(PF_R | PF_W | PF_X).to_le_bytes());
        let (rw, _) = load(&mut Public(image, true, 0), true);
        assert!(rw.file_spans.is_empty());
    }

    #[test]
    fn prepare_only_static_image_uses_actual_mapper_zeroes_and_linux_stack() {
        let bytes = loadable_linux_image(false, 0x5a);
        let snapshot = ResolvedLinuxElfSnapshot::from_exact_parts(&bytes, None).unwrap();
        let argv = [
            "highlight",
            "--syntax=c",
            "--out-format=pango",
            "--style=edit-kwrite",
        ];
        let env = ["PATH=/usr/bin:/bin", "HOME=/workspace"];
        let stack = recording_stack();
        let mut target = RecordingLinuxImageTarget::default();
        let receipt = prepare_linux_elf_snapshot_image(
            &mut target,
            &snapshot,
            stack,
            &argv,
            &env,
            "/usr/bin/highlight",
        )
        .unwrap();
        assert_eq!(receipt.main_load_bias, 0);
        assert_eq!(receipt.main_entry, 0x400000);
        assert_eq!(receipt.dispatch_entry, receipt.main_entry);
        assert_eq!(receipt.interpreter_load_bias, 0);
        assert_eq!(target.bytes(0x400000, PAGE_SIZE), bytes);
        assert_eq!(target.bytes(0x401000, PAGE_SIZE), vec![0; PAGE_SIZE]);
        assert_eq!(target.maps[..2], [0x400000, 0x401000]);
        assert_eq!(
            target.maps[2..],
            (stack.start()..stack.end())
                .step_by(PAGE_SIZE)
                .collect::<Vec<_>>()
        );
        let sp = target.writes.last().unwrap().0;
        assert_eq!(
            receipt.entry_stack as usize,
            sp + if cfg!(target_arch = "x86_64") { 8 } else { 0 }
        );
        assert!(stack.contains_image(sp, target.writes.last().unwrap().1.len()));
        assert_eq!(target.word(sp), argv.len() as u64);
        let mut cursor = sp + 8;
        for arg in argv {
            let ptr = target.word(cursor) as usize;
            assert_eq!(target.cstr(ptr), arg.as_bytes());
            cursor += 8;
        }
        assert_eq!(target.word(cursor), 0);
        cursor += 8;
        for item in env {
            let ptr = target.word(cursor) as usize;
            assert_eq!(target.cstr(ptr), item.as_bytes());
            cursor += 8;
        }
        assert_eq!(target.word(cursor), 0);
        cursor += 8;
        let mut aux = alloc::collections::BTreeMap::new();
        loop {
            let key = target.word(cursor);
            let value = target.word(cursor + 8);
            cursor += 16;
            aux.insert(key, value);
            if key == LINUX_AT_NULL {
                break;
            }
        }
        assert_eq!(aux[&LINUX_AT_PHDR], 0x400040);
        assert_eq!(aux[&LINUX_AT_ENTRY], receipt.main_entry);
        assert_eq!(aux[&LINUX_AT_PHNUM], 1);
        assert_eq!(
            target.cstr(aux[&LINUX_AT_EXECFN] as usize),
            b"/usr/bin/highlight"
        );
        assert_ne!(aux[&LINUX_AT_EXECFN], target.word(sp + 8));
        assert!(stack.contains_image(
            aux[&LINUX_AT_EXECFN] as usize,
            "/usr/bin/highlight".len() + 1
        ));
        assert!(!aux.contains_key(&LINUX_AT_BASE));
        // This successful real mapper/stack run has no ProcCap, initial-entry
        // or enroll authority. Only the recording map/write operations exist.
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn prepare_only_dynamic_image_uses_both_retained_images_and_interpreter_entry() {
        let mut main = loadable_linux_image(true, 0x33);
        let interp_path = "/lib/ld-linux-aarch64.so.1";
        let with_interp = create_elf_with_interp(interp_path);
        main[..1024].copy_from_slice(&with_interp);
        main[16..18].copy_from_slice(&ET_DYN.to_le_bytes());
        main[64 + 40..64 + 48].copy_from_slice(&((2 * PAGE_SIZE) as u64).to_le_bytes());
        let interp = loadable_linux_image(true, 0x77);
        let snapshot = ResolvedLinuxElfSnapshot::from_exact_parts(
            &main,
            Some((interp_path.to_string(), interp.clone())),
        )
        .unwrap();
        let mut target = RecordingLinuxImageTarget::default();
        let receipt = prepare_linux_elf_snapshot_image(
            &mut target,
            &snapshot,
            recording_stack(),
            &["highlight"],
            &[],
            "/usr/bin/highlight",
        )
        .unwrap();
        assert_eq!(receipt.main_entry, LINUX_LOAD_BASE as u64);
        assert_eq!(receipt.dispatch_entry, LINUX_INTERP_BASE as u64);
        assert_ne!(receipt.main_load_bias, receipt.interpreter_load_bias);
        assert_eq!(target.bytes(LINUX_LOAD_BASE, main.len()), main);
        assert_eq!(target.bytes(LINUX_INTERP_BASE, interp.len()), interp);
        let sp = target.writes.last().unwrap().0;
        let mut cursor = sp + 4 * 8; // argc, argv[0], argv NULL, env NULL
        let mut aux = alloc::collections::BTreeMap::new();
        loop {
            let key = target.word(cursor);
            let value = target.word(cursor + 8);
            cursor += 16;
            aux.insert(key, value);
            if key == LINUX_AT_NULL {
                break;
            }
        }
        assert_eq!(aux[&LINUX_AT_BASE], receipt.interpreter_load_bias);
        assert_eq!(aux[&LINUX_AT_ENTRY], receipt.main_entry);
    }

    #[test]
    fn prepare_only_rejects_inconsistent_snapshot_without_target_effects() {
        let bytes = loadable_linux_image(false, 0x33);
        let mut snapshot = ResolvedLinuxElfSnapshot::from_exact_parts(&bytes, None).unwrap();
        snapshot.main_bytes[700] ^= 1;
        let mut target = RecordingLinuxImageTarget::default();
        assert_eq!(
            prepare_linux_elf_snapshot_image(
                &mut target,
                &snapshot,
                recording_stack(),
                &["highlight"],
                &[],
                "/usr/bin/highlight"
            ),
            Err(Error::InvalidArgument)
        );
        assert!(target.no_effects());
        let mut snapshot = ResolvedLinuxElfSnapshot::from_exact_parts(&bytes, None).unwrap();
        snapshot.interp_path = Some("/lib/foreign.so".to_string());
        snapshot.interp_bytes = Some(bytes);
        assert_eq!(
            prepare_linux_elf_snapshot_image(
                &mut target,
                &snapshot,
                recording_stack(),
                &["highlight"],
                &[],
                "/usr/bin/highlight"
            ),
            Err(Error::InvalidArgument)
        );
        assert!(target.no_effects());
    }

    #[test]
    fn prepare_only_rejects_bad_load_ranges_and_unmapped_entry_before_mapping() {
        for mutation in 0..7 {
            let mut bytes = loadable_linux_image(false, 0x33);
            match mutation {
                0 => bytes[64 + 40..64 + 48].copy_from_slice(&1u64.to_le_bytes()),
                1 => bytes[64 + 8..64 + 16].copy_from_slice(&u64::MAX.to_le_bytes()),
                2 => bytes[64 + 16..64 + 24].copy_from_slice(&(u64::MAX - 4095).to_le_bytes()),
                3 => bytes[24..32].copy_from_slice(&0x500000u64.to_le_bytes()),
                4 => {
                    let start = recording_stack().start() as u64;
                    bytes[24..32].copy_from_slice(&start.to_le_bytes());
                    bytes[64 + 16..64 + 24].copy_from_slice(&start.to_le_bytes());
                }
                5 => bytes[64 + 4..64 + 8].copy_from_slice(&PF_R.to_le_bytes()),
                _ => {
                    bytes[64 + 8..64 + 16].copy_from_slice(&1u64.to_le_bytes());
                    bytes[64 + 32..64 + 40].copy_from_slice(&4095u64.to_le_bytes());
                }
            }
            let snapshot = ResolvedLinuxElfSnapshot::from_exact_parts(&bytes, None).unwrap();
            let mut target = RecordingLinuxImageTarget::default();
            assert_eq!(
                prepare_linux_elf_snapshot_image(
                    &mut target,
                    &snapshot,
                    recording_stack(),
                    &["highlight"],
                    &[],
                    "/usr/bin/highlight"
                ),
                Err(Error::InvalidArgument),
                "mutation {mutation}"
            );
            assert!(target.no_effects(), "mutation {mutation}");
        }
    }

    #[test]
    fn startup_strings_are_one_budget_without_a_limit_per_string() {
        // A shell command is one argument: `bash -c '<command>'`.
        let command = "c".repeat(4000);
        let variable = alloc::format!("LS_COLORS={}", "v".repeat(1500));
        assert_eq!(
            validate_linux_startup_strings(&["bash", "-c", &command], &[&variable]),
            Ok(())
        );
        // Exactly the budget is taken; one byte more is E2BIG.
        let half = LINUX_STARTUP_STRING_BYTES / 2;
        let arg = "a".repeat(half - 4);
        let env = "e".repeat(half);
        assert_eq!(
            validate_linux_startup_strings(&["name", &arg], &[&env]),
            Ok(())
        );
        let env = "e".repeat(half + 1);
        assert_eq!(
            validate_linux_startup_strings(&["name", &arg], &[&env]),
            Err(abi::errno::E2BIG as i32)
        );
        // An empty name and an embedded NUL stay invalid.
        assert_eq!(
            validate_linux_startup_strings(&[""], &[]),
            Err(abi::errno::EINVAL as i32)
        );
        assert_eq!(
            validate_linux_startup_strings(&["name", "a\0b"], &[]),
            Err(abi::errno::EINVAL as i32)
        );
    }

    #[test]
    fn a_long_argument_within_the_budget_reaches_the_initial_stack() {
        let bytes = loadable_linux_image(false, 0x33);
        let snapshot = ResolvedLinuxElfSnapshot::from_exact_parts(&bytes, None).unwrap();
        let command = "c".repeat(6000);
        let variable = alloc::format!("V={}", "v".repeat(3000));
        let mut target = RecordingLinuxImageTarget::default();
        assert!(
            prepare_linux_elf_snapshot_image(
                &mut target,
                &snapshot,
                recording_stack(),
                &["bash", "-c", &command],
                &[&variable],
                "/usr/bin/bash"
            )
            .is_ok()
        );
    }

    #[test]
    fn prepare_only_rejects_long_or_terminated_stack_inputs_before_mapping() {
        let bytes = loadable_linux_image(false, 0x33);
        let snapshot = ResolvedLinuxElfSnapshot::from_exact_parts(&bytes, None).unwrap();
        // One string past the whole startup budget; many strings past it
        // together. A single long string within it is taken (below).
        let long_arg = "x".repeat(LINUX_STARTUP_STRING_BYTES);
        let long_env = "x".repeat(LINUX_STARTUP_STRING_BYTES);
        let many = vec!["x".repeat(512); 40];
        let many: Vec<_> = many.iter().map(String::as_str).collect();
        for (argv, env) in [
            (&[][..], &[][..]),
            (&["highlight", long_arg.as_str()][..], &[][..]),
            (&["highlight"][..], &[long_env.as_str()][..]),
            (&["highlight", "a\0b"][..], &[][..]),
            (&["highlight"][..], &["A=x\0y"][..]),
            (many.as_slice(), &[][..]),
        ] {
            let mut target = RecordingLinuxImageTarget::default();
            assert_eq!(
                prepare_linux_elf_snapshot_image(
                    &mut target,
                    &snapshot,
                    recording_stack(),
                    argv,
                    env,
                    "/usr/bin/highlight"
                ),
                Err(Error::InvalidArgument)
            );
            assert!(target.no_effects());
        }
    }

    #[test]
    fn staged_execfn_is_mandatory_bounded_and_validated_before_mapping() {
        let bytes = loadable_linux_image(false, 0x33);
        let snapshot = ResolvedLinuxElfSnapshot::from_exact_parts(&bytes, None).unwrap();
        let long = "x".repeat(4097);
        for execfn in ["", "/usr/bin/a\0b", long.as_str()] {
            let mut target = RecordingLinuxImageTarget::default();
            assert_eq!(
                prepare_linux_elf_snapshot_image(
                    &mut target,
                    &snapshot,
                    recording_stack(),
                    &["arbitrary argv0"],
                    &[],
                    execfn
                ),
                Err(Error::InvalidArgument)
            );
            assert!(target.no_effects());
        }
        let exact_limit = "/".to_string() + &"x".repeat(4095);
        let mut target = RecordingLinuxImageTarget::default();
        prepare_linux_elf_snapshot_image(
            &mut target,
            &snapshot,
            recording_stack(),
            &["arbitrary argv0"],
            &[],
            &exact_limit,
        )
        .unwrap();
        let sp = target.writes.last().unwrap().0;
        assert_eq!(
            target.cstr(target.word(sp + 8) as usize),
            b"arbitrary argv0"
        );
        let execfn = (sp + 4 * 8..)
            .step_by(16)
            .find_map(|address| {
                (target.word(address) == LINUX_AT_EXECFN).then(|| target.word(address + 8) as usize)
            })
            .unwrap();
        assert_eq!(target.cstr(execfn), exact_limit.as_bytes());
        assert!(recording_stack().contains_image(execfn, exact_limit.len() + 1));
    }

    #[test]
    fn prepare_only_propagates_mapping_and_write_errors_without_retry_or_fallback() {
        let bytes = loadable_linux_image(false, 0x33);
        let snapshot = ResolvedLinuxElfSnapshot::from_exact_parts(&bytes, None).unwrap();
        let mut target = RecordingLinuxImageTarget {
            fail_map: Some(2),
            ..Default::default()
        };
        assert_eq!(
            prepare_linux_elf_snapshot_image(
                &mut target,
                &snapshot,
                recording_stack(),
                &["highlight"],
                &[],
                "/usr/bin/highlight"
            ),
            Err(Error::PermissionDenied)
        );
        assert_eq!(target.maps.len(), 2);
        assert!(target.writes.is_empty());
        let mut target = RecordingLinuxImageTarget {
            fail_write: Some(2),
            ..Default::default()
        };
        assert_eq!(
            prepare_linux_elf_snapshot_image(
                &mut target,
                &snapshot,
                recording_stack(),
                &["highlight"],
                &[],
                "/usr/bin/highlight"
            ),
            Err(Error::WouldBlock)
        );
        assert_eq!(target.maps.len(), 2);
        assert_eq!(target.writes.len(), 2);
    }
}
