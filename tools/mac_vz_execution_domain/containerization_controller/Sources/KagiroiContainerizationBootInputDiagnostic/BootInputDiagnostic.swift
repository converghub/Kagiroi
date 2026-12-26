import Containerization
import ContainerizationArchive
import ContainerizationEXT4
import CryptoKit
import Darwin
import Foundation

private let kernelURLString =
  "https://github.com/kata-containers/kata-containers/releases/download/3.32.0/kata-static-3.32.0-arm64.tar.zst"
private let kernelArchiveSHA256 = "8736c054d9223974735394f822000823baef509e1c33405ec798240fa9b6e4b5"
private let kernelArchiveMember = "opt/kata/share/kata-containers/vmlinux-6.18.35-197-debug"
private let vminitIndexDigest =
  "sha256:cde8a93f9861c664bf2b74b4e2893cf877680806f12e7e989eb9c51b2f2e93bf"
private let vminitArm64V8ManifestDigest =
  "sha256:71f6c228becbb32398ee44b8569249524722c2e11030f61cc7a5673695e5a422"
private let vminitReference =
  "ghcr.io/apple/containerization/vminit@sha256:cde8a93f9861c664bf2b74b4e2893cf877680806f12e7e989eb9c51b2f2e93bf"
private let kernelArchiveResponseCapBytes: Int64 = 900 * 1024 * 1024
private let kernelArchiveDecompressedCapBytes: UInt64 = 6 * 1024 * 1024 * 1024
private let initfsCapacityBytes: UInt64 = 512 * 1024 * 1024
private let retentionLimitBytes: UInt64 = 1024 * 1024 * 1024
private let ioChunkSize = 1024 * 1024
private let containerizationVersion = "0.42.0"
private let containerizationRevision = "c0185aea5c04fcd4d1cfe9359e0066a380835403"
private let boundaryPolicyBuilderInputMode = "--boundary-policy-builder-input"
private let builderReference =
  "docker.io/linuxkit/kernel@sha256:86463c9df0bd784fab4c7dc88e7dc2e157d6c76ef2c70494c1f12a6702316a46"
private let builderIndexDigest =
  "sha256:86463c9df0bd784fab4c7dc88e7dc2e157d6c76ef2c70494c1f12a6702316a46"
private let builderArm64ManifestDigest =
  "sha256:aa04a0a0a6965f4d2494c8a083b6ddc5ef1a26590a3faeb78a6aeb811899f623"
private let builderRootfsCapacityBytes: UInt64 = 6 * 1024 * 1024 * 1024
private let builderRetentionLimitBytes: UInt64 = 8 * 1024 * 1024 * 1024
private let boundaryPolicyBuilderRootfsDigest =
  "sha256:6da589d4dcdc2f2fcda2dc2b989d4f3699fafbd8cab84bb6c6a69ea94b272793"

private let builderInputSchema = "kagiroi.containerization.boundary_policy_builder_input.v1"
private let builderInputRole = "diagnostic_boundary_policy_builder_input"
private let builderInputRecordName = "boundary-policy-builder-input.json"

private enum MaterializationError: Error {
  case invalidRoot
  case pathProbe
  case parentInvalid
  case archiveDigestMismatch
  case archiveEntryInvalid
  case imageDigestMismatch
  case manifestDigestMismatch
  case platformMismatch
  case initfsInvalid
  case builderDigestMismatch
  case outputInvalid
  case inventoryTooLarge
  case publishFailed
  case cleanupFailed
}

private struct FileMetadata {
  let fileType: mode_t
  let mode: mode_t
  let owner: uid_t
  let links: nlink_t
  let logicalSize: UInt64
  let allocatedSize: UInt64

  var isDirectory: Bool { fileType == S_IFDIR }
  var isRegular: Bool { fileType == S_IFREG }
  var isSymlink: Bool { fileType == S_IFLNK }
}

private struct Inventory {
  var logicalSize: UInt64 = 0
  var allocatedSize: UInt64 = 0
}

private struct DigestAndSize {
  let digest: String
  let size: UInt64
  let allocatedSize: UInt64
}

