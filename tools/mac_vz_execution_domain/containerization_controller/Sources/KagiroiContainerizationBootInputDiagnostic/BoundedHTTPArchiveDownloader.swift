import AsyncHTTPClient
import Darwin
import Foundation
import NIOCore

private enum BoundedHTTPArchiveDownloadError: Error {
  case invalidResponse
  case invalidContentLength
  case unsupportedContentEncoding
  case outputLimit
  case writeFailed
  case sizeMismatch
}

func downloadBoundedHTTPArchive(
  from urlString: String,
  to destinationURL: URL,
  maxBytes: UInt64
) async throws -> UInt64 {
  var request = HTTPClientRequest(url: urlString)
  request.method = .GET
  request.headers.add(name: "Accept-Encoding", value: "identity")
  let response = try await HTTPClient.shared.execute(request, timeout: .seconds(1500))
  guard response.status.code == 200 else {
    throw BoundedHTTPArchiveDownloadError.invalidResponse
  }
  let lengths = response.headers["content-length"]
  guard lengths.count == 1,
    let expected = UInt64(lengths[0].trimmingCharacters(in: .whitespacesAndNewlines)),
    expected > 0,
    expected <= maxBytes
  else { throw BoundedHTTPArchiveDownloadError.invalidContentLength }
  let encodings = response.headers["content-encoding"]
  guard encodings.count <= 1 else {
    throw BoundedHTTPArchiveDownloadError.unsupportedContentEncoding
  }
  if let encoding = encodings.first {
    guard
      encoding.trimmingCharacters(in: .whitespacesAndNewlines)
        .caseInsensitiveCompare("identity") == .orderedSame
    else { throw BoundedHTTPArchiveDownloadError.unsupportedContentEncoding }
  }

  var destinationFD = destinationURL.path.withCString {
    open($0, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0o600)
  }
  guard destinationFD >= 0 else { throw BoundedHTTPArchiveDownloadError.invalidResponse }
  defer {
    if destinationFD >= 0 { _ = close(destinationFD) }
  }
  guard fchmod(destinationFD, 0o600) == 0 else {
    throw BoundedHTTPArchiveDownloadError.writeFailed
  }
  var written: UInt64 = 0
  for try await buffer in response.body {
    try buffer.withUnsafeReadableBytes { bytes in
      let chunkSize = UInt64(bytes.count)
      guard chunkSize > 0 else { return }
      guard written <= maxBytes, written <= expected,
        chunkSize <= maxBytes - written,
        chunkSize <= expected - written
      else {
        throw BoundedHTTPArchiveDownloadError.outputLimit
      }
      guard let baseAddress = bytes.baseAddress else {
        throw BoundedHTTPArchiveDownloadError.writeFailed
      }
      var offset = 0
      while offset < bytes.count {
        var writeCount: Int
        repeat {
          writeCount = write(
            destinationFD,
            baseAddress.advanced(by: offset),
            bytes.count - offset
          )
        } while writeCount < 0 && errno == EINTR
        guard writeCount > 0 else { throw BoundedHTTPArchiveDownloadError.writeFailed }
        offset += writeCount
      }
      written += chunkSize
    }
  }
  guard written == expected else { throw BoundedHTTPArchiveDownloadError.sizeMismatch }
  guard fsync(destinationFD) == 0 else { throw BoundedHTTPArchiveDownloadError.writeFailed }
  let fdToClose = destinationFD
  destinationFD = -1
  guard close(fdToClose) == 0 else { throw BoundedHTTPArchiveDownloadError.writeFailed }
  return expected
}
