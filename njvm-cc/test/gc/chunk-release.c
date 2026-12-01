#include "gc_test.h"
int main(void) {
    GC_init();
    size_t initial = GC_get_heap_size();
    void *p = GC_malloc(4 * 1024 * 1024);
    GC_CHECK(p != 0);
    GC_CHECK(GC_get_heap_size() >= initial + 4 * 1024 * 1024);
    GC_free(p);
    GC_gcollect();
    GC_CHECK(GC_get_heap_size() == initial);
    return 0;
}
