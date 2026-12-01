#include "../gc_test.h"
int main(void) {
    void *p = GC_malloc(48);
    GC_CHECK(p != 0);
    GC_free(p);
    size_t once = GC_get_free_bytes();
    GC_free(p);
    GC_CHECK(GC_get_free_bytes() == once);
    return 0;
}
