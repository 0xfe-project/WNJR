#include "gc_test.h"
static int calls1;
static int calls2;
static void fin1(void *p, void *data) { (void)p; (void)data; calls1++; }
static void fin2(void *p, void *data) { (void)p; (void)data; calls2++; }
int main(void) {
    void *p = GC_malloc(48);
    void *q = GC_malloc(48);
    void *link = p;
    GC_CHECK(p != 0);
    GC_CHECK(q != 0);

    GC_test_set_allocation_failure(0);
    GC_register_finalizer(p, fin1, 0, 0, 0);
    GC_CHECK(GC_general_register_disappearing_link(&link, p) == 1);
    GC_test_set_allocation_failure(-1);

    GC_finalization_proc old_fn = 0;
    void *old_data = 0;
    GC_register_finalizer(p, fin1, (void *)1, &old_fn, &old_data);
    GC_CHECK(old_fn == 0);
    GC_CHECK(old_data == 0);
    GC_CHECK(GC_general_register_disappearing_link(&link, p) == 0);

    GC_test_set_allocation_failure(0);
    GC_register_finalizer(p, fin2, (void *)2, &old_fn, &old_data);
    GC_CHECK(old_fn == fin1);
    GC_CHECK(old_data == (void *)1);
    GC_CHECK(GC_general_register_disappearing_link(&link, q) == 0);
    GC_test_set_allocation_failure(-1);
    GC_CHECK(GC_unregister_disappearing_link(&link) == 1);

    GC_register_finalizer(p, 0, 0, &old_fn, &old_data);
    GC_CHECK(old_fn == fin2);
    GC_CHECK(old_data == (void *)2);
    return 0;
}
