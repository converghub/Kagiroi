import CKagiroiContainerizationArchiveBoundary
import CryptoKit
import Darwin
import Foundation
import XCTest

@testable import KagiroiContainerizationBootInputDiagnostic
@testable import KagiroiContainerizationController
@testable import KagiroiContainerizationExecutionBindingDiagnostic

// Provenance: zstd 1.5.7 pinned checkout Tests/ContainerizationArchiveTests/Resources/test.tar.zst, 445 bytes, sha256 d384b246435fa52a0d1c5357ef1e178e2a0f3f365190a9f10cc6f84e3d73b501.
private let pinnedZstdArchiveBase64 = """
  KLUv/WQAG30NAEYTRjhwxc0B/IdO//8/dAHTFQxAwWqrcovu7lUkxc5EeNH7uv0HzkCE6AiL1kSu3FKSNV2oASPAY+PWUjIAOQA4ABLMDjZgKOjrvxKQVVqGO9t6uQDeHCF8oDeV0OGcD4RgPzK6uzs0aUs53Z1vd9/l/mpeDh3sb+pLXa3INCRIIKCAoAA7GvxUVrPvaHZ7f21bfZhGLTQQmNlA5XKJDjADYObIzAfcnWkLRVM1HZEPDIwUISrVRU5Y0WQRSZ69t3YvAjNJk0r0MFGaQo+HQqAJOZyPOiTSGZkUSh6zLtb+dM0upwxtv7paFj2QSghBKT0Sp3ziXxZH875jVZStvXmOe7thGtWbyw1oTLOc1q7rJTpjlP64oEzSxBI5INCCERoZsQP0ZH4YJiAozJxQGwsWsPjY6oggMuPyPwFwatFbxeCMW+AE2nKFAxQ6BiAcKAFzsuiWAloO+JENQHWgmwFiYBguvwlmICvqzlscxM4MkY3eYKs7HQ7QMdwCOyFTpIJ0l7/hO61VGyyjzP0duLwWnGE3EYU+47BlOAYYokXCwiVw4KKcA7l+bqxtk/MCnR3VFg==
  """

final class ContainerizationControllerTests: XCTestCase {
  func testBoundaryPolicyHasOneFixedCommand() throws {
    let digest = "sha256:" + String(repeating: "a", count: 64)
    let args = [
      "runner", "--boundary-policy-capture", "/runner", digest, "/boot", digest,
      "/builder", digest, "/workload", digest, "/evidence",
    ]
    let parsed = try ExecutionBindingArgumentsV1(arguments: args)
    XCTAssertEqual(parsed.bootRootPath, "/boot")
    XCTAssertEqual(parsed.builderInputRootPath, "/builder")
    XCTAssertEqual(parsed.workloadRootPath, "/workload")
    XCTAssertEqual(parsed.evidenceRootPath, "/evidence")
    var otherMode = args
    otherMode[1] = "--surface-capture"
    var relative = args
    relative[8] = "relative"
    var malformed = args
    malformed[9] = digest + ";exec bad"
    for changed in [
      Array(args.dropLast()), args + ["--extra"], ["runner"], otherMode, relative, malformed,
    ] {
      XCTAssertThrowsError(try ExecutionBindingArgumentsV1(arguments: changed))
    }
    let process = KagiroiContainerizationBoundaryPolicyProcessV1(
      requestSHA256: digest, workerSHA256: digest)
    XCTAssertEqual(Array(try process.arguments().suffix(2)), [digest, digest])
    for bad in [
      "", digest + "\n", "sha256:" + String(repeating: "A", count: 64), digest + ";exec bad",
    ] {
      for changed in [
        KagiroiContainerizationBoundaryPolicyProcessV1(requestSHA256: bad, workerSHA256: digest),
        KagiroiContainerizationBoundaryPolicyProcessV1(requestSHA256: digest, workerSHA256: bad),
      ] {
        XCTAssertThrowsError(try changed.arguments())
      }
    }
  }

