#include "gc_test.h"
static void *weak_link;
static int calls;
static void fin(void *p, void *data) { (void)p; (void)data; calls++; }
int main(void) {
    void *p = GC_malloc_uncollectable(64);
    GC_CHECK(p != 0);
    weak_link = p;
    GC_CHECK(GC_general_register_disappearing_link(&weak_link, p) == 0);
    GC_register_finalizer(p, fin, 0, 0, 0);
    p = 0;
    gc_test_scrub_stack();
    GC_gcollect();
    GC_CHECK(calls == 0);
    GC_CHECK(weak_link != 0);
    GC_CHECK(GC_unregister_disappearing_link(&weak_link) == 1);
    GC_register_finalizer(weak_link, 0, 0, 0, 0);
    GC_free(weak_link);
    weak_link = 0;
    gc_test_collect_twice();
    GC_CHECK(GC_get_live_bytes() == 0);
    return 0;
}
