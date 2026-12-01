#include "gc_test.h"
#include <pthread.h>

static volatile int ready;
static volatile int release;
static _Thread_local void *tls_root;

static void *worker(void *arg) {
    (void)arg;
    unsigned char *stack_object = GC_malloc(48);
    unsigned char *tls_object = GC_malloc(48);
    if (!stack_object || !tls_object) return (void *)1;
    stack_object[0] = 71;
    tls_object[0] = 72;
    unsigned char *volatile stack_root = stack_object;
    tls_root = tls_object;
    stack_object = 0;
    tls_object = 0;
    __sync_lock_test_and_set(&ready, 1);
    while (!__sync_lock_test_and_set(&release, 0)) GC_SAFEPOINT();
    int ok = stack_root[0] == 71 && ((unsigned char *)tls_root)[0] == 72;
    stack_root = 0;
    tls_root = 0;
    return (void *)(uintptr_t)!ok;
}

int main(void) {
    pthread_t thread;
    GC_CHECK(pthread_create(&thread, 0, worker, 0) == 0);
    while (!__sync_lock_test_and_set(&ready, 0)) {}
    GC_gcollect();
    GC_CHECK(GC_get_live_bytes() > 0);
    __sync_lock_test_and_set(&release, 1);
    void *result;
    GC_CHECK(pthread_join(thread, &result) == 0);
    GC_CHECK(result == 0);
    gc_test_collect_twice();
    GC_CHECK(GC_get_live_bytes() == 0);
    return 0;
}
