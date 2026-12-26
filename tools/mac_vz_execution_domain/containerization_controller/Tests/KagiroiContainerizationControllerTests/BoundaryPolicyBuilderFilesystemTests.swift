import ContainerizationEXT4
import CryptoKit
import Foundation
import XCTest
@testable import KagiroiContainerizationBootInputDiagnostic
@testable import KagiroiContainerizationExecutionBindingDiagnostic

final class BoundaryPolicyBuilderFilesystemTests: XCTestCase {
  func testFixedCheckerBuilderRejectsOldImageAndWrongManifest() {
    let digest = "sha256:6da589d4dcdc2f2fcda2dc2b989d4f3699fafbd8cab84bb6c6a69ea94b272793"
    let oldDigest = "sha256:f9aa2c59c330bf2ee1fd912e8b175e1f1646c578fb55a2f1e1f3120b2426dcad"
    let index = "sha256:86463c9df0bd784fab4c7dc88e7dc2e157d6c76ef2c70494c1f12a6702316a46"
    let size: UInt64 = 6_442_450_944
    var record: [String: Any] = [
      "containerization_version": "0.42.0",
      "containerization_revision": "c0185aea5c04fcd4d1cfe9359e0066a380835403",
      "image_reference": "docker.io/linuxkit/kernel@\(index)",
      "image_index_digest": index,
      "image_arm64_manifest_digest":
        "sha256:aa04a0a0a6965f4d2494c8a083b6ddc5ef1a26590a3faeb78a6aeb811899f623",
      "image_store_digest": index,
      "image_store_relative_name": "image-store",
      "rootfs_relative_name": "builder-rootfs.ext4",
      "rootfs_digest": digest,
      "rootfs_size_bytes": NSNumber(value: size),
      "rootfs_capacity_bytes": NSNumber(value: size),
    ]
    XCTAssertTrue(executionBoundaryPolicyBuilderIdentityIsCanonical(record, digest: digest, size: size))
    XCTAssertFalse(executionBoundaryPolicyBuilderIdentityIsCanonical(record, digest: digest, size: size - 1))
    record["rootfs_digest"] = oldDigest
    XCTAssertFalse(executionBoundaryPolicyBuilderIdentityIsCanonical(record, digest: oldDigest, size: size))
    record["rootfs_digest"] = digest
    record["image_arm64_manifest_digest"] = index
    XCTAssertFalse(executionBoundaryPolicyBuilderIdentityIsCanonical(record, digest: digest, size: size))
  }

  func testIndependentFormatterOutputsHaveTheSameDigestAfterNormalization() throws {
    try withImages { first, second in
      try format(first)
      try format(second)
      XCTAssertNotEqual(try digest(first), try digest(second))

      try normalizeBoundaryPolicyBuilderFilesystem(at: first)
      try normalizeBoundaryPolicyBuilderFilesystem(at: second)
      try assertIdenticalImages(first, second)
      let reader = try EXT4.EXT4Reader(blockDevice: .init(first))
      _ = try reader.stat(.init("/"))
    }
  }

  func testDeletedInodeTimeIsZeroedAndOtherFileDataStillExists() throws {
    try withImages { first, second in
      try format(first, deletingFile: true)
      try format(second, deletingFile: true)
      let firstOffset = try deletedInodeTimeOffset(first)
      let secondOffset = try deletedInodeTimeOffset(second)
      // Force a different deletion time even when both formatters ran in one second.
      let secondImage = try FileHandle(forUpdating: second)
      try secondImage.seek(toOffset: secondOffset)
      try secondImage.write(contentsOf: Data([1, 0, 0, 0]))
      try secondImage.close()

      try normalizeBoundaryPolicyBuilderFilesystem(at: first)
      try normalizeBoundaryPolicyBuilderFilesystem(at: second)
      let firstImage = try FileHandle(forReadingFrom: first)
      defer { try? firstImage.close() }
      try firstImage.seek(toOffset: firstOffset)
      XCTAssertEqual(try firstImage.read(upToCount: 4), Data(repeating: 0, count: 4))
      try assertIdenticalImages(first, second)
      let reader = try EXT4.EXT4Reader(blockDevice: .init(first))
      _ = try reader.stat(.init("/kept"))
      XCTAssertThrowsError(try reader.stat(.init("/deleted")))
    }
  }

  func testRefusesUnexpectedJournalFeatureWithoutChangingBytes() throws {
    try withImages { image, _ in
      try format(image)
      do {
        let file = try FileHandle(forUpdating: image)
        defer { try? file.close() }
        try file.seek(toOffset: 1024 + 0x5c)
        try file.write(contentsOf: Data([0x0c]))
      }
      let before = try digest(image)
      XCTAssertThrowsError(try normalizeBoundaryPolicyBuilderFilesystem(at: image)) {
        XCTAssertEqual($0 as? BoundaryPolicyBuilderFilesystemError, .unsupportedProfile)
      }
      XCTAssertEqual(try digest(image), before)
    }
  }

  private func format(_ url: URL, deletingFile: Bool = false) throws {
    let formatter = try EXT4.Formatter(.init(url.path))
    if deletingFile {
      let fileMode = EXT4.Inode.Mode(.S_IFREG, 0o600)
      try formatter.create(path: .init("/kept"), mode: fileMode)
      try formatter.create(path: .init("/deleted"), mode: fileMode)
      try formatter.unlink(path: .init("/deleted"))
    }
    try formatter.close()
    try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: url.path)
  }

  // Small single-group fixture. Its first ordinary files occupy slots 11+
  // in the 256-byte inode table. The deleted entry has a nonzero i_dtime.
  private func deletedInodeTimeOffset(_ url: URL) throws -> UInt64 {
    let image = try FileHandle(forReadingFrom: url)
    defer { try? image.close() }
    try image.seek(toOffset: 4096 + 8)
    let pointer = try XCTUnwrap(image.read(upToCount: 4))
    let table = pointer.withUnsafeBytes {
      UInt64(UInt32(littleEndian: $0.loadUnaligned(as: UInt32.self))) * 4096
    }
    var offsets: [UInt64] = []
    for slot in UInt64(10)..<16 {
      let offset = table + slot * 256 + 0x14
      try image.seek(toOffset: offset)
      if let timestamp = try image.read(upToCount: 4), timestamp.contains(where: { $0 != 0 }) {
        offsets.append(offset)
      }
    }
    XCTAssertEqual(offsets.count, 1)
    return try XCTUnwrap(offsets.first)
  }

  private func digest(_ url: URL) throws -> SHA256.Digest {
    SHA256.hash(data: try Data(contentsOf: url, options: .mappedIfSafe))
  }

  private func assertIdenticalImages(_ first: URL, _ second: URL) throws {
    let left = try Data(contentsOf: first, options: .mappedIfSafe)
    let right = try Data(contentsOf: second, options: .mappedIfSafe)
    XCTAssertEqual(left.count, right.count)
    if left != right {
      let mismatches = zip(left, right).enumerated().lazy.filter { $0.element.0 != $0.element.1 }
      XCTFail("First differing byte offsets: \(mismatches.prefix(16).map(\.offset))")
    }
  }

  private func withImages(_ body: (URL, URL) throws -> Void) throws {
    let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    try FileManager.default.createDirectory(
      at: root, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
    defer { try? FileManager.default.removeItem(at: root) }
    try body(root.appendingPathComponent("first.ext4"), root.appendingPathComponent("second.ext4"))
  }
}
