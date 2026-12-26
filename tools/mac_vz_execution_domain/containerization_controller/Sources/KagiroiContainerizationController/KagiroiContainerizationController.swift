import Containerization
import ContainerizationOCI
import Darwin
import Foundation

struct KagiroiContainerizationStoppedIdentityObservationV1 {
  let instanceIdentity: ObjectIdentifier
  let virtualMachineIdentity: ObjectIdentifier
  let isStopped: Bool
}

func kagiroiContainerizationStoppedIdentityMatches(
  candidate: KagiroiContainerizationStoppedIdentityObservationV1,
  didCreate: KagiroiContainerizationStoppedIdentityObservationV1?
) -> Bool {
  guard let didCreate, candidate.isStopped, didCreate.isStopped else {
    return false
  }
  return candidate.instanceIdentity == didCreate.instanceIdentity
    && candidate.virtualMachineIdentity == didCreate.virtualMachineIdentity
}

enum KagiroiContainerizationControllerErrorV1: Error, Equatable {
  case fixedProcessInputInvalid
  case instanceAlreadyPrepared
  case lifecycleAlreadyAttempted
  case stoppedIdentityObservationMismatch
}

package enum KagiroiContainerizationObservedStateV1: String, Codable, Sendable {
  case starting
  case running
  case stopping
  case stopped
  case unknown
}

package enum KagiroiContainerizationProcessStatusV1: String, Codable, Sendable {
  case stoppedObserved = "stopped_observed"
  case failedCleanly = "failed_cleanly"
  case unknownQuarantined = "unknown_quarantined"
}

package struct KagiroiContainerizationProcessObservationV1: Equatable, Sendable {
  package var observedStates: [KagiroiContainerizationObservedStateV1]
  package var startCallCount: UInt32
  package var stopCallCount: UInt32
  package var agentDialCallCount: UInt32
  package var agentCloseCallCount: UInt32
  package var agentCloseReturned: Bool
  package var processCreateCallCount: UInt32
  package var processStartCallCount: UInt32
  package var processWaitCallCount: UInt32
  package var processKillCallCount: UInt32
  package var processReapObservedCount: UInt32
  package var processDeleteCallCount: UInt32
  package var processDeleteReturned: Bool
  package var processExitCode: Int32?
  package var operationTaskTerminal: Bool
  package var status: KagiroiContainerizationProcessStatusV1
  package var quarantined: Bool

  package init(
    observedStates: [KagiroiContainerizationObservedStateV1],
    startCallCount: UInt32,
    stopCallCount: UInt32,
    agentDialCallCount: UInt32,
    agentCloseCallCount: UInt32,
    agentCloseReturned: Bool,
    processCreateCallCount: UInt32,
    processStartCallCount: UInt32,
    processWaitCallCount: UInt32,
    processKillCallCount: UInt32,
    processReapObservedCount: UInt32,
    processDeleteCallCount: UInt32,
    processDeleteReturned: Bool,
    processExitCode: Int32?,
    operationTaskTerminal: Bool,
    status: KagiroiContainerizationProcessStatusV1,
    quarantined: Bool
  ) {
    self.observedStates = observedStates
    self.startCallCount = startCallCount
    self.stopCallCount = stopCallCount
    self.agentDialCallCount = agentDialCallCount
    self.agentCloseCallCount = agentCloseCallCount
    self.agentCloseReturned = agentCloseReturned
    self.processCreateCallCount = processCreateCallCount
    self.processStartCallCount = processStartCallCount
    self.processWaitCallCount = processWaitCallCount
    self.processKillCallCount = processKillCallCount
    self.processReapObservedCount = processReapObservedCount
    self.processDeleteCallCount = processDeleteCallCount
    self.processDeleteReturned = processDeleteReturned
    self.processExitCode = processExitCode
    self.operationTaskTerminal = operationTaskTerminal
    self.status = status
    self.quarantined = quarantined
  }
}

