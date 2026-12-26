import Darwin
import Foundation

/// The rootfs of the fixed boundary-policy checker is built from a pinned OCI
/// manifest with Containerization 0.42.0. Its no-journal ext4 formatter writes
/// a random UUID and writes wall-clock values into inode timestamps. Set the
/// timestamps to the same epoch in each fresh private image before sealing it.
func normalizeBoundaryPolicyBuilderFilesystem(at url: URL) throws {
  let descriptor = url.path.withCString {
    open($0, O_RDWR | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK)
  }
  guard descriptor >= 0 else { throw BoundaryPolicyBuilderFilesystemError.invalidImage }
  let image = FileHandle(fileDescriptor: descriptor, closeOnDealloc: true)
  defer { try? image.close() }

  var metadata = stat()
  guard fstat(descriptor, &metadata) == 0,
    metadata.st_mode & S_IFMT == S_IFREG,
    metadata.st_mode & 0o7777 == 0o600,
    metadata.st_uid == geteuid(), metadata.st_nlink == 1, metadata.st_size > 0
  else { throw BoundaryPolicyBuilderFilesystemError.invalidImage }

  let superblockOffset: UInt64 = 1024
  let superblockSize = 1024
  let superblock = try readBuilderImage(image, at: superblockOffset, count: superblockSize)

  // ext4 superblock offsets and flags for this exact formatter profile.
  // Without a journal, metadata checksums, or backup superblocks there are
  // no other on-disk copies or integrity fields to update when setting s_uuid.
  guard superblock[0x38..<0x3a].elementsEqual([0x53, 0xef]),
    superblock[0x3a..<0x3c].elementsEqual([1, 0]),              // clean unmount
    superblock[0x5c..<0x60].elementsEqual([0x08, 0x02, 0, 0]),  // ext_attr, sparse_super2
    superblock[0x60..<0x64].elementsEqual([0x42, 0x02, 0, 0]),  // filetype, extents, flex_bg
    superblock[0x64..<0x68].elementsEqual([0x4a, 0, 0, 0]),     // large_file, huge_file, extra_isize
    builderUInt32(superblock, at: 0xe8) == 0,                 // s_last_orphan
    superblock[0x24c..<0x254].allSatisfy({ $0 == 0 }),          // s_backup_bgs
    superblock[0x3fc..<0x400].allSatisfy({ $0 == 0 })          // s_checksum
  else { throw BoundaryPolicyBuilderFilesystemError.unsupportedProfile }

  try normalizeBuilderInodeTables(image, size: UInt64(metadata.st_size), superblock: superblock)

  // Dedicated volume identity for the pinned boundary-policy builder.
  let id = UUID(uuid: (0x92, 0x50, 0x81, 0xf4, 0x36, 0x4d, 0x51, 0x49,
                       0x96, 0x4c, 0x23, 0xa2, 0x1f, 0xc8, 0x9d, 0xe6)).uuid
  try image.seek(toOffset: superblockOffset + 0x68)
  try withUnsafeBytes(of: id) { bytes in
    try image.write(contentsOf: Data(bytes))
  }
  try image.synchronize()
}

private func readBuilderImage(_ image: FileHandle, at offset: UInt64, count: Int) throws -> Data {
  try image.seek(toOffset: offset)
  guard let bytes = try image.read(upToCount: count), bytes.count == count else {
    throw BoundaryPolicyBuilderFilesystemError.invalidImage
  }
  return bytes
}

