#include "gc_test.h"
#define COUNT 2048
static void *objects[COUNT];
static void *weak_links[COUNT];
static int finalized;
static void fin(void *p, void *data) {
    (void)p;
    (void)data;
    finalized++;
}
__attribute__((noinline)) static int register_all(void) {
    for (int i = 0; i < COUNT; i++) {
        objects[i] = GC_malloc(40);
        GC_CHECK(objects[i] != 0);
        GC_register_finalizer(objects[i], fin, 0, 0, 0);
        weak_links[i] = objects[i];
        GC_CHECK(GC_general_register_disappearing_link(&weak_links[i], objects[i]) == 0);
    }
    for (int i = 0; i < COUNT; i++) objects[i] = 0;
    return 0;
}
int main(void) {
    GC_CHECK(register_all() == 0);
    gc_test_scrub_stack();
    GC_gcollect();
    int cleared = 0;
    for (int i = 0; i < COUNT; i++) if (weak_links[i] == 0) cleared++;
    GC_CHECK(cleared == finalized);
    GC_CHECK(finalized >= COUNT - 16);
    gc_test_collect_twice();
    return 0;
}
