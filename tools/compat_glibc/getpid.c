/* AArch64 getpid acceleration for a negotiated Kagiroi vDSO. LGPL-2.1-or-later. */
#define __getpid __redirect_internal_getpid
#define getpid __redirect_getpid
#include <unistd.h>
#undef __getpid
#undef getpid
#include <sysdep.h>

static pid_t
getpid_syscall (void)
{
  return INTERNAL_SYSCALL_CALL (getpid);
}

#if defined SHARED && IS_IN (libc)
# include <dl-vdso.h>
# include <libc-vdso.h>
/* libc also needs the process ID before indirect relocations have finished. */
strong_alias (getpid_syscall, __GI___getpid)
strong_alias (getpid_syscall, __GI_getpid)
# undef INIT_ARCH
# define INIT_ARCH() void *entry = dl_vdso_vsym ("__kagiroi_getpid")
libc_ifunc_redirected (__redirect_getpid, __getpid,
                       entry != NULL ? VDSO_IFUNC_RET (entry) : (void *) getpid_syscall)
#else
strong_alias (getpid_syscall, __getpid)
#endif
weak_alias (__getpid, getpid)