private struct MaterializationRecord: Codable {
  let schemaVersion: String
  let role: String
  let kernelRelativeName: String
  let kernelDigest: String
  let kernelSizeBytes: UInt64
  let kernelAllocatedBytes: UInt64
  let initfsRelativeName: String
  let initfsDigest: String
  let initfsSizeBytes: UInt64
  let initfsAllocatedBytes: UInt64
  let imageStoreRelativeName: String
  let imageStoreDigest: String
  let imageStoreSizeBytes: UInt64
  let imageStoreAllocatedBytes: UInt64
  let upstreamKernelURL: String
  let upstreamArchiveSHA256: String
  let upstreamArchiveMember: String
  let upstreamVminitIndexDigest: String
  let upstreamVminitArm64V8ManifestDigest: String
  let runtime: Bool
  let acceptanceEligible: Bool
  let releaseProof: Bool
  let directMerge: Bool

  enum CodingKeys: String, CodingKey {
    case schemaVersion = "schema_version"
    case role
    case kernelRelativeName = "kernel_relative_name"
    case kernelDigest = "kernel_digest"
    case kernelSizeBytes = "kernel_size_bytes"
    case kernelAllocatedBytes = "kernel_allocated_bytes"
    case initfsRelativeName = "initfs_relative_name"
    case initfsDigest = "initfs_digest"
    case initfsSizeBytes = "initfs_size_bytes"
    case initfsAllocatedBytes = "initfs_allocated_bytes"
    case imageStoreRelativeName = "image_store_relative_name"
    case imageStoreDigest = "image_store_digest"
    case imageStoreSizeBytes = "image_store_size_bytes"
    case imageStoreAllocatedBytes = "image_store_allocated_bytes"
    case upstreamKernelURL = "upstream_kernel_url"
    case upstreamArchiveSHA256 = "upstream_archive_sha256"
    case upstreamArchiveMember = "upstream_archive_member"
    case upstreamVminitIndexDigest = "upstream_vminit_index_digest"
    case upstreamVminitArm64V8ManifestDigest = "upstream_vminit_arm64_v8_manifest_digest"
    case runtime
    case acceptanceEligible = "acceptance_eligible"
    case releaseProof = "release_proof"
    case directMerge = "direct_merge"
  }
}

private struct BuilderInputRecord: Codable {
  let schemaVersion: String
  let role: String
  let containerizationVersion: String
  let containerizationRevision: String
  let imageReference: String
  let imageIndexDigest: String
  let imageArm64ManifestDigest: String
  let rootfsRelativeName: String
  let rootfsDigest: String
  let rootfsSizeBytes: UInt64
  let rootfsAllocatedBytes: UInt64
  let rootfsCapacityBytes: UInt64
  let imageStoreRelativeName: String
  let imageStoreDigest: String
  let imageStoreSizeBytes: UInt64
  let imageStoreAllocatedBytes: UInt64
  let runtime: Bool
  let acceptanceEligible: Bool
  let releaseProof: Bool
  let directMerge: Bool

  enum CodingKeys: String, CodingKey {
    case schemaVersion = "schema_version"
    case role
    case containerizationVersion = "containerization_version"
    case containerizationRevision = "containerization_revision"
    case imageReference = "image_reference"
    case imageIndexDigest = "image_index_digest"
    case imageArm64ManifestDigest = "image_arm64_manifest_digest"
    case rootfsRelativeName = "rootfs_relative_name"
    case rootfsDigest = "rootfs_digest"
    case rootfsSizeBytes = "rootfs_size_bytes"
    case rootfsAllocatedBytes = "rootfs_allocated_bytes"
    case rootfsCapacityBytes = "rootfs_capacity_bytes"
    case imageStoreRelativeName = "image_store_relative_name"
    case imageStoreDigest = "image_store_digest"
    case imageStoreSizeBytes = "image_store_size_bytes"
    case imageStoreAllocatedBytes = "image_store_allocated_bytes"
    case runtime
    case acceptanceEligible = "acceptance_eligible"
    case releaseProof = "release_proof"
    case directMerge = "direct_merge"
  }
}

