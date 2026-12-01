#include "gc_test.h"
#include <pthread.h>
static volatile int ready;
static volatile int release;
static volatile int iterations;
static void *worker(void *arg) {
    (void)arg;
    unsigned char *object = GC_malloc(64);
    if (!object) return (void *)1;
    object[0] = 101;
    unsigned char *volatile root = object;
    object = 0;
    __sync_lock_test_and_set(&ready, 1);
    while (!__sync_fetch_and_add(&release, 0)) {
        __sync_fetch_and_add(&iterations, 1);
        GC_SAFEPOINT();
    }
    int ok = root[0] == 101;
    root = 0;
    return (void *)(uintptr_t)!ok;
}
int main(void) {
    pthread_t thread;
    GC_CHECK(pthread_create(&thread, 0, worker, 0) == 0);
    while (!__sync_fetch_and_add(&ready, 0)) GC_SAFEPOINT();
    for (int i = 0; i < 30; i++) GC_gcollect();
    GC_CHECK(iterations > 0);
    __sync_lock_test_and_set(&release, 1);
    void *result;
    GC_CHECK(pthread_join(thread, &result) == 0);
    GC_CHECK(result == 0);
    gc_test_collect_twice();
    GC_CHECK(GC_get_live_bytes() == 0);
    return 0;
}
