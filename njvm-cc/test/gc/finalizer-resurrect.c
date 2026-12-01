#include "gc_test.h"
static int calls;
static void *resurrected;
static void fin(void *p, void *data) {
    (void)data;
    calls++;
    resurrected = p;
}
__attribute__((noinline)) static int make_object(void) {
    unsigned char *p = GC_malloc(48);
    GC_CHECK(p != 0);
    p[0] = 91;
    GC_register_finalizer(p, fin, 0, 0, 0);
    p = 0;
    return 0;
}
int main(void) {
    GC_CHECK(make_object() == 0);
    gc_test_scrub_stack();
    GC_gcollect();
    GC_CHECK(calls == 1);
    GC_CHECK(resurrected != 0);
    GC_CHECK(((unsigned char *)resurrected)[0] == 91);
    GC_free(resurrected);
    resurrected = 0;
    gc_test_collect_twice();
    GC_CHECK(calls == 1);
    GC_CHECK(GC_get_live_bytes() == 0);
    return 0;
}
