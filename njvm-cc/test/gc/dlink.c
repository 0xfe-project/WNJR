#include "gc_test.h"
static void *weak_link;
__attribute__((noinline)) static int make_object(void) {
    void *p = GC_malloc(64);
    GC_CHECK(p != 0);
    weak_link = p;
    GC_CHECK(GC_general_register_disappearing_link(&weak_link, p) == 0);
    p = 0;
    return 0;
}
int main(void) {
    GC_CHECK(make_object() == 0);
    gc_test_scrub_stack();
    GC_gcollect();
    GC_CHECK(weak_link == 0);
    GC_CHECK(GC_unregister_disappearing_link(&weak_link) == 0);
    gc_test_collect_twice();
    GC_CHECK(GC_get_live_bytes() == 0);
    return 0;
}
