#define _GNU_SOURCE
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

int clock_gettime(clockid_t clock, struct timespec *time) {
    const char *value = getenv("VELLUM_FIXTURE_CLOCK_UNIX_MS");
    if (clock == CLOCK_REALTIME && value != NULL) {
        unsigned long long millis = strtoull(value, NULL, 10);
        time->tv_sec = millis / 1000;
        time->tv_nsec = (millis % 1000) * 1000000;
        return 0;
    }
    return syscall(SYS_clock_gettime, clock, time);
}

int fsync(int fd) {
    int status = syscall(SYS_fsync, fd);
    const char *capture_dir = getenv("VELLUM_FIXTURE_INTERRUPT_CAPTURE");
    if (status == 0 && capture_dir != NULL) {
        char handle[64], path[PATH_MAX];
        snprintf(handle, sizeof(handle), "/proc/self/fd/%d", fd);
        ssize_t size = readlink(handle, path, sizeof(path) - 1);
        if (size >= 0) {
            path[size] = '\0';
            if (strcmp(path, capture_dir) == 0) {
                /* The real capture file is durable; the journal has not recorded Finished. */
                _exit(93);
            }
        }
    }
    return status;
}
