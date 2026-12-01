#include "gc_test.h"
static void **atomic_root;
__attribute__((noinline)) static int make_atomic_graph(void) {
    atomic_root = GC_malloc_atomic(sizeof(void *));
    GC_CHECK(atomic_root != 0);
    size_t atomic_live = GC_get_live_bytes();
    void *child = GC_malloc(64);
    GC_CHECK(child != 0);
    *atomic_root = child;
    child = 0;
    return (int)atomic_live;
}
int main(void) {
    int atomic_live = make_atomic_graph();
    gc_test_scrub_stack();
    GC_gcollect();
    GC_CHECK(GC_get_live_bytes() == (size_t)atomic_live);
    GC_free(atomic_root);
    atomic_root = 0;
    gc_test_collect_twice();
    GC_CHECK(GC_get_live_bytes() == 0);
    return 0;
}