private func normalizeBuilderInodeTables(
  _ image: FileHandle, size: UInt64, superblock: Data
) throws {
  let invalid = BoundaryPolicyBuilderFilesystemError.unsupportedProfile
  let blockSize: UInt64 = 4096
  let blocksPerGroup: UInt64 = 32768
  let inodeSize = 256
  let descriptorSize = 32
  guard builderUInt32(superblock, at: 0x14) == 0,  // s_first_data_block
    builderUInt32(superblock, at: 0x18) == 2,     // s_log_block_size
    builderUInt32(superblock, at: 0x20) == blocksPerGroup,
    superblock[0x58..<0x5a].elementsEqual([0, 1]),  // s_inode_size
    superblock[0xfe..<0x100].elementsEqual([32, 0]),  // s_desc_size
    builderUInt32(superblock, at: 0x150) == 0      // s_blocks_count_hi
  else { throw invalid }
  let blocks = builderUInt32(superblock, at: 4)
  let inodes = builderUInt32(superblock, at: 0)
  let inodesPerGroup = builderUInt32(superblock, at: 0x28)
  let groups = blocks / blocksPerGroup
  guard blocks > 0, blocks.isMultiple(of: blocksPerGroup), blocks * blockSize == size,
    groups <= blockSize / UInt64(descriptorSize),
    inodesPerGroup > 0, inodesPerGroup <= blockSize * 8,
    inodesPerGroup * groups == inodes
  else { throw invalid }

  let descriptors = try readBuilderImage(image, at: blockSize, count: Int(groups) * descriptorSize)
  let tableBytes = Int(inodesPerGroup) * inodeSize
  var metadataRanges: [Range<UInt64>] = [0..<(2 * blockSize)]
  var tables: [(bitmap: Range<UInt64>, table: Range<UInt64>)] = []
  for group in 0..<Int(groups) {
    let start = group * descriptorSize
    let blockBitmapOffset = builderUInt32(descriptors, at: start) * blockSize
    let bitmapOffset = builderUInt32(descriptors, at: start + 4) * blockSize
    let tableOffset = builderUInt32(descriptors, at: start + 8) * blockSize
    let blockBitmap = blockBitmapOffset..<(blockBitmapOffset + blockSize)
    let bitmap = bitmapOffset..<(bitmapOffset + blockSize)
    let table = tableOffset..<(tableOffset + UInt64(tableBytes))
    for range in [blockBitmap, bitmap, table] {
      guard range.upperBound <= size,
        !metadataRanges.contains(where: { $0.overlaps(range) })
      else { throw invalid }
      metadataRanges.append(range)
    }
    tables.append((bitmap, table))
  }

  for (group, ranges) in tables.enumerated() {
    let bitmap = try readBuilderImage(image, at: ranges.bitmap.lowerBound, count: Int(blockSize))
    var table = try readBuilderImage(image, at: ranges.table.lowerBound, count: tableBytes)
    var changed = false
    for slot in 0..<Int(inodesPerGroup) {
      let inode = slot * inodeSize
      let baseTimes = (inode + 0x08)..<(inode + 0x18) // atime, ctime, mtime, dtime
      let extraTimes = (inode + 0x84)..<(inode + 0x98) // extra timestamps and crtime
      let dtime = inode + 0x14
      let allocated = bitmap[slot / 8] & (UInt8(1) << (slot % 8)) != 0
      if builderUInt32(table, at: dtime) != 0 {
        // A deleted entry from this formatter is free and carries only i_dtime.
        guard !allocated, group != 0 || slot >= 10,
          table[inode..<dtime].allSatisfy({ $0 == 0 }),
          table[(dtime + 4)..<(inode + inodeSize)].allSatisfy({ $0 == 0 })
        else { throw invalid }
      }
      if !table[baseTimes].allSatisfy({ $0 == 0 }) || !table[extraTimes].allSatisfy({ $0 == 0 }) {
        table.resetBytes(in: baseTimes)
        table.resetBytes(in: extraTimes)
        changed = true
      }
    }
    if changed {
      try image.seek(toOffset: ranges.table.lowerBound)
      try image.write(contentsOf: table)
    }
  }
}

private func builderUInt32(_ bytes: Data, at offset: Int) -> UInt64 {
  bytes.withUnsafeBytes { buffer in
    UInt64(UInt32(littleEndian: buffer.loadUnaligned(fromByteOffset: offset, as: UInt32.self)))
  }
}

enum BoundaryPolicyBuilderFilesystemError: Error, Equatable {
  case invalidImage
  case unsupportedProfile
}