private func metadata(at url: URL) throws -> FileMetadata {
  var info = stat()
  let result = url.path.withCString { lstat($0, &info) }
  guard result == 0, info.st_blocks >= 0 else { throw MaterializationError.pathProbe }
  return FileMetadata(
    fileType: info.st_mode & S_IFMT,
    mode: info.st_mode & 0o7777,
    owner: info.st_uid,
    links: info.st_nlink,
    logicalSize: UInt64(info.st_size),
    allocatedSize: UInt64(info.st_blocks) * 512
  )
}

private func isAbsent(_ url: URL) throws -> Bool {
  var info = stat()
  let result = url.path.withCString { lstat($0, &info) }
  if result == 0 { return false }
  guard errno == ENOENT else { throw MaterializationError.pathProbe }
  return true
}

private func validateParent(_ parent: URL) throws {
  var cursor = URL(fileURLWithPath: "/", isDirectory: true)
  for component in parent.path.split(separator: "/") {
    cursor.appendPathComponent(String(component), isDirectory: true)
    let entry = try metadata(at: cursor)
    guard entry.isDirectory, !entry.isSymlink else { throw MaterializationError.parentInvalid }
  }
  let entry = try metadata(at: parent)
  guard entry.isDirectory, entry.owner == geteuid(), entry.mode & 0o022 == 0 else {
    throw MaterializationError.parentInvalid
  }
}

private func validateOwnedDirectory(_ url: URL, mode: mode_t) throws {
  let entry = try metadata(at: url)
  guard entry.isDirectory, !entry.isSymlink, entry.owner == geteuid(), entry.mode == mode else {
    throw MaterializationError.outputInvalid
  }
}

private func writePrivateData(_ data: Data, to url: URL) throws {
  try data.write(to: url, options: .withoutOverwriting)
  try FileManager.default.setAttributes(
    [.posixPermissions: NSNumber(value: 0o600)], ofItemAtPath: url.path
  )
}

private func digestFile(_ url: URL) throws -> DigestAndSize {
  let handle = try FileHandle(forReadingFrom: url)
  var hasher = SHA256()
  var size: UInt64 = 0
  do {
    while let data = try handle.read(upToCount: ioChunkSize), !data.isEmpty {
      hasher.update(data: data)
      size += UInt64(data.count)
    }
    try handle.close()
  } catch {
    try? handle.close()
    throw error
  }
  return DigestAndSize(
    digest: "sha256:" + hasher.finalize().map { String(format: "%02x", $0) }.joined(),
    size: size,
    allocatedSize: try metadata(at: url).allocatedSize
  )
}

private func downloadArchive(to url: URL) async throws {
  let expectedSize = try await downloadBoundedHTTPArchive(
    from: kernelURLString, to: url, maxBytes: UInt64(kernelArchiveResponseCapBytes)
  )
  let archive = try metadata(at: url)
  guard archive.isRegular, archive.owner == geteuid(), archive.mode == 0o600,
    archive.links == 1, archive.logicalSize == expectedSize,
    archive.logicalSize > 0, archive.logicalSize <= UInt64(kernelArchiveResponseCapBytes)
  else { throw MaterializationError.outputInvalid }
}

private func readArchiveMember(
  from archiveURL: URL, path: String
) throws -> (WriteEntry, Data) {
  let handle = try FileHandle(forReadingFrom: archiveURL)
  defer { try? handle.close() }
  let reader = try ArchiveReader(
    format: .gnutar, filter: .none, fileHandle: handle
  )
  return try reader.extractFile(path: path)
}

func canonicalArchiveMemberPath(_ path: String) -> String? {
  guard !path.isEmpty, !path.hasPrefix("/") else { return nil }
  let components = path.split(separator: "/", omittingEmptySubsequences: false)
  guard
    !components.contains(where: {
      $0.isEmpty || $0 == ".." || ($0 == "." && components.first != ".")
    })
  else { return nil }
  let standardized = URL(fileURLWithPath: "/" + path).standardizedFileURL.path
  guard standardized.hasPrefix("/"), standardized != "/" else { return nil }
  return String(standardized.dropFirst())
}