/// The one process this package runs in its VM: the static boundary checker.
/// The request and the worker are named by digest, so no caller text reaches
/// the shell.
package struct KagiroiContainerizationBoundaryPolicyProcessV1: Sendable {
  package static let containerID = "kagiroi-boundary-policy-checker"
  let requestSHA256: String
  let workerSHA256: String

  package func arguments() throws -> [String] {
    for digest in [requestSHA256, workerSHA256] {
      guard digest.hasPrefix("sha256:"), digest.utf8.count == 71,
        digest.dropFirst(7).utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) })
      else { throw KagiroiContainerizationControllerErrorV1.fixedProcessInputInvalid }
    }
    let script = """
      umask 077
      request_sha256="$1"
      worker_sha256="$2"
      set -- $(sha256sum /kagiroi-input/request.json)
      test "$1" = "${request_sha256#sha256:}"
      set -- $(sha256sum /kagiroi-input/worker)
      test "$1" = "${worker_sha256#sha256:}"
      exec /kagiroi-input/worker check boundary-policy --request-sha256 "$request_sha256" > /kagiroi-output/worker.stdout 2> /kagiroi-output/worker.stderr
      """
    return ["/bin/sh", "-eu", "-c", script, Self.containerID, requestSHA256, workerSHA256]
  }
}

private enum KagiroiContainerizationOperationOutcomeV1 {
  case succeeded
  case failed
}

private final class KagiroiContainerizationOperationCompletionV1: @unchecked Sendable {
  private let lock = NSLock()
  private var outcome: KagiroiContainerizationOperationOutcomeV1?

  func finish(_ outcome: KagiroiContainerizationOperationOutcomeV1) {
    lock.lock()
    defer { lock.unlock() }
    self.outcome = outcome
  }

  func current() -> KagiroiContainerizationOperationOutcomeV1? {
    lock.lock()
    defer { lock.unlock() }
    return outcome
  }
}

private final class KagiroiContainerizationStoppedIdentityRecorderV1: @unchecked Sendable {
  private let lock = NSLock()
  private var observation: KagiroiContainerizationStoppedIdentityObservationV1?

  func record(_ observation: KagiroiContainerizationStoppedIdentityObservationV1) {
    lock.lock()
    defer { lock.unlock() }
    self.observation = observation
  }

  func take() -> KagiroiContainerizationStoppedIdentityObservationV1? {
    lock.lock()
    defer { lock.unlock() }
    let observation = self.observation
    self.observation = nil
    return observation
  }
}

private final class KagiroiContainerizationInstanceExtensionV1:
  VZInstanceExtension, @unchecked Sendable
{
  private weak var recorder: KagiroiContainerizationStoppedIdentityRecorderV1?

  init(recorder: KagiroiContainerizationStoppedIdentityRecorderV1) {
    self.recorder = recorder
  }

  func didCreate(_ instance: VZVirtualMachineInstance) throws {
    let isStopped: Bool
    if case .stopped = instance.vzVirtualMachine.state {
      isStopped = true
    } else {
      isStopped = false
    }
    recorder?.record(
      KagiroiContainerizationStoppedIdentityObservationV1(
        instanceIdentity: ObjectIdentifier(instance),
        virtualMachineIdentity: ObjectIdentifier(instance.vzVirtualMachine),
        isStopped: isStopped
      )
    )
  }
}

