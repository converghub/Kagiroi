/* SPDX-License-Identifier: Apache-2.0 OR LGPL-2.1-or-later
 * ARM64 Wine builtin for the Windows ProcessPrng contract. Use the
 * guest's getrandom service, including its partial-read semantics.
 */
#include <errno.h>
#include <sched.h>
#include <stddef.h>
#include <sys/random.h>

int __attribute__((ms_abi)) ProcessPrng(unsigned char *output, size_t length)
{
    unsigned int retries = 0;
    if (length && !output) return 0;
    while (length)
    {
        size_t size = length < 256 ? length : 256;
        ssize_t done = getrandom(output, size, 0);
        if (done == -1 && errno == EINTR) continue;
        /* Guest user-copy can also return EFAULT during a mapping change.
         * Retry the entire unconfirmed range. Never accept a failed copy or
         * loop indefinitely on an invalid destination. */
        if (done == -1 && (errno == EFAULT || errno == EAGAIN) && retries < 8)
        {
            ++retries;
            sched_yield();
            continue;
        }
        if (done <= 0 || (size_t)done > size) return 0;
        retries = 0;
        output += done;
        length -= done;
    }
    return 1;
}
