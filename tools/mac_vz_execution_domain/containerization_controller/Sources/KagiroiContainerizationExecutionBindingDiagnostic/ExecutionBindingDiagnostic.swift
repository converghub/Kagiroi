import CoreFoundation
import CryptoKit
import Darwin
import Foundation
import KagiroiContainerizationController
import Security

let executionBindingSchemaVersion = "kagiroi.containerization.execution_input_binding.v1"
let executionBindingRole = "diagnostic_execution_input_binding"
let executionBindingVirtualizationEntitlement = "com.apple.security.virtualization"
let executionBoundaryPolicyExecutionClass = "descendant-contained"
let executionBoundaryPolicyMode = "--boundary-policy-capture"

let executionBindingKernelURL =
  "https://github.com/kata-containers/kata-containers/releases/download/3.32.0/kata-static-3.32.0-arm64.tar.zst"
let executionBindingKernelArchiveSHA256 =
  "8736c054d9223974735394f822000823baef509e1c33405ec798240fa9b6e4b5"
let executionBindingKernelArchiveMember =
  "opt/kata/share/kata-containers/vmlinux-6.18.35-197-debug"
let executionBindingOCIIndexDigest =
  "sha256:cde8a93f9861c664bf2b74b4e2893cf877680806f12e7e989eb9c51b2f2e93bf"
let executionBindingArm64ManifestDigest =
  "sha256:71f6c228becbb32398ee44b8569249524722c2e11030f61cc7a5673695e5a422"

struct ExecutionBindingBrokerInputsV1: Equatable {
  var actionID: String
  var sourceGeneration: String
  var semanticEnvironmentDigest: String
}

struct ExecutionBindingSignedCodeObservationV1: Equatable {
  var signedSelfSHA256: String
  var signedSelfSizeBytes: UInt64
  var signedSelfMode: UInt32
  var signedSelfOwner: UInt32
  var signedSelfLinks: UInt64
  var dynamicCDHashAlgorithm: UInt32
  var dynamicCDHash: String
  var staticCDHashAlgorithm: UInt32
  var staticCDHash: String
  var dynamicIdentifier: String
  var staticIdentifier: String
  var staticEntitlements: [String: Bool]
  var taskVirtualizationEntitlement: Bool
}

struct ExecutionBindingBootMaterializationObservationV1: Equatable {
  var schemaVersion: String
  var role: String
  var kernelRelativeName: String
  var kernelDigest: String
  var kernelSizeBytes: UInt64
  var kernelAllocatedBytes: UInt64
  var initfsRelativeName: String
  var initfsDigest: String
  var initfsSizeBytes: UInt64
  var initfsAllocatedBytes: UInt64
  var imageStoreRelativeName: String
  var imageStoreDigest: String
  var imageStoreSizeBytes: UInt64
  var imageStoreAllocatedBytes: UInt64
  var upstreamKernelURL: String
  var upstreamArchiveSHA256: String
  var upstreamArchiveMember: String
  var upstreamVminitIndexDigest: String
  var upstreamVminitArm64V8ManifestDigest: String
  var runtime: Bool
  var acceptanceEligible: Bool
  var releaseProof: Bool
  var directMerge: Bool
}

struct ExecutionBindingTreeEntryV1: Equatable {
  var relativePath: String
  var kind: String
  var mode: UInt32
  var owner: UInt32
  var links: UInt64
  var sizeBytes: UInt64
  var allocatedBytes: UInt64
  var digest: String
}

struct ExecutionBindingValidationInputV1: Equatable {
  var broker: ExecutionBindingBrokerInputsV1
  var currentUserID: UInt32
  var expectedUnsignedBuildProductSHA256: String
  var observedUnsignedBuildProductSHA256: String
  var expectedBootMaterializationRecordSHA256: String
  var observedBootMaterializationRecordSHA256: String
  var signedCode: ExecutionBindingSignedCodeObservationV1
  var bootMaterialization: ExecutionBindingBootMaterializationObservationV1
  var treeBefore: [ExecutionBindingTreeEntryV1]
  var treeAfter: [ExecutionBindingTreeEntryV1]
  var outputCollision: Bool
}

private let executionBindingHexDigits = Set("0123456789abcdef")
private let executionBindingHexBytes = Set("0123456789abcdef".utf8)
private let executionBindingImageStoreBlobPrefix = "image-store/content/blobs/sha256/"

func executionBindingIsSHA256Digest(_ value: String) -> Bool {
  guard value.hasPrefix("sha256:"), value.count == 71 else { return false }
  return value.dropFirst(7).allSatisfy { executionBindingHexDigits.contains($0) }
}

func executionBindingIsBrokerActionID(_ value: String) -> Bool {
  executionBindingIsSHA256Digest(value)
}

func executionBindingBrokerInputs(
  environment: [String: String]
) -> ExecutionBindingBrokerInputsV1? {
  guard
    let actionID = environment["KAGIROI_BUILD_BROKER_ACTION_ID"],
    let sourceGeneration = environment["KAGIROI_BUILD_BROKER_SOURCE_GENERATION"],
    let semanticEnvironmentDigest = environment["KAGIROI_BUILD_BROKER_SEMANTIC_ENV_DIGEST"],
    executionBindingIsBrokerActionID(actionID),
    executionBindingIsSHA256Digest(sourceGeneration),
    executionBindingIsSHA256Digest(semanticEnvironmentDigest)
  else { return nil }
  return ExecutionBindingBrokerInputsV1(
    actionID: actionID,
    sourceGeneration: sourceGeneration,
    semanticEnvironmentDigest: semanticEnvironmentDigest
  )
}

private func executionBindingIsCanonicalRelativePath(_ value: String) -> Bool {
  if value.isEmpty { return true }
  guard !value.hasPrefix("/"), !value.hasSuffix("/"), !value.contains("//") else {
    return false
  }
  let components = value.split(separator: "/", omittingEmptySubsequences: false)
  guard !components.isEmpty else { return false }
  return components.allSatisfy { component in
    !component.isEmpty && component != "." && component != ".."
  }
}

private func executionBindingIsSafeIdentifier(_ value: String) -> Bool {
  guard !value.isEmpty, value.count <= 256 else { return false }
  return value.unicodeScalars.allSatisfy { scalar in
    scalar.value >= 0x21 && scalar.value <= 0x7e && scalar.value != 0x2f
  }
}

private func executionBindingImageStoreBlobDigest(for relativePath: String) -> String? {
  guard relativePath.hasPrefix(executionBindingImageStoreBlobPrefix) else { return nil }
  let filename = String(relativePath.dropFirst(executionBindingImageStoreBlobPrefix.count))
  guard filename.count == 64, filename.allSatisfy({ executionBindingHexDigits.contains($0) }) else {
    return nil
  }
  return "sha256:" + filename
}

private func executionBindingTreeIsCanonical(
  _ tree: [ExecutionBindingTreeEntryV1],
  currentUserID: UInt32,
  bootMaterialization: ExecutionBindingBootMaterializationObservationV1,
  expectedRecordDigest: String
) -> Bool {
  guard !tree.isEmpty else { return false }
  guard tree == tree.sorted(by: { $0.relativePath < $1.relativePath }) else { return false }
  guard tree.first?.relativePath == "" else { return false }
  var paths = Set<String>()
  for entry in tree {
    guard
      paths.insert(entry.relativePath).inserted,
      executionBindingIsCanonicalRelativePath(entry.relativePath),
      entry.owner == currentUserID,
      entry.mode & 0o022 == 0,
      entry.links > 0,
      entry.kind == "directory" || entry.kind == "regular",
      entry.kind != "symlink",
      entry.kind != "special"
    else { return false }
    if entry.kind == "directory" {
      guard
        entry.digest.isEmpty,
        !entry.relativePath.hasPrefix("image-store/")
          || [
            "image-store",
            "image-store/content",
            "image-store/content/blobs",
            "image-store/content/blobs/sha256",
            "image-store/content/ingest",
          ].contains(entry.relativePath)
      else { return false }
    } else {
      guard entry.links == 1, executionBindingIsSHA256Digest(entry.digest) else {
        return false
      }
      if entry.relativePath.hasPrefix("image-store/"),
        entry.relativePath != "image-store/state.json"
      {
        guard
          let blobDigest = executionBindingImageStoreBlobDigest(for: entry.relativePath),
          entry.digest == blobDigest
        else { return false }
      }
    }
  }

  let expectedTopLevel: Set<String> = [
    "", "image-store", "initfs.ext4", "kernel", "materialization.json",
  ]
  let topLevel = Set(
    tree.compactMap { entry -> String? in
      guard entry.relativePath.isEmpty || !entry.relativePath.contains("/") else { return nil }
      return entry.relativePath
    }
  )
  guard topLevel == expectedTopLevel else { return false }
  guard
    let imageStore = tree.first(where: { $0.relativePath == "image-store" }),
    let kernel = tree.first(where: { $0.relativePath == "kernel" }),
    let initfs = tree.first(where: { $0.relativePath == "initfs.ext4" }),
    let materialization = tree.first(where: { $0.relativePath == "materialization.json" }),
    imageStore.kind == "directory",
    kernel.kind == "regular",
    initfs.kind == "regular",
    materialization.kind == "regular",
    kernel.digest == bootMaterialization.kernelDigest,
    kernel.sizeBytes == bootMaterialization.kernelSizeBytes,
    initfs.digest == bootMaterialization.initfsDigest,
    initfs.sizeBytes == bootMaterialization.initfsSizeBytes,
    materialization.digest == expectedRecordDigest,
    tree.first?.kind == "directory",
    tree.first?.mode == 0o700,
    imageStore.mode == 0o700,
    kernel.mode == 0o600,
    initfs.mode == 0o600,
    materialization.mode == 0o600
  else { return false }

  let imageStoreEntries = tree.filter {
    $0.relativePath == "image-store" || $0.relativePath.hasPrefix("image-store/")
  }
  let imageStoreDirectories = Set(
    imageStoreEntries.filter { $0.kind == "directory" }.map { $0.relativePath }
  )
  let expectedImageStoreDirectories: Set<String> = [
    "image-store",
    "image-store/content",
    "image-store/content/blobs",
    "image-store/content/blobs/sha256",
    "image-store/content/ingest",
  ]
  guard imageStoreDirectories == expectedImageStoreDirectories else { return false }
  let imageStoreBlobPaths = Set(
    imageStoreEntries.compactMap { entry -> String? in
      guard
        entry.kind == "regular",
        executionBindingImageStoreBlobDigest(for: entry.relativePath) != nil
      else { return nil }
      return entry.relativePath
    }
  )
  let expectedPinnedBlobPaths = Set(
    [executionBindingOCIIndexDigest, executionBindingArm64ManifestDigest].map {
      executionBindingImageStoreBlobPrefix + String($0.dropFirst(7))
    }
  )
  guard expectedPinnedBlobPaths.isSubset(of: imageStoreBlobPaths) else { return false }
  let imageStoreLogicalSize = imageStoreEntries.reduce(UInt64(0)) { $0 + $1.sizeBytes }
  guard
    imageStoreLogicalSize == bootMaterialization.imageStoreSizeBytes
  else { return false }
  return true
}