func oneHopArchiveTargetPath(sourceMember: String, relativeTarget: String) -> String? {
  guard let sourceMember = canonicalArchiveMemberPath(sourceMember),
    let relativeTarget = canonicalArchiveMemberPath(relativeTarget)
  else { return nil }
  let sourceURL = URL(fileURLWithPath: "/" + sourceMember)
  let sourceParent = sourceURL.deletingLastPathComponent()
  let targetURL = sourceParent.appendingPathComponent(relativeTarget).standardizedFileURL
  guard targetURL.deletingLastPathComponent().path == sourceParent.path,
    targetURL.path != sourceURL.path
  else { return nil }
  return canonicalArchiveMemberPath(String(targetURL.path.dropFirst()))
}

private func extractKernel(from archiveURL: URL, to kernelURL: URL) throws {
  guard let member = canonicalArchiveMemberPath(kernelArchiveMember) else {
    throw MaterializationError.archiveEntryInvalid
  }
  let (entry, data) = try readArchiveMember(from: archiveURL, path: member)
  guard canonicalArchiveMemberPath(entry.path ?? "") == member else {
    throw MaterializationError.archiveEntryInvalid
  }
  if entry.fileType == .regular {
    guard entry.symlinkTarget == nil, entry.hardlink == nil,
      entry.size == Int64(data.count), !data.isEmpty
    else { throw MaterializationError.archiveEntryInvalid }
    try writePrivateData(data, to: kernelURL)
    return
  }
  guard entry.fileType == .symbolicLink, entry.hardlink == nil,
    let target = entry.symlinkTarget,
    let relativeTarget = canonicalArchiveMemberPath(target)
  else { throw MaterializationError.archiveEntryInvalid }
  guard
    let targetMember = oneHopArchiveTargetPath(
      sourceMember: member, relativeTarget: relativeTarget
    )
  else { throw MaterializationError.archiveEntryInvalid }
  let (targetEntry, targetData) = try readArchiveMember(
    from: archiveURL, path: targetMember
  )
  guard canonicalArchiveMemberPath(targetEntry.path ?? "") == targetMember,
    targetEntry.fileType == .regular,
    targetEntry.symlinkTarget == nil,
    targetEntry.hardlink == nil,
    targetEntry.size == Int64(targetData.count), !targetData.isEmpty
  else { throw MaterializationError.archiveEntryInvalid }
  try writePrivateData(targetData, to: kernelURL)
}

private func cleanupTar(_ url: URL) throws {
  guard try !isAbsent(url) else { return }
  do {
    try FileManager.default.removeItem(at: url)
  } catch {
    throw MaterializationError.cleanupFailed
  }
  guard try isAbsent(url) else { throw MaterializationError.cleanupFailed }
}

private func materializeInitfs(in staging: URL) async throws -> (URL, String, Inventory) {
  let imageStoreURL = staging.appendingPathComponent("image-store", isDirectory: true)
  guard try isAbsent(imageStoreURL) else { throw MaterializationError.outputInvalid }
  try FileManager.default.createDirectory(
    at: imageStoreURL,
    withIntermediateDirectories: false,
    attributes: [.posixPermissions: NSNumber(value: 0o700)]
  )
  try validateOwnedDirectory(imageStoreURL, mode: 0o700)
  let imageStore = try ImageStore(path: imageStoreURL)
  let platform = SystemPlatform.linuxArm.ociPlatform()
  let image = try await imageStore.pull(reference: vminitReference, platform: platform)
  guard image.digest == vminitIndexDigest else { throw MaterializationError.imageDigestMismatch }
  let descriptor = try await image.descriptor(for: platform)
  guard descriptor.digest == vminitArm64V8ManifestDigest else {
    throw MaterializationError.manifestDigestMismatch
  }
  guard let descriptorPlatform = descriptor.platform,
    descriptorPlatform.os == "linux",
    descriptorPlatform.architecture == "arm64",
    (descriptorPlatform.variant ?? "v8") == "v8"
  else { throw MaterializationError.platformMismatch }
  let initfsURL = staging.appendingPathComponent("initfs.ext4")
  guard try isAbsent(initfsURL) else { throw MaterializationError.outputInvalid }
  _ = try await InitImage(image: image).initBlock(at: initfsURL, for: .linuxArm)
  try FileManager.default.setAttributes(
    [.posixPermissions: NSNumber(value: 0o600)], ofItemAtPath: initfsURL.path
  )
  let initfs = try metadata(at: initfsURL)
  guard initfs.isRegular,
    initfs.owner == geteuid(),
    initfs.mode == 0o600,
    initfs.links == 1,
    initfs.logicalSize == initfsCapacityBytes
  else { throw MaterializationError.initfsInvalid }
  let storeInventory = try inventory(at: imageStoreURL)
  return (initfsURL, image.digest, storeInventory)
}

