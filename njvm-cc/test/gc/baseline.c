#include "gc_test.h"

static void *global_root;

__attribute__((noinline)) static int make_garbage(void) {
    unsigned char *p = GC_malloc(100);
    GC_CHECK(p != 0);
    for (int i = 0; i < 100; i++) GC_CHECK(p[i] == 0);

    unsigned char *atomic = GC_malloc_atomic(37);
    GC_CHECK(atomic != 0);
    for (int i = 0; i < 37; i++) atomic[i] = (unsigned char)i;
    for (int i = 0; i < 37; i++) GC_CHECK(atomic[i] == (unsigned char)i);

    unsigned char *grown = GC_realloc(p, 180);
    GC_CHECK(grown != 0);
    p = 0;
    atomic = 0;
    grown = 0;
    return 0;
}

int main(void) {
    GC_init();
    size_t initial_heap = GC_get_heap_size();
    GC_CHECK(initial_heap > 0);
    GC_init();
    GC_CHECK(GC_get_heap_size() == initial_heap);

    GC_CHECK(make_garbage() == 0);
    gc_test_collect_twice();
    GC_CHECK(GC_get_live_bytes() == 0);

    global_root = GC_malloc(64);
    GC_CHECK(global_root != 0);
    ((int *)global_root)[3] = 42;
    gc_test_collect_twice();
    GC_CHECK(GC_get_live_bytes() > 0);
    GC_CHECK(((int *)global_root)[3] == 42);

    GC_free(global_root);
    global_root = 0;
    gc_test_collect_twice();
    GC_CHECK(GC_get_live_bytes() == 0);

    void *explicit_block = GC_malloc_uncollectable(80);
    GC_CHECK(explicit_block != 0);
    size_t free_before = GC_get_free_bytes();
    GC_free(explicit_block);
    GC_CHECK(GC_get_free_bytes() > free_before);

    size_t heap_before = GC_get_heap_size();
    GC_test_set_allocation_failure(0);
    void *too_large = GC_malloc(2 * 1024 * 1024);
    GC_CHECK(too_large == 0);
    GC_CHECK(GC_get_heap_size() == heap_before);
    GC_test_set_allocation_failure(-1);
    return 0;
}
