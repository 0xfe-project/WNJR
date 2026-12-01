#include "gc_test.h"
int main(void) {
    unsigned char *p = GC_malloc(64);
    void *link = p + 1;
    GC_CHECK(p != 0);
    GC_CHECK(GC_general_register_disappearing_link((void **)&link, p + 1) == 0);
    GC_CHECK(GC_unregister_disappearing_link((void **)&link) == 1);
    return 0;
}