  func testProcessObservationIsBounded() {
    let canonical = canonicalProcessObservation()
    XCTAssertTrue(executionProcessObservationIsBounded(canonical))
    let accepted: [(String, (inout KagiroiContainerizationProcessObservationV1) -> Void)] = [
      (
        "optional states",
        { $0.observedStates = [.stopped, .starting, .running, .stopping, .stopped] }
      ),
      (
        "timeout kill that was reaped is a clean failure",
        {
          $0.processKillCallCount = 1
          $0.processWaitCallCount = 2
          $0.processExitCode = 137
          $0.status = .failedCleanly
        }
      ),
      (
        "unknown state is quarantined",
        {
          $0.observedStates = [.stopped, .unknown]
          $0.status = .unknownQuarantined
          $0.quarantined = true
        }
      ),
    ]
    for (name, mutate) in accepted {
      var candidate = canonical
      mutate(&candidate)
      XCTAssertTrue(executionProcessObservationIsBounded(candidate), name)
    }
    let rejected: [(String, (inout KagiroiContainerizationProcessObservationV1) -> Void)] = [
      ("missing running", { $0.observedStates = [.stopped, .stopped] }),
      ("missing stopped", { $0.observedStates = [.stopped, .running] }),
      ("duplicate start", { $0.startCallCount = 2 }),
      ("duplicate stop", { $0.stopCallCount = 2 }),
      ("nonzero exit", { $0.processExitCode = 1 }),
      ("timeout kill promoted", { $0.processKillCallCount = 1 }),
      ("missing reap", { $0.processReapObservedCount = 0 }),
      ("missing delete", { $0.processDeleteCallCount = 0 }),
      ("unknown promoted", { $0.observedStates = [.stopped, .unknown, .stopped] }),
      ("nonterminal operation", { $0.operationTaskTerminal = false }),
    ]
    for (name, mutate) in rejected {
      var candidate = canonical
      mutate(&candidate)
      XCTAssertFalse(executionProcessObservationIsBounded(candidate), name)
    }
  }

  func testStoppedIdentityPredicateRejectsIncompleteOrMismatchedObservations() {
    final class IdentityProbe {}

    let instance = IdentityProbe()
    let virtualMachine = IdentityProbe()
    let otherInstance = IdentityProbe()
    let otherVirtualMachine = IdentityProbe()
    let stoppedCandidate = KagiroiContainerizationStoppedIdentityObservationV1(
      instanceIdentity: ObjectIdentifier(instance),
      virtualMachineIdentity: ObjectIdentifier(virtualMachine),
      isStopped: true
    )
    let matchingObservation = KagiroiContainerizationStoppedIdentityObservationV1(
      instanceIdentity: ObjectIdentifier(instance),
      virtualMachineIdentity: ObjectIdentifier(virtualMachine),
      isStopped: true
    )
    let cases:
      [(
        String,
        KagiroiContainerizationStoppedIdentityObservationV1,
        KagiroiContainerizationStoppedIdentityObservationV1?
      )] = [
        ("missing didCreate", stoppedCandidate, nil),
        (
          "not stopped",
          KagiroiContainerizationStoppedIdentityObservationV1(
            instanceIdentity: ObjectIdentifier(instance),
            virtualMachineIdentity: ObjectIdentifier(virtualMachine),
            isStopped: false
          ),
          matchingObservation
        ),
        (
          "instance mismatch",
          stoppedCandidate,
          KagiroiContainerizationStoppedIdentityObservationV1(
            instanceIdentity: ObjectIdentifier(otherInstance),
            virtualMachineIdentity: ObjectIdentifier(virtualMachine),
            isStopped: true
          )
        ),
        (
          "virtual machine mismatch",
          stoppedCandidate,
          KagiroiContainerizationStoppedIdentityObservationV1(
            instanceIdentity: ObjectIdentifier(instance),
            virtualMachineIdentity: ObjectIdentifier(otherVirtualMachine),
            isStopped: true
          )
        ),
      ]

    for (name, candidate, observation) in cases {
      XCTAssertFalse(
        kagiroiContainerizationStoppedIdentityMatches(
          candidate: candidate,
          didCreate: observation
        ),
        name
      )
    }
    XCTAssertTrue(
      kagiroiContainerizationStoppedIdentityMatches(
        candidate: stoppedCandidate, didCreate: matchingObservation))
  }