private func inventory(at root: URL) throws -> Inventory {
  func walk(_ url: URL, _ result: inout Inventory) throws {
    let entry = try metadata(at: url)
    guard entry.owner == geteuid(), !entry.isSymlink else {
      throw MaterializationError.outputInvalid
    }
    guard entry.isDirectory || (entry.isRegular && entry.links == 1) else {
      throw MaterializationError.outputInvalid
    }
    result.logicalSize += entry.logicalSize
    result.allocatedSize += entry.allocatedSize
    if entry.isDirectory {
      for child in try FileManager.default.contentsOfDirectory(
        at: url, includingPropertiesForKeys: nil)
      {
        try walk(child, &result)
      }
    }
  }
  var result = Inventory()
  try walk(root, &result)
  return result
}

private func validateOutputNames(in staging: URL) throws {
  let expected = ["image-store", "initfs.ext4", "kernel", "materialization.json"]
  let entries = try FileManager.default.contentsOfDirectory(
    at: staging, includingPropertiesForKeys: nil)
  let names = entries.map(\.lastPathComponent).sorted()
  guard names == expected else { throw MaterializationError.outputInvalid }
}

private func writeRecord(
  at url: URL,
  kernel: DigestAndSize,
  initfs: DigestAndSize,
  imageStoreDigest: String,
  imageStore: Inventory
) throws {
  let record = MaterializationRecord(
    schemaVersion: "kagiroi.containerization.boot_input_materialization.v1",
    role: "diagnostic_input_materialization",
    kernelRelativeName: "kernel",
    kernelDigest: kernel.digest,
    kernelSizeBytes: kernel.size,
    kernelAllocatedBytes: kernel.allocatedSize,
    initfsRelativeName: "initfs.ext4",
    initfsDigest: initfs.digest,
    initfsSizeBytes: initfs.size,
    initfsAllocatedBytes: initfs.allocatedSize,
    imageStoreRelativeName: "image-store",
    imageStoreDigest: imageStoreDigest,
    imageStoreSizeBytes: imageStore.logicalSize,
    imageStoreAllocatedBytes: imageStore.allocatedSize,
    upstreamKernelURL: kernelURLString,
    upstreamArchiveSHA256: kernelArchiveSHA256,
    upstreamArchiveMember: kernelArchiveMember,
    upstreamVminitIndexDigest: vminitIndexDigest,
    upstreamVminitArm64V8ManifestDigest: vminitArm64V8ManifestDigest,
    runtime: false,
    acceptanceEligible: false,
    releaseProof: false,
    directMerge: false
  )
  let encoder = JSONEncoder()
  encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
  let data = try encoder.encode(record)
  try writePrivateData(data, to: url)
}

private func removeHeldStaging(_ staging: URL, parent: URL) throws {
  try validateParent(parent)
  try validateOwnedDirectory(staging, mode: 0o700)
  try FileManager.default.removeItem(at: staging)
  guard try isAbsent(staging) else { throw MaterializationError.cleanupFailed }
}

private func publish(staging: URL, root: URL, parent: URL) throws {
  try validateParent(parent)
  try validateOwnedDirectory(staging, mode: 0o700)
  guard try isAbsent(root) else { throw MaterializationError.outputInvalid }
  let result = staging.path.withCString { source in
    root.path.withCString { destination in
      renameatx_np(AT_FDCWD, source, AT_FDCWD, destination, UInt32(RENAME_EXCL))
    }
  }
  guard result == 0 else { throw MaterializationError.publishFailed }
  guard try isAbsent(staging) else { throw MaterializationError.outputInvalid }
}

