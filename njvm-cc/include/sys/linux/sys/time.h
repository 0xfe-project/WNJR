#ifndef _WCC_LINUX_SYS_TIME_H
#define _WCC_LINUX_SYS_TIME_H

#include <sys/types.h>
#include <time.h>

#ifndef _WCC_STRUCT_TIMEVAL_DEFINED
#define _WCC_STRUCT_TIMEVAL_DEFINED
struct timeval {
  time_t tv_sec;
  suseconds_t tv_usec;
};
#endif

struct timezone {
  int tz_minuteswest;
  int tz_dsttime;
};

int gettimeofday(struct timeval *restrict tv, void *restrict tz);
int utimes(const char *filename, const struct timeval times[2]);

#endif