  func testBootInputOutputRootPredicateRejectsInvalidAndAcceptsCanonicalPaths() {
    let cases = [
      ("", false),
      ("relative/root", false),
      ("/", false),
      ("/private/tmp/materialized-root", true),
    ]
    for (path, expected) in cases {
      XCTAssertEqual(canonicalBootInputOutputRoot(path) != nil, expected, path)
    }
    let archiveCases = [
      ("./exact", true),
      ("exact", true),
      ("/absolute", false),
      ("../escape", false),
      (".", false),
      ("", false),
    ]
    for (path, expected) in archiveCases {
      XCTAssertEqual(canonicalArchiveMemberPath(path) != nil, expected, path)
    }
    let targetCases = [
      ("opt/source", "sibling", true),
      ("opt/source", "./sibling", true),
      ("opt/source", "source", false),
      ("opt/source", "/absolute", false),
      ("opt/source", "../parent", false),
      ("opt/source", "nested/sibling", false),
    ]
    for (source, target, expected) in targetCases {
      XCTAssertEqual(
        oneHopArchiveTargetPath(sourceMember: source, relativeTarget: target) != nil,
        expected,
        "\(source)->\(target)"
      )
    }
  }

  func testBuilderInputIdentityPredicateAcceptsCanonicalAndRejectsBoundedDrift() {
    func accepts(
      reference: String =
        "docker.io/linuxkit/kernel@sha256:86463c9df0bd784fab4c7dc88e7dc2e157d6c76ef2c70494c1f12a6702316a46",
      indexDigest: String =
        "sha256:86463c9df0bd784fab4c7dc88e7dc2e157d6c76ef2c70494c1f12a6702316a46",
      manifestDigest: String =
        "sha256:aa04a0a0a6965f4d2494c8a083b6ddc5ef1a26590a3faeb78a6aeb811899f623",
      platformOS: String = "linux",
      platformArchitecture: String = "arm64",
      platformVariant: String? = "v8",
      schemaVersion: String = "kagiroi.containerization.boundary_policy_builder_input.v1",
      role: String = "diagnostic_boundary_policy_builder_input",
      rootfsRelativeName: String = "builder-rootfs.ext4",
      imageStoreRelativeName: String = "image-store",
      capacityInBytes: UInt64 = 6 * 1024 * 1024 * 1024,
      runtime: Bool = false,
      acceptanceEligible: Bool = false,
      releaseProof: Bool = false,
      directMerge: Bool = false
    ) -> Bool {
      builderInputIdentityIsCanonical(
        reference: reference,
        indexDigest: indexDigest,
        manifestDigest: manifestDigest,
        platformOS: platformOS,
        platformArchitecture: platformArchitecture,
        platformVariant: platformVariant,
        schemaVersion: schemaVersion,
        role: role,
        rootfsRelativeName: rootfsRelativeName,
        imageStoreRelativeName: imageStoreRelativeName,
        capacityInBytes: capacityInBytes,
        runtime: runtime,
        acceptanceEligible: acceptanceEligible,
        releaseProof: releaseProof,
        directMerge: directMerge
      )
    }

    XCTAssertTrue(accepts())
    XCTAssertFalse(accepts(indexDigest: "sha256:" + String(repeating: "0", count: 64)))
    XCTAssertFalse(accepts(manifestDigest: "sha256:" + String(repeating: "1", count: 64)))
    XCTAssertFalse(accepts(platformOS: "darwin"))
    XCTAssertFalse(accepts(platformArchitecture: "amd64"))
    XCTAssertFalse(accepts(platformVariant: "v7"))
    XCTAssertFalse(accepts(schemaVersion: "kagiroi.containerization.boundary_policy_builder_input.v2"))
    XCTAssertFalse(accepts(role: "production_boundary_policy_builder_input"))
    XCTAssertFalse(accepts(rootfsRelativeName: "../builder-rootfs.ext4"))
    XCTAssertFalse(accepts(imageStoreRelativeName: "../image-store"))
    XCTAssertFalse(accepts(capacityInBytes: 1))
    XCTAssertFalse(accepts(runtime: true))
    XCTAssertFalse(accepts(acceptanceEligible: true))
    XCTAssertFalse(accepts(releaseProof: true))
    XCTAssertFalse(accepts(directMerge: true))
  }

