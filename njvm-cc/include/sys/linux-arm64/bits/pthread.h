#ifndef _WCC_LINUX_ARM64_BITS_PTHREAD_H
#define _WCC_LINUX_ARM64_BITS_PTHREAD_H

// glibc aarch64 pthread object sizes (musl sizes are <= glibc sizes).
#define __WCC_SIZEOF_PTHREAD_ATTR_T      64
#define __WCC_SIZEOF_PTHREAD_MUTEX_T     48
#define __WCC_SIZEOF_PTHREAD_MUTEXATTR_T  4
#define __WCC_SIZEOF_PTHREAD_COND_T      48
#define __WCC_SIZEOF_PTHREAD_CONDATTR_T   4
#define __WCC_SIZEOF_PTHREAD_RWLOCK_T    56
#define __WCC_SIZEOF_PTHREAD_RWLOCKATTR_T 8

#endif
