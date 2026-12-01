#include "gc_test.h"
static int calls;
static void *last_object;
static void fin(void *p, void *data) {
    (void)p;
    (void)data;
    calls++;
    last_object = p;
    void *temporary = GC_malloc(24);
    if (temporary) GC_free(temporary);
    GC_gcollect();
}
__attribute__((noinline)) static int make_object(void) {
    void *p = GC_malloc(32);
    GC_CHECK(p != 0);
    GC_register_finalizer(p, fin, 0, 0, 0);
    p = 0;
    return 0;
}
int main(void) {
    GC_CHECK(make_object() == 0);
    gc_test_scrub_stack();
    GC_gcollect();
    GC_CHECK(calls == 1);
    GC_free(last_object);
    last_object = 0;
    gc_test_collect_twice();
    GC_CHECK(GC_get_live_bytes() == 0);
    return 0;
}
