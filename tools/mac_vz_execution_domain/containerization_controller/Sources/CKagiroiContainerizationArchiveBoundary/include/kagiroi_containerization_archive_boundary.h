#ifndef KAGIROI_CONTAINERIZATION_ARCHIVE_BOUNDARY_H
#define KAGIROI_CONTAINERIZATION_ARCHIVE_BOUNDARY_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

int32_t kagiroi_bounded_zstd_decompress_fd_v1(int32_t src_fd, int32_t dst_fd,
                                              uint64_t max_output_bytes,
                                              uint64_t *out_written);

#ifdef __cplusplus
}
#endif

#endif
