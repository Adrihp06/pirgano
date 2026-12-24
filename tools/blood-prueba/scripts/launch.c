// launch COUNT PROGRAM ARGS...: run it COUNT times, print nanoseconds and peak KiB of each run.
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
int main(int c, char **v) {
    for (int i = 0; i < atoi(v[1]); i++) {
        struct timespec a, b;
        struct rusage u;
        int st;
        clock_gettime(CLOCK_MONOTONIC, &a);
        pid_t p = fork();
        if (!p) {
            int n = open("/dev/null", O_WRONLY);
            dup2(n, 1);
            dup2(n, 2);
            execv(v[2], v + 2);
            _exit(127);
        }
        wait4(p, &st, 0, &u);
        clock_gettime(CLOCK_MONOTONIC, &b);
        printf("%ld %ld %d\n", (b.tv_sec - a.tv_sec) * 1000000000L + b.tv_nsec - a.tv_nsec, u.ru_maxrss, st);
    }
}