  func testBoundedZstdArchiveRejectsOutputLimitAndTruncation() throws {
    let compressed = try XCTUnwrap(
      Data(base64Encoded: pinnedZstdArchiveBase64.trimmingCharacters(in: .whitespacesAndNewlines))
    )
    XCTAssertEqual(compressed.count, 445)
    let fixtureDigest = SHA256.hash(data: compressed).map { String(format: "%02x", $0) }.joined()
    XCTAssertEqual(
      fixtureDigest,
      "d384b246435fa52a0d1c5357ef1e178e2a0f3f365190a9f10cc6f84e3d73b501"
    )
    let root = FileManager.default.temporaryDirectory
      .appendingPathComponent(
        "kagiroi-zstd-\(UUID().uuidString)", isDirectory: true
      )
    try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
    defer { try? FileManager.default.removeItem(at: root) }

    let sourceURL = root.appendingPathComponent("source")
    try compressed.write(to: sourceURL)
    let successURL = root.appendingPathComponent("success")
    let successSourceFD = sourceURL.path.withCString { open($0, O_RDONLY | O_CLOEXEC) }
    let successOutputFD = successURL.path.withCString {
      open($0, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0o600)
    }
    guard successSourceFD >= 0, successOutputFD >= 0 else {
      XCTFail("success fixture FDs")
      return
    }
    var successWritten: UInt64 = 0
    let successStatus = kagiroi_bounded_zstd_decompress_fd_v1(
      successSourceFD, successOutputFD, 6 * 1024 * 1024 * 1024, &successWritten
    )
    XCTAssertEqual(close(successSourceFD), 0)
    XCTAssertEqual(close(successOutputFD), 0)
    guard successStatus == 0, successWritten > 1 else {
      XCTFail("successful zstd fixture")
      return
    }
    let limitedCap = successWritten - 1

    let limitedURL = root.appendingPathComponent("limited")
    let limitedSourceFD = sourceURL.path.withCString { open($0, O_RDONLY | O_CLOEXEC) }
    let limitedOutputFD = limitedURL.path.withCString {
      open($0, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0o600)
    }
    guard limitedSourceFD >= 0, limitedOutputFD >= 0 else {
      XCTFail("limited fixture FDs")
      return
    }
    var limitedWritten: UInt64 = 0
    let limitedStatus = kagiroi_bounded_zstd_decompress_fd_v1(
      limitedSourceFD, limitedOutputFD, limitedCap, &limitedWritten
    )
    XCTAssertNotEqual(limitedStatus, 0)
    XCTAssertEqual(limitedWritten, 0)
    XCTAssertEqual(close(limitedSourceFD), 0)
    XCTAssertEqual(close(limitedOutputFD), 0)
    let limitedAttributes = try FileManager.default.attributesOfItem(atPath: limitedURL.path)
    let limitedSize = (limitedAttributes[.size] as? NSNumber)?.uint64Value ?? UInt64.max
    XCTAssertLessThanOrEqual(limitedSize, limitedCap)

    let truncatedURL = root.appendingPathComponent("truncated-source")
    try Data(compressed.dropLast()).write(to: truncatedURL)
    let truncatedOutputURL = root.appendingPathComponent("truncated")
    let truncatedSourceFD = truncatedURL.path.withCString {
      open($0, O_RDONLY | O_CLOEXEC)
    }
    let truncatedOutputFD = truncatedOutputURL.path.withCString {
      open($0, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0o600)
    }
    guard truncatedSourceFD >= 0, truncatedOutputFD >= 0 else {
      XCTFail("truncated fixture FDs")
      return
    }
    var truncatedWritten: UInt64 = 0
    let truncatedStatus = kagiroi_bounded_zstd_decompress_fd_v1(
      truncatedSourceFD, truncatedOutputFD, successWritten, &truncatedWritten
    )
    XCTAssertNotEqual(truncatedStatus, 0)
    XCTAssertEqual(truncatedWritten, 0)
    XCTAssertEqual(close(truncatedSourceFD), 0)
    XCTAssertEqual(close(truncatedOutputFD), 0)
  }

