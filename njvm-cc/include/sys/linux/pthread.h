#ifndef _WCC_LINUX_PTHREAD_H
#define _WCC_LINUX_PTHREAD_H

#include <sys/types.h>
#include <time.h>
#include <bits/pthread.h>

typedef unsigned long pthread_t;
typedef unsigned int pthread_key_t;
typedef int pthread_once_t;

typedef union {
  char __size[__WCC_SIZEOF_PTHREAD_ATTR_T];
  long __align;
} pthread_attr_t;

typedef union {
  char __size[__WCC_SIZEOF_PTHREAD_MUTEX_T];
  long __align;
} pthread_mutex_t;

typedef union {
  char __size[__WCC_SIZEOF_PTHREAD_MUTEXATTR_T];
  int __align;
} pthread_mutexattr_t;

typedef union {
  char __size[__WCC_SIZEOF_PTHREAD_COND_T];
  long long __align;
} pthread_cond_t;

typedef union {
  char __size[__WCC_SIZEOF_PTHREAD_CONDATTR_T];
  int __align;
} pthread_condattr_t;

typedef union {
  char __size[__WCC_SIZEOF_PTHREAD_RWLOCK_T];
  long __align;
} pthread_rwlock_t;

typedef union {
  char __size[__WCC_SIZEOF_PTHREAD_RWLOCKATTR_T];
  long __align;
} pthread_rwlockattr_t;

#define PTHREAD_MUTEX_INITIALIZER {{0}}
#define PTHREAD_COND_INITIALIZER  {{0}}
#define PTHREAD_RWLOCK_INITIALIZER {{0}}
#define PTHREAD_ONCE_INIT         0

int pthread_create(pthread_t *restrict thread, const pthread_attr_t *restrict attr,
                   void *(*start_routine)(void *), void *restrict arg);
int pthread_join(pthread_t thread, void **retval);
int pthread_detach(pthread_t thread);
pthread_t pthread_self(void);
int pthread_equal(pthread_t t1, pthread_t t2);
_Noreturn void pthread_exit(void *retval);

int pthread_mutex_init(pthread_mutex_t *restrict mutex, const pthread_mutexattr_t *restrict attr);
int pthread_mutex_destroy(pthread_mutex_t *mutex);
int pthread_mutex_lock(pthread_mutex_t *mutex);
int pthread_mutex_trylock(pthread_mutex_t *mutex);
int pthread_mutex_unlock(pthread_mutex_t *mutex);

int pthread_cond_init(pthread_cond_t *restrict cond, const pthread_condattr_t *restrict attr);
int pthread_cond_destroy(pthread_cond_t *cond);
int pthread_cond_wait(pthread_cond_t *restrict cond, pthread_mutex_t *restrict mutex);
int pthread_cond_timedwait(pthread_cond_t *restrict cond, pthread_mutex_t *restrict mutex,
                           const struct timespec *restrict abstime);
int pthread_cond_signal(pthread_cond_t *cond);
int pthread_cond_broadcast(pthread_cond_t *cond);

int pthread_once(pthread_once_t *once_control, void (*init_routine)(void));
int pthread_key_create(pthread_key_t *key, void (*destructor)(void *));
int pthread_key_delete(pthread_key_t key);
void *pthread_getspecific(pthread_key_t key);
int pthread_setspecific(pthread_key_t key, const void *value);

#endif
