#ifndef _WCC_LINUX_SYS_TYPES_H
#define _WCC_LINUX_SYS_TYPES_H

#include <stddef.h>
#include <stdint.h>
#include <bits/arch.h>

#ifndef _WCC_SSIZE_T_DEFINED
#define _WCC_SSIZE_T_DEFINED
typedef long ssize_t;
#endif

#ifndef _WCC_OFF_T_DEFINED
#define _WCC_OFF_T_DEFINED
typedef long off_t;
#endif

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

typedef int pid_t;
typedef unsigned int uid_t;
typedef unsigned int gid_t;
typedef unsigned int id_t;
typedef unsigned int mode_t;
typedef unsigned long dev_t;
typedef unsigned long ino_t;
typedef __wcc_nlink_t nlink_t;
typedef __wcc_blksize_t blksize_t;
typedef long blkcnt_t;
typedef long suseconds_t;
typedef unsigned int useconds_t;

typedef unsigned char u_char;
typedef unsigned short u_short;
typedef unsigned int u_int;
typedef unsigned long u_long;

#endif