  func testExecutionBindingPredicateAcceptsCanonicalInput() {
    XCTAssertTrue(executionBindingInputIsValid(canonicalExecutionBindingInput()))
  }

  func testExecutionBindingPredicateRejectsBoundedInvalidInputs() {
    let canonical = canonicalExecutionBindingInput()
    let zeroDigest = "sha256:" + String(repeating: "0", count: 64)
    let arm64BlobPath =
      "image-store/content/blobs/sha256/" + String(executionBindingArm64ManifestDigest.dropFirst(7))
    let cases: [(String, (inout ExecutionBindingValidationInputV1) -> Void)] = [
      ("missing action id", { $0.broker.actionID = "" }),
      ("malformed source generation", { $0.broker.sourceGeneration = "source" }),
      (
        "malformed semantic environment digest",
        { $0.broker.semanticEnvironmentDigest = "environment" }
      ),
      (
        "wrong unsigned digest",
        { $0.observedUnsignedBuildProductSHA256 = zeroDigest }
      ),
      (
        "malformed signed digest",
        { $0.signedCode.signedSelfSHA256 = "sha256:0" }
      ),
      (
        "wrong record digest",
        { $0.observedBootMaterializationRecordSHA256 = zeroDigest }
      ),
      ("missing entitlement", { $0.signedCode.staticEntitlements = [:] }),
      (
        "false entitlement",
        { $0.signedCode.staticEntitlements[executionBindingVirtualizationEntitlement] = false }
      ),
      (
        "extra entitlement",
        { $0.signedCode.staticEntitlements["com.apple.security.get-task-allow"] = true }
      ),
      (
        "static dynamic mismatch",
        { $0.signedCode.staticCDHash = String(repeating: "f", count: 40) }
      ),
      (
        "static dynamic identifier mismatch",
        { $0.signedCode.staticIdentifier = "other.identifier" }
      ),
      (
        "task entitlement false",
        { $0.signedCode.taskVirtualizationEntitlement = false }
      ),
      (
        "signed-self mode",
        { $0.signedCode.signedSelfMode = 0o644 }
      ),
      (
        "signed-self owner",
        { $0.signedCode.signedSelfOwner += 1 }
      ),
      (
        "signed-self nlink",
        { $0.signedCode.signedSelfLinks = 2 }
      ),
      ("record schema", { $0.bootMaterialization.schemaVersion = "other" }),
      ("record role", { $0.bootMaterialization.role = "other" }),
      ("record true flag", { $0.bootMaterialization.runtime = true }),
      ("record name", { $0.bootMaterialization.kernelRelativeName = "other" }),
      (
        "record digest",
        { $0.bootMaterialization.kernelDigest = zeroDigest }
      ),
      ("record size", { $0.bootMaterialization.initfsSizeBytes += 1 }),
      ("symlink", { $0.treeBefore[1].kind = "symlink" }),
      ("special", { $0.treeBefore[1].kind = "special" }),
      ("nlink", { $0.treeBefore[2].links += 1 }),
      ("mode", { $0.treeBefore[0].mode = 0o750 }),
      ("owner", { $0.treeBefore[0].owner += 1 }),
      ("tree drift", { $0.treeAfter[0].mode = 0o750 }),
      (
        "same-action allocation drift",
        { $0.treeAfter[0].allocatedBytes += 1 }
      ),
      (
        "missing pinned blob",
        {
          $0.treeBefore.removeAll { $0.relativePath == arm64BlobPath }
          $0.treeAfter.removeAll { $0.relativePath == arm64BlobPath }
          $0.bootMaterialization.imageStoreSizeBytes -= 10
        }
      ),
      (
        "blob filename/content mismatch",
        {
          if let index = $0.treeBefore.firstIndex(where: { $0.relativePath == arm64BlobPath }) {
            $0.treeBefore[index].digest = executionBindingOCIIndexDigest
          }
          if let index = $0.treeAfter.firstIndex(where: { $0.relativePath == arm64BlobPath }) {
            $0.treeAfter[index].digest = executionBindingOCIIndexDigest
          }
        }
      ),
      (
        "unexpected image-store regular",
        {
          if let index = $0.treeBefore.firstIndex(where: {
            $0.relativePath == "image-store/state.json"
          }) {
            $0.treeBefore[index].relativePath = "image-store/other.json"
          }
          if let index = $0.treeAfter.firstIndex(where: {
            $0.relativePath == "image-store/state.json"
          }) {
            $0.treeAfter[index].relativePath = "image-store/other.json"
          }
        }
      ),
      ("output collision", { $0.outputCollision = true }),
    ]
    for (name, mutate) in cases {
      var candidate = canonical
      mutate(&candidate)
      XCTAssertFalse(executionBindingInputIsValid(candidate), name)
    }
  }

}

