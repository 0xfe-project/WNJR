#include "../gc_test.h"
int main(void) {
    void *p = GC_malloc(32);
    GC_CHECK(p != 0);
    GC_free(p);
    void *q = GC_malloc(32);
    GC_CHECK(q == p);
    return 0;
}
