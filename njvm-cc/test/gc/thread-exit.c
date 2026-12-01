#include "gc_test.h"
#include <pthread.h>
#define THREADS 30
static void *worker(void *arg) {
    uintptr_t id = (uintptr_t)arg;
    unsigned char *object = GC_malloc(64);
    if (!object) return (void *)1;
    object[0] = (unsigned char)id;
    GC_SAFEPOINT();
    int ok = object[0] == (unsigned char)id;
    object = 0;
    return (void *)(uintptr_t)!ok;
}
int main(void) {
    for (int i = 0; i < THREADS; i++) {
        pthread_t thread;
        GC_CHECK(pthread_create(&thread, 0, worker, (void *)(uintptr_t)i) == 0);
        void *result;
        GC_CHECK(pthread_join(thread, &result) == 0);
        GC_CHECK(result == 0);
        if ((i % 3) == 0) GC_gcollect();
    }
    gc_test_collect_twice();
    GC_CHECK(GC_get_live_bytes() == 0);
    return 0;
}
