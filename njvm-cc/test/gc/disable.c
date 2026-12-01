#include "gc_test.h"

__attribute__((noinline)) static int fill_initial_chunk(void) {
    while (GC_get_free_bytes() >= 512) {
        void *p = GC_malloc(256);
        GC_CHECK(p != 0);
        p = 0;
    }
    while (GC_get_free_bytes() >= 32) {
        void *p = GC_malloc(1);
        GC_CHECK(p != 0);
        p = 0;
    }
    return 0;
}

int main(void) {
    GC_init();
    GC_CHECK(fill_initial_chunk() == 0);
    gc_test_scrub_stack();
    GC_test_set_allocation_failure(0);
    GC_disable();
    GC_disable();
    GC_CHECK(GC_malloc(1) == 0);
    GC_enable();
    GC_CHECK(GC_malloc(1) == 0);
    GC_enable();
    void *p = GC_malloc(1);
    GC_CHECK(p != 0);
    GC_free(p);
    GC_test_set_allocation_failure(-1);
    return 0;
}
