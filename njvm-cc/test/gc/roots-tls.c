#include "gc_test.h"
static _Thread_local void *tls_root;
int main(void) {
    unsigned char *p = GC_malloc(64);
    GC_CHECK(p != 0);
    p[0] = 64;
    tls_root = p;
    p = 0;
    gc_test_scrub_stack();
    GC_gcollect();
    GC_CHECK(((unsigned char *)tls_root)[0] == 64);
    GC_CHECK(GC_get_live_bytes() > 0);
    tls_root = 0;
    gc_test_collect_twice();
    GC_CHECK(GC_get_live_bytes() == 0);
    return 0;
}
