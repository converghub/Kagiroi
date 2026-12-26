import CKagiroiContainerizationArchiveBoundary
import Darwin
import Foundation

private enum BoundedZstdArchiveDecoderError: Error {
  case invalidFile
  case decompressionFailed(Int32)
}

func boundedZstdDecompressArchive(
  from sourceURL: URL,
  to destinationURL: URL,
  maxOutputBytes: UInt64
) throws -> UInt64 {
  var sourceFD = sourceURL.path.withCString { open($0, O_RDONLY | O_CLOEXEC) }
  guard sourceFD >= 0 else { throw BoundedZstdArchiveDecoderError.invalidFile }
  defer {
    if sourceFD >= 0 { _ = close(sourceFD) }
  }
  var destinationFD = destinationURL.path.withCString {
    open($0, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0o600)
  }
  guard destinationFD >= 0 else { throw BoundedZstdArchiveDecoderError.invalidFile }
  defer {
    if destinationFD >= 0 { _ = close(destinationFD) }
  }
  guard fchmod(destinationFD, 0o600) == 0 else {
    throw BoundedZstdArchiveDecoderError.invalidFile
  }
  var written: UInt64 = 0
  let status = kagiroi_bounded_zstd_decompress_fd_v1(
    sourceFD, destinationFD, maxOutputBytes, &written
  )
  guard status == 0 else {
    throw BoundedZstdArchiveDecoderError.decompressionFailed(status)
  }
  guard fsync(destinationFD) == 0 else {
    throw BoundedZstdArchiveDecoderError.invalidFile
  }
  let destinationToClose = destinationFD
  destinationFD = -1
  guard close(destinationToClose) == 0 else {
    throw BoundedZstdArchiveDecoderError.invalidFile
  }
  let sourceToClose = sourceFD
  sourceFD = -1
  guard close(sourceToClose) == 0 else {
    throw BoundedZstdArchiveDecoderError.invalidFile
  }
  return written
}