func canonicalBootInputOutputRoot(_ rawRoot: String) -> URL? {
  guard rawRoot.hasPrefix("/"), !rawRoot.isEmpty else { return nil }
  let root = URL(fileURLWithPath: rawRoot, isDirectory: true)
  guard root.path != "/", root.path == root.standardizedFileURL.path else { return nil }
  return root
}

func builderInputIdentityIsCanonical(
  reference: String,
  indexDigest: String,
  manifestDigest: String,
  platformOS: String,
  platformArchitecture: String,
  platformVariant: String?,
  schemaVersion: String,
  role: String,
  rootfsRelativeName: String,
  imageStoreRelativeName: String,
  capacityInBytes: UInt64,
  runtime: Bool,
  acceptanceEligible: Bool,
  releaseProof: Bool,
  directMerge: Bool
) -> Bool {
  reference == builderReference
    && indexDigest == builderIndexDigest
    && manifestDigest == builderArm64ManifestDigest
    && platformOS == "linux"
    && platformArchitecture == "arm64"
    && (platformVariant ?? "v8") == "v8"
    && schemaVersion == builderInputSchema
    && role == builderInputRole
    && rootfsRelativeName == "builder-rootfs.ext4"
    && imageStoreRelativeName == "image-store"
    && capacityInBytes == builderRootfsCapacityBytes
    && !runtime
    && !acceptanceEligible
    && !releaseProof
    && !directMerge
}

private func materialize(to root: URL) async throws {
  let parent = root.deletingLastPathComponent()
  try validateParent(parent)
  guard try isAbsent(root) else { throw MaterializationError.outputInvalid }
  let staging = parent.appendingPathComponent(
    ".kagiroi-containerization-boot-input-\(UUID().uuidString).staging",
    isDirectory: true
  )
  guard try isAbsent(staging) else { throw MaterializationError.outputInvalid }
  try FileManager.default.createDirectory(
    at: staging,
    withIntermediateDirectories: false,
    attributes: [.posixPermissions: NSNumber(value: 0o700)]
  )
  try validateOwnedDirectory(staging, mode: 0o700)
  var heldStaging: URL? = staging
  do {
    let archiveURL = staging.appendingPathComponent("kernel.tar.zst")
    let tarURL = staging.appendingPathComponent("kernel.tar")
    let kernelURL = staging.appendingPathComponent("kernel")
    try await downloadArchive(to: archiveURL)
    let archiveDigest = try digestFile(archiveURL)
    guard archiveDigest.digest == "sha256:" + kernelArchiveSHA256 else {
      throw MaterializationError.archiveDigestMismatch
    }
    do {
      let written = try boundedZstdDecompressArchive(
        from: archiveURL, to: tarURL, maxOutputBytes: kernelArchiveDecompressedCapBytes
      )
      let tar = try metadata(at: tarURL)
      guard tar.isRegular, tar.owner == geteuid(), tar.mode == 0o600,
        tar.links == 1, written > 0,
        written <= kernelArchiveDecompressedCapBytes, tar.logicalSize == written
      else { throw MaterializationError.outputInvalid }
    } catch {
      do { try cleanupTar(tarURL) } catch { throw MaterializationError.cleanupFailed }
      throw error
    }
    do {
      try extractKernel(from: tarURL, to: kernelURL)
    } catch {
      do { try cleanupTar(tarURL) } catch { throw MaterializationError.cleanupFailed }
      throw error
    }
    try FileManager.default.removeItem(at: tarURL)
    guard try isAbsent(tarURL) else { throw MaterializationError.outputInvalid }
    try FileManager.default.removeItem(at: archiveURL)
    guard try isAbsent(archiveURL) else { throw MaterializationError.outputInvalid }
    let kernel = try digestFile(kernelURL)
    let (initfsURL, imageStoreDigest, imageStore) = try await materializeInitfs(in: staging)
    let initfs = try digestFile(initfsURL)
    let recordURL = staging.appendingPathComponent("materialization.json")
    try writeRecord(
      at: recordURL,
      kernel: kernel,
      initfs: initfs,
      imageStoreDigest: imageStoreDigest,
      imageStore: imageStore
    )
    try validateOutputNames(in: staging)
    let finalInventory = try inventory(at: staging)
    guard finalInventory.logicalSize <= retentionLimitBytes,
      finalInventory.allocatedSize <= retentionLimitBytes
    else { throw MaterializationError.inventoryTooLarge }
    try publish(staging: staging, root: root, parent: parent)
    heldStaging = nil
  } catch {
    if let heldStaging {
      do {
        try removeHeldStaging(heldStaging, parent: parent)
      } catch {
        throw MaterializationError.cleanupFailed
      }
    }
    throw error
  }
}

