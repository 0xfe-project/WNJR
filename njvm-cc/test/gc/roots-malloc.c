#include "gc_test.h"
#include <stdlib.h>
static void **malloc_root;
int main(void) {
    malloc_root = malloc(sizeof(void *));
    GC_CHECK(malloc_root != 0);
    unsigned char *p = GC_malloc(64);
    GC_CHECK(p != 0);
    p[0] = 65;
    *malloc_root = p;
    p = 0;
    gc_test_scrub_stack();
    GC_gcollect();
    GC_CHECK(((unsigned char *)*malloc_root)[0] == 65);
    GC_CHECK(GC_get_live_bytes() > 0);
    free(malloc_root);
    malloc_root = 0;
    gc_test_collect_twice();
    GC_CHECK(GC_get_live_bytes() == 0);
    return 0;
}
