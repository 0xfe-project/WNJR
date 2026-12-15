#ifndef _WCC_LINUX_TIME_H
#define _WCC_LINUX_TIME_H

#include <stddef.h>

#ifndef _WCC_TIME_T_DEFINED
#define _WCC_TIME_T_DEFINED
typedef long time_t;
#endif

#ifndef _WCC_CLOCK_T_DEFINED
#define _WCC_CLOCK_T_DEFINED
typedef long clock_t;
#endif

#ifndef _WCC_CLOCKID_T_DEFINED
#define _WCC_CLOCKID_T_DEFINED
typedef int clockid_t;
#endif

#ifndef _WCC_STRUCT_TIMESPEC_DEFINED
#define _WCC_STRUCT_TIMESPEC_DEFINED
struct timespec {
  time_t tv_sec;
  long tv_nsec;
};
#endif

// Linux glibc/musl struct tm layout: 56 bytes on LP64.
struct tm {
  int tm_sec;
  int tm_min;
  int tm_hour;
  int tm_mday;
  int tm_mon;
  int tm_year;
  int tm_wday;
  int tm_yday;
  int tm_isdst;
  long tm_gmtoff;
  const char *tm_zone;
};

#define CLOCKS_PER_SEC           1000000L
#define CLOCK_REALTIME           0
#define CLOCK_MONOTONIC          1
#define CLOCK_PROCESS_CPUTIME_ID 2
#define CLOCK_THREAD_CPUTIME_ID  3
#define CLOCK_MONOTONIC_RAW      4
#define CLOCK_REALTIME_COARSE    5
#define CLOCK_MONOTONIC_COARSE   6
#define CLOCK_BOOTTIME           7

#define TIME_UTC 1

clock_t clock(void);
double difftime(time_t time1, time_t time0);
time_t mktime(struct tm *tm);
time_t timegm(struct tm *tm);
time_t time(time_t *tloc);
int timespec_get(struct timespec *ts, int base);

char *asctime(const struct tm *tm);
char *asctime_r(const struct tm *restrict tm, char *restrict buf);
char *ctime(const time_t *timep);
char *ctime_r(const time_t *restrict timep, char *restrict buf);
struct tm *gmtime(const time_t *timep);
struct tm *gmtime_r(const time_t *restrict timep, struct tm *restrict result);
struct tm *localtime(const time_t *timep);
struct tm *localtime_r(const time_t *restrict timep, struct tm *restrict result);
size_t strftime(char *restrict s, size_t max, const char *restrict format,
                const struct tm *restrict tm);

int clock_getres(clockid_t clockid, struct timespec *res);
int clock_gettime(clockid_t clockid, struct timespec *tp);
int clock_settime(clockid_t clockid, const struct timespec *tp);
int nanosleep(const struct timespec *req, struct timespec *rem);
void tzset(void);

#endif
