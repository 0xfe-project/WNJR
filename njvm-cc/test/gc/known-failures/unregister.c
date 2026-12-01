#include "../gc_test.h"
static int calls;
static void fin(void *p, void *data) { (void)p; (void)data; calls++; }
__attribute__((noinline)) static int make_object(void) {
    void *active = GC_malloc(32);
    void *cancelled = GC_malloc(32);
    GC_CHECK(active != 0);
    GC_CHECK(cancelled != 0);
    GC_register_finalizer(active, fin, 0, 0, 0);
    GC_register_finalizer(cancelled, fin, 0, 0, 0);
    GC_register_finalizer(cancelled, 0, 0, 0, 0);
    active = 0;
    cancelled = 0;
    return 0;
}
int main(void) {
    GC_CHECK(make_object() == 0);
    gc_test_collect_twice();
    GC_CHECK(calls == 1);
    return 0;
}