private func executionBindingBootMaterializationIsCanonical(
  _ value: ExecutionBindingBootMaterializationObservationV1
) -> Bool {
  guard
    value.schemaVersion == "kagiroi.containerization.boot_input_materialization.v1",
    value.role == "diagnostic_input_materialization",
    value.kernelRelativeName == "kernel",
    value.initfsRelativeName == "initfs.ext4",
    value.imageStoreRelativeName == "image-store",
    executionBindingIsSHA256Digest(value.kernelDigest),
    executionBindingIsSHA256Digest(value.initfsDigest),
    value.kernelSizeBytes > 0,
    value.kernelAllocatedBytes > 0,
    value.initfsSizeBytes > 0,
    value.initfsAllocatedBytes > 0,
    value.imageStoreDigest == executionBindingOCIIndexDigest,
    value.imageStoreSizeBytes > 0,
    value.imageStoreAllocatedBytes > 0,
    value.upstreamKernelURL == executionBindingKernelURL,
    value.upstreamArchiveSHA256 == executionBindingKernelArchiveSHA256,
    value.upstreamArchiveMember == executionBindingKernelArchiveMember,
    value.upstreamVminitIndexDigest == executionBindingOCIIndexDigest,
    value.upstreamVminitArm64V8ManifestDigest == executionBindingArm64ManifestDigest,
    value.runtime == false,
    value.acceptanceEligible == false,
    value.releaseProof == false,
    value.directMerge == false
  else { return false }
  return true
}

private func executionBindingSignedCodeIsCanonical(
  _ value: ExecutionBindingSignedCodeObservationV1,
  currentUserID: UInt32
) -> Bool {
  guard
    executionBindingIsSHA256Digest(value.signedSelfSHA256),
    value.signedSelfSizeBytes > 0,
    value.signedSelfMode & 0o022 == 0,
    value.signedSelfMode & 0o111 != 0,
    value.signedSelfOwner == currentUserID,
    value.signedSelfLinks == 1,
    value.dynamicCDHashAlgorithm > 0,
    value.staticCDHashAlgorithm > 0,
    value.dynamicCDHashAlgorithm == value.staticCDHashAlgorithm,
    !value.dynamicCDHash.isEmpty,
    value.dynamicCDHash == value.staticCDHash,
    value.dynamicIdentifier == value.staticIdentifier,
    executionBindingIsSafeIdentifier(value.dynamicIdentifier),
    value.staticEntitlements.count == 1,
    value.staticEntitlements[executionBindingVirtualizationEntitlement] == true,
    value.taskVirtualizationEntitlement == true
  else { return false }
  let hashIsHex = value.dynamicCDHash.utf8.allSatisfy {
    executionBindingHexBytes.contains($0)
  }
  return hashIsHex
}

func executionBindingInputIsValid(
  _ input: ExecutionBindingValidationInputV1
) -> Bool {
  guard
    executionBindingIsBrokerActionID(input.broker.actionID),
    executionBindingIsSHA256Digest(input.broker.sourceGeneration),
    executionBindingIsSHA256Digest(input.broker.semanticEnvironmentDigest),
    input.currentUserID > 0,
    executionBindingIsSHA256Digest(input.expectedUnsignedBuildProductSHA256),
    input.expectedUnsignedBuildProductSHA256 == input.observedUnsignedBuildProductSHA256,
    executionBindingIsSHA256Digest(input.expectedBootMaterializationRecordSHA256),
    input.expectedBootMaterializationRecordSHA256 == input.observedBootMaterializationRecordSHA256,
    !input.outputCollision,
    executionBindingSignedCodeIsCanonical(input.signedCode, currentUserID: input.currentUserID),
    executionBindingBootMaterializationIsCanonical(input.bootMaterialization),
    input.treeBefore == input.treeAfter,
    executionBindingTreeIsCanonical(
      input.treeBefore,
      currentUserID: input.currentUserID,
      bootMaterialization: input.bootMaterialization,
      expectedRecordDigest: input.observedBootMaterializationRecordSHA256
    )
  else { return false }
  return true
}

func executionProcessObservationIsBounded(
  _ value: KagiroiContainerizationProcessObservationV1
) -> Bool {
  guard
    !value.observedStates.isEmpty,
    value.observedStates.first == .stopped,
    value.startCallCount <= 1,
    value.stopCallCount <= 1,
    value.agentDialCallCount <= 1,
    value.agentCloseCallCount <= 1,
    value.processCreateCallCount <= 1,
    value.processStartCallCount <= 1,
    value.processKillCallCount <= 1,
    value.processReapObservedCount <= 1,
    value.processDeleteCallCount <= 1,
    value.processWaitCallCount <= 2,
    !value.agentCloseReturned || value.agentCloseCallCount == 1,
    !value.processDeleteReturned || value.processDeleteCallCount == 1
  else { return false }
  if value.observedStates.contains(.unknown) || !value.operationTaskTerminal {
    return value.status == .unknownQuarantined && value.quarantined
  }
  switch value.status {
  case .stoppedObserved:
    guard
      !value.quarantined,
      value.startCallCount == 1,
      value.stopCallCount == 1,
      value.agentDialCallCount == 1,
      value.agentCloseCallCount == 1,
      value.agentCloseReturned,
      value.processCreateCallCount == 1,
      value.processStartCallCount == 1,
      value.processWaitCallCount == 1,
      value.processKillCallCount == 0,
      value.processReapObservedCount == 1,
      value.processDeleteCallCount == 1,
      value.processDeleteReturned,
      value.processExitCode == 0,
      value.observedStates.last == .stopped,
      let running = value.observedStates.firstIndex(of: .running)
    else { return false }
    let before: Set<KagiroiContainerizationObservedStateV1> = [.stopped, .starting]
    let after: Set<KagiroiContainerizationObservedStateV1> = [
      .running, .stopping, .stopped,
    ]
    return value.observedStates[..<running].allSatisfy { before.contains($0) }
      && value.observedStates[running...].allSatisfy { after.contains($0) }
  case .failedCleanly:
    return !value.quarantined
      && value.observedStates.last == .stopped
      && value.processKillCallCount <= 1
      && value.processReapObservedCount == value.processStartCallCount
      && value.processDeleteCallCount == value.processCreateCallCount
      && value.processDeleteReturned == (value.processDeleteCallCount == 1)
      && value.agentCloseReturned == (value.agentCloseCallCount == 1)
  case .unknownQuarantined:
    return value.quarantined
  }
}

private enum ExecutionBindingErrorV1: Error {
  case invalidArguments
  case invalidBrokerInputs
  case invalidPath
  case invalidFile
  case unstableFile
  case invalidJSON
  case invalidMaterializationRecord
  case invalidBootTree
  case invalidCodeIdentity
  case invalidOutput
  case outputCollision
  case receiptWriteFailed
  case invalidExecutionClass
  case invalidAuthorityHandoff
  case authorityUnknownQuarantined
}

private struct ExecutionBindingFileMetadataV1: Equatable {
  let device: dev_t
  let inode: ino_t
  let size: UInt64
  let allocatedBytes: UInt64
  let modificationSeconds: Int64
  let modificationNanoseconds: Int64
  let changeSeconds: Int64
  let changeNanoseconds: Int64
  let mode: UInt32
  let owner: UInt32
  let links: UInt64
  let flags: UInt32
  let generation: UInt32
  let birthSeconds: Int64
  let birthNanoseconds: Int64

