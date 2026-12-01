#include "../gc_test.h"
static int calls;
static void fin(void *p, void *data) { (void)p; (void)data; calls++; }
__attribute__((noinline)) static int make_object(void) {
    void *p = GC_malloc(32);
    GC_CHECK(p != 0);
    GC_register_finalizer(p, fin, 0, 0, 0);
    GC_register_finalizer(p, 0, 0, 0, 0);
    p = 0;
    return 0;
}
int main(void) {
    GC_CHECK(make_object() == 0);
    gc_test_collect_twice();
    GC_CHECK(calls == 0);
    return 0;
}
