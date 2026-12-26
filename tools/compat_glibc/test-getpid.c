#define _GNU_SOURCE
#include <pthread.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>

static void *check_thread(void *arg) {
    const pid_t parent = *(const pid_t *)arg;
    return (void *)(long)(getpid() != parent || getpid() != syscall(SYS_getpid) || syscall(SYS_gettid) == parent);
}
int main(void) {
    pid_t parent = getpid();
    pthread_t th;
    void *result = NULL;
    int status;
    if (parent <= 0 || parent != syscall(SYS_getpid) || pthread_create(&th, NULL, check_thread, &parent)
        || pthread_join(th, &result) || result) return 1;
    pid_t pid = fork();
    if (pid == 0) _exit(getpid() != syscall(SYS_getpid) || getpid() == parent);
    if (pid < 0 || waitpid(pid, &status, 0) != pid || status != 0) return 2;
    pid = vfork();
    if (pid == 0) _exit(getpid() != syscall(SYS_getpid) || getpid() == parent);
    if (pid < 0 || waitpid(pid, &status, 0) != pid || status != 0) return 3;
    return getpid() != parent;
}