  var isRegular: Bool { mode & UInt32(S_IFMT) == UInt32(S_IFREG) }
  var isDirectory: Bool { mode & UInt32(S_IFMT) == UInt32(S_IFDIR) }
  var permissions: UInt32 { mode & 0o7777 }
}

private struct ExecutionBindingStableFileV1 {
  let metadata: ExecutionBindingFileMetadataV1
  let digest: String
}

private let executionBindingReadChunkSize = 1024 * 1024

private func executionBindingMetadata(
  at path: String
) throws -> ExecutionBindingFileMetadataV1 {
  var value = stat()
  guard path.withCString({ lstat($0, &value) }) == 0, value.st_blocks >= 0 else {
    throw ExecutionBindingErrorV1.invalidFile
  }
  return ExecutionBindingFileMetadataV1(
    device: value.st_dev,
    inode: value.st_ino,
    size: UInt64(value.st_size),
    allocatedBytes: UInt64(value.st_blocks) * 512,
    modificationSeconds: Int64(value.st_mtimespec.tv_sec),
    modificationNanoseconds: Int64(value.st_mtimespec.tv_nsec),
    changeSeconds: Int64(value.st_ctimespec.tv_sec),
    changeNanoseconds: Int64(value.st_ctimespec.tv_nsec),
    mode: UInt32(value.st_mode),
    owner: UInt32(value.st_uid),
    links: UInt64(value.st_nlink),
    flags: UInt32(value.st_flags),
    generation: UInt32(value.st_gen),
    birthSeconds: Int64(value.st_birthtimespec.tv_sec),
    birthNanoseconds: Int64(value.st_birthtimespec.tv_nsec)
  )
}

private func executionBindingPathIsCanonical(_ path: String) -> Bool {
  guard path.hasPrefix("/"), !path.isEmpty else { return false }
  let url = URL(fileURLWithPath: path)
  return url.path == url.standardizedFileURL.path && !url.path.isEmpty
}

private func executionBindingPathHasNoSymlinkComponents(_ path: String) -> Bool {
  guard executionBindingPathIsCanonical(path) else { return false }
  var cursor = URL(fileURLWithPath: "/", isDirectory: true)
  for component in path.split(separator: "/") {
    cursor.appendPathComponent(String(component), isDirectory: false)
    var value = stat()
    guard cursor.path.withCString({ lstat($0, &value) }) == 0 else { return false }
    guard UInt32(value.st_mode) & UInt32(S_IFMT) != UInt32(S_IFLNK) else { return false }
  }
  return true
}

private func executionBindingStableOpen(
  path: String,
  requireExecutable: Bool = false
) throws -> ExecutionBindingStableFileV1 {
  guard executionBindingPathHasNoSymlinkComponents(path) else {
    throw ExecutionBindingErrorV1.invalidPath
  }
  let descriptor = path.withCString {
    open($0, O_RDONLY | O_CLOEXEC | O_NOFOLLOW)
  }
  guard descriptor >= 0 else { throw ExecutionBindingErrorV1.invalidFile }
  var closeDescriptor = true
  defer {
    if closeDescriptor { _ = close(descriptor) }
  }

  var opened = stat()
  guard fstat(descriptor, &opened) == 0 else { throw ExecutionBindingErrorV1.invalidFile }
  let openedMode = UInt32(opened.st_mode)
  guard
    openedMode & UInt32(S_IFMT) == UInt32(S_IFREG),
    opened.st_uid == geteuid(),
    opened.st_nlink == 1,
    openedMode & 0o022 == 0,
    !requireExecutable || openedMode & 0o111 != 0
  else { throw ExecutionBindingErrorV1.invalidFile }

  let before = try executionBindingMetadata(at: path)
  guard
    before.device == opened.st_dev,
    before.inode == opened.st_ino,
    before.size == UInt64(opened.st_size),
    before.owner == UInt32(geteuid()),
    before.links == 1
  else { throw ExecutionBindingErrorV1.unstableFile }

  var hasher = SHA256()
  var total = UInt64(0)
  var buffer = [UInt8](repeating: 0, count: executionBindingReadChunkSize)
  while true {
    let count = buffer.withUnsafeMutableBytes { bytes in
      read(descriptor, bytes.baseAddress, bytes.count)
    }
    if count < 0 {
      if errno == EINTR { continue }
      throw ExecutionBindingErrorV1.invalidFile
    }
    if count == 0 { break }
    let readCount = Int(count)
    hasher.update(data: Data(buffer[0..<readCount]))
    total += UInt64(readCount)
    guard total <= UInt64(Int64.max) else { throw ExecutionBindingErrorV1.invalidFile }
  }

  var closed = stat()
  guard fstat(descriptor, &closed) == 0 else { throw ExecutionBindingErrorV1.invalidFile }
  let after = try executionBindingMetadata(at: path)
  guard
    closed.st_dev == opened.st_dev,
    closed.st_ino == opened.st_ino,
    closed.st_size == opened.st_size,
    closed.st_mtimespec.tv_sec == opened.st_mtimespec.tv_sec,
    closed.st_mtimespec.tv_nsec == opened.st_mtimespec.tv_nsec,
    closed.st_ctimespec.tv_sec == opened.st_ctimespec.tv_sec,
    closed.st_ctimespec.tv_nsec == opened.st_ctimespec.tv_nsec,
    UInt32(closed.st_mode) == UInt32(opened.st_mode),
    closed.st_uid == opened.st_uid,
    closed.st_nlink == opened.st_nlink,
    after.device == opened.st_dev,
    after.inode == opened.st_ino,
    after.size == UInt64(opened.st_size),
    after.modificationSeconds == Int64(opened.st_mtimespec.tv_sec),
    after.modificationNanoseconds == Int64(opened.st_mtimespec.tv_nsec),
    after.changeSeconds == Int64(opened.st_ctimespec.tv_sec),
    after.changeNanoseconds == Int64(opened.st_ctimespec.tv_nsec),
    after.mode == UInt32(opened.st_mode),
    after.owner == UInt32(opened.st_uid),
    after.links == UInt64(opened.st_nlink),
    total == UInt64(opened.st_size)
  else { throw ExecutionBindingErrorV1.unstableFile }

  closeDescriptor = false
  guard close(descriptor) == 0 else { throw ExecutionBindingErrorV1.invalidFile }
  return ExecutionBindingStableFileV1(
    metadata: after,
    digest: "sha256:" + hasher.finalize().map { String(format: "%02x", $0) }.joined()
  )
}

private func executionBindingStableOpenData(
  path: String
) throws -> (ExecutionBindingStableFileV1, Data) {
  guard executionBindingPathHasNoSymlinkComponents(path) else {
    throw ExecutionBindingErrorV1.invalidPath
  }
  let descriptor = path.withCString {
    open($0, O_RDONLY | O_CLOEXEC | O_NOFOLLOW)
  }
  guard descriptor >= 0 else { throw ExecutionBindingErrorV1.invalidFile }
  var closeDescriptor = true
  defer {
    if closeDescriptor { _ = close(descriptor) }
  }
  var opened = stat()
  guard fstat(descriptor, &opened) == 0,
    UInt32(opened.st_mode) & UInt32(S_IFMT) == UInt32(S_IFREG),
    opened.st_uid == geteuid(),
    opened.st_nlink == 1,
    UInt32(opened.st_mode) & 0o022 == 0,
    opened.st_size >= 0,
    opened.st_size <= 64 * 1024 * 1024
  else { throw ExecutionBindingErrorV1.invalidFile }
  let before = try executionBindingMetadata(at: path)
  guard before.device == opened.st_dev, before.inode == opened.st_ino else {
    throw ExecutionBindingErrorV1.unstableFile
  }
  var data = Data()
  data.reserveCapacity(Int(opened.st_size))
  var buffer = [UInt8](repeating: 0, count: executionBindingReadChunkSize)
  while true {
    let count = buffer.withUnsafeMutableBytes { bytes in
      read(descriptor, bytes.baseAddress, bytes.count)
    }
    if count < 0 {
      if errno == EINTR { continue }
      throw ExecutionBindingErrorV1.invalidFile
    }
    if count == 0 { break }
    data.append(contentsOf: buffer[0..<Int(count)])
    guard data.count <= Int(opened.st_size) else { throw ExecutionBindingErrorV1.unstableFile }
  }
  var closed = stat()
  guard fstat(descriptor, &closed) == 0 else { throw ExecutionBindingErrorV1.invalidFile }
  let after = try executionBindingMetadata(at: path)
  guard
    closed.st_dev == opened.st_dev,
    closed.st_ino == opened.st_ino,
    closed.st_size == opened.st_size,
    closed.st_mode == opened.st_mode,
    closed.st_uid == opened.st_uid,
    closed.st_nlink == opened.st_nlink,
    after == before,
    data.count == Int(opened.st_size)
  else { throw ExecutionBindingErrorV1.unstableFile }
  closeDescriptor = false
  guard close(descriptor) == 0 else { throw ExecutionBindingErrorV1.invalidFile }
  return (
    ExecutionBindingStableFileV1(
      metadata: after,
      digest: "sha256:" + SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
    ),
    data
  )
}

private struct DecodedBootMaterializationRecordV1: Decodable {
  enum CodingKeys: String, CodingKey, CaseIterable {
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

