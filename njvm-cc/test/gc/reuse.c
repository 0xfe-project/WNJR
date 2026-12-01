#include "gc_test.h"
int main(void) {
    unsigned char *p = GC_malloc(32);
    GC_CHECK(p != 0);
    for (int i = 0; i < 32; i++) p[i] = 0xff;
    GC_free(p);
    unsigned char *q = GC_malloc(32);
    GC_CHECK(q == p);
    for (int i = 0; i < 32; i++) GC_CHECK(q[i] == 0);

    unsigned char *atomic = GC_malloc_atomic(32);
    GC_CHECK(atomic != 0);
    for (int i = 0; i < 32; i++) GC_CHECK(atomic[i] == 0);

    unsigned char *large = GC_malloc(600000);
    GC_CHECK(large != 0);
    GC_free(large);
    unsigned char *split = GC_malloc(1000);
    GC_CHECK(split == large);
    for (int i = 0; i < 1000; i++) GC_CHECK(split[i] == 0);
    return 0;
}
