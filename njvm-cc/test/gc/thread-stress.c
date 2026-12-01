#include "gc_test.h"
#include <pthread.h>
#define WORKERS 4
#define RING 48
#define ROUNDS 10
static volatile int ready;
static void *worker(void *arg) {
    uintptr_t id = (uintptr_t)arg;
    unsigned char *objects[RING];
    for (int i = 0; i < RING; i++) objects[i] = 0;
    __sync_fetch_and_add(&ready, 1);
    __builtin_wasm_memory_atomic_notify((int *)&ready, 1);
    for (int round = 0; round < ROUNDS; round++) {
        for (int i = 0; i < RING; i++) {
            objects[i] = GC_malloc(64);
            if (!objects[i]) return (void *)1;
            objects[i][0] = (unsigned char)(id + round + i);
        }
        for (int i = 0; i < RING; i++) {
            if (objects[i][0] != (unsigned char)(id + round + i)) return (void *)2;
            GC_free(objects[i]);
            objects[i] = 0;
        }
        if ((round & 7) == 0) GC_gcollect();
    }
    return 0;
}
int main(void) {
    pthread_t threads[WORKERS];
    for (uintptr_t i = 0; i < WORKERS; i++) {
        GC_CHECK(pthread_create(&threads[i], 0, worker, (void *)(i + 1)) == 0);
        for (;;) {
            int value = __sync_fetch_and_add(&ready, 0);
            if (value == (int)i + 1) break;
            __builtin_wasm_memory_atomic_wait32((int *)&ready, value, -1);
        }
    }
    for (int i = 0; i < 3; i++) GC_gcollect();
    for (int i = 0; i < WORKERS; i++) {
        void *result;
        GC_CHECK(pthread_join(threads[i], &result) == 0);
        GC_CHECK(result == 0);
    }
    gc_test_collect_twice();
    GC_CHECK(GC_get_live_bytes() == 0);
    return 0;
}
