#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <unistd.h>

enum mode { NONE, FULL, ONCE, READONLY };
static const char *root, *lift;
static size_t root_len;
static long at, seen;
static pid_t self;
static const char *const names[] = {"LD_PRELOAD", "FAULT_ROOT", "FAULT_LIFT", "FAULT_AT", "FAULT_MODE", "FAULT_LOG"};
static char *kept[sizeof names / sizeof *names];
static int journal_of_ops = -1;
static enum mode mode;
static int out_of_room;
static pthread_mutex_t turn = PTHREAD_MUTEX_INITIALIZER;

__attribute__((constructor)) static void begin(void) {
    root = getenv("FAULT_ROOT");
    if (root == NULL) return;
    root_len = strlen(root);
    self = getpid();
    for (size_t n = 0; n < sizeof names / sizeof *names; n++)
        if (getenv(names[n]) != NULL) kept[n] = strdup(getenv(names[n]));
    lift = getenv("FAULT_LIFT");
    at = atol(getenv("FAULT_AT"));
    const char *name = getenv("FAULT_MODE");
    mode = !strcmp(name, "full") ? FULL : !strcmp(name, "once") ? ONCE : !strcmp(name, "readonly") ? READONLY : NONE;
    journal_of_ops = syscall(SYS_openat, AT_FDCWD, getenv("FAULT_LOG"), O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0600);
}

/* The error that this operation ends in, or 0. `takes_space` is false for what a full disk still does. `half` is set for the
   first write that a full disk refuses: what still fits is written. */
static int fault(const char *op, const char *path, int takes_space, int *half) {
    if (root == NULL || strncmp(path, root, root_len) != 0) return 0;
    pthread_mutex_lock(&turn);
    long now = ++seen;
    int error = 0;
    if (lift == NULL || syscall(SYS_faccessat, AT_FDCWD, lift, F_OK) != 0) {
        if (mode == FULL && now >= at && takes_space) error = ENOSPC;
        if (mode == FULL && error && half != NULL) {
            *half = !out_of_room;
            out_of_room = 1;
        }
        if (mode == ONCE && now == at) error = takes_space ? ENOSPC : EIO;
        if (mode == READONLY && now >= at) error = EROFS;
    }
    char line[PATH_MAX + 64];
    int length = snprintf(line, sizeof line, "%ld %s %d %s\n", now, op, error, path + root_len);
    if (length >= (int)sizeof line) length = (int)sizeof line - 1;
    syscall(SYS_write, journal_of_ops, line, (size_t)length);
    pthread_mutex_unlock(&turn);
    return error;
}

static int fault_fd(const char *op, int fd, int takes_space, int *half) {
    char link[64], path[PATH_MAX];
    if (root == NULL) return 0;
    snprintf(link, sizeof link, "/proc/self/fd/%d", fd);
    long length = syscall(SYS_readlinkat, AT_FDCWD, link, path, sizeof path - 1);
    if (length <= 0) return 0;
    path[length] = 0;
    return fault(op, path, takes_space, half);
}

#define NEXT(name) ((__typeof__(&name))dlsym(RTLD_NEXT, #name))
#define FAIL(error) do { errno = (error); return -1; } while (0)

/* tongs starts its own image again with an empty environment: what names the fault goes with it, and not to a command it starts. */
int execvp(const char *file, char *const words[]) {
    if (root != NULL && getpid() == self)
        for (size_t n = 0; n < sizeof names / sizeof *names; n++)
            if (kept[n] != NULL) setenv(names[n], kept[n], 1);
    return NEXT(execvp)(file, words);
}

ssize_t write(int fd, const void *bytes, size_t count) {
    int keep = errno, half = 0, error = fault_fd("write", fd, 1, &half);
    /* What still fits is written. The system tells it by a short count and fails the next call; write_all sees the same. */
    if (half && count > 1) syscall(SYS_write, fd, bytes, count / 2);
    if (error) FAIL(error);
    errno = keep;
    return syscall(SYS_write, fd, bytes, count);
}

ssize_t writev(int fd, const struct iovec *parts, int count) {
    int error = fault_fd("write", fd, 1, NULL);
    if (error) FAIL(error);
    return syscall(SYS_writev, fd, parts, count);
}

int fsync(int fd) {
    int error = fault_fd("sync", fd, 0, NULL);
    if (error) FAIL(error);
    return (int)syscall(SYS_fsync, fd);
}

int fdatasync(int fd) {
    int error = fault_fd("sync", fd, 0, NULL);
    if (error) FAIL(error);
    return (int)syscall(SYS_fdatasync, fd);
}

int ftruncate64(int fd, off64_t length) {
    int error = fault_fd("truncate", fd, 0, NULL);
    if (error) FAIL(error);
    return NEXT(ftruncate64)(fd, length);
}

int rename(const char *from, const char *to) {
    int error = fault("rename", to, 0, NULL);
    if (error) FAIL(error);
    return NEXT(rename)(from, to);
}

static int slash_up(char *parent, const char *path) {
    snprintf(parent, PATH_MAX, "%s", path);
    char *last = strrchr(parent, '/');
    if (last == NULL || last == parent) return 0;
    *last = 0;
    return 1;
}

/* One that is there, or whose parent is not, ends in the system's own error. */
int mkdir(const char *path, mode_t bits) {
    struct stat found;
    char parent[PATH_MAX];
    int there = stat(path, &found) == 0 || (slash_up(parent, path) && stat(parent, &found) != 0);
    int error = there ? 0 : fault("mkdir", path, 1, NULL);
    if (error) FAIL(error);
    return NEXT(mkdir)(path, bits);
}

int unlink(const char *path) {
    int error = fault("unlink", path, 0, NULL);
    if (error) FAIL(error);
    return NEXT(unlink)(path);
}

static int opened(const char *path, int flags, mode_t bits) {
    if ((flags & O_ACCMODE) != O_RDONLY) {
        struct stat found;
        int creates = (flags & O_CREAT) && stat(path, &found) != 0;
        int error = fault(creates ? "create" : "open", path, creates, NULL);
        if (error) FAIL(error);
    }
    return (int)syscall(SYS_openat, AT_FDCWD, path, flags, bits);
}

#define BITS(flags, bits) \
    mode_t bits = 0; \
    if ((flags) & O_CREAT) { va_list more; va_start(more, flags); bits = (mode_t)va_arg(more, int); va_end(more); }

int open(const char *path, int flags, ...) {
    BITS(flags, bits)
    return opened(path, flags, bits);
}

int open64(const char *path, int flags, ...) {
    BITS(flags, bits)
    return opened(path, flags, bits);
}
