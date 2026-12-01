#include "gc_test.h"

#define CHILD_COUNT 256
static void **root;

int main(void) {
    root = GC_malloc(CHILD_COUNT * sizeof(void *));
    GC_CHECK(root != 0);
    for (int i = 0; i < CHILD_COUNT; i++) {
        root[i] = GC_malloc(48);
        GC_CHECK(root[i] != 0);
    }
    size_t before = GC_get_live_bytes();
    GC_test_set_allocation_failure(0);
    GC_gcollect();
    GC_CHECK(GC_get_live_bytes() == before);
    GC_test_set_allocation_failure(-1);

    for (int i = 0; i < CHILD_COUNT; i++) {
        GC_free(root[i]);
        root[i] = 0;
    }
    GC_free(root);
    root = 0;
    gc_test_collect_twice();
    GC_CHECK(GC_get_live_bytes() == 0);
    return 0;
}
