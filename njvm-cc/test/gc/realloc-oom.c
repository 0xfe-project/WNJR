#include "gc_test.h"
int main(void) {
    unsigned char *p = GC_malloc(32);
    GC_CHECK(p != 0);
    for (int i = 0; i < 32; i++) p[i] = (unsigned char)(i + 1);
    GC_test_set_allocation_failure(0);
    void *grown = GC_realloc(p, 2 * 1024 * 1024);
    GC_CHECK(grown == 0);
    GC_test_set_allocation_failure(-1);
    for (int i = 0; i < 32; i++) GC_CHECK(p[i] == (unsigned char)(i + 1));
    GC_free(p);
    return 0;
}
