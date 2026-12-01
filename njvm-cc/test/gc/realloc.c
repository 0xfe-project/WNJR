#include "gc_test.h"
int main(void) {
    unsigned char *p = GC_malloc_uncollectable(32);
    GC_CHECK(p != 0);
    for (int i = 0; i < 32; i++) p[i] = (unsigned char)i;
    unsigned char *same = GC_realloc(p, 16);
    GC_CHECK(same == p);
    unsigned char *grown = GC_realloc(p, 256);
    GC_CHECK(grown != 0);
    GC_CHECK(grown != p);
    for (int i = 0; i < 32; i++) GC_CHECK(grown[i] == (unsigned char)i);
    GC_free(grown);

    void *q = GC_realloc(0, 48);
    GC_CHECK(q != 0);
    GC_CHECK(GC_realloc(q, 0) == 0);
    return 0;
}