private func validateBuilderInputNames(in staging: URL) throws {
  let expected = ["builder-rootfs.ext4", "image-store", builderInputRecordName].sorted()
  let entries = try FileManager.default.contentsOfDirectory(
    at: staging,
    includingPropertiesForKeys: nil
  )
  guard entries.map(\.lastPathComponent).sorted() == expected else {
    throw MaterializationError.outputInvalid
  }
}

private func writeBuilderInputRecord(
  at url: URL,
  rootfs: DigestAndSize,
  imageStore: Inventory
) throws {
  let record = BuilderInputRecord(
    schemaVersion: builderInputSchema,
    role: builderInputRole,
    containerizationVersion: containerizationVersion,
    containerizationRevision: containerizationRevision,
    imageReference: builderReference,
    imageIndexDigest: builderIndexDigest,
    imageArm64ManifestDigest: builderArm64ManifestDigest,
    rootfsRelativeName: "builder-rootfs.ext4",
    rootfsDigest: rootfs.digest,
    rootfsSizeBytes: rootfs.size,
    rootfsAllocatedBytes: rootfs.allocatedSize,
    rootfsCapacityBytes: builderRootfsCapacityBytes,
    imageStoreRelativeName: "image-store",
    imageStoreDigest: builderIndexDigest,
    imageStoreSizeBytes: imageStore.logicalSize,
    imageStoreAllocatedBytes: imageStore.allocatedSize,
    runtime: false,
    acceptanceEligible: false,
    releaseProof: false,
    directMerge: false
  )
  let encoder = JSONEncoder()
  encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
  try writePrivateData(try encoder.encode(record), to: url)
}