  init(from decoder: Decoder) throws {
    let container = try decoder.container(keyedBy: CodingKeys.self)
    guard Set(container.allKeys) == Set(CodingKeys.allCases) else {
      throw ExecutionBindingErrorV1.invalidMaterializationRecord
    }
    schemaVersion = try container.decode(String.self, forKey: .schemaVersion)
    role = try container.decode(String.self, forKey: .role)
    kernelRelativeName = try container.decode(String.self, forKey: .kernelRelativeName)
    kernelDigest = try container.decode(String.self, forKey: .kernelDigest)
    kernelSizeBytes = try container.decode(UInt64.self, forKey: .kernelSizeBytes)
    kernelAllocatedBytes = try container.decode(UInt64.self, forKey: .kernelAllocatedBytes)
    initfsRelativeName = try container.decode(String.self, forKey: .initfsRelativeName)
    initfsDigest = try container.decode(String.self, forKey: .initfsDigest)
    initfsSizeBytes = try container.decode(UInt64.self, forKey: .initfsSizeBytes)
    initfsAllocatedBytes = try container.decode(UInt64.self, forKey: .initfsAllocatedBytes)
    imageStoreRelativeName = try container.decode(String.self, forKey: .imageStoreRelativeName)
    imageStoreDigest = try container.decode(String.self, forKey: .imageStoreDigest)
    imageStoreSizeBytes = try container.decode(UInt64.self, forKey: .imageStoreSizeBytes)
    imageStoreAllocatedBytes = try container.decode(UInt64.self, forKey: .imageStoreAllocatedBytes)
    upstreamKernelURL = try container.decode(String.self, forKey: .upstreamKernelURL)
    upstreamArchiveSHA256 = try container.decode(String.self, forKey: .upstreamArchiveSHA256)
    upstreamArchiveMember = try container.decode(String.self, forKey: .upstreamArchiveMember)
    upstreamVminitIndexDigest = try container.decode(
      String.self, forKey: .upstreamVminitIndexDigest
    )
    upstreamVminitArm64V8ManifestDigest = try container.decode(
      String.self, forKey: .upstreamVminitArm64V8ManifestDigest
    )
    runtime = try container.decode(Bool.self, forKey: .runtime)
    acceptanceEligible = try container.decode(Bool.self, forKey: .acceptanceEligible)
    releaseProof = try container.decode(Bool.self, forKey: .releaseProof)
    directMerge = try container.decode(Bool.self, forKey: .directMerge)
  }

  var observation: ExecutionBindingBootMaterializationObservationV1 {
    ExecutionBindingBootMaterializationObservationV1(
      schemaVersion: schemaVersion,
      role: role,
      kernelRelativeName: kernelRelativeName,
      kernelDigest: kernelDigest,
      kernelSizeBytes: kernelSizeBytes,
      kernelAllocatedBytes: kernelAllocatedBytes,
      initfsRelativeName: initfsRelativeName,
      initfsDigest: initfsDigest,
      initfsSizeBytes: initfsSizeBytes,
      initfsAllocatedBytes: initfsAllocatedBytes,
      imageStoreRelativeName: imageStoreRelativeName,
      imageStoreDigest: imageStoreDigest,
      imageStoreSizeBytes: imageStoreSizeBytes,
      imageStoreAllocatedBytes: imageStoreAllocatedBytes,
      upstreamKernelURL: upstreamKernelURL,
      upstreamArchiveSHA256: upstreamArchiveSHA256,
      upstreamArchiveMember: upstreamArchiveMember,
      upstreamVminitIndexDigest: upstreamVminitIndexDigest,
      upstreamVminitArm64V8ManifestDigest: upstreamVminitArm64V8ManifestDigest,
      runtime: runtime,
      acceptanceEligible: acceptanceEligible,
      releaseProof: releaseProof,
      directMerge: directMerge
    )
  }
}

private func executionBindingDecodeMaterializationRecord(
  data: Data
) throws -> ExecutionBindingBootMaterializationObservationV1 {
  do {
    return try JSONDecoder().decode(DecodedBootMaterializationRecordV1.self, from: data).observation
  } catch let error as ExecutionBindingErrorV1 {
    throw error
  } catch {
    throw ExecutionBindingErrorV1.invalidMaterializationRecord
  }
}

private func executionBindingCanonicalRoot(_ path: String) throws -> URL {
  guard executionBindingPathHasNoSymlinkComponents(path), path != "/" else {
    throw ExecutionBindingErrorV1.invalidPath
  }
  let root = URL(fileURLWithPath: path, isDirectory: true)
  let rootMetadata = try executionBindingMetadata(at: root.path)
  guard
    rootMetadata.isDirectory,
    rootMetadata.owner == UInt32(geteuid()),
    rootMetadata.permissions == 0o700,
    rootMetadata.links > 0
  else { throw ExecutionBindingErrorV1.invalidBootTree }
  return root
}

private func executionBindingSnapshot(
  at root: URL
) throws -> [ExecutionBindingTreeEntryV1] {
  let canonicalRoot = try executionBindingCanonicalRoot(root.path)
  var entries: [ExecutionBindingTreeEntryV1] = []

  func walk(_ url: URL, relativePath: String) throws {
    let metadata = try executionBindingMetadata(at: url.path)
    guard metadata.owner == UInt32(geteuid()), metadata.permissions & 0o022 == 0 else {
      throw ExecutionBindingErrorV1.invalidBootTree
    }
    if metadata.isDirectory {
      entries.append(
        ExecutionBindingTreeEntryV1(
          relativePath: relativePath,
          kind: "directory",
          mode: metadata.permissions,
          owner: metadata.owner,
          links: metadata.links,
          sizeBytes: metadata.size,
          allocatedBytes: metadata.allocatedBytes,
          digest: ""
        )
      )
      let children = try FileManager.default.contentsOfDirectory(
        at: url,
        includingPropertiesForKeys: nil,
        options: []
      ).sorted { $0.lastPathComponent < $1.lastPathComponent }
      for child in children {
        let childName = child.lastPathComponent
        guard
          !childName.isEmpty,
          childName != ".",
          childName != "..",
          !childName.contains("/"),
          executionBindingIsCanonicalRelativePath(
            relativePath.isEmpty ? childName : relativePath + "/" + childName
          )
        else { throw ExecutionBindingErrorV1.invalidBootTree }
        let childRelativePath = relativePath.isEmpty ? childName : relativePath + "/" + childName
        try walk(child, relativePath: childRelativePath)
      }
      return
    }
    guard metadata.isRegular, metadata.links == 1 else {
      throw ExecutionBindingErrorV1.invalidBootTree
    }
    let stable = try executionBindingStableOpen(path: url.path)
    guard stable.metadata == metadata else { throw ExecutionBindingErrorV1.unstableFile }
    entries.append(
      ExecutionBindingTreeEntryV1(
        relativePath: relativePath,
        kind: "regular",
        mode: stable.metadata.permissions,
        owner: stable.metadata.owner,
        links: stable.metadata.links,
        sizeBytes: stable.metadata.size,
        allocatedBytes: stable.metadata.allocatedBytes,
        digest: stable.digest
      )
    )
  }

  try walk(canonicalRoot, relativePath: "")
  return entries.sorted { $0.relativePath < $1.relativePath }
}

private func executionBindingTreeDigest(
  _ tree: [ExecutionBindingTreeEntryV1]
) throws -> String {
  let encoder = JSONEncoder()
  encoder.outputFormatting = [.sortedKeys]
  let data = try encoder.encode(
    tree.map {
      [
        "allocated_bytes": String($0.allocatedBytes),
        "digest": $0.digest,
        "kind": $0.kind,
        "links": String($0.links),
        "mode": String($0.mode),
        "owner": String($0.owner),
        "path": $0.relativePath,
        "size_bytes": String($0.sizeBytes),
      ]
    }
  )
  return "sha256:" + SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
}

private func executionBindingBoolValue(_ value: Any?) -> Bool? {
  guard let value else { return nil }
  if let bool = value as? Bool { return bool }
  guard let number = value as? NSNumber, CFGetTypeID(number) == CFBooleanGetTypeID() else {
    return nil
  }
  return number.boolValue
}

private struct ExecutionBindingCodeSigningObservationV1 {
  let algorithm: UInt32
  let cdHash: String
  let identifier: String
  let entitlements: [String: Bool]
}

private func executionBindingSigningInformation(
  _ information: CFDictionary?
) throws -> ExecutionBindingCodeSigningObservationV1 {
  guard let information, let dictionary = information as? [String: Any] else {
    throw ExecutionBindingErrorV1.invalidCodeIdentity
  }
  let algorithmKey = kSecCodeInfoDigestAlgorithm as String
  let algorithmsKey = kSecCodeInfoDigestAlgorithms as String
  let hashesKey = kSecCodeInfoCdHashes as String
  let identifierKey = kSecCodeInfoIdentifier as String
  guard
    let algorithm = (dictionary[algorithmKey] as? NSNumber)?.uint32Value,
    algorithm > 0,
    let algorithms = dictionary[algorithmsKey] as? [NSNumber],
    let hashes = dictionary[hashesKey] as? [Data],
    algorithms.count == hashes.count,
    let index = algorithms.firstIndex(where: { $0.uint32Value == algorithm }),
    index < hashes.count,
    let identifier = dictionary[identifierKey] as? String,
    executionBindingIsSafeIdentifier(identifier),
    let entitlementObject = dictionary[kSecCodeInfoEntitlementsDict as String] as? [String: Any],
    entitlementObject.count == 1,
    let entitlement = entitlementObject[executionBindingVirtualizationEntitlement] as? Bool,
    entitlement == true
  else { throw ExecutionBindingErrorV1.invalidCodeIdentity }
  let cdHash = hashes[index].map { String(format: "%02x", $0) }.joined()
  guard
    !cdHash.isEmpty,
    cdHash.utf8.allSatisfy({ executionBindingHexBytes.contains($0) })
  else {
    throw ExecutionBindingErrorV1.invalidCodeIdentity
  }
  return ExecutionBindingCodeSigningObservationV1(
    algorithm: algorithm,
    cdHash: cdHash,
    identifier: identifier,
    entitlements: [executionBindingVirtualizationEntitlement: entitlement]
  )
}

private func executionBindingCodeObservation(
  selfPath: String,
  stableSelf: ExecutionBindingStableFileV1
) throws -> ExecutionBindingSignedCodeObservationV1 {
  var dynamicCode: SecCode?
  guard
    SecCodeCopySelf(SecCSFlags(rawValue: 0), &dynamicCode) == errSecSuccess,
    let dynamicCode
  else { throw ExecutionBindingErrorV1.invalidCodeIdentity }
  guard
    SecCodeCheckValidity(dynamicCode, SecCSFlags(rawValue: kSecCSStrictValidate), nil)
      == errSecSuccess
  else {
    throw ExecutionBindingErrorV1.invalidCodeIdentity
  }

  var staticCode: SecStaticCode?
  guard
    SecStaticCodeCreateWithPath(
      URL(fileURLWithPath: selfPath) as CFURL,
      SecCSFlags(rawValue: 0),
      &staticCode
    ) == errSecSuccess,
    let staticCode
  else { throw ExecutionBindingErrorV1.invalidCodeIdentity }
  guard
    SecStaticCodeCheckValidity(staticCode, SecCSFlags(rawValue: kSecCSStrictValidate), nil)
      == errSecSuccess
  else {
    throw ExecutionBindingErrorV1.invalidCodeIdentity
  }

  var dynamicInformation: CFDictionary?
  let dynamicStaticCode = unsafeBitCast(dynamicCode, to: SecStaticCode.self)
  guard
    SecCodeCopySigningInformation(
      dynamicStaticCode,
      SecCSFlags(rawValue: kSecCSSigningInformation | kSecCSDynamicInformation),
      &dynamicInformation
    ) == errSecSuccess
  else { throw ExecutionBindingErrorV1.invalidCodeIdentity }
  var staticInformation: CFDictionary?
  guard
    SecCodeCopySigningInformation(
      staticCode, SecCSFlags(rawValue: kSecCSSigningInformation), &staticInformation
    )
      == errSecSuccess
  else { throw ExecutionBindingErrorV1.invalidCodeIdentity }
  let dynamicSigning = try executionBindingSigningInformation(dynamicInformation)
  let staticSigning = try executionBindingSigningInformation(staticInformation)
  guard
    dynamicSigning.algorithm == staticSigning.algorithm,
    dynamicSigning.cdHash == staticSigning.cdHash,
    dynamicSigning.identifier == staticSigning.identifier
  else { throw ExecutionBindingErrorV1.invalidCodeIdentity }

  guard let task = SecTaskCreateFromSelf(nil) else {
    throw ExecutionBindingErrorV1.invalidCodeIdentity
  }
  let taskValue = SecTaskCopyValueForEntitlement(
    task,
    executionBindingVirtualizationEntitlement as CFString,
    nil
  )
  guard executionBindingBoolValue(taskValue) == true else {
    throw ExecutionBindingErrorV1.invalidCodeIdentity
  }
  return ExecutionBindingSignedCodeObservationV1(
    signedSelfSHA256: stableSelf.digest,
    signedSelfSizeBytes: stableSelf.metadata.size,
    signedSelfMode: stableSelf.metadata.permissions,
    signedSelfOwner: stableSelf.metadata.owner,
    signedSelfLinks: stableSelf.metadata.links,
    dynamicCDHashAlgorithm: dynamicSigning.algorithm,
    dynamicCDHash: dynamicSigning.cdHash,
    staticCDHashAlgorithm: staticSigning.algorithm,
    staticCDHash: staticSigning.cdHash,
    dynamicIdentifier: dynamicSigning.identifier,
    staticIdentifier: staticSigning.identifier,
    staticEntitlements: staticSigning.entitlements,
    taskVirtualizationEntitlement: true
  )
}

struct ExecutionBindingArgumentsV1 {
  let unsignedBuildProductPath: String
  let expectedUnsignedBuildProductSHA256: String
  let bootRootPath: String
  let expectedBootMaterializationRecordSHA256: String
  let builderInputRootPath: String
  let expectedBuilderInputRecordSHA256: String
  let workloadRootPath: String
  let expectedWorkloadManifestSHA256: String
  let evidenceRootPath: String

