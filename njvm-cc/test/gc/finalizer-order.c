#include "gc_test.h"
static void *weak_link;
static int calls;
static int cleared_before_finalizer;
static void fin(void *p, void *data) {
    (void)p;
    (void)data;
    calls++;
    if (weak_link == 0) cleared_before_finalizer = 1;
}
__attribute__((noinline)) static int make_object(void) {
    void *p = GC_malloc(64);
    GC_CHECK(p != 0);
    weak_link = p;
    GC_CHECK(GC_general_register_disappearing_link(&weak_link, p) == 0);
    GC_register_finalizer(p, fin, 0, 0, 0);
    p = 0;
    return 0;
}
int main(void) {
    GC_CHECK(make_object() == 0);
    gc_test_scrub_stack();
    GC_gcollect();
    GC_CHECK(calls == 1);
    GC_CHECK(cleared_before_finalizer == 1);
    return 0;
}