private func materializeBuilderInput(to root: URL) async throws {
  let parent = root.deletingLastPathComponent()
  try validateParent(parent)
  guard try isAbsent(root) else { throw MaterializationError.outputInvalid }

  let staging = parent.appendingPathComponent(
    ".kagiroi-containerization-boundary-policy-builder-input-\(UUID().uuidString).staging",
    isDirectory: true
  )
  guard try isAbsent(staging) else { throw MaterializationError.outputInvalid }
  try FileManager.default.createDirectory(
    at: staging,
    withIntermediateDirectories: false,
    attributes: [.posixPermissions: NSNumber(value: 0o700)]
  )
  try validateOwnedDirectory(staging, mode: 0o700)
  var heldStaging: URL? = staging
  do {
    let imageStoreURL = staging.appendingPathComponent("image-store", isDirectory: true)
    guard try isAbsent(imageStoreURL) else { throw MaterializationError.outputInvalid }
    try FileManager.default.createDirectory(
      at: imageStoreURL,
      withIntermediateDirectories: false,
      attributes: [.posixPermissions: NSNumber(value: 0o700)]
    )
    try validateOwnedDirectory(imageStoreURL, mode: 0o700)

    let imageStore = try ImageStore(path: imageStoreURL)
    let platform = SystemPlatform.linuxArm.ociPlatform()
    let image = try await imageStore.pull(reference: builderReference, platform: platform)
    guard image.digest == builderIndexDigest else {
      throw MaterializationError.imageDigestMismatch
    }
    let descriptor = try await image.descriptor(for: platform)
    guard descriptor.digest == builderArm64ManifestDigest,
      let descriptorPlatform = descriptor.platform,
      builderInputIdentityIsCanonical(
        reference: image.reference,
        indexDigest: image.digest,
        manifestDigest: descriptor.digest,
        platformOS: descriptorPlatform.os,
        platformArchitecture: descriptorPlatform.architecture,
        platformVariant: descriptorPlatform.variant,
        schemaVersion: builderInputSchema,
        role: builderInputRole,
        rootfsRelativeName: "builder-rootfs.ext4",
        imageStoreRelativeName: "image-store",
        capacityInBytes: builderRootfsCapacityBytes,
        runtime: false,
        acceptanceEligible: false,
        releaseProof: false,
        directMerge: false
      )
    else { throw MaterializationError.platformMismatch }

    let rootfsURL = staging.appendingPathComponent("builder-rootfs.ext4")
    guard try isAbsent(rootfsURL) else { throw MaterializationError.outputInvalid }
    let unpacker = EXT4Unpacker(capacityInBytes: builderRootfsCapacityBytes)
    _ = try await unpacker.unpack(image, for: platform, at: rootfsURL)
    try FileManager.default.setAttributes(
      [.posixPermissions: NSNumber(value: 0o600)],
      ofItemAtPath: rootfsURL.path
    )
    try normalizeBoundaryPolicyBuilderFilesystem(at: rootfsURL)
    let rootfsMetadata = try metadata(at: rootfsURL)
    guard rootfsMetadata.isRegular,
      rootfsMetadata.owner == geteuid(),
      rootfsMetadata.mode == 0o600,
      rootfsMetadata.links == 1,
      rootfsMetadata.logicalSize >= builderRootfsCapacityBytes
    else { throw MaterializationError.outputInvalid }
    do {
      let reader = try EXT4.EXT4Reader(blockDevice: .init(rootfsURL))
      _ = try reader.stat(.init("/"))
    }
    let rootfs = try digestFile(rootfsURL)
    guard rootfs.size == rootfsMetadata.logicalSize,
      rootfs.allocatedSize == rootfsMetadata.allocatedSize
    else { throw MaterializationError.outputInvalid }

    let imageStoreInventory = try inventory(at: imageStoreURL)
    guard rootfs.digest == boundaryPolicyBuilderRootfsDigest,
      rootfs.size == builderRootfsCapacityBytes
    else { throw MaterializationError.builderDigestMismatch }
    let recordURL = staging.appendingPathComponent(builderInputRecordName)
    try writeBuilderInputRecord(
      at: recordURL,
      rootfs: rootfs,
      imageStore: imageStoreInventory
    )
    try validateBuilderInputNames(in: staging)
    let finalInventory = try inventory(at: staging)
    guard finalInventory.logicalSize <= builderRetentionLimitBytes,
      finalInventory.allocatedSize <= builderRetentionLimitBytes
    else { throw MaterializationError.inventoryTooLarge }
    try publish(staging: staging, root: root, parent: parent)
    heldStaging = nil
  } catch {
    if let heldStaging {
      do {
        try removeHeldStaging(heldStaging, parent: parent)
      } catch {
        throw MaterializationError.cleanupFailed
      }
    }
    throw error
  }
}

@main
private struct BootInputDiagnostic {
  static func main() async {
    do {
      if CommandLine.arguments.count == 3,
        CommandLine.arguments[1] == boundaryPolicyBuilderInputMode
      {
        guard let root = canonicalBootInputOutputRoot(CommandLine.arguments[2]) else {
          throw MaterializationError.invalidRoot
        }
        try await materializeBuilderInput(to: root)
        print("status=done")
        print("role=\(builderInputRole)")
        print("runtime=false")
        print("acceptance_eligible=false")
        print("release_proof=false")
        print("direct_merge=false")
      } else {
        guard CommandLine.arguments.count == 2 else {
          throw MaterializationError.invalidRoot
        }
        guard let root = canonicalBootInputOutputRoot(CommandLine.arguments[1]) else {
          throw MaterializationError.invalidRoot
        }
        try await materialize(to: root)
        print("status=done")
        print("role=diagnostic_input_materialization")
        print("runtime=false")
        print("acceptance_eligible=false")
        print("release_proof=false")
        print("direct_merge=false")
      }
    } catch {
      let errorCase = String(describing: error)
      FileHandle.standardError.write(Data("status=red\nerror=\(errorCase)\n".utf8))
      Darwin.exit(EXIT_FAILURE)
    }
  }
}