  init(arguments: [String]) throws {
    guard arguments.count == 11, arguments[1] == executionBoundaryPolicyMode,
      [2, 4, 6, 8, 10].allSatisfy({ executionBindingPathIsCanonical(arguments[$0]) }),
      [3, 5, 7, 9].allSatisfy({ executionBindingIsSHA256Digest(arguments[$0]) })
    else { throw ExecutionBindingErrorV1.invalidArguments }
    unsignedBuildProductPath = arguments[2]
    expectedUnsignedBuildProductSHA256 = arguments[3]
    bootRootPath = arguments[4]
    expectedBootMaterializationRecordSHA256 = arguments[5]
    builderInputRootPath = arguments[6]
    expectedBuilderInputRecordSHA256 = arguments[7]
    workloadRootPath = arguments[8]
    expectedWorkloadManifestSHA256 = arguments[9]
    evidenceRootPath = arguments[10]
  }
}

private struct ExecutionBindingReceiptV1: Encodable {
  let schemaVersion: String
  let role: String
  let actionID: String
  let sourceGeneration: String
  let semanticEnvironmentDigest: String
  let unsignedBuildProductSHA256: String
  let signedSelfSHA256: String
  let signedSelfSizeBytes: UInt64
  let signedSelfMode: UInt32
  let signedSelfOwner: UInt32
  let signedSelfLinks: UInt64
  let dynamicCDHashAlgorithm: UInt32
  let dynamicCDHash: String
  let staticCDHashAlgorithm: UInt32
  let staticCDHash: String
  let signingIdentifier: String
  let bootMaterializationRecordSHA256: String
  let bootRootTreeSHA256Before: String
  let bootRootTreeSHA256After: String
  let runtime: Bool
  let acceptanceEligible: Bool
  let releaseProof: Bool
  let directMerge: Bool

