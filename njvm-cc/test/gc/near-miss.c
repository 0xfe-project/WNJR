#include "gc_test.h"
int main(void) {
    unsigned char *p = GC_malloc(64);
    GC_CHECK(p != 0);
    void *before = p - 1;
    void *last = p + 63;
    void *after = p + 64;
    GC_CHECK(GC_general_register_disappearing_link((void **)&before, before) != 0);
    GC_CHECK(GC_general_register_disappearing_link((void **)&after, after) != 0);
    GC_CHECK(GC_general_register_disappearing_link((void **)&last, last) == 0);
    GC_CHECK(GC_unregister_disappearing_link((void **)&last) == 1);
    return 0;
}
