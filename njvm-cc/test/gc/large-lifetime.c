#include "gc_test.h"
static unsigned char *large;
int main(void) {
    GC_init();
    size_t initial_heap = GC_get_heap_size();
    large = GC_malloc(2 * 1024 * 1024 + 37);
    GC_CHECK(large != 0);
    large[0] = 82;
    large[2 * 1024 * 1024 + 36] = 83;
    size_t live = GC_get_live_bytes();
    GC_gcollect();
    GC_CHECK(GC_get_live_bytes() == live);
    GC_CHECK(large[0] == 82);
    GC_CHECK(large[2 * 1024 * 1024 + 36] == 83);
    GC_free(large);
    large = 0;
    GC_gcollect();
    GC_CHECK(GC_get_live_bytes() == 0);
    GC_CHECK(GC_get_heap_size() == initial_heap);
    return 0;
}
