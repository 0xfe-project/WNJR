#include "../gc_test.h"

static int finalizer_total;

static void count_finalizer(void *obj, void *client_data) {
    if (!obj) {
        finalizer_total = -1000;
        return;
    }
    finalizer_total += (int)(intptr_t)client_data;
}

__attribute__((noinline)) static int make_finalizable(void) {
    void *p = GC_malloc(32);
    GC_CHECK(p != 0);
    GC_register_finalizer(p, count_finalizer, (void *)(intptr_t)3, 0, 0);
    p = 0;
    return 0;
}

int main(void) {
    GC_CHECK(make_finalizable() == 0);
    gc_test_collect_twice();
    GC_CHECK(finalizer_total == 3);
    GC_CHECK(GC_get_live_bytes() == 0);
    return 0;
}