  enum CodingKeys: String, CodingKey {
    case schemaVersion = "schema_version"
    case role
    case actionID = "action_id"
    case sourceGeneration = "source_generation"
    case semanticEnvironmentDigest = "semantic_env_digest"
    case unsignedBuildProductSHA256 = "unsigned_build_product_sha256"
    case signedSelfSHA256 = "signed_self_sha256"
    case signedSelfSizeBytes = "signed_self_size_bytes"
    case signedSelfMode = "signed_self_mode"
    case signedSelfOwner = "signed_self_owner"
    case signedSelfLinks = "signed_self_links"
    case dynamicCDHashAlgorithm = "dynamic_cdhash_algorithm"
    case dynamicCDHash = "dynamic_cdhash"
    case staticCDHashAlgorithm = "static_cdhash_algorithm"
    case staticCDHash = "static_cdhash"
    case signingIdentifier = "signing_identifier"
    case bootMaterializationRecordSHA256 = "boot_materialization_record_sha256"
    case bootRootTreeSHA256Before = "boot_root_tree_sha256_before"
    case bootRootTreeSHA256After = "boot_root_tree_sha256_after"
    case runtime
    case acceptanceEligible = "acceptance_eligible"
    case releaseProof = "release_proof"
    case directMerge = "direct_merge"
  }
}

private func executionBindingExecutablePath() throws -> String {
  var size: UInt32 = 0
  _ = _NSGetExecutablePath(nil, &size)
  guard size > 0 else { throw ExecutionBindingErrorV1.invalidPath }
  var buffer = [CChar](repeating: 0, count: Int(size) + 1)
  guard _NSGetExecutablePath(&buffer, &size) == 0 else {
    throw ExecutionBindingErrorV1.invalidPath
  }
  let length = buffer.firstIndex(of: 0) ?? buffer.count
  let bytes = buffer[..<length].map { UInt8(bitPattern: $0) }
  let path = String(decoding: bytes, as: UTF8.self)
  guard executionBindingPathIsCanonical(path) else { throw ExecutionBindingErrorV1.invalidPath }
  return path
}

private func executionBindingOutputIsAbsent(_ path: String) throws -> Bool {
  var value = stat()
  if path.withCString({ lstat($0, &value) }) == 0 { return false }
  guard errno == ENOENT else { throw ExecutionBindingErrorV1.invalidOutput }
  return true
}

private func executionBindingPrivateDirectory(_ path: String) throws -> URL {
  guard executionBindingPathHasNoSymlinkComponents(path) else {
    throw ExecutionBindingErrorV1.invalidPath
  }
  let metadata = try executionBindingMetadata(at: path)
  guard
    metadata.isDirectory,
    metadata.owner == UInt32(geteuid()),
    metadata.permissions == 0o700,
    metadata.links > 0
  else { throw ExecutionBindingErrorV1.invalidOutput }
  return URL(fileURLWithPath: path, isDirectory: true)
}

private func executionBindingRemoveCreatedPath(
  path: String,
  device: dev_t,
  inode: ino_t
) -> Bool {
  var value = stat()
  guard path.withCString({ lstat($0, &value) }) == 0 else {
    return errno == ENOENT
  }
  guard
    value.st_dev == device,
    value.st_ino == inode,
    UInt32(value.st_mode) & UInt32(S_IFMT) == UInt32(S_IFREG),
    value.st_nlink == 1,
    value.st_uid == geteuid()
  else { return false }
  let unlinkStatus = path.withCString { unlink($0) }
  if unlinkStatus != 0 && errno != ENOENT { return false }
  var remaining = stat()
  guard path.withCString({ lstat($0, &remaining) }) != 0 else { return false }
  return errno == ENOENT
}

private func executionBindingWriteReceipt(
  _ data: Data,
  to outputURL: URL
) throws {
  let outputPath = outputURL.path
  guard executionBindingPathIsCanonical(outputPath) else {
    throw ExecutionBindingErrorV1.invalidOutput
  }
  let parentPath = outputURL.deletingLastPathComponent().path
  guard executionBindingPathHasNoSymlinkComponents(parentPath) else {
    throw ExecutionBindingErrorV1.invalidOutput
  }
  let stagingURL = outputURL.deletingLastPathComponent().appendingPathComponent(
    outputURL.lastPathComponent + ".staging",
    isDirectory: false
  )
  let stagingPath = stagingURL.path
  guard executionBindingPathIsCanonical(stagingPath) else {
    throw ExecutionBindingErrorV1.invalidOutput
  }
  guard try executionBindingOutputIsAbsent(outputPath) else {
    throw ExecutionBindingErrorV1.outputCollision
  }
  guard try executionBindingOutputIsAbsent(stagingPath) else {
    throw ExecutionBindingErrorV1.outputCollision
  }
  let descriptor = stagingPath.withCString {
    open($0, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC | O_NOFOLLOW, 0o600)
  }
  guard descriptor >= 0 else {
    if errno == EEXIST {
      throw ExecutionBindingErrorV1.outputCollision
    }
    throw ExecutionBindingErrorV1.receiptWriteFailed
  }
  var opened = stat()
  var createdDevice: dev_t?
  var createdInode: ino_t?
  guard fstat(descriptor, &opened) == 0 else {
    _ = close(descriptor)
    throw ExecutionBindingErrorV1.receiptWriteFailed
  }
  createdDevice = opened.st_dev
  createdInode = opened.st_ino
  var published = false
  var descriptorClosed = false
  defer {
    if !descriptorClosed { _ = close(descriptor) }
  }
  do {
    try data.withUnsafeBytes { bytes in
      guard let baseAddress = bytes.baseAddress else {
        if data.isEmpty { return }
        throw ExecutionBindingErrorV1.receiptWriteFailed
      }
      var offset = 0
      while offset < bytes.count {
        let written = write(descriptor, baseAddress.advanced(by: offset), bytes.count - offset)
        if written < 0 {
          if errno == EINTR { continue }
          throw ExecutionBindingErrorV1.receiptWriteFailed
        }
        guard written > 0 else { throw ExecutionBindingErrorV1.receiptWriteFailed }
        offset += written
      }
    }
    guard fchmod(descriptor, 0o600) == 0, fsync(descriptor) == 0 else {
      throw ExecutionBindingErrorV1.receiptWriteFailed
    }
    guard close(descriptor) == 0 else {
      descriptorClosed = true
      throw ExecutionBindingErrorV1.receiptWriteFailed
    }
    descriptorClosed = true
    let observed = try executionBindingStableOpenData(path: stagingPath)
    guard
      observed.0.metadata.device == opened.st_dev,
      observed.0.metadata.inode == opened.st_ino,
      observed.0.metadata.permissions == 0o600,
      observed.0.metadata.owner == UInt32(geteuid()),
      observed.0.metadata.links == 1,
      observed.1 == data
    else { throw ExecutionBindingErrorV1.receiptWriteFailed }
    let renameStatus = stagingPath.withCString { source in
      outputPath.withCString { destination in
        renameatx_np(AT_FDCWD, source, AT_FDCWD, destination, UInt32(RENAME_EXCL))
      }
    }
    guard renameStatus == 0 else {
      if errno == EEXIST { throw ExecutionBindingErrorV1.outputCollision }
      throw ExecutionBindingErrorV1.receiptWriteFailed
    }
    published = true
    let finalObserved = try executionBindingStableOpenData(path: outputPath)
    guard
      finalObserved.0.metadata.device == opened.st_dev,
      finalObserved.0.metadata.inode == opened.st_ino,
      finalObserved.0.metadata.permissions == 0o600,
      finalObserved.0.metadata.owner == UInt32(geteuid()),
      finalObserved.0.metadata.links == 1,
      finalObserved.1 == data
    else { throw ExecutionBindingErrorV1.receiptWriteFailed }
    let parentDescriptor = parentPath.withCString {
      open($0, O_RDONLY | O_DIRECTORY | O_CLOEXEC | O_NOFOLLOW)
    }
    guard parentDescriptor >= 0 else { throw ExecutionBindingErrorV1.receiptWriteFailed }
    guard fsync(parentDescriptor) == 0, close(parentDescriptor) == 0 else {
      _ = close(parentDescriptor)
      throw ExecutionBindingErrorV1.receiptWriteFailed
    }
  } catch {
    if !descriptorClosed {
      _ = close(descriptor)
      descriptorClosed = true
    }
    if let createdDevice, let createdInode {
      let cleanupPath = published ? outputPath : stagingPath
      let cleanupVerifiedAbsent = executionBindingRemoveCreatedPath(
        path: cleanupPath, device: createdDevice, inode: createdInode
      )
      if !cleanupVerifiedAbsent { throw error }
    }
    throw error
  }
}

private func executionBuilderInputRecord(
  root: URL,
  relativeName: String,
  expectedDigest: String,
  schema: String,
  role: String
) throws -> ([String: Any], ExecutionBindingStableFileV1) {
  let record = try executionBindingStableOpenData(
    path: root.appendingPathComponent(relativeName, isDirectory: false).path
  )
  guard record.0.digest == expectedDigest else {
    throw ExecutionBindingErrorV1.invalidMaterializationRecord
  }
  guard
    let object = try JSONSerialization.jsonObject(with: record.1) as? [String: Any],
    object["schema_version"] as? String == schema,
    object["role"] as? String == role,
    executionBindingBoolValue(object["runtime"]) == false,
    executionBindingBoolValue(object["acceptance_eligible"]) == false,
    executionBindingBoolValue(object["release_proof"]) == false,
    executionBindingBoolValue(object["direct_merge"]) == false
  else { throw ExecutionBindingErrorV1.invalidMaterializationRecord }
  return (object, record.0)
}

private func executionBindingCreateDirectory(_ path: String) throws {
  guard executionBindingPathIsCanonical(path) else { throw ExecutionBindingErrorV1.invalidPath }
  guard path.withCString({ mkdir($0, 0o700) }) == 0 else {
    if errno == EEXIST { throw ExecutionBindingErrorV1.outputCollision }
    throw ExecutionBindingErrorV1.invalidOutput
  }
  guard path.withCString({ chmod($0, 0o700) }) == 0 else {
    throw ExecutionBindingErrorV1.invalidOutput
  }
  _ = try executionBindingCanonicalRoot(path)
}

private func executionBindingRun(
  arguments: [String],
  environment: [String: String]
) async throws {
  guard let broker = executionBindingBrokerInputs(environment: environment) else {
    throw ExecutionBindingErrorV1.invalidBrokerInputs
  }
  let parsedArguments = try ExecutionBindingArgumentsV1(arguments: arguments)
  guard environment["KAGIROI_BUILD_BROKER_EXECUTION_CLASS"] == executionBoundaryPolicyExecutionClass
  else { throw ExecutionBindingErrorV1.invalidExecutionClass }
  let evidenceRoot = try executionBindingPrivateDirectory(parsedArguments.evidenceRootPath)
  let outputURL = evidenceRoot.appendingPathComponent(
    "execution-binding.json",
    isDirectory: false
  )
  guard try executionBindingOutputIsAbsent(outputURL.path) else {
    throw ExecutionBindingErrorV1.outputCollision
  }
  let unsigned = try executionBindingStableOpen(
    path: parsedArguments.unsignedBuildProductPath,
    requireExecutable: true
  )
  guard unsigned.digest == parsedArguments.expectedUnsignedBuildProductSHA256 else {
    throw ExecutionBindingErrorV1.invalidFile
  }

  let selfPath = try executionBindingExecutablePath()
  let stableSelf = try executionBindingStableOpen(path: selfPath, requireExecutable: true)
  let signedCode = try executionBindingCodeObservation(selfPath: selfPath, stableSelf: stableSelf)

  let bootRoot = try executionBindingCanonicalRoot(parsedArguments.bootRootPath)
  let treeBefore = try executionBindingSnapshot(at: bootRoot)
  let recordURL = bootRoot.appendingPathComponent("materialization.json", isDirectory: false)
  let record = try executionBindingStableOpenData(path: recordURL.path)
  guard
    record.0.metadata.permissions == 0o600,
    record.0.metadata.owner == UInt32(geteuid()),
    record.0.metadata.links == 1,
    record.0.digest == parsedArguments.expectedBootMaterializationRecordSHA256
  else { throw ExecutionBindingErrorV1.invalidMaterializationRecord }
  let materialization = try executionBindingDecodeMaterializationRecord(data: record.1)
  let treeAfter = try executionBindingSnapshot(at: bootRoot)
  let treeBeforeDigest = try executionBindingTreeDigest(treeBefore)
  let treeAfterDigest = try executionBindingTreeDigest(treeAfter)
  let input = ExecutionBindingValidationInputV1(
    broker: broker,
    currentUserID: UInt32(geteuid()),
    expectedUnsignedBuildProductSHA256: parsedArguments.expectedUnsignedBuildProductSHA256,
    observedUnsignedBuildProductSHA256: unsigned.digest,
    expectedBootMaterializationRecordSHA256:
      parsedArguments.expectedBootMaterializationRecordSHA256,
    observedBootMaterializationRecordSHA256: record.0.digest,
    signedCode: signedCode,
    bootMaterialization: materialization,
    treeBefore: treeBefore,
    treeAfter: treeAfter,
    outputCollision: false
  )
  guard executionBindingInputIsValid(input) else {
    throw ExecutionBindingErrorV1.invalidOutput
  }

  let receipt = ExecutionBindingReceiptV1(
    schemaVersion: executionBindingSchemaVersion,
    role: executionBindingRole,
    actionID: broker.actionID,
    sourceGeneration: broker.sourceGeneration,
    semanticEnvironmentDigest: broker.semanticEnvironmentDigest,
    unsignedBuildProductSHA256: unsigned.digest,
    signedSelfSHA256: signedCode.signedSelfSHA256,
    signedSelfSizeBytes: signedCode.signedSelfSizeBytes,
    signedSelfMode: signedCode.signedSelfMode,
    signedSelfOwner: signedCode.signedSelfOwner,
    signedSelfLinks: signedCode.signedSelfLinks,
    dynamicCDHashAlgorithm: signedCode.dynamicCDHashAlgorithm,
    dynamicCDHash: signedCode.dynamicCDHash,
    staticCDHashAlgorithm: signedCode.staticCDHashAlgorithm,
    staticCDHash: signedCode.staticCDHash,
    signingIdentifier: signedCode.staticIdentifier,
    bootMaterializationRecordSHA256: record.0.digest,
    bootRootTreeSHA256Before: treeBeforeDigest,
    bootRootTreeSHA256After: treeAfterDigest,
    runtime: false,
    acceptanceEligible: false,
    releaseProof: false,
    directMerge: false
  )
  let encoder = JSONEncoder()
  encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
  var receiptData = try encoder.encode(receipt)
  receiptData.append(0x0a)
  try executionBindingWriteReceipt(receiptData, to: outputURL)
  let stableBindingReceipt = try executionBindingStableOpenData(path: outputURL.path)
  guard stableBindingReceipt.1 == receiptData else { throw ExecutionBindingErrorV1.invalidOutput }
  try await executionBoundaryPolicyRun(
    arguments: parsedArguments, broker: broker, bootRoot: bootRoot,
    bootTreeBefore: treeBefore, bindingReceipt: stableBindingReceipt.0, evidenceRoot: evidenceRoot
  )
  print("runtime=true")
  print("acceptance_eligible=false")
  print("release_proof=false")
  print("direct_merge=false")
}

@main
private struct KagiroiContainerizationExecutionBindingDiagnostic {
  static func main() async {
    do {
      try await executionBindingRun(
        arguments: CommandLine.arguments,
        environment: ProcessInfo.processInfo.environment
      )
    } catch {
      FileHandle.standardError.write(
        Data("status=red\nrole=\(executionBindingRole)\nerror=\(error)\n".utf8)
      )
      Darwin.exit(EXIT_FAILURE)
    }
  }
}

private func executionBindingBoolean(_ value: Any?, _ expected: Bool) -> Bool {
  guard let number = value as? NSNumber, CFGetTypeID(number) == CFBooleanGetTypeID() else { return false }
  return number.boolValue == expected
}

func executionBoundaryPolicyBuilderIdentityIsCanonical(
  _ record: [String: Any], digest: String, size: UInt64
) -> Bool {
  let index = "sha256:86463c9df0bd784fab4c7dc88e7dc2e157d6c76ef2c70494c1f12a6702316a46"
  let manifest = "sha256:aa04a0a0a6965f4d2494c8a083b6ddc5ef1a26590a3faeb78a6aeb811899f623"
  return record["containerization_version"] as? String == "0.42.0"
    && record["containerization_revision"] as? String == "c0185aea5c04fcd4d1cfe9359e0066a380835403"
    && record["image_reference"] as? String == "docker.io/linuxkit/kernel@\(index)"
    && record["image_index_digest"] as? String == index
    && record["image_arm64_manifest_digest"] as? String == manifest
    && record["image_store_digest"] as? String == index
    && record["image_store_relative_name"] as? String == "image-store"
    && record["rootfs_relative_name"] as? String == "builder-rootfs.ext4"
    && record["rootfs_digest"] as? String == digest
    && digest == "sha256:6da589d4dcdc2f2fcda2dc2b989d4f3699fafbd8cab84bb6c6a69ea94b272793"
    && size == 6_442_450_944
    && (record["rootfs_size_bytes"] as? NSNumber)?.uint64Value == size
    && (record["rootfs_capacity_bytes"] as? NSNumber)?.uint64Value == size
}

// A fixed static checker in an owned VM. The host compiler/capture observations
// are sealed inputs; their host PID/inode custody is never replayed inside Linux.
private func executionBoundaryPolicyRun(
  arguments: ExecutionBindingArgumentsV1, broker: ExecutionBindingBrokerInputsV1,
  bootRoot: URL, bootTreeBefore: [ExecutionBindingTreeEntryV1],
  bindingReceipt: ExecutionBindingStableFileV1, evidenceRoot: URL
) async throws {
  let manifestSHA = arguments.expectedWorkloadManifestSHA256
  guard let episode = ProcessInfo.processInfo.environment["KAGIROI_BUILD_BROKER_OWNER_EPISODE_DIGEST"],
    executionBindingIsSHA256Digest(episode)
  else { throw ExecutionBindingErrorV1.invalidArguments }
  let builderRoot = try executionBindingCanonicalRoot(arguments.builderInputRootPath)
  let builderRecord = try executionBuilderInputRecord(
    root: builderRoot, relativeName: "boundary-policy-builder-input.json", expectedDigest: arguments.expectedBuilderInputRecordSHA256,
    schema: "kagiroi.containerization.boundary_policy_builder_input.v1",
    role: "diagnostic_boundary_policy_builder_input"
  )
  let builder = try executionBindingStableOpen(path: builderRoot.appendingPathComponent("builder-rootfs.ext4").path)
  guard builderRecord.1.metadata.permissions == 0o600, builder.metadata.permissions == 0o600,
    executionBoundaryPolicyBuilderIdentityIsCanonical(
      builderRecord.0, digest: builder.digest, size: builder.metadata.size)
  else { throw ExecutionBindingErrorV1.invalidMaterializationRecord }
  let workload = try executionBindingCanonicalRoot(arguments.workloadRootPath)
  let manifest = try executionBindingStableOpenData(path: workload.appendingPathComponent("manifest.json").path)
  let producer = try executionBindingStableOpenData(path: workload.appendingPathComponent("producer.json").path)
  guard manifest.0.digest == manifestSHA, manifest.0.metadata.permissions == 0o400,
    producer.0.metadata.permissions == 0o400,
    let values = try JSONSerialization.jsonObject(with: manifest.1) as? [String: Any],
    let provenance = try JSONSerialization.jsonObject(with: producer.1) as? [String: Any],
    Set(values.keys) == ["schema", "role", "source_generation", "producer_action_id", "source_root",
      "git_commit", "worker", "build_inputs", "source_archive", "checker_source_sha256", "operation",
      "timeout_secs", "acceptance_eligible", "release_proof", "direct_merge"],
    values["schema"] as? String == "kagiroi.boundary_policy.workload_input.v1",
    values["role"] as? String == "diagnostic_build_provenance",
    values["source_generation"] as? String == broker.sourceGeneration,
    values["source_root"] as? String == FileManager.default.currentDirectoryPath,
    let sourceRoot = values["source_root"] as? String,
    let gitCommit = values["git_commit"] as? String, gitCommit.count == 40,
    gitCommit.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }),
    let checkerSHA = values["checker_source_sha256"] as? String, executionBindingIsSHA256Digest(checkerSHA),
    values["operation"] as? String == "check boundary-policy",
    (values["timeout_secs"] as? NSNumber)?.intValue == 300,
    provenance["schema"] as? String == "kagiroi.boundary_policy.workload_producer.v1",
    provenance["source_generation"] as? String == broker.sourceGeneration,
    provenance["manifest_sha256"] as? String == manifestSHA,
    provenance["action_id"] as? String == values["producer_action_id"] as? String,
    executionBindingBoolean(provenance["complete"], true),
    ["acceptance_eligible", "release_proof", "direct_merge"].allSatisfy({ executionBindingBoolean(values[$0], false) && executionBindingBoolean(provenance[$0], false) })
  else { throw ExecutionBindingErrorV1.invalidMaterializationRecord }
  let inputs = evidenceRoot.appendingPathComponent("boundary_policy-inputs", isDirectory: true)
  let output = evidenceRoot.appendingPathComponent("boundary_policy-output", isDirectory: true)
  let workspace = evidenceRoot.appendingPathComponent("boundary_policy-workspace.ext4")
  let receiptURL = evidenceRoot.appendingPathComponent("boundary_policy-capture.json")
  for path in [inputs, output, workspace, receiptURL] {
    guard try executionBindingOutputIsAbsent(path.path) else { throw ExecutionBindingErrorV1.outputCollision }
  }
  try executionBindingCreateDirectory(inputs.path)
  try executionBindingCreateDirectory(output.path)
  var digests: [String: String] = [:]
  for (key, leaf, mode, limit) in [
    ("worker", "worker", UInt32(0o500), UInt64(64 << 20)),
    ("build_inputs", "build-inputs.json", UInt32(0o400), UInt64(32 << 20)),
    ("source_archive", "source.tar", UInt32(0o400), UInt64(1 << 30)),
  ] {
    guard let row = values[key] as? [String: Any], Set(row.keys) == ["path", "sha256", "bytes"],
      row["path"] as? String == leaf, let digest = row["sha256"] as? String, executionBindingIsSHA256Digest(digest),
      let size = (row["bytes"] as? NSNumber)?.uint64Value, size > 0, size <= limit
    else { throw ExecutionBindingErrorV1.invalidMaterializationRecord }
    let original = try executionBindingStableOpen(path: workload.appendingPathComponent(leaf).path)
    guard original.digest == digest, original.metadata.size == size, original.metadata.permissions == mode,
      workload.appendingPathComponent(leaf).path.withCString({ src in
        inputs.appendingPathComponent(leaf).path.withCString { copyfile(src, $0, nil, copyfile_flags_t(COPYFILE_DATA | COPYFILE_STAT | COPYFILE_EXCL | COPYFILE_CLONE)) }
      }) == 0
    else { throw ExecutionBindingErrorV1.unstableFile }
    let copied = try executionBindingStableOpen(path: inputs.appendingPathComponent(leaf).path)
    guard copied.digest == original.digest, copied.metadata.size == size, copied.metadata.permissions == mode,
      copied.metadata.links == 1 else { throw ExecutionBindingErrorV1.unstableFile }
    digests[key] = digest
  }
  var nonce = [UInt8](repeating: 0, count: 32)
  guard SecRandomCopyBytes(kSecRandomDefault, nonce.count, &nonce) == errSecSuccess else { throw ExecutionBindingErrorV1.invalidOutput }
  let request: [String: Any] = [
    "schema":"kagiroi.boundary_policy.vm_request.v1", "source_root":sourceRoot,
    "source_generation":broker.sourceGeneration, "git_commit":gitCommit,
    "source_archive_sha256":digests["source_archive"]!, "build_inputs_sha256":digests["build_inputs"]!,
    "checker_source_sha256":checkerSHA, "nonce":nonce.map { String(format:"%02x", $0) }.joined(),
    "acceptance_eligible":false, "release_proof":false, "direct_merge":false,
  ]
  try executionBindingWriteReceipt(try JSONSerialization.data(withJSONObject: request, options: [.sortedKeys]), to: inputs.appendingPathComponent("request.json"))
  let requestRecord = try executionBindingStableOpenData(path: inputs.appendingPathComponent("request.json").path)
  let before = try ["boot":bootTreeBefore, "builder":executionBindingSnapshot(at:builderRoot),
    "workload":executionBindingSnapshot(at:workload), "inputs":executionBindingSnapshot(at:inputs)]
  guard builderRoot.appendingPathComponent("builder-rootfs.ext4").path.withCString({ src in
    workspace.path.withCString { copyfile(src, $0, nil, copyfile_flags_t(COPYFILE_DATA | COPYFILE_STAT | COPYFILE_EXCL | COPYFILE_CLONE)) }
  }) == 0 else { throw ExecutionBindingErrorV1.invalidOutput }
  let workspaceBefore = try executionBindingStableOpen(path: workspace.path)
  guard workspaceBefore.digest == builder.digest, workspaceBefore.metadata.links == 1 else { throw ExecutionBindingErrorV1.unstableFile }
  let controller = KagiroiContainerizationControllerV1()
  let observation = try await controller.observeBoundaryPolicyCapture(
    kernelPath:bootRoot.appendingPathComponent("kernel").path, initfsPath:bootRoot.appendingPathComponent("initfs.ext4").path,
    builderRootfsPath:workspace.path, inputDirectoryPath:inputs.path, outputDirectoryPath:output.path,
    requestSHA256:requestRecord.0.digest, workerSHA256:digests["worker"]!,
    startTimeoutNanoseconds:120_000_000_000, processTimeoutSeconds:420,
    reapTimeoutSeconds:30, stopTimeoutNanoseconds:120_000_000_000
  )
  let bounded = executionProcessObservationIsBounded(observation)
  let stopped = bounded && !observation.quarantined && observation.operationTaskTerminal && observation.observedStates.last == .stopped
  let cleanup = stopped && executionBindingRemoveCreatedPath(path:workspace.path, device:workspaceBefore.metadata.device, inode:workspaceBefore.metadata.inode)
  let after = try ["boot":executionBindingSnapshot(at:bootRoot), "builder":executionBindingSnapshot(at:builderRoot),
    "workload":executionBindingSnapshot(at:workload), "inputs":executionBindingSnapshot(at:inputs)]
  let unchanged = before == after
  var worker: [String: Any]?
  var workerSHA: String?
  if stopped, let record = try? executionBindingStableOpenData(path:output.appendingPathComponent("boundary_policy-worker-result.json").path) {
    worker = try? JSONSerialization.jsonObject(with:record.1) as? [String:Any]
    workerSHA = record.0.digest
  }
  let report = worker?["checker_report"] as? [String:Any]
  let total = (report?["total_checks"] as? NSNumber)?.uint64Value ?? 0
  let passedChecks = (report?["passed_checks"] as? NSNumber)?.uint64Value
  let valid = worker?["schema"] as? String == "kagiroi.boundary_policy.vm_worker_result.v1"
    && worker?["request_sha256"] as? String == String(requestRecord.0.digest.dropFirst(7))
    && worker?["run_id"] as? String == "boundary_policy-vm-" + requestRecord.0.digest
    && worker?["source_generation"] as? String == broker.sourceGeneration
    && worker?["checker_source_sha256"] as? String == values["checker_source_sha256"] as? String
    && total > 0 && passedChecks == total && (report?["failures"] as? [String]) == []
    && ["succeeded", "source_unchanged", "source_stage_removed"].allSatisfy({ executionBindingBoolean(worker?[$0], true) })
    && ["acceptance_eligible", "release_proof", "direct_merge"].allSatisfy({ executionBindingBoolean(worker?[$0], false) })
  let passed = valid && bounded && observation.status == .stoppedObserved && observation.processExitCode == 0 && cleanup && unchanged
  let receipt: [String:Any] = [
    "schema":"kagiroi.containerization.boundary_policy_capture.v1", "role":"diagnostic_boundary_policy_vm_capture",
    "execution_class":executionBoundaryPolicyExecutionClass, "action_id":broker.actionID, "source_generation":broker.sourceGeneration,
    "owner_episode_digest":episode, "semantic_env_digest":broker.semanticEnvironmentDigest,
    "execution_binding_receipt_sha256":bindingReceipt.digest, "workload_manifest_sha256":manifestSHA,
    "workload_producer_sha256":producer.0.digest, "request_sha256":requestRecord.0.digest,
    "worker_result_sha256":workerSHA as Any? ?? NSNull(), "run_id":"boundary_policy-vm-" + requestRecord.0.digest,
    "operation":"check boundary-policy", "observed_states":observation.observedStates.map(\.rawValue),
    "start_call_count":observation.startCallCount, "stop_call_count":observation.stopCallCount,
    "process_create_call_count":observation.processCreateCallCount, "process_start_call_count":observation.processStartCallCount,
    "process_wait_call_count":observation.processWaitCallCount, "process_kill_call_count":observation.processKillCallCount,
    "process_reap_observed_count":observation.processReapObservedCount, "process_delete_call_count":observation.processDeleteCallCount,
    "process_delete_returned":observation.processDeleteReturned, "process_exit_code":observation.processExitCode as Any? ?? NSNull(),
    "agent_close_call_count":observation.agentCloseCallCount, "agent_close_returned":observation.agentCloseReturned,
    "operation_task_terminal":observation.operationTaskTerminal, "status":observation.status.rawValue,
    "quarantined":observation.quarantined, "input_trees_unchanged":unchanged, "input_tree_changes":unchanged ? [] : ["changed"],
    "workspace_cleanup_observed":cleanup, "capture_valid":valid, "passed":passed, "runtime":observation.processStartCallCount == 1,
    "acceptance_eligible":false, "release_proof":false, "direct_merge":false,
  ]
  try executionBindingWriteReceipt(try JSONSerialization.data(withJSONObject:receipt, options:[.sortedKeys]), to:receiptURL)
  guard passed else { throw ExecutionBindingErrorV1.invalidOutput }
}
