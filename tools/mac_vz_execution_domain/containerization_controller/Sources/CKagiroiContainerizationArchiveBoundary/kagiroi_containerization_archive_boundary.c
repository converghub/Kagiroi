#include "kagiroi_containerization_archive_boundary.h"

#include <errno.h>
#include <stdint.h>
#include <stdlib.h>
#include <unistd.h>
#include <zstd.h>

enum {
  KAGIROI_DECOMPRESS_INVALID_ARGUMENT = -1,
  KAGIROI_DECOMPRESS_ALLOCATION = -2,
  KAGIROI_DECOMPRESS_ZSTD = -3,
  KAGIROI_DECOMPRESS_IO = -4,
  KAGIROI_DECOMPRESS_TRUNCATED = -5,
  KAGIROI_DECOMPRESS_OUTPUT_LIMIT = -6,
};

int32_t kagiroi_bounded_zstd_decompress_fd_v1(int32_t src_fd, int32_t dst_fd,
                                              uint64_t max_output_bytes,
                                              uint64_t *out_written) {
  if (src_fd < 0 || dst_fd < 0 || out_written == NULL) {
    return KAGIROI_DECOMPRESS_INVALID_ARGUMENT;
  }
  *out_written = 0;

  ZSTD_DStream *stream = ZSTD_createDStream();
  if (stream == NULL) {
    return KAGIROI_DECOMPRESS_ALLOCATION;
  }
  const size_t input_capacity = ZSTD_DStreamInSize();
  const size_t output_capacity = ZSTD_DStreamOutSize();
  void *input_storage = malloc(input_capacity);
  void *output_storage = malloc(output_capacity);
  uint64_t written = 0;
  int32_t status = KAGIROI_DECOMPRESS_ZSTD;
  if (input_storage == NULL || output_storage == NULL) {
    status = KAGIROI_DECOMPRESS_ALLOCATION;
    goto cleanup;
  }
  size_t remaining = ZSTD_initDStream(stream);
  if (ZSTD_isError(remaining)) {
    goto cleanup;
  }

  for (;;) {
    ssize_t read_count;
    do {
      read_count = read(src_fd, input_storage, input_capacity);
    } while (read_count < 0 && errno == EINTR);
    if (read_count < 0) {
      status = KAGIROI_DECOMPRESS_IO;
      goto cleanup;
    }
    if (read_count == 0) {
      status = remaining == 0 ? 0 : KAGIROI_DECOMPRESS_TRUNCATED;
      goto cleanup;
    }

    ZSTD_inBuffer input = {input_storage, (size_t)read_count, 0};
    while (input.pos < input.size) {
      ZSTD_outBuffer output = {output_storage, output_capacity, 0};
      remaining = ZSTD_decompressStream(stream, &output, &input);
      if (ZSTD_isError(remaining)) {
        goto cleanup;
      }
      if ((uint64_t)output.pos > max_output_bytes - written) {
        status = KAGIROI_DECOMPRESS_OUTPUT_LIMIT;
        goto cleanup;
      }
      size_t offset = 0;
      while (offset < output.pos) {
        ssize_t write_count;
        do {
          write_count = write(dst_fd, (const char *)output.dst + offset,
                              output.pos - offset);
        } while (write_count < 0 && errno == EINTR);
        if (write_count <= 0) {
          status = KAGIROI_DECOMPRESS_IO;
          goto cleanup;
        }
        offset += (size_t)write_count;
      }
      written += (uint64_t)output.pos;
    }
  }

cleanup:
  free(input_storage);
  free(output_storage);
  ZSTD_freeDStream(stream);
  if (status == 0) {
    *out_written = written;
  }
  return status;
}