private actor KagiroiContainerizationInstanceOwnerV1 {
  private var instance: VZVirtualMachineInstance?
  private var operationTask: Task<Void, Never>?
  private var observedStates: [KagiroiContainerizationObservedStateV1] = []
  private var unknownObserved = false
  private var startCallCount: UInt32 = 0
  private var stopCallCount: UInt32 = 0
  private var containedProcessAttempted = false

  func prepare(configuration: VZVirtualMachineInstance.Configuration) throws -> Bool {
    guard instance == nil else {
      throw KagiroiContainerizationControllerErrorV1.instanceAlreadyPrepared
    }

    let recorder = KagiroiContainerizationStoppedIdentityRecorderV1()
    var prepared = configuration
    prepared.extensions = [KagiroiContainerizationInstanceExtensionV1(recorder: recorder)]
    let candidate = try VZVirtualMachineInstance(with: { candidate in
      candidate = prepared
    })

    let isStopped: Bool
    if case .stopped = candidate.vzVirtualMachine.state {
      isStopped = true
    } else {
      isStopped = false
    }
    let candidateObservation = KagiroiContainerizationStoppedIdentityObservationV1(
      instanceIdentity: ObjectIdentifier(candidate),
      virtualMachineIdentity: ObjectIdentifier(candidate.vzVirtualMachine),
      isStopped: isStopped
    )
    guard
      kagiroiContainerizationStoppedIdentityMatches(
        candidate: candidateObservation,
        didCreate: recorder.take()
      )
    else {
      throw KagiroiContainerizationControllerErrorV1.stoppedIdentityObservationMismatch
    }

    instance = candidate
    return true
  }

  private func observeState(
    of instance: VZVirtualMachineInstance
  ) async -> KagiroiContainerizationObservedStateV1 {
    let observed: KagiroiContainerizationObservedStateV1
    switch instance.state {
    case .starting:
      observed = .starting
    case .running:
      observed = .running
    case .stopping:
      observed = .stopping
    case .stopped:
      observed = .stopped
    case .unknown:
      observed = .unknown
    }
    if observed == .unknown {
      unknownObserved = true
    }
    if observedStates.last != observed {
      observedStates.append(observed)
    }
    return observed
  }

  private func awaitOperation(
    _ completion: KagiroiContainerizationOperationCompletionV1,
    instance: VZVirtualMachineInstance,
    timeoutNanoseconds: UInt64
  ) async -> KagiroiContainerizationOperationOutcomeV1? {
    let clock = ContinuousClock()
    guard timeoutNanoseconds <= UInt64(Int64.max) else { return nil }
    let deadline = clock.now.advanced(by: .nanoseconds(Int64(timeoutNanoseconds)))
    while clock.now < deadline {
      if let outcome = completion.current() {
        if let operationTask {
          await operationTask.value
          self.operationTask = nil
        }
        return outcome
      }
      _ = await observeState(of: instance)
      if Task.isCancelled { return nil }
      do {
        try await Task.sleep(for: .milliseconds(10))
      } catch {
        return nil
      }
    }
    _ = await observeState(of: instance)
    guard let outcome = completion.current() else { return nil }
    if let operationTask {
      await operationTask.value
      self.operationTask = nil
    }
    return outcome
  }

  private func startOnce(
    _ instance: VZVirtualMachineInstance,
    timeoutNanoseconds: UInt64
  ) async -> KagiroiContainerizationOperationOutcomeV1? {
    guard startCallCount == 0, operationTask == nil else { return nil }
    startCallCount = 1
    let completion = KagiroiContainerizationOperationCompletionV1()
    operationTask = Task {
      do {
        _ = try await instance.start()
        completion.finish(.succeeded)
      } catch {
        completion.finish(.failed)
      }
    }
    return await awaitOperation(
      completion, instance: instance, timeoutNanoseconds: timeoutNanoseconds
    )
  }

  private func stopOnce(
    _ instance: VZVirtualMachineInstance,
    timeoutNanoseconds: UInt64
  ) async -> KagiroiContainerizationOperationOutcomeV1? {
    guard stopCallCount == 0, operationTask == nil else { return nil }
    stopCallCount = 1
    let completion = KagiroiContainerizationOperationCompletionV1()
    operationTask = Task {
      do {
        try await instance.stop()
        completion.finish(.succeeded)
      } catch {
        completion.finish(.failed)
      }
    }
    return await awaitOperation(
      completion, instance: instance, timeoutNanoseconds: timeoutNanoseconds
    )
  }

  private func containedProcessRuntimeSpec(
    rootfsPath: String,
    containerID: String,
    arguments: [String],
    inputAttachment: AttachedFilesystem,
    outputAttachment: AttachedFilesystem
  ) -> ContainerizationOCI.Spec {
    let process = ContainerizationOCI.Process(
      args: arguments,
      cwd: "/",
      env: ["PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"],
      noNewPrivileges: false,
      user: .init(uid: 0, gid: 0, umask: 0o022),
      terminal: false
    )
    let mounts: [ContainerizationOCI.Mount] = [
      .init(type: "proc", source: "proc", destination: "/proc"),
      .init(
        type: "sysfs", source: "sysfs", destination: "/sys", options: ["nosuid", "noexec", "nodev"]),
      .init(
        type: "devtmpfs", source: "none", destination: "/dev", options: ["nosuid", "mode=755"]),
      .init(
        type: "devpts", source: "devpts", destination: "/dev/pts",
        options: ["nosuid", "noexec", "newinstance", "gid=5", "mode=0620", "ptmxmode=0666"]),
      .init(
        type: "tmpfs", source: "tmpfs", destination: "/dev/shm",
        options: ["nosuid", "noexec", "nodev", "mode=1777"]),
      .init(
        type: "none",
        source: "/run/virtiofs/\(inputAttachment.source)",
        destination: "/kagiroi-input",
        options: ["bind", "ro"]
      ),
      .init(
        type: "none",
        source: "/run/virtiofs/\(outputAttachment.source)",
        destination: "/kagiroi-output",
        options: ["bind"]
      ),
    ]
    return ContainerizationOCI.Spec(
      version: "1.2.0",
      process: process,
      hostname: containerID,
      mounts: mounts,
      root: .init(path: rootfsPath, readonly: false),
      linux: .init(
        resources: .init(),
        cgroupsPath: "/container/\(containerID)",
        namespaces: [
          .init(type: .cgroup),
          .init(type: .ipc),
          .init(type: .mount),
          .init(type: .pid),
          .init(type: .uts),
        ]
      )
    )
  }

  private func containedProcessResult(
    agentDialCallCount: UInt32,
    agentCloseCallCount: UInt32,
    agentCloseReturned: Bool = false,
    processCreateCallCount: UInt32,
    processStartCallCount: UInt32,
    processWaitCallCount: UInt32,
    processKillCallCount: UInt32,
    processReapObservedCount: UInt32,
    processDeleteCallCount: UInt32,
    processDeleteReturned: Bool = false,
    processExitCode: Int32?,
    operationTaskTerminal: Bool,
    status: KagiroiContainerizationProcessStatusV1
  ) -> KagiroiContainerizationProcessObservationV1 {
    let finalStatus = unknownObserved ? .unknownQuarantined : status
    return KagiroiContainerizationProcessObservationV1(
      observedStates: observedStates,
      startCallCount: startCallCount,
      stopCallCount: stopCallCount,
      agentDialCallCount: agentDialCallCount,
      agentCloseCallCount: agentCloseCallCount,
      agentCloseReturned: agentCloseReturned,
      processCreateCallCount: processCreateCallCount,
      processStartCallCount: processStartCallCount,
      processWaitCallCount: processWaitCallCount,
      processKillCallCount: processKillCallCount,
      processReapObservedCount: processReapObservedCount,
      processDeleteCallCount: processDeleteCallCount,
      processDeleteReturned: processDeleteReturned,
      processExitCode: processExitCode,
      operationTaskTerminal: operationTaskTerminal,
      status: finalStatus,
      quarantined: finalStatus == .unknownQuarantined
    )
  }

  func observeContainedProcess(
    process: KagiroiContainerizationBoundaryPolicyProcessV1,
    kernelPath: String,
    initfsPath: String,
    builderRootfsPath: String,
    inputDirectoryPath: String,
    outputDirectoryPath: String,
    startTimeoutNanoseconds: UInt64,
    processTimeoutSeconds: Int64,
    reapTimeoutSeconds: Int64,
    stopTimeoutNanoseconds: UInt64
  ) async throws -> KagiroiContainerizationProcessObservationV1 {
    guard !containedProcessAttempted else {
      throw KagiroiContainerizationControllerErrorV1.lifecycleAlreadyAttempted
    }
    let arguments = try process.arguments()
    let containerID = KagiroiContainerizationBoundaryPolicyProcessV1.containerID
    containedProcessAttempted = true

    var agentDialCallCount: UInt32 = 0
    var agentCloseCallCount: UInt32 = 0
    var agentCloseReturned = false
    var processCreateCallCount: UInt32 = 0
    var processStartCallCount: UInt32 = 0
    var processWaitCallCount: UInt32 = 0
    var processKillCallCount: UInt32 = 0
    var processReapObservedCount: UInt32 = 0
    var processDeleteCallCount: UInt32 = 0
    var processDeleteReturned = false
    var processExitCode: Int32?
    var processPotentiallyLive = false
    var processCleanupAmbiguous = false

    var configuration = VZVirtualMachineInstance.Configuration()
    configuration.cpus = 4
    configuration.memoryInBytes = 8 * 1024 * 1024 * 1024
    configuration.kernel = Kernel(path: URL(fileURLWithPath: kernelPath), platform: .linuxArm)
    configuration.initialFilesystem = Mount.block(
      format: "ext4", source: initfsPath, destination: "/", options: ["ro"]
    )
    configuration.mountsByID = [
      containerID: [
        .block(format: "ext4", source: builderRootfsPath, destination: "/"),
        .share(source: inputDirectoryPath, destination: "/kagiroi-input", options: ["ro"]),
        .share(source: outputDirectoryPath, destination: "/kagiroi-output"),
      ]
    ]
    configuration.interfaces = []
    configuration.rosetta = false
    configuration.nestedVirtualization = false
    _ = try prepare(configuration: configuration)
    guard let instance, await observeState(of: instance) == .stopped else {
      return containedProcessResult(
        agentDialCallCount: 0, agentCloseCallCount: 0, processCreateCallCount: 0,
        processStartCallCount: 0, processWaitCallCount: 0, processKillCallCount: 0,
        processReapObservedCount: 0, processDeleteCallCount: 0, processExitCode: nil,
        operationTaskTerminal: operationTask == nil, status: .unknownQuarantined
      )
    }

    guard
      let startOutcome = await startOnce(instance, timeoutNanoseconds: startTimeoutNanoseconds)
    else {
      return containedProcessResult(
        agentDialCallCount: 0, agentCloseCallCount: 0, processCreateCallCount: 0,
        processStartCallCount: 0, processWaitCallCount: 0, processKillCallCount: 0,
        processReapObservedCount: 0, processDeleteCallCount: 0, processExitCode: nil,
        operationTaskTerminal: operationTask == nil, status: .unknownQuarantined
      )
    }
    let stateAfterStart = await observeState(of: instance)
    guard startOutcome == .succeeded, stateAfterStart == .running else {
      if stateAfterStart == .running {
        _ = await stopOnce(instance, timeoutNanoseconds: stopTimeoutNanoseconds)
        _ = await observeState(of: instance)
      }
      let stopped = observedStates.last == .stopped && operationTask == nil
      return containedProcessResult(
        agentDialCallCount: 0, agentCloseCallCount: 0, processCreateCallCount: 0,
        processStartCallCount: 0, processWaitCallCount: 0, processKillCallCount: 0,
        processReapObservedCount: 0, processDeleteCallCount: 0, processExitCode: nil,
        operationTaskTerminal: operationTask == nil,
        status: stopped ? .failedCleanly : .unknownQuarantined
      )
    }

    var agent: Vminitd?
    do {
      agentDialCallCount = 1
      let connected = try await instance.dialAgent()
      agent = connected
      try await connected.standardSetup()
      guard
        let attachments = instance.mounts[containerID],
        attachments.count == 3,
        attachments[0].type == "ext4",
        attachments[1].type == "virtiofs",
        attachments[2].type == "virtiofs"
      else { throw KagiroiContainerizationControllerErrorV1.stoppedIdentityObservationMismatch }

      try await connected.mount(
        ContainerizationOCI.Mount(
          type: "virtiofs", source: "virtiofs", destination: "/run/virtiofs"
        )
      )
      let rootfsPath = "/run/container/\(containerID)/rootfs"
      try await connected.mkdir(path: rootfsPath, all: true, perms: 0o755)
      try await connected.mount(
        ContainerizationOCI.Mount(
          type: attachments[0].type,
          source: attachments[0].source,
          destination: rootfsPath,
          options: attachments[0].options
        )
      )
      let spec = containedProcessRuntimeSpec(
        rootfsPath: rootfsPath,
        containerID: containerID,
        arguments: arguments,
        inputAttachment: attachments[1],
        outputAttachment: attachments[2]
      )
      processCreateCallCount = 1
      try await connected.createProcess(
        id: containerID,
        containerID: containerID,
        stdinPort: nil,
        stdoutPort: nil,
        stderrPort: nil,
        ociRuntimePath: nil,
        configuration: spec,
        options: nil
      )
      processStartCallCount = 1
      _ = try await connected.startProcess(
        id: containerID,
        containerID: containerID
      )
      processPotentiallyLive = true
      processWaitCallCount = 1
      do {
        let status = try await connected.waitProcess(
          id: containerID,
          containerID: containerID,
          timeoutInSeconds: processTimeoutSeconds
        )
        processExitCode = status.exitCode
        processPotentiallyLive = false
        processReapObservedCount = 1
      } catch {
        processKillCallCount = 1
        try await connected.signalProcess(
          id: containerID,
          containerID: containerID,
          signal: SIGKILL
        )
        processWaitCallCount = 2
        let status = try await connected.waitProcess(
          id: containerID,
          containerID: containerID,
          timeoutInSeconds: reapTimeoutSeconds
        )
        processExitCode = status.exitCode
        processPotentiallyLive = false
        processReapObservedCount = 1
      }
      processDeleteCallCount = 1
      try await connected.deleteProcess(
        id: containerID,
        containerID: containerID
      )
      processDeleteReturned = true
      agentCloseCallCount = 1
      agent = nil
      try await connected.close()
      agentCloseReturned = true
    } catch {
      processCleanupAmbiguous = true
      if let agent, processPotentiallyLive {
        do {
          if processKillCallCount == 0 {
            processKillCallCount = 1
            try await agent.signalProcess(
              id: containerID,
              containerID: containerID,
              signal: SIGKILL
            )
          }
          processWaitCallCount += 1
          _ = try await agent.waitProcess(
            id: containerID,
            containerID: containerID,
            timeoutInSeconds: reapTimeoutSeconds
          )
          processPotentiallyLive = false
          processReapObservedCount = 1
          processDeleteCallCount = 1
          try await agent.deleteProcess(
            id: containerID,
            containerID: containerID
          )
          processDeleteReturned = true
          processCleanupAmbiguous = false
        } catch {
          processCleanupAmbiguous = true
        }
      }
      if let connected = agent {
        agent = nil
        agentCloseCallCount = 1
        do {
          try await connected.close()
          agentCloseReturned = true
        } catch {
          processCleanupAmbiguous = true
        }
      }
    }

    guard let stopOutcome = await stopOnce(instance, timeoutNanoseconds: stopTimeoutNanoseconds)
    else {
      return containedProcessResult(
        agentDialCallCount: agentDialCallCount, agentCloseCallCount: agentCloseCallCount,
        agentCloseReturned: agentCloseReturned,
        processCreateCallCount: processCreateCallCount,
        processStartCallCount: processStartCallCount,
        processWaitCallCount: processWaitCallCount,
        processKillCallCount: processKillCallCount,
        processReapObservedCount: processReapObservedCount,
        processDeleteCallCount: processDeleteCallCount,
        processDeleteReturned: processDeleteReturned, processExitCode: processExitCode,
        operationTaskTerminal: operationTask == nil, status: .unknownQuarantined
      )
    }
    let stateAfterStop = await observeState(of: instance)
    let stopped = stopOutcome == .succeeded && stateAfterStop == .stopped
    let successful =
      stopped && !processCleanupAmbiguous && !processPotentiallyLive
      && processCreateCallCount == 1 && processStartCallCount == 1
      && processWaitCallCount == 1 && processKillCallCount == 0
      && processReapObservedCount == 1 && processDeleteCallCount == 1
      && processDeleteReturned && processExitCode == 0
      && agentCloseCallCount == 1 && agentCloseReturned && operationTask == nil
    let finalStatus: KagiroiContainerizationProcessStatusV1
    if successful {
      finalStatus = .stoppedObserved
    } else if stopped && !processCleanupAmbiguous && !processPotentiallyLive {
      finalStatus = .failedCleanly
    } else {
      finalStatus = .unknownQuarantined
    }
    return containedProcessResult(
      agentDialCallCount: agentDialCallCount, agentCloseCallCount: agentCloseCallCount,
      agentCloseReturned: agentCloseReturned,
      processCreateCallCount: processCreateCallCount,
      processStartCallCount: processStartCallCount,
      processWaitCallCount: processWaitCallCount,
      processKillCallCount: processKillCallCount,
      processReapObservedCount: processReapObservedCount,
      processDeleteCallCount: processDeleteCallCount,
      processDeleteReturned: processDeleteReturned, processExitCode: processExitCode,
      operationTaskTerminal: operationTask == nil, status: finalStatus
    )
  }

}

package struct KagiroiContainerizationControllerV1: Sendable {
  private let owner = KagiroiContainerizationInstanceOwnerV1()

  package init() {}

  package func observeBoundaryPolicyCapture(
    kernelPath: String, initfsPath: String, builderRootfsPath: String,
    inputDirectoryPath: String, outputDirectoryPath: String,
    requestSHA256: String, workerSHA256: String,
    startTimeoutNanoseconds: UInt64, processTimeoutSeconds: Int64,
    reapTimeoutSeconds: Int64, stopTimeoutNanoseconds: UInt64
  ) async throws -> KagiroiContainerizationProcessObservationV1 {
    try await owner.observeContainedProcess(
      process: .init(requestSHA256: requestSHA256, workerSHA256: workerSHA256),
      kernelPath: kernelPath, initfsPath: initfsPath, builderRootfsPath: builderRootfsPath,
      inputDirectoryPath: inputDirectoryPath, outputDirectoryPath: outputDirectoryPath,
      startTimeoutNanoseconds: startTimeoutNanoseconds,
      processTimeoutSeconds: processTimeoutSeconds, reapTimeoutSeconds: reapTimeoutSeconds,
      stopTimeoutNanoseconds: stopTimeoutNanoseconds
    )
  }
}
