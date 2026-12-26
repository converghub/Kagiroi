// Three serializers from the verified S3 guest packer, with only the
// experiment counters removed. Trial lineage (SHA-256)
// 8629b79f802bf364a217d77ec39d0bed22ac904740dcd8968452164dbf716821

fn encode_segment_desc(segment: &KexSegmentDesc) -> [u8; core::mem::size_of::<KexSegmentDesc>()] {
    let mut bytes = [0u8; core::mem::size_of::<KexSegmentDesc>()];
    bytes[0..8].copy_from_slice(&segment.vaddr.to_le_bytes());
    bytes[8..16].copy_from_slice(&segment.memsz.to_le_bytes());
    bytes[16..24].copy_from_slice(&segment.filesz.to_le_bytes());
    bytes[24..32].copy_from_slice(&segment.fileoff.to_le_bytes());
    bytes[32] = segment.perm;
    bytes[33] = segment.kind;
    bytes[34] = segment.align_log2;
    bytes[35] = segment.flags;
    bytes[36..40].copy_from_slice(&segment.reserved.to_le_bytes());
    const _: () = assert!(40 == core::mem::size_of::<KexSegmentDesc>());
    bytes
}

fn encode_header(header: &KexHeaderV1) -> [u8; core::mem::size_of::<KexHeaderV1>()] {
    let mut bytes = [0u8; core::mem::size_of::<KexHeaderV1>()];
    bytes[0..4].copy_from_slice(&header.magic.to_le_bytes());
    bytes[4..6].copy_from_slice(&header.version.to_le_bytes());
    bytes[6..8].copy_from_slice(&header.arch.0.to_le_bytes());
    bytes[8..12].copy_from_slice(&header.flags.to_le_bytes());
    bytes[12..16].copy_from_slice(&header.header_len.to_le_bytes());
    bytes[16..24].copy_from_slice(&header.entry_vaddr.to_le_bytes());
    bytes[24..28].copy_from_slice(&header.initial_stack_size.to_le_bytes());
    bytes[28..32].copy_from_slice(&header.reserved0.to_le_bytes());
    bytes[32..40].copy_from_slice(&header.tls_desc.tdata_vaddr.to_le_bytes());
    bytes[40..44].copy_from_slice(&header.tls_desc.tdata_filesz.to_le_bytes());
    bytes[44..48].copy_from_slice(&header.tls_desc.tdata_memsz.to_le_bytes());
    bytes[48..52].copy_from_slice(&header.tls_desc.tdata_align.to_le_bytes());
    bytes[52..56].copy_from_slice(&header.tls_desc.reserved.to_le_bytes());
    bytes[56..60].copy_from_slice(&header.seg_table_off.to_le_bytes());
    bytes[60..62].copy_from_slice(&header.seg_count.to_le_bytes());
    bytes[62..64].copy_from_slice(&header.reserved1.to_le_bytes());
    bytes[64..68].copy_from_slice(&header.import_table_off.to_le_bytes());
    bytes[68..70].copy_from_slice(&header.import_count.to_le_bytes());
    bytes[70..72].copy_from_slice(&header.reserved2.to_le_bytes());
    bytes[72..76].copy_from_slice(&header.cap_manifest_off.to_le_bytes());
    bytes[76..78].copy_from_slice(&header.cap_count.to_le_bytes());
    bytes[78..80].copy_from_slice(&header.reserved3.to_le_bytes());
    bytes[80..84].copy_from_slice(&header.str_table_off.to_le_bytes());
    bytes[84..88].copy_from_slice(&header.str_table_len.to_le_bytes());
    bytes[88..92].copy_from_slice(&header.hash_desc_off.to_le_bytes());
    bytes[92..96].copy_from_slice(&header.sig_off.to_le_bytes());
    bytes[96..100].copy_from_slice(&header.sig_len.to_le_bytes());
    const _: () = assert!(100 <= core::mem::size_of::<KexHeaderV1>());
    bytes
}

fn encode_hash_desc(hash_desc: &KexHashDescV1) -> [u8; core::mem::size_of::<KexHashDescV1>()] {
    let mut bytes = [0u8; core::mem::size_of::<KexHashDescV1>()];
    bytes[0..2].copy_from_slice(&hash_desc.alg.to_le_bytes());
    bytes[2..4].copy_from_slice(&hash_desc.flags.to_le_bytes());
    bytes[4..8].copy_from_slice(&hash_desc.digest_off.to_le_bytes());
    bytes[8..12].copy_from_slice(&hash_desc.digest_len.to_le_bytes());
    const _: () = assert!(12 == core::mem::size_of::<KexHashDescV1>());
    bytes
}