private func canonicalProcessObservation() -> KagiroiContainerizationProcessObservationV1 {
  KagiroiContainerizationProcessObservationV1(
    observedStates: [.stopped, .running, .stopped],
    startCallCount: 1,
    stopCallCount: 1,
    agentDialCallCount: 1,
    agentCloseCallCount: 1,
    agentCloseReturned: true,
    processCreateCallCount: 1,
    processStartCallCount: 1,
    processWaitCallCount: 1,
    processKillCallCount: 0,
    processReapObservedCount: 1,
    processDeleteCallCount: 1,
    processDeleteReturned: true,
    processExitCode: 0,
    operationTaskTerminal: true,
    status: .stoppedObserved,
    quarantined: false
  )
}

private func canonicalExecutionBindingInput() -> ExecutionBindingValidationInputV1 {
  let userID = UInt32(geteuid())
  let kernelDigest = "sha256:" + String(repeating: "f", count: 64)
  let initfsDigest = "sha256:" + String(repeating: "0", count: 64)
  let recordDigest = "sha256:" + String(repeating: "b", count: 64)
  let stateDigest = "sha256:" + String(repeating: "3", count: 64)
  let tree: [ExecutionBindingTreeEntryV1] = [
    ExecutionBindingTreeEntryV1(
      relativePath: "", kind: "directory", mode: 0o700, owner: userID, links: 2,
      sizeBytes: 4096, allocatedBytes: 4096, digest: ""
    ),
    ExecutionBindingTreeEntryV1(
      relativePath: "image-store", kind: "directory", mode: 0o700, owner: userID, links: 2,
      sizeBytes: 4096, allocatedBytes: 4096, digest: ""
    ),
    ExecutionBindingTreeEntryV1(
      relativePath: "image-store/content", kind: "directory", mode: 0o700, owner: userID, links: 2,
      sizeBytes: 4096, allocatedBytes: 4096, digest: ""
    ),
    ExecutionBindingTreeEntryV1(
      relativePath: "image-store/content/blobs", kind: "directory", mode: 0o700, owner: userID,
      links: 2, sizeBytes: 4096, allocatedBytes: 4096, digest: ""
    ),
    ExecutionBindingTreeEntryV1(
      relativePath: "image-store/content/blobs/sha256", kind: "directory", mode: 0o700,
      owner: userID, links: 2, sizeBytes: 4096, allocatedBytes: 4096, digest: ""
    ),
    ExecutionBindingTreeEntryV1(
      relativePath:
        "image-store/content/blobs/sha256/71f6c228becbb32398ee44b8569249524722c2e11030f61cc7a5673695e5a422",
      kind: "regular", mode: 0o600, owner: userID, links: 1,
      sizeBytes: 10, allocatedBytes: 4096,
      digest: executionBindingArm64ManifestDigest
    ),
    ExecutionBindingTreeEntryV1(
      relativePath:
        "image-store/content/blobs/sha256/cde8a93f9861c664bf2b74b4e2893cf877680806f12e7e989eb9c51b2f2e93bf",
      kind: "regular", mode: 0o600, owner: userID, links: 1,
      sizeBytes: 10, allocatedBytes: 4096,
      digest: executionBindingOCIIndexDigest
    ),
    ExecutionBindingTreeEntryV1(
      relativePath: "image-store/content/ingest", kind: "directory", mode: 0o700,
      owner: userID, links: 2, sizeBytes: 64, allocatedBytes: 0, digest: ""
    ),
    ExecutionBindingTreeEntryV1(
      relativePath: "image-store/state.json", kind: "regular", mode: 0o600, owner: userID,
      links: 1, sizeBytes: 24, allocatedBytes: 4096,
      digest: stateDigest
    ),
    ExecutionBindingTreeEntryV1(
      relativePath: "initfs.ext4", kind: "regular", mode: 0o600, owner: userID, links: 1,
      sizeBytes: 8192, allocatedBytes: 8192, digest: initfsDigest
    ),
    ExecutionBindingTreeEntryV1(
      relativePath: "kernel", kind: "regular", mode: 0o600, owner: userID, links: 1,
      sizeBytes: 4096, allocatedBytes: 4096, digest: kernelDigest
    ),
    ExecutionBindingTreeEntryV1(
      relativePath: "materialization.json", kind: "regular", mode: 0o600, owner: userID, links: 1,
      sizeBytes: 1024, allocatedBytes: 4096, digest: recordDigest
    ),
  ]
  return ExecutionBindingValidationInputV1(
    broker: ExecutionBindingBrokerInputsV1(
      actionID: "sha256:" + String(repeating: "a", count: 64),
      sourceGeneration: "sha256:" + String(repeating: "1", count: 64),
      semanticEnvironmentDigest: "sha256:" + String(repeating: "2", count: 64)
    ),
    currentUserID: userID,
    expectedUnsignedBuildProductSHA256: "sha256:" + String(repeating: "c", count: 64),
    observedUnsignedBuildProductSHA256: "sha256:" + String(repeating: "c", count: 64),
    expectedBootMaterializationRecordSHA256: recordDigest,
    observedBootMaterializationRecordSHA256: recordDigest,
    signedCode: ExecutionBindingSignedCodeObservationV1(
      signedSelfSHA256: "sha256:" + String(repeating: "e", count: 64),
      signedSelfSizeBytes: 4096,
      signedSelfMode: 0o755,
      signedSelfOwner: userID,
      signedSelfLinks: 1,
      dynamicCDHashAlgorithm: 2,
      dynamicCDHash: String(repeating: "e", count: 40),
      staticCDHashAlgorithm: 2,
      staticCDHash: String(repeating: "e", count: 40),
      dynamicIdentifier: "kagiroi.containerization.execution-binding-diagnostic",
      staticIdentifier: "kagiroi.containerization.execution-binding-diagnostic",
      staticEntitlements: [executionBindingVirtualizationEntitlement: true],
      taskVirtualizationEntitlement: true
    ),
    bootMaterialization: ExecutionBindingBootMaterializationObservationV1(
      schemaVersion: "kagiroi.containerization.boot_input_materialization.v1",
      role: "diagnostic_input_materialization",
      kernelRelativeName: "kernel",
      kernelDigest: kernelDigest,
      kernelSizeBytes: 4096,
      kernelAllocatedBytes: 8192,
      initfsRelativeName: "initfs.ext4",
      initfsDigest: initfsDigest,
      initfsSizeBytes: 8192,
      initfsAllocatedBytes: 16384,
      imageStoreRelativeName: "image-store",
      imageStoreDigest: executionBindingOCIIndexDigest,
      imageStoreSizeBytes: 16492,
      imageStoreAllocatedBytes: 1,
      upstreamKernelURL: executionBindingKernelURL,
      upstreamArchiveSHA256: executionBindingKernelArchiveSHA256,
      upstreamArchiveMember: executionBindingKernelArchiveMember,
      upstreamVminitIndexDigest: executionBindingOCIIndexDigest,
      upstreamVminitArm64V8ManifestDigest: executionBindingArm64ManifestDigest,
      runtime: false,
      acceptanceEligible: false,
      releaseProof: false,
      directMerge: false
    ),
    treeBefore: tree,
    treeAfter: tree,
    outputCollision: false
  )
}
