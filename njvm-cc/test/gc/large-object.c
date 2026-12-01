#include "gc_test.h"
int main(void) {
    void *p = GC_malloc(1024 * 1024 + 64);
    void *link = p;
    GC_CHECK(p != 0);
    GC_CHECK(GC_general_register_disappearing_link((void **)&link, p) == 0);
    GC_CHECK(GC_unregister_disappearing_link((void **)&link) == 1);
    return 0;
}
