// wasi-threads stubs for wcc.
// Replaces asm wasi_thread_start + inline-asm __copy_tls,
// and fills in weak-alias targets + pthread_mutex_*.

#define _GNU_SOURCE
#include <stddef.h>
#include <string.h>
#include <stdint.h>
#include <pthread.h>
#include <errno.h>
#include "pthread_impl.h"

// ── __thread_list_lock ──────────────────────────────────────────────────────
// Defined in __init_tls.c (skipped: inline asm); provide it here.
volatile int __thread_list_lock = 0;

// ── __pthread_tsd_main / __pthread_tsd_size ─────────────────────────────────
// pthread_create.c has weak_alias(dummy, __pthread_tsd_size) and
// weak_alias(dummy_tsd, __pthread_tsd_main).  wcc resolves aliases to globals;
// provide real definitions so the linker is satisfied.
size_t __pthread_tsd_size = 0;
static void *_tsd_main_buf[1] = { 0 };
void **__pthread_tsd_main = _tsd_main_buf;

// ── __wasm_init_tls / __copy_tls ───────────────────────────────────────────
// __copy_tls sets up a new thread's TLS block in the memory region 'mem'.
//
// wcc places _Thread_local variables contiguously starting at GLOBAL_BASE
// (compile-time address tls_base) with size tls_size bytes and alignment
// tls_align.  A new thread's block is a copy of that initial image so that
// each thread sees the declared initial values.
//
// musl's __tl_lock() uses self->tid as the token that prevents re-entry.
// A tid of 0 means "not held", so with tid=0 __tl_lock is a no-op and
// the linked-list splice in __pthread_exit races with pthread_create.
// Set the main-thread tid to 0x7FFFFFFF the first time __copy_tls is called
// (before __tl_lock is first taken by pthread_create).
#include "pthread_impl.h"
void __wasm_init_tls(void *mem) {
    // Copy the initial TLS image (at compile-time address tls_base) into the
    // new block.  __builtin_wasm_tls_base() returns the current thread's base
    // in --shared-memory mode, so we use the constant tls_base directly.
    size_t sz = (size_t)__builtin_wasm_tls_size();
    if (sz)
        memcpy(mem, (void *)(uintptr_t)__builtin_wasm_tls_base(), sz);
    // Zero any bytes that were not covered by the initial image (tbss).
    // wcc zero-initialises all statics at compile time, so there is nothing
    // extra to zero.  This call is a no-op but is kept for clarity.
    (void)mem;
}

void *__copy_tls(unsigned char *mem) {
    // Fix main-thread tid the first time we set up a new thread's TLS.
    pthread_t self = __pthread_self();
    if (!self->tid)
        self->tid = 0x7FFFFFFF;

    size_t al = (size_t)__builtin_wasm_tls_align();
    if (al < 1) al = 1;
    uintptr_t a = ((uintptr_t)mem + al - 1) & ~(al - 1);
    mem = (unsigned char *)a;
    __wasm_init_tls(mem);
    return mem;
}

// ── wasi_thread_start ───────────────────────────────────────────────────────
// The .s file sets __stack_pointer + __tls_base then calls __wasi_thread_start_C.
// Replicate with the new builtins added to wcc.
struct _wcc_start_args { void *stack; void *tls_base; };
void __wasi_thread_start_C(int tid, void *p);
__attribute__((export_name("wasi_thread_start")))
void wasi_thread_start(int tid, void *p) {
    struct _wcc_start_args *a = (struct _wcc_start_args *)p;
    __builtin_wasm_set_stack_pointer((int)(uintptr_t)a->stack);
    __builtin_wasm_set_tls_base((int)(uintptr_t)a->tls_base);
    __wasi_thread_start_C(tid, p);
    // Upstream wasi_thread_start.s releases the thread-list lock that
    // __pthread_exit leaves held, then wakes waiters.
    a_store(&__thread_list_lock, 0);
    __wake(&__thread_list_lock, 1, 0);
}

// ── pthread_mutex_* ─────────────────────────────────────────────────────────
int pthread_mutex_init(pthread_mutex_t *restrict m,
                       const pthread_mutexattr_t *restrict a) {
    (void)a;
    __builtin_memset(m, 0, sizeof *m);
    return 0;
}
int pthread_mutex_lock(pthread_mutex_t *m) {
    while (__sync_lock_test_and_set(&m->_m_lock, 1)) {}
    return 0;
}
int pthread_mutex_unlock(pthread_mutex_t *m) {
    __sync_lock_release(&m->_m_lock);
    return 0;
}
int pthread_mutex_destroy(pthread_mutex_t *m) { (void)m; return 0; }
int pthread_mutexattr_init(pthread_mutexattr_t *a) {
    __builtin_memset(a, 0, sizeof *a);
    return 0;
}
int pthread_mutexattr_destroy(pthread_mutexattr_t *a) { (void)a; return 0; }
int pthread_mutexattr_settype(pthread_mutexattr_t *a, int t) {
    (void)a; (void)t; return 0;
}
